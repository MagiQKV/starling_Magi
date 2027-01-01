#![cfg(test)]
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::boats_common::{Boat, boat_keys};
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn admit_boat(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    at: Vec3,
) -> sunrise_sim::store::key::EntityKey {
    let kind = boat_keys("oak").unwrap()[0];
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        kind,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_boat(lp, base, ColdBase::new(), Boat::new("oak".into(), at, 0.0))
}

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
    at: Vec3,
) {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        at,
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob);
}

#[cfg(test)]
pub(crate) mod tests {

    use super::*;
    use sunrise_gameplay_common::game::collision_source::CollisionSourceGameExt1;
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

    fn section_walk(lp: &sunrise_gameplay::game::server_side::ServerTurn, area: Aabb) -> Vec<Aabb> {
        let mut boxes = Vec::new();
        for sx in 0..3 {
            for sz in 0..3 {
                for sy in 3..5 {
                    let section = sunrise_core::position::SectionPos::new(sx, sy, sz);
                    for occupant in lp.common.lv.store.sections().iter_section_pos(section) {
                        let Some(key) = occupant.entity_key() else {
                            continue;
                        };
                        let Some(mob) = lp.common.lv.bodies.mobs.get(key) else {
                            continue;
                        };
                        let bounds = mob.bounds(lp.common.lv.store.base(key).unwrap());
                        if bounds.intersects(area) {
                            boxes.push(bounds);
                        }
                    }
                }
            }
        }
        boxes
    }

