#![cfg(test)]
//! A golden apple's `ItemPart` hears `on_stop_using`
//! (`IItemExtension.onStopUsing`) once per stop, whatever stopped the use:
//! a finish, a release or another item in the hand.
use mod_api::{Hand, Hooks, HostSide, ItemPart, OnStopUsingEvent, Registrar, RegistrationContext};
use std::sync::Mutex;
use sunrise_gameplay::game::ServerGame;
use sunrise_gameplay_common::game::{
    chat_common::ChatCommonGameExt1 as _, held_items::HeldItemsGameExt1 as _,
    player_identity::PlayerIdentityGameExt1 as _,
};
use sunrise_items::items::ItemStack;

/// What the part heard: `(on the server, entity, main hand, time left)`.
static HEARD: Mutex<Vec<(bool, Option<i32>, bool, i32)>> = Mutex::new(Vec::new());

#[derive(Clone)]
struct Apple;
#[mod_api::sunrise_part]
impl ItemPart for Apple {
    fn on_stop_using(&self, host: HostSide, event: &mut OnStopUsingEvent<'_>) {
        HEARD.lock().unwrap().push((
            matches!(host, HostSide::Server(_)),
            event.entity,
            matches!(event.hand, Hand::Main),
            event.time_left,
        ));
    }
}
struct Parts;
#[mod_api::__subscriptions]
impl Hooks for Parts {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let key = r.item_key("minecraft:golden_apple");
        r.item_part(key, Apple);
    }
}

fn heard() -> Vec<(bool, Option<i32>, bool, i32)> {
    HEARD.lock().unwrap().drain(..).collect()
}

/// Starts eating a golden apple with the part on, ticks the use five times,
/// then runs `body`.
fn eating(body: impl FnOnce(&mut ServerGame<'_>)) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("apple", Box::new(Parts))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        super::item_use::interact_vibration_tests::with_game("minecraft:golden_apple", |game| {
            game.with_turn(|game, lp| {
                lp.common.pl.creative = false;
                game.build_registries();
                game.server_set_acting_use(lp, true);
                assert!(game.start_using_item(lp));
                for _ in 0..5 {
                    game.tick_using_server(lp);
                }
                assert_eq!(lp.common.pl.using, Some((lp.common.pl.selected, 5)));
                assert!(heard().is_empty(), "a use going on isn't a stop");
            });
            body(game);
        })
        .expect("prepared resources");
    });
}

#[test]
#[ignore = "daily"]
fn a_part_hears_each_stop_of_its_items_use_once() {
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::stop_using_tests::a_part_hears_each_stop_of_its_items_use_once",
        || {
            // A finished use: 0 ticks left, heard once the apple is eaten.
            eating(|game| {
                game.with_turn(|game, lp| {
                    for _ in 0..64 {
                        if lp.common.pl.using.is_none() {
                            break;
                        }
                        game.tick_using_server(lp);
                    }
                    assert!(lp.common.pl.using.is_none());
                    assert_eq!(heard(), [(true, Some(game.own_entity_id(lp)), true, 0)]);
                });
            });
            // A release: the ticks of the use that were left.
            eating(|game| {
                game.with_turn(|game, lp| {
                    let left = lp.common.pl.use_duration - 5;
                    game.server_set_acting_use(lp, false);
                    game.tick_using_server(lp);
                    assert!(lp.common.pl.using.is_none());
                    assert_eq!(heard(), [(true, Some(game.own_entity_id(lp)), true, left)]);
                    assert_eq!(game.held(&lp.common).map(|s| s.count), Some(1), "not eaten");
                });
            });
            // Another item in the hand: the apple's use stops, and the apple's part hears it.
            eating(|game| {
                game.with_turn(|game, lp| {
                    let left = lp.common.pl.use_duration - 5;
                    *game.held_mut(&mut lp.common) = Some(ItemStack::new("minecraft:bow", 1));
                    game.tick_using_server(lp);
                    assert!(lp.common.pl.using.is_none());
                    assert_eq!(heard(), [(true, Some(game.own_entity_id(lp)), true, left)]);
                    // Nothing left to stop: no second stop.
                    game.tick_using_server(lp);
                    assert!(heard().is_empty());
                });
            });
        },
    );
}

/// A server's client finishing a golden apple (`handleEntityEvent(9)`) whose slot no longer
/// holds it once `living_entity_use_item_finish` returns (a listener put another stack there):
/// the listener's stack stays, and `stopUsingItem` still ends the use, so the part hears
/// `on_stop_using` once (`LivingEntity.completeUsingItem`).
#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn a_replaced_finish_still_stops_the_use() {
    use sunrise_core::geometry::Vec3;
    use sunrise_gameplay_common::game::Screen;
    use sunrise_gameplay_common::game::tables::GameItems as _;
    use sunrise_protocol::connection::Pipe;
    use sunrise_sim::motion::PlayerMotion;
    sunrise_gameplay_common::game::in_own_process(
        "cut_layout::game::server_side::stop_using_tests::a_replaced_finish_still_stops_the_use",
        || {
            let mods: mod_api::Mods = vec![mod_api::ModEntry::new("apple", Box::new(Parts))].into();
            mod_platform::testing::with_mods(mods.clone(), || {
                sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
                sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(
                    |game| {
                        game.with_here(|game, lp| {
                            let (local, _peer) = Pipe::pair();
                            game.connect_local(lp, local, "StopUsingTest").unwrap();
                            let remote = game.client.remote.as_mut().unwrap();
                            remote.logged_in = true;
                            remote.entity_id = 71;
                            remote.profile = 0x0000_0001_0000_0002_0000_0003_0000_0004;
                            let mut player =
                                PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5));
                            player.entity_id = 71;
                            lp.common.pl.player.set_live(player);
                            game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
                            lp.common.pl.selected = 0;
                            game.client.screen = Screen::Playing;
                            heard();
                            let apple = ItemStack::new("minecraft:golden_apple", 1);
                            let info = game.items().get(&apple.item).unwrap().clone();
                            let replacement = ItemStack::new("minecraft:bread", 3);
                            lp.common.pl.inventory[0] = Some(replacement.clone());
                            game.remote_use_item_finished(lp, 0, &apple, &info);
                            assert_eq!(
                                lp.common.pl.inventory[0].as_ref(),
                                Some(&replacement),
                                "the listener's stack stays"
                            );
                            let stops = heard();
                            assert_eq!(stops.len(), 1, "one stop: {stops:?}");
                            assert!(!stops[0].0, "heard on the client");
                            assert_eq!(stops[0].3, 0, "a finished use has no time left");
                        });
                    },
                );
            });
        },
    );
}
