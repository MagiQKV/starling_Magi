use crate::game::cauldron_interactions::tests::{
    POS, Seen, TestMod, events, fixture, fixture_mods_client, setup_common, unchanged,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases;
use sunrise_gameplay_common::game::Hit;
use sunrise_items::items::ItemStack;
use sunrise_sim::cauldron::Outcome;

#[test]
#[ignore = "daily"]
fn cauldron_client_skips_custom_prediction() {
    if run_fresh_cases(
        "cut_layout::game::client_side::cauldron_interactions_client::tests::cauldron_client_skips_custom_prediction",
        "SUNRISE_CAULDRON_CASE",
        &["run"],
    ) {
        return;
    }
    let seen = Arc::new(Seen::default());
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "test",
        Box::new(TestMod {
            seen: seen.clone(),
            dye: false,
        }),
    )]
    .into();
    fixture_mods_client(mods, |game| {
        game.with_here(|game, lp| {
            let _server =
            sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(
                game, lp,
            );
            setup_common(game, lp, "minecraft:cauldron", None, "test:syrup_bottle", 2);
            game.client.audio.0.capture = Some(Vec::new());
            let held = lp.common.pl.inventory[0].clone();
            let (outcome, proposed) = game.client_cauldron_prediction(lp, POS, held.as_ref());
            assert_eq!(outcome, Outcome::Pass);
            assert!(proposed.changes.is_empty());
            assert!(proposed.sounds.is_empty());
            assert_eq!(seen.calls.load(Ordering::SeqCst), 0);
            assert_eq!(game.cauldron_outcome(lp, POS, held.as_ref()), Outcome::Pass);
            assert_eq!(seen.calls.load(Ordering::SeqCst), 0);
            let hit = Hit {
                pos: POS,
                face: [0, 1, 0],
                point: [0.5, 65.0, 0.5],
                inside: false,
            };
            assert!(
                game.remote_cauldron_reacts(lp, &hit, held.as_ref())
                    .is_none()
            );
            assert_eq!(seen.calls.load(Ordering::SeqCst), 0);
            assert_eq!(seen.actor.load(Ordering::SeqCst), 0);
            unchanged(game, lp, &seen);
            assert_eq!(game.client.audio.0.capture.as_ref().unwrap().len(), 0);
            assert_eq!(events(), 0);
            setup_common(
                game,
                lp,
                "minecraft:cauldron",
                None,
                "minecraft:water_bucket",
                1,
            );
            let held = lp.common.pl.inventory[0].clone();
            let (outcome, proposed) = game.client_cauldron_prediction(lp, POS, held.as_ref());
            assert_eq!(outcome, Outcome::Success);
            assert_eq!(proposed.changes.len(), 1);
            assert_eq!(seen.calls.load(Ordering::SeqCst), 0);
        });
    });
}

#[test]
#[ignore = "daily"]
fn cauldron_outer_abort_discards_effects_and_drops() {
    if run_fresh_cases(
        "cut_layout::game::client_side::cauldron_interactions_client::tests::cauldron_outer_abort_discards_effects_and_drops",
        "SUNRISE_CAULDRON_CASE",
        &["run"],
    ) {
        return;
    }
    fixture(false, |game, seen| {
        game.with_turn(|game, lp| {
            sunrise_gameplay::game::server_side::native_item_places::tests::open_to_lan(game, lp);
            for slot in lp.common.pl.inventory.iter_mut().skip(1) {
                *slot = Some(ItemStack::new("minecraft:stone", 64));
            }
            game.storage_scope(lp, |game, lp, _| {
                assert_eq!(game.use_on_cauldron(lp, POS).unwrap(), Outcome::Success);
                assert_eq!(events(), 0);
                assert!(game.server.pending_native_sounds.is_empty());
                assert!(game.server.pending_sounds.is_empty());
                ((), false)
            });
            unchanged(game, lp, seen);
            assert_eq!(events(), 0);
            assert!(game.server.pending_native_sounds.is_empty());
            assert!(game.server.pending_sounds.is_empty());
        });
    });
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
