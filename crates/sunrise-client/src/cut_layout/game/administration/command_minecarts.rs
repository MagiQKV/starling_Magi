#![cfg(test)]
#[cfg(test)]
mod tests {

    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
    use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;

    #[test]
    #[ignore = "daily"]
    fn scoped_cart_commands_keep_tick_and_self_removal_rules() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.level_data.game_time = 10;
                let command_cart = CartKind::CommandBlock;
                let base41 = EntityBase::new(
                    mod_api::EntityId::new(41).unwrap(),
                    cart_key(command_cart),
                    [0, 0, 0, 41],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let key41 = game.admit_new_cart(
                    lp,
                    base41,
                    ColdBase::new(),
                    Minecart::new(command_cart, Vec3::ZERO),
                );
                let rideable = CartKind::Rideable;
                let base42 = EntityBase::new(
                    mod_api::EntityId::new(42).unwrap(),
                    cart_key(rideable),
                    [0, 0, 0, 42],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let key42 = game.admit_new_cart(
                    lp,
                    base42,
                    ColdBase::new(),
                    Minecart::new(rideable, Vec3::ZERO),
                );
                lp.common
                    .lv
                    .bodies
                    .carts
                    .get_mut(key41)
                    .unwrap()
                    .command
                    .set_command("Searge");
                assert!(game.perform_cart_command(lp, 41));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(key41)
                        .unwrap()
                        .command
                        .success_count,
                    1
                );
                lp.common
                    .lv
                    .bodies
                    .carts
                    .get_mut(key41)
                    .unwrap()
                    .command
                    .set_command("");
                assert!(game.perform_cart_command(lp, 41));
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(key41)
                        .unwrap()
                        .command
                        .success_count,
                    0
                );
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(key41)
                        .unwrap()
                        .command
                        .last_execution,
                    10
                );
                assert!(!game.perform_cart_command(lp, 41));
                assert!(!game.perform_cart_command(lp, 42));
                assert!(!game.perform_cart_command(lp, 99));
                game.level_data.game_time = 11;
                lp.common
                    .lv
                    .bodies
                    .carts
                    .get_mut(key41)
                    .unwrap()
                    .command
                    .set_command("kill @s");
                assert!(game.perform_cart_command(lp, 41));
                assert_eq!(lp.common.lv.bodies.carts.iter().len(), 1);
                assert_eq!(lp.common.lv.store.base(key42).unwrap().id.get(), 42);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .carts
                        .get(key42)
                        .unwrap()
                        .command
                        .success_count,
                    0
                );
            });
        });
    }
}
