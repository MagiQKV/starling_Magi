//! `IPayloadContext::player` on the client: `ClientPayloadContext.player` reads `Minecraft.player`.

use super::client_break_progress_tests::connect_play_test;
use crate::game::ClientGame;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use mod_api::{
    HandlerThread, Hooks, IPayloadContext, IPayloadHandler, PayloadBytes, PayloadContextError,
    PayloadHandleError, PayloadId, PlayerRef, Registrar,
};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};
use sunrise_protocol::{
    connection::{ConnReader, ConnWriter},
    packets::{
        Empty,
        configuration::{self as cfg, CustomPayload},
        play::{self, Clientbound as C},
    },
    payload_negotiation::{CHANNEL, Control},
};
use sunrise_sim::raw_payloads::{Local, Side};

const MAIN: &str = "payload_player:main";
const NETWORK: &str = "payload_player:network";
const CONFIG: &str = "payload_player:config";

type Answer = Result<PlayerRef, PayloadContextError>;
type Seen = Arc<Mutex<Vec<(ThreadId, Answer)>>>;

struct Receiver(Seen);
impl IPayloadHandler for Receiver {
    fn handle(
        &self,
        _: PayloadBytes,
        cx: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let answer = (std::thread::current().id(), cx.player());
        self.0.lock().unwrap().push(answer);
        Ok(())
    }
}

struct Registers(Seen);
#[mod_api::__subscriptions]
impl Hooks for Registers {
    fn register(&self, registrar: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
        let mut handlers = registrar.payload_handlers();
        let mut channels = handlers.registrar("1").optional();
        let receiver = Arc::new(Receiver(self.0.clone()));
        channels.play_to_client(PayloadId(MAIN.into()), Some(receiver.clone()));
        channels.configuration_to_client(PayloadId(CONFIG.into()), Some(receiver.clone()));
        channels
            .executes_on(HandlerThread::Network)
            .play_to_client(PayloadId(NETWORK.into()), Some(receiver));
    }
}

fn custom(channel: &str, data: Vec<u8>) -> CustomPayload {
    CustomPayload {
        channel: channel.into(),
        data,
    }
}

fn send(writer: &mut ConnWriter, packet: C) {
    writer.send(&packet.encode()).unwrap();
}

/// The server's `sunrise:payloads` offer, answered by the client's own.
fn negotiate(reader: &mut ConnReader, writer: &mut ConnWriter) {
    let offer = Control::Offer(Local::capture(Side::Server).unwrap().manifest.clone());
    let packet = cfg::Clientbound::CustomPayload(custom(CHANNEL, offer.encode().unwrap()));
    writer.send(&packet.encode()).unwrap();
    loop {
        let (id, body) = reader.recv().unwrap();
        if let cfg::Serverbound::CustomPayload(p) = cfg::Serverbound::decode(id, &body).unwrap()
            && p.channel == CHANNEL
        {
            return;
        }
    }
}

fn poll_until(
    game: &mut ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    mut done: impl FnMut(&mut ClientGame<'_>) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        game.poll_remote_events(lp, false).unwrap();
        if done(game) {
            return;
        }
        assert!(Instant::now() < deadline, "the client did not get there");
        std::thread::yield_now();
    }
}

/// Waits for a handler, checks it ran on `channel`'s thread and returns what `player()` answered.
fn heard(
    game: &mut ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    seen: &Seen,
    channel: &str,
) -> Answer {
    let mut answer = None;
    poll_until(game, lp, |_| {
        answer = seen.lock().unwrap().pop();
        answer.is_some()
    });
    let (thread, answer) = answer.unwrap();
    assert_eq!(
        thread == std::thread::current().id(),
        channel != NETWORK,
        "{channel}"
    );
    answer
}

/// What both play handlers, main and network thread, answer for a payload sent now.
fn asked(
    game: &mut ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
    seen: &Seen,
    writer: &mut ConnWriter,
) -> Answer {
    let [main, network] = [MAIN, NETWORK].map(|channel| {
        send(writer, C::CustomPayload(custom(channel, Vec::new())));
        heard(game, lp, seen, channel)
    });
    assert_eq!(main, network);
    main
}

fn spawn(dimension: &str) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: dimension.into(),
        seed: 0,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

