//! A blast records the entity that went off as the direct entity of the damage a mob takes.
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    cold::ColdBase,
};

/// A real blast records its direct entity on the mob it hurts, whichever path set the source up.
#[test]
#[ignore = "daily"]
fn a_blast_records_the_entity_that_went_off() {
    use crate::game::explosion::{BlockInteraction, ExplosionSource};
    use sunrise_sim::health::DirectEntity;
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.with_turn(|game, lp| {
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let blast = |game: &mut crate::game::ServerGame<'_>,
                         lp: &mut crate::game::server_side::ServerTurn,
                         id: u32,
                         source: ExplosionSource| {
                let target = sunrise_sim::mobs::Mob::new(pig.clone(), 0.0);
                let mut synced = sunrise_sim::mobs::MobSyncedWork::for_mob(&target, None);
                synced.set_health(1000.0);
                let base = EntityBase::new(
                    mod_api::EntityId::new(id).unwrap(),
                    target.kind.type_key,
                    [0, 0, 0, id as i32],
                    sunrise_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    DEFAULT_MAX_AIR,
                );
                let key =
                    game.admit_new_mob_with_synced(lp, base, ColdBase::new(), target, &synced);
                game.server_explode_from(
                    lp,
                    [0.5, 64.5, 2.0],
                    4.0,
                    BlockInteraction::Keep,
                    false,
                    source,
                )
                .unwrap();
                let hit = lp.common.lv.bodies.mobs.get(key).unwrap();
                let (damage, _) = hit.last_damage.expect("the blast hurt the pig");
                (damage.attacker.is_none(), damage.direct)
            };
            let tnt =
                ExplosionSource::default().with_entity(900, "minecraft:tnt", DirectEntity::Other);
            assert_eq!(blast(game, lp, 70, tnt), (true, Some("minecraft:tnt")));
            let crystal = ExplosionSource::default().with_damage_direct(
                901,
                Some("minecraft:end_crystal"),
                DirectEntity::Other,
            );
            assert_eq!(
                blast(game, lp, 71, crystal),
                (true, Some("minecraft:end_crystal"))
            );
        })
    });
}
