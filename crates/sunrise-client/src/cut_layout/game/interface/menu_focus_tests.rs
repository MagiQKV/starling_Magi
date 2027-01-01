//! Keyboard menu focus navigation (`menu_focus` / `key_focus` / `focus_nav`)
//! verified across Sunrise-drawn menus with controllers off and without
//! calling `poll_pads` or `pad_menu_frame`.

use sunrise_client::{
    gfx::entity_pixel_test::render_hud,
    hud::{GuiScale, HudBatch},
    options_ui::Page,
    title::Mode,
    widgets::{self, Kind, Target},
};
use sunrise_gameplay_common::game::Screen;
use winit::keyboard::{KeyCode, ModifiersState};

const SIZE: [u32; 2] = [854, 480];
const WHITE: [u8; 4] = [255, 255, 255, 255];

struct NoEventLoop;

impl sunrise_client_gameplay::game::event_loop::EventLoopCtl for NoEventLoop {
    fn exit(&self) {
        unreachable!("keyboard focus navigation test does not exit the event loop");
    }

    fn set_control_flow(&self, _: winit::event_loop::ControlFlow) {
        unreachable!("keyboard focus navigation test does not change control flow");
    }
}

fn draw_frame(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    generation: &mut u64,
) -> HudBatch {
    *generation += 1;
    widgets::end_frame(*generation);
    let batch = game.hud(lp, SIZE);
    *generation += 1;
    widgets::end_frame(*generation);
    batch
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    pixels[((y * SIZE[0] + x) * 4) as usize..][..4]
        .try_into()
        .unwrap()
}

fn assert_white_outline_pixels(pixels: &[u8], rect: [f32; 4], label: &str) {
    let x = rect[0].round() as u32;
    let y = rect[1].round() as u32;
    let w = rect[2].round() as u32;
    let h = rect[3].round() as u32;
    assert!(w >= 4 && h >= 4, "{label}: focus rect too small: {rect:?}");
    let mid_x = x + w / 2;
    let mid_y = y + h / 2;
    for (px, py, edge) in [
        (mid_x, y, "top"),
        (mid_x, y + h - 1, "bottom"),
        (x, mid_y, "left"),
        (x + w - 1, mid_y, "right"),
    ] {
        assert_eq!(
            pixel(pixels, px, py),
            WHITE,
            "{label}: expected white 1px focus outline on {edge} edge at ({px}, {py}) for {rect:?}"
        );
    }
}

/// Exercise Tab, Shift+Tab, arrow navigation, Enter on a button, and
/// `menu_focus_frame` persistence on the currently shown menu with controllers
/// disabled and without touching `poll_pads`.
fn verify_menu_keyboard_focus(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
    generation: &mut u64,
    label: &str,
) {
    game.clear_screen_focus();
    game.client.modifiers = ModifiersState::empty();

    let _ = draw_frame(game, lp, generation);
    let targets = game.screen_focus_targets(lp);
    assert!(
        !targets.is_empty(),
        "{label}: menu must expose focus targets"
    );

    // First Tab activates keyboard focus without touching controller state.
    assert_eq!(
        game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab),
        Some(false),
        "{label}: Tab moves focus"
    );
    let first = game
        .menu_focus_target()
        .unwrap_or_else(|| panic!("{label}: Tab must focus a target"));
    assert!(
        game.client.menu_focus.test_active(),
        "{label}: menu_focus active"
    );

    // `menu_focus_frame` keeps focus alive across frames without `poll_pads`.
    let _ = draw_frame(game, lp, generation);
    game.test_menu_focus_frame(lp, &NoEventLoop);
    assert_eq!(
        game.screen_focus_rect(),
        Some(first.rect),
        "{label}: menu_focus_frame preserves focus"
    );

    // Second Tab and Shift+Tab walk forward and back.
    if targets.len() >= 2 {
        assert_eq!(
            game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab),
            Some(false)
        );
        let second = game
            .menu_focus_target()
            .unwrap_or_else(|| panic!("{label}: second Tab must focus a target"));
        if targets.iter().any(|t| t.kind != Kind::Row) {
            assert_ne!(
                second.rect, first.rect,
                "{label}: second Tab advances focus"
            );
        }
        game.client.modifiers = ModifiersState::SHIFT;
        assert_eq!(
            game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab),
            Some(false)
        );
        game.client.modifiers = ModifiersState::empty();
        assert_eq!(
            game.screen_focus_rect(),
            Some(first.rect),
            "{label}: Shift+Tab returns to first target"
        );
    }

    // Spatial arrow navigation moves focus from the current widget.
    let mut moved_by_arrow = false;
    for dir in [
        KeyCode::ArrowDown,
        KeyCode::ArrowRight,
        KeyCode::ArrowUp,
        KeyCode::ArrowLeft,
    ] {
        let before = game.screen_focus_rect();
        if game.key_focus_key(lp, &NoEventLoop, dir).is_some() {
            if game.screen_focus_rect() == before {
                // A vertical step with no strict neighbour wheels the list and
                // records `pending`; advance frames so `menu_focus_frame`
                // resolves it (scrolled row or vague fallback) before the next
                // direction is tried.
                for _ in 0..2 {
                    let _ = draw_frame(game, lp, generation);
                    game.test_menu_focus_frame(lp, &NoEventLoop);
                    if game.screen_focus_rect() != before {
                        break;
                    }
                }
            }
            if game.screen_focus_rect() != before {
                moved_by_arrow = true;
                break;
            }
        }
    }
    if targets.len() >= 2 {
        assert!(
            moved_by_arrow,
            "{label}: at least one arrow direction must step focus"
        );
    }

    // Tab until we land on a plain button (if any) and verify Enter activates it.
    if targets.iter().any(|t| t.kind == Kind::Button) {
        let mut landed_button = None;
        for _ in 0..targets.len() + 2 {
            if let Some(t) = game.menu_focus_target()
                && t.kind == Kind::Button
            {
                landed_button = Some(t);
                break;
            }
            let _ = game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab);
        }
        if landed_button.is_some() {
            let expected =
                if game.client.screen == Screen::Options && game.client.chat_ui.options.typing() {
                    // Pages whose typing filter is always active (Language) keep Enter.
                    None
                } else {
                    Some(true)
                };
            assert_eq!(
                game.key_focus_key(lp, &NoEventLoop, KeyCode::Enter),
                expected,
                "{label}: Enter handles focused button as expected"
            );
        }
    }
}

