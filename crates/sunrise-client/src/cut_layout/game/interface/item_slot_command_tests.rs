//! `/item` keeps `LivingEntity.createEquipmentSlotAccess`'s predicate on the
//! chest, legs, feet, body and saddle slots of an armor stand and the dragon:
//! an empty stack, or one `getEquipmentSlotForItem` puts in that slot. A stand's
//! `canUseSlot` refuses body and saddle, so only clearing works there. A mod's
//! `set_equipment` is not asked.
use mod_api::{EntityId, EquipmentSlot};
use sunrise_core::geometry::Vec3;
use sunrise_items::equipment::{BODY, CHEST, SADDLE};
use sunrise_items::items::ItemStack;
use sunrise_sim::entities::ArmorStand;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;

use sunrise_gameplay::game::native_entity_refs::tests::with_resident_game;

#[test]
#[ignore = "daily"]
fn item_replace_asks_the_slot_predicate_of_a_stand_and_the_dragon() {
    with_resident_game(|game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.ui.registries.permission = 4;
            let stand_base = EntityBase::new(
                EntityId::new(16).unwrap(),
                mod_api::__private::resolved_entity_type_key("minecraft:armor_stand").unwrap(),
                [0, 0, 0, 16],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            );
            let stand_key = game.admit_new_armor_stand(
                lp,
                stand_base,
                ColdBase::new(),
                ArmorStand::new(Vec3::ZERO, 0.0),
            );
            let mut dragon = sunrise_gameplay_common::game::dragon_common::Dragon::new(
                Vec3::ZERO,
                0.0,
                sunrise_level::random_source::fresh_entity_random(),
            );
            dragon.id = 17;
            let dragon_key = game.admit_dragon(lp, dragon, None).unwrap();
            let stand = "@e[type=minecraft:armor_stand,limit=1]";
            let dragon_sel = "@e[type=minecraft:ender_dragon,limit=1]";
            let replace = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                           lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
                           who: &str,
                           slot: &str,
                           item: &str| {
                game.run_command(lp, &format!("item replace entity {who} {slot} with {item}"));
            };
            let stand_slot = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                              lp: &sunrise_gameplay::game::server_side::ServerTurn,
                              slot| {
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get(stand_key)
                    .unwrap()
                    .equipment[slot]
                    .clone()
            };
            let dragon_slot = |_game: &sunrise_gameplay::game::ServerGame<'_>,
                               lp: &sunrise_gameplay::game::server_side::ServerTurn,
                               slot| {
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .get(dragon_key)
                    .unwrap()
                    .equipment[slot]
                    .clone()
            };

            // A stand refuses body and saddle items and a chestplate in the wrong slot.
            replace(
                game,
                lp,
                stand,
                "armor.body",
                "minecraft:diamond_horse_armor",
            );
            replace(game, lp, stand, "saddle", "minecraft:saddle");
            replace(game, lp, stand, "armor.legs", "minecraft:iron_chestplate");
            assert!(
                lp.common
                    .lv
                    .bodies
                    .armor_stands
                    .get(stand_key)
                    .unwrap()
                    .equipment
                    .is_empty()
            );
            replace(game, lp, stand, "armor.chest", "minecraft:iron_chestplate");
            assert_eq!(
                stand_slot(game, lp, CHEST),
                Some(ItemStack::new("minecraft:iron_chestplate", 1))
            );

            // A mod's write is permissive; the command may clear what it wrote.
            let stack = ItemStack::new("minecraft:stone", 1);
            let living = game.living(lp, game.entity(lp, 16).unwrap()).unwrap();
            assert!(game.living_set_equipment(
                lp,
                living,
                EquipmentSlot::Body,
                Some(stack.clone())
            ));
            assert_eq!(stand_slot(game, lp, BODY), Some(stack));
            replace(game, lp, stand, "armor.body", "minecraft:air");
            assert_eq!(stand_slot(game, lp, BODY), None);

            // The dragon takes what is made for the slot, and nothing else.
            replace(game, lp, dragon_sel, "armor.body", "minecraft:stone");
            replace(game, lp, dragon_sel, "armor.chest", "minecraft:iron_helmet");
            replace(game, lp, dragon_sel, "saddle", "minecraft:stone");
            assert!(
                lp.common
                    .lv
                    .bodies
                    .dragons
                    .get(dragon_key)
                    .unwrap()
                    .equipment
                    .is_empty()
            );
            replace(
                game,
                lp,
                dragon_sel,
                "armor.chest",
                "minecraft:iron_chestplate",
            );
            replace(
                game,
                lp,
                dragon_sel,
                "armor.body",
                "minecraft:diamond_horse_armor",
            );
            replace(game, lp, dragon_sel, "saddle", "minecraft:saddle");
            assert_eq!(
                dragon_slot(game, lp, CHEST),
                Some(ItemStack::new("minecraft:iron_chestplate", 1))
            );
            assert_eq!(
                dragon_slot(game, lp, BODY),
                Some(ItemStack::new("minecraft:diamond_horse_armor", 1))
            );
            assert_eq!(
                dragon_slot(game, lp, SADDLE),
                Some(ItemStack::new("minecraft:saddle", 1))
            );
        });
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
