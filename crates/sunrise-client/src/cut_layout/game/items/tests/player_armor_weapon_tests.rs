//! `CombatRules.getDamageAfterAbsorb` on a player victim: the attacker's weapon
//! thins the armour fraction (`EnchantmentHelper.modifyArmorEffectiveness`), so
//! a mob holding a Breach mace hits a player harder.
use mod_api::EntityId;
use sunrise_core::geometry::Vec3;
use sunrise_items::items::ItemStack;
use sunrise_sim::{
    mobs::Mob,
    motion::PlayerMotion,
    store::{
        base::{DEFAULT_MAX_AIR, EntityBase},
        cold::ColdBase,
    },
};

fn with_game(test: impl FnOnce(&mut sunrise_gameplay::game::ServerGame<'_>)) {
    let mut resources = None;
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(&mut resources);
    let g = fixture.game_mut();
    test(g);
}

/// A mace with `breach` levels of Breach.
fn mace(breach: u32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:mace", 1);
    if breach > 0 {
        stack.enchant("minecraft:breach", breach);
    }
    stack
}

/// What one zombie blow of 5.0 takes off a player in full diamond armour, the
/// zombie's main hand as given.
fn taken(hand: Option<ItemStack>) -> f32 {
    let mut taken = 0.0;
    with_game(|g| {
        g.with_turn(|g, lp| {
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(g.motion, Vec3::new(0.5, 64.0, 0.5)));
            lp.common.pl.player.as_mut().unwrap().entity_id = 77;
            lp.common.pl.armor = [
                Some(ItemStack::new("minecraft:diamond_helmet", 1)),
                Some(ItemStack::new("minecraft:diamond_chestplate", 1)),
                Some(ItemStack::new("minecraft:diamond_leggings", 1)),
                Some(ItemStack::new("minecraft:diamond_boots", 1)),
            ];
            g.apply_equipment(lp);
            let before = lp.common.pl.player.as_ref().unwrap().health.health();
            let kind = g.res.mob_types().get("minecraft:zombie").unwrap().clone();
            let mut zombie = Mob::new(kind, 0.0);
            zombie.extra.set_main_hand_stack(hand);
            let base = EntityBase::new(
                EntityId::new(41).unwrap(),
                zombie.kind.type_key,
                [0, 0, 0, 41],
                Vec3::new(2.5, 64.0, 0.5),
                DEFAULT_MAX_AIR,
            );
            g.admit_new_mob(lp, base, ColdBase::new(), zombie);
            g.mob_hits_player(lp, 5.0, [2.5, 64.0, 0.5], "minecraft:mob_attack");
            taken = before - lp.common.pl.player.as_ref().unwrap().health.health();
        });
    });
    taken
}

/// Full diamond is armour 20 and toughness 8, so a 5.0 blow keeps
/// `clamp(20 - 5 / (2 + 8/4), 4, 20)` = 18.75 of the 25 points, 0.75 of the
/// damage: 1.25. Breach IV's `minecraft:add` of -0.15 a level takes 0.6 off
/// that fraction, 0.15 left, so 4.25 of the 5.0. Without a weapon nothing
/// changes the fraction.
#[test]
#[ignore = "daily"]
fn a_mobs_breach_mace_thins_a_players_armour() {
    let plain = taken(Some(mace(0)));
    assert_eq!(plain, 1.25);
    let breach = taken(Some(mace(4)));
    assert_eq!(breach, 4.25);
    assert_eq!(taken(None), plain);
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
