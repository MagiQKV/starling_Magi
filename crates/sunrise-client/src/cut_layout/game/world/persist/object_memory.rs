#![cfg(test)]
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::Mob;
#[cfg(test)]
mod namespace_review_tests {
    use super::*;
    use sunrise_sim::entity_nbt;

    #[test]
    #[ignore = "daily"]
    fn captured_content_vehicle_type_matches_its_actual_save_id() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let mut kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
                Arc::make_mut(&mut kind).id = "example:mob".into();
                let mob = Mob::new(kind, 0.0);
                let base = sunrise_sim::store::base::EntityBase::new(
                    mod_api::EntityId::new(151).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 151],
                    Vec3::ZERO,
                    sunrise_sim::store::base::DEFAULT_MAX_AIR,
                );
                let key =
                    game.admit_new_mob(lp, base, sunrise_sim::store::cold::ColdBase::new(), mob);
                let tag = game.mob_tree_nbt(lp, key);
                assert_eq!(entity_nbt::kind(&tag).as_deref(), Some("example:mob"));
                let tree = game.vehicle_tree_nbt(lp, 151).unwrap();
                assert_eq!(entity_nbt::kind(&tree).as_deref(), Some("example:mob"));
            });
        });
    }
}
