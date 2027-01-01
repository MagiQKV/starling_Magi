use super::*;
use crate::game::remote::interaction_event_tests::mapping_press_tests::Heard;
use crate::game::remote::interaction_event_tests::mapping_press_tests::sent;
use crate::game::remote::interaction_event_tests::mapping_press_tests::with_pressing_game;
use mod_api::VanillaKeyMappingRef;
use std::sync::{Mutex, OnceLock};
use sunrise_gameplay_common::game::Screen;

#[path = "input_burst_tests_client.rs"]
pub(crate) mod input_burst_tests;

#[test]
#[ignore = "daily"]
fn a_mod_releases_the_toolbar_mapping_while_its_physical_key_stays_down() {
    with_pressing_game(|game, _, _| {
        game.with_here(|game, lp| {
            use winit::keyboard::KeyCode;
            let mapping = game
                .vanilla_key_mapping("key.saveToolbarActivator")
                .unwrap();
            game.client.physical_keys.insert(KeyCode::KeyC);
            game.mapped_key_event(lp, KeyCode::KeyC, true, false)
                .unwrap();
            assert!(game.mapped_key_down("key.saveToolbarActivator"));
            mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    false,
                )
                .unwrap();
            assert_eq!(
                mapping.physical_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(true)
            );
            assert_eq!(
                mapping.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Ok(false)
            );
            assert!(!game.mapped_key_down("key.saveToolbarActivator"));
        });
    });
}

#[test]
#[ignore = "daily"]
fn opening_a_screen_releases_mod_holds() {
    with_pressing_game(|game, _, _| {
        game.with_here(|game, lp| {
            use sunrise_client::held::Source;
            use winit::event::MouseButton;
            use winit::keyboard::{KeyCode, ModifiersState};

            let forward_mapping = game.vanilla_key_mapping("key.forward").unwrap();
            let sneak_mapping = game.vanilla_key_mapping("key.sneak").unwrap();
            let attack_mapping = game.vanilla_key_mapping("key.attack").unwrap();
            let use_mapping = game.vanilla_key_mapping("key.use").unwrap();
            game.mapped_key_event(lp, KeyCode::KeyW, true, false)
                .unwrap();
            assert!(
                forward_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            forward_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    false,
                )
                .unwrap();
            assert!(
                !forward_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            forward_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            game.mapped_key_event(lp, KeyCode::KeyW, false, false)
                .unwrap();
            assert!(
                !forward_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            forward_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            attack_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            use_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            assert!(game.mapped_key_down("key.attack") && game.mapped_key_down("key.use"));
            game.client
                .physical_buttons
                .extend([MouseButton::Left, MouseButton::Right]);
            game.set_screen(lp, Screen::Inventory);
            // No redraw/reconciliation before the screen closes. Controller releases
            // forwarded for cleanup cannot give the hold back to the mouse in a screen.
            for button in [MouseButton::Left, MouseButton::Right] {
                game.mouse_mapping(lp, button, false, Source::Pad).unwrap();
            }
            game.set_screen(lp, Screen::Playing);
            assert!(!game.mapped_key_down("key.attack") && !game.mapped_key_down("key.use"));
            assert!(
                !forward_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );

            // ModifiersChanged can contain an unrelated change, or be the OS's only
            // report of a real release. Only the recovered sneak release takes over.
            game.client.settings.toggle_crouch = false;
            game.client.physical_keys.insert(KeyCode::ShiftLeft);
            game.update_modifiers(ModifiersState::SHIFT | ModifiersState::ALT);
            game.mapped_key_event(lp, KeyCode::ShiftLeft, true, false)
                .unwrap();
            sneak_mapping
                .set_down(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    true,
                )
                .unwrap();
            game.update_modifiers(ModifiersState::SHIFT);
            game.heal_hold_latches();
            assert!(
                sneak_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            game.update_modifiers(ModifiersState::empty());
            assert!(
                !sneak_mapping
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
        });
    });
}

pub(crate) fn with_callback_game(
    click: bool,
    test: impl FnOnce(
        &mut sunrise_client_gameplay::game::ClientGame<'_>,
        &Mutex<Vec<String>>,
        &Mutex<Vec<Hand>>,
        Option<VanillaKeyMappingRef>,
    ),
) {
    let packets = Arc::new(Mutex::new(Vec::new()));
    let triggered = Arc::new(Mutex::new(Vec::new()));
    let attack_mapping = Arc::new(OnceLock::new());
    let mods = vec![mod_api::ModEntry::new(
        "presses",
        Box::new(Heard {
            packets: packets.clone(),
            triggered: triggered.clone(),
            click_in_callback: Arc::new(std::sync::atomic::AtomicBool::new(click)),
            attack_mapping: attack_mapping.clone(),
        }),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        with_interaction_client_game(|game, lp| {
            game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
            game.client.title.0 = None;
            game.client.screen = Screen::Playing;
            game.client.remote.as_mut().unwrap().loaded_sent = true;
            let attack = click.then(|| {
                let attack = game.vanilla_key_mapping("key.attack").unwrap();
                attack_mapping.set(attack).unwrap();
                attack
            });
            // The tick's first packet, the held slot (`MultiPlayerGameMode.tick`), then its keys.
            game.remote_send_carried(lp);
            game.remote_handle_input(lp);
            packets.lock().unwrap().clear();
            test(game, &packets, &triggered, attack);
        })
    });
}

/// With no level between FinishConfiguration and Login the tick sends no held slot or options.
#[test]
#[ignore = "daily"]
fn the_gap_before_login_sends_no_held_slot_or_client_information() {
    use crate::game::client_side::remote_client::abilities::gamemode_split_tests::{
        log_in_again, reconfigure_into_gap, setup_client,
    };
    use crate::game::remote::passage_cross_tests::sent as wire;
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use sunrise_protocol::packets::play::Serverbound as S;
    let slot_or_options = |packets: &[S]| {
        packets
            .iter()
            .any(|p| matches!(p, S::SetCarriedItem(_) | S::ClientInformation(_)))
    };
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (mut peer, _writer) = setup_client(game, lp, 0, None, [0.5, 64.0, 0.5]);
            let _ = wire(&mut peer);
            let _gap = reconfigure_into_gap(game, lp);
            lp.common.pl.selected = 3;
            game.client.settings.main_hand_left = !game.client.settings.main_hand_left;
            let _ = game.tick_remote_level(lp);
            let gap = wire(&mut peer);
            assert!(!slot_or_options(&gap), "{gap:?}");
            log_in_again(game, lp);
            lp.common.pl.selected = 3;
            let _ = game.tick_remote_level(lp);
            let level = wire(&mut peer);
            assert!(
                level.iter().any(|p| matches!(p, S::SetCarriedItem(_)))
                    && level.iter().any(|p| matches!(p, S::ClientInformation(_))),
                "{level:?}"
            );
        });
    });
}

