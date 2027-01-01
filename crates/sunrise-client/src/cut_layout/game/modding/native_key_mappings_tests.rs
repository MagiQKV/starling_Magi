//! A mod's registered mapping read through the client host, fed by the control socket as by the
//! window: a tap is one click and one `input_key` press, each repeat one more click, a screen or
//! overlay opening drops them at once, a binding's modifier must be held, a rebinding moves the
//! mapping, a mouse press counts for a mapping on its button, and the window losing its focus
//! lets go of a held mapping.
use mod_api::prelude::ClientInputClientHost;
use mod_api::*;
use std::sync::Mutex;
use sunrise_client_gameplay::game::client_side::event_loop::EventLoopCtl;
use sunrise_gameplay_common::game::Screen;
use winit::event_loop::ControlFlow;
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
};

struct NoLoop;
impl EventLoopCtl for NoLoop {
    fn exit(&self) {}
    fn set_control_flow(&self, _: ControlFlow) {}
}

/// The `input_key` events heard, as `key action`.
static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Registers `zoom` on Z, `boost` on Shift + Z and `grab` on the left mouse button, and hears
/// `input_key`.
struct Keys;

#[mod_api::__subscriptions]
impl Hooks for Keys {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_key_mapping(KeyRegistration::new("zoom", "key.keyboard.z"));
        r.register_key_mapping(
            KeyRegistration::new("boost", "key.keyboard.z").modifiers(ClientModifiers::new(1)),
        );
        r.register_key_mapping(KeyRegistration::new("grab", "key.mouse.left"));
    }
    fn input_key(&self, _: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        HEARD
            .lock()
            .unwrap()
            .push(format!("{} {:?}", event.key, event.action));
    }
}

fn line(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    line: &str,
) {
    game.replay_line(lp, line, &NoLoop);
}
fn heard() -> Vec<String> {
    std::mem::take(&mut *HEARD.lock().unwrap())
}

fn options_click(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    (width, height): (f32, f32),
    x: f32,
    y: f32,
) -> Vec<sunrise_client::options_ui::Event> {
    let events = game.client.chat_ui.options.click(
        &mut game.client.settings,
        &game.client.gui.atlas,
        x,
        y,
        (width, height),
        [(width * 2.0) as i32, (height * 2.0) as i32],
        false,
        false,
    );
    game.handle_option_events(lp, events.clone()).unwrap();
    events
}

