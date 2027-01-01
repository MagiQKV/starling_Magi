#![cfg(test)]
use sunrise_core::position::BlockPos;
#[cfg(test)]
pub(crate) mod order_tests {
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::{geometry::Direction, position::BlockPos};
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::piston_push::PistonPushGameExt1;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::store::key::EntityKey;
    use sunrise_world::level::pistons::MovingPiston;
    use {
        crate::game::load_resources, sunrise_client_render::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    fn newest_tnt(lp: &sunrise_gameplay::game::server_side::ServerTurn) -> EntityKey {
        lp.common
            .lv
            .bodies
            .tnts
            .iter()
            .map(|(key, _)| key)
            .max_by_key(|&key| lp.common.lv.store.base(key).unwrap().id.get())
            .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn a_piston_pushes_a_resident_armor_stand_with_zero_health() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                let registry = &game.pack.assets.registry;
                let stone = registry.default_state("minecraft:stone").unwrap();
                let moving = registry.default_state("minecraft:moving_piston").unwrap();
                let mut chunk = Chunk::empty(0, 0);
                chunk.set(5, 200, 5, moving.0);
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
                assert!(game.run_command(lp, "summon armor_stand 5.5 200 5.5 {Health:0f}"));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .armor_stands
                        .iter()
                        .next()
                        .unwrap()
                        .1
                        .health,
                    0.0
                );

                let pos = BlockPos::new(5, 200, 5);
                let piston = MovingPiston {
                    moved_state: stone,
                    direction: Direction::East,
                    extending: true,
                    source: false,
                    progress: 0.0,
                    progress_o: 0.0,
                    last_ticked: 0,
                    death_ticks: 0,
                    id: 1,
                };
                lp.common.lv.block_ticks.moving_pistons = vec![(
                    pos,
                    MovingPiston {
                        progress: 0.5,
                        ..piston
                    },
                )];
                game.sync_moving_pistons(lp);
                game.push_piston_entities(lp, vec![(pos, piston, 0.5)]);
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(lp.common.lv.bodies.armor_stands.iter().next().unwrap().0)
                        .unwrap()
                        .position()
                        .x,
                    5.5 + (0.25 + 0.01)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pushed_entity_meets_the_other_moving_blocks_as_they_are_at_its_push() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
            std::env::temp_dir().join(format!("sunrise-piston-order-unit-{}", std::process::id())),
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
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let moving = registry.default_state("minecraft:moving_piston").unwrap();
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone.0);
                }
            }
            chunk.set(5, 200, 5, moving.0);
            chunk.set(6, 200, 4, moving.0);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            let piston = |id, direction, progress| MovingPiston {
                moved_state: stone,
                direction,
                extending: true,
                source: false,
                progress,
                progress_o: progress,
                last_ticked: 0,
                death_ticks: 0,
                id,
            };
            let mut moved = Vec::new();
            for far_first in [true, false] {
                let near = (BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0));
                let far = (BlockPos::new(6, 200, 4), piston(2, Direction::North, 0.5));
                lp.common.lv.block_ticks.moving_pistons = if far_first {
                    vec![far, near]
                } else {
                    vec![near, far]
                };
                game.sync_moving_pistons(lp);
                lp.common.lv.bodies.tnts = Default::default();
                assert!(game.run_command(
                    lp,
                    "summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}"
                ));
                let tnt = newest_tnt(lp);
                let before = lp.common.lv.store.base(tnt).unwrap().position().x;
                let pushes: Vec<_> = lp
                    .common
                    .lv
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                    .collect();
                for (_, piston) in &mut lp.common.lv.block_ticks.moving_pistons {
                    piston.progress += 0.5;
                }
                game.push_piston_entities(lp, pushes);
                moved.push(lp.common.lv.store.base(tnt).unwrap().position().x - before);
            }
            let expected = f64::from(0.98_f32) * 0.5 + 0.01;
            assert!(
                (moved[0] - expected).abs() < 1e-9,
                "far stone gone first: {}",
                moved[0]
            );
            assert!(moved[1] < 0.02, "far stone still in the way: {}", moved[1]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_cancelled_push_spends_none_of_the_piston_budget() {
        use mod_api::{EntityMoveEvent, Flow, Hooks, LoopContext};
        struct Gate(std::sync::Arc<std::sync::atomic::AtomicBool>);
        #[mod_api::__subscriptions]
        impl Hooks for Gate {
            fn entity_move(&self, _: &dyn LoopContext, _: &mut EntityMoveEvent<'_>) -> Flow {
                if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "cancel_gate",
            Box::new(Gate(cancel.clone())),
        )]
        .into();
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
            std::env::temp_dir().join(format!("sunrise-piston-budget-unit-{}", std::process::id())),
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
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let moving = registry.default_state("minecraft:moving_piston").unwrap();
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone.0);
                }
            }
            chunk.set(5, 200, 5, moving.0);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            let piston = |id, direction, progress| MovingPiston {
                moved_state: stone,
                direction,
                extending: true,
                source: false,
                progress,
                progress_o: progress,
                last_ticked: 0,
                death_ticks: 0,
                id,
            };
            mod_platform::testing::with_mods(mods, || {
                let mut travelled = Vec::new();
                for cancelled in [true, false] {
                    cancel.store(cancelled, std::sync::atomic::Ordering::Relaxed);
                    lp.common.lv.block_ticks.moving_pistons =
                        vec![(BlockPos::new(5, 200, 5), piston(1, Direction::East, 0.0))];
                    game.sync_moving_pistons(lp);
                    lp.common.lv.bodies.tnts = Default::default();
                    assert!(game.run_command(
                        lp,
                        "summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.0d,0.0d,0.0d]}"
                    ));
                    let tnt = newest_tnt(lp);
                    let before = lp.common.lv.store.base(tnt).unwrap().position().x;
                    let pushes: Vec<_> = lp
                        .common
                        .lv
                        .block_ticks
                        .moving_pistons
                        .iter()
                        .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                        .collect();
                    for (_, piston) in &mut lp.common.lv.block_ticks.moving_pistons {
                        piston.progress += 0.5;
                    }
                    game.push_piston_entities(lp, pushes);
                    travelled.push(lp.common.lv.store.base(tnt).unwrap().position().x - before);
                }
                assert!(
                    travelled[0].abs() < 1e-9,
                    "the cancelled push moved the TNT: {}",
                    travelled[0]
                );
                assert!(
                    travelled[1] > 0.4,
                    "the second push of the same tick lost the budget: {}",
                    travelled[1]
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pushed_tnt_loses_velocity_into_a_wall() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
        options.game_dir = Some(std::env::temp_dir().join(format!(
            "sunrise-piston-velocity-unit-{}",
            std::process::id()
        )));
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
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let moving = registry.default_state("minecraft:moving_piston").unwrap();
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone.0);
                }
            }
            chunk.set(6, 200, 5, stone.0);
            chunk.set(5, 200, 5, moving.0);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            let piston = MovingPiston {
                moved_state: stone,
                direction: Direction::East,
                extending: true,
                source: false,
                progress: 0.0,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 1,
            };
            lp.common.lv.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
            game.sync_moving_pistons(lp);
            lp.common.lv.bodies.tnts = Default::default();
            assert!(game.run_command(
                lp,
                "summon tnt 5.5 200 5.5 {fuse:80,Motion:[0.4d,0.0d,0.0d]}"
            ));
            let tnt = newest_tnt(lp);
            assert!(
                (lp.common.lv.store.base(tnt).unwrap().velocity.x - 0.4).abs() < 1.0e-9,
                "TNT starts with vx 0.4, got {:?}",
                lp.common.lv.store.base(tnt).unwrap().velocity
            );
            let pushes: Vec<_> = lp
                .common
                .lv
                .block_ticks
                .moving_pistons
                .iter()
                .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                .collect();
            for (_, piston) in &mut lp.common.lv.block_ticks.moving_pistons {
                piston.progress += 0.5;
            }
            game.push_piston_entities(lp, pushes);
            assert!(
                lp.common.lv.store.base(tnt).unwrap().velocity.x.abs() < 1.0e-9,
                "TNT velocity.x should be zeroed by the wall, got {:?}",
                lp.common.lv.store.base(tnt).unwrap().velocity
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_pushed_tnt_bounces_on_slime() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
            std::env::temp_dir().join(format!("sunrise-piston-slime-unit-{}", std::process::id())),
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
            let registry = &game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            let slime = registry.default_state("minecraft:slime_block").unwrap();
            let moving = registry.default_state("minecraft:moving_piston").unwrap();
            let mut chunk = Chunk::empty(0, 0);
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set(x, 199, z, stone.0);
                }
            }
            chunk.set(5, 199, 5, slime.0);
            chunk.set(5, 200, 5, moving.0);
            lp.common.lv.world.chunks.insert((0, 0), Arc::new(chunk));
            let piston = MovingPiston {
                moved_state: stone,
                direction: Direction::Down,
                extending: true,
                source: false,
                progress: 0.0,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 1,
            };
            for (floor, y, vy, final_y, final_vy) in [
                (slime, 200.5, -0.4, 200.0, 0.3510000138133766_f64),
                (stone, 200.5, -0.4, 200.0, 0.0),
                (slime, 200.0, -0.4, 200.0, 0.3200000047683716),
                (slime, 200.00001, -0.4, 200.00001, 0.32000064476813395),
                (slime, 200.5, 0.3, 200.0, -0.0),
            ] {
                lp.common.lv.world.set(5, 199, 5, floor).unwrap();
                lp.common.lv.block_ticks.moving_pistons = vec![(BlockPos::new(5, 200, 5), piston)];
                game.sync_moving_pistons(lp);
                lp.common.lv.bodies.tnts = Default::default();
                assert!(game.run_command(
                    lp,
                    &format!("summon tnt 5.5 {y} 5.5 {{fuse:80,Motion:[0.0d,{vy}d,0.0d]}}")
                ));
                let tnt = newest_tnt(lp);
                assert_eq!(lp.common.lv.store.base(tnt).unwrap().velocity.y, vy);
                let pushes: Vec<_> = lp
                    .common
                    .lv
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .map(|&(pos, old)| (pos, old, old.progress + 0.5))
                    .collect();
                for (_, piston) in &mut lp.common.lv.block_ticks.moving_pistons {
                    piston.progress += 0.5;
                }
                game.push_piston_entities(lp, pushes);
                assert_eq!(
                    lp.common.lv.store.base(tnt).unwrap().position(),
                    Vec3::new(5.5, final_y, 5.5)
                );
                assert_eq!(
                    lp.common.lv.store.base(tnt).unwrap().velocity.y.to_bits(),
                    final_vy.to_bits()
                );
                assert!(lp.common.lv.bodies.tnts.get(tnt).unwrap().ground.on_ground);
            }
        })
    }
}

