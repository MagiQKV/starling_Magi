#[cfg(any(test, feature = "test-support"))]
pub mod sweep_tests {
    /// Sweeps the player's move through two stone blocks; returns velocity x before and after, and whether it died.
    pub fn sweep_game_player(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> (f64, f64, bool) {
        game.options.dedicated = Some(Vec::new());
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        lp.common.lv.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
        );
        for x in [1, 2] {
            lp.common.lv.world.set(x, 100, 0, stone).unwrap();
        }
        if lp.common.pl.player.is_none() {
            game.hold_console_body(
                lp,
                Box::new(sunrise_sim::motion::PlayerMotion::new(
                    game.motion,
                    sunrise_core::geometry::Vec3::new(0.5, 100.0, 0.5),
                )),
            );
        }
        lp.common.pl.player.as_mut().unwrap().history.add(
            sunrise_world::entity_move::MovementRecord {
                from: sunrise_core::geometry::Vec3::new(0.5, 100.0, 0.5),
                to: sunrise_core::geometry::Vec3::new(2.5, 100.0, 0.5),
                original: None,
            },
        );
        sweep_game_player_live(
            game,
            lp,
            sunrise_core::geometry::Vec3::new(0.5, 100.0, 0.5),
            false,
        )
    }

    /// Runs the player's inside-block sweep: collect, flush live, then finish freezing.
    pub fn sweep_game_player_live(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        from: sunrise_core::geometry::Vec3,
        with_stuck_pass: bool,
    ) -> (f64, f64, bool) {
        use sunrise_sim::motion::MotionWorld;
        let before = lp.common.pl.player.as_ref().unwrap().velocity.x;
        let effects = {
            let sunrise_gameplay_common::game::CommonGame {
                pack,
                motion,
                health_resources,
                damage_hooks,
                loop_context,
                collision,
                level_data,
                ..
            } = &mut game.common;
            let lv = &mut lp.common.lv;
            let pl = &mut lp.common.pl;
            let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
            let entities: [sunrise_core::geometry::Aabb; 0] = [];
            sunrise_sim::block_contact::in_level(
                sunrise_sim::parallel::TickThread::mint(),
                Some("minecraft:overworld"),
                || {
                    let mut w = MotionWorld {
                        side: sunrise_sim::motion::dry_side(),
                        tag_items: None,
                        damage_tags: &damage_tags,
                        block_registries: Some(&pack.block_registries),
                        loop_context,
                        damage_hooks,
                        entities: &entities,
                        player: pl.player.as_mut().unwrap(),
                        scene: &mut lv.world,
                        assets: &pack.assets,
                        collision_binding: collision,
                        resources: motion,
                        game_time: level_data.game_time,
                        health_rules: level_data.health_rules,
                        health: health_resources,
                    };
                    if with_stuck_pass {
                        w.server_stuck_in_blocks(from).unwrap();
                    }
                    w.collect_server_block_damage(from).unwrap()
                },
            )
        };
        game.flush_player_inside(lp, effects);
        {
            let sunrise_gameplay_common::game::CommonGame {
                pack,
                motion,
                health_resources,
                damage_hooks,
                loop_context,
                collision,
                level_data,
                ..
            } = &mut game.common;
            let lv = &mut lp.common.lv;
            let pl = &mut lp.common.pl;
            let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
            let entities: [sunrise_core::geometry::Aabb; 0] = [];
            let mut w = MotionWorld {
                side: sunrise_sim::motion::dry_side(),
                tag_items: None,
                damage_tags: &damage_tags,
                block_registries: Some(&pack.block_registries),
                loop_context,
                damage_hooks,
                entities: &entities,
                player: pl.player.as_mut().unwrap(),
                scene: &mut lv.world,
                assets: &pack.assets,
                collision_binding: collision,
                resources: motion,
                game_time: level_data.game_time,
                health_rules: level_data.health_rules,
                health: health_resources,
            };
            let _ = w.finish_server_block_damage_freezing();
        }
        let player = lp.common.pl.player.as_ref().unwrap();
        (before, player.velocity.x, player.health.dead_or_dying())
    }
    /// The item's sweep fixture: the same blocks as the player's, for `sweep_item_inside`.
    pub fn item_at_blocks(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> sunrise_sim::entities::ItemEntity {
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        lp.common.lv.world.chunks.insert(
            (0, 0),
            std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
        );
        for x in [1, 2] {
            lp.common.lv.world.set(x, 100, 0, stone).unwrap();
        }
        let mut item = sunrise_sim::entities::ItemEntity::new(
            sunrise_items::items::ItemStack::new("minecraft:stone", 1),
            sunrise_core::geometry::Vec3::new(2.5, 100.0, 0.5),
            0.0,
        );
        item.previous = sunrise_core::geometry::Vec3::new(0.5, 100.0, 0.5);
        item
    }
}
