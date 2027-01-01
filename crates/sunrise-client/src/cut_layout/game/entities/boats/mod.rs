#[cfg(test)]
use sunrise_core::geometry::Vec3;
#[cfg(test)]
use sunrise_gameplay_common::game::boats_common::Boat;
/// Admits `boat` as wire entity `id` at `at` so `tick_boat` finds its store row.
#[cfg(test)]
pub(crate) fn admit_test_boat(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    boat: &Boat,
    at: Vec3,
) -> sunrise_sim::store::key::EntityKey {
    let base = sunrise_sim::store::base::EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        boat.kind(),
        [0, 0, 0, id as i32],
        at,
        sunrise_sim::store::base::DEFAULT_MAX_AIR,
    );
    game.admit_new_boat(
        lp,
        base,
        sunrise_sim::store::cold::ColdBase::new(),
        boat.clone(),
    )
}

#[cfg(test)]
pub(crate) mod friction_tests;
#[cfg(test)]
pub(crate) mod lifetime_tests;
#[cfg(test)]
pub(crate) mod paddle_tests;

#[cfg(test)]
pub(crate) mod tests {

    use super::*;

    /// A boat the client takes over while it eases toward the server's position goes on
    /// easing there and reports that spot (the handler is the entity's, not the driver's).
    #[test]
    #[ignore = "daily"]
    fn a_boat_taken_over_mid_way_goes_on_easing() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let mut b = Boat::new("oak".into(), Vec3::new(0.5, 64.0, 2.5), 0.0);
                let mut pos = Vec3::new(0.5, 64.0, 2.5);
                b.go_on_easing(pos, Vec3::new(0.5, 64.0, 3.5), (0.0, 0.0), 2);
                assert_eq!(b.client_position(pos).0, Vec3::new(0.5, 64.0, 3.5));
                game.interpolate_driven_boat(lp, 9, &mut b, &mut pos);
                assert!((pos.z - 3.0).abs() < 1e-9, "{}", pos.z);
                game.interpolate_driven_boat(lp, 9, &mut b, &mut pos);
                assert!((pos.z - 3.5).abs() < 1e-9, "{}", pos.z);
                assert!(b.lerp.is_none());
            });
        });
    }
    /// The boat this client drives eases to a server teleport over three ticks
    /// (LinearInterpolationHandler), and until it gets there it reports the spot it is
    /// going to (getClientPositionAndRotation).
    #[test]
    #[ignore = "daily"]
    fn a_driven_boat_eases_to_a_teleport_and_reports_where_it_is_going() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let mut b = Boat::new("oak".into(), Vec3::new(0.5, 64.0, 2.5), 0.0);
                let mut pos = Vec3::new(0.5, 64.0, 2.5);
                b.interpolate_to(pos, Vec3::new(0.5, 64.0, 6.5), 90.0, 0.0);
                let mut steps = Vec::new();
                for _ in 0..3 {
                    game.interpolate_driven_boat(lp, 9, &mut b, &mut pos);
                    steps.push((pos.z, b.yaw, b.client_position(pos)));
                }
                let expected = [
                    (2.5 + 4.0 / 3.0, 30.0),
                    (2.5 + 8.0 / 3.0, 60.0),
                    (6.5, 90.0),
                ];
                for (i, ((z, yaw, _), (want_z, want_yaw))) in steps.iter().zip(expected).enumerate()
                {
                    assert!((z - want_z).abs() < 1e-9, "step {i}: z {z}");
                    assert!((yaw - want_yaw).abs() < 1e-4, "step {i}: yaw {yaw}");
                }
                assert_eq!(steps[0].2, (Vec3::new(0.5, 64.0, 6.5), 90.0, 0.0));
                assert_eq!(steps[1].2, (Vec3::new(0.5, 64.0, 6.5), 90.0, 0.0));
                assert_eq!(steps[2].2, (pos, b.yaw, b.pitch));
                assert!(b.lerp.is_none());
            });
        });
    }
}

#[cfg(test)]
pub(crate) mod cobweb_tests {
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::game_tests::tests::server_game;
    use sunrise_gameplay_common::game::boats_common::{Boat, BoatsCommonGameExt1};
    use sunrise_level::chunk::Chunk;

