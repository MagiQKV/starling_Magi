//! Daily integration tests exercising `sunrise_inventory`'s Mouse Tweaks
//! (`tweaks.rs`) on a real `ClientGame` through the typed `mod_api`:
//! - server crafting result wheel push/pull, predicted take, and chest slot 0 isolation;
//! - right-drag place-one and release cancellation;
//! - left-drag gather of matching stacks while ignoring mismatched items;
//! - scroll-wheel push/pull with fractional accumulation between hotbar and main inventory.
use mod_api::{ClientHost, ScreenView};
use sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client;
use sunrise_client_gameplay::game::client_side::native_entity_refs::tests::with_client_game;
use sunrise_client_gameplay::game::{ClientGame, ClientTurn};
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::{Screen, SideGame};
use sunrise_inventory::tweaks::TweaksState;
use sunrise_items::items::ItemStack;
use sunrise_level::containers::BlockEntity;
use sunrise_sim::menu::Input;
use sunrise_sim::motion::PlayerMotion;

/// A guest on `Screen::Inventory` with one oak log in its 2x2 crafting grid and
/// the server's crafting result (four oak planks) in `remote.craft_result`.
fn with_guest_inventory(run: impl FnOnce(&mut ClientGame<'_>, &mut ClientTurn)) {
    mod_api::testing::engine_platform::with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let _server = logged_client(game, lp);
                game.client.remote.as_mut().unwrap().level_load.finish();
                game.client.title.0 = None;
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
                game.client.screen = Screen::Inventory;
                lp.common.pl.craft_size = 2;
                lp.common.pl.craft_grid[0] = Some(ItemStack::new("minecraft:oak_log", 1));
                game.client.remote.as_mut().unwrap().craft_result =
                    Some(ItemStack::new("minecraft:oak_planks", 4));
                run(game, lp);
            });
        });
    });
}

fn inventory_screen_view(menu: Option<&'static str>, slots: usize) -> ScreenView<'static> {
    ScreenView::from(mod_api::__private::built::ScreenView {
        id: "inventory",
        mod_screen: None,
        menu,
        title: None,
        rect: [0.0, 0.0, 176.0, 166.0],
        slots,
        mouse: [0.0, 0.0],
        partial_tick: 0.0,
        regions: &[],
    })
}

/// Vanilla `InventoryMenu`: menu slot 0 is the crafting result, 1..5 are the
/// 2x2 crafting grid, 5..9 are armor, 9..36 are main inventory (player 9..36),
/// 36..45 are hotbar (player 0..9), 45 is offhand.
#[test]
#[ignore = "daily"]
fn wheel_down_takes_servers_crafting_result_to_hotbar_end_and_wheel_up_ignores_result() {
    with_guest_inventory(|game, lp| {
        let menu = {
            let host = game.at_ref(lp);
            let player = <dyn ClientHost>::local_player(&host).unwrap();
            player.container_menu(&host).unwrap()
        };
        let screen = inventory_screen_view(None, 46);
        let mut tweaks = TweaksState::default();

        // Wheel up over the result slot (menu slot 0) never pulls into or out of it.
        tweaks.on_scroll(&mut game.at(lp), &screen, menu, Some(0), 1.0);
        assert_eq!(
            game.craft_result(lp),
            Some(ItemStack::new("minecraft:oak_planks", 4))
        );
        assert_eq!(
            lp.common.pl.craft_grid[0],
            Some(ItemStack::new("minecraft:oak_log", 1))
        );

        // Wheel down over the result slot takes one craft (4 planks) to the end
        // of the hotbar (player slot 8, matching InventoryMenu.quickMoveStack),
        // consumes the log, and leaves the hand empty.
        tweaks.on_scroll(&mut game.at(lp), &screen, menu, Some(0), -1.0);
        assert_eq!(
            lp.common.pl.inventory[8],
            Some(ItemStack::new("minecraft:oak_planks", 4))
        );
        assert_eq!(lp.common.pl.carried, None);
        assert_eq!(game.craft_result(lp), None);
        assert_eq!(lp.common.pl.craft_grid[0], None);
    });
}

/// Predicted take on the server's crafting result carries the planks and
/// consumes the log; opening a chest keeps slot 0 as the chest's own item.
#[test]
#[ignore = "daily"]
fn predicted_take_carries_servers_result_and_chest_first_slot_stays_chest_item() {
    with_guest_inventory(|game, lp| {
        assert!(game.slot_click(lp, 200, 0, Input::Pickup));
        assert_eq!(
            lp.common.pl.carried,
            Some(ItemStack::new("minecraft:oak_planks", 4))
        );
        assert_eq!(game.craft_result(lp), None);
        assert_eq!(
            lp.common.pl.craft_grid[0], None,
            "ResultSlot.onTake used the log"
        );

        // Only crafting menus map slot 0 to craft_result: a chest's slot 0 stays its own item.
        let cobblestone = ItemStack::new("minecraft:cobblestone", 1);
        let mut slots = vec![None; 27];
        slots[0] = Some(cobblestone.clone());
        lp.common
            .lv
            .world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(slots));
        lp.common.pl.container = Some((0, 64, 0));
        let mut first = None;
        game.menu_session(lp, |menu, _, _| {
            first = menu.slot(0).cloned();
            Some(true)
        });
        assert_eq!(first, Some(cobblestone.clone()));
        assert_eq!(game.slot_view(lp, 300), Some(cobblestone));
    });
}

