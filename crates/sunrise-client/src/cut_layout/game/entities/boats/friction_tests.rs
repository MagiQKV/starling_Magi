use std::sync::Arc;
use std::sync::atomic::Ordering;
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::boats_common::Boat;
use sunrise_gameplay_common::game::boats_common::BoatStatusGameExt;
use sunrise_gameplay_common::game::boats_common::Status;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

#[test]
#[ignore = "daily"]
fn ground_friction_averages_the_blocks_under_the_hull_and_asks_subscribed_parts() {
    let calls = mod_platform::__private::part_tests::friction_game_thread();
    crate::entry::install_client_hooks();
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            let registry = game.pack.assets.registry;
            let stone = registry.default_state("minecraft:stone").unwrap();
            lp.common.lv.world.set(5, 64, 5, stone).unwrap();
            // This box rests on two full blocks; the stone beside it is outside the slab.
            lp.common.lv.world.set(7, 64, 5, stone).unwrap();
            let bounds = Aabb::new(Vec3::new(5.0, 65.0, 5.0), Vec3::new(7.0, 65.5, 6.0));
            let boat = Boat::new("oak".into(), Vec3::new(6.0, 65.0, 5.5), 0.0);
            let base = EntityBase::new(
                mod_api::EntityId::new(1).unwrap(),
                boat.kind(),
                [0, 0, 0, 1],
                Vec3::new(6.0, 65.0, 5.5),
                DEFAULT_MAX_AIR,
            );
            for (block, expected, reads) in [
                ("minecraft:stone", 0.6, 0),
                ("minecraft:white_wool", 0.79, 1),
            ] {
                let state = registry.default_state(block).unwrap();
                lp.common.lv.world.set(6, 64, 5, state).unwrap();
                calls.store(0, Ordering::SeqCst);
                assert!(
                    (game.boat_ground_friction(lp, &boat, &base, bounds) - expected).abs() < 1.0e-7,
                    "{block}"
                );
                assert_eq!(calls.load(Ordering::SeqCst), reads);
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn a_status_refresh_asks_friction_as_the_chest_boat_it_is() {
    // Yellow wool's part answers 0.5 for a chest boat and 0 (no ground) for any other entity.
    let calls = mod_platform::__private::part_tests::friction_game_thread();
    crate::entry::install_client_hooks();
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
            let wool = game
                .pack
                .assets
                .registry
                .default_state("minecraft:yellow_wool")
                .unwrap();
            for x in 5..8 {
                lp.common.lv.world.set(x, 64, 5, wool).unwrap();
            }
            for (id, chest, expected) in [(12, true, Status::OnLand), (13, false, Status::InAir)] {
                let pos = Vec3::new(6.0, 65.0, 5.5);
                let boat = Boat::new("oak".into(), pos, 0.0);
                let boat = if chest { boat.with_chest() } else { boat };
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    boat.kind(),
                    [0, 0, 0, id as i32],
                    pos,
                    DEFAULT_MAX_AIR,
                );
                let key = game.admit_new_boat(lp, base, ColdBase::new(), boat);
                calls.store(0, Ordering::SeqCst);
                game.refresh_boat_status(lp, key);
                assert_eq!(
                    lp.common.lv.bodies.boats.get(key).unwrap().status,
                    expected,
                    "chest boat: {chest}"
                );
                assert!(calls.load(Ordering::SeqCst) > 0);
            }
        })
    });
}