#[cfg(test)]
pub(crate) mod h255_mob_piston_ground_tests {
    use super::*;
    use std::sync::Arc;
    use sunrise_core::geometry::Direction;
    use sunrise_core::{geometry::Vec3, position::ChunkPos, random::RandomSource};
    use sunrise_gameplay::game::server_side::ServerAt;
    use sunrise_gameplay_common::game::GameGameExt1;
    use sunrise_gameplay_common::game::move_gate::MoveWho;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
    use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;
    use sunrise_sim::store::key::EntityKey;
    use {
        crate::game::load_resources, sunrise_client_render::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    pub(crate) fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
        with_role_game(
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            test,
        );
    }

    pub(crate) fn with_role_game(
        role: sunrise_gameplay_common::game::execution_role::ExecutionRole,
        test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>),
    ) {
        mod_platform::testing::with_mods(Default::default(), || {
            let root =
                std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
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
                std::path::PathBuf::from(std::env::var_os("SUNRISE_HOME").unwrap())
                    .join(format!("h255-{:?}", std::thread::current().id())),
            );
            options.execution_role = role;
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
                game.native_lifecycle.begin_open(role.native_authority());
                game.build_registries();
                game.set_allow_commands(true);

                let mut center = Chunk::empty(0, 0);
                center.lit = true;
                lp.common.lv.world.chunks.insert((0, 0), Arc::new(center));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                assert!(game.run_command(lp, "difficulty normal"));
                assert!(game.run_command(lp, "forceload add 0 0"));
                for x in -1..=1 {
                    for z in -1..=1 {
                        if x == 0 && z == 0 {
                            continue;
                        }
                        let mut chunk = Chunk::empty(x, z);
                        chunk.lit = true;
                        lp.common.lv.world.chunks.insert((x, z), Arc::new(chunk));
                        lp.common
                            .lv
                            .block_ticks
                            .add_empty_chunk(ChunkPos::new(x, z))
                            .unwrap();
                    }
                }
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)));
                lp.common.load_ticking_neighbourhood(0, 0);
                lp.common.pl.creative = true;
                assert!(game.run_command(lp, "fill 0 199 0 31 199 31 stone"));
                lp.common.lv.world.random.get_mut().set_seed(255);
                game.update_chunk_tickets(lp);
                assert!(crate::game::ticking_chunk(&lp.common.lv.world, 0, 0));
                assert!(lp.lv.chunk_ticking.tickets.levels().block_ticking(0, 0));
            });
            test(&mut game);
        });
    }

    pub(crate) fn mob_key(
        _game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        n: i32,
    ) -> EntityKey {
        let id = lp
            .common
            .lv
            .store
            .iter_live_bases()
            .find_map(|(_, b)| (b.uuid == [255, 1, 0, n]).then(|| b.id.get()))
            .unwrap();
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id).unwrap())
            .unwrap()
            .entity_key()
            .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn h255_real_honey_piston_lifecycle_clears_mob_ground_before_second_drag() {
        with_game(|game| {
            game.with_turn(|game, lp| {
            game.level_data.game_time = 0;
            for cmd in [
                "gamerule spawn_mobs false",
                "gamerule random_tick_speed 0",
                "gamerule advance_time false",
                "setblock 3 201 4 piston[facing=east]",
                "setblock 4 201 4 honey_block",
                "setblock 4 201 12 honey_block",
                "setblock 12 200 12 piston[facing=up]",
                "setblock 12 201 12 stone",
                "summon husk 4.5 202 4.5 {UUID:[I;255,1,0,1],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
                "summon husk 4.5 202 12.5 {UUID:[I;255,1,0,2],Health:10f,NoAI:1b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]}",
                "summon husk 12.5 202 12.5 {UUID:[I;255,1,0,3],Health:10f,NoAI:1b,NoGravity:1b,OnGround:0b,Motion:[0d,0d,0d]}",
            ] {
                assert!(game.run_command(lp, cmd), "{cmd}");
            }
            let main = mob_key(game, lp, 1);
            let idle = mob_key(game, lp, 2);
            let vertical = mob_key(game, lp, 3);
            let id = lp.common.lv.store.base(main).unwrap().id.get();
            let age = lp.common.lv.store.base(main).unwrap().tick_count;
            assert!(lp.common.lv.store.base(main).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
            assert!(lp.common.lv.store.base(idle).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
            assert!(!lp.common.lv.store.base(vertical).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
            assert_eq!(
                lp.common.lv.store.base(main).unwrap().position(),
                Vec3::new(4.5, 202.0, 4.5)
            );
            assert_eq!(
                game.res
                    .facts()
                    .get(lp.common.lv.world.block(4, 201, 4))
                    .name
                    .as_ref(),
                "minecraft:honey_block"
            );
            assert!(game.run_command(lp, "setblock 3 201 5 redstone_block"));
            assert!(game.run_command(lp, "setblock 13 200 12 redstone_block"));
            let mut failures = Vec::new();
            for tick in 1..=2 {
                game.level_data.game_time += 1;
                game.update_chunk_tickets(lp);
                assert!(game.entity_ticking_area(lp)(4, 4));
                game.tick_blocks(lp).unwrap();
                game.tick_creature_entities(lp).unwrap();
                game.tick_moving_pistons(lp).unwrap();
                let p = lp.common.lv
                    .block_ticks
                    .moving_pistons
                    .iter()
                    .find(|(p, _)| *p == BlockPos::new(5, 201, 4))
                    .expect("real moving honey block");
                assert_eq!(p.1.progress, 0.5 * tick as f32);
                assert_eq!(
                    p.1.moved_state,
                    game.pack
                        .assets
                        .registry
                        .default_state("minecraft:honey_block")
                        .unwrap()
                );
                assert_eq!(lp.common.lv.store.base(main).unwrap().id.get(), id);
                assert_eq!(game.uuid_for(lp, id), [255, 1, 0, 1]);
                assert_eq!(
                    lp.common.lv.store.base(main).unwrap().tick_count,
                    age + tick
                );
                assert!(sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, main).unwrap().no_ai());
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, main).unwrap().health(),
                    10.0
                );
                assert_eq!(lp.common.lv.store.base(main).unwrap().velocity, Vec3::ZERO);
                if lp.common.lv.store.base(main).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND) {
                    failures.push(format!("tick{tick}: actual Mob still grounded"));
                }
                if lp.common.lv.store.base(main).unwrap().position() != Vec3::new(5.0, 202.0, 4.5) {
                    failures.push(format!(
                        "tick{tick}: position {:?}",
                        lp.common.lv.store.base(main).unwrap().position()
                    ));
                }
                if game.mob_tree_nbt(lp, main).get("OnGround") != Some(&sunrise_core::nbt::Tag::Byte(0))
                {
                    failures.push(format!("tick{tick}: saved ground is stale"));
                }
                assert_eq!(
                    lp.common.lv.store.base(idle).unwrap().position(),
                    Vec3::new(4.5, 202.0, 12.5)
                );
                assert!(lp.common.lv.store.base(idle).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
                assert_eq!(
                    lp.common.lv.store.base(vertical).unwrap().position(),
                    Vec3::new(12.5, if tick == 1 { 202.51 } else { 203.01 }, 12.5)
                );
                assert!(!lp.common.lv.store.base(vertical).unwrap().flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
            }
            assert!(
                failures.is_empty(),
                "actual lifecycle failures: {failures:#?}"
            );
        });
        });
    }

    pub(crate) fn added_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        n: i32,
        kind: &str,
        no_ai: bool,
        x: f64,
    ) -> EntityKey {
        let tame = if kind == "horse" { ",Tame:1b" } else { "" };
        assert!(game.run_command(lp, &format!(
            "summon {kind} {x} 202 4.5 {{UUID:[I;255,1,0,{n}],Health:10f,NoAI:{}b,NoGravity:1b,OnGround:1b,Motion:[0d,0d,0d]{tame}}}",
            i32::from(no_ai)
        )));
        let i = mob_key(game, lp, n);
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, i)
                .unwrap()
                .no_ai(),
            no_ai
        );
        assert!(
            lp.common
                .lv
                .store
                .base(i)
                .unwrap()
                .flags
                .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND)
        );
        let id = lp.common.lv.store.base(i).unwrap().id.get();
        assert_eq!(game.uuid_for(lp, id), [255, 1, 0, n]);
        i
    }

    pub(crate) fn added_push(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        i: EntityKey,
        movement: Vec3,
    ) {
        let base = *lp.common.lv.store.base(i).unwrap();
        let at = base.position();
        let m = lp.common.lv.bodies.mobs.get(i).unwrap();
        let (bounds, step, ground) = (
            m.bounds_at(at),
            m.kind.step_height as f32,
            base.flags
                .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
        );
        game.move_pushed(
            lp,
            MoveWho::Entity(i),
            bounds,
            [at.x, at.z],
            step,
            ground,
            movement,
            Direction::East,
            &mut Vec::new(),
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_stuck_arrow_whose_push_a_wall_stops_falls_when_nothing_holds_it() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "setblock 6 202 4 minecraft:stone"));
                lp.common.lv.bodies.projectiles = Default::default();
                assert!(
                    game.run_command(lp, "summon minecraft:arrow 5.75 202.5 4.5 {NoGravity:0b}")
                );
                let i = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .find(|(_, p)| p.arrow.is_some())
                    .map(|(key, _)| key)
                    .expect("the arrow");
                let id = lp.common.lv.store.base(i).unwrap().id.get();
                game.entity(lp, id)
                    .unwrap()
                    .set_delta_movement(&mut ServerAt { g: game, lp }, [0.0; 3])
                    .unwrap();
                let p = lp.common.lv.bodies.projectiles.get_mut(i).unwrap();
                p.stuck = true;
                p.arrow.as_mut().unwrap().in_ground = true;
                let before = lp.common.lv.store.base(i).unwrap().position();
                let bounds = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .get(i)
                    .unwrap()
                    .bounds_at(before);
                game.move_pushed(
                    lp,
                    MoveWho::Entity(i),
                    bounds,
                    [before.x, before.z],
                    0.0,
                    false,
                    Vec3::new(0.3, 0.0, 0.0),
                    Direction::East,
                    &mut Vec::new(),
                );
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    before,
                    "the stone stops the push"
                );
                assert!(
                    !lp.common
                        .lv
                        .bodies
                        .projectiles
                        .get(i)
                        .unwrap()
                        .arrow
                        .as_ref()
                        .unwrap()
                        .in_ground,
                    "nothing holds it, so it falls"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_tnt_authority_and_exhausted_budget() {
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        for role in [
            ExecutionRole::IntegratedServer,
            ExecutionRole::DedicatedServer,
        ] {
            with_role_game(role, |game| {
                game.with_turn(|game, lp| {
                    assert!(game.run_command(lp, "setblock 5 199 5 slime_block"));
                    assert!(game.run_command(
                        lp,
                        "summon tnt 5.5 200.5 5.5 {fuse:80,Motion:[0d,-0.4d,0d]}"
                    ));
                    let push = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                                lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                                movement| {
                        let key = lp.common.lv.bodies.tnts.iter().next().unwrap().0;
                        let base = lp.common.lv.store.base(key).unwrap();
                        let tnt = lp.common.lv.bodies.tnts.get(key).unwrap();
                        let (bounds, at, on_ground) = (
                            tnt.bounds_at(base.position()),
                            [base.position().x, base.position().z],
                            tnt.ground.on_ground,
                        );
                        game.move_pushed(
                            lp,
                            MoveWho::Entity(key),
                            bounds,
                            at,
                            0.0,
                            on_ground,
                            movement,
                            Direction::Down,
                            &mut Vec::new(),
                        );
                    };
                    push(game, lp, Vec3::ZERO);
                    let key = lp.common.lv.bodies.tnts.iter().next().unwrap().0;
                    assert_eq!(lp.common.lv.store.base(key).unwrap().position().y, 200.5);
                    assert_eq!(lp.common.lv.store.base(key).unwrap().velocity.y, -0.4);
                    push(game, lp, Vec3::new(0.0, -0.51, 0.0));
                    let expected = 0.3510000138133766_f64;
                    assert_eq!(
                        lp.common.lv.store.base(key).unwrap().velocity.y.to_bits(),
                        expected.to_bits()
                    );
                    let (at, v) = {
                        let base = lp.common.lv.store.base(key).unwrap();
                        (base.position(), base.velocity)
                    };
                    let id = lp.common.lv.store.base(key).unwrap().id.get();
                    game.entity(lp, id)
                        .unwrap()
                        .set_pos(&mut ServerAt { g: game, lp }, [at.x, 200.5, at.z])
                        .unwrap();
                    game.entity(lp, id)
                        .unwrap()
                        .set_delta_movement(&mut ServerAt { g: game, lp }, [v.x, -0.4, v.z])
                        .unwrap();
                    push(game, lp, Vec3::new(0.0, -0.51, 0.0));
                    assert_eq!(lp.common.lv.store.base(key).unwrap().position().y, 200.5);
                    assert_eq!(lp.common.lv.store.base(key).unwrap().velocity.y, -0.4);
                });
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_no_request_and_exhausted_budget_keep_state() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let i = added_mob(game, lp, 20, "horse", true, 8.5);
                added_push(game, lp, i, Vec3::ZERO);
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(i)
                        .unwrap()
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND)
                );
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    Vec3::new(8.5, 202.0, 4.5)
                );
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(i)
                    .unwrap()
                    .set_saddle(Some(sunrise_items::items::ItemStack::new(
                        "minecraft:saddle",
                        1,
                    )));
                assert!(game.run_command(lp, "ride @s mount 000000ff-0000-0001-0000-000000000014"));
                let id = lp.common.lv.store.base(i).unwrap().id.get();
                assert_eq!(game.side_player_vehicle(lp), Some(id));
                added_push(game, lp, i, Vec3::new(0.51, 0.0, 0.0));
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(i)
                        .unwrap()
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                    "occupied path remains excluded"
                );
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    Vec3::new(9.01, 202.0, 4.5)
                );
                assert!(game.run_command(lp, "setblock 9 201 4 slime_block"));
                let mob_id = lp.common.lv.store.base(i).unwrap().id.get();
                let at = lp.common.lv.store.base(i).unwrap().position();
                game.entity(lp, mob_id)
                    .unwrap()
                    .set_pos(&mut ServerAt { g: game, lp }, [at.x, 202.25, at.z])
                    .unwrap();
                game.entity(lp, mob_id)
                    .unwrap()
                    .set_delta_movement(&mut ServerAt { g: game, lp }, [0.0, -1.0, 0.0])
                    .unwrap();
                let rest = lp.common.lv.store.level_at_rest().unwrap();
                lp.common.lv.store.ack_sync(
                    &rest,
                    i,
                    sunrise_sim::store::entity_store::SyncBits::POSITION,
                );
                added_push(game, lp, i, Vec3::new(0.0, -0.5, 0.0));
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().velocity.y,
                    -1.0,
                    "the controlling rider's client owns restitution"
                );
                assert_eq!(lp.common.lv.store.base(i).unwrap().position().y, 202.0);
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(i)
                        .unwrap()
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                    "even the observer records vertical collision"
                );
                assert!(!lp.common.lv.store.sync(i).is_some_and(|bits| {
                    bits.contains(sunrise_sim::store::entity_store::SyncBits::POSITION)
                }));
                assert!(game.run_command(lp, "ride @s dismount"));
                assert!(game.side_player_vehicle(lp).is_none());
                assert!(lp.common.lv.bodies.mobs.get(i).unwrap().rider.is_none());
                assert!(
                    lp.common
                        .lv
                        .store
                        .riding()
                        .first_passenger(sunrise_sim::store::occupant::ServerOccupant::Entity(i))
                        .is_none()
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .riding()
                        .vehicle_of(sunrise_sim::store::occupant::ServerOccupant::Entity(i))
                        .is_none()
                );
                assert!(!lp.common.lv.bodies.mobs.get(i).unwrap().extra.passenger);
                let before = lp.common.lv.store.base(i).unwrap().position();
                added_push(game, lp, i, Vec3::new(0.25, 0.0, 0.0));
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    before,
                    "real same-tick piston budget is exhausted"
                );
                assert!(
                    lp.common
                        .lv
                        .store
                        .base(i)
                        .unwrap()
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                    "limitedZERO precedes the ground update"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_blocked_request_updates_ground_before_tiny_return() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "fill 9 202 4 9 204 4 stone"));
                let width = game.res.mob_types().get("minecraft:husk").unwrap().width as f32;
                let x = 9.0 - f64::from(width) * 0.5;
                let i = added_mob(game, lp, 21, "husk", true, x);
                let at = lp.common.lv.store.base(i).unwrap().position();
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(i)
                        .unwrap()
                        .bounds_at(at)
                        .max_position()
                        .x,
                    9.0
                );
                let before = lp.common.lv.store.base(i).unwrap().position();
                added_push(game, lp, i, Vec3::new(0.25, 0.0, 0.0));
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    before,
                    "actual loaded wall blocks the nonzero request"
                );
                assert!(
                    !lp.common
                        .lv
                        .store
                        .base(i)
                        .unwrap()
                        .flags
                        .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                    "Entity.move ground ordering, source/unit-only coverage"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_client_role_ai_and_vertical_ground_state() {
        use sunrise_gameplay_common::game::execution_role::ExecutionRole as Role;
        for (role, no_ai, movement, on_ground) in [
            (
                Role::IntegratedServer,
                false,
                Vec3::new(0.25, 0.0, 0.0),
                false,
            ),
            (
                Role::IntegratedServer,
                true,
                Vec3::new(0.0, 0.25, 0.0),
                false,
            ),
        ] {
            with_role_game(role, |game| {
                game.with_turn(|game, lp| {
                    let i = added_mob(game, lp, 22, "husk", no_ai, 8.5);
                    let before = lp.common.lv.store.base(i).unwrap().position();
                    added_push(game, lp, i, movement);
                    assert_eq!(
                        lp.common.lv.store.base(i).unwrap().position(),
                        before.add_vector(movement)
                    );
                    assert_eq!(
                        lp.common
                            .lv
                            .store
                            .base(i)
                            .unwrap()
                            .flags
                            .contains(sunrise_sim::store::base::BaseFlags::ON_GROUND),
                        on_ground,
                        "{role:?}, NoAI={no_ai}"
                    );
                });
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn h255_added_partial_push_reads_slime_after_the_position_changes() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                assert!(game.run_command(lp, "setblock 8 201 4 slime_block"));
                let i = added_mob(game, lp, 23, "iron_golem", true, 8.5);
                let mob_id = lp.common.lv.store.base(i).unwrap().id.get();
                let at = lp.common.lv.store.base(i).unwrap().position();
                game.entity(lp, mob_id)
                    .unwrap()
                    .set_pos(&mut ServerAt { g: game, lp }, [at.x, 202.25, at.z])
                    .unwrap();
                game.entity(lp, mob_id)
                    .unwrap()
                    .set_delta_movement(&mut ServerAt { g: game, lp }, [0.0, -1.0, 0.0])
                    .unwrap();
                let rest = lp.common.lv.store.level_at_rest().unwrap();
                lp.common.lv.store.ack_sync(
                    &rest,
                    i,
                    sunrise_sim::store::entity_store::SyncBits::POSITION,
                );
                added_push(game, lp, i, Vec3::new(0.0, -0.5, 0.0));
                assert_eq!(
                    lp.common.lv.store.base(i).unwrap().position(),
                    Vec3::new(8.5, 202.0, 4.5)
                );
                assert!(lp.common.lv.store.base(i).unwrap().velocity.y > 0.9);
                assert!(lp.common.lv.store.sync(i).is_some_and(|bits| {
                    bits.contains(sunrise_sim::store::entity_store::SyncBits::POSITION)
                }));
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod lid_push_tests {
    use super::h255_mob_piston_ground_tests::with_game;
    use sunrise_gameplay_common::game::creatures::ModGameExt1;
    use sunrise_gameplay_common::game::piston_push::Lid;

    use sunrise_core::geometry::{Aabb, Vec3};
    use sunrise_sim::mobs::{MobEvent, Species};
    use sunrise_sim::store::key::EntityKey;

    fn at_x(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        mut keys: impl Iterator<Item = EntityKey>,
        x: f64,
    ) -> EntityKey {
        keys.find(|&key| lp.common.lv.store.base(key).unwrap().position().x == x)
            .unwrap()
    }

    fn shulker(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ) -> u32 {
        assert!(game.run_command(lp, "summon minecraft:shulker 24 200 24 {NoAI:1b}"));
        let key = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .find(|(_, m)| m.species() == Species::Shulker)
            .expect("the shulker")
            .0;
        lp.common.lv.store.base(key).unwrap().id.get()
    }

    fn area(x0: f64, z0: f64, x1: f64, z1: f64) -> Aabb {
        Aabb::new(Vec3::new(x0, 200.0, z0), Vec3::new(x1, 201.0, z1))
    }

    fn item_y(
        _game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
    ) -> f64 {
        let (item, _) = lp.common.lv.bodies.items.iter().next().expect("the item");
        lp.common.lv.store.base(item).unwrap().position().y
    }

    fn arrow_y(
        _game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
    ) -> f64 {
        let (arrow, _) = lp
            .common
            .lv
            .bodies
            .projectiles
            .iter()
            .find(|(_, p)| p.arrow.is_some())
            .expect("the arrow");
        lp.common.lv.store.base(arrow).unwrap().position().y
    }

    #[test]
    #[ignore = "daily"]
    fn forced_living_moves_land_booted_bodies_on_powder_snow() {
        use sunrise_core::position::BlockPos;
        use sunrise_world::entity_move::MoverType;

        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::piston_push_server::lid_push_tests::forced_living_moves_land_booted_bodies_on_powder_snow",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                    assert!(game.run_command(lp, "fill 8 200 8 15 200 8 powder_snow"));
                    for (i, cause) in [MoverType::Piston, MoverType::ShulkerBox]
                        .into_iter()
                        .enumerate()
                    {
                        let x = 8 + 4 * i as i32;
                        for (kind, x) in [("armor_stand", x), ("zombie", x + 2)] {
                            assert!(game.run_command(lp, &format!(
                                r#"summon {kind} {x}.5 201.25 8.5 {{NoAI:1b,equipment:{{feet:{{id:"minecraft:leather_boots",count:1}}}}}}"#,
                            )));
                        }
                        for (x, is_stand) in [(x, true), (x + 2, false)] {
                            let at = f64::from(x) + 0.5;
                            let key = if is_stand {
                                at_x(lp, lp.common.lv.bodies.armor_stands.iter().map(|(k, _)| k), at)
                            } else {
                                at_x(lp, lp.common.lv.bodies.mobs.iter().map(|(k, _)| k), at)
                            };
                            let moved =
                                game.move_listed_entity(lp, key, cause, Vec3::new(0.0, -0.5, 0.0));
                            assert_eq!(moved.y, -0.25, "{cause:?}");
                            let flags = lp.common.lv.store.base(key).unwrap().flags;
                            let ground = if is_stand {
                                lp.common.lv.bodies.armor_stands.get(key).unwrap().ground
                            } else {
                                lp.common.lv.bodies.mobs.get(key).unwrap().ground.with_flags(flags)
                            };
                            assert!(ground.on_ground);
                            assert_eq!(ground.supporting_block, Some(BlockPos::new(x, 200, 8)));
                        }
                    }
                })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn shulker_push_updates_stand_support_in_both_join_orders() {
        use sunrise_core::position::BlockPos;

        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::piston_push_server::lid_push_tests::shulker_push_updates_stand_support_in_both_join_orders",
            || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        assert!(game.run_command(lp, "summon armor_stand 10.5 200.25 10.5"));
                        let shulker = shulker(game, lp);
                        assert!(game.run_command(lp, "summon armor_stand 13.5 200.25 10.5"));
                        let mut stands: Vec<EntityKey> = lp
                            .common
                            .lv
                            .bodies
                            .armor_stands
                            .iter()
                            .map(|(key, _)| key)
                            .collect();
                        stands.sort_by_key(|&key| lp.common.lv.store.base(key).unwrap().id.get());
                        assert!(lp.common.lv.store.base(stands[0]).unwrap().id.get() < shulker);
                        assert!(lp.common.lv.store.base(stands[1]).unwrap().id.get() > shulker);
                        let swept = area(9.0, 9.0, 15.0, 12.0);
                        game.handle_mob_events(
                            lp,
                            vec![MobEvent::LidPush {
                                shulker,
                                area: swept,
                                delta: [0.0, -0.5, 0.0],
                            }],
                        )
                        .unwrap();
                        for (&stand, x) in stands.iter().zip([10, 13]) {
                            let base = lp.common.lv.store.base(stand).unwrap();
                            let body = lp.common.lv.bodies.armor_stands.get(stand).unwrap();
                            assert_eq!(base.position().y, 200.0);
                            assert!(body.ground.on_ground);
                            assert_eq!(
                                body.ground.supporting_block,
                                Some(BlockPos::new(x, 199, 10))
                            );
                        }
                        game.handle_mob_events(
                            lp,
                            vec![MobEvent::LidPush {
                                shulker,
                                area: swept,
                                delta: [0.25, 0.0, 0.0],
                            }],
                        )
                        .unwrap();
                        for (&stand, x) in stands.iter().zip([10.75, 13.75]) {
                            let base = lp.common.lv.store.base(stand).unwrap();
                            let body = lp.common.lv.bodies.armor_stands.get(stand).unwrap();
                            assert_eq!(base.position().x, x);
                            assert!(!body.ground.on_ground);
                            assert_eq!(body.ground.supporting_block, None);
                        }
                    })
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_pushes_an_item_a_boat_and_a_projectile() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let shulker = shulker(game, lp);
                assert!(game.run_command(
                    lp,
                    "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
                ));
                assert!(game.run_command(lp, "summon minecraft:oak_boat 13.5 200 10.5"));
                assert!(
                    game.run_command(lp, "summon minecraft:arrow 16.5 200 10.5 {NoGravity:1b}")
                );
                game.handle_mob_events(
                    lp,
                    vec![MobEvent::LidPush {
                        shulker,
                        area: area(9.0, 9.0, 18.0, 12.0),
                        delta: [0.0, 0.25, 0.0],
                    }],
                )
                .unwrap();
                assert_eq!(item_y(game, lp), 200.25, "the item rises with the lid");
                let boat = lp.common.lv.bodies.boats.iter().next().unwrap().0;
                assert_eq!(
                    lp.common.lv.store.base(boat).unwrap().position().y,
                    200.25,
                    "the boat rises with the lid"
                );
                assert_eq!(arrow_y(game, lp), 200.25, "the arrow rises with the lid");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_wall_stops_what_a_shulker_lid_pushes() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let shulker = shulker(game, lp);
                assert!(game.run_command(lp, "setblock 10 201 10 minecraft:stone"));
                assert!(game.run_command(lp, "setblock 13 201 13 minecraft:stone"));
                assert!(game.run_command(lp, "setblock 2 202 2 minecraft:stone"));
                assert!(game.run_command(
                    lp,
                    "summon minecraft:item 10.5 200 10.5 {Item:{id:\"minecraft:stone\",count:1}}"
                ));
                assert!(game.run_command(lp, "summon minecraft:pig 13.5 200 13.5 {NoAI:1b}"));
                let lid = Lid::Shulker(shulker);
                game.lid_push(
                    lp,
                    lid,
                    area(10.0, 10.0, 11.0, 11.0),
                    Vec3::new(0.0, 1.0, 0.0),
                );
                game.lid_push(
                    lp,
                    lid,
                    area(13.0, 13.0, 14.0, 14.0),
                    Vec3::new(0.0, 0.5, 0.0),
                );
                game.lid_push(lp, lid, area(2.0, 2.0, 3.0, 3.0), Vec3::new(0.0, 0.5, 0.0));
                assert_eq!(item_y(game, lp), 200.75, "the stone stops the item");
                let pig = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .find(|(_, m)| m.species() == Species::Pig);
                let pig = lp
                    .common
                    .lv
                    .store
                    .base(pig.expect("the pig").0)
                    .unwrap()
                    .position()
                    .y;
                let pig_height = f64::from(0.9_f32);
                assert!(
                    (pig - (201.0 - pig_height)).abs() < 1.0e-9,
                    "the stone stops the pig: {pig}"
                );
                let player = lp.common.pl.player.as_ref().unwrap().position.y;
                let player_height = f64::from(1.8_f32);
                assert!(
                    (player - (202.0 - player_height)).abs() < 1.0e-9,
                    "the stone stops the player: {player}"
                );
            });
        });
    }

    fn dropped(
        _game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        item: &str,
    ) -> usize {
        lp.common
            .lv
            .bodies
            .items
            .iter()
            .filter(|(_, d)| &*d.stack.item == item)
            .count()
    }

    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_breaks_the_hanging_entities_it_meets() {
        with_game(|game| {
            game.with_turn(|game, lp| {
            let shulker = shulker(game, lp);
            assert!(game.run_command(
                lp, "summon minecraft:painting 10.5 200.5 10.5 {block_pos:[I;10,200,10],facing:2b,variant:\"minecraft:kebab\"}"
            ));
            assert!(game.run_command(
                lp, "summon minecraft:item_frame 13.5 200.5 10.5 {Facing:2b,Item:{id:\"minecraft:stick\",count:1}}"
            ));
            assert!(game.run_command(
                lp, "summon minecraft:item_frame 16.5 200.5 10.5 {Facing:2b,Fixed:1b,Item:{id:\"minecraft:stick\",count:1}}"
            ));
            assert!(game.run_command(lp, "summon minecraft:cushion 19.5 200 10.5"));
            assert_eq!(lp.common.lv.bodies.paintings.iter().len(), 1);
            assert_eq!(lp.common.lv.bodies.item_frames.iter().len(), 2);
            assert_eq!(lp.common.lv.bodies.cushions.iter().len(), 1);
            game.handle_mob_events(lp, vec![MobEvent::LidPush {
                shulker,
                area: area(9.0, 9.0, 21.0, 12.0),
                delta: [0.0, 0.25, 0.0],
            }])
            .unwrap();
            assert!(lp.common.lv.bodies.paintings.iter().len() == 0, "the painting broke");
            assert_eq!(dropped(game, lp, "minecraft:painting"), 1);
            assert_eq!(
                lp.common.lv.bodies.item_frames.iter().len(),
                1,
                "the loose frame broke"
            );
            let frame = lp.common.lv.bodies.item_frames.iter().next().unwrap().1;
            assert!(frame.fixed, "the fixed frame stays");
            assert!(frame.item.is_some(), "with its stick");
            assert_eq!(dropped(game, lp, "minecraft:item_frame"), 1);
            assert_eq!(dropped(game, lp, "minecraft:stick"), 1);
            assert!(lp.common.lv.bodies.cushions.iter().len() == 0, "the cushion broke");
            assert_eq!(dropped(game, lp, "minecraft:white_cushion"), 1);
        });
        });
    }

    /// `isPassengerOfSameVehicle` on the server walk: a shulker riding a boat
    /// leaves the boat and the player riding it where they are.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_spares_what_shares_its_vehicle() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let shulker = shulker(game, lp);
                assert!(game.run_command(lp, "summon minecraft:oak_boat 2.5 200 6.5"));
                let boat_key = lp.common.lv.bodies.boats.iter().next().unwrap().0;
                let boat = lp.common.lv.store.base(boat_key).unwrap().id.get();
                use sunrise_gameplay_common::game::commands_common::Target;
                assert!(game.start_riding_target(
                    lp,
                    Target::Mob(shulker),
                    Target::Boat(boat),
                    true
                ));
                assert!(game.start_riding_target(lp, Target::Player, Target::Boat(boat), true));
                let (around, lift) = (area(1.0, 1.0, 4.0, 8.0), Vec3::new(0.0, 0.25, 0.0));
                game.lid_push(lp, Lid::Shulker(shulker), around, lift);
                assert_eq!(
                    lp.common.lv.store.base(boat_key).unwrap().position().y,
                    200.0,
                    "the shulker's vehicle stays"
                );
                let player_y =
                    |_game: &sunrise_gameplay::game::ServerGame<'_>,
                     lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                        lp.common.pl.player.as_ref().unwrap().position.y
                    };
                assert_eq!(player_y(game, lp), 200.0, "its fellow passenger stays");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_leaves_no_physics_bodies_and_shulkers_be() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let shulker = shulker(game, lp);
                assert!(game.run_command(
                    lp,
                    "summon minecraft:armor_stand 10.5 200 10.5 {NoGravity:1b}"
                ));
                assert!(game.run_command(lp, "summon minecraft:shulker_bullet 13.5 200 10.5"));
                assert!(game.run_command(lp, "summon minecraft:shulker 16 200 10 {NoAI:1b}"));
                let lid = area(9.0, 9.0, 18.0, 12.0);
                let lift = Vec3::new(0.0, 0.25, 0.0);
                game.lid_push(lp, Lid::Shulker(shulker), lid, lift);
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(lp.common.lv.bodies.armor_stands.iter().next().unwrap().0)
                        .unwrap()
                        .position()
                        .y,
                    200.0,
                    "the stand has no physics"
                );
                let (bullet, _) = lp
                    .common
                    .lv
                    .bodies
                    .projectiles
                    .iter()
                    .next()
                    .expect("the bullet");
                assert_eq!(
                    lp.common.lv.store.base(bullet).unwrap().position().y,
                    200.0,
                    "the bullet has no physics"
                );
                let other = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, _)| key)
                    .find(|&key| lp.common.lv.store.base(key).unwrap().id.get() != shulker)
                    .expect("the other shulker");
                assert_eq!(
                    lp.common.lv.store.base(other).unwrap().position().y,
                    200.0,
                    "a shulker is not pushed"
                );
                game.lid_push(lp, Lid::Box, lid, lift);
                assert_eq!(
                    lp.common
                        .lv
                        .store
                        .base(lp.common.lv.bodies.armor_stands.iter().next().unwrap().0)
                        .unwrap()
                        .position()
                        .y,
                    200.25,
                    "a box's lid moves the stand"
                );
            });
        });
    }
}
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
