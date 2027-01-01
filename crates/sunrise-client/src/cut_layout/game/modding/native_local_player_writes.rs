#![cfg(test)]

#[cfg(test)]
mod tests {

    use mod_api::{ClientHost, HostSide, LevelRef};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use sunrise_client_gameplay::game::client_side::ClientAtRef;
    use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1;
    use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1;
    use sunrise_gameplay_common::game::test_fixtures::run_fresh_cases;
    use sunrise_protocol::packets::play;
    use {
        crate::game::server_side::native_entity_refs::tests::with_client_game,
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
    };

    fn entity_key(
        lp: &sunrise_client_gameplay::game::ClientTurn,
        id: u32,
    ) -> Option<sunrise_sim::store::key::EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// Writes a velocity and a ground flag before the local player's tick, and records what
    /// the tick left of them.
    struct Boots {
        velocity: [f64; 3],
        saw: Arc<Mutex<Vec<(Vec<bool>, [f64; 3])>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Boots {
        fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
            let HostSide::Client(host) = host else {
                return;
            };
            if host.local_player() != Some(event.player) {
                return;
            }
            let local = event.player.body(&*host).unwrap().entity();
            let wrote = vec![
                local.set_delta_movement(host, self.velocity).is_ok(),
                local.set_on_ground(host, true).is_ok(),
                local.set_delta_movement(host, [f64::NAN, 0.0, 0.0]).is_ok(),
            ];
            self.saw.lock().unwrap().push((wrote, self.velocity));
        }
    }

    /// A client of a server whose local player is loaded, in the air over an empty chunk.
    /// Returns the server end's reader, what the client sends.
    fn loaded_client(
        game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
        lp: &mut sunrise_client_gameplay::game::ClientTurn,
    ) -> sunrise_protocol::connection::ConnReader {
        game.options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
        let (client, server) = sunrise_protocol::connection::Pipe::pair();
        game.connect_local(lp, client, "writes").unwrap();
        let remote = game.client.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.profile = 456;
        remote.entity_id = 42;
        remote.loaded_sent = true;
        let mut player = sunrise_sim::motion::PlayerMotion::new(
            game.common.motion,
            sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
        );
        player.entity_id = remote.entity_id;
        lp.common.pl.player.set_live(player);
        game.client.streaming.insert_remote(
            &mut lp.common.lv.world,
            sunrise_level::chunk::Chunk::empty(0, 0),
        );
        sunrise_protocol::connection::Connection::local(server)
            .split()
            .0
    }

