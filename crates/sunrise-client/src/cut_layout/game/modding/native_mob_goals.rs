#![cfg(test)]

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::{with_game, with_resident_game};
    use mod_api::{EntityId, EntityRef, GoalSpec, Incarnation, MobFilter, MobRef, WorldEpoch};
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6;
    use sunrise_gameplay_common::game::tables::GameItems;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    /// A mob of `kind` in the game's list, its species goals registered by
    /// `Mob::new`, as a handle.
    fn mob_in_game(
        game: &mut sunrise_gameplay::game::ServerGame<'_>,
        lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
        kind: &str,
        id: u32,
    ) -> MobRef {
        let t = game.res.mob_types().get(kind).unwrap().clone();
        let m = Mob::new(t, 0.0);
        let mut base = EntityBase::new(
            EntityId::new(id).unwrap(),
            m.kind.type_key,
            [0, 0, 0, id as i32],
            Vec3::new(3.5, 65.0, 3.5),
            DEFAULT_MAX_AIR,
        );
        base.flags
            .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
        game.admit_new_mob(lp, base, ColdBase::new(), m);
        let entity = game.entity(lp, id).unwrap();
        game.mob(lp, entity).unwrap()
    }

    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
    }

    /// Whether the mob's goal selector holds a goal of kind `id`.
    fn has(
        game: &sunrise_gameplay::game::ServerGame<'_>,
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        mob: MobRef,
        id: &str,
    ) -> bool {
        mob.goals(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp })
            .unwrap()
            .iter()
            .any(|e| e.id == id)
    }

    #[test]
    #[ignore = "daily"]
    fn goal_constructors_follow_vanilla_classes() {
        use sunrise_sim::mobs::Species;
        with_game(|game| {
            let mut mismatches = Vec::new();
            for (species, accepts) in [
                (Species::Slime, true),
                (Species::MagmaCube, true),
                (Species::Shulker, true),
                (Species::Ghast, false),
                (Species::Phantom, false),
                (Species::Bat, false),
            ] {
                let actual = game
                    .boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Ground,
                        &GoalSpec::Panic {
                            speed: 1.0,
                            water_range: None,
                        },
                    )
                    .is_some();
                if actual != accepts {
                    mismatches.push(format!(
                        "{species:?}: accepted {actual}, expected {accepts}"
                    ));
                }
            }
            assert!(mismatches.is_empty(), "{}", mismatches.join("; "));
            for species in [Species::Bat, Species::Ghast, Species::Phantom] {
                assert!(
                    game.boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Ground,
                        &GoalSpec::EatBlock
                    )
                    .is_some()
                );
                assert!(
                    game.boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Ground,
                        &GoalSpec::RestrictSun
                    )
                    .is_none()
                );
                assert!(
                    game.boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Ground,
                        &GoalSpec::HurtByTarget { alert: false }
                    )
                    .is_none()
                );
                assert!(
                    game.boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Ground,
                        &GoalSpec::FollowMob {
                            speed: 1.0,
                            stop: 2.0,
                            area: 8.0
                        }
                    )
                    .is_some()
                );
            }
            for species in [
                Species::Cod,
                Species::Dolphin,
                Species::Guardian,
                Species::Frog,
                Species::Drowned,
                Species::Turtle,
                Species::Axolotl,
            ] {
                assert!(
                    game.boxed_goal(
                        species,
                        sunrise_sim::mobs::nav::NavKind::Water { breach: false },
                        &GoalSpec::FollowMob {
                            speed: 1.0,
                            stop: 2.0,
                            area: 8.0
                        }
                    )
                    .is_none()
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn follow_mob_uses_the_mobs_actual_navigation() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let mob = mob_in_game(game, lp, "minecraft:cow", 501);
                let goal = GoalSpec::FollowMob {
                    speed: 1.0,
                    stop: 2.0,
                    area: 8.0,
                };
                for nav in [
                    sunrise_sim::mobs::nav::NavKind::Water { breach: false },
                    sunrise_sim::mobs::nav::NavKind::Amphibious {
                        prefers_shallow: false,
                    },
                ] {
                    let key = entity_key(lp, 501).unwrap();
                    lp.common.lv.bodies.mobs.get_mut(key).unwrap().ai.nav.kind = nav;
                    assert!(!game.mob_add_goal(lp, mob, 0, &goal));
                    assert!(!game.mob_add_target_goal(lp, mob, 0, &goal));
                }
                for nav in [
                    sunrise_sim::mobs::nav::NavKind::Ground,
                    sunrise_sim::mobs::nav::NavKind::WallClimber,
                    sunrise_sim::mobs::nav::NavKind::Flying,
                ] {
                    let key = entity_key(lp, 501).unwrap();
                    lp.common.lv.bodies.mobs.get_mut(key).unwrap().ai.nav.kind = nav;
                    assert!(game.mob_add_goal(lp, mob, 0, &goal));
                    assert!(game.mob_add_target_goal(lp, mob, 0, &goal));
                }
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn removing_running_goal_supplies_snapshot_and_persists_level_random() {
        use sunrise_core::random::RandomSource;
        use sunrise_sim::mobs::goals::{Cx, Goal};
        #[derive(Clone, Debug)]
        struct StopProbe;
        impl Goal for StopProbe {
            fn flags(&self) -> u8 {
                0
            }
            fn can_use(&mut self, _: &mut Mob, _: &mut Cx) -> bool {
                true
            }
            fn box_clone(&self) -> Box<dyn Goal> {
                Box::new(self.clone())
            }
            fn stop(&mut self, m: &mut Mob, cx: &mut Cx) {
                m.extra.followers = cx.w.others.len() as i32;
                cx.synced
                    .set_health(cx.level.random().unwrap().next_int_bound(1000).unwrap() as f32);
            }
        }
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let handle = mob_in_game(game, lp, "minecraft:zombie", 99);
                mob_in_game(game, lp, "minecraft:zombie", 100);
                let rides = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let snapshot: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, m)| {
                        let base = lp.common.lv.store.base(key).unwrap();
                        sunrise_gameplay_common::game::creatures::seen(
                            m,
                            base,
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                            &rides,
                            game.level.player_uuid,
                            game.items(),
                        )
                    })
                    .collect();
                let key = entity_key(lp, 99).unwrap();
                let mut mob = lp.common.lv.bodies.mobs.remove(key).unwrap();
                let mut base = *lp.common.lv.store.base(key).unwrap();
                let mut synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    &base,
                    lp.common.lv.store.cold(key).unwrap(),
                    lp.common.lv.store.body(key).unwrap(),
                )
                .unwrap();
                let mut test_level = sunrise_sim::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                let mut selector = std::mem::take(&mut mob.ai.goals);
                selector.clear();
                selector.add(0, StopProbe);
                {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let world = at.mob_world_base(&snapshot);
                    let mut cx = Cx {
                        base: &mut base,
                        synced: &mut synced,
                        w: &world,
                        level: &mut level,
                        events: &mut events,
                    };
                    selector.tick(&mut mob, &mut cx);
                }
                mob.ai.goals = selector;
                lp.common.lv.bodies.mobs.insert(key, mob);
                game.commit_base(lp, key, &base);
                game.with_mob_synced(lp, key, |w| *w = synced);
                let mut expected = lp.common.lv.world.random.get().clone();
                let draw = expected.next_int_bound(1000).unwrap();
                let next = expected.next_int_bound(1000).unwrap();
                assert_eq!(
                    handle.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "StopProbe"
                    ),
                    Some(1)
                );
                let key = entity_key(lp, 99).unwrap();
                assert_eq!(
                    lp.common.lv.bodies.mobs.get(key).unwrap().extra.followers,
                    2
                );
                assert_eq!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .unwrap()
                        .health(),
                    draw as f32
                );
                assert_eq!(
                    lp.common
                        .lv
                        .world
                        .random
                        .get_mut()
                        .next_int_bound(1000)
                        .unwrap(),
                    next
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn removing_hold_ground_notifies_nearby_raiders() {
        use sunrise_sim::mobs::{
            Who,
            goals::Cx,
            raider::{self, HoldGroundAttack},
        };
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let handle = mob_in_game(game, lp, "minecraft:pillager", 99);
                mob_in_game(game, lp, "minecraft:pillager", 100);
                let key = entity_key(lp, 99).unwrap();
                let mut mob = lp.common.lv.bodies.mobs.remove(key).unwrap();
                let mut base = *lp.common.lv.store.base(key).unwrap();
                raider::state_mut(&mut mob).patrolling = true;
                mob.ai.target = Some(Who::Player);
                let rides = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let mut snapshot: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, m)| {
                        let base = lp.common.lv.store.base(key).unwrap();
                        sunrise_gameplay_common::game::creatures::seen(
                            m,
                            base,
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                            &rides,
                            game.level.player_uuid,
                            game.items(),
                        )
                    })
                    .collect();
                snapshot.push(sunrise_gameplay_common::game::creatures::seen(
                    &mob,
                    &base,
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                    &rides,
                    game.level.player_uuid,
                    game.items(),
                ));
                let mut synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    &base,
                    lp.common.lv.store.cold(key).unwrap(),
                    lp.common.lv.store.body(key).unwrap(),
                )
                .unwrap();
                let mut test_level = sunrise_sim::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                let mut selector = std::mem::take(&mut mob.ai.goals);
                selector.clear();
                selector.add(0, HoldGroundAttack::new(8.0));
                {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let world = at.mob_world_base(&snapshot);
                    let mut cx = Cx {
                        base: &mut base,
                        synced: &mut synced,
                        w: &world,
                        level: &mut level,
                        events: &mut events,
                    };
                    selector.tick(&mut mob, &mut cx);
                }
                assert!(selector.is_running("HoldGroundAttack"));
                mob.ai.goals = selector;
                lp.common.lv.bodies.mobs.insert(key, mob);
                game.commit_base(lp, key, &base);
                game.with_mob_synced(lp, key, |w| *w = synced);
                assert_eq!(
                    handle.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "HoldGroundAttack"
                    ),
                    Some(1)
                );
                let key = entity_key(lp, 100).unwrap();
                assert!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                        .unwrap()
                        .aggressive()
                );
                assert_eq!(
                    lp.common.lv.bodies.mobs.get(key).unwrap().ai.target,
                    Some(Who::Player)
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn removing_school_goal_updates_the_leader() {
        use sunrise_sim::mobs::{aquatic::FollowFlockLeader, goals::Cx};
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                let follower = mob_in_game(game, lp, "minecraft:cod", 99);
                let _leader = mob_in_game(game, lp, "minecraft:cod", 100);
                let leader_key = entity_key(lp, 100).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(leader_key)
                    .unwrap()
                    .extra
                    .followers = 1;
                let key = entity_key(lp, 99).unwrap();
                let mut mob = lp.common.lv.bodies.mobs.remove(key).unwrap();
                let mut base = *lp.common.lv.store.base(key).unwrap();
                mob.extra.leader = Some(100);
                let rides = sunrise_gameplay::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let mut snapshot: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .iter()
                    .map(|(key, m)| {
                        let base = lp.common.lv.store.base(key).unwrap();
                        sunrise_gameplay_common::game::creatures::seen(
                            m,
                            base,
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                            &rides,
                            game.level.player_uuid,
                            game.items(),
                        )
                    })
                    .collect();
                snapshot.push(sunrise_gameplay_common::game::creatures::seen(
                    &mob,
                    &base,
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap(),
                    &rides,
                    game.level.player_uuid,
                    game.items(),
                ));
                let mut synced = sunrise_sim::mobs::MobSyncedWork::lend(
                    &base,
                    lp.common.lv.store.cold(key).unwrap(),
                    lp.common.lv.store.body(key).unwrap(),
                )
                .unwrap();
                let mut test_level = sunrise_sim::health::TestLevel::new(0);
                let mut level = test_level.level();
                let mut events = Vec::new();
                let mut selector = std::mem::take(&mut mob.ai.goals);
                selector.clear();
                selector.add(0, FollowFlockLeader::new(0));
                {
                    let at = sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    };
                    let world = at.mob_world_base(&snapshot);
                    let mut context = Cx {
                        base: &mut base,
                        synced: &mut synced,
                        w: &world,
                        level: &mut level,
                        events: &mut events,
                    };
                    selector.tick(&mut mob, &mut context);
                }
                assert!(selector.is_running("FollowFlockLeaderGoal"));
                assert!(
                    events.is_empty(),
                    "starting an established follower must not change the school"
                );
                mob.ai.goals = selector;
                lp.common.lv.bodies.mobs.insert(key, mob);
                game.commit_base(lp, key, &base);
                game.with_mob_synced(lp, key, |w| *w = synced);
                assert_eq!(
                    follower.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "FollowFlockLeaderGoal"
                    ),
                    Some(1)
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 99).unwrap())
                        .unwrap()
                        .extra
                        .leader,
                    None,
                    "the actual stop method must run"
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(entity_key(lp, 100).unwrap())
                        .unwrap()
                        .extra
                        .followers,
                    0,
                    "stopping a follower must decrement its leader"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn goals_read_add_remove_and_refuse_what_the_mob_does_not_hold() {
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 0..16 {
                    for z in 0..16 {
                        lp.common.lv.world.set(x, 64, z, stone).unwrap();
                    }
                }
                let zombie = mob_in_game(game, lp, "minecraft:zombie", 99);
                let slime = mob_in_game(game, lp, "minecraft:slime", 100);
                let cow = mob_in_game(game, lp, "minecraft:cow", 101);
                // The species set reads in the canonical ids.
                assert!(has(game, lp, zombie, "melee_attack"));
                assert!(has(game, lp, zombie, "look_at_player"));
                let targets = zombie
                    .target_goals(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: &*game,
                        lp: &*lp,
                    })
                    .unwrap();
                assert!(targets.iter().any(|e| e.id == "nearest_target"));
                assert!(targets.iter().any(|e| e.id == "hurt_by_target"));
                // Add: a Panic the zombie did not have.
                assert!(zombie.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Panic {
                        speed: 1.4,
                        water_range: None,
                    }
                ));
                assert!(
                    zombie
                        .goals(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        })
                        .unwrap()
                        .iter()
                        .any(|e| { e.priority == 4 && e.id == "panic" && !e.running })
                );
                // The target selector takes a species filter.
                assert!(zombie.add_target_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3,
                    &GoalSpec::NearestTarget {
                        prey: MobFilter::Species(vec!["minecraft:skeleton".into()]),
                        must_see: true,
                        must_reach: false,
                        interval: 10,
                    }
                ));
                // Refusals: non-finite speed, a mob with no PathfinderMob goals,
                // a goal only an animal holds, an unknown species id.
                assert!(!zombie.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Panic {
                        speed: f64::NAN,
                        water_range: None,
                    }
                ));
                assert!(slime.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Panic {
                        speed: 1.0,
                        water_range: None,
                    }
                ));
                assert!(slime.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::MeleeAttack {
                        speed: 1.0,
                        follow_unseen: false,
                    }
                ));
                assert!(slime.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Float
                ));
                assert!(!zombie.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Breed { speed: 1.0 }
                ));
                assert!(cow.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    4,
                    &GoalSpec::Breed { speed: 1.0 }
                ));
                assert!(!zombie.add_target_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    3,
                    &GoalSpec::NearestTarget {
                        prey: MobFilter::Species(vec!["minecraft:unknown".into()]),
                        must_see: true,
                        must_reach: false,
                        interval: 10,
                    }
                ));
                // Remove: the species' melee attack goes, and only that one.
                assert_eq!(
                    zombie.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "melee_attack"
                    ),
                    Some(1)
                );
                assert!(!has(game, lp, zombie, "melee_attack"));
                assert_eq!(
                    zombie.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "melee_attack"
                    ),
                    Some(0)
                );
                assert_eq!(
                    zombie.remove_target_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "hurt_by_target"
                    ),
                    Some(1)
                );
                // A stale handle and a mob whose copy is held out.
                let stale = MobRef::new(EntityRef::new(
                    WorldEpoch::new(999),
                    EntityId::new(99).unwrap(),
                    Incarnation::ENTITY,
                ));
                assert!(!stale.add_goal(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    1,
                    &GoalSpec::Float
                ));
                assert!(
                    stale
                        .goals(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        })
                        .is_none()
                );
                let zombie_key = entity_key(lp, 99).unwrap();
                let held_out = lp.common.lv.bodies.mobs.remove(zombie_key).unwrap();
                assert!(
                    zombie
                        .goals(&sunrise_gameplay::game::server_side::ServerAtRef {
                            g: &*game,
                            lp: &*lp
                        })
                        .is_none()
                );
                assert_eq!(
                    zombie.remove_goal(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        "panic"
                    ),
                    None
                );
                lp.common.lv.bodies.mobs.insert(zombie_key, held_out);
            });
        });
    }
}
