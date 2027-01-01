//! `is_piglin_currency` answered by item Parts on vanilla items. A "coin", an emerald carrying a
//! `minecraft:custom_data` component, is currency and a plain emerald isn't, so the part's
//! answer depends on the stack's components: the coin must reach the off hand and the end of the
//! admiring whole, as vanilla's `holdInOffhand(stack.split(1))` keeps it. A gold ingot is refused
//! as currency: no longer taken from the hand, and once picked up from the ground (it stays
//! `#piglin_loved`) admired and kept instead of bartered. Expected values follow vanilla's
//! `PiglinAi` flow by hand; the world is ticked for real. `admireGoldItem` sets `ADMIRING_ITEM`
//! for `ADMIRE_DURATION` (119) ticks: `MemorySlot.tick` counts it down in the next 119 brain
//! ticks, and clears it in the 120th, whose `StopHoldingItemIfNoLongerAdmiring` barters.
#![cfg(feature = "client")]
use mod_api::{
    EntityId, Hooks, Host, IsPiglinCurrencyEvent, ItemPart, Registrar, RegistrationContext,
};
use std::sync::Arc;
use sunrise_core::nbt::{Compound, JavaString, Tag};
use sunrise_core::position::ChunkPos;
use sunrise_items::items::ItemStack;
use sunrise_sim::first_person_sim::Hand;
use sunrise_sim::mobs::{Mob, Species, piglin};
use sunrise_sim::store::key::EntityKey;
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood,
    sunrise_gameplay::game::native_entity_refs::tests::with_game,
};

/// An emerald is currency when it carries `minecraft:custom_data`.
#[derive(Clone)]
struct Coin;

#[mod_api::sunrise_part]
impl ItemPart for Coin {
    fn is_piglin_currency(&self, _: &dyn Host, event: &mut IsPiglinCurrencyEvent<'_>) {
        event.currency = event.stack.components().is_some_and(|c| {
            c.as_nbt()
                .contains_key(&JavaString::from("minecraft:custom_data"))
        });
    }
}

/// A gold ingot is not currency.
#[derive(Clone)]
struct NotCurrency;

#[mod_api::sunrise_part]
impl ItemPart for NotCurrency {
    fn is_piglin_currency(&self, _: &dyn Host, event: &mut IsPiglinCurrencyEvent<'_>) {
        event.currency = false;
    }
}

struct CurrencyMod;

#[mod_api::__subscriptions]
impl Hooks for CurrencyMod {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let emerald = r.item_key("minecraft:emerald");
        r.item_part(emerald, Coin);
        let gold = r.item_key("minecraft:gold_ingot");
        r.item_part(gold, NotCurrency);
    }
}

const EMERALD: &str = "minecraft:emerald";
const GOLD_INGOT: &str = "minecraft:gold_ingot";
const GOLDEN_SWORD: &str = "minecraft:golden_sword";

/// `count` emeralds carrying `minecraft:custom_data={coin:1b}`.
fn coins(count: u32) -> ItemStack {
    sunrise_items::item_data::parse_stack(&format!(
        r#"{{id:"minecraft:emerald",count:{count},components:{{"minecraft:custom_data":{{coin:1b}}}}}}"#
    ))
    .unwrap()
    .unwrap()
}

/// The `minecraft:custom_data` the coins carry.
fn coin_data() -> Compound {
    Compound::from([(JavaString::from("coin"), Tag::Byte(1))])
}

/// A serving level, frozen and stepped by hand, with a stone floor at y 99 and survival rules.
fn field(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) {
    game.options.dedicated = Some(Vec::new());
    game.build_registries();
    game.set_allow_commands(true);
    lp.common
        .lv
        .world
        .chunks
        .insert((0, 0), Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)));
    lp.common
        .lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    prepare_entity_ticking_neighborhood(game, lp, ChunkPos::new(0, 0));
    for command in [
        "tick freeze",
        "forceload add -32 -32 31 31",
        "fill -31 99 -31 31 99 31 stone",
    ] {
        assert!(game.run_command(lp, command), "{command}");
    }
    lp.common.pl.creative = false;
}

fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: usize,
) {
    for _ in 0..ticks {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
}

/// An adult (or `baby`) piglin at `(x, 100, z)` that never zombifies, holding `main` in its main
/// hand; its id.
fn add_piglin(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: f64,
    z: f64,
    main: Option<&str>,
    baby: bool,
) -> u32 {
    let before: Vec<EntityKey> = lp.common.lv.bodies.mobs.iter().map(|(k, _)| k).collect();
    let baby = if baby { ",IsBaby:1b" } else { "" };
    let command = format!(
        "summon minecraft:piglin {x} 100 {z} {{PersistenceRequired:1b,IsImmuneToZombification:1b{baby}}}"
    );
    assert!(game.run_command(lp, &command), "{command}");
    let key = lp
        .common
        .lv
        .bodies
        .mobs
        .iter()
        .map(|(k, _)| k)
        .find(|k| {
            !before.contains(k)
                && lp.common.lv.bodies.mobs.get(*k).unwrap().species() == Species::Piglin
        })
        .unwrap();
    // `finalizeSpawn` may arm it: the test chooses what it holds.
    lp.common
        .lv
        .bodies
        .mobs
        .get_mut(key)
        .unwrap()
        .extra
        .set_main_hand(main.map(Into::into));
    lp.common.lv.store.base(key).unwrap().id.get()
}

/// The live entity `id` names in this level.
fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common.lv.store.by_id(EntityId::new(id)?)?.entity_key()
}

fn mob<'a>(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &'a sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> &'a Mob {
    lp.common
        .lv
        .bodies
        .mobs
        .get(entity_key(lp, id).unwrap())
        .unwrap()
}

/// Right click on the piglin `id` holding `held`; whether the click was taken.
fn click(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    held: ItemStack,
) -> bool {
    lp.common.pl.inventory[lp.common.pl.selected] = Some(held);
    game.interact_mob(
        lp,
        Some(sunrise_gameplay_common::game::InteractTarget {
            id: id as i32,
            location: [0.0; 3],
        }),
    )
    .unwrap()
}

/// A player's hit stops the admiring: `ai::after_hurt` and `piglin_hurt` both stop it, and the
/// game applies what they raised with the next tick's events.
fn hit(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) {
    let key = entity_key(lp, id).unwrap();
    let base = lp.common.lv.store.base(key).unwrap();
    let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
    piglin::stop_admiring(m, base);
    piglin::stop_admiring(m, base);
    step(game, lp, 1);
}

/// Drop one `stack` right beside the piglin `id`, ready to be picked up, and tick once.
fn drop_beside(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    stack: ItemStack,
) {
    let at = lp
        .common
        .lv
        .store
        .base(entity_key(lp, id).unwrap())
        .unwrap()
        .position();
    game.spawn_item(lp, stack, [at.x + 0.5, at.y, at.z], [0.0; 3], 0);
    step(game, lp, 1);
}

fn stored(m: &Mob, item: &str) -> u32 {
    m.extra
        .inventory
        .iter()
        .filter(|s| &*s.item == item)
        .map(|s| s.count)
        .sum()
}

fn off_hand(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
) -> Option<ItemStack> {
    sunrise_sim::mobs::finalize::item_stack(mob(game, lp, id), sunrise_sim::mobs::finalize::OFFHAND)
}

/// Thrown barter items (no other items are on the ground in these tests).
fn thrown(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> usize {
    lp.common.lv.bodies.items.len()
}

#[test]
#[ignore = "daily"]
fn a_part_makes_a_coin_currency_and_refuses_the_gold_ingot() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_is_piglin_currency_tests::a_part_makes_a_coin_currency_and_refuses_the_gold_ingot",
        a_part_makes_a_coin_currency_and_refuses_the_gold_ingot_isolated,
    );
}

