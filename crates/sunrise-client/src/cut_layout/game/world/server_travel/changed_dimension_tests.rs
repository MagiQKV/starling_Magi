//! `player_changed_dimension` is heard on every logical server: the integrated server that runs
//! single player and the LAN world opened from it, and a dedicated server (#3250).
//! These prepared tests also exercise menu retirement during travel.
use mod_api::{
    Hooks, LevelDimension, ModEntry, PlayerChangedDimensionEvent, PlayerRespawnPositionEvent,
    ServerHost,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, AtomicUsize},
};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::Dim;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::packets::configuration::ClientInformation;
use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use {
    sunrise_gameplay::game::lan::LanSettings,
    sunrise_gameplay::game::native_entity_refs::tests::{run_fresh_cases, with_game_role},
    sunrise_gameplay_common::game::execution_role::ExecutionRole,
    sunrise_gameplay_common::game::lan_actions::GuestCommand,
};

const CONN: u32 = 12;

/// Edits the body parts of the resting guest `CONN`.
fn parts<R>(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    edit: impl FnOnce(&mut sunrise_sim::lan::BodyParts<'_>) -> R,
) -> R {
    let host = game.server.lan.as_ref().unwrap();
    let record = game.server.players.by_conn_mut(host, CONN).unwrap();
    edit(&mut record.body_parts())
}

/// Reads the body parts of the resting guest `CONN`.
fn view<R>(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    read: impl FnOnce(sunrise_sim::lan::BodyPartsRef<'_>) -> R,
) -> R {
    let host = game.server.lan.as_ref().unwrap();
    read(game.server.players.by_conn(host, CONN).unwrap().body_view())
}
const UUID: u128 = 120;

type Heard = Arc<Mutex<Vec<(String, String)>>>;

struct Recorder(Heard);

#[mod_api::__subscriptions]
impl Hooks for Recorder {
    fn player_changed_dimension(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerChangedDimensionEvent<'_>,
    ) {
        self.0
            .lock()
            .unwrap()
            .push((event.from.to_owned(), event.to.to_owned()));
    }
}

struct MoveRespawn;

#[mod_api::__subscriptions]
impl Hooks for MoveRespawn {
    fn player_respawn_position(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerRespawnPositionEvent,
    ) {
        event.position[0] += 10.0;
    }
}

struct KeepRespawn;

#[mod_api::__subscriptions]
impl Hooks for KeepRespawn {
    fn player_respawn_position(&self, _: &mut dyn ServerHost, _: &mut PlayerRespawnPositionEvent) {}
}

struct CrossLevelRespawn;

#[mod_api::__subscriptions]
impl Hooks for CrossLevelRespawn {
    fn player_respawn_position(
        &self,
        _: &mut dyn ServerHost,
        event: &mut PlayerRespawnPositionEvent,
    ) {
        *event.level = LevelDimension::Nether;
    }
}

fn with_server(
    role: ExecutionRole,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    with_server_at(root, role, test);
}

fn with_prepared_server(
    role: ExecutionRole,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
    let root = crate::prepared_test_root::prepared_root(&[
        WORLDGEN_INPUTS,
        SERVER_INPUTS,
        &["movement-properties.nbt"],
    ]);
    with_server_at(root, role, test);
}

/// A server of `role` with one survival player at (3.5, 64, 5.5) in the Overworld, its options as
/// `integrated.rs`'s server Game and a dedicated server set them.
fn with_server_at(
    root: std::path::PathBuf,
    role: ExecutionRole,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
) {
    with_game_role(root, role, |game| {
        let _rx = game.with_turn(|game, lp| {
            game.options.dedicated = Some(Vec::new());
            let config = HubConfig {
                default_game_mode: 0,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: role == ExecutionRole::IntegratedServer,
                levels: game.server.level_shapes.clone(),
                level_seeds: game.server.levels.0.runtime.seeds(),
            };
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
                    lod_distance: 0,
                    ..NetConfig::lan(0, String::new(), 2)
                },
                config,
            )
            .unwrap();
            light(game, lp, 0, 0);
            let (tx, _rx) = std::sync::mpsc::channel();
            let key = sunrise_sim::lan::PlayerSlab::allocate(
                &mut game.server.players,
                sunrise_sim::lan::ActorIdentity {
                    conn: CONN,
                    uuid: UUID,
                    entity_id: CONN as i32,
                    fake: false,
                    name: "Owner".into(),
                },
            )
            .unwrap();
            let mut guest = Guest::new(
                key,
                Joined {
                    conn: CONN,
                    uuid: UUID,
                    name: "Owner".into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                CONN as i32,
                [3.5, 64.0, 5.5],
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            let motion = game.motion;
            let mut body = game.server.players.get_mut(key).unwrap().body_parts();
            body.seed([3.5, 64.0, 5.5]);
            body.body.set_health(20.0);
            body.body.install(|_| {
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    motion,
                    Vec3::new(3.5, 64.0, 5.5),
                ))
            });
            body.body.settle(sunrise_sim::lan::HealthApply::Always);
            let server = &mut game.server;
            server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .push(guest, &mut server.players);
            _rx
        });
        test(game);
    });
}

