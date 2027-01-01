#![cfg(test)]
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
pub(crate) mod pass_tests {
    #[cfg(feature = "client")]
    use super::*;
    #[cfg(feature = "client")]
    use sunrise_client::mobs::Mob;
    #[cfg(feature = "client")]
    use sunrise_core::geometry::Vec3;
    #[cfg(feature = "client")]
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    /// Admits `mob` as wire id `id` standing at `at`.
    #[cfg(feature = "client")]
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

    /// The store key of the entity with wire id `id`.
    #[cfg(feature = "client")]
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(mod_api::EntityId::new(id)?)?
            .entity_key()
    }

    /// A nausea listener moving a mob is seen by the next geyser in the same pass.
    #[cfg(feature = "client")]
    #[test]
    #[ignore = "daily"]
    fn nausea_listener_moving_a_mob_reaches_the_next_geyser() {
        use mod_api::{Hooks, MobEffectApplicableEvent, ModEntry, ServerHost};

        struct MoveMob(mod_api::EntityRef);
        #[mod_api::__subscriptions]
        impl Hooks for MoveMob {
            fn mob_effect_applicable(
                &self,
                host: &mut dyn ServerHost,
                event: &mut MobEffectApplicableEvent,
            ) -> Option<mod_api::EffectApplicable> {
                if event.entity.entity().id().get() == 1 {
                    assert!(self.0.teleport_to(host, [33.5, 64.0, 1.5], None));
                }
                None
            }
        }

        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                for x in [0, 2, 4] {
                    lp.common.lv.world.chunks.insert(
                        (x, 0),
                        std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(x, 0)),
                    );
                }
                let water = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:water")
                    .unwrap();
                // Water under each zombie's eyes; the source is the air at y=65.
                for x in [1, 33] {
                    lp.common.lv.world.set(x, 64, 1, water).unwrap();
                }
                game.level_data.game_time = 10;
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                admit_mob(
                    game,
                    lp,
                    1,
                    Mob::new(kind.clone(), 0.0),
                    Vec3::new(1.5, 64.0, 1.5),
                );
                admit_mob(
                    game,
                    lp,
                    2,
                    Mob::new(kind.clone(), 0.0),
                    Vec3::new(65.5, 64.0, 1.5),
                );
                let moved = game.entity(lp, 2).unwrap();
                let moved_key = entity_key(lp, 2).unwrap();
                let mods: mod_api::Mods =
                    vec![ModEntry::new("move-on-nausea", Box::new(MoveMob(moved)))].into();
                mod_platform::testing::with_mods(mods, || {
                    game.server_nausea_effect_ticker(lp, (1, 63, 1));
                    assert_eq!(
                        lp.common.lv.store.base(moved_key).unwrap().position(),
                        Vec3::new(33.5, 64.0, 1.5)
                    );
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(moved_key)
                            .unwrap()
                            .extra
                            .effects
                            .is_empty()
                    );
                    game.server_nausea_effect_ticker(lp, (33, 63, 1));
                    assert!(
                        !lp.common
                            .lv
                            .bodies
                            .mobs
                            .get(moved_key)
                            .unwrap()
                            .extra
                            .effects
                            .is_empty(),
                        "the second geyser applies nausea"
                    );
                });
            });
        });
    }
}