/// `ServerReconfigScreen` is a screen: keys pressed under it are not heard until Login.
#[test]
#[ignore = "daily"]
fn the_reconfiguration_overlay_hears_no_keys() {
    use crate::game::client_side::remote_client::abilities::gamemode_split_tests::{
        log_in_again, reconfigure_into_gap, setup_client,
    };
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use winit::keyboard::KeyCode;
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_peer, _writer) = setup_client(game, lp, 0, None, [0.5, 64.0, 0.5]);
            assert!(!game.mod_mappings_screen_open());
            let _gap = reconfigure_into_gap(game, lp);
            assert!(game.mod_mappings_screen_open());
            game.client.physical_keys.insert(KeyCode::Digit4);
            game.mapped_key_event(lp, KeyCode::Digit4, true, false)
                .unwrap();
            game.client.physical_keys.insert(KeyCode::KeyS);
            game.mapped_key_event(lp, KeyCode::KeyS, true, false)
                .unwrap();
            assert_eq!(game.pending_mapping_clicks("key.hotbar.4"), 0);
            assert!(!game.mapped_key_down("key.back"));
            log_in_again(game, lp);
            assert!(!game.mod_mappings_screen_open());
            game.mapped_key_event(lp, KeyCode::Digit4, false, false)
                .unwrap();
            game.mapped_key_event(lp, KeyCode::Digit4, true, false)
                .unwrap();
            game.mapped_key_event(lp, KeyCode::KeyS, true, false)
                .unwrap();
            assert_eq!(game.pending_mapping_clicks("key.hotbar.4"), 1);
            assert!(game.mapped_key_down("key.back"));
        });
    });
}

/// Sneak and sprint hear nothing under the reconfiguration overlay, and send nothing.
#[test]
#[ignore = "daily"]
fn the_reconfiguration_overlay_ignores_sneak_and_sprint() {
    use crate::game::client_side::remote_client::abilities::gamemode_split_tests::{
        log_in_again, reconfigure_into_gap, setup_client,
    };
    use crate::game::remote::passage_cross_tests::sent as wire;
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use winit::keyboard::KeyCode;
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (mut peer, _writer) = setup_client(game, lp, 0, None, [0.5, 64.0, 0.5]);
            let _gap = reconfigure_into_gap(game, lp);
            let _ = wire(&mut peer);
            for key in [KeyCode::ShiftLeft, KeyCode::ControlLeft] {
                game.client.physical_keys.insert(key);
                game.mapped_key_event(lp, key, true, false).unwrap();
            }
            assert!(!game.mapped_key_down("key.sneak") && !game.mapped_key_down("key.sprint"));
            let _ = game.tick_remote_level(lp);
            assert!(wire(&mut peer).is_empty());
            log_in_again(game, lp);
            game.mapped_key_event(lp, KeyCode::ShiftLeft, true, false)
                .unwrap();
            assert!(game.mapped_key_down("key.sneak"));
        });
    });
}