    #[test]
    #[ignore = "daily"]
    fn client_tick_body_yaw_writes_feed_local_living_render_state() {
        if run_fresh_cases(
            "cut_layout::game::client_side::native_local_player_writes::tests::client_tick_body_yaw_writes_feed_local_living_render_state",
            "SUNRISE_CLIENT_BODY_YAW_CASE",
            &["frame"],
        ) {
            return;
        }
        struct Turns(Arc<Mutex<Vec<f32>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Turns {
            fn client_tick_post(
                &self,
                host: &mut dyn ClientHost,
                _: &mut mod_api::ClientTickPostEvent,
            ) {
                let player = host.local_player().unwrap();
                let stale = mod_api::__private::game::player_ref(
                    mod_api::WorldEpoch::new(player.epoch().get() + 1),
                    mod_api::PlayerRecord::new(42).unwrap(),
                    player.uuid(),
                );
                assert_eq!(stale.set_body_yaw(host, -100.0), Ok(false));
                assert_eq!(
                    stale
                        .body(&*host)
                        .and_then(|body| body.entity().body_yaw(&*host)),
                    None
                );
                assert_eq!(
                    player.body(&*host).unwrap().entity().body_yaw(&*host),
                    Some(0.0)
                );
                assert_eq!(player.set_body_yaw(host, 75.0), Ok(true));
                assert_eq!(
                    player.body(&*host).unwrap().entity().body_yaw(&*host),
                    Some(75.0)
                );
            }
            fn render_living_pre(
                &self,
                _: &dyn ClientHost,
                event: &mut mod_api::RenderLivingPreEvent<'_>,
            ) -> mod_api::Flow {
                self.0.lock().unwrap().push(event.entity.body_yaw);
                mod_api::Flow::Continue
            }
        }
        let turns = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "yaw-frame",
            Box::new(Turns(turns.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    loaded_client(game, lp);
                    game.client.camera_type =
                        sunrise_level::camera_math::CameraType::ThirdPersonBack;
                    lp.common.pl.player.clear();
                    game.remote_teleport(
                        lp,
                        &sunrise_protocol::packets::play::PlayerPosition {
                            teleport: 1,
                            position: [0.5, 64.0, 0.5],
                            delta: [0.0; 3],
                            yaw: 15.0,
                            pitch: 0.0,
                            relatives: 0,
                        },
                    )
                    .unwrap();
                    let old = game.local_player().unwrap();
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        Some(0.0)
                    );
                    assert_eq!(game.client.player_model_old.unwrap().body_yaw, 0.0);
                    game.previous_position = lp.common.pl.player.as_ref().unwrap().position;
                    game.tick_player_model(lp);
                    game.native_client_tick_post(lp);
                    game.prepare_entity_culling(lp);
                    let camera = glam::DVec3::new(0.5, 64.0, -4.5);
                    game.player_model_geometry(lp, camera, 0.5, &mut Vec::new());
                    assert_eq!(*turns.lock().unwrap(), [37.5]);
                    let model = game.client.player_model.as_ref().unwrap();
                    let (local, _) = game.client.replicas.local().unwrap();
                    let model_yaw = game.client.replica_store.view().base(local).unwrap().yaw;
                    assert_eq!(
                        (
                            lp.common.pl.yaw,
                            model_yaw,
                            model.head_yaw,
                            game.client.player_model_old.unwrap().body_yaw
                        ),
                        (15.0, 15.0, 15.0, 0.0)
                    );

                    use sunrise_protocol::packets::play::{AddEntity, Clientbound, SetPassengers};
                    let set_passengers =
                        |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                         lp: &mut sunrise_client_gameplay::game::ClientTurn,
                         vehicle,
                         passengers| {
                            game.handle_packet(
                                lp,
                                Clientbound::SetPassengers(SetPassengers {
                                    vehicle,
                                    passengers,
                                }),
                            )
                            .unwrap();
                        };
                    game.spawn_entity(lp, 43, "minecraft:pig", [0.5, 64.0, 0.5], [55.0, 0.0, 55.0]);
                    let key = entity_key(lp, 43).unwrap();
                    let mount = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                    mount.body_yaw = 55.0;
                    game.client
                        .replicas
                        .live_pose_mut(key)
                        .unwrap()
                        .old_body_yaw = 35.0;
                    set_passengers(game, lp, 43, vec![42]);
                    // The packet changed the vehicle, but the player hasn't ticked.
                    game.prepare_entity_culling(lp);
                    game.player_model_geometry(lp, camera, 0.5, &mut Vec::new());
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        Some(75.0)
                    );
                    assert_eq!(*turns.lock().unwrap(), [37.5, 45.0]);
                    game.tick_remote_player(lp, false, false).unwrap();

                    assert_eq!(
                        old.set_body_yaw(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            },
                            75.0
                        ),
                        Ok(true)
                    );
                    let before = lp.common.pl.player.as_ref().unwrap().position.z;
                    let mount_key = game.client.replicas.key_by_wire_i32(43).unwrap();
                    let mut mount_at = game
                        .client
                        .replica_store
                        .base(mount_key)
                        .unwrap()
                        .position();
                    mount_at.z += 3.0;
                    let mut edit = game.client.replica_store.edit();
                    let _ = edit.set_position(
                        sunrise_sim::store::occupant::ClientOccupant(mount_key),
                        mount_at,
                    );
                    edit.commit();
                    game.tick_remote_player(lp, false, false).unwrap();
                    assert_eq!(
                        lp.common.pl.player.as_ref().unwrap().position.z,
                        before + 3.0
                    );
                    // No horizontal movement in the rider's own tick. A turn toward the
                    // seat delta would instead blend toward its south-facing course.
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        Some(65.0)
                    );
                    set_passengers(game, lp, 43, Vec::new());
                    game.prepare_entity_culling(lp);
                    game.player_model_geometry(lp, camera, 1.0, &mut Vec::new());
                    assert_eq!(*turns.lock().unwrap(), [37.5, 45.0, 65.0]);