/// Lights the 5x5 chunks around chunk (`cx`, `cz`) of the level in place, as its
/// streaming does once they have loaded.
fn light(
    _game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    cx: i32,
    cz: i32,
) {
    for x in cx - 2..=cx + 2 {
        for z in cz - 2..=cz + 2 {
            lp.lv
                .streaming
                .insert_remote(&mut lp.common.lv.world, Chunk::empty(x, z));
        }
    }
}

/// Runs the server's travel until the player's trip has ended in `dim`, loading
/// the destination around the trip's target.
fn finish_trip(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    dim: Dim,
) {
    let home = lp.common.lv.dim();
    for _ in 0..20 {
        let Some(trip) = game
            .server
            .server_trips
            .iter()
            .find(|trip| trip.conn == CONN)
        else {
            break;
        };
        let (target_dim, target) = (trip.dim, trip.target);
        let waiting_for = trip
            .spawn_search
            .as_ref()
            .and_then(|search| search.waiting_for);
        if lp.common.lv.dim() != target_dim {
            game.set_root_dim(lp, target_dim).unwrap();
        }
        light(
            game,
            lp,
            (target.x.floor() as i32) >> 4,
            (target.z.floor() as i32) >> 4,
        );
        if let Some((x, z)) = waiting_for {
            light(game, lp, x, z);
        }
        game.tick_server_travel(lp);
    }
    assert!(
        !game.has_pending_travel(CONN),
        "the trip into {dim:?} never ended (current {:?}, trips {:?})",
        lp.common.lv.dim(),
        game.server
            .server_trips
            .iter()
            .map(|trip| (
                trip.dim,
                trip.target,
                trip.respawn.is_some(),
                trip.world_spawn
            ))
            .collect::<Vec<_>>()
    );
    game.set_root_dim(lp, home).unwrap();
}

#[test]
#[ignore = "daily"]
fn deferred_end_entry_turns_the_server_and_client_motion_to_the_west_facing_arrival() {
    use sunrise_protocol::{
        buf::Reader,
        packets::play::{Clientbound, relative},
    };
    use sunrise_sim::lan::Out;
    with_prepared_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let (tx, rx) = std::sync::mpsc::channel();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(CONN, |g| {
                    g.sender = PlayerSender::new(tx, Arc::default());
                })
                .unwrap();
            parts(game, |body| {
                *body.yaw = 0.0;
                *body.pitch = 24.0;
                *body.known_movement = Vec3::new(2.0, 0.5, 0.0);
                body.body.motion_mut().unwrap().velocity = Vec3::new(1.0, 0.25, 0.0);
            });
            game.start_server_trip(lp, CONN, Dim::End, None);
            finish_trip(game, lp, Dim::End);
            let guest = game.server.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
            assert_eq!(guest.dimension, Dim::End.id());
            let (yaw, pitch, velocity) = view(game, |body| {
                (body.yaw, body.pitch, body.body.motion().unwrap().velocity)
            });
            assert_eq!((yaw, pitch), (90.0, 24.0));
            assert_eq!(velocity.y, 0.5);
            assert_eq!(velocity.z, 2.0);
            let correction = rx
                .try_iter()
                .find_map(|out| {
                    let Out::Packet(bytes) = out else { return None };
                    let mut reader = Reader::new(&bytes);
                    let id = reader.varint().unwrap();
                    match Clientbound::decode(id, reader.rest()) {
                        Ok(Clientbound::PlayerPosition(packet)) => Some(packet),
                        _ => None,
                    }
                })
                .expect("End portal position correction");
            assert_eq!((correction.yaw, correction.pitch), (90.0, 0.0));
            assert_eq!(
                correction.relatives,
                relative::DELTA_X
                    | relative::DELTA_Y
                    | relative::DELTA_Z
                    | relative::ROTATE_DELTA
                    | relative::X_ROT
            );
            assert_eq!(correction.delta, [0.0; 3]);
        });
    });
}

fn place_anchor(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: [i32; 3],
) {
    light(game, lp, pos[0] >> 4, pos[2] >> 4);
    let registry = game.pack.assets.registry;
    let id = registry.default_state("minecraft:respawn_anchor").unwrap();
    let mut state = registry.state(id).unwrap().clone();
    state.properties.insert("charges".into(), "1".into());
    let charged = registry.resolve(&state).unwrap();
    lp.common
        .lv
        .world
        .set(pos[0], pos[1], pos[2], charged)
        .unwrap();
}

