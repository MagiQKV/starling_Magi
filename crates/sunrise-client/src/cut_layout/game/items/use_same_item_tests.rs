//! `LivingEntity.updatingUsingItem` and `releaseUsingItem` go on only while the
//! hand holds the item the use began with (`ItemStack.isSameItem`), as #3211 asks.
use super::item_use::interact_vibration_tests::with_game;
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::{
    chat_common::ChatCommonGameExt1 as _, held_items::HeldItemsGameExt1 as _,
};
use sunrise_items::items::ItemStack;

const FINISH: &str = "G 10,64,-4 minecraft:item_interact_finish";

/// Eats a golden apple for `ticks` ticks, then runs `f`; returns the later vibrations.
fn eating(ticks: u32, f: impl FnOnce(&mut ServerGame<'_>, &mut ServerTurn)) -> Vec<String> {
    let lines = with_game("minecraft:golden_apple", |game| {
        game.with_turn(|game, lp| {
            lp.common.pl.creative = false;
            game.build_registries();
            game.ui.registries.permission = 4;
            game.server_set_acting_use(lp, true);
            lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:arrow", 64));
            assert!(game.start_using_item(lp));
            for _ in 0..ticks {
                game.tick_using_server(lp);
            }
            assert_eq!(lp.common.pl.using, Some((lp.common.pl.selected, ticks)));
            f(game, lp);
        });
    })
    .expect("prepared resources");
    let mut lines: Vec<_> = lines
        .into_iter()
        .filter(|l| l.contains("item_interact"))
        .collect();
    assert_eq!(lines.remove(0), "G 10,64,-4 minecraft:item_interact_start");
    lines
}

fn arrows(_game: &ServerGame<'_>, lp: &ServerTurn) -> u32 {
    lp.common.pl.inventory[9].as_ref().map_or(0, |s| s.count)
}

#[test]
#[ignore = "daily"]
fn a_bow_put_in_place_of_the_apple_stops_the_use() {
    let lines = eating(5, |game, lp| {
        *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:bow", 1));
        game.tick_using_server(lp);
        assert!(lp.common.pl.using.is_none());
        game.server_set_acting_use(lp, false);
        assert!(!game.release_using_item(lp));
        assert_eq!(arrows(game, lp), 64, "no arrow is fired");
    });
    assert_eq!(lines, [FINISH]);
}

#[test]
#[ignore = "daily"]
fn replacing_the_apple_with_air_stops_the_use() {
    let lines = eating(5, |game, lp| {
        assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with air"));
        game.tick_using_server(lp);
        assert!(lp.common.pl.using.is_none());
    });
    assert_eq!(lines, [FINISH]);
}

#[test]
#[ignore = "daily"]
fn clearing_the_apple_ends_the_use_silently() {
    let lines = eating(5, |game, lp| {
        assert!(game.run_command(lp, "clear @s minecraft:golden_apple"));
        game.tick_using_server(lp);
        assert!(lp.common.pl.using.is_none());
    });
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
#[ignore = "daily"]
fn another_apple_stack_goes_on_with_the_use() {
    eating(5, |game, lp| {
        assert!(game.run_command(
            lp,
            "item replace entity @s weapon.mainhand with golden_apple 3"
        ));
        for _ in 5..32 {
            assert!(lp.common.pl.using.is_some());
            game.tick_using_server(lp);
        }
        assert!(lp.common.pl.using.is_none());
        assert_eq!(game.held(&lp.common).map(|s| s.count), Some(2));
    });
}

#[test]
#[ignore = "daily"]
fn releasing_right_after_a_bow_replaced_the_apple_fires_nothing() {
    let lines = eating(20, |game, lp| {
        *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:bow", 1));
        game.server_set_acting_use(lp, false);
        assert!(game.release_using_item(lp));
        assert!(lp.common.pl.using.is_none());
        assert_eq!(arrows(game, lp), 64, "no arrow is fired");
    });
    assert_eq!(lines, [FINISH]);
}

#[test]
#[ignore = "daily"]
fn a_command_putting_the_apple_back_keeps_the_use() {
    let lines = eating(5, |game, lp| {
        // The apple put back before the next tick keeps the use going.
        *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:bow", 1));
        assert!(game.run_command(
            lp,
            "item replace entity @s weapon.mainhand with golden_apple"
        ));
        game.tick_using_server(lp);
        assert_eq!(lp.common.pl.using, Some((lp.common.pl.selected, 6)));
    });
    assert!(lines.is_empty(), "{lines:?}");
}
