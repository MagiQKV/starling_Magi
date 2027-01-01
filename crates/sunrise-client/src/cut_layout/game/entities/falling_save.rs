#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::EntityId;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    };
    use sunrise_core::position::{BlockPos, ChunkPos};
    use sunrise_gameplay::game::server_side::ServerAt;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_ticks::NativeTicksGameExt1;
    use sunrise_sim::store::key::EntityKey;
    use {
        sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood,
        sunrise_gameplay::game::native_entity_refs::tests::with_game,
    };

    #[derive(Default)]
    struct Observed {
        landed_id: AtomicU32,
        detonated: AtomicBool,
    }

    struct Observer(Arc<Observed>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Observer {
        fn entity_tick_pre(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::EntityTickPreEvent<'_>,
        ) -> mod_api::Flow {
            mod_api::Flow::Continue
        }
        fn entity_tick_post(
            &self,
            _: mod_api::HostSide<'_>,
            _: &mut mod_api::EntityTickPostEvent<'_>,
        ) {
        }
        fn explosion_detonate(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::ExplosionDetonateEvent<'_>,
        ) {
            let id = self.0.landed_id.load(Ordering::Relaxed);
            assert_ne!(id, 0);
            assert!(
                host.entity(id).is_none(),
                "the earlier falling entity has landed"
            );
            assert!(event.entities.iter().all(|entity| entity.id().get() != id));
            self.0.detonated.store(true, Ordering::Relaxed);
        }
    }

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    #[test]
    #[ignore = "daily"]
    fn terminal_falling_blocks_balance_residency() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::falling_save::tests::terminal_falling_blocks_balance_residency",
            || {
                for listening in [false, true] {
                    let observed = Arc::new(Observed::default());
                    let mods: mod_api::Mods = if listening {
                        vec![mod_api::ModEntry::new(
                            "observer",
                            Box::new(Observer(observed.clone())),
                        )]
                    } else {
                        Vec::new()
                    }
                    .into();
                    mod_platform::testing::with_mods(mods, || {
                        with_game(|game| {
                            game.with_turn(|game, lp| {
                                game.options.dedicated = Some(Vec::new());
                                game.build_registries();
                                game.set_allow_commands(true);
                                prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
                                assert!(game.run_command(lp, "forceload add 0 0"));
                                let sand = game
                                    .pack
                                    .assets
                                    .registry
                                    .default_state("minecraft:sand")
                                    .unwrap();
                                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                                let mut ids = Vec::new();
                                for x in 0..6 {
                                    let spawned = game
                                        .level_spawn_falling_block(
                                            lp,
                                            level,
                                            sand,
                                            [2.0 * f64::from(x) + 0.5, 70.0, 0.5],
                                            [0.0; 3],
                                            mod_api::Falling::default(),
                                        )
                                        .unwrap()
                                        .expect("a falling block");
                                    ids.push(spawned.id().get());
                                }
                                // An observer activates the same dispatch without writing entity state.
                                let round = game.native_tick_round(lp);
                                assert_eq!(round.listening(), listening);
                                let falling_order =
                                    |lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                                        lp.common
                                            .lv
                                            .bodies
                                            .falling
                                            .iter()
                                            .map(|(key, _)| key)
                                            .collect::<Vec<EntityKey>>()
                                    };
                                let order = falling_order(lp);
                                let first = entity_key(lp, ids[0]).unwrap();
                                // Continuing falls keep every resident's identity and order;
                                // only the selected owner's state advances.
                                let untouched = lp
                                    .common
                                    .lv
                                    .store
                                    .base(entity_key(lp, ids[1]).unwrap())
                                    .unwrap()
                                    .position();
                                for _ in 0..3 {
                                    game.tick_falling_body(lp, first).unwrap();
                                    assert_eq!(lp.common.lv.bodies.falling.iter().len(), 6);
                                    assert_eq!(
                                        lp.common
                                            .lv
                                            .store
                                            .base(entity_key(lp, ids[1]).unwrap())
                                            .unwrap()
                                            .position(),
                                        untouched
                                    );
                                    assert_eq!(falling_order(lp), order);
                                }
                                let id = ids[0];
                                assert!(game.entity(lp, id).is_some());
                                observed.landed_id.store(id, Ordering::Relaxed);
                                let stone = game
                                    .pack
                                    .assets
                                    .registry
                                    .default_state("minecraft:stone")
                                    .unwrap();
                                lp.common.lv.world.set(0, 69, 0, stone).unwrap();
                                let at = lp
                                    .common
                                    .lv
                                    .store
                                    .base(entity_key(lp, id).unwrap())
                                    .unwrap()
                                    .position();
                                game.entity(lp, id)
                                    .unwrap()
                                    .set_pos(&mut ServerAt { g: game, lp }, [at.x, 70.0, at.z])
                                    .unwrap();
                                game.entity(lp, id)
                                    .unwrap()
                                    .set_delta_movement(
                                        &mut ServerAt { g: game, lp },
                                        [0.0, -0.5, 0.0],
                                    )
                                    .unwrap();
                                game.add_primed_tnt(
                                    lp,
                                    BlockPos::new(8, 70, 0),
                                    0.0,
                                    1,
                                    None,
                                    None,
                                );
                                lp.lv.chunk_ticking.tickets.update(None);
                                game.tick_entities_walk(lp, true).unwrap();
                                assert_eq!(lp.common.lv.bodies.tnts.iter().len(), 0);
                                assert!(
                                    entity_key(lp, id)
                                        .and_then(|key| lp.common.lv.bodies.falling.get(key))
                                        .is_none()
                                );
                                assert_eq!(lp.common.lv.bodies.falling.iter().len(), 5);
                                assert_eq!(lp.common.lv.world.block(0, 70, 0), sand);
                                assert_eq!(observed.detonated.load(Ordering::Relaxed), listening);
                                // Expired blocks permanently leave the resident list.
                                let resident = lp.common.lv.bodies.falling.iter().len();
                                for _ in 0..resident {
                                    let first = lp
                                        .common
                                        .lv
                                        .bodies
                                        .falling
                                        .iter()
                                        .next()
                                        .map(|(key, _)| key)
                                        .unwrap();
                                    lp.common.lv.bodies.falling.get_mut(first).unwrap().state =
                                        sunrise_world::registry::BlockStateId(0);
                                    game.tick_falling_body(lp, first).unwrap();
                                }
                                assert_eq!(lp.common.lv.bodies.falling.iter().len(), 0);
                            });
                        });
                    });
                }
            },
        );
    }
}