#[test]
#[ignore = "daily"]
fn a_control_socket_key_counts_as_a_window_key() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_key_mappings_tests::a_control_socket_key_counts_as_a_window_key",
        "SUNRISE_MOD_KEYS_CHILD",
        &["game"],
    ) {
        return;
    }
    let mods: Mods = vec![ModEntry::new("keys", Box::new(Keys))].into();
    mod_platform::__private::install(mods.clone());
    sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
    with_client_game(|game| {
        game.with_here(|game, lp| {
            game.apply_settings(lp);
            game.set_screen(lp, Screen::Playing);
            let zoom = ClientInputClientHost::mod_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "keys",
                "zoom",
            )
            .unwrap();
            let boost = ClientInputClientHost::mod_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "keys",
                "boost",
            )
            .unwrap();
            let grab = ClientInputClientHost::mod_key_mapping(
                &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "keys",
                "grab",
            )
            .unwrap();
            heard();

            // A tap: one click, consumed once; held only while down; `input_key` hears one press
            // and one release.
            line(game, lp, "key z tap");
            assert!(
                !zoom
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            assert!(
                zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
                .unwrap()
            );
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            assert_eq!(heard(), ["key.keyboard.z Press", "key.keyboard.z Release"]);
            // The window's tap takes the same route.
            let raw = sunrise_client::keybinds::raw_key_code(winit::keyboard::PhysicalKey::Code(
                winit::keyboard::KeyCode::KeyZ,
            ));
            let z = Some("key.keyboard.z");
            game.key_input(lp, z, z, raw, KeyAction::Press, 0);
            assert!(
                zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
            );
            game.key_input(lp, z, z, raw, KeyAction::Release, 0);
            assert!(
                !zoom
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            assert!(
                zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
                .unwrap()
            );
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            assert_eq!(heard(), ["key.keyboard.z Press", "key.keyboard.z Release"]);

            // Held with two repeats: three clicks.
            line(game, lp, "key z down");
            line(game, lp, "key z repeat");
            line(game, lp, "key z repeat");
            assert!(
                zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
            );
            line(game, lp, "key z up");
            assert!(
                !zoom
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            let clicks: Vec<bool> = (0..4)
                .map(|_| {
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp,
                    })
                    .unwrap()
                })
                .collect();
            assert_eq!(clicks, [true, true, true, false]);
            assert_eq!(heard().len(), 4);

            // A screen opening drops the clicks at once, even closed again before anyone looks.
            line(game, lp, "key z tap");
            game.set_screen(lp, Screen::Inventory);
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            line(game, lp, "key z tap");
            game.set_screen(lp, Screen::Playing);
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap(),
                "pressed behind the screen"
            );
            line(game, lp, "key z down");
            game.set_screen(lp, Screen::Inventory);
            game.set_screen(lp, Screen::Playing);
            assert!(
                !zoom
                    .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
            );
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            line(game, lp, "key z up");
            // An overlay too.
            line(game, lp, "key z tap");
            game.open_screen_overlay(lp, "link_prompt", |game, _lp| {
                game.client.link_prompt = Some("https://example.com".into());
            });
            game.client.link_prompt = None;
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );

            // Reading is_down / consume_click while a screen is open observes live KeyMapping state
            // without suppressing Universal mappings or side-effecting release_all().
            // Opening a screen releases mappings at the transition, while a subsequent unchanged
            // build_screen/observe_screen leaves live mappings intact.
            game.set_screen(lp, Screen::Inventory);
            game.client.mod_keys.input(
                "key.keyboard.z",
                sunrise_client::keymapping::KeyAction::Press,
                false,
                false,
                0,
            );
            game.client.mod_keys.input(
                "key.mouse.left",
                sunrise_client::keymapping::KeyAction::Press,
                true,
                false,
                0,
            );
            game.build_screen(lp);
            game.observe_screen(lp);
            assert!(
                zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
            );
            assert!(
                zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
                .unwrap()
            );
            assert!(
                !zoom
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            assert!(
                zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                })
                .unwrap()
            );
            assert!(
                grab.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
                .unwrap()
            );
            assert!(
                !grab
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            game.client.mod_keys.release_all();
            game.set_screen(lp, Screen::Playing);

            // Shift + Z counts only with shift held; Z alone counts with it too.
            line(game, lp, "key z tap");
            assert!(
                !boost
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            line(game, lp, "key shift down");
            line(game, lp, "key z tap");
            line(game, lp, "key shift up");
            assert!(
                boost
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            assert!(
                !boost
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );
            let clicks: Vec<bool> = (0..3)
                .map(|_| {
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp,
                    })
                    .unwrap()
                })
                .collect();
            assert_eq!(clicks, [true, true, false]);

            // Rebound in Controls to X: Z no longer counts, X does.
            game.client
                .settings
                .mods
                .set_binding("keys", "zoom", "key.keyboard.x", 0);
            game.apply_settings(lp);
            line(game, lp, "key z tap");
            line(game, lp, "key x tap");
            let clicks: Vec<bool> = (0..2)
                .map(|_| {
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp,
                    })
                    .unwrap()
                })
                .collect();
            assert_eq!(clicks, [true, false]);

            // A mouse press counts for a mapping on its button.
            line(game, lp, "mouse left click");
            assert!(
                grab.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                    g: game,
                    lp
                })
                .unwrap()
            );
            assert!(
                !grab
                    .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
            );

            for (owner, id) in [("other", "zoom"), ("keys", "missing")] {
                assert_eq!(
                    ClientInputClientHost::mod_key_mapping(
                        &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        owner,
                        id
                    ),
                    Err(ModKeyRefusal::NotRegistered)
                );
            }
        })
    });
}

