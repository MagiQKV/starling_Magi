#![cfg(test)]
use mod_api::LevelRef;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use core::ops::ControlFlow;
    use mod_api::{
        Hooks, LevelReadError, RaidReadError, RaidRef, RaidStateChangeEvent, RaidStatus,
        ServerHost, WorldEpoch,
    };
    use std::sync::{Arc, Mutex};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::execution_role::ExecutionRole;
    use sunrise_gameplay_common::game::test_fixtures::fixture_resident_column;
    use sunrise_sim::mobs::{Mob, raider};

    fn collect_visit<T, E>(
        enumerate: impl FnOnce(&mut dyn FnMut(T) -> ControlFlow<()>) -> Result<ControlFlow<()>, E>,
    ) -> Result<Vec<T>, E> {
        let mut entries = Vec::new();
        let result = enumerate(&mut |entry| {
            entries.push(entry);
            ControlFlow::Continue(())
        });
        match result {
            Ok(flow) => {
                assert_eq!(flow, ControlFlow::Continue(()));
                Ok(entries)
            }
            Err(error) => {
                assert!(entries.is_empty());
                Err(error)
            }
        }
    }

    type RaidObservation = (RaidRef, String, Option<RaidStatus>, bool);
    struct RaidObserver(Arc<Mutex<Vec<RaidObservation>>>);

    #[mod_api::__subscriptions]
    impl Hooks for RaidObserver {
        fn raid_state_change(
            &self,
            host: &mut dyn ServerHost,
            event: &mut RaidStateChangeEvent<'_>,
        ) {
            let status = event.raid.status(host);
            let wrote = event.state == "stopped" && event.raid.set_omen_level(host, 17);
            self.0
                .lock()
                .unwrap()
                .push((event.raid, event.state.to_owned(), status, wrote));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn raid_events_keep_the_owning_level_with_colliding_ids() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "raid-observer",
            Box::new(RaidObserver(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                    assert!(
                        game.create_or_extend_raid(lp, [10, 70, 10], Some(2))
                            .is_some()
                    );
                    let raid = level
                        .raid_at(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            [10, 70, 10],
                        )
                        .unwrap();
                    assert!(
                        (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                            && !game.common.options.execution_role.is_client())
                        .then_some(lp.common.lv.dim())
                        .filter(|_| game
                            .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                            .is_ok())
                        .is_some()
                    );
                    game.read_raids(lp);
                    let current = game.level(lp, lp.common.lv.dim().id()).unwrap();
                    let (id, _) = lp
                        .lv
                        .raiding
                        .raids_mut(current.dimension_id())
                        .unwrap()
                        .create_or_extend([100, 70, 100], 2, None, 7);
                    assert_eq!(id, raid.id());
                    let other = current
                        .raid(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            id,
                        )
                        .unwrap();
                    let before =
                        other.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp,
                        });
                    assert!(
                        raid.stop(&mut sunrise_gameplay::game::server_side::ServerAt {
                            g: game,
                            lp
                        })
                    );
                    assert_eq!(
                        raid.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Some(17)
                    );
                    assert_eq!(
                        other.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        before
                    );
                    assert!(
                        other.is_active(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: game,
                            lp: &*lp
                        })
                    );
                    game.raid_command_stop(lp, id);
                    let tick_id = lp
                        .lv
                        .raiding
                        .raids_mut(current.dimension_id())
                        .unwrap()
                        .create_or_extend([200, 70, 200], 2, None, 7)
                        .0;
                    let tick_raid = current
                        .raid(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                            tick_id,
                        )
                        .unwrap();
                    game.level_data.health_rules.difficulty =
                        sunrise_world::food::Difficulty::Peaceful;
                    game.tick_raids(lp);
                    let records = seen.lock().unwrap();
                    assert_eq!(records.len(), 4);
                    assert_eq!(
                        records[0],
                        (raid, "triggered".into(), Some(RaidStatus::Ongoing), false)
                    );
                    assert_eq!(
                        records[1],
                        (raid, "stopped".into(), Some(RaidStatus::Stopped), true)
                    );
                    assert_eq!(
                        records[2],
                        (other, "stopped".into(), Some(RaidStatus::Stopped), true)
                    );
                    assert_eq!(
                        records[3],
                        (tick_raid, "stopped".into(), Some(RaidStatus::Stopped), true)
                    );
                });
            })
        });
    }

    fn raider_mob(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
        raid: i32,
        wave: i32,
        health: f32,
    ) {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:pillager")
            .unwrap()
            .clone();
        let mut mob = Mob::new(kind, 0.0);
        let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&mob, None);
        synced.set_health(health);
        let state = raider::state_mut(&mut mob);
        state.raid_id = Some(raid);
        state.wave = wave;
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            mob.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(5.0, 70.0, 5.0),
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        game.admit_new_mob_with_synced(
            lp,
            base,
            sunrise_sim::store::cold::ColdBase::new(),
            mob,
            &synced,
        );
    }

    #[test]
    #[ignore = "daily"]
    fn saved_raids_are_found_before_the_first_raid_tick() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                let root = std::env::temp_dir().join(format!("raid-early-{}", std::process::id()));
                game.server.session.install_fixture_root(root.clone());
                assert!(game.raid_command_create(lp, [10, 70, 10], 2));
                game.save_raids(lp);
                // The world opens again and reads the raids, as `finish_open_world` does.
                (game.server.raiding.0, lp.lv.raiding) =
                    sunrise_gameplay::game::server_side::raids::Raiding::with_level();
                game.read_raids(lp);
                use sunrise_core::random::RandomSource;
                let before = lp.common.lv.world.random.get().clone().next_long();
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let raid = game.level_raid_at(lp, level, [10, 70, 10]).unwrap();
                assert_eq!(game.raid_center(lp, raid), Some([10, 70, 10]));
                assert_eq!(game.raid_omen_level(lp, raid), Some(2));
                // Reading drew nothing from the world random; the raid tick seeds.
                assert_eq!(lp.common.lv.world.random.get().clone().next_long(), before);
                let _ = std::fs::remove_dir_all(root);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn raid_handles_read_a_raid_and_stop_it() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .session
                    .install_fixture_root(lp.lv.save.0.root.clone());
                game.options.dedicated = Some(Vec::new());
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                game.read_raids(lp);
                assert_eq!(
                    collect_visit(|visit| level.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![])
                );
                assert!(game.raid_command_create(lp, [10, 70, 10], 3));
                let raid = game.level_raid_at(lp, level, [12, 70, 9]).unwrap();
                assert_eq!(game.level_raid(lp, level, raid.id()), Some(raid));
                assert_eq!(
                    collect_visit(|visit| level.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![raid])
                );
                assert_eq!(raid.level(), level);
                assert_eq!(game.level_raid_at(lp, level, [1000, 70, 10]), None);
                assert_eq!(game.raid_center(lp, raid), Some([10, 70, 10]));
                assert_eq!(game.raid_omen_level(lp, raid), Some(3));
                assert_eq!(game.raid_has_bonus_wave(lp, raid), Some(true));
                assert_eq!(game.raid_groups_spawned(lp, raid), Some(0));
                assert_eq!(
                    game.raid_num_groups(lp, raid),
                    Some(sunrise_sim::raid::num_groups(game.difficulty_id(lp)))
                );
                assert!(!game.raid_is_started(lp, raid));
                assert!(game.raid_is_active(lp, raid));
                assert_eq!(game.raid_status(lp, raid), Some(RaidStatus::Ongoing));
                assert_eq!(game.raid_total_health(lp, raid), Some(0.0));
                assert_eq!(game.raid_bar_progress(lp, raid), Some(0.0));
                assert_eq!(
                    collect_visit(|visit| raid.visit_heroes(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![])
                );
                game.native_level_raids_mut(lp, level)
                    .unwrap()
                    .get_mut(raid.id())
                    .unwrap()
                    .add_hero([1, 2, 3, 4]);
                assert_eq!(
                    collect_visit(|visit| raid.visit_heroes(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![0x0000_0001_0000_0002_0000_0003_0000_0004])
                );

                raider_mob(game, lp, 41, raid.id(), 1, 12.5);
                raider_mob(game, lp, 42, raid.id(), 2, 7.5);
                raider_mob(game, lp, 43, raid.id() + 1, 1, 9.0);
                assert_eq!(game.raid_living_health(lp, raid), Some(20.0));
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let first = game.entity(lp, 41).unwrap();
                let second = game.entity(lp, 42).unwrap();
                assert_eq!(
                    collect_visit(|visit| raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![first, second])
                );
                let mut visited = Vec::new();
                assert_eq!(
                    raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        &mut |member| {
                            visited.push(member);
                            ControlFlow::Break(())
                        }
                    ),
                    Ok(ControlFlow::Break(()))
                );
                assert_eq!(visited, [first]);
                assert_eq!(
                    collect_visit(|visit| raid.visit_wave_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        2,
                        visit
                    )),
                    Ok(vec![second])
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_wave_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        3,
                        visit
                    )),
                    Ok(vec![])
                );
                let mob = game.mob(lp, first).unwrap();
                assert_eq!(game.mob_raid(lp, mob), Some(raid));
                let other = game.mob(lp, game.entity(lp, 43).unwrap()).unwrap();
                assert_eq!(game.mob_raid(lp, other), None);

                assert!(game.raid_set_omen_level(lp, raid, 5));
                assert_eq!(game.raid_omen_level(lp, raid), Some(5));
                assert!(game.raid_set_omen_level(lp, raid, -1));
                assert_eq!(game.raid_omen_level(lp, raid), Some(-1));
                assert!(game.raid_set_omen_level(lp, raid, i32::MAX));
                assert_eq!(game.raid_omen_level(lp, raid), Some(i32::MAX));
                assert!(game.raid_set_omen_level(lp, raid, 5));
                assert_eq!(game.raid_omen_level(lp, raid), Some(5));

                assert!(game.raid_stop(lp, raid));
                assert_eq!(game.raid_status(lp, raid), Some(RaidStatus::Stopped));
                assert!(!game.raid_is_active(lp, raid));
                assert!(!game.raid_stop(lp, raid));
                assert_eq!(game.level_raid_at(lp, level, [10, 70, 10]), None);
                assert_eq!(
                    collect_visit(|visit| level.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![raid])
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn parked_raid_handles_read_and_write_their_own_level() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .session
                    .install_fixture_root(lp.lv.save.0.root.clone());
                game.options.dedicated = Some(Vec::new());
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert!(game.raid_command_create(lp, [10, 70, 10], 3));
                let raid = level
                    .raid_at(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [10, 70, 10],
                    )
                    .unwrap();
                raider_mob(game, lp, 42, raid.id(), 2, 12.0);
                raider_mob(game, lp, 43, raid.id(), 1, 0.0);
                raider_mob(game, lp, 44, raid.id() + 7, 2, 18.0);
                fixture_resident_column(&mut lp.common.lv.world, (0, 0));
                let member = game.entity(lp, 42).unwrap();
                let total = raid.total_health(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp,
                });
                let groups = raid.num_groups(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp,
                });
                let progress =
                    raid.bar_progress(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    });
                let started = raid.is_started(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp,
                });

                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                game.read_raids(lp);
                let current = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let (other_id, _) = lp
                    .lv
                    .raiding
                    .raids_mut(current.dimension_id())
                    .unwrap()
                    .create_or_extend([100, 70, 100], 2, None, 7);
                assert_eq!(other_id, raid.id()); // Raid ids are local to a level.
                raider_mob(game, lp, 60, other_id, 2, 19.0);
                let other = current
                    .raid(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        other_id,
                    )
                    .unwrap();
                let other_omen =
                    other.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    });

                assert_eq!(
                    level.raid(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        raid.id()
                    ),
                    Some(raid)
                );
                assert_eq!(
                    level.raid_at(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [10, 70, 10]
                    ),
                    Some(raid)
                );
                assert_eq!(
                    collect_visit(|visit| level.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![raid])
                );
                assert_eq!(
                    raid.center(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some([10, 70, 10])
                );
                assert_eq!(
                    raid.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(3)
                );
                assert_eq!(
                    raid.groups_spawned(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(0)
                );
                assert_eq!(
                    raid.num_groups(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    groups
                );
                assert_eq!(
                    raid.has_bonus_wave(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(true)
                );
                assert_eq!(
                    raid.is_started(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    started
                );
                assert!(
                    raid.is_active(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert_eq!(
                    raid.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(RaidStatus::Ongoing)
                );
                assert_eq!(
                    raid.total_health(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    total
                );
                assert_eq!(
                    raid.living_health(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(12.0)
                );
                assert_eq!(
                    raid.bar_progress(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    progress
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![member])
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_wave_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        2,
                        visit
                    )),
                    Ok(vec![member])
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_wave_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        1,
                        visit
                    )),
                    Ok(vec![])
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_heroes(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![])
                );
                game.native_level_raids_mut(lp, level).unwrap().dirty = false;
                assert!(raid.set_omen_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    i32::MAX
                ));
                assert!(game.native_level_raids_mut(lp, level).unwrap().dirty);
                assert_eq!(
                    raid.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(i32::MAX)
                );
                assert_eq!(
                    other.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    other_omen
                );
                assert_eq!(
                    other.living_health(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(19.0)
                );
                game.native_level_raids_mut(lp, level).unwrap().dirty = false;
                assert!(
                    raid.stop(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                );
                assert!(
                    !raid.stop(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                );
                assert_eq!(
                    raid.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(RaidStatus::Stopped)
                );
                assert!(
                    !raid.is_active(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert!(
                    other.is_active(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    })
                );
                assert_eq!(
                    lp.common.lv.dim(),
                    sunrise_gameplay_common::game::Dim::Nether
                );
                assert_eq!(
                    level.raid_at(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        [10, 70, 10]
                    ),
                    None
                );
                assert_eq!(
                    level.raid(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        raid.id()
                    ),
                    Some(raid)
                );
                assert!(
                    game.server
                        .levels
                        .0
                        .home_of(level.dimension_id())
                        .unwrap()
                        .server
                        .raiding
                        .raids(level.dimension_id())
                        .unwrap()
                        .dirty
                );

                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Overworld
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Overworld)
                        .is_ok())
                    .is_some()
                );
                assert_eq!(
                    raid.omen_level(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(i32::MAX)
                );
                assert_eq!(
                    raid.status(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Some(RaidStatus::Stopped)
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Ok(vec![member])
                );
                assert!(
                    (lp.common.lv.dim() != sunrise_gameplay_common::game::Dim::Nether
                        && !game.common.options.execution_role.is_client())
                    .then_some(lp.common.lv.dim())
                    .filter(|_| game
                        .set_root_dim(lp, sunrise_gameplay_common::game::Dim::Nether)
                        .is_ok())
                    .is_some()
                );
                game.server.levels.0.clear();
                assert_eq!(
                    raid.center(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    None
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Err(RaidReadError::Stale)
                );
                assert!(!raid.set_omen_level(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1
                ));
                assert!(
                    !raid.stop(&mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp })
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn stale_closed_and_client_raid_handles_read_nothing() {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.server
                    .session
                    .install_fixture_root(lp.lv.save.0.root.clone());
                game.options.dedicated = Some(Vec::new());
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                assert!(game.raid_command_create(lp, [10, 70, 10], 1));
                let raid = game.level_raid_at(lp, level, [10, 70, 10]).unwrap();
                let later =
                    LevelRef::new(WorldEpoch::new(level.epoch().get() + 1), level.dimension());
                let stale = RaidRef::new(later, raid.id());
                assert_eq!(game.raid_center(lp, stale), None);
                assert!(!game.raid_is_active(lp, stale));
                assert!(!game.raid_stop(lp, stale));
                assert!(!game.raid_set_omen_level(lp, stale, 2));
                assert_eq!(
                    collect_visit(|visit| later.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Err(LevelReadError::Stale)
                );
                assert_eq!(game.level_raid_at(lp, later, [10, 70, 10]), None);
                let parked = LevelRef::new(level.epoch(), mod_api::DimensionKey::NETHER);
                assert_eq!(game.raid_status(lp, RaidRef::new(parked, raid.id())), None);
                let missing = RaidRef::new(level, raid.id() + 7);
                assert_eq!(game.level_raid(lp, level, missing.id()), None);
                assert_eq!(
                    collect_visit(|visit| missing.visit_heroes(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Err(RaidReadError::Stale)
                );
                assert_eq!(game.raid_status(lp, raid), Some(RaidStatus::Ongoing));

                game.options.execution_role = ExecutionRole::Client;
                assert_eq!(game.raid_center(lp, raid), None);
                assert_eq!(game.level_raid_at(lp, level, [10, 70, 10]), None);
                assert_eq!(
                    collect_visit(|visit| level.visit_raids(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Err(LevelReadError::Unavailable)
                );
                assert_eq!(
                    collect_visit(|visit| raid.visit_raiders(
                        &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp },
                        visit
                    )),
                    Err(RaidReadError::Unavailable)
                );
                assert!(!game.raid_stop(lp, raid));
            });
        });
    }
}
