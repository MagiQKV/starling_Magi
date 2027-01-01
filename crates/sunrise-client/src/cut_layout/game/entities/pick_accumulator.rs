#![cfg(test)]
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
use sunrise_gameplay_common::game::pick_ray::PickAccumulator;
use sunrise_gameplay_common::game::pick_ray::PickCandidate;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;

    /// `ProjectileUtil.getEntityHitResult` with `SulfurCube.canBePickedFromInside`: from inside its
    /// box, a cube is picked without a body item and not with one; from outside, it is picked
    /// either way.
    #[test]
    #[ignore = "daily"]
    fn a_sulfur_cube_holding_a_block_is_not_picked_from_inside() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::motion::PlayerMotion;
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            // A monster can't be summoned on peaceful.
            assert!(game.run_command(lp, "difficulty normal"));
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(
                lp, "summon minecraft:sulfur_cube 4.5 200 4.5 {NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b,Size:1}"
            ));
            let cube_key = lp.common.lv.bodies.mobs.iter()
                .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::SulfurCube)
                .map(|(key, _)| key)
                .expect("the cube");
            let cube_base = lp.common.lv.store.base(cube_key).unwrap();
            let id = cube_base.id.get();
            let bounds = lp.common.lv.bodies.mobs.get(cube_key).unwrap().bounds(cube_base);
            let (min, max) = (bounds.min_position(), bounds.max_position());
            let centre = Vec3::new(
                (min.x + max.x) / 2.0,
                (min.y + max.y) / 2.0,
                (min.z + max.z) / 2.0,
            );
            lp.common.pl.player.set_live(PlayerMotion::new(
                game.motion,
                Vec3::new(0.0, 64.0, 0.0),
            ));
            let eye = game.aim(lp).unwrap().0[1] - 64.0;
            // Yaw 0 looks along +z.
            (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 0.0);
            let eyes_at = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn, at: Vec3| {
                lp.common.pl.player.set_live(PlayerMotion::new(
                    game.motion,
                    Vec3::new(at.x, at.y - eye, at.z),
                ));
            };
            let picked = |game: &sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
                game.mob_hit(lp)
                    .map(|(i, _, _)| lp.common.lv.store.base(i).unwrap().id.get())
            };
            eyes_at(game, lp, centre);
            assert_eq!(
                picked(game, lp),
                Some(id),
                "an empty cube is picked from inside"
            );
            let cube = lp.common.lv.bodies.mobs.get_mut(cube_key).unwrap();
            cube.extra.set_body(Some("minecraft:oak_planks".into()));
            assert_eq!(picked(game, lp), None, "a cube holding a block is not");
            eyes_at(game, lp, Vec3::new(centre.x, centre.y, min.z - 1.0));
            assert_eq!(picked(game, lp), Some(id), "from outside it still is");
        });
        });
    }

    #[test]
    fn same_vehicle_uses_the_running_nearest_not_the_candidates_distance() {
        let mut pick = PickAccumulator::new(25.0);
        assert!(!pick.accept(
            PickCandidate {
                id: 2,
                point: [0.0; 3],
                distance_sq: 1.0,
                inside: false,
            },
            true,
            false
        ));
        assert!(pick.accept(
            PickCandidate {
                id: 1,
                point: [0.0; 3],
                distance_sq: 0.0,
                inside: true,
            },
            true,
            false
        ));
        assert!(pick.accept(
            PickCandidate {
                id: 2,
                point: [0.0; 3],
                distance_sq: 9.0,
                inside: false,
            },
            true,
            false
        ));
        assert_eq!(pick.hovered.unwrap().id, 2);
        assert_eq!(pick.nearest_sq, 0.0);
        assert!(pick.accept(
            PickCandidate {
                id: 3,
                point: [0.0; 3],
                distance_sq: 16.0,
                inside: false,
            },
            false,
            false
        ));
        assert_eq!(pick.nearest_sq, 16.0);
        assert!(!pick.accept(
            PickCandidate {
                id: 4,
                point: [0.0; 3],
                distance_sq: 20.25,
                inside: false,
            },
            false,
            false
        ));
    }
}
