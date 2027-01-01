//! A `tp` inside a level to chunks not lit yet holds the player (their client's moves are ignored,
//! `Guest::landing`) until the chunks are lit; however the hold ends, the moves are heard again (#15727).
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::lan::{
    ActorIdentity, Joined, NetConfig, Out, PlayerSender, guest::Guest, hub::HubConfig,
};
use {sunrise_gameplay::game::lan::LanHost, sunrise_gameplay::game::lan::LanSettings};

const CONN: u32 = 7;
const FAR: f64 = 96_000.5;

fn light(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    around: i32,
) {
    for x in around - 2..=around + 2 {
        for z in around - 2..=around + 2 {
            lp.lv
                .streaming
                .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
        }
    }
}

/// A server with one guest standing on lit land at the origin.
fn server<'a>(
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
) -> (
    sunrise_gameplay::game::game_tests::tests::TestServerGame<'a>,
    mpsc::Receiver<Out>,
) {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    let rx = game.with_turn(|game, lp| {
        light(game, lp, 0);
        game.lan_host(
            lp,
            LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, String::new(), 2)
            },
            HubConfig {
                default_game_mode: 0,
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
        let (tx, rx) = mpsc::channel();
        let key = game
            .server
            .players
            .allocate_with(
                ActorIdentity {
                    conn: CONN,
                    uuid: 77,
                    entity_id: CONN as i32,
                    fake: false,
                    name: "Alice".into(),
                },
                sunrise_gameplay::game::server_side::PlayerRecord::for_guest(),
            )
            .unwrap();
        let mut guest = Guest::new(
            key,
            Joined {
                conn: CONN,
                uuid: 77,
                name: "Alice".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:7".parse().unwrap(),
                expected: false,
            },
            CONN as i32,
            [0.5, 100.0, 0.5],
            2,
        );
        guest.dimension = "minecraft:overworld".into();
        guest.placed = true;
        guest.loaded = true;
        guest.load_timeout = 0;
        game.server
            .players
            .get_mut(key)
            .unwrap()
            .body_parts()
            .seed([0.5, 100.0, 0.5]);
        let hub = &mut game.server.lan.as_mut().unwrap().hub;
        hub.guests.push(guest, &mut game.server.players);
        rx
    });
    (fixture, rx)
}

fn landing(host: &LanHost) -> bool {
    host.hub.guests[0].landing
}

