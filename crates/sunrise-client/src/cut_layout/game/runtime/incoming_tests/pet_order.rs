//! `Wolf::mobInteract` and `Cat::mobInteract` collar-dye tag and `minecraft:dye` component tests (#6908).
#![cfg(feature = "client")]
use super::*;
use std::sync::Arc;
use sunrise_core::nbt::Tag;

pub(crate) const WOLF: u32 = 50;
pub(crate) const CAT: u32 = 51;

#[allow(unused_imports)]
pub(crate) use crate::game::client_side::core_tests_client::pet_order_tests::game;

fn entity_key(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

/// Use `stack` on the pet `id`: (sitting, collar colour, item count left).
fn use_on(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    stack: ItemStack,
) -> (bool, u8, u32) {
    lp.common.pl.inventory[0] = Some(stack);
    let target = Some(InteractTarget {
        id: id as i32,
        location: [0.0, 0.5, 0.0],
    });
    game.interact_mob(lp, target).unwrap();
    let mob = lp
        .common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap();
    let left = lp.common.pl.inventory[0].as_ref().map_or(0, |s| s.count);
    (mob.extra.sitting, mob.extra.color, left)
}

pub(crate) fn use_on_wolf(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) -> (bool, u8, u32) {
    use_on(game, lp, WOLF, ItemStack::new(item, 1))
}

#[test]
#[ignore = "daily"]
fn the_collars_own_dye_leaves_a_wolf_as_it_was() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let red = lp
            .common
            .lv
            .bodies
            .mobs
            .get(entity_key(lp, WOLF).unwrap())
            .unwrap()
            .extra
            .color;
        assert_eq!(
            sunrise_level::dyes::DYE_NAMES[usize::from(red)],
            "red",
            "a tamed wolf's collar starts red"
        );
        // The colour it already has: nothing happens, and the dye stays.
        assert_eq!(use_on_wolf(game, lp, "minecraft:red_dye"), (false, red, 1));
        // Another colour dyes the collar and is used up; the wolf keeps standing.
        let (sitting, color, left) = use_on_wolf(game, lp, "minecraft:blue_dye");
        assert!(!sitting);
        assert_eq!(sunrise_level::dyes::DYE_NAMES[usize::from(color)], "blue");
        assert_eq!(left, 0);
        // Any other item still makes the owner's wolf sit.
        assert!(use_on_wolf(game, lp, "minecraft:stick").0);
        // And the collar's own dye leaves a sitting wolf sitting.
        assert!(use_on_wolf(game, lp, "minecraft:blue_dye").0);
    });
}

#[test]
#[ignore = "daily"]
fn the_collars_read_the_stacks_dye_component_through_the_tag() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        // A `minecraft:dye` override colours the collar, consumes one item, and does not sit the pet.
        let mut override_blue = ItemStack::new("minecraft:red_dye", 2);
        override_blue
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("blue".into())));
        let (sitting, color, left) = use_on(game, lp, WOLF, override_blue.clone());
        assert!(!sitting, "a colour change never sits a wolf");
        assert_eq!(sunrise_level::dyes::DYE_NAMES[usize::from(color)], "blue");
        assert_eq!(left, 1);
        let (sitting, color, left) = use_on(game, lp, CAT, override_blue);
        assert!(!sitting, "a colour change never sits a cat");
        assert_eq!(sunrise_level::dyes::DYE_NAMES[usize::from(color)], "blue");
        assert_eq!(left, 1);

        // A removed `minecraft:dye` leaves the wolf untouched and lets the cat fall through to sit.
        let mut removed = ItemStack::new("minecraft:red_dye", 2);
        removed
            .data_mut()
            .set_other("!minecraft:dye", Some(Tag::Compound(Default::default())));
        assert_eq!(use_on(game, lp, WOLF, removed.clone()), (false, 11, 2));
        assert_eq!(use_on(game, lp, CAT, removed), (true, 11, 2));

        // A content item added to the collar-dye tag with `minecraft:dye` colours the collar.
        let mut items = game.items().clone();
        for tag in ["minecraft:wolf_collar_dyes", "minecraft:cat_collar_dyes"] {
            items
                .item_tags
                .entry(tag.into())
                .or_default()
                .insert("minecraft:stick".into());
        }
        game.server_items = Some(Arc::new(items));
        let mut tagged = ItemStack::new("minecraft:stick", 2);
        tagged
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("green".into())));
        assert_eq!(use_on(game, lp, WOLF, tagged.clone()), (false, 13, 1));
        assert_eq!(use_on(game, lp, CAT, tagged.clone()), (true, 13, 1));

        // Re-applying the current collar colour consumes nothing; wolf passes and cat toggles sit.
        assert_eq!(use_on(game, lp, WOLF, tagged.clone()), (false, 13, 2));
        assert_eq!(use_on(game, lp, CAT, tagged), (false, 13, 2));

        // An item outside the collar-dye tag only toggles sit even with a `minecraft:dye` component.
        let mut outside = ItemStack::new("minecraft:bone", 2);
        outside
            .data_mut()
            .set_other("minecraft:dye", Some(Tag::String("red".into())));
        assert_eq!(use_on(game, lp, WOLF, outside.clone()), (true, 13, 2));
        assert_eq!(use_on(game, lp, CAT, outside), (true, 13, 2));

        // A collar-dye tag hit without a differing dye skips wolf armor equip and cat healing.
        let mut items = game.items().clone();
        items
            .item_tags
            .entry("minecraft:wolf_collar_dyes".into())
            .or_default()
            .insert("minecraft:wolf_armor".into());
        items
            .item_tags
            .entry("minecraft:cat_collar_dyes".into())
            .or_default()
            .insert("minecraft:cod".into());
        game.server_items = Some(Arc::new(items));
        assert_eq!(
            use_on(game, lp, WOLF, ItemStack::new("minecraft:wolf_armor", 1)),
            (true, 13, 1),
            "a wolf collar-dye tag item without dye skips armor equip and sit toggle"
        );
        assert!(
            lp.common
                .lv
                .bodies
                .mobs
                .get(entity_key(lp, WOLF).unwrap())
                .unwrap()
                .extra
                .body_id()
                .is_none()
        );
        let cat = entity_key(lp, CAT).unwrap();
        game.with_mob_synced(lp, cat, |synced| synced.set_health(2.0))
            .expect("the cat is a mob");
        // Breeding cooldown makes `Animal.mobInteract` pass so `Cat.mobInteract` reaches sit toggle.
        lp.common.lv.bodies.mobs.get_mut(cat).unwrap().extra.age = 600;
        assert_eq!(
            use_on(game, lp, CAT, ItemStack::new("minecraft:cod", 1)),
            (false, 13, 1),
            "a cat collar-dye tag item without dye skips healing and toggles sit"
        );
        assert_eq!(
            sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, cat)
                .unwrap()
                .health(),
            2.0
        );
    });
}
