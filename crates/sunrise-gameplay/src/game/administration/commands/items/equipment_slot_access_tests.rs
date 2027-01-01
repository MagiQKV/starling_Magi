//! `/item replace` asks `LivingEntity.createEquipmentSlotAccess`'s predicate
//! on the chest, legs, feet, body and saddle slots: an empty stack, or one
//! whose `getEquipmentSlotForItem` is that slot. That is the item's
//! `equippable` slot only when the entity's `canUseSlot` allows it, so a
//! saddle refused by a baby pig or an untamed donkey is a main-hand item
//! there and the command changes nothing. A player can use every slot.
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::commands_common::entity_uuid_of;
use sunrise_items::equipment::{BODY, SADDLE};

use super::Slot;

/// Stone (`#sulfur_cube_swallowable`) whose `equippable` names the saddle.
const SADDLE_STONE: &str = "stone[minecraft:equippable={slot:\"saddle\"}]";

fn game_with_player<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> crate::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = crate::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.hold_console_body(
            lp,
            Box::new(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(4.5, 200.0, 4.5),
            )),
        );
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command(lp, "forceload add 0 0"));
    });
    fixture
}

/// `canUseSlot` of a mob: `Pig` and `Strider` take a saddle only grown,
/// `AbstractHorse` only grown and tamed (`Horse`, `SkeletonHorse`,
/// `ZombieHorse` and `Llama` override it to allow every slot), `HappyGhast` and
/// `SulfurCube` a body item only grown; a sulfur cube's saddle takes a saddle.
/// The item's `allowed_entities` are not asked (that is `isEquippableInSlot`,
/// for a click or a dispenser), so a llama takes a saddle too. A sulfur cube's
/// `getEquipmentSlotForItem` puts a swallowable item in the body whatever its
/// age and whatever its `equippable` says, so it is never a saddle there.
#[test]
#[ignore = "daily"]
fn a_saddle_or_body_item_needs_a_mob_that_can_use_the_slot() {
    sunrise_gameplay_common::game::in_own_process(
        concat!(
            module_path!(),
            "::a_saddle_or_body_item_needs_a_mob_that_can_use_the_slot"
        )
        .split_once("::")
        .unwrap()
        .1,
        || {
            let mut resources = None;
            let mut fixture = game_with_player(&mut resources);
            let game = fixture.game_mut();
            game.with_turn(|game, lp| {
                for (n, (mob, nbt, slot, item, takes)) in [
                    ("pig", "Age:-24000", "saddle", "saddle", false),
                    ("pig", "", "saddle", "saddle", true),
                    ("strider", "Age:-24000", "saddle", "saddle", false),
                    ("strider", "", "saddle", "saddle", true),
                    ("donkey", "", "saddle", "saddle", false),
                    ("donkey", "Tame:1b,Age:-24000", "saddle", "saddle", false),
                    ("donkey", "Tame:1b", "saddle", "saddle", true),
                    ("horse", "", "saddle", "saddle", true),
                    ("zombie_horse", "Age:-24000", "saddle", "saddle", true),
                    // Not in #can_equip_saddle, which the command does not ask.
                    ("llama", "", "saddle", "saddle", true),
                    ("happy_ghast", "Age:-24000", "body", "white_harness", false),
                    ("happy_ghast", "", "body", "white_harness", true),
                    ("sulfur_cube", "Age:-24000", "body", "wolf_armor", false),
                    ("sulfur_cube", "", "body", "wolf_armor", true),
                    ("sulfur_cube", "Age:-24000", "body", "stone", true),
                    ("sulfur_cube", "", "saddle", "stone", false),
                    ("sulfur_cube", "", "saddle", "saddle", true),
                    // Swallowable stone made a saddle: a body item on a cube only.
                    ("sulfur_cube", "", "saddle", SADDLE_STONE, false),
                    ("zombie", "", "saddle", SADDLE_STONE, true),
                ]
                .into_iter()
                .enumerate()
                {
                    let n = n as i32 + 1;
                    let uuid = format!("0000015d-0000-0000-0000-{n:012x}");
                    let sep = if nbt.is_empty() { "" } else { "," };
                    assert!(game.run_command(lp, &format!(
                        "summon {mob} 4.5 200 4.5 {{UUID:[I;349,0,0,{n}],NoAI:1b,NoGravity:1b,Silent:1b{sep}{nbt}}}"
                    )));
                    let id = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .filter_map(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.get()))
                        .find(|&id| entity_uuid_of(&lp.common.lv.store, id) == Some([349, 0, 0, n]))
                        .unwrap();
                    let name = if slot == "body" {
                        "armor.body"
                    } else {
                        "saddle"
                    };
                    let ran =
                        game.run_command(lp, &format!("item replace entity {uuid} {name} with {item}"));
                    let held = game.slot_get(lp, &Slot::Mob(id, slot)).map(|s| s.item);
                    let case = format!("{mob} {{{nbt}}} {name} {item}");
                    assert_eq!(ran, takes, "{case}");
                    assert_eq!(
                        held.as_deref(),
                        takes
                            .then(|| format!("minecraft:{}", item.split('[').next().unwrap()))
                            .as_deref(),
                        "{case}"
                    );
                }
            });
        },
    );
}

/// A player's body and saddle (`getSlot` 105 and 106) have the same predicate,
/// with every slot usable: stone fits neither, wolf armour and a saddle fit
/// their own slot only, and an empty stack always fits.
#[test]
#[ignore = "daily"]
fn a_players_body_and_saddle_take_only_their_own_items() {
    sunrise_gameplay_common::game::in_own_process(
        concat!(
            module_path!(),
            "::a_players_body_and_saddle_take_only_their_own_items"
        )
        .split_once("::")
        .unwrap()
        .1,
        || {
            let mut resources = None;
            let mut fixture = game_with_player(&mut resources);
            let game = fixture.game_mut();
            game.with_turn(|game, lp| {
                let held = |game: &mut crate::game::ServerGame<'_>,
                            lp: &mut crate::game::server_side::ServerTurn,
                            slot| {
                    game.slot_get(lp, &Slot::Equipment(slot)).map(|s| s.item)
                };
                for (name, slot, item, takes, after) in [
                    ("armor.body", BODY, "stone", false, None),
                    ("saddle", SADDLE, "stone", false, None),
                    ("armor.body", BODY, "saddle", false, None),
                    ("saddle", SADDLE, "wolf_armor", false, None),
                    (
                        "armor.body",
                        BODY,
                        "wolf_armor",
                        true,
                        Some("minecraft:wolf_armor"),
                    ),
                    ("saddle", SADDLE, "saddle", true, Some("minecraft:saddle")),
                    // A refused stack leaves what the slot held.
                    (
                        "armor.body",
                        BODY,
                        "stone",
                        false,
                        Some("minecraft:wolf_armor"),
                    ),
                    ("armor.body", BODY, "air", true, None),
                ] {
                    let ran =
                        game.run_command(lp, &format!("item replace entity @s {name} with {item}"));
                    let case = format!("{name} {item}");
                    assert_eq!(ran, takes, "{case}");
                    assert_eq!(held(&mut *game, lp, slot).as_deref(), after, "{case}");
                }
            });
        },
    );
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
