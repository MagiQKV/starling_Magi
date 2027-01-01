//! A mod presses vanilla gameplay mappings with `VanillaKeyMappingRef::set_down` and
//! `VanillaKeyMappingRef::click`. The client tick's key step acts on them with its checks
//! and sends the packets the player's own keys send.
use super::*;
use mod_api::prelude::ClientInputClientHost;
use mod_api::{
    ClientHost, InteractionKeyMappingTriggeredEvent, MappingError, VanillaKeyMappingRef,
};
use std::sync::OnceLock;
use sunrise_gameplay_common::game::Screen;

#[path = "input_burst_tests.rs"]
pub(crate) mod input_burst_tests;

/// The packets the client sends, and the hands the interaction hook hears.
pub(crate) struct Heard {
    pub(crate) packets: Arc<Mutex<Vec<String>>>,
    pub(crate) triggered: Arc<Mutex<Vec<Hand>>>,
    pub(crate) click_in_callback: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) attack_mapping: Arc<OnceLock<VanillaKeyMappingRef>>,
}
#[mod_api::__subscriptions]
impl Hooks for Heard {
    fn client_packet_send(
        &self,
        _: &dyn ClientHost,
        e: &mut mod_api::ClientPacketSendEvent<'_>,
    ) -> Flow {
        self.packets.lock().unwrap().push(e.packet.id.to_string());
        Flow::Continue
    }
    fn interaction_key_mapping_triggered(
        &self,
        host: &mut dyn ClientHost,
        e: &mut InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        self.triggered.lock().unwrap().push(e.hand);
        if self
            .click_in_callback
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            self.attack_mapping.get().unwrap().click(host).unwrap();
        }
        Flow::Continue
    }
}

/// A survival player on a server's client, playing with nothing open, the tick's first packets
/// (the held slot) sent: `test` gets the game, the packets sent since and the hands triggered.
pub(crate) fn with_pressing_game(
    test: impl FnOnce(
        &mut sunrise_client_gameplay::game::ClientGame<'_>,
        &Mutex<Vec<String>>,
        &Mutex<Vec<Hand>>,
    ),
) {
    with_callback_game(false, |game, packets, triggered, _| {
        test(game, packets, triggered);
    });
}
#[allow(unused_imports)]
pub(crate) use crate::game::client_side::remote_client::interaction_event_tests::mapping_press_tests::with_callback_game;

/// What was sent since the last call.
pub(crate) fn sent(packets: &Mutex<Vec<String>>) -> Vec<String> {
    std::mem::take(&mut *packets.lock().unwrap())
}

#[allow(unused_imports)]
pub(crate) use crate::game::server_side::remote_server::interaction_event_tests::mapping_press_tests::stone_under_the_crosshair;

/// Holding use with a bow drawn starts one use and repeats nothing while the bow is in use;
/// letting go releases it, as letting go of the key does.
#[test]
#[ignore = "daily"]
fn holding_use_draws_a_bow_once_and_letting_go_releases_it() {
    with_pressing_game(|game, packets, triggered| {
        game.with_here(|game, lp| {
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:bow", 1));
            let use_mapping = game.vanilla_key_mapping("key.use").unwrap();
            lp.common.pl.inventory[9] = Some(ItemStack::new("minecraft:arrow", 64));
            let sequence = game.client.remote.as_ref().unwrap().sequence;
            assert_eq!(
                use_mapping.set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true
                ),
                Ok(())
            );
            assert!(game.mapped_key_down("key.use"));
            assert_eq!(
                sent(packets),
                Vec::<String>::new(),
                "nothing before the tick"
            );
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:use_item"]);
            assert_eq!(game.client.remote.as_ref().unwrap().sequence - sequence, 1);
            assert!(lp.common.pl.using.is_some());
            assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);
            for _ in 0..5 {
                lp.common.pl.use_delay = 0;
                game.remote_handle_input(lp);
            }
            assert_eq!(
                sent(packets),
                Vec::<String>::new(),
                "no repeat while drawing"
            );
            assert_eq!(
                use_mapping.set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    false
                ),
                Ok(())
            );
            assert!(!game.mapped_key_down("key.use"));
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:player_action"]);
            assert!(lp.common.pl.using.is_none());
            assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);
        });
    });
}

