#![cfg(test)]
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::commands_common::{body_by_id, entity_id_of};
use sunrise_gameplay_common::game::lightning_common::Bolt;
use sunrise_items::items::ItemStack;

#[test]
#[ignore = "daily"]
fn lightning_items_take_five_damage_per_strike() {
    mod_platform::testing::with_mods(Vec::new().into(), || {
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.options.dedicated = Some(Vec::new());
                for item in [
                    "minecraft:stone",
                    "minecraft:netherite_ingot",
                    "minecraft:stone",
                ] {
                    game.spawn_item_own(lp, ItemStack::new(item, 1), [0.0, 64.0, 0.0], 10);
                }
                let survivor_key = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(key, _)| key)
                    .nth(2)
                    .unwrap();
                let survivor = entity_id_of(&lp.common.lv.store, survivor_key).unwrap();
                lp.common
                    .lv
                    .bodies
                    .items
                    .get_mut(survivor_key)
                    .unwrap()
                    .health = 10;
                let mut bolt = Bolt::struck_at();
                let mut resistant = ItemStack::new("minecraft:stone", 1);
                resistant.data_mut().set_other(
                    "minecraft:damage_resistant",
                    Some(
                        sunrise_core::nbt::parse_snbt("{types:\"minecraft:lightning_bolt\"}")
                            .unwrap()
                            .0,
                    ),
                );
                game.spawn_item_own(lp, resistant, [0.0, 64.0, 0.0], 10);
                let resistant_key = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(key, _)| key)
                    .last()
                    .unwrap();
                let resistant_id = entity_id_of(&lp.common.lv.store, resistant_key).unwrap();
                let mut box_stack = ItemStack::new("minecraft:shulker_box", 1);
                box_stack.data_mut().container = vec![
                    (0, ItemStack::new("minecraft:stone", 2)),
                    (1, ItemStack::new("minecraft:dirt", 1)),
                    (2, ItemStack::new("minecraft:glass", 3)),
                ];
                game.spawn_item_own(lp, box_stack, [0.0, 64.0, 0.0], 10);
                game.spawn_item_own(
                    lp,
                    ItemStack::new("minecraft:stone", 1),
                    [0.0, 64.0, 0.0],
                    10,
                );
                let invulnerable_key = lp
                    .common
                    .lv
                    .bodies
                    .items
                    .iter()
                    .map(|(key, _)| key)
                    .last()
                    .unwrap();
                let invulnerable_id = entity_id_of(&lp.common.lv.store, invulnerable_key).unwrap();
                game.replace_persist_raw(
                    lp,
                    invulnerable_id,
                    Some(
                        sunrise_core::nbt::parse_snbt("{Invulnerable:1b}")
                            .unwrap()
                            .0,
                    ),
                );
                game.thunder_hit(lp, 77, [0.5, 64.0, 0.5], &mut bolt);
                assert_eq!(lp.common.lv.bodies.items.iter().len(), 6);
                for id in [survivor, resistant_id, invulnerable_id] {
                    assert_eq!(
                        body_by_id(&lp.common.lv.store, &lp.common.lv.bodies.items, id)
                            .unwrap()
                            .health,
                        5
                    );
                }
                for (item, count) in [
                    ("minecraft:stone", 2),
                    ("minecraft:dirt", 1),
                    ("minecraft:glass", 3),
                ] {
                    let (key, _) = lp
                        .common
                        .lv
                        .bodies
                        .items
                        .iter()
                        .find(|(_, e)| e.stack.item.as_ref() == item && e.stack.count == count)
                        .unwrap();
                    assert_eq!(
                        lp.common.lv.store.base(key).unwrap().position(),
                        Vec3::new(0.0, 64.0, 0.0)
                    );
                }
            })
        })
    });
}

struct Spare;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Spare {
    fn entity_invulnerability_check(
        &self,
        _: mod_api::LevelSide<'_>,
        event: &mut mod_api::EntityInvulnerabilityCheckEvent<'_>,
    ) {
        event.invulnerable = true;
    }
}
#[test]
#[ignore = "daily"]
fn lightning_item_listener_can_refuse_damage() {
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("spare", Box::new(Spare))].into(),
        || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.options.dedicated = Some(Vec::new());
                    game.spawn_item_own(
                        lp,
                        ItemStack::new("minecraft:stone", 1),
                        [0.0, 64.0, 0.0],
                        10,
                    );
                    let mut bolt = Bolt::struck_at();
                    game.thunder_hit(lp, 77, [0.5, 64.0, 0.5], &mut bolt);
                    assert_eq!(lp.common.lv.bodies.items.iter().len(), 1);
                    let (_, item) = lp.common.lv.bodies.items.iter().next().unwrap();
                    assert_eq!(item.health, 5);
                });
            })
        },
    );
}
