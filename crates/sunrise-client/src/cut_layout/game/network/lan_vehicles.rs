#![cfg(test)]

#[cfg(test)]
pub(crate) mod controller_tests {
    use std::sync::{Arc, atomic::AtomicI32, mpsc};
    use sunrise_core::position::ChunkPos;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_level::chunk::Chunk;
    use sunrise_protocol::packets::{configuration::ClientInformation, play};
    use sunrise_sim::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
    use sunrise_sim::store::{base::EntityBase, key::EntityKey};
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    fn rekey(game: &mut sunrise_gameplay::game::ServerGame<'_>, guest: &mut Guest) {
        guest.player = sunrise_sim::lan::PlayerSlab::allocate(
            &mut game.server.players,
            sunrise_sim::lan::ActorIdentity {
                conn: guest.conn,
                uuid: guest.uuid,
                entity_id: guest.entity_id,
                fake: guest.is_fake(),
                name: guest.name.as_str().into(),
            },
        )
        .unwrap();
        game.server
            .players
            .get_mut(guest.player)
            .unwrap()
            .body_parts()
            .seed([4.5, 200.0, 4.5]);
    }

    fn seat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        conn: u32,
        vehicle: Target,
    ) {
        assert!(game.start_riding_target(lp, Target::Guest(conn), vehicle, true));
        // The seat teleport boarding sent is accepted: until then the server ignores its vehicle moves.
        let host = game.server.lan.as_mut().unwrap();
        let at = host.hub.guests.connection_index(conn).unwrap();
        host.hub.guests.update(at, |g| g.awaiting_teleport = None);
    }

    fn unseat(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        conn: u32,
    ) {
        game.for_player(lp, Target::Guest(conn), |game, lp| game.stop_riding(lp))
            .unwrap();
    }

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    fn base_of(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> &EntityBase {
        lp.common.lv.store.base(key).unwrap()
    }

    fn rider_health(game: &sunrise_gameplay::game::ServerGame<'_>, index: usize) -> f32 {
        let key = game.server.lan.as_ref().unwrap().hub.guests[index].player;
        game.server
            .players
            .get(key)
            .unwrap()
            .body_view()
            .body
            .health()
    }

    fn guest(conn: u32, uuid: u128) -> Guest {
        guest_with_packets(conn, uuid).0
    }

    /// A guest and what is sent to it.
    fn guest_with_packets(conn: u32, uuid: u128) -> (Guest, mpsc::Receiver<sunrise_sim::lan::Out>) {
        let (tx, rx) = mpsc::channel();
        let mut g = Guest::new(
            sunrise_sim::lan::TestSlab::new().alloc(),
            Joined {
                conn,
                uuid,
                name: format!("Rider{conn}"),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "test".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:25565".parse().unwrap(),
                expected: false,
            },
            1000 + conn as i32,
            [4.5, 200.0, 4.5],
            2,
        );
        g.dimension = "minecraft:overworld".into();
        g.placed = true;
        g.loaded = true;
        // PlayerLoaded came in: its moves count.
        g.load_timeout = 0;
        (g, rx)
    }

    /// Two players in one boat: the one that got in first drives it
    /// (`getControllingPassenger`), whichever joined the server first. Its
    /// client hears it sits first, and only its moves count; the second
    /// seat's client, which still sends where it sees the boat, used to put
    /// the boat back every tick (#11541). This game's own player takes its
    /// place in the same order: a guest gets in behind it, and drives when it
    /// got in first.
    #[test]
    #[ignore = "daily"]
    fn the_first_rider_in_drives_the_boat() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-boat-driver-unit-{}", std::process::id())),
        );
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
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
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone);
                }
            }
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            lp.common
                .lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "summon minecraft:oak_boat 4.5 200 4.5"));
            let boat_key = lp.common.lv.bodies.boats.iter().next().unwrap().0;
            let boat = base_of(lp, boat_key).id.get();
            let start = base_of(lp, boat_key).position();
            game.lan_host(
                lp,
                sunrise_gameplay::game::server_side::lan::LanSettings {
                    port: 0,
                    guest_commands: true,
                    force_game_mode: false,
                },
                NetConfig {
                    announce: false,
                    ..NetConfig::loopback(0, "boat-driver-test".into(), 3)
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
                    max_players: 3,
                    integrated: false,
                    levels: Default::default(),
                    level_seeds: Default::default(),
                },
            )
            .unwrap();
            let mut host = game.server.lan.take().unwrap();
            // The second seat's player joined the server first; the driver got
            // into the boat first.
            let (mut passenger, mut driver) = (guest(2, 21), guest(3, 22));
            let (passenger_id, driver_id) = (passenger.entity_id, driver.entity_id);
            rekey(game, &mut passenger);
            rekey(game, &mut driver);
            host.hub.guests.push(passenger, &mut game.server.players);
            host.hub.guests.push(driver, &mut game.server.players);
            game.server.lan = Some(host);
            seat(game, lp, 3, Target::Boat(boat));
            seat(game, lp, 2, Target::Boat(boat));
            let mut host = game.server.lan.take().unwrap();

            let guests: Vec<_> = game
                .seated_passengers(lp, boat)
                .into_iter()
                .map(|(_, id, _)| (boat, id as i32))
                .collect();
            game.lan_riding(lp, &guests, &mut host.hub.riding);
            assert_eq!(
                host.hub.riding.passengers(boat as i32),
                [driver_id, passenger_id],
                "the driver sits first"
            );

            let move_to = |x: f64| play::MoveVehicleRequest {
                position: [x, start.y, start.z],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: true,
            };
            game.server.lan = Some(host);
            game.guest_move_vehicle(lp, 2, &move_to(start.x + 0.3));
            assert_eq!(
                base_of(lp, boat_key).position(),
                start,
                "the second seat moves nothing"
            );
            game.guest_move_vehicle(lp, 3, &move_to(start.x + 0.3));
            assert!(
                (base_of(lp, boat_key).position().x - (start.x + 0.3)).abs() < 1.0e-9,
                "the driver moves the boat: {:?}",
                base_of(lp, boat_key).position()
            );
            // handleMoveVehicle's `vehicle.move` runs AbstractBoat.checkFallDamage:
            // a boat that lands on the ground (a fall loaded from its save, here)
            // has no fall left.
            lp.common
                .lv
                .bodies
                .boats
                .get_mut(boat_key)
                .unwrap()
                .fall_distance = 5.0;
            game.guest_move_vehicle(lp, 3, &move_to(start.x + 0.6));
            assert_eq!(
                base_of(lp, boat_key).fall_distance,
                0.0,
                "a guest's boat on the ground"
            );
            // `AbstractBoat.tick` still runs `applyEffectsFromBlocks` on the server
            // for the boat its guest drives: `WebBlock.entityInside` resets the fall
            // (`Entity.makeStuckInBlock`).
            let cobweb = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cobweb")
                .unwrap();
            let p = base_of(lp, boat_key).position();
            lp.common
                .lv
                .world
                .set(
                    p.x.floor() as i32,
                    p.y.floor() as i32,
                    p.z.floor() as i32,
                    cobweb,
                )
                .unwrap();
            lp.common
                .lv
                .bodies
                .boats
                .get_mut(boat_key)
                .unwrap()
                .fall_distance = 4.0;
            game.guest_move_vehicle(
                lp,
                3,
                &play::MoveVehicleRequest {
                    position: [p.x, p.y, p.z],
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                },
            );
            assert_eq!(base_of(lp, boat_key).fall_distance, 4.0, "still falling");
            game.tick_boat_body(lp, boat_key).unwrap();
            assert_eq!(
                base_of(lp, boat_key).fall_distance,
                0.0,
                "a cobweb resets the fall of a boat its guest drives"
            );

            // This game's own player sits in the same order, and a guest's own turn, which holds it
            // out of place (`LanHost::local_player`), still sees it in every seat lookup. In first,
            // it drives, and a guest that gets in after it (its interact packet) sits behind it.
            let host = game.server.lan.as_ref().unwrap();
            let conns: Vec<_> = host.hub.guests.iter().map(|g| g.conn).collect();
            let driver_at = host.hub.guests.iter().position(|g| g.conn == 3).unwrap();
            for conn in conns {
                unseat(game, lp, conn);
            }
            let mut me = sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                base_of(lp, boat_key).position(),
            );
            me.entity_id = 900;
            lp.common.pl.player.set_live(me);
            game.start_riding(lp, boat);
            // A guest's interact packet reaches the boat through the entity handles, which an open
            // world's lifecycle gives (`Entity.startRiding`'s target lookup).
            game.native_lifecycle.begin_open(None);
            let interact = |id: u32| {
                play::Serverbound::Interact(play::Interact {
                    id: id as i32,
                    hand: 0,
                    location: [0.0; 3],
                    secondary: false,
                })
            };
            game.lan_guest_packet(lp, 3, interact(boat));
            // Its client accepts the seat teleport boarding sent it (`handleAcceptTeleportPacket`);
            // until then the server ignores its vehicle moves.
            let host = game.server.lan.as_mut().unwrap();
            let mut arrived = None;
            host.hub.guests.update(driver_at, |g| {
                arrived = g.awaiting_teleport.take().map(|(_, at)| at);
            });
            if let Some(at) = arrived {
                let key = host.hub.guests[driver_at].player;
                game.server
                    .players
                    .get_mut(key)
                    .unwrap()
                    .body_parts()
                    .body
                    .set_position(at);
            }
            let order = |game: &sunrise_gameplay::game::ServerGame<'_>,
                         lp: &sunrise_gameplay::game::server_side::ServerTurn,
                         vehicle: u32|
             -> Vec<u32> {
                game.seated_passengers(lp, vehicle)
                    .into_iter()
                    .map(|(_, id, _)| id)
                    .collect()
            };
            assert_eq!(
                order(game, lp, boat),
                [900, driver_id as u32],
                "the guest gets in behind this game's player"
            );
            let at = base_of(lp, boat_key).position();
            assert_eq!(
                base_of(lp, boat_key).yaw,
                0.0,
                "the seats below are for a boat facing south"
            );
            game.guest_move_vehicle(lp, 3, &move_to(at.x + 0.3));
            assert_eq!(
                base_of(lp, boat_key).position(),
                at,
                "behind this game's player, the guest moves nothing"
            );
            // Its rider tick (`positionRider`) puts it on the back seat: -0.6 along the boat's facing
            // (`getPassengerAttachmentPoint`), not in the middle as a lone rider.
            let guest_at = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                let key = game.server.lan.as_ref().unwrap().hub.guests[driver_at].player;
                let p = game
                    .server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .body
                    .position();
                [p[0], p[2]]
            };
            game.guest_vehicle_tick(lp, 3);
            assert_eq!(
                guest_at(game),
                [at.x, at.z + f64::from(-0.6_f32)],
                "the guest's rider tick seats it behind this game's player"
            );

            // In second, behind a guest that got in first, it doesn't drive: the guest does, from the
            // front seat.
            game.stop_riding(lp);
            game.start_riding(lp, boat);
            assert_eq!(
                order(game, lp, boat),
                [driver_id as u32, 900],
                "this game's player gets back in behind the guest"
            );
            // An accepted move puts the boat exactly where the packet says (`handleMoveVehicle`'s
            // `absSnapTo`).
            let request = move_to(at.x + 0.3);
            game.guest_move_vehicle(lp, 3, &request);
            let moved = base_of(lp, boat_key).position();
            assert_eq!(
                [moved.x, moved.y, moved.z],
                request.position,
                "the guest in first drives with this game's player behind it"
            );
            game.guest_vehicle_tick(lp, 3);
            assert_eq!(
                guest_at(game),
                [moved.x, moved.z + f64::from(0.2_f32)],
                "the guest's rider tick seats it in front"
            );

            // A chest boat seats one (`ChestBoat.getMaxPassengers`): with this game's player in it,
            // the guest's interact finds it full and doesn't get in.
            game.stop_riding(lp);
            unseat(game, lp, 3);
            assert!(game.run_command(lp, "summon minecraft:oak_chest_boat 4.5 200 6.5"));
            let chest_key = lp
                .common
                .lv
                .bodies
                .boats
                .iter()
                .find(|(_, b)| b.chest)
                .map(|(key, _)| key)
                .unwrap();
            let chest = base_of(lp, chest_key).id.get();
            game.start_riding(lp, chest);
            game.lan_guest_packet(lp, 3, interact(chest));
            assert_eq!(
                order(game, lp, chest),
                [900],
                "a guest stays out of the chest boat this game's player fills"
            );
        });
    }

    /// A guest drives a horse with an unobstructed ten-block fall to stone.
    pub(crate) fn guest_horse_at_start_of_fall(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> (u32, mpsc::Receiver<sunrise_sim::lan::Out>) {
        game.build_registries();
        game.set_allow_commands(true);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let cobweb = game
            .pack
            .assets
            .registry
            .default_state("minecraft:cobweb")
            .unwrap()
            .0;
        let mut chunk = Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 199, z, stone);
            }
        }
        // Off the fall's line: only the long moves at the end cross them.
        chunk.set(6, 205, 4, cobweb);
        chunk.set(8, 205, 4, cobweb);
        for y in 205..=207 {
            chunk.set(10, y, 4, stone);
        }
        lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "summon minecraft:horse 4.5 210 4.5 {NoAI:1b,Tame:1b}"));
        let horse_key = lp.common.lv.bodies.mobs.iter().next().unwrap().0;
        let horse = base_of(lp, horse_key).id.get();
        let mob = lp.common.lv.bodies.mobs.get_mut(horse_key).unwrap();
        mob.extra.set_saddled(true);
        mob.rider = Some(sunrise_sim::mobs::equine::Rider {
            client: true,
            ..Default::default()
        });
        game.lan_host(
            lp,
            sunrise_gameplay::game::server_side::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "horse-fall-test".into(), 3)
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
                max_players: 3,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();

        let (mut rider, packets) = guest_with_packets(2, 21);
        rekey(game, &mut rider);
        let server = &mut game.server;
        server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .push(rider, &mut server.players);
        seat(game, lp, 2, Target::Mob(horse));
        (horse, packets)
    }

    #[test]
    #[ignore = "daily"]
    fn a_guests_mount_uses_its_totem_during_the_landing() {
        use sunrise_gameplay::game::native_entity_refs::tests::with_game;

        with_game(|game| {
            game.with_turn(|game, lp| {
                let (horse, _packets) = guest_horse_at_start_of_fall(game, lp);
                let horse_key = entity_key(lp, horse).unwrap();
                game.with_mob_synced(lp, horse_key, |w| w.set_health(1.0));
                game.with_mob_turn(lp, horse_key, |t| {
                    t.mob.add_effect(t.synced, "minecraft:poison", 25, 0);
                    t.mob
                        .extra
                        .set_main_hand_stack(Some(sunrise_items::items::ItemStack::new(
                            "minecraft:totem_of_undying",
                            1,
                        )));
                });
                for (y, on_ground) in [
                    (209.0, false),
                    (207.0, false),
                    (204.0, false),
                    (200.0, true),
                ] {
                    game.guest_move_vehicle(
                        lp,
                        2,
                        &play::MoveVehicleRequest {
                            position: [4.5, y, 4.5],
                            yaw: 0.0,
                            pitch: 0.0,
                            on_ground,
                        },
                    );
                }
                let mob = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(entity_key(lp, horse).unwrap())
                    .unwrap();
                assert!(
                    sunrise_sim::mobs::mob_synced_ref(
                        &lp.common.lv.store,
                        entity_key(lp, horse).unwrap()
                    )
                    .unwrap()
                    .alive()
                );
                assert!(mob.extra.main_hand_stack().is_none());
                assert!(!mob.has_effect("minecraft:poison"));
                assert!(mob.has_effect("minecraft:regeneration"));
                assert_eq!(rider_health(game, 0), 13.0);
            });
        });
    }

    /// `SweetBerryBushBlock.entityInside` on a horse its guest's client moves: an accepted move pricks it by the rider's known movement, not by the old pose that already sits at the packet's endpoint.
    #[test]
    #[ignore = "daily"]
    fn a_guests_horse_is_pricked_by_a_bush_on_an_accepted_move() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-horse-bush-unit-{}", std::process::id())),
        );
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.build_registries();
            let world_dir =
                std::env::temp_dir().join(format!("sunrise-horse-bush-{}", std::process::id()));
            game.server.session.install_fixture_root(&world_dir);
            let stack = game.reload_datapacks(lp, false, &[]).unwrap();
            game.server.world_tables.0 = game
                .stage_world_tables(lp, &stack, false, &game.options.resources.clone())
                .unwrap()
                .tables;
            let (horse, _packets) = guest_horse_at_start_of_fall(game, lp);
            let horse_key = entity_key(lp, horse).unwrap();
            game.guest_vehicle_tick(lp, 2);
            let bush = game
                .pack
                .assets
                .registry
                .resolve(&sunrise_world::chunk::BlockState {
                    name: "minecraft:sweet_berry_bush".to_owned(),
                    properties: [("age".to_owned(), "3".to_owned())].into_iter().collect(),
                })
                .unwrap();
            let health = |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, horse_key)
                    .unwrap()
                    .health()
            };
            let move_to = |x: f64, y: f64| play::MoveVehicleRequest {
                position: [x, y, 4.5],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
            };
            for y in [209.0, 207.0] {
                game.guest_move_vehicle(lp, 2, &move_to(4.5, y));
            }
            let ingress = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           packets: Vec<play::Serverbound>| {
                game.server
                    .lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(2, |guest| {
                        guest.inbox.extend(
                            packets
                                .into_iter()
                                .map(|p| sunrise_sim::lan::guest::InboxItem::Packet(p, None)),
                        );
                    });
                game.server.level_pass = Default::default();
                game.tick_lan_ingress(lp);
            };
            let tick_end = || play::Serverbound::ClientTickEnd(sunrise_protocol::packets::Empty);
            let known = |game: &sunrise_gameplay::game::ServerGame<'_>| {
                let key = game.server.lan.as_ref().unwrap().hub.guests[0].player;
                game.server
                    .players
                    .get(key)
                    .unwrap()
                    .body_view()
                    .known_movement
            };
            // The setup moves' own client tick ends before the measured one begins.
            ingress(game, lp, vec![tick_end()]);
            lp.common.lv.world.set(5, 206, 4, bush).unwrap();
            game.tick_mobs(lp).unwrap();
            let before = health(lp);
            // The move and its client tick's end arrive in one ingress pass, as a client sends them.
            let moved = sunrise_core::geometry::Vec3::new(1.0, -0.5, 0.0);
            ingress(
                game,
                lp,
                vec![
                    play::Serverbound::MoveVehicle(move_to(5.5, 206.5)),
                    tick_end(),
                ],
            );
            assert_eq!(
                base_of(lp, horse_key).position().x,
                5.5,
                "the guest moves it"
            );
            assert_eq!(known(game), moved, "the delta survives its own tick end");
            game.tick_mobs(lp).unwrap();
            assert_eq!(health(lp), before - 1.0, "the bush pricks the moving horse");
            // The next client tick brought no move: its end clears the known movement.
            ingress(game, lp, vec![tick_end()]);
            assert_eq!(
                known(game),
                sunrise_core::geometry::Vec3::ZERO,
                "a tick without a move clears it"
            );
        });
    }

    /// handleMoveVehicle for a horse its guest's client moves: `vehicle.move`
    /// leaves the fall alone (the server isn't the mount's authority), then
    /// `doCheckFallDamage` with the client's move and ground adds each drop and,
    /// on the ground, lands the horse: `AbstractHorse.causeFallDamage` of the
    /// whole fall. The horse used to keep no fall at all (#13042).
    #[test]
    #[ignore = "daily"]
    fn a_guests_horse_falls_and_lands() {
        let root = crate::prepared_test_root::prepared_root(&[]);
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::env::temp_dir().join(format!("sunrise-horse-fall-unit-{}", std::process::id())),
        );
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            let (horse, packets) = guest_horse_at_start_of_fall(game, lp);
            let horse_key = entity_key(lp, horse).unwrap();
            // What the landing should do: the horse's own fall damage for the whole drop.
            let mut twin = lp.common.lv.bodies.mobs.get(horse_key).unwrap().clone();
            let mut twin_base = *base_of(lp, horse_key);
            let mut twin_synced = sunrise_sim::mobs::MobSyncedWork::lend(
                &twin_base,
                lp.common.lv.store.cold(horse_key).unwrap(),
                lp.common.lv.store.body(horse_key).unwrap(),
            )
            .unwrap();
            twin.cause_fall_damage_from(
                &mut twin_base,
                &mut twin_synced,
                &game.loop_context,
                &mut sunrise_sim::health::TestLevel::new(0).level(),
                10.0,
                1.0,
                &mut Vec::new(),
            );
            assert!(
                twin_synced.health()
                    < sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, horse_key)
                        .unwrap()
                        .health(),
                "a 10-block fall hurts a horse"
            );

            let move_to = |y: f64, on_ground: bool| play::MoveVehicleRequest {
                position: [4.5, y, 4.5],
                yaw: 0.0,
                pitch: 0.0,
                on_ground,
            };
            for y in [209.0, 207.0, 204.0] {
                game.guest_move_vehicle(lp, 2, &move_to(y, false));
            }
            assert_eq!(
                base_of(lp, horse_key).position().y,
                204.0,
                "the guest moves the horse"
            );
            assert_eq!(
                base_of(lp, horse_key).fall_distance,
                6.0,
                "each drop adds to the fall"
            );
            game.guest_move_vehicle(lp, 2, &move_to(200.0, true));
            assert_eq!(
                base_of(lp, horse_key).fall_distance,
                0.0,
                "the landing ends the fall"
            );
            assert_eq!(
                sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, horse_key)
                    .unwrap()
                    .health(),
                twin_synced.health(),
                "the landing hurts as the fall does"
            );
            // propagateFallToPassengers: the rider's own causeFallDamage of the fall,
            // ceil((10 - 3) * 1) = 7.
            assert_eq!(rider_health(game, 0), 13.0, "the rider takes the fall too");
            // LivingEntity.checkFallDamage sends the landing's block crumbs to every
            // player near, the rider too.
            let dust = packets.try_iter().any(|out| match out {
                sunrise_sim::lan::Out::Packet(body) => {
                    let mut r = sunrise_protocol::buf::Reader::new(&body);
                    let id = r.varint().unwrap();
                    matches!(
                        play::Clientbound::decode(id, r.rest()),
                        Ok(play::Clientbound::LevelParticles(_))
                    )
                }
                _ => false,
            });
            assert!(dust, "the guest sees the landing dust");

            // Entity.move in `vehicle.move`: a move of a block or more casts along
            // it (FALLDAMAGE_RESETTING, WATER), and the cobweb it crosses resets
            // the fall (a fall loaded from its save, here) before the move counts.
            game.guest_move_vehicle(lp, 2, &move_to(205.5, false));
            assert_eq!(
                base_of(lp, horse_key).position().y,
                205.5,
                "the guest lifts the horse"
            );
            let mut falling = *base_of(lp, horse_key);
            falling.fall_distance = 4.0;
            game.commit_base(lp, horse_key, &falling);
            game.guest_move_vehicle(
                lp,
                2,
                &play::MoveVehicleRequest {
                    position: [6.5, 205.5, 4.5],
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                },
            );
            assert_eq!(
                base_of(lp, horse_key).position().x,
                6.5,
                "the guest moves the horse on"
            );
            assert_eq!(
                base_of(lp, horse_key).fall_distance,
                0.0,
                "a long move through a cobweb resets the fall"
            );
            // handleMoveVehicle moves the horse before it checks the move: one
            // into a wall is put back (moved wrongly), and keeps the reset.
            let mut falling = *base_of(lp, horse_key);
            falling.fall_distance = 4.0;
            game.commit_base(lp, horse_key, &falling);
            game.guest_move_vehicle(
                lp,
                2,
                &play::MoveVehicleRequest {
                    position: [11.5, 205.5, 4.5],
                    yaw: 0.0,
                    pitch: 0.0,
                    on_ground: false,
                },
            );
            assert_eq!(
                base_of(lp, horse_key).position().x,
                6.5,
                "the move is put back"
            );
            assert_eq!(
                base_of(lp, horse_key).fall_distance,
                0.0,
                "a move put back keeps the cobweb's reset"
            );
        });
    }
}