/// A held use key uses again when `Minecraft.rightClickDelay` reads 0: each use sets it to 4,
/// and a mod's `set_right_click_delay(0)` lets the next key step use again at once. Outside a
/// client world there is no delay to read or set.
#[test]
#[ignore = "daily"]
fn a_mod_shortens_the_right_click_delay_of_a_held_use() {
    use crate::game::server_side::native_entity_refs::tests::with_client_game;

    with_client_game(|game| {
        game.with_here(|game, lp| {
            assert_eq!(
                ClientInputClientHost::right_click_delay(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                ),
                None
            );
            assert!(!ClientInputClientHost::set_right_click_delay(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0
            ));
        });
    });
    with_pressing_game(|game, packets, _| {
        game.with_here(|game, lp| {
            lp.common.pl.inventory[lp.common.pl.selected] =
                Some(ItemStack::new("minecraft:snowball", 16));
            let use_mapping = game.vanilla_key_mapping("key.use").unwrap();
            assert_eq!(
                use_mapping.set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true
                ),
                Ok(())
            );
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:use_item"]);
            assert_eq!(
                ClientInputClientHost::right_click_delay(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                ),
                Some(4)
            );
            // Held, the key waits out the delay the use set.
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), Vec::<String>::new());
            // A mod's 0 lets the held key use again on the next key step, which sets 4 again.
            assert!(ClientInputClientHost::set_right_click_delay(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0
            ));
            assert_eq!(
                ClientInputClientHost::right_click_delay(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                ),
                Some(0)
            );
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:use_item"]);
            assert_eq!(
                ClientInputClientHost::right_click_delay(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                ),
                Some(4)
            );
            // A longer delay holds the key back as well.
            assert!(ClientInputClientHost::set_right_click_delay(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                20
            ));
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), Vec::<String>::new());
            assert_eq!(
                ClientInputClientHost::right_click_delay(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                ),
                Some(20)
            );
        });
    });
}

/// A click on a block in reach starts the break with a prediction sequence, then the punch; with
/// the key not held, the same tick's `continueAttack(false)` stops it, as a tap between two ticks
/// does. Held, the break goes on, punching each tick, and the release stops it.
#[test]
#[ignore = "daily"]
fn clicking_attack_on_a_block_starts_the_break_and_punches() {
    with_pressing_game(|game, packets, triggered| {
        game.with_here(|game, lp| {
            let attack_mapping = game.vanilla_key_mapping("key.attack").unwrap();
            stone_under_the_crosshair(game, lp);
            let sequence = game.client.remote.as_ref().unwrap().sequence;
            assert_eq!(
                attack_mapping.click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                }),
                Ok(())
            );
            game.remote_handle_input(lp);
            assert_eq!(
                sent(packets),
                [
                    "minecraft:player_action",
                    "minecraft:punch",
                    "minecraft:player_action"
                ]
            );
            assert_eq!(game.client.remote.as_ref().unwrap().sequence - sequence, 1);
            assert_eq!(*triggered.lock().unwrap(), [Hand::Main]);

            let sequence = game.client.remote.as_ref().unwrap().sequence;
            assert_eq!(
                attack_mapping.set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true
                ),
                Ok(())
            );
            assert_eq!(
                attack_mapping.click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                }),
                Ok(())
            );
            game.remote_handle_input(lp);
            // The same tick's `continueAttack(true)` digs on and punches again, as a held press does.
            assert_eq!(
                sent(packets),
                [
                    "minecraft:player_action",
                    "minecraft:punch",
                    "minecraft:punch"
                ]
            );
            assert_eq!(game.client.remote.as_ref().unwrap().sequence - sequence, 1);
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:punch"], "the held key digs on");
            assert_eq!(
                attack_mapping.set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    false
                ),
                Ok(())
            );
            game.remote_handle_input(lp);
            assert_eq!(sent(packets), ["minecraft:player_action"]);
        });
    });
}

/// A screen does not poll mapping clicks, and its opening releases pending plain key clicks.
#[test]
#[ignore = "daily"]
fn a_screen_drops_the_clicks_and_holds_nothing() {
    with_pressing_game(|game, packets, triggered| {
        game.with_here(|game, lp| {
            let attack = game.vanilla_key_mapping("key.attack").unwrap();
            let pick = game.vanilla_key_mapping("key.pickItem").unwrap();
            stone_under_the_crosshair(game, lp);
            pick.click(&mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp })
                .unwrap();
            game.set_screen(lp, Screen::Inventory);
            assert_eq!(game.pending_mapping_clicks("key.pickItem"), 0);
            pick.click(&mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp })
                .unwrap();
            attack
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            game.remote_handle_input(lp);
            assert!(sent(packets).is_empty());
            assert!(triggered.lock().unwrap().is_empty());
            assert_eq!(game.pending_mapping_clicks("key.pickItem"), 1);
            assert_eq!(
                attack.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(true)
            );
        });
    });
}