fn edit<R>(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    edit: impl FnOnce(&mut sunrise_sim::lan::BodyParts<'_>) -> R,
) -> R {
    let host = game.server.lan.as_ref().unwrap();
    let record = game.server.players.by_conn_mut(host, CONN).unwrap();
    edit(&mut record.body_parts())
}

fn view<R>(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    read: impl FnOnce(sunrise_sim::lan::BodyPartsRef<'_>) -> R,
) -> R {
    let host = game.server.lan.as_ref().unwrap();
    read(game.server.players.by_conn(host, CONN).unwrap().body_view())
}

fn guest_at(game: &sunrise_gameplay::game::ServerGame<'_>) -> [f64; 3] {
    view(game, |body| body.body.position())
}

fn guest_health(game: &sunrise_gameplay::game::ServerGame<'_>) -> f32 {
    view(game, |body| body.body.health())
}

fn guest_dead(game: &sunrise_gameplay::game::ServerGame<'_>) -> bool {
    view(game, |body| body.death.dead)
}

fn move_guest(game: &mut sunrise_gameplay::game::ServerGame<'_>, to: [f64; 3]) {
    edit(game, |body| body.body.set_position(to));
}

#[test]
#[ignore = "daily"]
fn a_hold_ignores_the_clients_moves_until_a_tp_to_lit_land_replaces_it() {
    let mut resources = None;
    let (mut fixture, _rx) = server(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        move_guest(game, [FAR, 150.0, FAR]);
        game.hold_for_chunks(lp, CONN, Vec3::new(FAR, 150.0, FAR));
        game.tick_server_travel(lp);
        assert!(
            landing(game.server.lan.as_ref().unwrap()),
            "held while the far chunks are not lit"
        );
        // A second `tp`, to land that is lit, ends the wait: the moves are heard again.
        move_guest(game, [0.5, 100.0, 0.5]);
        game.hold_for_chunks(lp, CONN, Vec3::new(0.5, 100.0, 0.5));
        game.tick_server_travel(lp);
        assert!(!game.on_server_trip(CONN));
        assert!(
            !landing(game.server.lan.as_ref().unwrap()),
            "no hold left, so no moves ignored"
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_hold_ended_by_a_trip_elsewhere_hears_the_client_again() {
    let mut resources = None;
    let (mut fixture, _rx) = server(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        move_guest(game, [FAR, 150.0, FAR]);
        game.hold_for_chunks(lp, CONN, Vec3::new(FAR, 150.0, FAR));
        game.tick_server_travel(lp);
        assert!(landing(game.server.lan.as_ref().unwrap()));
        // What a death, a respawn or a `tp` to another level does to the trip waiting for the player.
        game.server.server_trips.retain(|t| !t.is(CONN));
        game.tick_server_travel(lp);
        assert!(!landing(game.server.lan.as_ref().unwrap()));
    });
}

#[test]
#[ignore = "daily"]
fn a_hold_places_the_player_once_the_chunks_are_lit() {
    let mut resources = None;
    let (mut fixture, _rx) = server(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        move_guest(game, [FAR, 150.0, FAR]);
        game.hold_for_chunks(lp, CONN, Vec3::new(FAR, 150.0, FAR));
        game.tick_server_travel(lp);
        assert!(landing(game.server.lan.as_ref().unwrap()));
        light(game, lp, (FAR as i32) >> 4);
        game.tick_server_travel(lp);
        let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
        assert!(!game.on_server_trip(CONN));
        assert!(!guest.landing);
        assert_eq!(guest_at(game), [FAR, 150.0, FAR]);
        // A `tp` inside a level sets no portal cooldown.
        assert_eq!(
            game.server
                .players
                .by_conn(game.server.lan.as_ref().unwrap(), CONN)
                .unwrap()
                .common
                .portal_player
                .cooldown,
            0
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_hold_follows_the_destination_a_mod_chose() {
    let mut resources = None;
    let (mut fixture, _rx) = server(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        move_guest(game, [FAR, 150.0, FAR]);
        game.hold_for_chunks(lp, CONN, Vec3::new(FAR, 150.0, FAR));
        // A mod redirected the move to another unlit place: the hub put the player there, and the wait is for it.
        move_guest(game, [-FAR, 150.0, 0.5]);
        game.tick_server_travel(lp);
        let trips: Vec<_> = game
            .server
            .server_trips
            .iter()
            .filter(|t| t.is(CONN))
            .collect();
        assert_eq!(trips.len(), 1);
        assert_eq!(trips[0].target, Vec3::new(-FAR, 150.0, 0.5));
        // A mod canceled it: the player stays on lit land, so there is nothing to wait for.
        move_guest(game, [0.5, 100.0, 0.5]);
        game.tick_server_travel(lp);
        game.tick_server_travel(lp);
        assert!(!game.on_server_trip(CONN));
        assert!(!landing(game.server.lan.as_ref().unwrap()));
    });
}

/// The hub reads the packets the guests queued, as the network tick does.
fn drain_packets(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    let mut host = game.server.lan.take().unwrap();
    let (mut ctx, players) = game.server_ctx_and_players(lp);
    if !host.hub.packets_paused() {
        host.hub.begin_ingress();
    }
    host.hub.drain_packets(
        &mut ctx,
        &mut *players,
        &sunrise_sim::store::riding::RidingGraph::new(),
    );
    game.server.lan = Some(host);
}

#[test]
#[ignore = "daily"]
fn a_command_arrival_holds_movement_until_lit_then_ticks_damage_again() {
    use sunrise_protocol::packets::play::{self, Serverbound as S};
    use sunrise_sim::lan::guest::InboxItem;

    let mut resources = None;
    let (mut fixture, _rx) = server(&mut resources);
    let game = fixture.game_mut();
    let at = [FAR, 150.0, FAR];
    let chunk = (FAR as i32) >> 4;
    // The client can already stand and move here, but the arrival's full 5x5 is not lit.
    game.with_turn(|game, lp| {
        for x in chunk - 1..=chunk + 1 {
            for z in chunk - 1..=chunk + 1 {
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
            }
        }
        // Exercise the queued command arrival without opening a second saved level.
        let tp = game.test_level_teleport(
            lp,
            CONN,
            lp.common.lv.dim(),
            at,
            None,
            sunrise_gameplay::teleport_transition::TeleportMotion::Stop,
            None,
        );
        game.server.level_teleports.push(tp);
        game.run_level_teleports(lp);
        game.tick_server_travel(lp);
        assert!(game.on_server_trip(CONN));
        let id = game.server.lan.as_ref().unwrap().hub.guests[0].teleport_counter;
        let step = play::MovePlayerPos {
            x: at[0] + 1.0,
            y: at[1],
            z: at[2],
            flags: 0,
        };
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::Packet(
                S::AcceptTeleportation(play::AcceptTeleportation {
                    id,
                    x: at[0],
                    y: at[1],
                    z: at[2],
                    yaw: 0.0,
                    pitch: 0.0,
                }),
                None,
            ));
            g.inbox
                .push_back(InboxItem::Packet(S::MovePlayerPos(step.clone()), None));
        });
        drain_packets(game, lp);
        assert_eq!(
            guest_at(game),
            at,
            "a pending arrival cannot be left behind"
        );
        assert!(landing(game.server.lan.as_ref().unwrap()));

        let pos = [at[0] as i32, at[1] as i32 - 1, at[2] as i32];
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        lp.common
            .lv
            .world
            .set(pos[0], pos[1], pos[2], stone)
            .unwrap();
        let host = game.server.lan.as_mut().unwrap();
        host.hub.ticks = 20_000;
        game.server
            .players
            .by_conn_mut(host, CONN)
            .unwrap()
            .arm_mining_for_test(pos, host.hub.ticks, Some((pos, 0)));
        game.tick_guests(lp);
        assert!(game.on_server_trip(CONN));
        assert_eq!(
            game.as_player(lp, CONN, |_, lp| lp
                .common
                .pl
                .mining
                .as_ref()
                .map(|m| m.ticks)),
            Some(Some(1)),
            "the held tick did not advance active mining"
        );
        assert_eq!(
            lp.common.lv.world.block(pos[0], pos[1], pos[2]),
            stone,
            "the held tick did not complete the due destroy"
        );

        light(game, lp, chunk);
        game.tick_server_travel(lp);
        assert!(!game.on_server_trip(CONN));
        assert!(!landing(game.server.lan.as_ref().unwrap()));
        // End the preceding client tick's position-packet budget before the next move.
        game.server.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::Packet(
                S::ClientTickEnd(sunrise_protocol::packets::Empty),
                None,
            ));
            g.inbox
                .push_back(InboxItem::Packet(S::MovePlayerPos(step), None));
        });
        drain_packets(game, lp);
        assert_eq!(guest_at(game), [at[0] + 1.0, at[1], at[2]]);

        let hit = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                   lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
            game.mob_hits_player(lp, 6.0, at, "minecraft:player_attack")
        };
        assert_eq!(game.as_player(lp, CONN, hit), Some(true));
        let health = guest_health(game);
        for _ in 0..20 {
            game.tick_guests(lp);
        }
        assert_eq!(game.as_player(lp, CONN, hit), Some(true));
        assert!(
            guest_health(game) < health,
            "the same melee hit hurts again after its cooldown"
        );
    });
}

