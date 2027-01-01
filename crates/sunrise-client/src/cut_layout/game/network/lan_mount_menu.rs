#![cfg(test)]

#[cfg(test)]
pub(crate) mod tests {
    use sunrise_gameplay_common::game::tables::WorldTablesExt;
    #[test]
    #[ignore = "daily"]
    fn horse_inventory_click_keeps_complete_body_stack() {
        use mod_api::EntityId;
        use sunrise_core::geometry::Vec3;
        use sunrise_items::items::ItemStack;
        use sunrise_sim::store::{
            base::{DEFAULT_MAX_AIR, EntityBase},
            cold::ColdBase,
        };
        use sunrise_sim::{menu::Input, mobs::Mob};
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game.res.mob_types().get("minecraft:horse").unwrap().clone();
                let mut mob = Mob::new(kind, 0.0);
                mob.extra.tame = true;
                let mut armor = ItemStack::new("minecraft:iron_horse_armor", 3);
                armor.damage = 7;
                armor
                    .data_mut()
                    .enchantments
                    .push(("minecraft:unbreaking".into(), 2));
                mob.extra.set_body_stack(Some(armor.clone()));
                let base = EntityBase::new(
                    EntityId::new(12).unwrap(),
                    mob.kind.type_key,
                    [0, 0, 0, 12],
                    Vec3::ZERO,
                    DEFAULT_MAX_AIR,
                );
                let key = game.admit_new_mob(lp, base, ColdBase::new(), mob);
                let mut menu = game.mount_engine_menu(lp, 12, 0).unwrap();
                assert_eq!(menu.slot(1), Some(&armor));
                let at = sunrise_gameplay_common::game::SideGame::at_ref(&*game, &*lp);
                let env = game.menu_env(lp, &at);
                let _ = menu.click(&env, 2, 0, Input::Pickup);
                game.lan_mount_store(lp, 12, 0, &menu);
                assert_eq!(
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .unwrap()
                        .equipment_stacks()[6],
                    Some(armor)
                );
            });
        });
    }
}
