#![cfg(test)]

#[cfg(test)]
mod tests {
    use mod_api::{EntityId, Hand};
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;
    use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1;
    use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1;
    use sunrise_gameplay_common::game::native_living_blocking::NativeLivingBlockingGameExt1;
    use sunrise_items::items::ItemStack;
    use sunrise_sim::mobs::Mob;
    use sunrise_sim::store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
        key::EntityKey,
    };

    /// The live entity `id` names in this level.
    fn entity_key(
        lp: &sunrise_gameplay::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(EntityId::new(id)?)
            .and_then(|occupant| occupant.entity_key())
    }

    /// A raised shield blocks after vanilla's 5-tick delay (`block_delay_seconds` 0.25), in
    /// either hand, for the player as the damage path sees it and for a mob; a bow in use, an
    /// unraised shield and a lowered one don't.
    #[test]
    #[ignore = "daily"]
    fn a_raised_shield_blocks_after_its_delay_for_a_player_and_a_mob() {
        use sunrise_items::equipment::OFFHAND;
        with_resident_game(|game| {
            game.with_turn(|game, lp| {
                sunrise_gameplay::game::native_entity_refs::tests::resolve_parts(game, lp).unwrap();
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.motion,
                        Vec3::ZERO,
                    ));
                sunrise_gameplay::game::native_entity_refs::tests::bind_local_player(
                    game, lp, 20, 123,
                );
                game.server_set_acting_use(lp, true);
                let player = game.living(lp, game.entity(lp, 20).unwrap()).unwrap();
                let shield = ItemStack::new("minecraft:shield", 1);
                let delay = game.blocks_attacks(lp, &shield).unwrap().delay_seconds;
                assert_eq!(delay, 0.25, "vanilla's shield");

                for hand in [Hand::Main, Hand::Off] {
                    lp.common.pl.selected = 0;
                    (lp.common.pl.inventory[0], lp.common.pl.offhand) = match hand {
                        Hand::Main => (Some(shield.clone()), None),
                        Hand::Off => (None, Some(shield.clone())),
                    };
                    assert_eq!(
                        game.living_is_blocking(lp, player),
                        Some(false),
                        "not raised"
                    );
                    assert!(game.living_start_using_item(lp, player, hand));
                    for tick in 0..5 {
                        assert_eq!(
                            game.living_is_blocking(lp, player),
                            Some(false),
                            "{hand:?} {tick}"
                        );
                        game.tick_using_server(lp);
                    }
                    assert_eq!(game.living_is_blocking(lp, player), Some(true), "{hand:?}");
                    let hit = game.player_blocking(lp, None, "minecraft:mob_attack", false);
                    assert!(hit.is_some(), "the damage path blocks too");
                    assert!(game.living_release_using_item(lp, player));
                    assert_eq!(game.living_is_blocking(lp, player), Some(false), "lowered");
                }
                lp.common.pl.offhand = Some(ItemStack::new("minecraft:bow", 1));
                assert!(game.living_start_using_item(lp, player, Hand::Off));
                for _ in 0..10 {
                    game.tick_using_server(lp);
                }
                assert_eq!(
                    game.living_is_blocking(lp, player),
                    Some(false),
                    "a bow blocks nothing"
                );

                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mob = Mob::new(kind, 0.0);
                let base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let zombie = game.living(lp, game.entity(lp, 12).unwrap()).unwrap();
                let mob = entity_key(lp, 12).unwrap();
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(mob)
                    .unwrap()
                    .extra
                    .set_slot_stack(OFFHAND, Some(shield));
                assert_eq!(game.living_is_blocking(lp, zombie), Some(false));
                assert!(game.living_start_using_item(lp, zombie, Hand::Off));
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(mob)
                    .unwrap()
                    .extra
                    .using_item = 5;
                assert_eq!(
                    game.living_is_blocking(lp, zombie),
                    Some(false),
                    "4 ticks of use"
                );
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(mob)
                    .unwrap()
                    .extra
                    .using_item = 6;
                assert_eq!(
                    game.living_is_blocking(lp, zombie),
                    Some(true),
                    "5 ticks of use"
                );
                assert!(game.living_release_using_item(lp, zombie));
                assert_eq!(game.living_is_blocking(lp, zombie), Some(false));
            });
        });
    }
}