#[test]
#[ignore = "daily"]
fn tab_arrows_enter_slider_keys_and_outline_work_across_menus_with_controllers_off() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let saves = tempfile::tempdir().unwrap();
            game.client.settings.gui_scale = 1;
            let mut generation = 0u64;

            // 1. Title screen and title submenus.
            game.client.screen = Screen::Playing;
            game.client.title.0 = Some(game.new_title(saves.path().to_path_buf()));
            verify_menu_keyboard_focus(game, lp, &mut generation, "title/main");

            game.client.title.0.as_mut().unwrap().mode = Mode::Select {
                worlds: Vec::new(),
                selected: None,
            };
            verify_menu_keyboard_focus(game, lp, &mut generation, "title/select_world");

            game.client.title.0.as_mut().unwrap().mode = Mode::Create {
                name: String::new(),
                seed: String::new(),
                creative: false,
                focus: 0,
                options: Default::default(),
            };
            verify_menu_keyboard_focus(game, lp, &mut generation, "title/create_world");

            // Verify white 1px focus outline on a focused text field in Create World
            // (isolated `draw_menu_focus` AND full `hud_layers` software Vulkan draw).
            game.clear_screen_focus();
            game.client.cursor = (10.0, 10.0);
            let _ = draw_frame(game, lp, &mut generation);
            let field_target = {
                let mut found: Option<Target> = None;
                let limit = game.screen_focus_targets(lp).len() + 2;
                for _ in 0..limit {
                    let _ = game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab);
                    if let Some(t) = game.menu_focus_target()
                        && t.kind == Kind::Field
                    {
                        found = Some(t);
                        break;
                    }
                }
                found.expect("Create World must contain a focusable text field")
            };
            let mut outline_batch = HudBatch::new(
                SIZE,
                GuiScale {
                    requested: 1,
                    unicode: false,
                },
            );
            game.test_draw_menu_focus(&mut outline_batch);
            let outline_pixels =
                render_hud(&outline_batch, &game.client.gui.atlas, SIZE).expect("outline render");
            assert_white_outline_pixels(
                &outline_pixels,
                field_target.rect,
                "draw_menu_focus/field",
            );
            let full_batch = draw_frame(game, lp, &mut generation);
            let full_pixels =
                render_hud(&full_batch, &game.client.gui.atlas, SIZE).expect("full screen render");
            assert_white_outline_pixels(&full_pixels, field_target.rect, "hud/field");

            // Vanilla `MouseHandler.java:68`: moving the real mouse away releases the
            // parked virtual pointer so hover follows the mouse, but NEVER clears
            // keyboard focus (only a mouse button press clears it).
            game.client.cursor = (50.0, 50.0);
            game.test_menu_focus_frame(lp, &NoEventLoop);
            assert!(
                game.client.menu_focus.test_active(),
                "real mouse move must keep keyboard focus active (MouseHandler.java:68)"
            );
            assert_eq!(
                game.screen_focus_rect(),
                Some(field_target.rect),
                "focused widget stays focused after mouse move"
            );
            assert_eq!(
                game.client.menu_focus.test_pointer(),
                None,
                "virtual pointer stops parking once the real mouse moves"
            );

            // 2. Pause and Death screens over gameplay.
            game.client.title.0 = None;
            game.client.screen = Screen::Paused;
            game.client.pause_menu = true;
            verify_menu_keyboard_focus(game, lp, &mut generation, "pause");
            game.client.screen = Screen::Dead;
            verify_menu_keyboard_focus(game, lp, &mut generation, "death");

            // 3. Vanilla Options pages and every Sunrise-drawn Settings page.
            game.client.screen = Screen::Options;
            let pages = [
                (Page::Main, "options/main"),
                (Page::Video, "options/video"),
                (Page::Sound, "options/sound"),
                (Page::Controls, "options/controls"),
                (Page::KeyBinds, "options/keybinds"),
                (Page::Mouse, "options/mouse"),
                (Page::Chat, "options/chat"),
                (Page::Accessibility, "options/accessibility"),
                (Page::Language, "options/language"),
                (Page::Packs, "options/packs"),
                (Page::Sunrise, "options/sunrise_settings"),
                (Page::Graphics, "options/graphics"),
                (Page::GraphicsAdvanced, "options/graphics_advanced"),
                (Page::GraphicsHdr, "options/graphics_hdr"),
                (Page::Extras, "options/extras"),
                (Page::Credits, "options/credits"),
            ];
            for (page, label) in pages {
                game.client.chat_ui.options.open_at(false, page);
                verify_menu_keyboard_focus(game, lp, &mut generation, label);
            }

            // 4. Slider keys on Options -> Sound (`AbstractSliderButton` rules):
            // Tab enables slider editing, Left/Right nudge the handle by 1px,
            // Enter toggles editing off so arrows step focus instead, and Enter
            // toggles editing back on.
            game.client.chat_ui.options.open_at(false, Page::Sound);
            game.clear_screen_focus();
            let _ = draw_frame(game, lp, &mut generation);
            let slider = {
                let mut found = None;
                let limit = game.screen_focus_targets(lp).len() + 2;
                for _ in 0..limit {
                    let _ = game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab);
                    if let Some(t) = game.menu_focus_target()
                        && matches!(t.kind, Kind::Slider { .. })
                    {
                        found = Some(t);
                        break;
                    }
                }
                found.expect("Sound options page must expose a focusable slider")
            };
            assert!(
                game.client.menu_focus.test_slider_edit(),
                "Tab onto a slider enables arrow editing"
            );
            let Kind::Slider { value, .. } = slider.kind else {
                unreachable!();
            };
            let (first_dir, second_dir) = if value > 0.5 {
                (KeyCode::ArrowLeft, KeyCode::ArrowRight)
            } else {
                (KeyCode::ArrowRight, KeyCode::ArrowLeft)
            };
            assert_eq!(
                game.key_focus_key(lp, &NoEventLoop, first_dir),
                Some(true),
                "first arrow nudges slider when editing is enabled"
            );
            let (_, x_first) = game
                .client
                .menu_focus
                .test_nudge()
                .expect("slider nudge records new handle x");
            assert_eq!(
                game.key_focus_key(lp, &NoEventLoop, second_dir),
                Some(true),
                "opposite arrow nudges slider back"
            );
            let (_, x_second) = game
                .client
                .menu_focus
                .test_nudge()
                .expect("slider nudge records updated handle x");
            assert_ne!(
                x_second, x_first,
                "opposite arrow moved handle ({x_first} -> {x_second})"
            );

            // Enter toggles slider editing off; arrows now step focus instead of nudging.
            assert_eq!(
                game.key_focus_key(lp, &NoEventLoop, KeyCode::Enter),
                Some(true),
                "Enter toggles slider editing"
            );
            assert!(
                !game.client.menu_focus.test_slider_edit(),
                "slider editing disabled after Enter"
            );
            assert_eq!(
                game.key_focus_key(lp, &NoEventLoop, KeyCode::Enter),
                Some(true),
                "second Enter re-enables slider editing"
            );
            assert!(
                game.client.menu_focus.test_slider_edit(),
                "slider editing re-enabled after second Enter"
            );

            // Focus outline on a Sunrise Settings search text field (`Page::Sunrise`).
            game.client.chat_ui.options.open_at(false, Page::Sunrise);
            game.clear_screen_focus();
            let _ = draw_frame(game, lp, &mut generation);
            let search_field = {
                let mut found = None;
                let limit = game.screen_focus_targets(lp).len() + 2;
                for _ in 0..limit {
                    let _ = game.key_focus_key(lp, &NoEventLoop, KeyCode::Tab);
                    if let Some(t) = game.menu_focus_target()
                        && t.kind == Kind::Field
                    {
                        found = Some(t);
                        break;
                    }
                }
                found.expect("Sunrise Settings must expose a focusable search field")
            };
            let mut settings_outline = HudBatch::new(
                SIZE,
                GuiScale {
                    requested: 1,
                    unicode: false,
                },
            );
            game.test_draw_menu_focus(&mut settings_outline);
            let settings_pixels = render_hud(&settings_outline, &game.client.gui.atlas, SIZE)
                .expect("sunrise settings outline render");
            assert_white_outline_pixels(
                &settings_pixels,
                search_field.rect,
                "sunrise_settings/search_field",
            );

            let _ = slider;
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_host_input_injection_and_screen_reads_work_end_to_end() {
    use mod_api::{
        ClientModifiers, InputType, KeyAction,
        prelude::{ClientInputClientHost, ClientViewClientHost, ScreensClientHost},
    };
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let saves = tempfile::tempdir().unwrap();
            game.common.options.headless = true;
            game.client.settings.gui_scale = 1;
            let mut generation = 0u64;

            // 1. Title screen: inject_key (Tab, ArrowDown), screen_focus, last_input_type,
            // is_input_captured = false, unknown key rejected.
            game.client.screen = Screen::Playing;
            game.client.title.0 = Some(game.new_title(saves.path().to_path_buf()));
            let _ = draw_frame(game, lp, &mut generation);
            assert!(!ScreensClientHost::is_input_captured(
                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp
                }
            ));
            assert_eq!(
                ScreensClientHost::screen_focus(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                ),
                None
            );
            assert!(!ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.not_a_real_key",
                KeyAction::Press,
                ClientModifiers::default(),
            ));
            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.tab",
                KeyAction::Press,
                ClientModifiers::default(),
            ));
            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.tab",
                KeyAction::Release,
                ClientModifiers::default(),
            ));
            assert_eq!(
                ClientInputClientHost::last_input_type(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                ),
                InputType::KeyboardTab
            );
            let tab_focus = ScreensClientHost::screen_focus(
                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                },
            )
            .expect("Tab focused a widget");
            assert!(!tab_focus.slider_editing);

            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.down",
                KeyAction::Press,
                ClientModifiers::default(),
            ));
            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.down",
                KeyAction::Release,
                ClientModifiers::default(),
            ));
            assert_eq!(
                ClientInputClientHost::last_input_type(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                ),
                InputType::KeyboardArrow
            );

            // 2. Create World text field: is_input_captured = true, inject_char types into field.
            game.client.title.0.as_mut().unwrap().mode = Mode::Create {
                name: String::new(),
                seed: String::new(),
                creative: false,
                focus: 0,
                options: Default::default(),
            };
            let _ = draw_frame(game, lp, &mut generation);
            assert!(ScreensClientHost::is_input_captured(
                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp
                }
            ));
            assert!(!ClientInputClientHost::inject_char(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                '\0'
            ));
            assert!(ClientInputClientHost::inject_char(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                'H'
            ));
            assert!(ClientInputClientHost::inject_char(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                'i'
            ));
            if let Mode::Create { name, .. } = &game.client.title.0.as_ref().unwrap().mode {
                assert_eq!(name, "Hi");
            } else {
                panic!("expected Mode::Create");
            }

            // 3. Sound options slider: Tab focuses slider with slider_editing = true,
            // Enter toggles slider_editing off, pointer button press switches InputType to Mouse.
            game.client.title.0 = None;
            game.client.screen = Screen::Options;
            game.client.chat_ui.options.open_at(false, Page::Sound);
            game.clear_screen_focus();
            let _ = draw_frame(game, lp, &mut generation);
            let limit = game.screen_focus_targets(lp).len() + 2;
            let mut on_slider = false;
            for _ in 0..limit {
                assert!(ClientInputClientHost::inject_key(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "key.keyboard.tab",
                    KeyAction::Press,
                    ClientModifiers::default(),
                ));
                assert!(ClientInputClientHost::inject_key(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                    "key.keyboard.tab",
                    KeyAction::Release,
                    ClientModifiers::default(),
                ));
                if let Some(focus) = ScreensClientHost::screen_focus(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp,
                    },
                ) && focus.slider_editing
                {
                    on_slider = true;
                    break;
                }
            }
            assert!(
                on_slider,
                "Tab must reach a slider with slider_editing=true"
            );
            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.enter",
                KeyAction::Press,
                ClientModifiers::default(),
            ));
            assert!(ClientInputClientHost::inject_key(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                "key.keyboard.enter",
                KeyAction::Release,
                ClientModifiers::default(),
            ));
            assert!(
                !ScreensClientHost::screen_focus(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                )
                .expect("still focused")
                .slider_editing
            );

            // 4. Pointer move, button, scroll (without disturbing cursor), OS cursor hide,
            // and screen_targets scroll_areas on Sunrise Settings at GUI scale 3. `Page::Extras`
            // opens it on its Gameplay page, whose rows are taller than the list at this height,
            // so the list registers a scroll area.
            game.client.settings.gui_scale = 3;
            game.client.chat_ui.options.open_at(false, Page::Extras);
            let _ = game.hud(lp, [1280, 720]);
            generation += 1;
            widgets::end_frame(generation);
            let targets = ScreensClientHost::screen_targets(
                &sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: &*game,
                    lp: &*lp,
                },
            );
            let list = targets
                .scroll_areas
                .iter()
                .find(|a| a.can_scroll_down())
                .copied()
                .expect("Sunrise Settings' Gameplay list at scale 3 exposes a scrollable area");
            assert!(!list.can_scroll_up());
            assert!(!ClientInputClientHost::inject_pointer_move(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                f32::NAN,
                10.0
            ));
            assert!(ClientInputClientHost::inject_pointer_move(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                12.0,
                14.0
            ));
            assert_eq!(game.client.cursor, (12.0, 14.0));
            assert!(!ClientInputClientHost::inject_scroll(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                f32::NAN,
                0.0,
                0.0,
                -1.0
            ));
            let mid_x = list.rect[0] + list.rect[2] / 2.0;
            let mid_y = list.rect[1] + list.rect[3] / 2.0;
            assert!(ClientInputClientHost::inject_scroll(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                mid_x,
                mid_y,
                0.0,
                -1.0
            ));
            assert_eq!(
                game.client.cursor,
                (12.0, 14.0),
                "inject_scroll preserves resting cursor"
            );
            assert!(!ClientInputClientHost::inject_pointer_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                99,
                true,
                ClientModifiers::default()
            ));
            assert!(ClientInputClientHost::inject_pointer_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0,
                true,
                ClientModifiers::default()
            ));
            assert!(ClientInputClientHost::inject_pointer_button(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                0,
                false,
                ClientModifiers::default()
            ));
            assert_eq!(
                ClientInputClientHost::last_input_type(
                    &sunrise_client_gameplay::game::client_side::ClientAtRef {
                        g: &*game,
                        lp: &*lp
                    }
                ),
                InputType::Mouse
            );
            assert!(ClientInputClientHost::set_os_cursor_hidden(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                true
            ));
            assert!(ClientInputClientHost::set_os_cursor_hidden(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                false
            ));

            // 5. turn_player outside a world returns false; in a world updates yaw/pitch;
            // inject_char with no screen open returns false.
            game.client.screen = Screen::Playing;
            assert!(!ClientInputClientHost::inject_char(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                'x'
            ));
            assert!(!ClientViewClientHost::turn_player(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                10.0,
                0.0
            ));
            let _server =
            sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(
                game, lp,
            );
            lp.common
                .pl
                .player
                .set_live(sunrise_sim::motion::PlayerMotion::new(
                    game.common.motion,
                    sunrise_core::geometry::Vec3::ZERO,
                ));
            assert!(!ClientViewClientHost::turn_player(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                f64::NAN,
                0.0
            ));
            let (yaw_before, pitch_before) = (lp.common.pl.yaw, lp.common.pl.pitch);
            assert!(ClientViewClientHost::turn_player(
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp },
                20.0,
                10.0
            ));
            assert!((lp.common.pl.yaw - (yaw_before + 3.0)).abs() < 1e-4);
            assert!((lp.common.pl.pitch - (pitch_before + 1.5)).abs() < 1e-4);
        });
    });
}
