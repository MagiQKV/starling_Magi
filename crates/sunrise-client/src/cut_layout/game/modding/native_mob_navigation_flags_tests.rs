#![cfg(feature = "client")]
use mod_api::{EntityId, EntityRef, Incarnation, MobRef, WorldEpoch};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_sim::mobs::{Mob, nav::NavKind};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
    key::EntityKey,
};
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::{with_game, with_resident_game},
};

fn zombie(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> MobRef {
    let kind = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let mob = Mob::new(kind, 0.0);
    let base = EntityBase::new(
        EntityId::new(99).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, 99],
        Vec3::new(3.5, 65.0, 3.5),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
    game.mob(lp, game.entity(lp, 99).unwrap()).unwrap()
}
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}
fn refused(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    mob: MobRef,
) {
    assert_eq!(
        mob.can_open_doors(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }),
        None
    );
    assert!(!mob.set_can_open_doors(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        true
    ));
    assert_eq!(
        mob.can_pass_doors(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }),
        None
    );
    assert!(!mob.set_can_pass_doors(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        true
    ));
    assert_eq!(
        mob.can_float(&sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }),
        None
    );
    assert!(!mob.set_can_float(
        &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
        true
    ));
}
#[test]
#[ignore = "daily"]
fn navigation_flags_literal_values_and_current_path_unchanged() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let mob = zombie(game, lp);
            use sunrise_sim::mobs::path::{Path, PathNode, PathType};
            let path = Path {
                nodes: vec![
                    PathNode {
                        x: 3,
                        y: 65,
                        z: 3,
                        kind: PathType::Walkable,
                    },
                    PathNode {
                        x: 10,
                        y: 65,
                        z: 3,
                        kind: PathType::Walkable,
                    },
                ],
                next: 1,
                target: [10, 65, 3],
                dist_to_target: 0.0,
                reached: true,
            };
            let key = entity_key(lp, 99).unwrap();
            lp.common.lv.bodies.mobs.get_mut(key).unwrap().ai.nav.path = Some(path.clone());
            assert_eq!(
                mob.can_open_doors(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );
            assert!(mob.set_can_open_doors(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert_eq!(
                mob.can_open_doors(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert_eq!(
                mob.can_pass_doors(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            assert!(mob.set_can_pass_doors(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                false
            ));
            assert_eq!(
                mob.can_pass_doors(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );
            assert_eq!(
                mob.can_float(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(false)
            );
            assert!(mob.set_can_float(
                &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                true
            ));
            assert_eq!(
                mob.can_float(&sunrise_gameplay::game::server_side::ServerAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some(true)
            );
            let key = entity_key(lp, 99).unwrap();
            assert_eq!(
                lp.common.lv.bodies.mobs.get(key).unwrap().ai.nav.path,
                Some(path)
            );
        });
    });
}
#[test]
#[ignore = "daily"]
fn navigation_flags_refuse_stale_handle() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let mob = zombie(game, lp);
            let mob = MobRef::new(EntityRef::new(
                WorldEpoch::new(mob.entity().epoch().get() + 1),
                EntityId::new(99).unwrap(),
                Incarnation::ENTITY,
            ));
            refused(game, lp, mob);
        });
    });
}
#[test]
#[ignore = "daily"]
fn navigation_flags_refuse_no_ground_or_flying_navigation() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            let mob = zombie(game, lp);
            for kind in [
                NavKind::Water { breach: false },
                NavKind::Amphibious {
                    prefers_shallow: false,
                },
            ] {
                let key = entity_key(lp, 99).unwrap();
                lp.common.lv.bodies.mobs.get_mut(key).unwrap().ai.nav.kind = kind;
                refused(game, lp, mob);
            }
        })
    });
}
#[test]
#[ignore = "daily"]
fn navigation_flags_refuse_client() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let mob = MobRef::new(EntityRef::new(
                WorldEpoch::new(1),
                EntityId::new(99).unwrap(),
                Incarnation::ENTITY,
            ));
            // Setters require `ServerHost`, so writes are refused at compile time on a client.
            assert_eq!(
                mob.can_open_doors(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                mob.can_pass_doors(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
            assert_eq!(
                mob.can_float(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
        });
    });
}