    /// `AbstractBoat.tick`'s `applyEffectsFromBlocks` calls `WebBlock.entityInside`, which
    /// makes the boat stuck: its next move goes a quarter of the speed across and a
    /// twentieth down, its velocity is spent and its fall is reset. A boat outside the web
    /// moves as it did and keeps falling.
    #[test]
    #[ignore = "daily"]
    fn a_cobweb_slows_a_boat_and_resets_its_fall() {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let web = game
                .pack
                .assets
                .registry
                .default_state("minecraft:cobweb")
                .unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.lv.world.set(8, 64, 8, web).unwrap();
            let boat = |x: f64| {
                let mut b = Boat::new(Arc::from("oak"), Vec3::new(x, 64.0, 8.5), 0.0);
                b.fall_distance = 5.0;
                b
            };
            let (mut in_web, mut outside) = (boat(8.5), boat(12.5));
            let (mut web_pos, mut free_pos) =
                (Vec3::new(8.5, 64.0, 8.5), Vec3::new(12.5, 64.0, 8.5));
            let (mut web_vel, mut free_vel) = (Vec3::new(1.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0));
            let web_key = super::admit_test_boat(game, lp, 1, &in_web, web_pos);
            let free_key = super::admit_test_boat(game, lp, 2, &outside, free_pos);
            // The tick in the web sets the multiplier and resets the fall.
            game.tick_boat(lp, web_key, &mut in_web, &mut web_pos, &mut web_vel, false);
            game.tick_boat(
                lp,
                free_key,
                &mut outside,
                &mut free_pos,
                &mut free_vel,
                false,
            );
            let (web_fall, free_fall) = (in_web.fall_distance, outside.fall_distance);
            // The next move spends the multiplier.
            let (web_from, free_from) = (web_pos, free_pos);
            game.tick_boat(lp, web_key, &mut in_web, &mut web_pos, &mut web_vel, false);
            game.tick_boat(
                lp,
                free_key,
                &mut outside,
                &mut free_pos,
                &mut free_vel,
                false,
            );
            let (web_moved, free_moved) =
                (web_pos.subtract(web_from), free_pos.subtract(free_from));
            assert!(
                free_moved.x > 0.5,
                "the boat outside the web moves: {free_moved:?}"
            );
            assert_eq!(
                web_moved.x,
                free_moved.x * 0.25,
                "a quarter of the speed across"
            );
            assert_eq!(web_moved.z, 0.0);
            assert!(
                (web_moved.y - free_moved.y * f64::from(0.05_f32)).abs() < 1e-12,
                "a twentieth down: {} against {}",
                web_moved.y,
                free_moved.y
            );
            assert_eq!(web_vel, Vec3::ZERO, "the multiplier and velocity are spent");
            assert_eq!(web_fall, 0.0, "makeStuckInBlock resets the fall");
            assert!(
                free_fall > 5.0,
                "a boat outside the web keeps falling: {free_fall}"
            );
        });
    }

    /// A boat whose box reaches a cobweb and, after the move, powder snow takes
    /// the multiplier of the block vanilla's traversal reaches last: the one
    /// after the move, not the one it leaves.
    #[test]
    #[ignore = "daily"]
    fn a_boat_leaving_a_cobweb_for_powder_snow_takes_the_powder_snow() {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {
            let (web, snow) = {
                let registry = &game.pack.assets.registry;
                (
                    registry.default_state("minecraft:cobweb").unwrap(),
                    registry.default_state("minecraft:powder_snow").unwrap(),
                )
            };
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.lv.world.set(8, 64, 8, web).unwrap();
            lp.common.lv.world.set(10, 64, 8, snow).unwrap();
            let mut boat = Boat::new(Arc::from("oak"), Vec3::new(8.5, 64.0, 8.5), 0.0);
            // Far enough in one move to leave the cobweb's cell and reach the snow's.
            let (mut pos, mut vel) = (Vec3::new(8.5, 64.0, 8.5), Vec3::new(2.0, 0.0, 0.0));
            let key = super::admit_test_boat(game, lp, 1, &boat, pos);
            game.tick_boat(lp, key, &mut boat, &mut pos, &mut vel, false);
            // The same boat without the stored multiplier: the next move is the full one.
            let mut free = boat.clone();
            free.stuck = Vec3::ZERO;
            let (mut free_pos, mut free_vel) = (pos, vel);
            let free_key = super::admit_test_boat(game, lp, 2, &free, free_pos);
            let (from, free_from) = (pos, free_pos);
            game.tick_boat(lp, key, &mut boat, &mut pos, &mut vel, false);
            game.tick_boat(lp, free_key, &mut free, &mut free_pos, &mut free_vel, false);
            let (moved, free_moved) = (pos.subtract(from), free_pos.subtract(free_from));
            assert!(
                free_moved.x > 1.0,
                "the boat outside the blocks moves: {free_moved:?}"
            );
            assert!(
                (moved.x - free_moved.x * f64::from(0.9_f32)).abs() < 1e-12,
                "powder snow's across multiplier: {} against {}",
                moved.x,
                free_moved.x
            );
            assert!(
                (moved.y - free_moved.y * 1.5).abs() < 1e-12,
                "powder snow's down multiplier: {} against {}",
                moved.y,
                free_moved.y
            );
        });
    }
}
#[cfg(test)]
use sunrise_gameplay_common::game::boats_common::BoatsCommonGameExt1 as _;

pub(crate) mod below_world;