#[test]
#[ignore = "daily"]
fn respawn_arrivals_hold_movement_then_resume_damage_and_pickups() {
    use sunrise_items::items::ItemStack;
    use sunrise_protocol::packets::play::{self, Serverbound as S};
    use sunrise_sim::lan::guest::InboxItem;

    mod_platform::testing::with_mods(Vec::new().into(), || {
        for personal in [false, true] {
            let mut resources = None;
            let (mut fixture, _rx) = server(&mut resources);
            let game = fixture.game_mut();
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                let pos = [FAR as i32, 150, FAR as i32];
                let chunk = pos[0] >> 4;
                game.level.world_spawn = Some(pos);
                assert!(game.ui.rules.set_string("respawn_radius", "0"));
                let elsewhere =
                    personal.then(|| (lp.common.lv.dim().id().into(), pos, 93.0, 12.0, true));
                if let Some(elsewhere) = elsewhere {
                    let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                    crate::game::server_side::server_travel::credits_respawn_tests::set_respawn_point(
                        game.server.players.get_mut(key).unwrap(),
                        Some(elsewhere),
                    );
                }
                edit(game, |body| {
                    body.death.dead = true;
                    body.body.set_health(0.0);
                });
                // The client can render its immediate surroundings before all 5x5 arrival chunks are lit.
                for x in chunk - 1..=chunk + 1 {
                    for z in chunk - 1..=chunk + 1 {
                        lp.lv
                            .streaming
                            .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
                    }
                }
                game.guest_respawn(lp, CONN);
                game.tick_server_travel(lp);
                assert!(game.on_server_trip(CONN));
                assert!(
                    landing(game.server.lan.as_ref().unwrap()),
                    "respawn must hold movement while loading"
                );
                let at = guest_at(game);
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update(0, |guest| {
                        // The old body is still present. There's no teleport to acknowledge yet.
                        assert!(guest.awaiting_teleport.is_none());
                        guest.inbox.push_back(InboxItem::Packet(
                            S::MovePlayerPos(play::MovePlayerPos {
                                x: at[0] + 1.0,
                                y: at[1],
                                z: at[2],
                                flags: 0,
                            }),
                            None,
                        ));
                    });
                drain_packets(game, lp);
                let guest = game.command_guest_read(&*lp, CONN).unwrap();
                assert!(guest.left_reason.is_empty());
                assert_eq!(
                    guest.position(),
                    at,
                    "cannot abandon the respawn destination"
                );
                // A second pass must preserve the respawn search, even if its eventual stand-up spot
                // differs from the original target; it must not turn into an ordinary teleport hold.
                game.tick_server_travel(lp);
                assert!(landing(game.server.lan.as_ref().unwrap()));
                light(game, lp, chunk);
                game.tick_server_travel(lp);
                assert!(!game.on_server_trip(CONN));
                assert!(!landing(game.server.lan.as_ref().unwrap()));
                if personal {
                    assert_eq!(guest_at(game), [FAR, 150.1, FAR]);
                    assert_eq!(view(game, |body| [body.yaw, body.pitch]), [93.0, 12.0]);
                }
                let [x, y, z] = guest_at(game);
                let (yaw, pitch) = view(game, |body| (body.yaw, body.pitch));
                let host = game.server.lan.as_ref().unwrap();
                let read =
                    sunrise_sim::lan::GuestRead::of(&host.hub.guests[0], &game.server.players);
                assert!(
                    !read.unwrap().client_loaded(),
                    "PlayerList respawn restarts the client load timer"
                );
                let host = game.server.lan.as_mut().unwrap();
                host.hub.guests.update(0, |g| {
                    let (id, _) = g.awaiting_teleport.expect("the replacement was placed");
                    for packet in [
                        S::AcceptTeleportation(play::AcceptTeleportation {
                            id,
                            x,
                            y,
                            z,
                            yaw,
                            pitch,
                        }),
                        S::PlayerLoaded(sunrise_protocol::packets::Empty),
                    ] {
                        g.inbox.push_back(InboxItem::Packet(packet, None));
                    }
                });
                let at = [x, y, z];
                game.tick_lan_ingress(lp);
                let guest = game.command_guest_read(&*lp, CONN).unwrap();
                assert!(guest.awaiting_teleport.is_none());
                assert!(guest.client_loaded());
                let hit =
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                        game.mob_hits_player(lp, 6.0, at, "minecraft:player_attack")
                    };
                assert_eq!(game.as_player(lp, CONN, hit), Some(true));
                let health = guest_health(game);
                game.add_item_entity(
                    lp,
                    ItemStack::new("minecraft:stick", 1),
                    at,
                    Some([0.0; 3]),
                    0,
                );
                for _ in 0..20 {
                    game.tick_guests(lp);
                }
                assert!(
                    lp.common.lv.bodies.items.iter().len() == 0,
                    "pickups resume after arrival"
                );
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                assert!(
                    game.server
                        .players
                        .get(key)
                        .unwrap()
                        .common
                        .inventory
                        .iter()
                        .flatten()
                        .any(|s| &*s.item == "minecraft:stick" && s.count == 1)
                );
                assert_eq!(game.as_player(lp, CONN, hit), Some(true));
                assert!(
                    guest_health(game) < health,
                    "the damage cooldown must expire"
                );
            });
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_world_spawn_search_keeps_movement_held_between_candidate_chunks() {
    use sunrise_sim::world_spawn::PlayerSpawnFinder;

    mod_platform::testing::with_mods(Vec::new().into(), || {
        let mut resources = None;
        let (mut fixture, _rx) = server(&mut resources);
        let game = fixture.game_mut();
        // The old body stays on the origin; the effective spawn sits one chunk away,
        // with only four of its rows lit when the player requests a respawn.
        let spawn = [16, 100, 16];
        game.with_turn(|game, lp| {
            game.level.world_spawn = Some(spawn);
            edit(game, |body| {
                body.death.dead = true;
                body.body.set_health(0.0);
            });
            game.guest_respawn(lp, CONN);
            // A deterministic search starts at (-48, -48), outside the newly lit square.
            // This is the search state an arrival pass keeps when a candidate is missing.
            game.server.server_trips[0].finder = Some(PlayerSpawnFinder::new(spawn, 64, |_| 0));
            light(game, lp, 1);
            for _ in 0..2 {
                game.tick_server_travel(lp);
                assert!(game.on_server_trip(CONN));
                let host = game.server.lan.as_ref().unwrap();
                assert!(
                    landing(host),
                    "waiting for a candidate must not release movement"
                );
                assert!(
                    guest_dead(game),
                    "the replacement must wait for the actual spawn"
                );
            }
            // No column has a floor, so after loading the search area it falls back to
            // the original suggestion. The pending search must complete and release movement.
            for x in -3..=5 {
                for z in -3..=5 {
                    lp.lv
                        .streaming
                        .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
                }
            }
            game.tick_server_travel(lp);
            assert!(!game.on_server_trip(CONN));
            let host = game.server.lan.as_ref().unwrap();
            assert!(!landing(host));
            assert!(!guest_dead(game));
        });
    });
}

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;