/// RMB drag places one item per entered slot and cancels both press and release.
#[test]
#[ignore = "daily"]
fn right_drag_places_one_item_per_slot_and_cancels_release() {
    with_guest_inventory(|game, lp| {
        lp.common.pl.carried = Some(ItemStack::new("minecraft:stone", 5));
        let menu = {
            let host = game.at_ref(lp);
            let player = <dyn ClientHost>::local_player(&host).unwrap();
            player.container_menu(&host).unwrap()
        };
        let screen = inventory_screen_view(None, 46);
        let mut tweaks = TweaksState::default();

        // Press RMB over menu slot 9 (main inventory[9]), drag over 10 and 11, release RMB.
        assert!(tweaks.on_press(&mut game.at(lp), &screen, menu, Some(9), 1, false));
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(10), 1, false));
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(11), 1, false));
        // Re-entering an already-visited slot does not place a second item.
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(10), 1, false));
        assert!(tweaks.on_release(1));
        // Subsequent release after drag ended is not cancelled.
        assert!(!tweaks.on_release(1));

        let one_stone = Some(ItemStack::new("minecraft:stone", 1));
        assert_eq!(lp.common.pl.inventory[9], one_stone);
        assert_eq!(lp.common.pl.inventory[10], one_stone);
        assert_eq!(lp.common.pl.inventory[11], one_stone);
        assert_eq!(
            lp.common.pl.carried,
            Some(ItemStack::new("minecraft:stone", 2))
        );
    });
}

/// LMB drag while holding a stack gathers matching stacks into carried and
/// leaves mismatched items untouched.
#[test]
#[ignore = "daily"]
fn left_drag_gathers_matching_stacks_and_ignores_mismatched_items() {
    with_guest_inventory(|game, lp| {
        lp.common.pl.carried = Some(ItemStack::new("minecraft:stone", 10));
        lp.common.pl.inventory[10] = Some(ItemStack::new("minecraft:stone", 12));
        lp.common.pl.inventory[11] = Some(ItemStack::new("minecraft:dirt", 5));
        lp.common.pl.inventory[12] = Some(ItemStack::new("minecraft:stone", 8));
        let menu = {
            let host = game.at_ref(lp);
            let player = <dyn ClientHost>::local_player(&host).unwrap();
            player.container_menu(&host).unwrap()
        };
        let screen = inventory_screen_view(None, 46);
        let mut tweaks = TweaksState::default();

        // LMB press does not cancel the initial press (lets vanilla start quick-craft);
        // dragging onto matching stone slots takes over and gathers them.
        assert!(!tweaks.on_press(&mut game.at(lp), &screen, menu, Some(9), 0, false));
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(10), 0, false));
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(11), 0, false));
        assert!(tweaks.on_drag(&mut game.at(lp), &screen, menu, Some(12), 0, false));
        // Release is not cancelled for LMB takeover (vanilla's release cleanup handles it).
        assert!(!tweaks.on_release(0));

        assert_eq!(
            lp.common.pl.carried,
            Some(ItemStack::new("minecraft:stone", 30))
        );
        assert_eq!(lp.common.pl.inventory[10], None);
        assert_eq!(
            lp.common.pl.inventory[11],
            Some(ItemStack::new("minecraft:dirt", 5))
        );
        assert_eq!(lp.common.pl.inventory[12], None);
    });
}

/// Fractional wheel accumulation + push/pull move one item between main
/// inventory and hotbar with an empty hand.
#[test]
#[ignore = "daily"]
fn wheel_push_and_pull_move_one_item_between_hotbar_and_main_and_accumulate_fractions() {
    with_guest_inventory(|game, lp| {
        lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:oak_planks", 5));
        let menu = {
            let host = game.at_ref(lp);
            let player = <dyn ClientHost>::local_player(&host).unwrap();
            player.container_menu(&host).unwrap()
        };
        let screen = inventory_screen_view(None, 46);
        let mut tweaks = TweaksState::default();

        // -0.4 alone is below 1 step -> nothing moves yet.
        tweaks.on_scroll(&mut game.at(lp), &screen, menu, Some(9), -0.4);
        assert_eq!(
            lp.common.pl.inventory[9],
            Some(ItemStack::new("minecraft:oak_planks", 5))
        );
        assert_eq!(lp.common.pl.inventory[0], None);

        // Another -0.6 crosses -1.0 -> pushes 1 plank from main slot 9 to hotbar slot 0.
        tweaks.on_scroll(&mut game.at(lp), &screen, menu, Some(9), -0.6);
        assert_eq!(
            lp.common.pl.inventory[9],
            Some(ItemStack::new("minecraft:oak_planks", 4))
        );
        assert_eq!(
            lp.common.pl.inventory[0],
            Some(ItemStack::new("minecraft:oak_planks", 1))
        );
        assert_eq!(lp.common.pl.carried, None);

        // Wheel up (+1.0) over slot 9 pulls the 1 plank back from hotbar slot 0.
        tweaks.on_scroll(&mut game.at(lp), &screen, menu, Some(9), 1.0);
        assert_eq!(
            lp.common.pl.inventory[9],
            Some(ItemStack::new("minecraft:oak_planks", 5))
        );
        assert_eq!(lp.common.pl.inventory[0], None);
        assert_eq!(lp.common.pl.carried, None);
    });
}