/// The window losing its focus lets go of a held mod mapping, on a key or on a mouse button, as
/// GLFW's releases let go of vanilla's (#4476); a click counted before stays to be consumed.
#[test]
#[ignore = "daily"]
fn a_window_losing_focus_lets_go_of_a_mod_mapping() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_key_mappings_tests::a_window_losing_focus_lets_go_of_a_mod_mapping",
        "SUNRISE_MOD_KEYS_FOCUS_CHILD",
        &["game"],
    ) {
        return;
    }
    let mods: Mods = vec![ModEntry::new("keys", Box::new(Keys))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_client_game(|game| {
            game.with_here(|game, lp| {
                game.apply_settings(lp);
                game.set_screen(lp, Screen::Playing);
                let zoom = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "zoom",
                )
                .unwrap();
                let grab = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "grab",
                )
                .unwrap();
                let raw = sunrise_client::keybinds::raw_key_code(
                    winit::keyboard::PhysicalKey::Code(winit::keyboard::KeyCode::KeyZ),
                );
                let z = Some("key.keyboard.z");
                game.key_input(lp, z, z, raw, KeyAction::Press, 0);
                game.client.mod_keys.input(
                    "key.mouse.left",
                    sunrise_client::keymapping::KeyAction::Press,
                    true,
                    false,
                    0,
                );
                assert!(
                    zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                );
                assert!(
                    grab.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    })
                    .unwrap()
                );

                game.handle_window_event_inner(
                    lp,
                    &NoLoop,
                    winit::event::WindowEvent::Focused(false),
                    None,
                    None,
                );
                assert!(
                    !zoom
                        .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                );
                assert!(
                    !grab
                        .is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        })
                        .unwrap()
                );
                assert!(
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
                );
                assert!(
                    !zoom
                        .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                            g: game,
                            lp
                        })
                        .unwrap()
                );
                assert!(
                    grab.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
                );
                assert!(
                    !grab
                        .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                            g: game,
                            lp
                        })
                        .unwrap()
                );
            });
        });
    });
}

