#![cfg(test)]
#[cfg(test)]
pub(crate) mod off_level_tests {

    use mod_api::EntityId;
    use sunrise_core::geometry::Vec3;
    use sunrise_sim::mobs::sulfur_cube;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    };

    #[test]
    #[ignore = "daily"]
    fn power_primes_an_adopted_explosive_sulfur_cube() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let power = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:redstone_block")
                    .unwrap();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:sulfur_cube")
                    .unwrap()
                    .clone();
                let (id, x) = (74, 4);
                lp.common.lv.world.set(x, 79, 1, power).unwrap();
                let mut m = sunrise_sim::mobs::Mob::new(kind, 0.0);
                m.extra.set_body(Some("minecraft:tnt".into()));
                m.extra.generic_attributes =
                    game.motion.attributes().create(&m.kind.id).map(Box::new);
                sulfur_cube::adopt_body(&mut m);
                let base = EntityBase::new(
                    EntityId::new(id).unwrap(),
                    m.kind.type_key,
                    [0, 0, 0, id as i32],
                    Vec3::new(f64::from(x), 80.0, 1.0),
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), m);
                let primable = game.sulfur_cubes_adopted_explosive(lp);
                game.sulfur_cube_power_priming(lp, &primable);
                assert!(sulfur_cube::primed(game.mob_object(lp, 74).unwrap()));
            });
        });
    }
}
