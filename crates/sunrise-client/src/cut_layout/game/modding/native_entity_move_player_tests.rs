//! The Player-cause sites of `entity_move` (#2414): a cancelling listener on
//! the guest's position packet turns the move into «moved wrongly», and the
//! hub sends the guest back where it was — the correction the ruling asks
//! for. Built on the real hub: a hosted guest, a `MovePlayerPos` packet in
//! its inbox, the hub's own collide path.
use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext, MoveCause};
use std::sync::atomic::AtomicI32;
use std::sync::{Arc, Mutex};
use sunrise_core::position::ChunkPos;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_protocol::packets::play::{Clientbound as C, Serverbound as S};
use sunrise_sim::lan::guest::InboxItem;
use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};

struct CancelAll(Arc<Mutex<Vec<MoveCause>>>);

#[mod_api::__subscriptions]
impl Hooks for CancelAll {
    fn entity_move(&self, _: &dyn LoopContext, event: &mut EntityMoveEvent<'_>) -> Flow {
        self.0.lock().unwrap().push(event.cause);
        Flow::Cancel
    }
}

/// A hosted guest whose `MovePlayerPos` a cancelling listener refuses: the
/// guest keeps its position, the hook heard the player cause, and a
/// `PlayerPosition` correction went out (`awaiting_teleport` is set).
#[test]
#[ignore = "daily"]
fn a_cancelled_player_packet_sends_the_guest_a_correction() {
    let causes = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "refuser",
        Box::new(CancelAll(causes.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .0;
            let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 99, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "tick freeze"));
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, "entity-move-unit".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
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
            let (tx, _rx) = std::sync::mpsc::channel();
            let guest_entity_id = game.take_entity_id() as i32;
            let key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 1,
                    uuid: 1,
                    entity_id: guest_entity_id,
                    fake: false,
                    name: "Mover".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                key,
                Joined {
                    conn: 1,
                    uuid: 1,
                    name: "Mover".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "unit".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                guest_entity_id,
                [0.5, 100.0, 0.5],
                2,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.load_timeout = 0;
            guest.dimension = "minecraft:overworld".into();
            let server = &mut game.server;
            server
                .players
                .get_mut(key)
                .unwrap()
                .body_parts()
                .seed([0.5, 100.0, 0.5]);
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut server.players);
            game.sync_tick_chunks(lp);
            game.server.ticked_entities_through = game.server.next_entity;
            // The guest walks two blocks east; the listener cancels every move.
            let before = game
                .server
                .players
                .get(key)
                .unwrap()
                .body_view()
                .body
                .position();
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inbox.push_back(InboxItem::Packet(
                    S::MovePlayerPos(sunrise_protocol::packets::play::MovePlayerPos {
                        x: before[0] + 2.0,
                        y: before[1],
                        z: before[2],
                        flags: 1,
                    }),
                    None,
                ));
            });
            game.tick_lan_ingress(lp);
            let host = game.server.lan.as_ref().unwrap();
            let g = &host.hub.guests[0];
            // The cancelled move left the guest where it was, and the correction
            // (a teleport the client must acknowledge) is pending.
            assert_eq!(
                game.server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .body
                    .position(),
                before,
                "the cancelled packet did not move the guest"
            );
            assert!(
                g.awaiting_teleport.is_some(),
                "the refused move sent the guest a correction"
            );
            // The hook heard the move with the player cause.
            let heard = std::mem::take(&mut *causes.lock().unwrap());
            assert_eq!(
                heard,
                vec![MoveCause::Player],
                "the packet's move fires once, with the player cause"
            );
            let _ = C::PlayerPosition(sunrise_protocol::packets::play::PlayerPosition {
                teleport: 0,
                position: [0.0; 3],
                delta: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                relatives: 0,
            });
        });
    });
}