// Ask for exact reach (0) so this fixture can assert the literal goal block;
// the public coordinate move_to normally allows a path within one block.
fn path_to_exact_goal(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> bool {
    let key = entity_key(lp, id).unwrap();
    let base = *lp.common.lv.store.base(key).unwrap();
    let mut mob = lp.common.lv.bodies.mobs.remove(key).unwrap();
    let started = {
        let at = sunrise_gameplay::game::server_side::ServerAtRef {
            g: &*game,
            lp: &*lp,
        };
        let world = at.mob_world_base(&[]);
        let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
        let path = mob.create_path_to(&base, synced, &world, [10, 65, 3], 0);
        mob.nav_move_to_path(&base, &world, path, 1.0)
    };
    lp.common.lv.bodies.mobs.insert(key, mob);
    started
}

#[test]
#[ignore = "daily"]
fn navigation_flags_closed_door_path_reaches_goal_only_when_passable() {
    for passable in [true, false] {
        with_game(|game| {
            game.with_turn(|game, lp| {
                use std::sync::Arc;
                use sunrise_core::position::ChunkPos;
                use sunrise_level::chunk::Chunk;
                use sunrise_sim::mobs::{doors::BreakDoor, goals::GoalSelector};
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                lp.common
                    .lv
                    .block_ticks
                    .add_empty_chunk(ChunkPos::new(0, 0))
                    .unwrap();
                lp.common.load_ticking_neighbourhood(0, 0);
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command(lp, "forceload add 0 0"));
                assert!(game.run_command(lp, "difficulty hard"));
                // Keep daylight burning out of this navigation comparison.
                game.set_day_time(&lp.common.lv, 18000);
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                let door = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:oak_door")
                    .unwrap();
                let door = game
                    .with_props(door, &[("facing", "east"), ("open", "false")])
                    .unwrap();
                for x in 1..=12 {
                    for z in 2..=4 {
                        lp.common.lv.world.set(x, 64, z, stone).unwrap();
                        if z != 3 {
                            for y in 65..=68 {
                                lp.common.lv.world.set(x, y, z, stone).unwrap();
                            }
                        }
                    }
                    lp.common.lv.world.set(x, 68, 3, stone).unwrap();
                }
                lp.common.lv.world.set(6, 65, 3, door).unwrap();
                let upper = game.with_props(door, &[("half", "upper")]).unwrap();
                lp.common.lv.world.set(6, 66, 3, upper).unwrap();
                // Use the normal server insertion path for the moving mob.
                let id = game
                    .spawn_mob_raw(lp, "minecraft:zombie", [3.5, 65.0, 3.5], true)
                    .unwrap();
                let mob = game.mob(lp, game.entity(lp, id).unwrap()).unwrap(); // start block [3, 65, 3]
                let key = entity_key(lp, id).unwrap();
                let mut base = *lp.common.lv.store.base(key).unwrap();
                base.flags
                    .insert(sunrise_sim::store::base::BaseFlags::ON_GROUND);
                game.commit_base(lp, key, &base);
                let body = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
                body.persistent = true;
                body.ai.goals = GoalSelector::default();
                body.ai.targets = GoalSelector::default();
                body.ai.goals.add(1, BreakDoor::zombie());
                body.extra.can_break_doors = true;
                assert!(mob.set_can_open_doors(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    true
                ));
                assert!(mob.set_can_pass_doors(
                    &mut sunrise_gameplay::game::server_side::ServerAt { g: game, lp },
                    passable
                ));
                path_to_exact_goal(game, lp, id); // goal block [10, 65, 3]
                let mut reached = false;
                for tick in 0..600 {
                    // A mod driving navigation retries after vanilla's stuck timeout;
                    // the zombie's door-breaking goal takes 240 ticks.
                    if mob.is_done(&sunrise_gameplay::game::server_side::ServerAtRef {
                        g: game,
                        lp: &*lp,
                    }) == Some(true)
                    {
                        path_to_exact_goal(game, lp, id);
                    }
                    let before = lp.common.lv.bodies.mobs.get(key).map(|_| {
                        (
                            lp.common.lv.store.base(key).unwrap().position(),
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                                .unwrap()
                                .health(),
                        )
                    });
                    game.tick(lp).unwrap();
                    let at = lp
                        .common
                        .lv
                        .store
                        .base(key)
                        .unwrap_or_else(|| {
                            panic!("zombie removed at tick {tick}, before={before:?}")
                        })
                        .position();
                    if [
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ] == [10, 65, 3]
                    {
                        reached = true;
                        break;
                    }
                }
                assert_eq!(
                    reached,
                    passable,
                    "600 ticks, can_pass_doors={passable}, final={:?}",
                    lp.common.lv.bodies.mobs.get(key).map(|m| {
                        (
                            lp.common.lv.store.base(key).unwrap().position(),
                            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key)
                                .unwrap()
                                .health(),
                            m.ai.nav.is_done(),
                        )
                    })
                );
            });
        });
    }
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt6 as _;
