//! `BowItem.releaseUsing` through `ProjectileWeaponItem.draw` and `shoot`: the
//! bow's enchantment components decide the arrows it fires, and the ammunition
//! is whatever `#minecraft:arrows` lists.
use sunrise_items::items::ItemStack;

#[cfg(feature = "client")]
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::use_hand_client::bow_enchantment_tests::game_with_player;

/// The horizontal heading `p` was shot with, in degrees:
/// `Projectile.shootFromRotation` sends it along `(-sin(yaw), ..., cos(yaw))`.
#[cfg(feature = "client")]
pub(crate) fn heading(base: &sunrise_sim::store::base::EntityBase) -> f32 {
    (-base.velocity.x as f32)
        .atan2(base.velocity.z as f32)
        .to_degrees()
}

#[cfg(feature = "client")]
fn projectile_keys(
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> Vec<sunrise_sim::store::key::EntityKey> {
    lp.common
        .lv
        .bodies
        .projectiles
        .iter()
        .map(|(key, _)| key)
        .collect()
}

/// The projectiles admitted since `before`, in the order they were shot.
#[cfg(feature = "client")]
fn shot_since<'a>(
    lp: &'a sunrise_gameplay::game::server_side::ServerTurn,
    before: &[sunrise_sim::store::key::EntityKey],
) -> Vec<(
    &'a sunrise_sim::store::base::EntityBase,
    &'a sunrise_sim::projectiles::Projectile,
)> {
    let mut shot: Vec<_> = lp
        .common
        .lv
        .bodies
        .projectiles
        .iter()
        .filter(|(key, _)| !before.contains(key))
        .map(|(key, p)| (lp.common.lv.store.base(key).unwrap(), p))
        .collect();
    shot.sort_by_key(|(base, _)| base.id.get());
    shot
}

/// `AbstractArrow`'s constructor asks the weapon for its piercing count
/// (`EnchantmentHelper.getPiercingCount`): a bow with Piercing 4 shoots arrows
/// that pass through four entities. Before, only a crossbow's arrows carried
/// a pierce level, so a piercing bow's arrow stopped at the first mob.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_piercing_bow_shoots_arrows_that_pierce_their_level() {
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&mut resources, &root);
    let mut bow = ItemStack::new("minecraft:bow", 1);
    bow.enchant("minecraft:piercing", 4);
    game.with_turn(|game, lp| {
        *game.held_mut(&mut lp.common) = Some(bow);
        let bow = game.held(&lp.common).unwrap().clone();
        let before = projectile_keys(lp);
        game.release_bow(lp, &bow, 20);
        let pierce: Vec<u8> = shot_since(lp, &before)
            .iter()
            .filter_map(|(_, p)| p.arrow.as_ref().map(|a| a.pierce))
            .collect();
        assert_eq!(pierce, vec![4]);
    });
}

/// `ProjectileWeaponItem.draw` counts the projectiles through the weapon's
/// `projectile_count` and `shoot` fans them by its `projectile_spread`:
/// Multishot's +2 arrows, 10 degrees apart, centred on the view — so 0, -10
/// and +10 degrees in the order they are shot. `useAmmo` takes one arrow and
/// marks the extra ones `INTANGIBLE_PROJECTILE`, so only the first is the
/// player's to take. Before, a multishot bow shot one arrow.
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_multishot_bow_fires_three_arrows_ten_degrees_apart() {
    use sunrise_sim::entities::arrows::Pickup;
    let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let mut resources = None;
    let mut game = game_with_player(&mut resources, &root);
    // Not creative, with a stack of arrows to draw from.
    game.with_turn(|game, lp| {
        lp.common.pl.creative = false;
        let mut bow = ItemStack::new("minecraft:bow", 1);
        bow.enchant("minecraft:multishot", 1);
        *game.held_mut(&mut lp.common) = Some(bow);
        lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:arrow", 4));
        let bow = game.held(&lp.common).unwrap().clone();
        // Looking somewhere other than the axes: the fan is centred on the view.
        lp.common.pl.yaw = 37.0;
        let before = projectile_keys(lp);
        game.release_bow(lp, &bow, 20);
        let arrows = shot_since(lp, &before);
        let headings: Vec<f32> = arrows.iter().map(|(base, _)| heading(base)).collect();
        assert_eq!(headings.len(), 3, "{headings:?}");
        // One of the four arrows is used, and only the first is the player's.
        assert_eq!(lp.common.pl.inventory[9].as_ref().map(|s| s.count), Some(3));
        let pickup: Vec<Pickup> = arrows
            .iter()
            .map(|(_, p)| p.arrow.as_ref().expect("an arrow").pickup)
            .collect();
        assert_eq!(
            pickup,
            [Pickup::Allowed, Pickup::CreativeOnly, Pickup::CreativeOnly]
        );
        // `Projectile.shoot`'s inaccuracy is up to about a degree of that fan.
        let yaw = lp.common.pl.yaw;
        for (i, want) in [0.0f32, -10.0, 10.0].into_iter().enumerate() {
            let mut off = (headings[i] - yaw + 180.0) % 360.0;
            if off < 0.0 {
                off += 360.0;
            }
            let off = off - 180.0;
            assert!(
                (off - want).abs() < 1.5,
                "arrow {i} at {off} degrees, want {want}: {headings:?}"
            );
        }
    })
}

/// `ProjectileWeaponItem.ARROW_ONLY` is `itemStack.is(ItemTags.ARROWS)`: an
/// item a data pack adds to `#minecraft:arrows` is bow and crossbow ammunition.
/// Before, `is_arrow` listed the three vanilla ids.
#[test]
fn an_item_a_pack_adds_to_the_arrows_tag_is_ammunition() {
    use sunrise_gameplay::game::crossbow::projectile_slot;
    use sunrise_gameplay::game::shield::OFFHAND_SLOT;
    use sunrise_items::items::Items;
    let tag = |values: &[&str]| {
        std::collections::HashMap::from([(
            "minecraft:arrows".to_owned(),
            values.iter().map(|v| (*v).to_owned()).collect(),
        )])
    };
    let items = Items::for_tests(tag(&["minecraft:arrow", "test:bone_arrow"]));
    let mut inventory = vec![None; 36];
    inventory[9] = Some(ItemStack::new("test:bone_arrow", 4));
    let hands = [(OFFHAND_SLOT, None), (0, None)];
    assert_eq!(
        projectile_slot("minecraft:bow", hands, &inventory, &items),
        Some(9)
    );
    // An item the tag does not list stays out of the bow.
    inventory[9] = Some(ItemStack::new("test:pebble", 4));
    assert_eq!(
        projectile_slot("minecraft:bow", hands, &inventory, &items),
        None
    );
}
