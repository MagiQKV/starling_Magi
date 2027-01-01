use mod_api::{EntityId, EntityRef, Incarnation, MobRef, WantedPositionError, WorldEpoch};
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::{Mob, MobSyncedWork};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

#[test]
#[ignore = "daily"]
fn wanted_position_moves_and_navigation_replaces_the_wish() {
    with_game(|game| {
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
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let zombie = Mob::new(kind, 270.0);
            let mut base = EntityBase::new(
                EntityId::new(12).unwrap(),
                zombie.kind.type_key,
                [0, 0, 0, 12],
                Vec3::new(3.5, 65.0, 3.5),
                DEFAULT_MAX_AIR,
            );
            base.flags
                .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
            let key = game.admit_new_mob(lp, base, ColdBase::new(), zombie);
            let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
            assert_eq!(
                mob.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [10.5, 65.0, 3.5],
                    1.0
                ),
                Ok(true)
            );
            assert_eq!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([10.5, 65.0, 3.5])
            );
            assert_eq!(
                mob.speed_modifier(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(1.0)
            );
            let mut base = *lp.common.lv.store.base(key).unwrap();
            let mut taken = lp.common.lv.bodies.mobs.remove(key).unwrap();
            let mut synced = MobSyncedWork::lend(
                &base,
                lp.common.lv.store.cold(key).unwrap(),
                lp.common.lv.store.body(key).unwrap(),
            )
            .unwrap();
            let view = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let w = view.mob_world_base(&[]);
            let mut test_level = sunrise_sim::health::TestLevel::new(0);
            let mut level = test_level.level();
            let mut events = Vec::new();
            for _ in 0..10 {
                taken.move_control_tick(&mut base, &mut synced, &w, &mut events);
                let input = Vec3::new(0.0, 0.0, f64::from(taken.ai.zza));
                taken.travel(&mut base, &mut synced, &w, &mut level, input, &mut events);
            }
            assert!(base.position().x > 3.55, "position: {:?}", base.position());
            assert!((10.5_f64 - base.position().x).abs() < 6.95);
            lp.common.lv.bodies.mobs.insert(key, taken);
            let mut taken = lp.common.lv.bodies.mobs.remove(key).unwrap();
            let view = sunrise_gameplay::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let w = view.mob_world_base(&[]);
            let mut goal =
                sunrise_sim::mobs::goals::Stroll::new(1.25).position(|_, _| Some([2.5, 65.0, 8.5]));
            goal.force = true;
            let mut selector = sunrise_sim::mobs::goals::GoalSelector::default();
            selector.add(1, goal);
            selector.tick(
                &mut taken,
                &mut sunrise_sim::mobs::goals::Cx {
                    base: &mut base,
                    synced: &mut synced,
                    w: &w,
                    level: &mut level,
                    events: &mut events,
                },
            );
            taken.nav_tick(&base, synced.read(), &w);
            lp.common.lv.bodies.mobs.insert(key, taken);
            assert_ne!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([10.5, 65.0, 3.5])
            );
            assert_eq!(
                mob.speed_modifier(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(1.25)
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn wanted_position_names_invalid_inputs_and_refuses_unavailable_mobs() {
    with_game(|game| {
        game.with_turn(|game, lp| {
            sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                &mut lp.common.lv.world,
                (0, 0),
            );
            let kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let zombie = Mob::new(kind, 0.0);
            let base = EntityBase::new(
                EntityId::new(12).unwrap(),
                zombie.kind.type_key,
                [0, 0, 0, 12],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            game.admit_new_mob(lp, base, ColdBase::new(), zombie);
            let mob = game.mob(lp, game.entity(lp, 12).unwrap()).unwrap();
            assert_eq!(
                mob.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [10000.0, 80.0, -10000.0],
                    -1.0
                ),
                Ok(true)
            );
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                for axis in 0..3 {
                    let mut at = [0.0; 3];
                    at[axis] = bad;
                    assert_eq!(
                        mob.set_wanted_position(
                            &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                            at,
                            1.0
                        ),
                        Err(WantedPositionError::NonFinitePosition)
                    );
                }
                assert_eq!(
                    mob.set_wanted_position(
                        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                        [0.0; 3],
                        bad
                    ),
                    Err(WantedPositionError::NonFiniteSpeed)
                );
            }
            assert_eq!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([10000.0, 80.0, -10000.0])
            );
            assert_eq!(
                mob.speed_modifier(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(-1.0)
            );
            let stale = MobRef::new(EntityRef::new(
                WorldEpoch::new(mob.entity().epoch().get() + 1),
                EntityId::new(12).unwrap(),
                Incarnation::ENTITY,
            ));
            assert_eq!(
                stale.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.0; 3],
                    1.0
                ),
                Ok(false)
            );
            assert_eq!(
                stale.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            game.server.held_out.push(12);
            assert_eq!(
                mob.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.0; 3],
                    1.0
                ),
                Ok(false)
            );
            assert_eq!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            game.server.held_out.retain(|id| *id != 12);
            let taken = std::mem::take(&mut lp.common.lv.bodies.mobs);
            assert_eq!(
                mob.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.0; 3],
                    1.0
                ),
                Ok(false)
            );
            assert_eq!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            lp.common.lv.bodies.mobs = taken;
            let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                Vec3::ZERO,
                0.0,
                sunrise_level::random_source::fresh_entity_random(),
            );
            dragon.id = 15;
            game.admit_dragon(lp, dragon, None);
            let dragon = game.mob(lp, game.entity(lp, 15).unwrap()).unwrap();
            assert_eq!(
                dragon.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.0; 3],
                    1.0
                ),
                Ok(false)
            );
            assert_eq!(
                dragon.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            game.options.execution_role =
                sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
            assert_eq!(
                mob.set_wanted_position(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    [0.0; 3],
                    1.0
                ),
                Ok(false)
            );
            assert_eq!(
                mob.wanted_position(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                mob.speed_modifier(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;
