//! A ridden camel's START_RIDING_JUMP: `handlePlayerCommand` calls
//! `Camel.handleStartJump` when `canJump()` (saddled, not refusing to move)
//! and the jump's data is above zero, and it posts `GameEvent.ENTITY_ACTION`
//! from the camel beside its dash sound
//! (tools/test_camel_jump_parity.py measures the same on vanilla 26.3).
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_gameplay::game::game_tests::tests::{TestServerGame, server_game};
use sunrise_gameplay_common::game::Vec3;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::{
    lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig},
    motion::PlayerMotion,
};

const GUEST: &str = "CamelGuest";

/// A host on a stone floor with one connected, placed guest (conn 2).
pub(crate) fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> TestServerGame<'a> {
    let mut fixture = server_game(resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        for x in 0..2 {
            lp.common.load_ticking_neighbourhood(x, 0);
        }
        assert!(game.run_command(lp, "fill 0 99 0 31 99 15 stone"));
        game.hold_console_body(
            lp,
            Box::new(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 6.5))),
        );
        let net = NetConfig {
            announce: false,
            ..NetConfig::lan(0, "camel-jump-test".into(), 2)
        };
        game.lan_host(
            lp,
            sunrise_gameplay::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            net,
            HubConfig {
                default_game_mode: 1,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = mpsc::channel();
        let key = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: 2,
                uuid: 2,
                entity_id: 2,
                fake: false,
                name: GUEST.into(),
            },
        )
        .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: 2,
                uuid: 2,
                name: GUEST.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            2,
            [22.5, 101.0, 9.5],
            1,
        );
        guest.placed = true;
        guest.loaded = true;
        // Its view, as the client sent it: straight down.
        let server = &mut game.server;
        let mut body = server.players.get_mut(key).unwrap().body_parts();
        body.seed([22.5, 101.0, 9.5]);
        *body.pitch = 90.0;
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(guest, &mut server.players);
        // This fixture installs the guest without the normal login allocator.
        // Reserve its entity ID before commands allocate the camel and sensor mob.
        game.server.next_entity = game.server.next_entity.max(2);
    });
    fixture
}

/// Runs `command`: whether it succeeded and what the issuer was told.
fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    command: &str,
) -> (bool, Vec<String>) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, command);
    let said = game.server.chat_capture.take().unwrap_or_default();
    (
        ok,
        said.iter()
            .map(sunrise_game_data::text::Text::plain)
            .collect(),
    )
}

const SENSOR: &str = "11 100 8";

fn scene(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    saddled: bool,
) {
    let gear = if saddled {
        r#",equipment:{saddle:{id:"minecraft:saddle",count:1}}"#
    } else {
        ""
    };
    game.sculk_prepare(lp);
    assert!(game.run_command(lp, &format!("setblock {SENSOR} sculk_sensor")));
    game.sculk_sync_index(lp);
    assert!(game.run_command(
        lp,
        &format!("summon camel 8.5 100 8.5 {{NoAI:1b,Silent:1b,UUID:[I;51774,0,0,1]{gear}}}")
    ));
    // A new camel stands up for its first 52 ticks (`isInPoseTransition`), so
    // it refuses to move (`Camel.canJump`) until then.
    assert!(game.run_command(lp, "tick freeze"));
    for _ in 0..60 {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
    let (ok, said) = run(
        game,
        lp,
        &format!("ride {GUEST} mount 0000ca3e-0000-0000-0000-000000000001"),
    );
    assert!(ok, "{said:?}");
    assert!(game.run_command(
        lp,
        &format!("execute as {GUEST} on vehicle if entity @s[type=camel]")
    ));
    assert!(
        !game.run_command(
            lp,
            &format!("data get block {SENSOR} listener.selector.event")
        ),
        "the sensor is quiet before the jump"
    );
}

fn jump(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    data: i32,
) {
    game.lan_guest_packet(
        lp,
        2,
        sunrise_protocol::packets::play::Serverbound::PlayerCommand(
            sunrise_protocol::packets::play::PlayerCommand {
                id: 2,
                action: 3,
                data,
            },
        ),
    );
}

fn selected(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> Option<String> {
    let (ok, said) = run(
        game,
        lp,
        &format!("data get block {SENSOR} listener.selector.event.game_event"),
    );
    ok.then(|| said.concat())
}

#[test]
#[ignore = "daily"]
fn a_saddled_camels_riding_jump_posts_entity_action() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, true);
        jump(game, lp, 100);
        // The jump is accepted: Camel.handleStartJump's setDashing(true).
        let camel = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::Camel)
            .expect("the camel")
            .1;
        assert!(camel.extra.flag2, "the camel dashes");
        let event = selected(game, lp);
        assert!(
            event
                .as_deref()
                .is_some_and(|e| e.ends_with("\"minecraft:entity_action\"")),
            "the camel's handleStartJump posts entity_action: {event:?}"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_jump_without_power_or_saddle_posts_nothing() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, true);
        jump(game, lp, 0);
        assert_eq!(selected(game, lp), None, "no power");
    });
    let mut resources = None;
    let mut fixture = self::game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, false);
        jump(game, lp, 100);
        assert_eq!(selected(game, lp), None, "no saddle");
    });
}

#[test]
#[ignore = "daily"]
fn the_scene_sensor_hears_a_mob_beside_it() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, true);
        assert!(game.run_command(
            lp,
            "summon pig 11.5 100 10.5 {NoAI:1b,Silent:1b,UUID:[I;51774,0,1,1]}"
        ));
        assert!(game.run_command(lp, "damage 0000ca3e-0000-0000-0000-000100000001 1"));
        let event = selected(game, lp);
        assert!(
            event
                .as_deref()
                .is_some_and(|e| e.ends_with("\"minecraft:entity_damage\"")),
            "the sensor is indexed: {event:?}"
        );
    });
}

// Added after the baseline: one entity_action per accepted jump, none for a
// refused one (the game events posted, as `dispense_fixture` records them).

fn posted_actions(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    jumps: &[i32],
) -> usize {
    sunrise_gameplay::game::dispense_fixture::start_recording();
    for &data in jumps {
        jump(game, lp, data);
    }
    sunrise_gameplay::game::dispense_fixture::stop_recording()
        .iter()
        .filter(|line| line.as_str() == "G 8,100,8 minecraft:entity_action")
        .count()
}

#[test]
#[ignore = "daily"]
fn control_each_accepted_jump_posts_one_entity_action() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, true);
        assert_eq!(posted_actions(game, lp, &[0]), 0, "refused: no power");
        assert_eq!(posted_actions(game, lp, &[100]), 1, "one accepted jump");
        assert_eq!(
            posted_actions(game, lp, &[100, 0, 100]),
            2,
            "two accepted, one refused"
        );
    });
    let mut resources = None;
    let mut fixture = self::game(&mut resources);
    fixture.game_mut().with_turn(|game, lp| {
        scene(game, lp, false);
        assert_eq!(posted_actions(game, lp, &[100]), 0, "refused: no saddle");
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
