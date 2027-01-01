#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};
#[cfg(test)]
pub(crate) mod off_level_tests {
    use crate::game::creatures::borrowed_tick::*;

    #[test]
    #[ignore = "daily"]
    fn borrowed_tick_resolves_the_retained_controller() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                use sunrise_sim::mobs::goals::{JUMP, LOOK, MOVE};
                game.options.dedicated = Some(Vec::new());
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let spider = game
                    .res
                    .mob_types()
                    .get("minecraft:spider")
                    .unwrap()
                    .clone();
                let skeleton = game
                    .res
                    .mob_types()
                    .get("minecraft:skeleton")
                    .unwrap()
                    .clone();
                let at = Vec3::new(1.0, 80.0, 0.5);
                let base = EntityBase::new(
                    mod_api::EntityId::new(71).unwrap(),
                    spider.type_key,
                    [0, 0, 0, 71],
                    at,
                    DEFAULT_MAX_AIR,
                );
                let vehicle = Mob::new(spider, 0.0);
                let rider_base = EntityBase::new(
                    mod_api::EntityId::new(72).unwrap(),
                    skeleton.type_key,
                    [0, 0, 0, 72],
                    at,
                    DEFAULT_MAX_AIR,
                );
                let rider = Mob::new(skeleton, 0.0);
                game.admit_new_mob(lp, base, ColdBase::new(), vehicle);
                game.admit_new_mob(lp, rider_base, ColdBase::new(), rider);
                assert!(game.try_mount_mob(lp, 72, 71));
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(
                    game.mob_object(lp, 71).unwrap().ai.goals.disabled & (MOVE | JUMP | LOOK),
                    MOVE | JUMP | LOOK
                );
                assert_eq!(lp.common.lv.bodies.mobs.iter().len(), 2);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resident_descendant_does_not_tick_until_detached() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let parent_base = EntityBase::new(
                    mod_api::EntityId::new(72).unwrap(),
                    pig.type_key,
                    [0, 0, 0, 72],
                    Vec3::new(1.0, 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                let parent = Mob::new(pig.clone(), 0.0);
                let mut child_base = EntityBase::new(
                    mod_api::EntityId::new(73).unwrap(),
                    pig.type_key,
                    [0, 0, 0, 73],
                    Vec3::new(1.0, 80.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                let child = Mob::new(pig, 0.0);
                child_base.tick_count = 19;
                child_base.fire_ticks = 20;
                game.admit_new_mob(lp, parent_base, ColdBase::new(), parent);
                let child_key = game.admit_new_mob(lp, child_base, ColdBase::new(), child);
                game.with_mob_synced(lp, child_key, |w| {
                    w.set_no_ai(true);
                })
                .unwrap();
                assert!(game.try_mount_mob(lp, 73, 72));
                game.tick_creature_entities(lp).unwrap();
                let child = lp.common.lv.store.base(child_key).unwrap();
                assert_eq!(child.tick_count, 19);
                assert_eq!(child.fire_ticks, 20);
                game.dismount_mob(lp, 73);
                game.tick_creature_entities(lp).unwrap();
                assert_eq!(lp.common.lv.store.base(child_key).unwrap().tick_count, 20);
            });
        });
    }
}

#[cfg(test)]
#[path = "mob_tick_access_tests.rs"]
pub(crate) mod mob_tick_access_tests;