fn login() -> play::Login {
    play::Login {
        player_id: 7,
        hardcore: false,
        levels: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
        max_players: 20,
        chunk_radius: 2,
        simulation_distance: 2,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: spawn("minecraft:overworld"),
        online_mode: false,
        enforces_secure_chat: false,
    }
}

#[test]
#[ignore = "daily"]
fn payloads_see_the_local_player_from_the_play_login() {
    let module = module_path!().split_once("::").unwrap().1;
    let selector = format!("{module}::payloads_see_the_local_player_from_the_play_login");
    if run_fresh_cases(
        &selector,
        "SUNRISE_CLIENT_PAYLOAD_PLAYER_CHILD",
        &["player"],
    ) {
        return;
    }
    let seen = Seen::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "payload_player",
        Box::new(Registers(seen.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (mut reader, mut writer) = connect_play_test(game, lp, negotiate);
                let session = &game.client.remote.as_ref().unwrap().session;
                let transport = session.payload_transport().clone();
                let none = Err(PayloadContextError::NoPlayer);
                assert_eq!(asked(game, lp, &seen, &mut writer), none);

                // No position packet follows: the player has no body, but it exists.
                send(&mut writer, C::Login(login()));
                let first = asked(game, lp, &seen, &mut writer).expect("a player at login");
                assert!(lp.common.pl.player.as_ref().is_none());
                assert_eq!(Some(first), game.client_local_player());

                send(
                    &mut writer,
                    C::Respawn(play::Respawn {
                        spawn: spawn("minecraft:the_nether"),
                        keep: 0,
                    }),
                );
                let moved = asked(game, lp, &seen, &mut writer).unwrap();
                assert_ne!(moved, first);
                assert_eq!(Some(moved), game.client_local_player());

                // The list entry comes and goes; the player stays.
                let own = moved.uuid();
                let listed = play::PlayerInfoUpdate {
                    actions: 1,
                    entries: vec![play::PlayerInfo {
                        uuid: own,
                        name: Some("MenuReadTest".into()),
                        ..Default::default()
                    }],
                };
                send(&mut writer, C::PlayerInfoUpdate(listed.clone()));
                send(
                    &mut writer,
                    C::PlayerInfoRemove(play::PlayerInfoRemove { uuids: vec![own] }),
                );
                assert_eq!(asked(game, lp, &seen, &mut writer), Ok(moved));
                let remote = game.client.remote.as_ref().unwrap();
                assert!(!remote.tab_players.contains_key(&own));
                assert!(game.client_player_body(moved).is_some());
                send(&mut writer, C::PlayerInfoUpdate(listed));
                assert_eq!(asked(game, lp, &seen, &mut writer), Ok(moved));

                send(&mut writer, C::StartConfiguration(Empty));
                poll_until(game, lp, |game| {
                    game.client.remote.as_ref().unwrap().reconfiguring.is_some()
                });
                assert_eq!(transport.player(), None);
                assert!(game.client_player_body(moved).is_none());
                loop {
                    let (id, body) = reader.recv().unwrap();
                    if let Ok(play::Serverbound::ConfigurationAcknowledged(_)) =
                        play::Serverbound::decode(id, &body)
                    {
                        break;
                    }
                }
                negotiate(&mut reader, &mut writer);
                let registry = crate::game::client_side::remote_tags::built_in_damage_types();
                writer
                    .send(&cfg::Clientbound::RegistryData(registry).encode())
                    .unwrap();
                let config = cfg::Clientbound::CustomPayload(custom(CONFIG, Vec::new()));
                writer.send(&config.encode()).unwrap();
                assert_eq!(heard(game, lp, &seen, CONFIG), none);
                writer
                    .send(&cfg::Clientbound::FinishConfiguration(Empty).encode())
                    .unwrap();
                game.acknowledge_test_configuration(lp);
                assert_eq!(asked(game, lp, &seen, &mut writer), none);

                send(&mut writer, C::Login(login()));
                let again = asked(game, lp, &seen, &mut writer).expect("the next login's player");
                assert_ne!(again, moved);
                assert_eq!(Some(again), game.client_local_player());

                game.leave_server(lp, None).unwrap();
                assert_eq!(transport.player(), None);
                assert_eq!(game.client_local_player(), None);
                assert!(game.client_player_body(again).is_none());
            })
        });
    });
}