fn run_as_player(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    role: ExecutionRole,
    command: &str,
) {
    assert!(game.run_guest_command(
        lp,
        GuestCommand {
            conn: CONN,
            command: command.into(),
            permission: 4,
            integrated: role == ExecutionRole::IntegratedServer,
            quiet: false,
        }
    ));
    // The integrated server runs them at its tick's start (`integrated.rs`).
    game.run_level_teleports(lp);
}

fn prepare_end_exit(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    credits: bool,
) {
    game.set_root_dim(lp, Dim::End).unwrap();
    lp.lv
        .streaming
        .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
    assert!(
        game.set_state_named(lp, [3, 64, 5], "minecraft:end_portal", &[])
            .unwrap()
    );
    game.server
        .lan
        .as_mut()
        .unwrap()
        .hub
        .update_guest(CONN, |guest| {
            guest.dimension = Dim::End.id().to_owned();
        });
    let host = game.server.lan.as_ref().unwrap();
    game.server
        .players
        .by_conn_mut(host, CONN)
        .unwrap()
        .server
        .data
        .seen_credits = credits;
    parts(game, |body| body.body.set_position([3.5, 64.0, 5.5]));
}

fn heard_on(
    role: ExecutionRole,
    test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>, &Heard),
) {
    let heard = Heard::default();
    let mods: mod_api::Mods = vec![ModEntry::new(
        "dimension-recorder",
        Box::new(Recorder(heard.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_server(role, |game| test(game, &heard));
    });
}

const SERVERS: [ExecutionRole; 2] = [
    ExecutionRole::IntegratedServer,
    ExecutionRole::DedicatedServer,
];

fn overworld_to_nether() -> Vec<(String, String)> {
    vec![("minecraft:overworld".into(), "minecraft:the_nether".into())]
}

#[test]
#[ignore = "daily"]
fn cross_level_command_stops_and_native_teleport_keeps_the_motion_on_both_sides() {
    use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
    use sunrise_sim::lan::Out;
    let role = ExecutionRole::DedicatedServer;
    let entered = Vec3::new(0.25, 0.125, -0.5);
    for keep in [false, true] {
        with_prepared_server(role, |game| {
            game.with_turn(|game, lp| {
                let (tx, rx) = std::sync::mpsc::channel();
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(CONN, |g| {
                        g.sender = PlayerSender::new(tx, Arc::default());
                    })
                    .unwrap();
                parts(game, |body| {
                    body.body.motion_mut().unwrap().velocity = entered
                });
                if keep {
                    let entity = game.entity(lp, CONN).unwrap();
                    assert!(game.entity_teleport_to_level(
                        lp,
                        entity,
                        Dim::Nether.id(),
                        [8.5, 70.0, 8.5],
                        None
                    ));
                    game.run_level_teleports(lp);
                } else {
                    run_as_player(
                        game,
                        lp,
                        role,
                        "execute in minecraft:the_nether run tp @s 8.5 70 8.5",
                    );
                }
                let guest = game.server.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
                assert_eq!(guest.dimension, Dim::Nether.id());
                let expected = if keep { entered } else { Vec3::ZERO };
                let velocity = view(game, |body| body.body.motion().unwrap().velocity);
                assert_eq!(velocity, expected);
                let correction = rx
                    .try_iter()
                    .filter_map(|out| {
                        let Out::Packet(bytes) = out else { return None };
                        let mut reader = Reader::new(&bytes);
                        let id = reader.varint().unwrap();
                        match Clientbound::decode(id, reader.rest()) {
                            Ok(Clientbound::PlayerPosition(packet)) => Some(packet),
                            _ => None,
                        }
                    })
                    .last()
                    .expect("cross-level correction");
                assert_eq!(correction.relatives, 0);
                assert_eq!(correction.delta, expected.components());
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_cross_level_teleport_returns_both_cursors_before_arrival() {
    use sunrise_items::items::ItemStack;

    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let inventory_cursor = ItemStack::new("minecraft:iron_ingot", 3);
            let open_cursor = ItemStack::new("minecraft:gold_ingot", 5);
            let hub = &mut game.server.lan.as_mut().unwrap().hub;
            let key = hub.guests[0].player;
            game.server.players.get_mut(key).unwrap().common.carried =
                Some(inventory_cursor.clone());
            hub.open_native_menu(
                CONN,
                1,
                sunrise_protocol::text::literal("fixture"),
                Vec::new(),
                &mut game.server.players,
            )
            .unwrap();
            game.server.players.get_mut(key).unwrap().common.carried = Some(open_cursor.clone());
            let tp = game.test_level_teleport(
                lp,
                CONN,
                Dim::Nether,
                [8.5, 70.0, 8.5],
                None,
                sunrise_gameplay::teleport_transition::TeleportMotion::Stop,
                None,
            );
            game.server.level_teleports.push(tp);
            game.run_level_teleports(lp);

            let guest = &game.server.lan.as_ref().unwrap().hub.guests[0];
            assert_eq!(guest.dimension, Dim::Nether.id());
            assert!(guest.menu.is_none());
            let record = game.server.players.get(guest.player).unwrap();
            assert!(record.common.carried.is_none());
            assert_eq!(
                record
                    .common
                    .inventory
                    .iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>(),
                [inventory_cursor, open_cursor]
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_cross_level_teleport_survives_cursor_overflow_removing_an_earlier_guest() {
    use mod_api::{EntityJoinLevelEvent, Flow, PlayerRef};
    use sunrise_items::items::ItemStack;

    struct RemoveFake(Arc<Mutex<Option<PlayerRef>>>);
    #[mod_api::__subscriptions]
    impl Hooks for RemoveFake {
        fn entity_join_level(
            &self,
            host: &mut dyn ServerHost,
            event: &mut EntityJoinLevelEvent<'_>,
        ) -> Flow {
            if event.kind == "minecraft:item"
                && let Some(fake) = self.0.lock().unwrap().take()
            {
                assert!(fake.remove_fake(host));
            }
            Flow::Continue
        }
    }

    let fake = Arc::new(Mutex::new(None));
    let mods = vec![ModEntry::new(
        "remove-fake-on-drop",
        Box::new(RemoveFake(fake.clone())),
    )];
    mod_platform::testing::with_mods(mods.into(), || {
        with_server(ExecutionRole::DedicatedServer, |game| {
            game.with_turn(|game, lp| {
                let server = &mut game.server;
                let traveller = server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .remove(0, &mut server.players);
                let level = game.level(lp, Dim::Overworld.id()).unwrap();
                *fake.lock().unwrap() =
                    Some(game.fake_player(lp, level, 121, "Automation").unwrap());
                let hub = &mut game.server.lan.as_mut().unwrap().hub;
                assert!(hub.guests[0].is_fake());
                hub.guests.push(traveller, &mut game.server.players);
                assert_eq!(hub.guests[1].conn, CONN);
                let queued = ItemStack::new("minecraft:iron_ingot", 3);
                let carried = ItemStack::new("minecraft:gold_ingot", 5);
                let key = hub.guests[1].player;
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .common
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                let title = sunrise_protocol::text::literal("fixture");
                hub.open_native_menu(CONN, 1, title.clone(), Vec::new(), &mut game.server.players)
                    .unwrap();
                game.server.players.get_mut(key).unwrap().common.carried = Some(queued.clone());
                hub.close_container(CONN, &mut game.server.players); // A cursor waiting to return when travel starts.
                hub.open_native_menu(CONN, 1, title, Vec::new(), &mut game.server.players)
                    .unwrap();
                game.server.players.get_mut(key).unwrap().common.carried = Some(carried.clone());

                run_as_player(
                    game,
                    lp,
                    ExecutionRole::DedicatedServer,
                    "execute in minecraft:the_nether run tp @s 8.5 70 8.5",
                );

                let guests = &game.server.lan.as_ref().unwrap().hub.guests;
                assert_eq!(guests.len(), 1);
                assert_eq!(guests[0].conn, CONN);
                assert_eq!(guests[0].dimension, Dim::Nether.id());
                assert!(guests[0].menu.is_none());
                assert!(
                    game.server
                        .players
                        .get(guests[0].player)
                        .unwrap()
                        .common
                        .carried
                        .is_none()
                );
                assert_eq!(lp.common.lv.dim(), Dim::Overworld);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .map(|(_, item)| item.stack.clone())
                        .collect::<Vec<_>>(),
                    [queued, carried]
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_failed_cross_level_trip_closes_the_retired_client_window() {
    use mod_api::BlockUpdateFlags;
    use sunrise_protocol::{buf::Reader, ids::play::clientbound};
    use sunrise_sim::lan::Out;

    const CHEST: [i32; 3] = [4, 64, 5];
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_server(ExecutionRole::DedicatedServer, |game| {
            game.with_turn(|game, lp| {
            // Opening an unloaded destination refuses an unreadable saved biome layout.
            // Set a world path: the constructor-only fixture otherwise reads the process's cwd.
            let world = tempfile::tempdir().unwrap();
            game.server.session.install_fixture_root(world.path());
            let record = world.path().join("data/sunrise/biome_regions.dat");
            std::fs::create_dir_all(record.parent().unwrap()).unwrap();
            std::fs::write(record, b"not a biome layout").unwrap();
            let level = game.level(lp, Dim::Overworld.id()).unwrap();
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            assert_eq!(
                game.level_set_block(lp, level, CHEST, chest, BlockUpdateFlags::NEIGHBORS),
                Ok(true)
            );
            let (chest, player) = {
                let host: &dyn ServerHost = &sunrise_gameplay::game::server_side::ServerAt { g: game, lp };
                (host.block_entity(level, CHEST).unwrap(), host.player(UUID).unwrap())
            };
            let (tx, rx) = std::sync::mpsc::channel();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(CONN, |g| g.sender = PlayerSender::new(tx, Arc::default()));
            for via_portal in [false, true] {
                assert_eq!(player.open_menu(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp }, chest), Ok(true));
                if via_portal {
                    game.start_server_trip(lp, CONN, Dim::Nether, None);
                } else {
                    assert!(!game.run_guest_command(
                        lp,
                        GuestCommand {
                            conn: CONN,
                            command: "execute in minecraft:the_nether run tp @s 8.5 70 8.5".into(),
                            permission: 4,
                            integrated: false,
                            quiet: false,
                        }
                    ));
                    let tp = game.test_level_teleport(
                        lp,
                        CONN,
                        Dim::Nether,
                        [8.5, 70.0, 8.5],
                        None,
                        sunrise_gameplay::teleport_transition::TeleportMotion::Stop,
                        None,
                    );
                    game.server.level_teleports.push(tp);
                    game.run_level_teleports(lp);
                }
                let mut windows = Vec::new();
                for packet in rx.try_iter() {
                    if let Out::Packet(packet) = packet {
                        let mut reader = Reader::new(&packet);
                        let id = reader.varint().unwrap();
                        assert_ne!(id, clientbound::RESPAWN);
                        if matches!(id, clientbound::OPEN_SCREEN | clientbound::CONTAINER_CLOSE) {
                            windows.push((id, reader.varint().unwrap()));
                        }
                    }
                }
                assert!(
                    matches!(windows.as_slice(),
                        [(clientbound::OPEN_SCREEN, open), (clientbound::CONTAINER_CLOSE, close)]
                            if open == close && *open != 0
                    ),
                    "via portal: {via_portal}, packets: {windows:?}"
                );
                let guest = game.server.lan.as_ref().unwrap().hub.guest(CONN).unwrap();
                assert_eq!(guest.dimension, Dim::Overworld.id());
                assert!(guest.menu.is_none());
            }
        })
        });
    });
}

#[test]
#[ignore = "daily"]
fn cross_dimension_command_trees_see_the_player_before_portal_and_command_moves() {
    type Reads = Arc<Mutex<Vec<(String, [f64; 3])>>>;
    struct Observe(Reads);
    #[mod_api::__subscriptions]
    impl Hooks for Observe {
        fn player_commands_sent(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::PlayerCommandsSentEvent<'_>,
        ) -> Option<mod_api::CommandTreeSelection> {
            assert_eq!(event.player.uuid(), UUID);
            self.0.lock().unwrap().push((
                event.player.dimension(host).unwrap().to_string(),
                event
                    .player
                    .body(host)
                    .unwrap()
                    .entity()
                    .position(host)
                    .unwrap(),
            ));
            None
        }
    }

    let reads = Reads::default();
    mod_platform::testing::with_mods(
        vec![ModEntry::new(
            "command_tree_travel",
            Box::new(Observe(reads.clone())),
        )]
        .into(),
        || {
            let role = ExecutionRole::DedicatedServer;
            for via_portal in [true, false] {
                with_server(role, |game| {
                    game.with_turn(|game, lp| {
                        if via_portal {
                            let portal = game
                                .pack
                                .assets
                                .registry
                                .default_state("minecraft:nether_portal")
                                .unwrap();
                            lp.common.lv.world.set(3, 64, 5, portal).unwrap();
                            lp.common.lv.world.set(3, 65, 5, portal).unwrap();
                            for _ in 0..100 {
                                if game.on_server_trip(CONN) {
                                    break;
                                }
                                game.tick_server_travel(lp);
                            }
                        } else {
                            run_as_player(
                                game,
                                lp,
                                role,
                                "execute in minecraft:the_nether run tp @s 0 64 0",
                            );
                        }
                        assert!(game.on_server_trip(CONN));
                        assert_eq!(
                            game.server
                                .lan
                                .as_ref()
                                .unwrap()
                                .hub
                                .guest(CONN)
                                .unwrap()
                                .dimension,
                            Dim::Nether.id()
                        );
                        assert_eq!(
                            std::mem::take(&mut *reads.lock().unwrap()),
                            [("minecraft:overworld".to_owned(), [3.5, 64.0, 5.5])],
                            "via portal: {via_portal}"
                        );
                    });
                });
            }
        },
    );
}

#[test]
#[ignore = "daily"]
fn a_nether_portal_trip_is_heard_once_on_every_server() {
    for role in SERVERS {
        heard_on(role, |game, heard| {
            game.with_turn(|game, lp| {
                let portal = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:nether_portal")
                    .unwrap();
                lp.common.lv.world.set(3, 64, 5, portal).unwrap();
                lp.common.lv.world.set(3, 65, 5, portal).unwrap();
                // `playersNetherPortalDefaultDelay` is 80 ticks for a survival player.
                for _ in 0..100 {
                    if game.on_server_trip(CONN) {
                        break;
                    }
                    game.tick_server_travel(lp);
                }
                assert!(
                    game.on_server_trip(CONN),
                    "{role:?}: the portal never took the player"
                );
                assert!(
                    heard.lock().unwrap().is_empty(),
                    "{role:?}: heard before the trip ended"
                );
                finish_trip(game, lp, Dim::Nether);
                assert_eq!(*heard.lock().unwrap(), overworld_to_nether(), "{role:?}");
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn a_command_teleport_into_the_nether_is_heard_once_on_every_server() {
    for role in SERVERS {
        heard_on(role, |game, heard| {
            game.with_turn(|game, lp| {
                run_as_player(
                    game,
                    lp,
                    role,
                    "execute in minecraft:the_nether run tp @s 0 64 0",
                );
                finish_trip(game, lp, Dim::Nether);
                assert_eq!(*heard.lock().unwrap(), overworld_to_nether(), "{role:?}");
            });
        });
    }
}

#[test]
#[ignore = "daily"]
fn player_tick_count_survives_teleports_and_deferred_arrivals() {
    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let entity = game.entity(lp, CONN).unwrap();
            parts(game, |body| {
                body.body.motion_mut().unwrap().health.tick_count = 17;
            });

            run_as_player(
                game,
                lp,
                ExecutionRole::DedicatedServer,
                "execute in minecraft:overworld run tp @s 8.5 70 8.5",
            );
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(17)
            );

            run_as_player(
                game,
                lp,
                ExecutionRole::DedicatedServer,
                "execute in minecraft:the_nether run tp @s 8.5 70 8.5",
            );
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(17)
            );
            finish_trip(game, lp, Dim::Nether);
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(17)
            );

            game.set_root_dim(lp, Dim::Nether).unwrap();
            game.as_player(lp, CONN, |_game, lp| {
                lp.common.pl.player.as_mut().unwrap().health.tick_count = 29;
            })
            .unwrap();
            run_as_player(
                game,
                lp,
                ExecutionRole::DedicatedServer,
                "execute in minecraft:overworld run tp @s 8.5 70 8.5",
            );
            finish_trip(game, lp, Dim::Overworld);
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(29)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn ordinary_end_exit_with_configured_respawn_keeps_player_tick_count() {
    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let entity = game.entity(lp, CONN).unwrap();
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(CONN)
                .unwrap()
                .player;
            crate::game::server_side::server_travel::credits_respawn_tests::set_respawn_point(
                game.server.players.get_mut(key).unwrap(),
                Some((Dim::Nether.id().to_owned(), [8, 70, 8], 0.0, 0.0, false)),
            );
            game.as_player(lp, CONN, |_game, lp| {
                lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
            })
            .unwrap();
            prepare_end_exit(game, lp, true);
            game.handle_server_portal(lp, CONN);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            place_anchor(game, lp, [8, 70, 8]);
            finish_trip(game, lp, Dim::Nether);
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(41)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_world_spawn_fallback_resets_player_tick_count() {
    if run_fresh_cases(
        "cut_layout::game::server_side::server_travel::changed_dimension_tests::credits_world_spawn_fallback_resets_player_tick_count",
        "SUNRISE_CREDITS_BODY_YAW_CHILD",
        &["credits"],
    ) {
        return;
    }
    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let entity = game.entity(lp, CONN).unwrap();
            game.as_player(lp, CONN, |_game, lp| {
                lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
            })
            .unwrap();
            assert_eq!(
                entity.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    650.0
                ),
                Ok(true)
            );
            prepare_end_exit(game, lp, false);
            game.handle_server_portal(lp, CONN);
            game.guest_respawn(lp, CONN);
            finish_trip(game, lp, Dim::Overworld);
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert_eq!(
                game.as_player(lp, CONN, |game, lp| entity.body_yaw(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                )),
                Some(Some(0.0))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_respawn_position_unchanged_resets_player_tick_count() {
    let mods = vec![ModEntry::new("keep-respawn", Box::new(KeepRespawn))].into();
    mod_platform::testing::with_mods(mods, || {
        with_server(ExecutionRole::DedicatedServer, |game| {
            game.with_turn(|game, lp| {
                let entity = game.entity(lp, CONN).unwrap();
                game.as_player(lp, CONN, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
                })
                .unwrap();
                prepare_end_exit(game, lp, false);
                game.handle_server_portal(lp, CONN);
                game.guest_respawn(lp, CONN);
                finish_trip(game, lp, Dim::Overworld);
                assert_eq!(
                    entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_missing_respawn_point_resets_player_tick_count() {
    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let entity = game.entity(lp, CONN).unwrap();
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(CONN)
                .unwrap()
                .player;
            crate::game::server_side::server_travel::credits_respawn_tests::set_respawn_point(
                game.server.players.get_mut(key).unwrap(),
                Some((Dim::Nether.id().to_owned(), [8, 70, 8], 0.0, 0.0, false)),
            );
            game.as_player(lp, CONN, |_game, lp| {
                lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
            })
            .unwrap();
            prepare_end_exit(game, lp, false);
            game.handle_server_portal(lp, CONN);
            game.guest_respawn(lp, CONN);
            finish_trip(game, lp, Dim::Overworld);
            assert_eq!(
                game.command_guest(CONN).unwrap().dimension,
                Dim::Overworld.id()
            );
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_respawn_position_redirect_resets_player_tick_count() {
    let mods = vec![ModEntry::new("move-respawn", Box::new(MoveRespawn))].into();
    mod_platform::testing::with_mods(mods, || {
        with_server(ExecutionRole::DedicatedServer, |game| {
            game.with_turn(|game, lp| {
                let entity = game.entity(lp, CONN).unwrap();
                game.as_player(lp, CONN, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
                })
                .unwrap();
                prepare_end_exit(game, lp, false);
                game.handle_server_portal(lp, CONN);
                game.guest_respawn(lp, CONN);
                finish_trip(game, lp, Dim::Overworld);
                assert_eq!(
                    entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_respawn_position_cross_dimension_resets_player_tick_count() {
    let mods = vec![ModEntry::new("cross-respawn", Box::new(CrossLevelRespawn))].into();
    mod_platform::testing::with_mods(mods, || {
        with_server(ExecutionRole::DedicatedServer, |game| {
            game.with_turn(|game, lp| {
                let entity = game.entity(lp, CONN).unwrap();
                game.as_player(lp, CONN, |_game, lp| {
                    lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
                })
                .unwrap();
                prepare_end_exit(game, lp, false);
                game.handle_server_portal(lp, CONN);
                game.guest_respawn(lp, CONN);
                finish_trip(game, lp, Dim::Nether);
                assert_eq!(
                    game.command_guest(CONN).unwrap().dimension,
                    Dim::Nether.id()
                );
                assert_eq!(
                    entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_restore_live_food_and_reapply_speed_to_the_replacement() {
    use sunrise_sim::effects::EffectInstance;
    with_prepared_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            prepare_end_exit(game, lp, false);
            parts(game, |body| {
                body.body.set_food(13, 2.5);
                let food = &mut body.body.motion_mut().unwrap().health.food;
                (food.exhaustion, food.timer) = (3.25, 19);
            });
            let host = game.server.lan.as_ref().unwrap();
            // The active effect can come from a save without an explicit attribute modifier.
            game.server
                .players
                .by_conn_mut(host, CONN)
                .unwrap()
                .common
                .potion_effects
                .add(EffectInstance::new("speed", 200, 1));
            game.handle_server_portal(lp, CONN);
            game.guest_respawn(lp, CONN);
            finish_trip(game, lp, Dim::Overworld);
            let host = game.server.lan.as_ref().unwrap();
            let record = game.server.players.by_conn(host, CONN).unwrap();
            let body = record.body_view().body.motion().unwrap();
            let food = &body.health.food;
            assert_eq!(
                (food.food, food.saturation, food.exhaustion, food.timer),
                (13, 2.5, 3.25, 19)
            );
            assert_eq!(
                record.common.potion_effects.get("speed").unwrap().amplifier,
                1
            );
            let modifier = body
                .attributes
                .modifiers("minecraft:movement_speed")
                .unwrap()
                .iter()
                .find(|modifier| modifier.id() == "minecraft:effect.speed")
                .unwrap();
            assert_eq!(modifier.amount(), f64::from(0.2f32) * 2.0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn credits_configured_respawn_keeps_permanent_player_attributes() {
    use sunrise_world::attributes::{Modifier, Operation};

    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let key = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(CONN)
                .unwrap()
                .player;
            crate::game::server_side::server_travel::credits_respawn_tests::set_respawn_point(
                game.server.players.get_mut(key).unwrap(),
                Some((Dim::Nether.id().to_owned(), [8, 70, 8], 0.0, 0.0, false)),
            );
            game.as_player(lp, CONN, |_game, lp| {
                let player = lp.common.pl.player.as_mut().unwrap();
                let key = player.attributes.key("minecraft:step_height").unwrap();
                let handle = player.attributes.get_instance(Some(key)).unwrap().unwrap();
                let modifier =
                    Modifier::new("test:credits_step", 0.4, Operation::AddValue).unwrap();
                player
                    .attributes
                    .edit(&handle, |value, observer| {
                        value.add_permanent(modifier, observer)
                    })
                    .unwrap();
            })
            .unwrap();
            prepare_end_exit(game, lp, false);
            game.handle_server_portal(lp, CONN);
            game.guest_respawn(lp, CONN);
            game.set_root_dim(lp, Dim::Nether).unwrap();
            place_anchor(game, lp, [8, 70, 8]);
            finish_trip(game, lp, Dim::Nether);
            let step_height = game
                .as_player(lp, CONN, |_game, lp| {
                    lp.common
                        .pl
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:step_height")
                        .unwrap()
                })
                .unwrap();
            // PlayerMotion's default step height is 0.6; restore_all reapplies the
            // permanent +0.4 modifier, yielding the 1.0 covered by playerdata tests.
            assert!((step_height - 1.0).abs() < 1.0e-9);
        });
    });
}

#[test]
#[ignore = "daily"]
fn dimension_arrival_observes_the_same_players_raw_body_yaw() {
    struct Arrival(Arc<Mutex<Vec<f32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Arrival {
        fn player_changed_dimension(
            &self,
            host: &mut dyn ServerHost,
            _: &mut PlayerChangedDimensionEvent<'_>,
        ) {
            let player = host.players().acting_player().unwrap();
            self.0
                .lock()
                .unwrap()
                .push(player.body(host).unwrap().entity().body_yaw(host).unwrap());
        }
    }

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mods = vec![ModEntry::new(
        "arrival-yaw",
        Box::new(Arrival(recorded.clone())),
    )]
    .into();
    let role = ExecutionRole::DedicatedServer;
    mod_platform::testing::with_mods(mods, || {
        with_server(role, |game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                let entity = game.entity(lp, CONN).unwrap();
                assert_eq!(
                    entity.set_body_yaw(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        -725.0
                    ),
                    Ok(true)
                );
                run_as_player(
                    game,
                    lp,
                    role,
                    "execute in minecraft:the_nether run tp @s 8.5 70 8.5 30 0",
                );
                if game.on_server_trip(CONN) {
                    finish_trip(game, lp, Dim::Nether);
                }
                assert_eq!(*recorded.lock().unwrap(), [-725.0]);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn death_respawn_starts_a_new_player_tick_count() {
    with_server(ExecutionRole::DedicatedServer, |game| {
        game.with_turn(|game, lp| {
            let entity = game.entity(lp, CONN).unwrap();
            game.as_player(lp, CONN, |_game, lp| {
                lp.common.pl.player.as_mut().unwrap().health.tick_count = 41;
            })
            .unwrap();
            assert_eq!(
                entity.set_body_yaw(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    650.0
                ),
                Ok(true)
            );
            parts(game, |body| body.death.dead = true);
            game.guest_respawn(lp, CONN);
            assert_eq!(
                entity.tick_count(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(0)
            );
            assert_eq!(
                game.as_player(lp, CONN, |game, lp| entity.body_yaw(
                    &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                )),
                Some(Some(0.0))
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn an_end_gateway_jump_within_the_level_is_not_heard_on_any_server() {
    for role in SERVERS {
        heard_on(role, |game, heard| {
            game.with_turn(|game, lp| {
            game.build_registries();
            run_as_player(
                game,
                lp, role,
                "setblock 3 64 5 minecraft:end_gateway{exit_portal:[I;40,64,40],ExactTeleport:0b}",
            );
            // Not exact: the player waits for the exit's chunks, then lands near it.
            game.start_gateway_trip(lp, CONN, [3, 64, 5]);
            finish_trip(game, lp, Dim::Overworld);
            let at = view(game, |body| body.body.position());
            assert!(
                (at[0] - 40.5).hypot(at[2] - 40.5) < 16.0,
                "{role:?}: the jump landed at {at:?}"
            );
            assert!(heard.lock().unwrap().is_empty(), "{role:?}: {heard:?}");
        });
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
