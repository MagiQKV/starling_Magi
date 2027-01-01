#![cfg(test)]
#[cfg(test)]
pub(crate) mod tests {
    use crate::game::native_hooks::farmland_trample::tests::Choice;
    use crate::game::native_hooks::farmland_trample::tests::FIELD;
    use crate::game::native_hooks::farmland_trample::tests::Gardener;
    use crate::game::native_hooks::farmland_trample::tests::LANDING;
    use crate::game::native_hooks::farmland_trample::tests::LANDING_Y;
    use crate::game::native_hooks::farmland_trample::tests::Trace;
    use mod_api::*;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_game;
    use sunrise_gameplay_common::game_side;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::motion::PlayerMotion;

    #[test]
    #[ignore = "daily"]
    fn ordinary_moves_and_short_farmland_landings_do_not_pause() {
        sunrise_gameplay_common::game::in_own_process(
            "cut_layout::game::server_side::native_hooks_server::farmland_trample::tests::ordinary_moves_and_short_farmland_landings_do_not_pause",
            || {
                use sunrise_sim::{
                    health::{DamageLevel, LentLevel},
                    mobs::{Mob, ai},
                    motion::MotionWorld,
                    store::base::{DEFAULT_MAX_AIR, EntityBase},
                };

                let trace = Trace::default();
                mod_platform::testing::with_mods(
                    vec![ModEntry::new(
                        "gardener",
                        Box::new(Gardener(Choice::Allow, trace.clone())),
                    )]
                    .into(),
                    || {
                        with_game(|game| {
                            game.with_turn(|game, lp2| {
                            game.options.dedicated = Some(Vec::new());
                            lp2.lv
                                .streaming
                                .insert_remote(&mut lp2.common.lv.world, Chunk::empty(0, 0));
                            let registry = game.pack.assets.registry;
                            let farmland = registry.default_state("minecraft:farmland").unwrap();
                            let [x, y, z] = FIELD;
                            lp2.common.lv.world.set(x, y, z, farmland).unwrap();
                            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                            let mut lent = LentLevel::take(&mut lp2.common.lv.world).unwrap();
                            {
                                let host = sunrise_gameplay::game::server_side::ServerAtRef { g: &*game, lp: &*lp2 };
                                let view = host.mob_world_base(&[]);
                                let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                                let mut level = DamageLevel::lent(
                                    &lp2.common.lv.world,
                                    game.level_data.game_time,
                                    registry,
                                    &mut lent,
                                    Some(sunrise_gameplay_common::game::tables::GameItems::items(
                                        &*game,
                                    )),
                                    Some(&game.pack.block_registries),
                                    &game.damage_hooks,
                                    &damage_tags,
                                    &sunrise_sim::mobs::EmptyRides,
                                );
                                for walking in [false, true] {
                                    let (start_y, velocity) = if walking {
                                        (LANDING_Y, Vec3::new(0.125, -0.08, 0.0))
                                    } else {
                                        // Even the smallest random draw cannot pass this short fall.
                                        (64.125, Vec3::new(0.0, -0.5, 0.0))
                                    };
                                    let mut mob = Mob::new(pig.clone(), 0.0);
                                    let mut base = EntityBase::new(
                                        mod_api::EntityId::new(LANDING).unwrap(),
                                        mob.kind.type_key,
                                        [0, 0, 0, LANDING as i32],
                                        Vec3::new(1.5, start_y, 1.5),
                                        DEFAULT_MAX_AIR,
                                    );
                                    mob.ai.goals = Default::default();
                                    mob.ai.targets = Default::default();
                                    base.flags.set(sunrise_sim::store::base::BaseFlags::ON_GROUND, walking);
                                    base.velocity = velocity;
                                    let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
                                    let mut trample = None;
                                    let old_pos = mob.server_old().pos;
                                    let progress = ai::tick_until_consumption(
                                        &mut sunrise_sim::mobs::MobTurn {
                                            mob: &mut mob,
                                            base: &mut base,
                                            synced: &mut synced,
                                        },
                                        old_pos,
                                        &view,
                                        &mut level,
                                        &mut Vec::new(),
                                        &mut trample,
                                    );
                                    assert!(trample.is_none());
                                    assert!(
                                        matches!(progress, ai::TickProgress::Complete(true)),
                                        "walking={walking}: {progress:?}"
                                    );
                                    assert!(base.flags.contains(sunrise_sim::store::base::BaseFlags::ON_GROUND));
                                    assert_eq!(base.position().y, LANDING_Y);
                                    assert_eq!(base.fall_distance, 0.0);
                                    assert_eq!(base.position().x > 1.5, walking);
                                }
                            }
                            lent.give_back(&mut lp2.common.lv.world).unwrap();

                            // The guest motion pass finishes a short fall by itself:
                            // `None` means no continuation and no return to the owning host.
                            let mut guest =
                                PlayerMotion::new(game.motion, Vec3::new(1.5, LANDING_Y, 1.5));
                            guest.fall_distance = 0.125;
                            let meta =
                                sunrise_gameplay_common::game::side_ops::world::WorldSideGameExt::side_game_side_meta(game, &lp2.common, &lp2.pl);
                            let session_lock = meta.session_lock;
                            let side = game_side!(lp2;
                                game.common,
                                meta,
                                game.common.level.enabled_features.as_arc(),
                                session_lock.then(|| game.common.res.items())
                            );
                            let items = match (
                                &game.common.server_items,
                                game.server.world_tables.0.as_ref(),
                            ) {
                                (Some(items), _) => &**items,
                                (None, Some(tables)) => &tables.items,
                                (None, None) => game.common.res.items(),
                            };
                            let damage_tags = sunrise_entity_data::damage::test_generation(&[]);
                            let mut motion = MotionWorld {
                                side: &side,
                                entities: &[],
                                player: &mut guest,
                                scene: &mut lp2.common.lv.world,
                                assets: &game.common.pack.assets,
                                collision_binding: game.common.collision,
                                resources: game.common.motion,
                                game_time: game.common.level_data.game_time,
                                health_rules: game.common.level_data.health_rules,
                                health: &game.common.health_resources,
                                tag_items: Some(items),
                                damage_tags: &damage_tags,
                                loop_context: &game.common.loop_context,
                                damage_hooks: &game.common.damage_hooks,
                                block_registries: Some(&game.common.pack.block_registries),
                            };
                            assert!(
                                motion
                                    .check_guest_fall_damage(
                                        -0.125,
                                        true,
                                        farmland,
                                        BlockPos::new(x, y, z)
                                    )
                                    .unwrap()
                                    .is_none()
                            );
                            assert_eq!(guest.fall_distance, 0.0);
                            assert_eq!(lp2.common.lv.world.block(x, y, z), farmland);
                            assert!(trace.lock().unwrap().is_empty());
                        });
                        });
                    },
                );
            },
        );
    }
}