/// A resolved hotbar mapping selects its own slot on the next tick even after rebinding.
/// Unknown names refuse resolution, every resolved vanilla mapping accepts `is_down`, `set_down`
/// and `click` under `ClientSetup` access (with or without a world), and unavailable phases
/// refuse without acting.
#[test]
#[ignore = "daily"]
fn the_host_presses_by_name_and_refuses_the_others() {
    with_pressing_game(|game, packets, _| {
        game.with_here(|game, lp| {
            let hotbar = ClientInputClientHost::vanilla_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.hotbar.3",
            )
            .unwrap();
            game.client
                .settings
                .keys
                .set("key.hotbar.3", "key.keyboard.4");
            assert_eq!(
                hotbar.click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                }),
                Ok(())
            );
            game.remote_handle_input(lp);
            assert_eq!(lp.common.pl.selected, 2);
            assert_eq!(sent(packets), Vec::<String>::new());
            // `MultiPlayerGameMode.tick` tells the server first thing in the next tick.
            game.remote_send_carried(lp);
            assert_eq!(sent(packets), ["minecraft:set_carried_item"]);

            for key in ["nope", ""] {
                assert_eq!(
                    ClientInputClientHost::vanilla_key_mapping(
                        &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        key
                    ),
                    Err(MappingError::Unknown { key: key.into() })
                );
            }
            // Every resolved vanilla mapping supports uniform `is_down`, `set_down` and `click`.
            for key in [
                "key.screenshot",
                "key.fullscreen",
                "key.chat",
                "key.spectatorHotbar",
                "key.pickItem",
            ] {
                let mapping = game.vanilla_key_mapping(key).unwrap();
                assert_eq!(
                    mapping.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(false)
                );
                assert_eq!(
                    mapping.set_down(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        true
                    ),
                    Ok(())
                );
                assert_eq!(
                    mapping.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(true)
                );
                assert_eq!(
                    mapping.set_down(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        false
                    ),
                    Ok(())
                );
                assert_eq!(
                    mapping.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(false)
                );
                assert_eq!(
                    mapping.click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    }),
                    Ok(())
                );
                if key == "key.chat" {
                    assert_eq!(game.client.screen, Screen::Playing);
                    game.remote_handle_input(lp);
                    assert_eq!(game.client.screen, Screen::Chat);
                    game.set_screen(lp, Screen::Playing);
                }
            }

            let forward = game.vanilla_key_mapping("key.forward").unwrap();
            assert_eq!(
                forward.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(false)
            );
            assert_eq!(game.pending_mapping_clicks("key.hotbar.3"), 0);
            // An open screen suppresses polling, not changes to the logical mappings.
            lp.common.pl.player.clear();
            game.test_show_title_screen();
            assert!(game.mod_mappings_screen_open());
            let hotbar_slot = game.vanilla_mapping_slot(hotbar).unwrap();
            let before_clicks = game.client.vanilla_mappings.pending_clicks(hotbar_slot);
            {
                assert_eq!(
                    forward.set_down(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        true
                    ),
                    Ok(())
                );
                assert_eq!(
                    forward.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(true)
                );
                assert_eq!(
                    forward.set_down(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        false
                    ),
                    Ok(())
                );
                assert_eq!(
                    forward.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(false)
                );
                assert_eq!(
                    hotbar.click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    }),
                    Ok(())
                );
            }
            assert_eq!(
                game.client.vanilla_mappings.pending_clicks(hotbar_slot),
                before_clicks + 1
            );
            assert!(game.client.vanilla_mappings.consume_click(hotbar_slot));
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_callback_click_survives_until_the_next_tick() {
    with_callback_game(true, |game, _, triggered, attack| {
        game.with_here(|game, lp| {
            stone_under_the_crosshair(game, lp);
            attack
                .unwrap()
                .click(&mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp })
                .unwrap();
            game.remote_handle_input(lp);
            assert_eq!(triggered.lock().unwrap().len(), 1);
            // The callback's second click is not processed recursively in this tick.
            game.remote_handle_input(lp);
            assert_eq!(triggered.lock().unwrap().len(), 2);
            game.remote_handle_input(lp);
            assert_eq!(triggered.lock().unwrap().len(), 2);
        });
    });
}

/// `MultiPlayerGameMode.tick` comes first in `Minecraft.tick`, before the GUI ticks its
/// screens: a slot chosen since the last tick goes out ahead of what a screen sends as it
/// closes in that tick (a sign editor whose sign is gone, `AbstractSignEditScreen.removed`).
#[test]
#[ignore = "daily"]
fn the_held_slot_goes_out_before_a_closing_screens_packet() {
    with_pressing_game(|game, packets, _| {
        game.with_here(|game, lp| {
            game.open_sign_editor(lp, (0, 64, 40), true);
            sent(packets);
            lp.common.pl.selected = (lp.common.pl.selected + 1) % 9;
            game.tick_remote_level(lp).unwrap();
            let sent = sent(packets);
            let at = |id: &str| sent.iter().position(|p| p == id);
            assert!(at("minecraft:sign_update").is_some(), "{sent:?}");
            assert!(at("minecraft:set_carried_item").is_some(), "{sent:?}");
            assert!(
                at("minecraft:set_carried_item") < at("minecraft:sign_update"),
                "{sent:?}"
            );
        });
    });
}
