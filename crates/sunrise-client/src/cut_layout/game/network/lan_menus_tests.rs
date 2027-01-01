//! A guest's menu owners ride on its player record through turns and host lifts; fixtures need prepared resources.
use std::panic::{AssertUnwindSafe, catch_unwind};
use sunrise_gameplay::game::native_guest_turn_tests::with_guests;
use sunrise_sim::menu::{Kind, Menu};
use {
    sunrise_gameplay::game::server_side::decision_engine_server::ServerDecisionTarget,
    sunrise_gameplay_common::game::transactions::decision::Admission,
};

/// Give guest `conn` an inventory menu carrying `count` sticks on its cursor, and some play
/// state, as a guest who has clicked in their inventory has.
fn open_inventory(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    conn: u32,
    count: u32,
) {
    let mut menu = Box::new(Menu::new(Kind::Inventory));
    menu.carried = Some(sunrise_items::items::ItemStack::new(
        "minecraft:stick",
        count,
    ));
    *game.guest_menus_mut(lp, conn).unwrap().crafting.inventory = Some(menu);
    let host = game.server.lan.as_mut().unwrap();
    game.server
        .players
        .by_conn_mut(host, conn)
        .unwrap()
        .server
        .chat_spam = 5;
}

fn carried(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    conn: u32,
) -> Option<u32> {
    let menu = game.guest_menus(lp, conn)?.crafting.inventory.as_ref()?;
    menu.carried.as_ref().map(|stack| stack.count)
}

#[test]
#[ignore = "daily"]
fn menu_owners_stay_reachable_through_nested_guest_turns() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            open_inventory(game, lp, 12, 3);
            open_inventory(game, lp, 13, 7);
            let outside = ServerDecisionTarget::admit(game, lp, 12).unwrap();
            assert!(
                game.server
                    .players
                    .contains_conn(game.server.lan.as_ref().unwrap(), 12)
            );

            let inside = game
                .as_player(lp, 12, |game, lp| {
                    // The turn lifted the guest's play state, as before...
                    assert!(
                        !game
                            .server
                            .players
                            .contains_conn(game.server.lan.as_ref().unwrap(), 12)
                    );
                    // ...but not the menu: the owner is found, with the same identity, and its
                    // content is the guest's own.
                    let found = ServerDecisionTarget::admit(game, lp, 12).unwrap();
                    assert_eq!(carried(game, lp, 12), Some(3));
                    // A nested turn of another guest sees both guests' owners.
                    let nested = game.as_player(lp, 13, |game, lp| {
                        assert!(
                            !game
                                .server
                                .players
                                .contains_conn(game.server.lan.as_ref().unwrap(), 13)
                        );
                        assert!(ServerDecisionTarget::admit(game, lp, 13).is_ok());
                        assert!(ServerDecisionTarget::admit(game, lp, 12).is_ok());
                        (carried(game, lp, 12), carried(game, lp, 13))
                    });
                    // The same guest cannot nest in their own turn.
                    assert!(game.as_player(lp, 12, |_, _lp| ()).is_none());
                    (found, nested)
                })
                .unwrap();
            assert_eq!(inside.1, Some((Some(3), Some(7))));
            // Same owner before, during and after: nothing was replaced by a placeholder.
            assert_eq!(inside.0.owner_id(), outside.owner_id());
            let after = ServerDecisionTarget::admit(game, lp, 12).unwrap();
            assert_eq!(after.owner_id(), outside.owner_id());
            // The play state came back as it was.
            assert_eq!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 12)
                    .unwrap()
                    .server
                    .chat_spam,
                5
            );
            assert_eq!(
                game.server
                    .players
                    .by_conn(game.server.lan.as_ref().unwrap(), 13)
                    .unwrap()
                    .server
                    .chat_spam,
                5
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_panicking_turn_leaves_play_state_and_menus_restored() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            open_inventory(game, lp, 12, 3);
            let before = ServerDecisionTarget::admit(game, lp, 12).unwrap();
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                game.as_player(lp, 12, |game, lp| {
                    game.guest_menus_mut(lp, 12)
                        .unwrap()
                        .crafting
                        .inventory
                        .as_mut()
                        .unwrap()
                        .carried = None;
                    panic!("a listener panicked in the guest's turn");
                })
            }));
            assert!(panicked.is_err());
            let host = game.server.lan.as_ref().unwrap();
            // The swap is undone: the guest's play state is back, and the menu is as the turn left it.
            assert_eq!(
                game.server
                    .players
                    .by_conn(host, 12)
                    .unwrap()
                    .server
                    .chat_spam,
                5
            );
            assert!(!game.server.players.in_player_action());
            assert_eq!(carried(game, lp, 12), None);
            let after = ServerDecisionTarget::admit(game, lp, 12).unwrap();
            assert_eq!(after.owner_id(), before.owner_id());
            // And the next turn works.
            assert_eq!(game.as_player(lp, 12, |_, _lp| 4), Some(4));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_lifted_host_comes_back_after_a_panic_and_is_never_lifted_twice() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            open_inventory(game, lp, 12, 3);
            let guests = game.server.lan.as_ref().unwrap().hub.guests.len();
            // The game and the host are separate while lifted, and a second lift finds none.
            let seen = game
                .with_lan_lifted(
                    lp,
                    |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp, host| {
                        let nested = game.with_lan_lifted(lp, |_, _, _| ());
                        (
                            game.server.lan.is_none(),
                            nested.is_none(),
                            host.hub.guests.len(),
                        )
                    },
                )
                .unwrap();
            assert_eq!(seen, (true, true, guests));
            assert!(game.server.lan.is_some());

            let panicked = catch_unwind(AssertUnwindSafe(|| {
                game.with_lan_lifted(lp, |_, _, host| {
                    host.hub.guests.update_all(|g| g.placed = false);
                    panic!("a hook panicked in a lifted click");
                })
            }));
            assert!(panicked.is_err());
            let host = game.server.lan.as_ref().unwrap();
            assert_eq!(host.hub.guests.len(), guests);
            // What the lifted code did to the host stays done; nothing was swapped back for it.
            assert!(host.hub.guests.iter().all(|g| !g.placed));
            assert!(game.with_lan_lifted(lp, |_, _lp, _| 1).is_some());
        });
    });
}

#[test]
#[ignore = "daily"]
fn removing_a_fake_player_drops_its_menu_owners() {
    with_guests(|game| {
        game.with_turn(|game, lp| {
            let _serving = sunrise_gameplay::game::server_side::integrated::tests::install_serving(
                game, false,
            );
            game.server.next_entity = 100;
            let level = game.level(lp, lp.common.lv.dim().id()).unwrap();
            let fake = game.fake_player(lp, level, 1234, "machine").unwrap();
            let conn = game
                .server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.is_fake())
                .unwrap()
                .conn;
            open_inventory(game, lp, conn, 2);
            assert_eq!(carried(game, lp, conn), Some(2));
            // A guest of the same host, untouched by the removal.
            open_inventory(game, lp, 12, 3);
            assert!(game.player_remove_fake(fake));
            assert!(game.guest_menus(lp, conn).is_none());
            let host = game.server.lan.as_ref().unwrap();
            assert!(!game.server.players.contains_conn(host, conn));
            assert_eq!(carried(game, lp, 12), Some(3));
            assert!(matches!(
                ServerDecisionTarget::admit(game, lp, conn),
                Err(Admission::MissingHolder)
            ));
        });
    });
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