    fn every_mob_touching(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        area: Aabb,
    ) -> Vec<Aabb> {
        let mut boxes: Vec<Aabb> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, mob)| mob.bounds(lp.common.lv.store.base(key).unwrap()))
            .filter(|bounds| bounds.intersects(area))
            .collect();
        boxes.sort_by_key(box_order);
        boxes
    }

    fn box_order(bounds: &Aabb) -> [u64; 6] {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        [min.x, min.y, min.z, max.x, max.y, max.z].map(f64::to_bits)
    }

    /// A mob pushes the cart its box touches while a mob far from every cart pushes none and
    /// is not pushed, whichever grid finds them: the carts' (four carts in four of its columns,
    /// asked once per mob while the mobs are the fewer) or, in a crowd, the mobs' (asked once
    /// per cart).
    #[test]
    #[ignore = "daily"]
    fn only_the_mob_touching_a_cart_pushes_it() {
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
        let pushed = [0, 12].map(|crowd: u32| {
            let mut resources = None;
            let mut fixture = super::super::game_tests::tests::server_game(&mut resources);
            let game = fixture.game_mut();
            game.with_turn(|game, lp| {
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                for (i, (x, z)) in [(0.5, 0.5), (20.5, 0.5), (0.5, 20.5), (20.5, 20.5)]
                    .into_iter()
                    .enumerate()
                {
                    let at = Vec3::new(x, 64.0, z);
                    let id = 100 + i as u32;
                    let base = EntityBase::new(
                        mod_api::EntityId::new(id).unwrap(),
                        cart_key(CartKind::Chest),
                        [0, 0, 0, id as i32],
                        at,
                        DEFAULT_MAX_AIR,
                    );
                    game.admit_new_cart(
                        lp,
                        base,
                        ColdBase::new(),
                        Minecart::new(CartKind::Chest, at),
                    );
                }
                // 0.5 west of the second cart (boxes 0.9 and 0.98 wide), in the middle of them
                // all, and the crowd well away.
                let spots = [(20.0, 0.5), (10.5, 10.5)].into_iter();
                let crowd = (0..crowd).map(|i| (40.5 + 3.0 * f64::from(i), 40.5));
                for (i, (x, z)) in spots.chain(crowd).enumerate() {
                    let at = Vec3::new(x, 64.0, z);
                    admit_mob(game, lp, 1 + i as u32, Mob::new(pig.clone(), 0.0), at);
                }
                let carts: Vec<_> = lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .iter()
                    .map(|(key, _)| key)
                    .collect();
                game.push_carts(lp);
                for key in carts {
                    game.tick_cart_body(lp, key).unwrap();
                }
                let velocity = |lp: &sunrise_gameplay::game::server_side::ServerTurn, id| {
                    lp.common
                        .lv
                        .store
                        .base(entity_key(lp, id).unwrap())
                        .unwrap()
                        .velocity
                };
                assert!(
                    velocity(lp, 1).x < 0.0,
                    "pushed back west: {:?}",
                    velocity(lp, 1)
                );
                let idle = lp.common.lv.bodies.mobs.iter().filter(|(key, _)| {
                    lp.common.lv.store.base(*key).unwrap().velocity == Vec3::ZERO
                });
                assert_eq!(idle.count(), lp.common.lv.bodies.mobs.iter().len() - 1);
                velocity(lp, 1)
            })
        });
        assert_eq!(pushed[0], pushed[1]);
    }
    /// A vehicle's box query during vehicle ticks names the mobs a walk over every box names, in section order.
    #[test]
    #[ignore = "daily"]
    fn a_vehicles_box_query_matches_a_walk_over_every_mob() {
        let mut resources = None;
        let mut fixture = super::super::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            for column in (0..3).flat_map(|x| (0..3).map(move |z| (x, z))) {
                sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                    &mut lp.common.lv.world,
                    column,
                );
            }
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            // A small LCG keeps the scene the same on every run.
            let mut seed = 0x2545_f491_4f6c_dd1du64;
            let mut next = |range: f64| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 11) as f64 / (1u64 << 53) as f64 * range
            };
            for id in 1..=400 {
                let at = Vec3::new(next(48.0), 64.0 + next(3.0), next(48.0));
                admit_mob(game, lp, id, Mob::new(pig.clone(), 0.0), at);
            }
            let mut met = 0;
            for round in 0..300 {
                // Three stretches, each with two writes to the mob list.
                if round % 100 == 0 {
                    game.vehicles_ticking(lp, true);
                }
                let corner = Vec3::new(next(46.0), 63.0 + next(3.0), next(46.0));
                let size = Vec3::new(0.5 + next(2.5), 0.5 + next(1.5), 0.5 + next(2.5));
                let area = Aabb::new(corner, corner.add_vector(size));
                if round % 40 == 20 {
                    let count = lp.common.lv.bodies.mobs.iter().len();
                    let key = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .nth(round % count)
                        .unwrap()
                        .0;
                    crate::game::minecarts::set_position(game, lp, key, area.center());
                }
                let walked = section_walk(lp, area);
                met += walked.len();
                let found = game.entity_collisions(
                    lp,
                    crate::game::collision_source::Mover::Boat { id: u32::MAX, area },
                );
                assert_eq!(found, walked, "round {round}");
                let mut found_set = found.clone();
                found_set.sort_by_key(box_order);
                assert_eq!(
                    found_set,
                    every_mob_touching(lp, area),
                    "round {round}: a mob missing from the section index"
                );
                if round % 100 == 99 {
                    game.vehicles_ticking(lp, false);
                }
            }
            assert!(met > 100, "the boxes met {met} mobs");
        });
    }
    /// Who rides a vehicle follows the mob list through a stretch of vehicle ticks: a mob that
    /// boards counts from then on, one removed no longer does, and a dead one still makes
    /// its cart a vehicle but is no passenger of a boat.
    #[test]
    #[ignore = "daily"]
    fn a_vehicle_knows_its_mob_riders_as_soon_as_they_board() {
        let mut resources = None;
        let mut fixture = super::super::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            for id in 1..=4 {
                admit_mob(game, lp, id, Mob::new(pig.clone(), 0.0), Vec3::ZERO);
            }
            for id in [100, 101, 102] {
                admit_boat(game, lp, id, Vec3::ZERO);
            }
            let board = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                         lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                         rider: u32,
                         boat: u32| {
                assert!(game.start_riding_target(lp, Target::Mob(rider), Target::Boat(boat), true));
            };
            let riders =
                |game: &sunrise_gameplay::game::ServerGame<'_>,
                 lp: &sunrise_gameplay::game::server_side::ServerTurn| {
                    [100, 101, 102]
                        .map(|id| (game.has_seated_passengers(lp, id), game.boat_mobs(lp, id)))
                };
            let (first, second) = (entity_key(lp, 1).unwrap(), entity_key(lp, 2).unwrap());
            board(game, lp, 1, 100);
            game.vehicles_ticking(lp, true);
            let none = (false, vec![]);
            assert_eq!(
                riders(&*game, lp),
                [(true, vec![first]), none.clone(), none.clone()]
            );
            let gone = game.entity(lp, 1).unwrap();
            assert!(game.entity_discard(lp, gone));
            game.native_removals_flush(lp);
            board(game, lp, 2, 101);
            board(game, lp, 4, 102);
            let key = entity_key(lp, 4).unwrap();
            game.with_mob_synced(lp, key, |w| w.set_health(0.0))
                .unwrap();
            let after = [none, (true, vec![second]), (true, vec![])];
            assert_eq!(riders(&*game, lp), after);
            game.vehicles_ticking(lp, false);
            assert_eq!(riders(&*game, lp), after);
        });
    }
}