                    let stand_type = game
                        .client
                        .remote
                        .as_ref()
                        .unwrap()
                        .builtin
                        .get("minecraft:entity_type")
                        .unwrap()
                        .id("minecraft:armor_stand")
                        .unwrap();
                    game.handle_packet(
                        lp,
                        Clientbound::AddEntity(AddEntity {
                            id: 45,
                            uuid: 45,
                            kind: stand_type,
                            position: [0.5, 64.0, 3.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 32, // 45 degrees
                            data: 0,
                        }),
                    )
                    .unwrap();
                    // The first frame uses the head-derived body samples, not either
                    // view sample; no tick has synchronized the stand's angles yet.
                    set_passengers(game, lp, 45, vec![42]);
                    game.prepare_entity_culling(lp);
                    game.player_model_geometry(lp, camera, 0.5, &mut Vec::new());
                    assert_eq!(*turns.lock().unwrap(), [37.5, 45.0, 65.0, 45.0]);
                    let stand_key = entity_key(lp, 45).unwrap();
                    let stand = lp.common.lv.bodies.armor_stands.get(stand_key).unwrap();
                    let stand_yaw = lp.common.lv.store.base(stand_key).unwrap().yaw;
                    assert_eq!((stand_yaw, stand.previous_yaw), (0.0, 0.0));

                    let at = lp.common.pl.player.as_ref().unwrap().position;
                    game.spawn_entity(lp, 44, "minecraft:oak_boat", [at.x, at.y, at.z], [0.0; 3]);
                    let boat_key = entity_key(lp, 44).unwrap();
                    lp.common.lv.bodies.boats.insert(
                        boat_key,
                        sunrise_gameplay_common::game::boats_common::Boat::new(
                            "oak".into(),
                            at,
                            385.0,
                        ),
                    );
                    game.seat_local_on(44);
                    game.tick_player_model(lp);
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        Some(385.0)
                    );
                    game.prepare_entity_culling(lp);
                    game.player_model_geometry(lp, camera, 1.0, &mut Vec::new());
                    assert_eq!(*turns.lock().unwrap(), [37.5, 45.0, 65.0, 45.0, 25.0]);
                    assert_eq!(
                        old.set_body_yaw(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            },
                            50.0
                        ),
                        Ok(true)
                    );
                    game.turn_player(lp, 1.0, 0.0);
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        Some(385.0)
                    );
                    game.remove_local_player_body(lp);
                    assert_eq!(
                        {
                            let at = ClientAtRef { g: game, lp: &*lp };
                            old.body(&at).unwrap().entity().body_yaw(&at)
                        },
                        None
                    );
                    assert_eq!(
                        old.set_body_yaw(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            },
                            90.0
                        ),
                        Ok(false)
                    );
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn frame_tick_rate_reads_the_displayed_levels_configured_rate() {
        use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
        use sunrise_protocol::{
            connection::Pipe,
            packets::play::{self, Clientbound as C},
        };

        if run_fresh_cases(
            "cut_layout::game::client_side::native_local_player_writes::tests::frame_tick_rate_reads_the_displayed_levels_configured_rate",
            "SUNRISE_CLIENT_TICK_RATE_CASE",
            &["level"],
        ) {
            return;
        }
        type Observation = (Option<f32>, Option<f32>);
        #[derive(Default)]
        struct Rates {
            original: Option<LevelRef>,
            pre: Vec<Observation>,
            post: Vec<Observation>,
        }
        impl Rates {
            fn read(&self, host: &dyn ClientHost) -> Observation {
                let read = |level: Option<LevelRef>| {
                    level.and_then(|level| level.tick_rate(host).unwrap())
                };
                let level = host
                    .level("minecraft:overworld")
                    .or_else(|| host.level("minecraft:the_nether"));
                (read(level), read(self.original))
            }
        }
        struct RateFrames(Arc<Mutex<Rates>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for RateFrames {
            fn render_frame_pre(
                &self,
                host: &mut dyn ClientHost,
                _: &mut mod_api::RenderFramePreEvent,
            ) {
                let mut state = self.0.lock().unwrap();
                let observation = state.read(host);
                state.pre.push(observation);
            }
            fn render_frame_post(
                &self,
                host: &mut dyn ClientHost,
                _: &mut mod_api::RenderFramePostEvent,
            ) {
                let mut state = self.0.lock().unwrap();
                let observation = state.read(host);
                state.post.push(observation);
            }
        }
        let saw = Arc::new(Mutex::new(Rates::default()));
        let mods = vec![mod_api::ModEntry::new(
            "rate-frame",
            Box::new(RateFrames(saw.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "rate").unwrap();
                let spawn = play::SpawnInfo {
                    dimension_type: 0,
                    dimension: "minecraft:overworld".into(),
                    seed: 0,
                    game_type: 0,
                    previous_game_type: None,
                    debug: false,
                    flat: false,
                    last_death: None,
                    portal_cooldown: 0,
                    sea_level: 63,
                };
                game.handle_packet(lp, C::Login(play::Login {
                    player_id: 7,
                    hardcore: false,
                    levels: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
                    max_players: 1,
                    chunk_radius: 2,
                    simulation_distance: 2,
                    reduced_debug_info: false,
                    show_death_screen: true,
                    limited_crafting: false,
                    spawn: spawn.clone(),
                    online_mode: false,
                    enforces_secure_chat: false,
                }))
                .unwrap();
                saw.lock().unwrap().original = game.native_client_level();
                let frame = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>, lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                    game.native_render_frame_pre(lp, Duration::ZERO, 0.5, 0.5);
                    game.finish_render_frame(lp, Duration::ZERO);
                };
                frame(game, lp);
                for (rate, frozen) in [(37.5, false), (11.25, true)] {
                    game.handle_packet(lp, C::TickingState(play::TickingState { rate, frozen }))
                        .unwrap();
                    frame(game, lp);
                }
                game.handle_packet(lp, C::Respawn(play::Respawn {
                    spawn: play::SpawnInfo {
                        dimension: "minecraft:the_nether".into(),
                        ..spawn
                    },
                    keep: 0,
                }))
                .unwrap();
                frame(game, lp);
                game.leave_server(lp, None).unwrap();
                assert!(game.client.title.0.is_some());
                frame(game, lp);
            });
            });
        });
        let expected = [
            (Some(20.0), Some(20.0)),
            (Some(37.5), Some(37.5)),
            (Some(11.25), Some(11.25)),
            (Some(20.0), None),
            (None, None),
        ];
        let saw = saw.lock().unwrap();
        assert_eq!(saw.pre, expected);
        assert_eq!(saw.post, expected);
    }

    #[test]
    #[ignore = "daily"]
    fn a_velocity_written_before_the_tick_is_what_the_tick_moves_by() {
        let saw = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "boots",
            Box::new(Boots {
                velocity: [0.25, 0.0, 0.0],
                saw: Arc::clone(&saw),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    loaded_client(game, lp);
                    let local = game
                        .local_player()
                        .unwrap()
                        .body(&ClientAtRef { g: game, lp: &*lp })
                        .unwrap()
                        .entity();
                    // The write itself sets the flag, either way, before any tick can overwrite it.
                    for flag in [true, false, true] {
                        lp.common.pl.player.as_mut().unwrap().ground.on_ground = !flag;
                        assert_eq!(game.entity_set_on_ground(lp, local, flag), Ok(()));
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().ground.on_ground, flag);
                    }
                    let before = lp.common.pl.player.as_ref().unwrap().position;
                    game.tick_remote(lp).unwrap();
                    let body = lp.common.pl.player.as_ref().unwrap();
                    let heard = saw.lock().unwrap();
                    assert_eq!(heard.len(), 1, "the hook fires once a tick");
                    assert_eq!(
                        heard[0].0,
                        [true, true, false],
                        "a finite velocity and the flag are written, a NaN is refused"
                    );
                    let moved = body.position.x - before.x;
                    assert!((moved - 0.25).abs() < 1.0e-9, "moved {moved}");
                    assert!(!body.ground.on_ground, "the move set the flag from the air");
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_local_displacement_stops_at_a_wall_and_reports_how_far_it_moved() {
        struct Push(Arc<Mutex<Option<[f64; 3]>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Push {
            fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
                if let HostSide::Client(host) = host
                    && host.local_player() == Some(event.player)
                {
                    let local = event.player.body(&*host).unwrap().entity();
                    *self.0.lock().unwrap() = Some(
                        local
                            .move_by(host, [3.0, 0.0, 0.0], mod_api::MoveCause::SelfMovement)
                            .unwrap(),
                    );
                }
            }
        }

        let moved = Arc::new(Mutex::new(None));
        let mods = vec![mod_api::ModEntry::new(
            "push",
            Box::new(Push(Arc::clone(&moved))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    loaded_client(game, lp);
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    for y in 63..67 {
                        lp.common.lv.world.set(2, y, 0, stone).unwrap();
                    }
                    game.tick_remote(lp).unwrap();
                    // Standing players are 0.6 blocks wide. Their right edge stops at x = 2.
                    let stopped_at = 2.0 - f64::from(0.6_f32 / 2.0);
                    assert_eq!(*moved.lock().unwrap(), Some([stopped_at - 0.5, 0.0, 0.0]));
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().position.x, stopped_at);
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resetting_a_local_fall_discards_the_distance_before_landing() {
        use crate::game::server_side::native_entity_refs::tests::with_client_game;
        use mod_api::ClientHost;
        use sunrise_sim::{
            landing::{FallEvent, SceneSound},
            motion::MotionEvent,
        };

        with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                let local = game
                    .local_player()
                    .unwrap()
                    .body(&ClientAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .entity();
                let stale = mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(local.epoch().get() + 1),
                    local.id(),
                    mod_api::Incarnation::ENTITY,
                );
                assert_eq!(
                    stale.reset_fall_distance(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                            as &mut dyn ClientHost
                    ),
                    Err(mod_api::MoveWriteError::Stale)
                );
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(0, 57, 0, stone).unwrap();

                for reset in [true, false] {
                    let player = lp.common.pl.player.as_mut().unwrap();
                    player.client_side = true;
                    player.position.y = 64.0;
                    player.ground.on_ground = false;
                    player.fall_distance = 0.0;
                    player.events.clear();
                    let health = player.health.health();
                    let host: &mut dyn ClientHost =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(
                        local.move_by(host, [0.0, -5.0, 0.0], mod_api::MoveCause::SelfMovement),
                        Ok([0.0, -5.0, 0.0])
                    );
                    assert_eq!(lp.common.pl.player.as_ref().unwrap().fall_distance, 5.0);
                    if reset {
                        let host: &mut dyn ClientHost =
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp,
                            };
                        assert_eq!(local.reset_fall_distance(host), Ok(()));
                        assert_eq!(lp.common.pl.player.as_ref().unwrap().fall_distance, 0.0);
                    }
                    let host: &mut dyn ClientHost =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(
                        local.move_by(host, [0.0, -2.0, 0.0], mod_api::MoveCause::SelfMovement),
                        Ok([0.0, -1.0, 0.0])
                    );
                    let player = lp.common.pl.player.as_ref().unwrap();
                    assert!(player.ground.on_ground);
                    assert_eq!(player.health.health(), health);
                    if reset {
                        assert!(!player.events.iter().any(|event| {
                            matches!(
                                event,
                                MotionEvent::Fall(
                                    FallEvent::Sound { .. } | FallEvent::BlockFallSound { .. }
                                )
                            )
                        }));
                    } else {
                        assert!(player.events.iter().any(|event| {
                            matches!(
                                event,
                                MotionEvent::Fall(FallEvent::Sound {
                                    sound: SceneSound::SmallFall,
                                    ..
                                })
                            )
                        }));
                    }
                }
                lp.common.pl.player.clear();
                assert_eq!(
                    local.reset_fall_distance(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                            as &mut dyn ClientHost
                    ),
                    Err(mod_api::MoveWriteError::Unavailable)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_local_displacement_respects_collider_exemptions_when_moving_and_sneaking() {
        use sunrise_core::geometry::{
            Aabb, Vec3,
            oriented::{ColliderBoxes, Frame, OrientedCollider},
        };
        use sunrise_world::moving_colliders::{Placed, Prepared, Scope};

        crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                let start = lp.common.pl.player.as_ref().unwrap().position;
                let player_id = game.own_entity_id(lp) as u32;
                let level = game.client_collider_level().unwrap();
                let local = game
                    .local_player()
                    .unwrap()
                    .body(&ClientAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .entity();
                let mut sweep = |min: Vec3, size: Vec3, sneaking: bool, exempt: bool| {
                    let player = lp.common.pl.player.as_mut().unwrap();
                    player.position = start;
                    player.shift_key_down = sneaking;
                    player.ground.on_ground = sneaking;
                    let _scope = Scope::enter_level(
                        Some(level),
                        Prepared::new(vec![Placed {
                            id: 900,
                            collider: OrientedCollider::new(
                                Frame::translation(min),
                                Arc::new(ColliderBoxes::new(vec![Aabb::new(Vec3::ZERO, size)])),
                            ),
                            exempt: if exempt {
                                vec![900, player_id]
                            } else {
                                vec![900]
                            },
                        }]),
                    );
                    game.entity_move_by(
                        lp,
                        local,
                        [2.0, 0.0, 0.0],
                        mod_api::MoveCause::SelfMovement,
                    )
                    .unwrap()
                };

                let wall = Vec3::new(1.5, 63.0, 0.0);
                let wall_size = Vec3::new(1.0, 4.0, 1.0);
                assert_eq!(sweep(wall, wall_size, false, true), [2.0, 0.0, 0.0]);
                let to_wall = 1.5 - 0.5 - f64::from(0.6_f32 / 2.0);
                assert_eq!(sweep(wall, wall_size, false, false), [to_wall, 0.0, 0.0]);

                // Only the collider below the destination could provide support. Sneaking
                // leaves the player in place when it doesn't count for this player.
                let platform = Vec3::new(2.0, 63.0, 0.0);
                let platform_size = Vec3::new(1.0, 0.875, 1.0);
                assert_eq!(sweep(platform, platform_size, true, true), [0.0; 3]);
                assert_eq!(sweep(platform, platform_size, true, false), [2.0, 0.0, 0.0]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn local_displacements_out_and_back_notify_both_section_crossings() {
        type Crossing = ([i32; 3], [i32; 3], [f64; 3], Option<bool>);
        #[derive(Default)]
        struct Walk(Arc<Mutex<Vec<Crossing>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Walk {
            fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
                if let HostSide::Client(host) = host
                    && host.local_player() == Some(event.player)
                {
                    let local = event.player.body(&*host).unwrap().entity();
                    assert_eq!(local.set_on_ground(host, true), Ok(()));
                    assert_eq!(
                        local.move_by(host, [16.0, 0.0, 0.0], mod_api::MoveCause::SelfMovement),
                        Ok([16.0, 0.0, 0.0])
                    );
                    assert_eq!(self.0.lock().unwrap().len(), 1);
                    assert_eq!(local.on_ground(host), Some(false));
                    assert_eq!(
                        local.move_by(host, [-16.0, 0.0, 0.0], mod_api::MoveCause::SelfMovement),
                        Ok([-16.0, 0.0, 0.0])
                    );
                    assert_eq!(self.0.lock().unwrap().len(), 2);
                }
            }

            fn entity_entering_section(
                &self,
                host: HostSide<'_>,
                event: &mut mod_api::EntityEnteringSectionEvent,
            ) {
                if let HostSide::Client(host) = host
                    && let Some(player) = host.local_player()
                    && player
                        .body(&*host)
                        .is_some_and(|body| body.entity() == event.entity)
                {
                    assert_eq!(
                        event.entity.residency(host),
                        mod_api::EntityResidency::InPlace
                    );
                    assert_eq!(
                        player
                            .body(&*host)
                            .unwrap()
                            .entity()
                            .reset_fall_distance(host),
                        Err(mod_api::MoveWriteError::Unavailable),
                    );
                    assert!(host.client_executor().is_none());
                    self.0.lock().unwrap().push((
                        event.old_section,
                        event.new_section,
                        event.entity.position(host).unwrap(),
                        event.entity.on_ground(host),
                    ));
                }
            }
        }

        let walk = Walk::default();
        let crossings = Arc::clone(&walk.0);
        let mods = vec![mod_api::ModEntry::new("walk", Box::new(walk))].into();
        mod_platform::testing::with_mods(mods, || {
            crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    loaded_client(game, lp);
                    // Keep the tick's normal gravity away from a section boundary.
                    lp.common.pl.player.as_mut().unwrap().position.y = 64.5;
                    game.client.streaming.insert_remote(
                        &mut lp.common.lv.world,
                        sunrise_level::chunk::Chunk::empty(1, 0),
                    );
                    game.tick_remote(lp).unwrap();
                    assert_eq!(
                        *crossings.lock().unwrap(),
                        [
                            ([0, 4, 0], [1, 4, 0], [16.5, 64.5, 0.5], Some(true)),
                            ([1, 4, 0], [0, 4, 0], [0.5, 64.5, 0.5], Some(false))
                        ],
                    );
                });
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn with_no_player_of_its_own_both_writes_answer_false() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                let local = game
                    .local_player()
                    .unwrap()
                    .body(&ClientAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .entity();
                lp.common.pl.player.clear();
                assert_eq!(
                    game.entity_set_delta_movement(lp, local, [0.0; 3]),
                    Err(mod_api::MoveWriteError::Unavailable)
                );
                assert_eq!(
                    game.entity_set_on_ground(lp, local, true),
                    Err(mod_api::MoveWriteError::Unavailable)
                );
                assert!(!game.start_local_player_gliding(lp));
                assert_eq!(
                    game.entity_move_by(
                        lp,
                        local,
                        [1.0, 0.0, 0.0],
                        mod_api::MoveCause::SelfMovement
                    ),
                    Err(mod_api::MoveWriteError::Unavailable)
                );
            });
        });
    }

    /// A client whose connection completed login and configuration, with its player loaded.
    fn loaded_menu_client(
        game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
        lp: &mut sunrise_client_gameplay::game::ClientTurn,
    ) -> sunrise_protocol::connection::ConnReader {
        let (peer, _writer) = crate::game::remote::tests::connect_menu_test(game, lp);
        crate::game::remote::tests::spawn_menu_test(game, lp);
        let remote = game.client.remote.as_mut().unwrap();
        remote.loaded_sent = true;
        let mut player = sunrise_sim::motion::PlayerMotion::new(
            game.common.motion,
            sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
        );
        player.entity_id = remote.entity_id;
        lp.common.pl.player.set_live(player);
        game.client.streaming.insert_remote(
            &mut lp.common.lv.world,
            sunrise_level::chunk::Chunk::empty(0, 0),
        );
        peer
    }

    #[test]
    #[ignore = "daily"]
    fn start_local_player_gliding_from_the_tick_pre_hook_reports_the_start() {
        struct Start;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Start {
            fn player_tick_pre(&self, host: HostSide<'_>, event: &mut mod_api::PlayerTickPreEvent) {
                if let HostSide::Client(host) = host
                    && host.local_player() == Some(event.player)
                {
                    assert!(host.start_local_player_gliding());
                }
            }
        }
        let mods = vec![mod_api::ModEntry::new("start", Box::new(Start))].into();
        mod_platform::testing::with_mods(mods, || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let mut peer = loaded_menu_client(game, lp);
                    lp.common.pl.player.as_mut().unwrap().fall_flying = false;
                    game.tick_remote(lp).unwrap();
                    assert!(lp.common.pl.player.as_ref().unwrap().fall_flying);
                    peer.set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut seen = 0;
                    loop {
                        let (id, body) = peer.recv().unwrap_or_else(|e| {
                            panic!("no START_FALL_FLYING after {seen} packets: {e}")
                        });
                        seen += 1;
                        if let Ok(play::Serverbound::PlayerCommand(command)) =
                            play::Serverbound::decode(id, &body)
                            && command.action == 6
                        {
                            assert_eq!(command.data, 0);
                            break;
                        }
                    }
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn player_collision_flags_distinguish_a_ceiling_from_the_floor_and_a_wall() {
        use sunrise_core::geometry::Vec3;
        use sunrise_level::chunk::Chunk;
        use sunrise_sim::motion::PlayerMotion;
        use sunrise_world::entity_move::MoverType;
        use {
            crate::game::server_side::native_entity_refs::tests::with_client_game,
            sunrise_client_gameplay::game::client_side::ClientAtRef,
            sunrise_gameplay::game::native_entity_refs::tests::bind_local_player,
            sunrise_gameplay::game::server_side::ServerAtRef,
        };

        macro_rules! check {
            ($game:expr, $lp:expr, $at_ref:ident) => {{
                let game = &mut *$game;
                let lp = &mut *$lp;
                let player =
                    sunrise_gameplay_common::game::native_server::NativeServerGameExt1::player(
                        &*game, &*lp, 456,
                    )
                    .unwrap();
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(0, 63, 0, stone).unwrap();
                lp.common.lv.world.set(0, 66, 0, stone).unwrap();
                lp.common.lv.world.set(2, 64, 0, stone).unwrap();

                let mut move_and_read = |movement| {
                    game.move_local_player(lp, MoverType::SelfMovement, movement, false)
                        .unwrap();
                    player
                        .collision_flags(&$at_ref {
                            g: &*game,
                            lp: &*lp,
                        })
                        .unwrap()
                        .unwrap()
                };
                let ceiling = move_and_read(Vec3::new(0.0, 1.0, 0.0));
                assert!(ceiling.vertical);
                assert!(!ceiling.vertical_below);
                assert!(!ceiling.horizontal);

                let floor = move_and_read(Vec3::new(0.0, -1.0, 0.0));
                assert!(floor.vertical);
                assert!(floor.vertical_below);
                assert!(!floor.horizontal);

                let wall = move_and_read(Vec3::new(3.0, 0.0, 0.0));
                assert!(wall.horizontal);
                assert!(!wall.minor_horizontal);
            }};
        }

        with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                check!(game, lp, ClientAtRef);
            });
        });
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
                bind_local_player(game, lp, 42, 456);
                lp.lv
                    .streaming
                    .insert_remote(&mut lp.common.lv.world, Chunk::empty(0, 0));
                check!(game, lp, ServerAtRef);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn local_displacements_refuse_bad_deltas_and_players_held_in_place() {
        crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                let local = game
                    .local_player()
                    .unwrap()
                    .body(&ClientAtRef { g: game, lp: &*lp })
                    .unwrap()
                    .entity();
                let before = lp.common.pl.player.as_ref().unwrap().position;
                for x in [f64::NAN, f64::INFINITY, -f64::INFINITY] {
                    assert_eq!(
                        game.entity_move_by(
                            lp,
                            local,
                            [x, 0.0, 0.0],
                            mod_api::MoveCause::SelfMovement
                        ),
                        Err(mod_api::MoveWriteError::NotFinite)
                    );
                }
                assert_eq!(lp.common.pl.player.as_ref().unwrap().position, before);
                // Non-vanilla caps and riding/sleeping/dead gates are removed: vanilla Entity.move
                // accepts finite deltas without refusing those states.
                game.spawn_entity(lp, 43, "minecraft:pig", [0.5, 64.0, 0.5], [0.0; 3]);
                game.seat_local_on(43);
                assert_eq!(
                    game.entity_move_by(
                        lp,
                        local,
                        [1.0, 0.0, 0.0],
                        mod_api::MoveCause::SelfMovement
                    ),
                    Ok([1.0, 0.0, 0.0])
                );
                game.unseat_local();
                lp.common.pl.sleeping = Some([0, 64, 0]);
                assert_eq!(
                    game.entity_move_by(
                        lp,
                        local,
                        [-1.0, 0.0, 0.0],
                        mod_api::MoveCause::SelfMovement
                    ),
                    Ok([-1.0, 0.0, 0.0])
                );
                lp.common.pl.sleeping = None;
                game.client.screen = sunrise_gameplay_common::game::Screen::Dead;
                assert_eq!(
                    game.entity_move_by(
                        lp,
                        local,
                        [65.0, 0.0, 0.0],
                        mod_api::MoveCause::SelfMovement
                    ),
                    Ok([65.0, 0.0, 0.0])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn creative_give_adds_to_local_player_and_reports_remainder() {
        use mod_api::CreativeGiveError;
        use sunrise_items::items::ItemStack;

        with_client_game(|game| {
            game.with_here(|game, lp| {
                loaded_client(game, lp);
                let local = game.local_player().unwrap();
                let diamond = mod_api::__private::item_key("minecraft:diamond").unwrap();
                let diamonds = |count| mod_api::ItemStack::new(diamond, count).unwrap();
                let stale = mod_api::__private::game::player_ref(
                    mod_api::WorldEpoch::new(local.epoch().get().wrapping_add(1)),
                    mod_api::PlayerRecord::new(42).unwrap(),
                    local.uuid(),
                );

                lp.common.pl.creative = false;
                {
                    let host: &mut dyn ClientHost =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(
                        local.give_creative(host, &diamonds(3)),
                        Err(CreativeGiveError::NotCreative)
                    );
                    assert_eq!(
                        stale.give_creative(host, &diamonds(3)),
                        Err(CreativeGiveError::Stale)
                    );
                }

                lp.common.pl.creative = true;
                lp.common.pl.inventory.fill(None);
                lp.common.pl.offhand = None;
                {
                    let host: &mut dyn ClientHost =
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                    assert_eq!(local.give_creative(host, &diamonds(3)), Ok(None));
                }
                assert_eq!(
                    lp.common.pl.inventory[lp.common.pl.selected]
                        .as_ref()
                        .map(|s| (s.item.as_ref(), s.count)),
                    Some(("minecraft:diamond", 3))
                );

                // Fill every slot with full stone stacks so nothing fits.
                lp.common
                    .pl
                    .inventory
                    .fill(Some(ItemStack::new("minecraft:stone", 64)));
                lp.common.pl.offhand = Some(ItemStack::new("minecraft:stone", 64));
                let selected = lp.common.pl.selected;
                assert_eq!(
                    local.give_creative(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        &diamonds(1)
                    ),
                    Ok(Some(diamonds(1)))
                );
                lp.common.pl.inventory[selected] = Some(ItemStack::new("minecraft:diamond", 63));
                assert_eq!(
                    local.give_creative(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        &diamonds(2)
                    ),
                    Ok(Some(diamonds(1)))
                );
                assert_eq!(lp.common.pl.inventory[selected].as_ref().unwrap().count, 64);
            });
        });
    }
}