/// A mod rebinds its own mapping as Controls does: the new key counts from the next input, the
/// binding is saved, a reset gives the default back, and each refusal changes nothing.
#[test]
#[ignore = "daily"]
fn a_mod_rebinds_and_resets_its_own_mapping() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_key_mappings_tests::a_mod_rebinds_and_resets_its_own_mapping",
        "SUNRISE_MOD_KEYS_REBIND_CHILD",
        &["game"],
    ) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("sunrise-mod-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // The settings save to options.txt in the player folder and sunrise-mods.txt in the game
    // folder (the working directory): both are this child process's temporary folder.
    std::env::set_current_dir(&dir).unwrap();
    sunrise_level::logging::set_player_dir(dir.clone());
    // The saved mod list, as the next start reads it: mod `keys`'s binding of `id`.
    let saved = |id: &str| {
        sunrise_mod_package::mod_list::ModList::load(&dir).binding("keys", id, ("default", 99))
    };
    let mods: Mods = vec![ModEntry::new("keys", Box::new(Keys))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        sunrise_gameplay_common::game::api_values::install_parts(&mods).unwrap();
        with_client_game(|game| {
            game.with_here(|game, lp| {
                game.apply_settings(lp);
                game.set_screen(lp, Screen::Playing);
                game.client.settings.mods.installed =
                    vec![sunrise_mod_package::mod_list::Installed {
                        id: "keys".into(),
                        title: "Keys".into(),
                        description: String::new(),
                        problem: None,
                        dev: false,
                        native: None,
                    }];
                game.test_list_native_mods();
                let native_page = game.client.settings.mods.installed[0]
                    .native
                    .as_ref()
                    .unwrap();
                assert_eq!(native_page.mappings.len(), 3);
                assert!(native_page.settings.is_empty());

                // Open the generated Config page through Options > Mods after filtering to the
                // registered fixture mod. It has key mappings only and no settings.
                let mods_size = (427.0, 240.0);
                game.open_options_at(lp, false, sunrise_client::options_ui::Page::Mods);
                options_click(game, lp, mods_size, 50.0, 16.0);
                game.client
                    .chat_ui
                    .options
                    .type_text(&game.client.gui.atlas, "keys");
                options_click(game, lp, mods_size, 30.0, 46.0);
                let config_events = options_click(game, lp, mods_size, 375.0, 192.0);
                assert!(
                    config_events.contains(&sunrise_client::options_ui::Event::NativeSettings(0))
                );
                assert_eq!(
                    game.client.chat_ui.options.page(),
                    sunrise_client::options_ui::Page::NativeMod(0)
                );

                let zoom = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "zoom",
                )
                .unwrap();
                let boost = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "boost",
                )
                .unwrap();
                let grab = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "grab",
                )
                .unwrap();

                // Capture a non-default binding through the Config UI: click the bind button to
                // enter capture mode, then send N, and assert the live binding and the saved value.
                // At this width the row's Bind button spans x 85 to 235 (`cx - 155`, 150 wide), its
                // Reset 245 to 320.
                let config_size = (480.0, 270.0);
                let bind_events = options_click(game, lp, config_size, 160.0, 99.0);
                assert!(bind_events.contains(&sunrise_client::options_ui::Event::ButtonClick));
                let capture_events = game.client.chat_ui.options.key(
                    &mut game.client.settings,
                    &game.client.gui.atlas,
                    winit::keyboard::KeyCode::KeyN,
                    None,
                );
                game.handle_option_events(lp, capture_events).unwrap();
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.n", ClientModifiers::default()))
                );
                assert_eq!(saved("zoom"), ("key.keyboard.n".to_owned(), 0));

                // Rebound by Host to X with control: Z no longer counts; X counts only with control held.
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.x",
                        ClientModifiers::new(2)
                    ),
                    Ok(())
                );
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.x", ClientModifiers::new(2)))
                );
                assert_eq!(
                    zoom.translated_key_message(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(Text::literal("")
                        .append(Text::translate("key.keyboard.left.control", vec![]))
                        .append(Text::literal(" + "))
                        .append(Text::literal("X")))
                );
                // Return to Playing before gameplay key assertions: the screen being open suppresses
                // key presses even for Universal mappings.
                game.set_screen(lp, Screen::Playing);
                line(game, lp, "key z tap");
                line(game, lp, "key x tap");
                assert!(
                    !zoom
                        .consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                            g: game,
                            lp
                        })
                        .unwrap()
                );
                line(game, lp, "key control down");
                line(game, lp, "key x tap");
                line(game, lp, "key control up");
                assert!(
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
                );
                // Saved as Controls saves it: the next start reads exactly this binding.
                assert_eq!(saved("zoom"), ("key.keyboard.x".to_owned(), 2));

                // Re-open Config to continue the UI checks.
                game.open_options_at(lp, false, sunrise_client::options_ui::Page::NativeMod(0));

                // A modifier key bound on its own is the key, not a modifier held with itself.
                assert_eq!(
                    boost.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.left.shift",
                        ClientModifiers::new(1)
                    ),
                    Ok(())
                );
                assert_eq!(
                    boost.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.left.shift", ClientModifiers::new(0)))
                );
                assert_eq!(saved("boost"), ("key.keyboard.left.shift".to_owned(), 0));

                // Reset via Config click: the declared default is back, Z counts again, and the saved
                // list holds no binding of it any more (the default answers).
                let reset_events = options_click(game, lp, config_size, 282.5, 99.0);
                assert!(reset_events.contains(&sunrise_client::options_ui::Event::Changed));
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.z", ClientModifiers::default()))
                );
                assert_eq!(
                    zoom.translated_key_message(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Ok(Text::literal("").append(Text::literal("Z")))
                );
                assert_eq!(saved("zoom"), ("default".to_owned(), 99));
                // Gameplay check: return to Playing first so the key press is not dropped.
                game.set_screen(lp, Screen::Playing);
                line(game, lp, "key z tap");
                assert!(
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    })
                    .unwrap()
                );
                game.open_options_at(lp, false, sunrise_client::options_ui::Page::NativeMod(0));

                // A Host rebind and reset while Config stays open update the cached Reset state. A
                // click that answers no event keeps the built layout, so each Host write below lands
                // on a layout built before it, at the same page and size.
                // zoom is at its default: the inactive Reset answers nothing and stays cached.
                let inactive_reset = options_click(game, lp, config_size, 282.5, 99.0);
                assert!(inactive_reset.is_empty());
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.x",
                        ClientModifiers::default()
                    ),
                    Ok(())
                );
                assert_eq!(saved("zoom"), ("key.keyboard.x".to_owned(), 0));
                // The rebind enabled Reset on the cached layout: the click resets.
                let enabled_reset = options_click(game, lp, config_size, 282.5, 99.0);
                assert!(enabled_reset.contains(&sunrise_client::options_ui::Event::Changed));
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.z", ClientModifiers::default()))
                );
                assert_eq!(saved("zoom"), ("default".to_owned(), 99));
                // Rebind again and build the layout with Reset enabled through an empty spot.
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.x",
                        ClientModifiers::default()
                    ),
                    Ok(())
                );
                let empty_spot = options_click(game, lp, config_size, 2.0, 200.0);
                assert!(empty_spot.is_empty());
                // The Host reset disabled Reset on that cached layout: the click answers nothing.
                assert_eq!(
                    zoom.reset_binding(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    }),
                    Ok(())
                );
                let after_host_reset = options_click(game, lp, config_size, 282.5, 99.0);
                assert!(after_host_reset.is_empty());
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.z", ClientModifiers::default()))
                );
                assert_eq!(saved("zoom"), ("default".to_owned(), 99));

                // Refusals change nothing, in the game or in the saved list.
                let file = || std::fs::read_to_string(dir.join("sunrise-mods.txt")).unwrap();
                let file_before = file();
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.nope",
                        ClientModifiers::default()
                    ),
                    Err(ModKeyRefusal::UnknownKey)
                );
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.x",
                        ClientModifiers::new(8)
                    ),
                    Err(ModKeyRefusal::UnknownModifiers)
                );
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.z", ClientModifiers::default()))
                );
                assert_eq!(
                    boost.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.left.shift", ClientModifiers::default()))
                );
                assert_eq!(file(), file_before);
                // Another mod can read, rebind and reset a registered mapping without an ownership gate.
                {
                    let _other = mod_platform::content::crash::enter_native_mod(
                        mod_api::content::crash::ModCall {
                            id: "other",
                            hook: "menu_screen_click",
                            part: None,
                        },
                    );
                    assert_eq!(
                        zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(("key.keyboard.z", ClientModifiers::default()))
                    );
                    assert_eq!(
                        zoom.set_binding(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            },
                            "key.keyboard.x",
                            ClientModifiers::default()
                        ),
                        Ok(())
                    );
                    assert_eq!(
                        zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(("key.keyboard.x", ClientModifiers::default()))
                    );
                    game.client.mod_keys.input(
                        "key.keyboard.x",
                        sunrise_client::keymapping::KeyAction::Press,
                        false,
                        false,
                        0,
                    );
                    assert_eq!(
                        zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(true)
                    );
                    game.client.mod_keys.input(
                        "key.keyboard.x",
                        sunrise_client::keymapping::KeyAction::Release,
                        false,
                        false,
                        0,
                    );
                    assert_eq!(
                        zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(false)
                    );
                    assert_eq!(
                        zoom.consume_click(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            }
                        ),
                        Ok(true)
                    );
                    assert_eq!(
                        zoom.consume_click(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            }
                        ),
                        Ok(false)
                    );
                    assert_eq!(
                        boost.reset_binding(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            }
                        ),
                        Ok(())
                    );
                    assert_eq!(
                        boost.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }),
                        Ok(("key.keyboard.z", ClientModifiers::new(1)))
                    );
                }
                assert_eq!(saved("zoom"), ("key.keyboard.x".to_owned(), 0));
                assert_eq!(saved("boost"), ("default".to_owned(), 99));
                // Inside `keys`'s own hook, the same call goes through.
                {
                    let _own = mod_platform::content::crash::enter_native_mod(
                        mod_api::content::crash::ModCall {
                            id: "keys",
                            hook: "menu_screen_click",
                            part: None,
                        },
                    );
                    assert_eq!(
                        zoom.set_binding(
                            &mut sunrise_client_gameplay::game::client_side::ClientAt {
                                g: game,
                                lp
                            },
                            "key.keyboard.y",
                            ClientModifiers::new(0)
                        ),
                        Ok(())
                    );
                }
                assert_eq!(saved("zoom"), ("key.keyboard.y".to_owned(), 0));

                // A mouse button and "no key" are bindings too.
                assert_eq!(
                    grab.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.mouse.right",
                        ClientModifiers::new(0)
                    ),
                    Ok(())
                );
                assert_eq!(saved("grab"), ("key.mouse.right".to_owned(), 0));
                assert_eq!(
                    grab.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.unknown",
                        ClientModifiers::new(0)
                    ),
                    Ok(())
                );
                assert_eq!(saved("grab"), ("key.keyboard.unknown".to_owned(), 0));

                // A registry replacement can reuse an index, but not the authority of its old handle.
                game.client
                    .mod_keys
                    .bind([sunrise_client::keymapping::ModBinding {
                        owner: "keys",
                        id: "replacement",
                        input: "key.keyboard.n".into(),
                        modifiers: 0,
                        context: sunrise_client::keymapping::MappingContext::InGame,
                    }]);
                let replacement = ClientInputClientHost::mod_key_mapping(
                    &sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "keys",
                    "replacement",
                )
                .unwrap();
                // Config is still open from the UI checks above: back to Playing, or the open screen
                // drops the tap before the mapping sees it.
                game.set_screen(lp, Screen::Playing);
                line(game, lp, "key n tap");
                let file_before = file();
                assert_eq!(
                    zoom.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Err(ModKeyRefusal::Stale)
                );
                assert_eq!(
                    zoom.is_down(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Err(ModKeyRefusal::Stale)
                );
                assert_eq!(
                    zoom.translated_key_message(
                        &sunrise_client_gameplay::game::client_side::ClientAtRef {
                            g: game,
                            lp: &*lp
                        }
                    ),
                    Err(MappingError::Stale)
                );
                assert_eq!(
                    zoom.consume_click(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    }),
                    Err(ModKeyRefusal::Stale)
                );
                assert_eq!(
                    zoom.set_binding(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                        "key.keyboard.x",
                        ClientModifiers::default()
                    ),
                    Err(ModKeyRefusal::Stale)
                );
                assert_eq!(
                    zoom.reset_binding(&mut sunrise_client_gameplay::game::client_side::ClientAt {
                        g: game,
                        lp
                    }),
                    Err(ModKeyRefusal::Stale)
                );
                assert_eq!(
                    replacement.binding(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: game,
                        lp: &*lp
                    }),
                    Ok(("key.keyboard.n", ClientModifiers::default()))
                );
                assert_eq!(
                    replacement.consume_click(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                    ),
                    Ok(true)
                );
                assert_eq!(
                    replacement.consume_click(
                        &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                    ),
                    Ok(false)
                );
                assert_eq!(file(), file_before);
            });
        });
    });
    let _ = std::fs::remove_dir_all(&dir);
}