#[cfg(test)]
mod boat_callback_review_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use sunrise_gameplay_common::game::commands_common::Target;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt2 as _;
    use sunrise_sim::mobs::Mob;

    struct MutateRider {
        discard: bool,
        heard: Arc<Mutex<Vec<(u32, bool)>>>,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for MutateRider {
        fn entity_mount(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityMountEvent<'_>,
        ) -> mod_api::Flow {
            self.heard
                .lock()
                .unwrap()
                .push((event.entity, event.mounting));
            if !event.mounting && event.entity == 72 {
                let rider = host.entity(72).unwrap();
                assert_eq!(event.vehicle, 71);
                assert_eq!(rider.is_passenger(host), Some(true));
                assert_eq!(rider.vehicle(host), None);
                assert!(
                    host.entity(71).is_none(),
                    "boat is already logically removed"
                );
                if self.discard {
                    assert!(rider.discard(host));
                } else {
                    let later = host.entity(73).unwrap();
                    let replacement = host.entity(74).unwrap();
                    assert!(later.start_riding(host, replacement, true).is_ok());
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[test]
    #[ignore = "daily"]
    fn boat_ejection_preserves_a_later_passengers_callback_reparenting() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mutate_rider",
            Box::new(MutateRider {
                discard: false,
                heard: heard.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    for column in [(0, 0), (0, -1)] {
                        sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                            &mut lp.common.lv.world,
                            column,
                        );
                    }
                    game.options.dedicated = Some(Vec::new());
                    admit_boat(game, lp, 71, Vec3::ZERO);
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    for id in [72, 73, 74] {
                        admit_mob(game, lp, id, Mob::new(kind.clone(), 0.0), Vec3::ZERO);
                    }
                    for id in [72, 73] {
                        assert!(game.start_riding_target(
                            lp,
                            sunrise_gameplay_common::game::commands_common::Target::Mob(id),
                            sunrise_gameplay_common::game::commands_common::Target::Boat(71),
                            true
                        ));
                    }
                    assert!(game.kill_vehicle_object(
                        lp,
                        sunrise_gameplay_common::game::commands_common::Target::Boat(71)
                    ));
                    assert_eq!(game.native_vehicle_id(lp, Target::Mob(73)), Some(74));
                    assert_eq!(
                        heard
                            .lock()
                            .unwrap()
                            .iter()
                            .filter(|&&(id, mounting)| id == 73 && !mounting)
                            .count(),
                        1,
                        "only the callback's deliberate reparenting dismounts this rider"
                    );
                });
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn boat_ejection_does_not_snap_a_rider_discarded_by_its_callback() {
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "mutate_rider",
            Box::new(MutateRider {
                discard: true,
                heard: Arc::default(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    sunrise_gameplay_common::game::test_fixtures::fixture_resident_column(
                        &mut lp.common.lv.world,
                        (0, 0),
                    );
                    game.options.dedicated = Some(Vec::new());
                    admit_boat(game, lp, 71, Vec3::ZERO);
                    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                    let original = Vec3::new(2.0, 60.0, 3.0);
                    admit_mob(game, lp, 72, Mob::new(kind.clone(), 0.0), original);
                    admit_mob(game, lp, 73, Mob::new(kind, 0.0), original);
                    assert!(game.start_riding_target(lp, Target::Mob(72), Target::Boat(71), true));
                    assert!(game.start_riding_target(lp, Target::Mob(73), Target::Mob(72), true));
                    let boat = lp.common.lv.bodies.boats.iter().next().unwrap().0;
                    crate::game::minecarts::set_position(
                        game,
                        lp,
                        boat,
                        Vec3::new(40.0, 70.0, 40.0),
                    );
                    for id in [72, 73] {
                        let key = entity_key(lp, id).unwrap();
                        crate::game::minecarts::set_position(game, lp, key, original);
                    }
                    assert!(game.kill_vehicle_object(
                        lp,
                        sunrise_gameplay_common::game::commands_common::Target::Boat(71)
                    ));
                    assert!(game.mob_object(lp, 72).is_some());
                    assert!(
                        lp.common
                            .lv
                            .store
                            .base(entity_key(lp, 72).unwrap())
                            .unwrap()
                            .is_removed()
                    );
                    let position = |lp: &sunrise_gameplay::game::server_side::ServerTurn, id| {
                        lp.common
                            .lv
                            .store
                            .base(entity_key(lp, id).unwrap())
                            .unwrap()
                            .position()
                    };
                    assert_eq!(position(lp, 72), original);
                    assert_eq!(position(lp, 73), original);
                });
            });
        });
    }
}