fn a_part_makes_a_coin_currency_and_refuses_the_gold_ingot_isolated() {
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("currency", Box::new(CurrencyMod))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                field(game, lp);

                // A plain emerald isn't currency: the click passes and the player keeps 3.
                let p = add_piglin(game, lp, -24.5, -24.5, None, false);
                assert!(!click(game, lp, p, ItemStack::new(EMERALD, 3)));
                assert_eq!(
                    lp.common.pl.inventory[lp.common.pl.selected]
                        .as_ref()
                        .unwrap()
                        .count,
                    3
                );
                assert_eq!(off_hand(game, lp, p), None);

                // Hand-over of a coin: the click is taken, one coin, data and all, leaves the hand for
                // the off hand. It is admired for 119 ticks, then bartered in the 120th: gone,
                // barter thrown.
                assert!(click(game, lp, p, coins(3)));
                let held = lp.common.pl.inventory[lp.common.pl.selected]
                    .as_ref()
                    .unwrap();
                assert_eq!((&*held.item, held.count), (EMERALD, 2));
                let admired = off_hand(game, lp, p).unwrap();
                assert_eq!((&*admired.item, admired.count), (EMERALD, 1));
                assert_eq!(admired.custom_data(), Some(&coin_data()));
                step(game, lp, 119);
                assert_eq!(
                    off_hand(game, lp, p).map(|s| s.custom_data().cloned()),
                    Some(Some(coin_data()))
                );
                assert_eq!(thrown(game, lp), 0);
                step(game, lp, 1);
                assert_eq!(off_hand(game, lp, p), None);
                assert_eq!(mob(game, lp, p).extra.main_hand_id(), None);
                assert_eq!(stored(mob(game, lp, p), EMERALD), 0);
                assert!(
                    thrown(game, lp) > 0,
                    "the barter is thrown at the 120th tick"
                );
                lp.common.lv.bodies.items = Default::default();

                // A hit: an adult admiring a coin loses it, nothing thrown or stored. Were the coin
                // asked about without its data, it would be kept instead.
                let p = add_piglin(game, lp, 24.5, -24.5, None, false);
                assert!(click(game, lp, p, coins(1)));
                hit(game, lp, p);
                assert_eq!(off_hand(game, lp, p), None);
                assert_eq!(mob(game, lp, p).extra.main_hand_id(), None);
                assert_eq!(stored(mob(game, lp, p), EMERALD), 0);
                assert_eq!(thrown(game, lp), 0);

                // Refusing gold: a piglin with a golden sword doesn't take the ingot from the hand.
                let p = add_piglin(game, lp, 24.5, 24.5, Some(GOLDEN_SWORD), false);
                assert!(!click(game, lp, p, ItemStack::new(GOLD_INGOT, 1)));
                assert_eq!(
                    lp.common.pl.inventory[lp.common.pl.selected]
                        .as_ref()
                        .unwrap()
                        .count,
                    1
                );
                assert_eq!(off_hand(game, lp, p), None);
                // A dropped ingot is still picked up and admired (`#piglin_loved`), then kept: the
                // sword stays in the main hand, the ingot goes to the inventory, nothing bartered.
                drop_beside(game, lp, p, ItemStack::new(GOLD_INGOT, 1));
                assert_eq!(
                    off_hand(game, lp, p).map(|s| s.item),
                    Some(GOLD_INGOT.into())
                );
                step(game, lp, 120);
                assert_eq!(off_hand(game, lp, p), None);
                assert_eq!(mob(game, lp, p).extra.main_hand_id(), Some(GOLDEN_SWORD));
                assert_eq!(stored(mob(game, lp, p), GOLD_INGOT), 1);
                assert_eq!(thrown(game, lp), 0, "no barter");

                // Ground currency needs `#piglin_loved`: a coin is picked up without admiring, and
                // a wanted sword isn't replaced by it, so it goes to the inventory, data and all.
                let p = add_piglin(game, lp, 0.5, 24.5, Some(GOLDEN_SWORD), false);
                drop_beside(game, lp, p, coins(1));
                assert_eq!(off_hand(game, lp, p), None);
                assert_eq!(mob(game, lp, p).extra.main_hand_id(), Some(GOLDEN_SWORD));
                let kept = &mob(game, lp, p).extra.inventory;
                assert_eq!(kept.len(), 1);
                assert_eq!((&*kept[0].item, kept[0].count), (EMERALD, 1));
                assert_eq!(kept[0].custom_data(), Some(&coin_data()));
                assert_eq!(thrown(game, lp), 0);
            });
        });
        // The client's prediction: an adult that isn't admiring takes the coin, not a plain
        // emerald; a baby takes neither.
        with_client_game(|client| {
            client.with_here(|client, lp| {
                let kind = client
                    .res
                    .mob_types()
                    .get("minecraft:piglin")
                    .unwrap()
                    .clone();
                let at = sunrise_core::geometry::Vec3::ZERO;
                let adult = Mob::new(kind.clone(), 0.0);
                let mut baby = Mob::new(kind.clone(), 0.0);
                baby.extra.age = -24000;
                let adult_key = client.admit_object_replica(
                    lp,
                    101,
                    kind.type_key,
                    at,
                    [0.0; 2],
                    adult.bounds_at(at),
                );
                lp.common.lv.bodies.mobs.insert(adult_key, adult);
                let baby_key = client.admit_object_replica(
                    lp,
                    102,
                    kind.type_key,
                    at,
                    [0.0; 2],
                    baby.bounds_at(at),
                );
                lp.common.lv.bodies.mobs.insert(baby_key, baby);
                lp.common.pl.inventory[lp.common.pl.selected] = Some(coins(1));
                assert!(client.remote_mob_would_take(lp, adult_key, Hand::Main));
                assert!(!client.remote_mob_would_take(lp, baby_key, Hand::Main));
                lp.common.pl.inventory[lp.common.pl.selected] = Some(ItemStack::new(EMERALD, 1));
                assert!(!client.remote_mob_would_take(lp, adult_key, Hand::Main));
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn without_parts_only_the_gold_ingot_is_currency() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_is_piglin_currency_tests::without_parts_only_the_gold_ingot_is_currency",
        without_parts_only_the_gold_ingot_is_currency_isolated,
    );
}

fn without_parts_only_the_gold_ingot_is_currency_isolated() {
    with_game(|game| {
        game.with_turn(|game, lp| {
        field(game, lp);
        // A coin is just an emerald: the click passes and the player keeps 3.
        let p = add_piglin(game, lp, -24.5, -24.5, None, false);
        assert!(!click(game, lp, p, coins(3)));
        assert_eq!(
            lp.common.pl.inventory[lp.common.pl.selected]
                .as_ref()
                .unwrap()
                .count,
            3
        );
        assert_eq!(off_hand(game, lp, p), None);

        // A gold ingot is taken, and lost to a hit: an adult keeps nothing.
        let p = add_piglin(game, lp, 24.5, -24.5, None, false);
        assert!(click(game, lp, p, ItemStack::new(GOLD_INGOT, 1)));
        assert_eq!(lp.common.pl.inventory[lp.common.pl.selected], None);
        hit(game, lp, p);
        assert_eq!(off_hand(game, lp, p), None);
        assert_eq!(mob(game, lp, p).extra.main_hand_id(), None);
        assert_eq!(stored(mob(game, lp, p), GOLD_INGOT), 0);
        assert_eq!(thrown(game, lp), 0);

        // An admired golden sword picked up from the ground keeps its components, and a hit
        // that stops the admiring puts that same sword in the empty main hand.
        let p = add_piglin(game, lp, -24.5, 24.5, None, false);
        let blade = sunrise_items::item_data::parse_stack(
            r#"{id:"minecraft:golden_sword",count:1,components:{"minecraft:custom_data":{coin:1b}}}"#,
        )
        .unwrap()
        .unwrap();
        drop_beside(game, lp, p, blade);
        let admired = off_hand(game, lp, p).unwrap();
        assert_eq!(&*admired.item, GOLDEN_SWORD);
        assert_eq!(admired.custom_data(), Some(&coin_data()));
        hit(game, lp, p);
        assert_eq!(off_hand(game, lp, p), None);
        let main = sunrise_sim::mobs::finalize::item_stack(mob(game, lp, p), 0).unwrap();
        assert_eq!(&*main.item, GOLDEN_SWORD);
        assert_eq!(main.custom_data(), Some(&coin_data()));
        assert_eq!(thrown(game, lp), 0);

        // A baby admiring a picked-up ingot keeps it when hit (`stopHoldingOffHandItem`'s
        // baby branch): it holds it in its main hand.
        let p = add_piglin(game, lp, 24.5, 24.5, None, true);
        drop_beside(game, lp, p, ItemStack::new(GOLD_INGOT, 1));
        assert_eq!(off_hand(game, lp, p).map(|s| s.item), Some(GOLD_INGOT.into()));
        hit(game, lp, p);
        assert_eq!(off_hand(game, lp, p), None);
        assert_eq!(mob(game, lp, p).extra.main_hand_id(), Some(GOLD_INGOT));
    });
    });
    with_client_game(|client| {
        client.with_here(|client, lp| {
            let kind = client
                .res
                .mob_types()
                .get("minecraft:piglin")
                .unwrap()
                .clone();
            let at = sunrise_core::geometry::Vec3::ZERO;
            let mob = Mob::new(kind.clone(), 0.0);
            let key = client.admit_object_replica(
                lp,
                101,
                kind.type_key,
                at,
                [0.0; 2],
                mob.bounds_at(at),
            );
            lp.common.lv.bodies.mobs.insert(key, mob);
            lp.common.pl.inventory[lp.common.pl.selected] = Some(coins(1));
            assert!(!client.remote_mob_would_take(lp, key, Hand::Main));
        });
    });
}

/// A content mod whose only file adds `minecraft:emerald` to `#minecraft:piglin_loved`; the
/// resource root it merges into the prepared resources.
fn loved_emerald_root(scratch: &std::path::Path) -> std::path::PathBuf {
    let base = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
    let dir = scratch.join("loved");
    for (name, text) in [
        (
            "sunrise-mod.toml",
            "id = \"loved\"\nname = \"loved\"\nversion = \"1.0\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\nnamespaces = []\n",
        ),
        (
            "data/minecraft/tags/item/piglin_loved.json",
            r#"{"values": ["minecraft:emerald"]}"#,
        ),
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let package = sunrise_mod_package::Package::read(&dir).unwrap();
    let loved = sunrise_sim::mod_content::ContentMod {
        id: package.manifest.id.clone(),
        content: sunrise_mod_package::content::Content::read(&dir, &package.manifest).unwrap(),
        jars: Vec::new(),
    };
    let inventory =
        sunrise_mod_package::enabled::EnabledMods::new([("loved".to_owned(), mod_api::Side::Both)]);
    sunrise_sim::mod_content::resource_root(
        &base,
        std::path::Path::new(""),
        &[loved],
        &scratch.join("cache"),
        &inventory,
    )
    .unwrap()
}

#[test]
#[ignore = "daily"]
fn a_loved_coin_from_the_ground_is_admired_and_bartered() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::native_is_piglin_currency_tests::a_loved_coin_from_the_ground_is_admired_and_bartered",
        a_loved_coin_from_the_ground_is_admired_and_bartered_isolated,
    );
}

fn a_loved_coin_from_the_ground_is_admired_and_bartered_isolated() {
    let scratch = std::env::temp_dir().join(format!("sunrise-loved-coin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let root = loved_emerald_root(&scratch);
    let mods: mod_api::Mods =
        vec![mod_api::ModEntry::new("currency", Box::new(CurrencyMod))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        sunrise_gameplay::game::native_entity_refs::tests::with_game_at(root, |game| {
            game.with_turn(|game, lp| {
                field(game, lp);
                // With the emerald `#piglin_loved` through the content mod's tag file, a coin from
                // the ground is admired, data and all, for 119 ticks and bartered in the 120th; the wanted
                // sword stays in the main hand.
                let p = add_piglin(game, lp, 0.5, 0.5, Some(GOLDEN_SWORD), false);
                drop_beside(game, lp, p, coins(1));
                let admired = off_hand(game, lp, p).unwrap();
                assert_eq!((&*admired.item, admired.count), (EMERALD, 1));
                assert_eq!(admired.custom_data(), Some(&coin_data()));
                step(game, lp, 119);
                assert!(off_hand(game, lp, p).is_some());
                step(game, lp, 1);
                assert_eq!(off_hand(game, lp, p), None);
                assert_eq!(mob(game, lp, p).extra.main_hand_id(), Some(GOLDEN_SWORD));
                assert_eq!(stored(mob(game, lp, p), EMERALD), 0);
                assert!(thrown(game, lp) > 0, "the barter is thrown");
            });
        });
    });
    let _ = std::fs::remove_dir_all(&scratch);
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
