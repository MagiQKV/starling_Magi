#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::ServerHost;
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::ServerGame;
    use sunrise_gameplay::game::server_side::native_level_items::spill;
    use sunrise_gameplay::game::server_side::{ServerTurn, entity_io::admit_loaded_body};
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_sim::entities::{ExperienceOrb, ItemEntity};
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        entity_store::FamilyBody,
        key::EntityKey,
    };

    fn last_item(lp: &ServerTurn) -> &ItemEntity {
        lp.common.lv.bodies.items.iter().last().unwrap().1
    }

    fn last_velocity(lp: &ServerTurn) -> Vec3 {
        let (key, _) = lp.common.lv.bodies.items.iter().last().unwrap();
        lp.common.lv.store.base(key).unwrap().velocity
    }

    fn admit_orb(
        game: &mut ServerGame<'_>,
        lp: &mut ServerTurn,
        id: u32,
        x: f64,
        value: i32,
        tick_count: u32,
    ) {
        let p = Vec3::new(x, 70.0, 0.5);
        let kind = mod_api::__private::entity_types::EXPERIENCE_ORB;
        let mut base = EntityBase::new(
            mod_api::EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            p,
            DEFAULT_MAX_AIR,
        );
        base.tick_count = tick_count;
        let orb = ExperienceOrb {
            size_answer: None,
            attachment_lifetime: Default::default(),
            previous: p,
            value,
            age: 0,
            ground: sunrise_world::ground_support::GroundState::from_ground_flag(true),
            count: 1,
            health: 5,
            air: 300,
            no_gravity: true,
            following: None,
            first_tick: true,
            stuck: Vec3::ZERO,
        };
        let bounds = orb.bounds_at(p);
        admit_loaded_body(
            game,
            lp,
            base,
            ColdBase::new(),
            bounds,
            FamilyBody::for_kind(kind),
            &[],
            true,
            move |bodies, key| {
                bodies.orbs.insert(key, orb);
            },
        )
        .expect("the test's orb id and UUID are free");
    }

    #[test]
    #[ignore = "daily"]
    fn a_level_pops_spawns_and_awards_as_vanilla() {
        use mod_api::{LevelRef, WorldEpoch};
        use sunrise_core::random::RandomSource;
        use sunrise_game_data::gamerules::Value as RuleValue;
        use sunrise_items::items::ItemStack;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
                let stone = || ItemStack::new("minecraft:stone", 3);

                // Block.popResource: three level-random offsets, then the entity.
                let mut random = lp.common.lv.world.random.get().clone();
                let at = spill::pop_position(&mut random, [4, 64, -2]);
                let popped = game
                    .level_pop_resource(lp, level, [4, 64, -2], stone())
                    .unwrap();
                assert_eq!(
                    game.entity_kind(lp, popped)
                        .and_then(|kind| kind.id(
                            &sunrise_gameplay::game::server_side::ServerAtRef { g: game, lp: &*lp }
                        ))
                        .as_deref(),
                    Some("minecraft:item")
                );
                assert_eq!(game.entity_position(lp, popped), Some(at));
                let item = last_item(lp);
                assert_eq!((item.pickup_delay, item.stack.count), (10, 3));
                assert_eq!(last_velocity(lp).y, 0.2);
                // The offsets are drawn even when nothing drops.
                assert!(
                    game.level_pop_resource(lp, level, [0; 3], ItemStack::new("minecraft:air", 1))
                        .is_none()
                );
                game.ui.rules.set("block_drops", RuleValue::Bool(false));
                assert!(
                    game.level_pop_resource(lp, level, [4, 64, -2], stone())
                        .is_none()
                );
                let _ = spill::pop_position(&mut random, [0; 3]);
                let _ = spill::pop_position(&mut random, [0; 3]);
                assert_eq!(
                    random.next_long(),
                    lp.common.lv.world.random.get_mut().next_long()
                );

                // new ItemEntity(level, x, y, z, stack, delta...): the pickup delay
                // is the caller's, as ItemEntity.setPickupDelay at construction.
                let spawned = game
                    .level_spawn_item_with_motion(
                        lp,
                        level,
                        1.5,
                        70.0,
                        2.5,
                        stone(),
                        [0.0, 0.3, 0.0],
                        40,
                    )
                    .unwrap();
                assert_eq!(game.entity_position(lp, spawned), Some([1.5, 70.0, 2.5]));
                let item = last_item(lp);
                assert_eq!((item.pickup_delay, last_velocity(lp).y), (40, 0.3));
                assert!(
                    game.level_spawn_item(lp, level, 1.5, 70.0, 2.5, stone(), 32767)
                        .is_some()
                );
                assert_eq!(last_item(lp).pickup_delay, 32767);
                // Signed negative and > i16::MAX delays pass straight through in memory;
                // only NBT save narrows to (short), matching ItemEntity.setPickUpDelay.
                assert!(
                    game.level_spawn_item(lp, level, 1.5, 70.0, 2.5, stone(), -5)
                        .is_some()
                );
                assert_eq!(last_item(lp).pickup_delay, -5);
                assert!(
                    game.level_spawn_item_with_motion(
                        lp,
                        level,
                        1.5,
                        70.0,
                        2.5,
                        stone(),
                        [0.0, 0.2, 0.0],
                        40_000,
                    )
                    .is_some()
                );
                assert_eq!(last_item(lp).pickup_delay, 40_000);
                assert!(
                    game.level_spawn_item(lp, level, f64::NAN, 70.0, 2.5, stone(), 0)
                        .is_none()
                );
                for empty in [
                    ItemStack::new("minecraft:stone", 0),
                    ItemStack::new("minecraft:nothing", 1),
                ] {
                    assert!(
                        game.level_spawn_item(lp, level, 0.0, 0.0, 0.0, empty, 0)
                            .is_none()
                    );
                }

                let hooked = game
                    .level_spawn_item(lp, level, 1.5, 70.0, 2.5, stone(), 0)
                    .unwrap();
                assert!(game.entity_kind(lp, hooked).is_some());

                // ExperienceOrb.award: 100 is 73, 17, 7 and 3, far apart from other orbs.
                assert!(game.level_award_experience(lp, level, 100.5, 70.0, 0.5, 100));
                let values: Vec<u32> = lp
                    .common
                    .lv
                    .bodies
                    .orbs
                    .iter()
                    .map(|(_, o)| o.points())
                    .collect();
                assert_eq!(values, [73, 17, 7, 3]);
                assert!(!game.level_award_experience(lp, level, 100.5, 70.0, 0.5, 0));

                let stale = LevelRef::new(WorldEpoch::new(0), lp.common.lv.dim().key());
                assert!(
                    game.level_spawn_item(lp, stale, 0.0, 0.0, 0.0, stone(), 0)
                        .is_none()
                );
                assert!(
                    game.level_pop_resource(lp, stale, [0; 3], stone())
                        .is_none()
                );
                assert!(!game.level_award_experience(lp, stale, 0.0, 0.0, 0.0, 5));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn an_orb_awarded_in_a_merge_hook_is_merged_by_a_later_scan() {
        use mod_api::{self, ExperienceOrbMergeEvent, Flow, Hooks};

        // Each scanForMerges queries the level afresh (ExperienceOrb.java:183),
        // so B's scan finds the orb a hook awarded during A's.
        struct Award;
        #[mod_api::__subscriptions]
        impl Hooks for Award {
            fn experience_orb_merge(
                &self,
                host: &mut dyn ServerHost,
                event: &mut ExperienceOrbMergeEvent<'_>,
            ) -> Flow {
                if event.from == 80 {
                    let level = host.level(event.dimension).unwrap();
                    assert!(level.award_experience(host, 101.3, 70.0, 0.5, 3));
                }
                Flow::Continue
            }
        }
        let mods: mod_api::Mods =
            vec![mod_api::ModEntry::new("level-item-awards", Box::new(Award))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.with_turn(|game, lp| {
                    // A takes X; B, far off, ticks after A. The award is id 160.
                    // The per-orb scan runs before tick increments ticks, so 0 scans now.
                    admit_orb(game, lp, 40, 0.5, 3, 1);
                    admit_orb(game, lp, 80, 0.5, 3, 2);
                    admit_orb(game, lp, 120, 100.5, 3, 1);
                    game.server.next_entity = 159;
                    // Only initial residents take turns; each scan sees hook-awarded residents.
                    let ticking: Vec<EntityKey> = lp
                        .common
                        .lv
                        .bodies
                        .orbs
                        .iter()
                        .map(|(key, _)| key)
                        .collect();
                    for key in ticking {
                        game.merge_orb(lp, key);
                    }
                    let left: Vec<(u32, u32)> = lp
                        .common
                        .lv
                        .bodies
                        .orbs
                        .iter()
                        .map(|(key, o)| (lp.common.lv.store.base(key).unwrap().id.get(), o.count))
                        .collect();
                    assert_eq!(left, [(40, 2), (120, 2)]);
                });
            });
        });
    }
}