/// A hosted guest driving a boat whose `MoveVehicle` a cancelling listener
/// refuses: the boat keeps its place, the hook heard the player cause, and
/// the correction is the vehicle put-back packet (`MoveVehicle` back to
/// where the boat was) — the same ruling the hub's own packet gets, at the
/// vehicle Player-cause site (#2414).
#[test]
#[ignore = "daily"]
fn a_cancelled_vehicle_packet_sends_the_guest_a_correction() {
    let causes = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "refuser",
        Box::new(CancelAll(causes.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap()
                .0;
            let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 99, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "tick freeze"));
            assert!(game.run_command(lp, "summon minecraft:oak_boat 0.5 100 0.5"));
            let (boat_key, _) = lp.common.lv.bodies.boats.iter().next().unwrap();
            let (boat, start) = {
                let base = lp.common.lv.store.base(boat_key).unwrap();
                (base.id.get(), base.position())
            };
            game.lan_host(
                lp,
                sunrise_gameplay::game::lan::LanSettings {
                    port: 0,
                    guest_commands: false,
                    force_game_mode: false,
                },
                NetConfig {
                    listen: false,
                    announce: false,
                    ..NetConfig::loopback(0, "entity-move-boat-unit".into(), 2)
                },
                HubConfig {
                    default_game_mode: 0,
                    guest_commands: false,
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
            let (tx, rx) = std::sync::mpsc::channel();
            let guest_entity_id = game.take_entity_id() as i32;
            let key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: 1,
                    uuid: 1,
                    entity_id: guest_entity_id,
                    fake: false,
                    name: "Boater".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                key,
                Joined {
                    conn: 1,
                    uuid: 1,
                    name: "Boater".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "unit".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                guest_entity_id,
                [start.x, start.y, start.z],
                2,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.load_timeout = 0;
            guest.dimension = "minecraft:overworld".into();
            // Seated as the driver, the first seat; its client drives the boat.
            guest.vehicle_good = Some([start.x, start.y, start.z]);
            let server = &mut game.server;
            let mut body = server.players.get_mut(key).unwrap().body_parts();
            body.seed([start.x, start.y, start.z]);
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut server.players);
            let conn = game.server.lan.as_ref().unwrap().hub.guests[0].conn;
            assert!(game.start_riding_target(
                lp,
                sunrise_gameplay_common::game::commands_common::Target::Guest(conn),
                sunrise_gameplay_common::game::commands_common::Target::Boat(boat),
                true
            ));
            game.sync_tick_chunks(lp);
            game.server.ticked_entities_through = game.server.next_entity;
            // The driver's client sends the boat two blocks east; the listener
            // cancels every move.
            game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.inbox.push_back(InboxItem::Packet(
                    S::MoveVehicle(sunrise_protocol::packets::play::MoveVehicleRequest {
                        position: [start.x + 2.0, start.y, start.z],
                        yaw: 0.0,
                        pitch: 0.0,
                        on_ground: true,
                    }),
                    None,
                ));
            });
            game.tick_lan_ingress(lp);
            // The cancelled move left the boat where it was.
            assert_eq!(
                lp.common.lv.store.base(boat_key).unwrap().position(),
                start,
                "the cancelled packet did not move the boat"
            );
            // The hook heard the move with the player cause.
            assert_eq!(
                std::mem::take(&mut *causes.lock().unwrap()),
                vec![MoveCause::Player],
                "the vehicle packet's move fires once, with the player cause"
            );
            // The tick holds what it sends a guest until its end; let the held
            // correction through, as the tick's own flush would.
            sunrise_sim::lan::flush_all(
                game.server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .map(|g| &g.sender),
            );
            // The correction is the vehicle put-back the guest's client obeys.
            // The flush hands the held packets over as one batch.
            let put_back = rx.try_iter().any(|out| {
                let bodies = match out {
                    sunrise_sim::lan::Out::Packet(body) => vec![body],
                    sunrise_sim::lan::Out::Packets(bodies) => bodies,
                    _ => return false,
                };
                bodies.iter().any(|body| {
                    let mut r = sunrise_protocol::buf::Reader::new(body);
                    let id = r.varint().unwrap();
                    matches!(C::decode(id, r.rest()), Ok(C::MoveVehicle(_)))
                })
            });
            assert!(
                put_back,
                "the refused vehicle move sent the guest a correction"
            );
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
