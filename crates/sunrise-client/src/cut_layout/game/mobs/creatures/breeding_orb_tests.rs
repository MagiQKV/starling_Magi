use sunrise_core::random::RandomSource;
use sunrise_gameplay_common::game::creatures::{Mob, Vec3};
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

/// `Animal.finalizeSpawnChildFromBreeding`: one fresh orb of the parent's
/// 1-to-7 roll, never split (4 is not 3 + 1) or merged (#11388).
#[test]
#[ignore = "daily"]
fn breeding_drops_one_orb_of_the_whole_roll() {
    sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            let base = EntityBase::new(
                mod_api::EntityId::new(7).unwrap(),
                kind.type_key,
                [0, 0, 0, 7],
                Vec3::new(8.5, 64.0, 8.5),
                DEFAULT_MAX_AIR,
            );
            let mob = game.admit_new_mob(lp, base, ColdBase::new(), Mob::new(kind, 0.0));
            let mut values = std::collections::BTreeSet::new();
            for _ in 0..40 {
                let roll = 1 + lp
                    .common
                    .lv
                    .bodies
                    .mobs
                    .get(mob)
                    .unwrap()
                    .random
                    .clone()
                    .next_int_bound(7)
                    .unwrap() as u32;
                let orbs = lp.common.lv.bodies.orbs.iter().len();
                game.award_breeding_experience(lp, 7, [8.5, 64.0, 8.5]);
                assert_eq!(
                    lp.common.lv.bodies.orbs.iter().len(),
                    orbs + 1,
                    "a fresh orb, not merged"
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .orbs
                        .iter()
                        .last()
                        .map(|(_, o)| (o.points(), o.count)),
                    Some((roll, 1))
                );
                values.insert(roll);
            }
            assert!(values.iter().any(|v| matches!(v, 4..=6)), "{values:?}");
        });
    });
}
