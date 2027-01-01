use crate::game::native_hooks::base::screen_widgets_tests::DropCounter;
use crate::game::native_hooks::base::screen_widgets_tests::NoLoop;
use crate::game::native_hooks::base::screen_widgets_tests::move_mouse;
use crate::game::native_hooks::base::screen_widgets_tests::send_key_control;
use crate::game::native_hooks::base::screen_widgets_tests::send_mouse_button;
use crate::game::native_hooks::base::screen_widgets_tests::send_scroll;
use crate::game::native_hooks::base::screen_widgets_tests::take_log;
use mod_api::ScreenOpening;
use mod_api::client::widgets::{Button, ButtonSprites, TextField, WidgetTooltip};
use mod_api::prelude::ScreensClientHost as _;
use mod_api::{
    ClientHost, DrawContext, Flow, Hooks, ModEntry, ScreenCharTypedPostEvent,
    ScreenCharTypedPreEvent, ScreenClosingEvent, ScreenInitPostEvent, ScreenInitPreEvent,
    ScreenKeyPressedPostEvent, ScreenKeyPressedPreEvent, ScreenKeyReleasedPostEvent,
    ScreenKeyReleasedPreEvent, ScreenMouseButtonPressedPostEvent, ScreenMouseButtonPressedPreEvent,
    ScreenMouseButtonReleasedPostEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPostEvent, ScreenMouseDraggedPreEvent, ScreenMouseScrolledPostEvent,
    ScreenMouseScrolledPreEvent, ScreenOpeningEvent, ScreenPreeditPostEvent, ScreenPreeditPreEvent,
    ScreenWidget, ScreenWidgetId, Text as ApiText,
};
use mod_platform::testing::with_mods;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use sunrise_client::hud::HudBatch;
use sunrise_client_gameplay::input_trace::InputOrigin;
use sunrise_gameplay_common::game::Screen;
use sunrise_gameplay_common::game::SideGame as _;
use winit::dpi::PhysicalSize;
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::event_loop::EventLoop;
use winit::keyboard::KeyCode;
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay::game::native_entity_refs::tests::run_fresh_cases,
};

#[path = "screen_widgets_input_tests_client.rs"]
pub(crate) mod input_routing;

/// Attach a hidden offscreen window and renderer to `game` so screen hooks, `mod_screen_open`,
/// and real `WindowEvent` input paths execute end to end. Returns the `EventLoop` (kept alive
/// for the test's duration) and `WindowId`.
pub(crate) fn attach_offscreen_window(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) -> (EventLoop<()>, winit::window::WindowId) {
    let (event_loop, window) =
        sunrise_client_gameplay::game::native_entity_refs::tests::test_window([640, 480]);
    let id = window.id();
    game.options.offscreen = true;
    game.client.settings.gui_scale = 1;
    game.client.window.0 = Some(window.clone());
    {
        let renderer = game.new_renderer(window).unwrap();
        game.set_renderer(renderer);
    }
    game.client.title.0 = None;
    lp.common
        .pl
        .player
        .set_live(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            sunrise_core::geometry::Vec3::ZERO,
        ));
    game.client.focused = true;
    (event_loop, id)
}

/// Button `on_press` & synchronous screen transitions (Audit [86]):
/// - Pressing a button mutates its `ButtonState` (`label`, `active`).
/// - Enter and Space activate a focused button.
/// - `host.mod_screen_open("mod_b")` inside a `mod_a` button `on_press` runs synchronously with
///   no borrow panic, switches to `mod_b`, mounts `mod_b`'s widgets, disposes the extracted
///   `mod_a` button, and never overwrites `mod_b`'s widget table.
/// - `host.close_screen()` inside a button `on_press` closes synchronously to `Playing`.
#[test]
#[ignore = "daily"]
fn button_on_press_state_mutation_keyboard_and_synchronous_transitions() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::button_on_press_state_mutation_keyboard_and_synchronous_transitions",
        "SUNRISE_WIDGETS_BUTTON_TRANSITION_CHILD",
        &["window"],
    ) {
        return;
    }

    struct ModA {
        log: Arc<Mutex<Vec<String>>>,
        mod_a_btn_drops: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for ModA {
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if host.mod_screen() != Some("mod_a") {
                return;
            }
            let log_toggle = self.log.clone();
            let toggle_id = event.widgets.add_button(Button::new(
                [20.0, 20.0, 100.0, 20.0],
                ApiText::literal("Count 0"),
                move |state, _host| {
                    let was_initial = state.message == ApiText::literal("Count 0");
                    log_toggle
                        .lock()
                        .unwrap()
                        .push(format!("toggle:{was_initial}"));
                    state.message = ApiText::literal("Count 1");
                    state.active = false;
                },
            ));
            let log_kb = self.log.clone();
            let kb_id = event.widgets.add_button(Button::new(
                [20.0, 50.0, 100.0, 20.0],
                ApiText::literal("Keyboard"),
                move |state, _host| {
                    log_kb.lock().unwrap().push("kb_pressed".into());
                    state.rect[2] = if state.message == ApiText::literal("Keyboard") {
                        f32::INFINITY
                    } else {
                        i32::MAX as f32
                    };
                    state.message = ApiText::literal("KB Done");
                },
            ));
            let log_switch = self.log.clone();
            let switch_drop = DropCounter(self.mod_a_btn_drops.clone());
            event.widgets.add_button(Button::new(
                [20.0, 80.0, 100.0, 20.0],
                ApiText::literal("To B"),
                move |_state, host| {
                    let _ = &switch_drop;
                    let opened = host.mod_screen_open("mod_b");
                    log_switch
                        .lock()
                        .unwrap()
                        .push(format!("switch_to_b:{opened}:{:?}", host.mod_screen()));
                },
            ));
            let invalid = event.widgets.add_button(Button::new(
                [f32::NAN, 20.0, 100.0, 20.0],
                ApiText::literal("Not mounted"),
                |_, _| {},
            ));
            assert!(!event.widgets.remove(invalid));
            let _ = toggle_id;
            assert!(event.widgets.set_initial_focus(kb_id));
        }
    }

    struct ModB {
        log: Arc<Mutex<Vec<String>>>,
        mod_b_btn_drops: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for ModB {
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if host.mod_screen() != Some("mod_b") {
                return;
            }
            self.log.lock().unwrap().push("init_mod_b".into());
            let log_b = self.log.clone();
            let drop_b = DropCounter(self.mod_b_btn_drops.clone());
            let close_id = event.widgets.add_button(Button::new(
                [20.0, 80.0, 100.0, 20.0],
                ApiText::literal("Close B"),
                move |_state, host| {
                    let _ = &drop_b;
                    let closed = host.close_screen();
                    log_b
                        .lock()
                        .unwrap()
                        .push(format!("close_b:{closed}:{:?}", host.mod_screen()));
                },
            ));
            assert!(event.widgets.set_initial_focus(close_id));
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let mod_a_btn_drops = Arc::new(AtomicUsize::new(0));
    let mod_b_btn_drops = Arc::new(AtomicUsize::new(0));
    let mods: Arc<[ModEntry]> = vec![
        ModEntry::new(
            "mod_a",
            Box::new(ModA {
                log: log.clone(),
                mod_a_btn_drops: mod_a_btn_drops.clone(),
            }),
        ),
        ModEntry::new(
            "mod_b",
            Box::new(ModB {
                log: log.clone(),
                mod_b_btn_drops: mod_b_btn_drops.clone(),
            }),
        ),
    ]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                assert!(game.mod_screen_open(lp, "mod_a"));

                // Enter and Space activate the initially focused button.
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Enter, false, 0));
                assert_eq!(
                    game.mounted_widget_targets()[1].rect,
                    [20.0, 50.0, 100.0, 20.0]
                );
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Space, false, 0));
                assert_eq!(game.mounted_widget_targets()[1].rect[2], i32::MAX as f32);
                let mut batch = HudBatch::scratch([640, 480]);
                game.draw_mounted_screen_widgets(lp, &mut batch);
                assert!(!batch.vertices.is_empty());
                assert!(
                    batch
                        .vertices
                        .iter()
                        .all(|vertex| vertex.pos.into_iter().all(f32::is_finite))
                );
                assert_eq!(take_log(&log), vec!["kb_pressed", "kb_pressed"]);

                // Clicking the toggle button mutates its ButtonState (label + active = false).
                move_mouse(game, lp, win_id, 50.0, 30.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(take_log(&log), vec!["toggle:true"]);
                // Second click does nothing because the button disabled itself.
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(take_log(&log).is_empty());

                // Clicking "To B" calls host.mod_screen_open("mod_b") synchronously inside on_press.
                move_mouse(game, lp, win_id, 50.0, 90.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(game.client.screen, Screen::Mod);
                assert_eq!(game.mod_screen(), Some("mod_b"));
                assert_eq!(
                    take_log(&log),
                    vec!["init_mod_b", "switch_to_b:true:Some(\"mod_b\")"]
                );
                // Extracted mod_a button was disposed rather than written back into mod_b's table.
                assert_eq!(mod_a_btn_drops.load(Ordering::SeqCst), 1);
                assert_eq!(game.client.screen_state.0.widgets.len(), 1);
                assert_eq!(mod_b_btn_drops.load(Ordering::SeqCst), 0);

                // Pressing Enter on mod_b's focused button calls host.close_screen() synchronously.
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Enter, false, 0));
                assert_eq!(game.client.screen, Screen::Playing);
                assert_eq!(game.mod_screen(), None);
                assert_eq!(take_log(&log), vec!["close_b:true:None"]);
                assert_eq!(mod_b_btn_drops.load(Ordering::SeqCst), 1);
                assert!(game.client.screen_state.0.widgets.is_empty());
            });
        });
    });
}

/// Open `ScreenWidget` full callback surface & per-widget panic isolation:
/// - Verifies `render`, `mouse_clicked` (including `double_click`), `mouse_dragged`,
///   `mouse_released`, `mouse_scrolled`, `key_pressed`, `key_released`, `char_typed`, and
///   `set_focused`.
/// - Panics in a button `on_press`, a text field `on_change`, and a custom `ScreenWidget`
///   disable ONLY the panicking widget, queue `HookPanicReport`s, and leave sibling widgets
///   working.
/// - A non-panic refusal (`host.mod_screen_open(...)` returning `false`) does NOT disable the
///   widget.
#[test]
#[ignore = "daily"]
fn custom_screen_widget_callbacks_and_per_widget_panic_isolation() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::custom_screen_widget_callbacks_and_per_widget_panic_isolation",
        "SUNRISE_WIDGETS_CUSTOM_PANIC_CHILD",
        &["window"],
    ) {
        return;
    }

    struct RecordingWidget {
        bounds: [f32; 4],
        log: Arc<Mutex<Vec<String>>>,
        panic_on_click: Arc<AtomicBool>,
    }

    impl ScreenWidget for RecordingWidget {
        fn bounds(&self) -> [f32; 4] {
            self.bounds
        }
        fn render(
            &mut self,
            _host: &dyn ClientHost,
            draw: &mut dyn DrawContext,
            mouse: [f32; 2],
            hovered: bool,
            focused: bool,
            _partial_tick: f32,
        ) {
            draw.fill(self.bounds, 0xFF22_4466);
            self.log.lock().unwrap().push(format!(
                "render:{:.0},{:.0}:{hovered}:{focused}",
                mouse[0], mouse[1]
            ));
        }
        fn mouse_clicked(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            button: i32,
            _modifiers: u32,
            double_click: bool,
        ) -> bool {
            if self.panic_on_click.load(Ordering::SeqCst) {
                panic!("custom widget boom");
            }
            self.log
                .lock()
                .unwrap()
                .push(format!("click:{button}:{double_click}"));
            true
        }
        fn mouse_dragged(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            button: i32,
            delta: [f32; 2],
            _modifiers: u32,
        ) -> bool {
            self.log
                .lock()
                .unwrap()
                .push(format!("drag:{button}:{:.0},{:.0}", delta[0], delta[1]));
            true
        }
        fn mouse_released(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            button: i32,
            _modifiers: u32,
        ) -> bool {
            self.log.lock().unwrap().push(format!("release:{button}"));
            true
        }
        fn mouse_scrolled(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            scroll: [f64; 2],
            _modifiers: u32,
        ) -> bool {
            self.log
                .lock()
                .unwrap()
                .push(format!("scroll:{:.0},{:.0}", scroll[0], scroll[1]));
            true
        }
        fn key_pressed(
            &mut self,
            host: &mut dyn ClientHost,
            key: &str,
            repeat: bool,
            _modifiers: u32,
        ) -> bool {
            self.log
                .lock()
                .unwrap()
                .push(format!("key_down:{key}:{repeat}"));
            if key == "key.keyboard.x" {
                host.close_screen();
            }
            true
        }
        fn key_released(&mut self, _host: &mut dyn ClientHost, key: &str, _modifiers: u32) -> bool {
            self.log.lock().unwrap().push(format!("key_up:{key}"));
            true
        }
        fn char_typed(&mut self, _host: &mut dyn ClientHost, c: char, _modifiers: u32) -> bool {
            self.log.lock().unwrap().push(format!("char:{c}"));
            true
        }
        fn set_focused(&mut self, focused: bool) {
            self.log.lock().unwrap().push(format!("focus:{focused}"));
        }
    }

    struct PanicMod {
        log: Arc<Mutex<Vec<String>>>,
        panic_custom: Arc<AtomicBool>,
        block_open: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for PanicMod {
        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            if self.block_open.load(Ordering::SeqCst) && event.new.id == "mod" {
                Some(ScreenOpening::Cancel)
            } else {
                None
            }
        }

        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if host.mod_screen() != Some("panic_mod") {
                return;
            }
            // 0: Recording custom widget (can panic on click once armed)
            event.widgets.add_widget(Box::new(RecordingWidget {
                bounds: [20.0, 20.0, 80.0, 20.0],
                log: self.log.clone(),
                panic_on_click: self.panic_custom.clone(),
            }));
            // 1: Panicking button
            event.widgets.add_button(Button::new(
                [20.0, 50.0, 80.0, 20.0],
                ApiText::literal("BoomBtn"),
                |_state, _host| {
                    panic!("button boom");
                },
            ));
            // 2: Panicking text field
            event
                .widgets
                .add_text_field(TextField::new([20.0, 80.0, 80.0, 20.0], 16).on_change(
                    |_text, _host| {
                        panic!("textfield boom");
                    },
                ));
            // 3: Healthy sibling button that also exercises a non-panic refusal (`mod_screen_open` -> false)
            let log_sibling = self.log.clone();
            event.widgets.add_button(Button::new(
                [20.0, 110.0, 80.0, 20.0],
                ApiText::literal("Sibling"),
                move |_state, host| {
                    let opened = host.mod_screen_open("other_mod");
                    log_sibling
                        .lock()
                        .unwrap()
                        .push(format!("sibling_open:{opened}"));
                },
            ));
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let panic_custom = Arc::new(AtomicBool::new(false));
    let block_open = Arc::new(AtomicBool::new(false));
    let mods: Arc<[ModEntry]> = vec![ModEntry::new(
        "panic_mod",
        Box::new(PanicMod {
            log: log.clone(),
            panic_custom: panic_custom.clone(),
            block_open: block_open.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                let _ = mod_api::__private::take_hook_panics();
                assert!(game.mod_screen_open(lp, "panic_mod"));

                // Exercise every ScreenWidget callback on the recording widget.
                move_mouse(game, lp, win_id, 40.0, 30.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                move_mouse(game, lp, win_id, 55.0, 30.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                // Second click within 250ms delivers double_click = true.
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                send_scroll(game, lp, win_id, 0.0, 1.0);
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::KeyG, false, 0));
                assert!(game.mounted_widget_key_released(lp, KeyCode::KeyG, 0));
                assert!(game.mounted_widget_char_typed(lp, 'g', 0));
                let mut batch = HudBatch::scratch([640, 480]);
                game.draw_mounted_screen_widgets(lp, &mut batch);

                let events = take_log(&log);
                assert!(events.iter().any(|e| e == "click:0:false"), "{events:?}");
                assert!(events.iter().any(|e| e == "focus:true"), "{events:?}");
                assert!(events.iter().any(|e| e == "drag:0:15,0"), "{events:?}");
                assert!(events.iter().any(|e| e == "release:0"), "{events:?}");
                assert!(events.iter().any(|e| e == "click:0:true"), "{events:?}");
                assert!(
                    events.iter().any(|e| e.starts_with("scroll:0,")),
                    "{events:?}"
                );
                assert!(
                    events.iter().any(|e| e == "key_down:key.keyboard.g:false"),
                    "{events:?}"
                );
                assert!(
                    events.iter().any(|e| e == "key_up:key.keyboard.g"),
                    "{events:?}"
                );
                assert!(events.iter().any(|e| e == "char:g"), "{events:?}");
                assert!(
                    events.iter().any(|e| e == "render:55,30:true:true"),
                    "{events:?}"
                );

                // The focused custom child is blurred on a rebuild, on close, and
                // when temporarily extracted if it closes the screen itself.
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(800, 600)),
                    InputOrigin::User,
                );
                assert_eq!(take_log(&log), ["focus:false"]);
                // Match the offscreen window's 640x480 inner size again so pointer projection stays 1:1.
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(640, 480)),
                    InputOrigin::User,
                );
                assert!(take_log(&log).is_empty());
                game.sync_mounted_focus(game.mounted_widget_targets()[0]);
                assert!(game.close_screen(lp));
                assert_eq!(take_log(&log), ["focus:true", "focus:false"]);
                assert!(game.mod_screen_open(lp, "panic_mod"));
                game.sync_mounted_focus(game.mounted_widget_targets()[0]);
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::KeyX, false, 0));
                assert_eq!(game.client.screen, Screen::Playing);
                assert_eq!(
                    take_log(&log),
                    ["focus:true", "key_down:key.keyboard.x:false", "focus:false"]
                );
                assert!(game.mod_screen_open(lp, "panic_mod"));

                // 1) Panic in Button on_press disables only the button and queues a panic notice.
                move_mouse(game, lp, win_id, 40.0, 60.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(game.client.screen_state.0.widgets.is_disabled(1));

                // 2) Panic in TextField on_change disables only the text field.
                move_mouse(game, lp, win_id, 40.0, 90.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(game.mounted_widget_char_typed(lp, 'a', 0));
                assert!(game.client.screen_state.0.widgets.is_disabled(2));

                // 3) Panic in custom ScreenWidget mouse_clicked disables only the custom widget.
                panic_custom.store(true, Ordering::SeqCst);
                move_mouse(game, lp, win_id, 40.0, 30.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(game.client.screen_state.0.widgets.is_disabled(0));

                let notices = mod_api::__private::take_hook_panics();
                assert_eq!(notices.len(), 3, "{notices:?}");
                assert!(notices.iter().any(|n| n.hook == "button_press"));
                assert!(notices.iter().any(|n| n.hook == "text_field_change"));
                assert!(
                    notices
                        .iter()
                        .any(|n| n.hook == "screen_widget_mouse_clicked")
                );

                // 4) Healthy sibling keeps working; non-panic refusal (`mod_screen_open` returning false)
                // does NOT disable the widget and queues no panic notice.
                block_open.store(true, Ordering::SeqCst);
                take_log(&log);
                move_mouse(game, lp, win_id, 40.0, 120.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(
                    take_log(&log),
                    vec!["sibling_open:false", "sibling_open:false"]
                );
                assert!(!game.client.screen_state.0.widgets.is_disabled(3));
                assert!(mod_api::__private::take_hook_panics().is_empty());
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn init_post_edits_ordered_children_and_discards_a_failed_stage() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::init_post_edits_ordered_children_and_discards_a_failed_stage",
        "SUNRISE_WIDGETS_EDIT_CHILD",
        &["window"],
    ) {
        return;
    }

    struct EditChildren {
        stage: u8,
        log: Arc<Mutex<Vec<String>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for EditChildren {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            let widgets = &mut *event.widgets;
            let resume_label = ApiText::translate("menu.returnToGame", vec![]);
            let prior_label = ApiText::literal("Prior mount");
            let replacement_label = ApiText::literal("Replacement");
            match self.stage {
                0 => {
                    assert_eq!(widgets.children()[0].message.as_ref(), Some(&resume_label));
                    let prior = widgets.add_button(Button::new(
                        [20.0, 20.0, 80.0, 20.0],
                        prior_label,
                        |_, _| {},
                    ));
                    widgets.set_initial_focus(prior);
                    self.log.lock().unwrap().push("added".into());
                }
                1 => {
                    let prior = widgets.children().last().unwrap().id;
                    assert_eq!(
                        widgets.children().last().unwrap().message.as_ref(),
                        Some(&prior_label)
                    );
                    let resume = widgets.children()[0].id;
                    assert!(widgets.remove(resume));
                    assert!(widgets.remove(prior));
                    widgets.add_button(Button::inactive(
                        [20.0, 20.0, 80.0, 20.0],
                        ApiText::literal("Failed"),
                    ));
                    self.log.lock().unwrap().push("about to panic".into());
                    panic!("discard both removals and the new mount");
                }
                2 => {
                    let resume = &widgets.children()[0];
                    assert_eq!(resume.message.as_ref(), Some(&resume_label));
                    let (id, rect) = (resume.id, resume.rect);
                    assert_eq!(
                        widgets.children().last().unwrap().message.as_ref(),
                        Some(&prior_label)
                    );
                    let prior = widgets.children().last().unwrap().id;
                    assert!(widgets.remove(id));
                    assert!(widgets.remove(prior));
                    assert!(!widgets.remove(id));
                    let log = self.log.clone();
                    widgets.add_button(Button::new(rect, replacement_label, move |_, _| {
                        log.lock().unwrap().push("replacement pressed".into());
                    }));
                }
                _ => {
                    let children = widgets.children();
                    assert!(children.iter().all(|child| {
                        child
                            .message
                            .as_ref()
                            .is_none_or(|label| label != &resume_label && label != &prior_label)
                    }));
                    assert_eq!(
                        children.last().unwrap().message.as_ref(),
                        Some(&replacement_label)
                    );
                    self.log.lock().unwrap().push("published".into());
                }
            }
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let mods: Vec<_> = ["child_a", "child_b", "child_c", "child_d"]
        .into_iter()
        .enumerate()
        .map(|(stage, id)| {
            ModEntry::new(
                id,
                Box::new(EditChildren {
                    stage: stage as u8,
                    log: log.clone(),
                }),
            )
        })
        .collect();
    with_mods(mods.into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                assert_eq!(take_log(&log), ["added", "about to panic", "published"]);
                assert_eq!(game.client.screen_state.0.widgets.len(), 1);
                assert!(!game.client.screen_state.0.widgets.has_focus());
                let resume_label = ApiText::translate("menu.returnToGame", vec![]);
                let options_label = ApiText::translate("menu.options", vec![]);
                {
                    let mut host = game.at(lp);
                    let live = host.screen_widgets().expect("pause screen is open");
                    assert!(
                        live.children()
                            .iter()
                            .all(|child| child.message.as_ref() != Some(&resume_label))
                    );
                    assert!(
                        live.children()
                            .iter()
                            .any(|child| child.message.as_ref() == Some(&options_label))
                    );
                }
                let [x, y, _, _] = game.mounted_widget_targets()[0].rect;
                move_mouse(game, lp, win_id, f64::from(x + 5.0), f64::from(y + 5.0));
                assert!(
                    !game.pause_click(lp).unwrap(),
                    "removed vanilla action must not activate"
                );
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(game.client.screen, Screen::Paused);
                assert_eq!(take_log(&log), ["replacement pressed"]);
                let notices = mod_api::__private::take_hook_panics();
                assert_eq!(notices.len(), 1);
                assert_eq!(notices[0].mod_id, "child_b");
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn mounted_button_sprites_keep_their_pixels_and_accessibility() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::mounted_button_sprites_keep_their_pixels_and_accessibility",
        "SUNRISE_WIDGET_SPRITES_CHILD",
        &["sprites"],
    ) {
        return;
    }
    use mod_api::client::widgets::ButtonSprites;
    use sunrise_client::{
        font::Patch,
        gfx::entity_pixel_test::render_hud,
        hud::{GuiSprite, Rect},
        widgets::{self, Cursor, Kind, ScreenInfo, What},
    };

    const SIZE: [u32; 2] = [320, 240];
    const COUNT: usize = 50;
    fn bounds(i: usize) -> [f32; 4] {
        [
            10.0 + (i % 10) as f32 * 20.0,
            10.0 + (i / 10) as f32 * 20.0,
            14.0,
            15.0,
        ]
    }
    fn sprite(i: usize, state: u8) -> String {
        format!("fixture:button/{i}/{state}")
    }
    let color = |i: usize, state: u8| [64 + i as u8, 16 + state * 80, 230, 255];

    struct SpriteMod(Arc<Mutex<Vec<usize>>>);
    #[mod_api::__subscriptions]
    impl Hooks for SpriteMod {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "mod" {
                return;
            }
            for i in 0..COUNT {
                let mut art = ButtonSprites::new(sprite(i, 0));
                art.highlighted = Some(sprite(i, 1));
                art.disabled = Some(sprite(i, 2));
                let log = self.0.clone();
                event.widgets.add_button(
                    Button::new(bounds(i), ApiText::literal("iii"), move |_, _| {
                        log.lock().unwrap().push(i);
                    })
                    .active(i != 1)
                    .sprites(art),
                );
            }
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "sprite_fixture",
            Box::new(SpriteMod(log.clone())),
        )]
        .into(),
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                let (_event_loop, _win_id) = attach_offscreen_window(game, lp);
                let atlas = &mut game.client.gui.atlas;
                let slot = atlas.sprites["sunrise/skin0"];
                let (aw, ah) = (atlas.width as f32, atlas.height as f32);
                let [ox, oy] = [(slot.u0 * aw).round() as u32, (slot.v0 * ah).round() as u32];
                let mut palette = Vec::new();
                for state in 0..3 {
                    for i in 0..COUNT {
                        let x = ox + i as u32;
                        let y = oy + u32::from(state);
                        palette.extend(color(i, state));
                        atlas.gui.insert(
                            sprite(i, state),
                            GuiSprite::Present {
                                rect: Rect {
                                    u0: x as f32 / aw,
                                    v0: y as f32 / ah,
                                    u1: (x + 1) as f32 / aw,
                                    v1: (y + 1) as f32 / ah,
                                    w: 1,
                                    h: 1,
                                },
                                scaling: None,
                            },
                        );
                    }
                }
                let patch = Patch {
                    x: ox,
                    y: oy,
                    width: COUNT as u32,
                    height: 3,
                    rgba: palette,
                };
                let pixel = |pixels: &[u8], [x, y, _, _]: [f32; 4]| {
                    let at = (((y as u32 + 1) * SIZE[0] + x as u32 + 1) * 4) as usize;
                    <[u8; 4]>::try_from(&pixels[at..at + 4]).unwrap()
                };
                let mut stock = HudBatch::scratch(SIZE);
                for i in 0..COUNT {
                    let [x, y, w, h] = bounds(i);
                    sunrise_client::ui::button(
                        &mut stock,
                        &game.client.gui.atlas,
                        x,
                        y,
                        w,
                        h,
                        &sunrise_game_data::text::Text::literal("iii"),
                        i != 1,
                        false,
                    );
                }
                widgets::end_frame(1);
                let stock = render_hud(&stock, &game.client.gui.atlas, SIZE).unwrap();
                assert!(game.mod_screen_open(lp, "sprite_fixture"));
                let frame = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>, lp: &mut sunrise_client_gameplay::game::ClientTurn,
                             at,
                             serial| {
                    game.client.cursor = at;
                    let mut batch = HudBatch::scratch(SIZE);
                    batch.patches.push(patch.clone());
                    widgets::begin_screen(|| ScreenInfo::new("fixture", "Mounted sprite buttons"));
                    game.draw_mounted_screen_widgets(lp, &mut batch);
                    widgets::end_frame(serial);
                    render_hud(&batch, &game.client.gui.atlas, SIZE).unwrap()
                };
                let custom = frame(game, lp, (1.0, 1.0), 2);
                for i in 0..COUNT {
                    let expected = color(i, if i == 1 { 2 } else { 0 });
                    assert_eq!(pixel(&custom, bounds(i)), expected);
                    assert_ne!(pixel(&stock, bounds(i)), expected);
                }
                for (i, (a, b)) in custom
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(stock.as_chunks::<4>().0)
                    .enumerate()
                {
                    let (x, y) = ((i as u32 % SIZE[0]) as f32, (i as u32 / SIZE[0]) as f32);
                    if !(0..COUNT).any(|n| {
                        let [l, t, w, h] = bounds(n);
                        (l..l + w).contains(&x) && (t..t + h).contains(&y)
                    }) {
                        assert_eq!(a, b, "outside mounted buttons at {x},{y}");
                    }
                }
                let buttons = widgets::last_labelled();
                assert_eq!(buttons.len(), COUNT);
                for (i, button) in buttons.iter().enumerate() {
                    assert_eq!([button.x, button.y, button.w, button.h], bounds(i));
                    assert_eq!(button.enabled, i != 1);
                    assert!(matches!(button.kind, Kind::Mounted { field: false, .. }));
                }

                let hovered = frame(game, lp, (11.0, 11.0), 3);
                assert_eq!(pixel(&hovered, bounds(0)), color(0, 1));
                assert_eq!(widgets::take_cursor(), Cursor::PointingHand);
                let disabled = frame(game, lp, (31.0, 11.0), 4);
                assert_eq!(pixel(&disabled, bounds(1)), color(1, 2));
                assert!(!game.mounted_widget_mouse_clicked(lp, [31.0, 11.0], 0, 0, false));
                assert!(game.mounted_widget_mouse_clicked(lp, [11.0, 11.0], 0, 0, false));
                assert!(game.mounted_widget_mouse_released(lp, [11.0, 11.0], 0, 0));
                assert!(game.key_focus_key(lp, &NoLoop, KeyCode::Tab).is_some());
                assert_eq!(game.client.screen_state.0.widgets.focused_index(), Some(2));

                let _ = widgets::take_cursor();
                widgets::set_narrating(true);
                let focused = frame(game, lp, (1.0, 1.0), 5);
                widgets::set_narrating(false);
                assert_eq!(widgets::take_cursor(), Cursor::Arrow);
                assert_eq!(pixel(&focused, bounds(2)), color(2, 1));
                let narration = widgets::take_last_narration();
                assert_eq!(narration.items.len(), COUNT);
                assert!(
                    matches!(&narration.items[2].what, What::Button { message, active: true } if message == "iii")
                );
                assert_eq!(narration.items[2].hovered, Some(true));
                assert!(
                    narration
                        .items
                        .iter()
                        .enumerate()
                        .all(|(i, item)| item.hovered == Some(i == 2))
                );
                assert_eq!(narration.items[2].rect, bounds(2));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Enter, false, 0));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Space, false, 0));
                assert_eq!(*log.lock().unwrap(), [0, 2, 2]);
            });
            });
        },
    );
}

#[test]
#[ignore = "daily"]
fn mounted_widgets_draw_as_the_games_own() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::mounted_widgets_draw_as_the_games_own",
        "SUNRISE_WIDGET_STOCK_ART_CHILD",
        &["stock"],
    ) {
        return;
    }
    use std::time::{Duration, Instant};
    use sunrise_client_gameplay::game::screen_widgets::MountedWidgetKind;
    const LONG: &str = "a long name that does not fit in sixty pixels";
    struct StockWidgets;
    #[mod_api::__subscriptions]
    impl Hooks for StockWidgets {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            event.widgets.add_button(Button::new(
                [10.0, 10.0, 100.0, 20.0],
                ApiText::literal("Done"),
                |_, _| {},
            ));
            let field = event
                .widgets
                .add_text_field(TextField::new([10.0, 40.0, 60.0, 20.0], 64).value(LONG));
            event.widgets.set_initial_focus(field);
        }
    }
    with_mods(
        vec![ModEntry::new("stock_widgets", Box::new(StockWidgets))].into(),
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    game.set_screen(lp, Screen::Paused);
                    game.client.cursor = (11.0, 11.0);
                    let focus_time = Instant::now();
                    game.with_mounted_widget(1, |_, entry| {
                        let MountedWidgetKind::TextField { edit_box, .. } = &mut entry.kind else {
                            panic!("expected the initialized text field")
                        };
                        edit_box.reset_blink_at(focus_time);
                    });
                    let visible_at = focus_time + Duration::from_millis(299);
                    let mut ours = HudBatch::scratch([320, 240]);
                    game.draw_mounted_screen_widgets_at(lp, &mut ours, visible_at);
                    let mut stock = HudBatch::scratch([320, 240]);
                    sunrise_client::ui::button(
                        &mut stock,
                        &game.client.gui.atlas,
                        10.0,
                        10.0,
                        100.0,
                        20.0,
                        &sunrise_game_data::text::Text::literal("Done"),
                        true,
                        true,
                    );
                    let n = stock.vertices.len();
                    assert!(n > 0);
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&ours.vertices[..n]),
                        bytemuck::cast_slice::<_, u8>(&stock.vertices)
                    );

                    let mut stock_field = sunrise_client::ui::EditBox::new(10.0, 40.0, 60.0, 20.0);
                    stock_field.max_length = 64;
                    stock_field.set_value(LONG);
                    stock_field.focused = true;
                    stock_field.reset_blink_at(focus_time);
                    stock_field.draw_at(&mut stock, &game.client.gui.atlas, None, visible_at);
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&ours.vertices),
                        bytemuck::cast_slice::<_, u8>(&stock.vertices)
                    );

                    // Independent literal foreground glyph origins for "ixty pixels" + "_" caret in
                    // vanilla 26.3's ascii.png inside [10, 40, 60, 20] (inner width 52, text_x = 14,
                    // text_y = 46): widths i=2, x=6, t=4, y=6, space=4, p=6, i=2, x=6, e=6, l=3, s=6
                    // (total 51 <= 52, scrolled to index 34), caret "_" at 14 + 51 + 1 = 66.
                    const EXPECTED_FOREGROUND_ORIGINS: [[f32; 2]; 11] = [
                        [14.0, 46.0],
                        [16.0, 46.0],
                        [22.0, 46.0],
                        [26.0, 46.0],
                        [36.0, 46.0],
                        [42.0, 46.0],
                        [44.0, 46.0],
                        [50.0, 46.0],
                        [56.0, 46.0],
                        [59.0, 46.0],
                        [66.0, 46.0],
                    ];
                    let fg_color = sunrise_client::hud::rgba(224, 224, 224, 255);
                    let shadow_color = sunrise_client::hud::rgba(56, 56, 56, 255);
                    let field_text_verts: Vec<_> = ours.vertices[n..]
                        .iter()
                        .copied()
                        .filter(|v| v.text == 1)
                        .collect();
                    assert_eq!(
                        field_text_verts.len(),
                        EXPECTED_FOREGROUND_ORIGINS.len() * 12
                    );
                    let mut fg_origins = Vec::new();
                    let mut shadow_origins = Vec::new();
                    for quad in field_text_verts.as_chunks::<6>().0 {
                        if quad[0].color == fg_color {
                            fg_origins.push(quad[0].pos);
                        } else if quad[0].color == shadow_color {
                            shadow_origins.push(quad[0].pos);
                        } else {
                            panic!("unexpected text quad color: {:#010x}", quad[0].color);
                        }
                    }
                    assert_eq!(fg_origins, EXPECTED_FOREGROUND_ORIGINS);
                    assert_eq!(
                        shadow_origins,
                        EXPECTED_FOREGROUND_ORIGINS.map(|[x, y]| [x + 1.0, y + 1.0])
                    );

                    let mut hidden = HudBatch::scratch([320, 240]);
                    let hidden_at = focus_time + Duration::from_millis(300);
                    game.draw_mounted_screen_widgets_at(lp, &mut hidden, hidden_at);
                    // The final glyph and its shadow disappear at the phase boundary.
                    assert_eq!(
                        hidden.vertices.iter().filter(|v| v.text == 1).count() + 12,
                        ours.vertices.iter().filter(|v| v.text == 1).count(),
                    );

                    assert!(game.mounted_widget_mouse_clicked(lp, [16.0, 50.0], 0, 0, false));
                    assert_eq!(game.mounted_focused_text_edit(lp, None).unwrap().cursor, 35);
                    assert!(game.mounted_widget_mouse_clicked(lp, [36.0, 50.0], 0, 0, false));
                    assert_eq!(game.mounted_focused_text_edit(lp, None).unwrap().cursor, 39);
                });
            });
        },
    );
}

/// Mounting at Init & lifecycle: `add_button`, `add_text_field`, `add_widget` assign distinct
/// `ScreenWidgetId`s; `set_initial_focus` focuses the requested widget; `remove` drops removed
/// widgets during init; closing or resizing disposes mounted widgets via `Drop` and clears
/// focus/drag state.
#[test]
#[ignore = "daily"]
fn mounting_lifecycle_focus_remove_resize_and_close_dispose() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::mounting_lifecycle_focus_remove_resize_and_close_dispose",
        "SUNRISE_WIDGETS_LIFECYCLE_CHILD",
        &["window"],
    ) {
        return;
    }

    struct DummyCustom {
        bounds: [f32; 4],
        _drop: DropCounter,
    }
    impl ScreenWidget for DummyCustom {
        fn bounds(&self) -> [f32; 4] {
            self.bounds
        }
    }

    struct MountMod {
        drops: Arc<AtomicUsize>,
        ids: Arc<Mutex<Vec<ScreenWidgetId>>>,
        focus_results: Arc<Mutex<Vec<bool>>>,
        remove_results: Arc<Mutex<Vec<bool>>>,
        init_count: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for MountMod {
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id == "options" {
                self.init_count.fetch_add(1, Ordering::SeqCst);
                let field = event
                    .widgets
                    .add_text_field(TextField::new([10.0, 40.0, 120.0, 20.0], 32));
                assert!(event.widgets.set_initial_focus(field));
                return;
            }
            if host.mod_screen() != Some("mount_mod") {
                return;
            }
            self.init_count.fetch_add(1, Ordering::SeqCst);
            let btn_drop = DropCounter(self.drops.clone());
            let btn_id = event.widgets.add_button(Button::new(
                [10.0, 10.0, 80.0, 20.0],
                ApiText::literal("Btn"),
                move |_state, _host| {
                    let _ = &btn_drop;
                },
            ));
            let tf_drop = DropCounter(self.drops.clone());
            let tf_id = event.widgets.add_text_field(
                TextField::new([10.0, 40.0, 120.0, 20.0], 32).on_change(move |_text, _host| {
                    let _ = &tf_drop;
                }),
            );
            let removed_drop = DropCounter(self.drops.clone());
            let removed_id = event.widgets.add_widget(Box::new(DummyCustom {
                bounds: [10.0, 70.0, 40.0, 20.0],
                _drop: removed_drop,
            }));
            let kept_id = event.widgets.add_widget(Box::new(DummyCustom {
                bounds: [60.0, 70.0, 40.0, 20.0],
                _drop: DropCounter(self.drops.clone()),
            }));
            let inactive_id = event.widgets.add_button(Button::inactive(
                [10.0, 100.0, 80.0, 20.0],
                ApiText::literal("Off"),
            ));

            self.ids
                .lock()
                .unwrap()
                .extend([btn_id, tf_id, removed_id, kept_id, inactive_id]);

            let removed_first = event.widgets.remove(removed_id);
            let removed_again = event.widgets.remove(removed_id);
            self.remove_results
                .lock()
                .unwrap()
                .extend([removed_first, removed_again]);

            let focus_removed = event.widgets.set_initial_focus(removed_id);
            let focus_inactive = event.widgets.set_initial_focus(inactive_id);
            let focus_tf = event.widgets.set_initial_focus(tf_id);
            self.focus_results
                .lock()
                .unwrap()
                .extend([focus_removed, focus_inactive, focus_tf]);
        }
    }

    struct FailedMount(Arc<AtomicUsize>);
    #[mod_api::__subscriptions]
    impl Hooks for FailedMount {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.mod_screen != Some("mount_mod") {
                return;
            }
            let id = event.widgets.add_widget(Box::new(DummyCustom {
                bounds: [10.0, 10.0, 40.0, 20.0],
                _drop: DropCounter(self.0.clone()),
            }));
            assert!(event.widgets.set_initial_focus(id));
            panic!("widget init failed after registering a child");
        }
    }

    let failed_drops = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let ids = Arc::new(Mutex::new(Vec::new()));
    let focus_results = Arc::new(Mutex::new(Vec::new()));
    let remove_results = Arc::new(Mutex::new(Vec::new()));
    let init_count = Arc::new(AtomicUsize::new(0));
    let mods: Arc<[ModEntry]> = vec![
        ModEntry::new("failed_mount", Box::new(FailedMount(failed_drops.clone()))),
        ModEntry::new(
            "mount_mod",
            Box::new(MountMod {
                drops: drops.clone(),
                ids: ids.clone(),
                focus_results: focus_results.clone(),
                remove_results: remove_results.clone(),
                init_count: init_count.clone(),
            }),
        ),
    ]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);

                assert!(game.mod_screen_open(lp, "mount_mod"));
                assert_eq!(init_count.load(Ordering::SeqCst), 1);
                // The failed listener cannot publish its widget or focus, and the healthy listener
                // still mounts. Its failed stage is disposed and diagnosed exactly once.
                assert_eq!(failed_drops.load(Ordering::SeqCst), 1);
                let notices = mod_api::__private::take_hook_panics();
                assert_eq!(notices.len(), 1);
                assert_eq!(notices[0].mod_id, "failed_mount");
                assert_eq!(notices[0].hook, "screen_init_post");

                // All 5 mounted widgets received distinct ScreenWidgetIds.
                let assigned = std::mem::take(&mut *ids.lock().unwrap());
                assert_eq!(assigned.len(), 5);
                for i in 0..assigned.len() {
                    for j in (i + 1)..assigned.len() {
                        assert_ne!(assigned[i], assigned[j]);
                    }
                }
                assert_eq!(
                    std::mem::take(&mut *remove_results.lock().unwrap()),
                    vec![true, false]
                );
                assert_eq!(
                    std::mem::take(&mut *focus_results.lock().unwrap()),
                    vec![false, false, true]
                );
                // The removed custom widget was dropped immediately during init; 3 live drop counters remain.
                assert_eq!(drops.load(Ordering::SeqCst), 1);
                // 4 entries stay mounted (btn, tf, kept custom, inactive btn) and tf (index 1) has focus.
                assert_eq!(game.client.screen_state.0.widgets.len(), 4);
                assert_eq!(game.client.screen_state.0.widgets.focused_index(), Some(1));

                // Click into the text field to establish drag state, then resize the window.
                move_mouse(game, lp, win_id, 30.0, 50.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                assert_eq!(game.client.screen_state.0.widgets.dragging(), Some((1, 0)));

                let gen_before_resize = game.client.screen_state.0.widgets.generation();
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(800, 600)),
                    InputOrigin::User,
                );
                // No render or observe_screen call between resize and fresh input.
                assert_eq!(init_count.load(Ordering::SeqCst), 2);
                assert_eq!(failed_drops.load(Ordering::SeqCst), 1);
                game.screen_chars_typed(lp, Some("r"));
                assert_eq!(game.mounted_focused_text_edit(lp, None).unwrap().value, "r");
                assert_ne!(
                    game.client.screen_state.0.widgets.generation(),
                    gen_before_resize
                );
                // Prior 3 live drop counters + 1 newly removed drop counter = 5 total drops.
                assert_eq!(drops.load(Ordering::SeqCst), 5);
                // Drag state cleared on rebuild; initial focus re-applied to the newly mounted text field.
                assert_eq!(game.client.screen_state.0.widgets.dragging(), None);
                assert_eq!(game.client.screen_state.0.widgets.focused_index(), Some(1));

                // Closing the screen disposes the remaining 3 widgets and clears focus/drag state.
                assert!(game.close_screen(lp));
                assert_eq!(game.client.screen, Screen::Playing);
                assert_eq!(drops.load(Ordering::SeqCst), 8);
                assert!(game.client.screen_state.0.widgets.is_empty());
                assert_eq!(game.client.screen_state.0.widgets.focused_index(), None);
                assert_eq!(game.client.screen_state.0.widgets.dragging(), None);

                // Options arranges its existing children instead of rebuilding them.
                game.open_options(lp, false);
                let field = game.client.screen_state.0.widgets.focused_id().unwrap();
                assert_eq!(init_count.load(Ordering::SeqCst), 3);
                let mut edit = game.mounted_focused_text_edit(lp, None).unwrap();
                edit.value = "note".to_owned();
                edit.highlight = 1;
                edit.cursor = 3;
                game.mounted_focused_text_edit(lp, Some(&edit)).unwrap();
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(900, 700)),
                    InputOrigin::User,
                );
                assert_eq!(init_count.load(Ordering::SeqCst), 3);
                assert_eq!(game.client.screen_state.0.widgets.focused_id(), Some(field));
                let preserved = game.mounted_focused_text_edit(lp, None).unwrap();
                assert_eq!(preserved.value, "note");
                assert_eq!((preserved.highlight, preserved.cursor), (1, 3));
            });
        });
    });
}

/// Separate input Post & Pre parity + receiving screen:
/// - `MouseButtonPressed.Pre` & `.Post` receive `double_click: bool`.
/// - Button Posts expose the immutable receiver answer and a `TriState` override.
///   Forcing unhandled skips `last_click` recording; forcing handled records it.
/// - A button press transitioning screen A -> screen B (or closing to `Playing`) still fires
///   `MouseButtonPressed.Post` with screen A's `event.screen.id`.
/// - `MouseDragged.Post`, `MouseScrolled.Post`, `CharacterTyped.Post`, `Preedit.Post` fire ONLY
///   when unhandled on the receiving screen (and are non-cancellable notices).
/// - `KeyPressed.Post` and `KeyReleased.Post` fire ONLY when unhandled on the receiving screen,
///   and returning `Flow::Cancel` blocks `mapped_key_event`.
#[test]
#[ignore = "daily"]
fn separate_input_pre_post_parity_and_receiving_screen() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::separate_input_pre_post_parity_and_receiving_screen",
        "SUNRISE_WIDGETS_INPUT_POST_CHILD",
        &["window"],
    ) {
        return;
    }

    struct DragScrollWidget {
        bounds: [f32; 4],
        handle_drag: Arc<AtomicBool>,
        handle_scroll: Arc<AtomicBool>,
        transition_on_drag: Arc<AtomicBool>,
    }

    impl ScreenWidget for DragScrollWidget {
        fn bounds(&self) -> [f32; 4] {
            self.bounds
        }
        fn mouse_clicked(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _button: i32,
            _modifiers: u32,
            _double_click: bool,
        ) -> bool {
            true
        }
        fn mouse_dragged(
            &mut self,
            host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _button: i32,
            _delta: [f32; 2],
            _modifiers: u32,
        ) -> bool {
            if self.transition_on_drag.load(Ordering::SeqCst) {
                assert!(host.mod_screen_open("target_mod"));
                host.close_screen();
                return false;
            }
            self.handle_drag.load(Ordering::SeqCst)
        }
        fn mouse_released(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _button: i32,
            _modifiers: u32,
        ) -> bool {
            true
        }
        fn mouse_scrolled(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _scroll: [f64; 2],
            _modifiers: u32,
        ) -> bool {
            self.handle_scroll.load(Ordering::SeqCst)
        }
    }

    struct DecliningEditor(Arc<Mutex<Vec<String>>>);
    impl ScreenWidget for DecliningEditor {
        fn bounds(&self) -> [f32; 4] {
            [20.0, 20.0, 80.0, 20.0]
        }
        fn char_typed(&mut self, _: &mut dyn ClientHost, c: char, _: u32) -> bool {
            self.0.lock().unwrap().push(format!("editor_char:{c}"));
            c == 'φ'
        }
        fn mouse_clicked(
            &mut self,
            _: &mut dyn ClientHost,
            _: [f32; 2],
            _: i32,
            _: u32,
            _: bool,
        ) -> bool {
            self.0.lock().unwrap().push("editor_click".into());
            true
        }
    }

    struct InputMod {
        log: Arc<Mutex<Vec<String>>>,
        dialog_mount: AtomicUsize,
        veto_dialog: Arc<AtomicBool>,
        override_press_handled: Arc<Mutex<Option<bool>>>,
        override_release_handled: Arc<Mutex<Option<bool>>>,
        cancel_key_post: Arc<AtomicBool>,
        handle_drag: Arc<AtomicBool>,
        handle_scroll: Arc<AtomicBool>,
        transition_on_drag: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for InputMod {
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            match event.screen.id {
                "paused" => {
                    // Button on Paused that transitions to mod screen "target_mod".
                    event.widgets.add_button(Button::new(
                        [20.0, 20.0, 80.0, 20.0],
                        ApiText::literal("To Mod"),
                        |_state, host| {
                            host.mod_screen_open("target_mod");
                        },
                    ));
                }
                "mod" if host.mod_screen() == Some("target_mod") => {
                    // Button on target_mod that closes back to Playing.
                    event.widgets.add_button(Button::new(
                        [20.0, 20.0, 80.0, 20.0],
                        ApiText::literal("Close"),
                        |_state, host| {
                            host.close_screen();
                        },
                    ));
                    event.widgets.add_button(Button::new(
                        [20.0, 100.0, 80.0, 20.0],
                        ApiText::literal("Stay"),
                        |_, _| {},
                    ));
                    // Custom widget for drag/scroll handled vs unhandled checks.
                    event.widgets.add_widget(Box::new(DragScrollWidget {
                        bounds: [20.0, 60.0, 80.0, 20.0],
                        handle_drag: self.handle_drag.clone(),
                        handle_scroll: self.handle_scroll.clone(),
                        transition_on_drag: self.transition_on_drag.clone(),
                    }));
                }
                "dialog" => {
                    let mount = self.dialog_mount.fetch_add(1, Ordering::SeqCst);
                    let log = self.log.clone();
                    let id = event.widgets.add_button(Button::new(
                        [20.0, 20.0, 75.0, 20.0],
                        ApiText::literal("Mounted"),
                        move |_, _| log.lock().unwrap().push(format!("dialog_press:{mount}")),
                    ));
                    event.widgets.set_initial_focus(id);
                }
                "stats" => {
                    let id = event
                        .widgets
                        .add_widget(Box::new(DecliningEditor(self.log.clone())));
                    event.widgets.set_initial_focus(id);
                }
                "link_prompt" => {
                    let a = event
                        .widgets
                        .add_text_field(TextField::new([20.0, 20.0, 80.0, 20.0], 32));
                    event.widgets.add_text_field(
                        TextField::new([20.0, 20.0, 80.0, 20.0], 32).on_change(|text, host| {
                            if text == "switch" {
                                host.mod_screen_open("target_mod");
                            }
                        }),
                    );
                    event.widgets.set_initial_focus(a);
                }
                "chat" => {
                    let field = event
                        .widgets
                        .add_text_field(TextField::new([20.0, 20.0, 80.0, 20.0], 32));
                    event.widgets.set_initial_focus(field);
                }
                _ => {}
            }
        }

        fn screen_mouse_button_pressed_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonPressedPreEvent<'_>,
        ) -> Flow {
            self.log.lock().unwrap().push(format!(
                "press_pre:{}:{}:{}",
                event.screen.id, event.button, event.double_click
            ));
            Flow::Continue
        }

        fn screen_mouse_button_pressed_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonPressedPostEvent<'_>,
        ) {
            self.log.lock().unwrap().push(format!(
                "press_post:{}:{}:{}:{}",
                event.screen.id, event.button, event.double_click, event.was_click_handled
            ));
            if let Some(forced) = *self.override_press_handled.lock().unwrap() {
                *event.result = if forced {
                    mod_api::TriState::True
                } else {
                    mod_api::TriState::False
                };
            }
        }

        fn screen_mouse_button_released_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("release_pre:{}:{}", event.screen.id, event.button));
            Flow::Continue
        }

        fn screen_mouse_button_released_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonReleasedPostEvent<'_>,
        ) {
            self.log.lock().unwrap().push(format!(
                "release_post:{}:{}:{}",
                event.screen.id, event.button, event.was_release_handled
            ));
            if let Some(forced) = *self.override_release_handled.lock().unwrap() {
                *event.result = if forced {
                    mod_api::TriState::True
                } else {
                    mod_api::TriState::False
                };
            }
        }

        fn screen_mouse_dragged_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseDraggedPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("drag_pre:{}", event.screen.id));
            Flow::Continue
        }

        fn screen_mouse_dragged_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseDraggedPostEvent<'_>,
        ) {
            self.log
                .lock()
                .unwrap()
                .push(format!("drag_post:{}", event.screen.id));
        }

        fn screen_mouse_scrolled_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseScrolledPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("scroll_pre:{}", event.screen.id));
            Flow::Continue
        }

        fn screen_mouse_scrolled_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseScrolledPostEvent<'_>,
        ) {
            self.log
                .lock()
                .unwrap()
                .push(format!("scroll_post:{}", event.screen.id));
        }

        fn screen_key_pressed_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenKeyPressedPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("key_press_pre:{}:{}", event.screen.id, event.key));
            Flow::Continue
        }

        fn screen_key_pressed_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenKeyPressedPostEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("key_press_post:{}:{}", event.screen.id, event.key));
            if self.cancel_key_post.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }

        fn screen_key_released_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenKeyReleasedPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("key_rel_pre:{}:{}", event.screen.id, event.key));
            Flow::Continue
        }

        fn screen_key_released_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenKeyReleasedPostEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("key_rel_post:{}:{}", event.screen.id, event.key));
            if self.cancel_key_post.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }

        fn screen_char_typed_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenCharTypedPreEvent<'_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(format!("char_pre:{}:{}", event.screen.id, event.c));
            if event.c == '~'
                && let Some(field) = event.field.as_mut()
            {
                field.value = "switch".into();
            }
            Flow::Continue
        }

        fn screen_char_typed_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenCharTypedPostEvent<'_>,
        ) {
            self.log
                .lock()
                .unwrap()
                .push(format!("char_post:{}:{}", event.screen.id, event.c));
        }

        fn screen_preedit_pre(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenPreeditPreEvent<'_>,
        ) -> Flow {
            self.log.lock().unwrap().push(format!(
                "preedit_pre:{}:{}",
                event.screen.id, event.full_text
            ));
            Flow::Continue
        }

        fn screen_preedit_post(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenPreeditPostEvent<'_>,
        ) {
            self.log.lock().unwrap().push(format!(
                "preedit_post:{}:{}",
                event.screen.id, event.full_text
            ));
        }

        fn screen_opening(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenOpeningEvent<'_>,
        ) -> Option<ScreenOpening> {
            if event.current.id == "dialog" && event.new.id == "dialog" {
                self.log
                    .lock()
                    .unwrap()
                    .push("opening:dialog->dialog".into());
                if self.veto_dialog.load(Ordering::SeqCst) {
                    return Some(ScreenOpening::Cancel);
                }
            }
            None
        }

        fn screen_closing(&self, _host: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
            if event.screen.id == "dialog" {
                self.log.lock().unwrap().push("closing:dialog".into());
            }
        }
    }

    let log = Arc::new(Mutex::new(Vec::new()));
    let veto_dialog = Arc::new(AtomicBool::new(false));
    let override_press_handled = Arc::new(Mutex::new(None));
    let override_release_handled = Arc::new(Mutex::new(None));
    let cancel_key_post = Arc::new(AtomicBool::new(false));
    let handle_drag = Arc::new(AtomicBool::new(true));
    let handle_scroll = Arc::new(AtomicBool::new(true));
    let transition_on_drag = Arc::new(AtomicBool::new(false));
    let mods: Arc<[ModEntry]> = vec![ModEntry::new(
        "target_mod",
        Box::new(InputMod {
            log: log.clone(),
            dialog_mount: AtomicUsize::new(0),
            veto_dialog: veto_dialog.clone(),
            override_press_handled: override_press_handled.clone(),
            override_release_handled: override_release_handled.clone(),
            cancel_key_post: cancel_key_post.clone(),
            handle_drag: handle_drag.clone(),
            handle_scroll: handle_scroll.clone(),
            transition_on_drag: transition_on_drag.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
            let (_event_loop, win_id) = attach_offscreen_window(game, lp);

            // 1) Open Paused and click the button that transitions paused -> mod ("target_mod"):
            //    MouseButtonPressed.Post MUST still carry screen A's id ("paused"), not "mod".
            game.set_screen(lp, Screen::Paused);
            game.observe_screen(lp);
            take_log(&log);
            move_mouse(game, lp, win_id, 40.0, 30.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(game.client.screen, Screen::Mod);
            assert_eq!(game.mod_screen(), Some("target_mod"));
            assert_eq!(
                take_log(&log),
                vec!["press_pre:paused:0:false", "press_post:paused:0:false:true"]
            );
            // Release now happens on "mod".
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                take_log(&log),
                vec!["release_pre:mod:0", "release_post:mod:0:false"]
            );

            // 2) Force an unhandled result on a handled click suppresses last_click recording,
            //    so an immediate second click does NOT see double_click = true.
            *override_press_handled.lock().unwrap() = Some(false);
            move_mouse(game, lp, win_id, 40.0, 70.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(game.client.screen_state.0.last_click.is_none());
            take_log(&log);
            // Next click immediately after sees double_click = false.
            *override_press_handled.lock().unwrap() = None;
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            let entries = take_log(&log);
            assert_eq!(
                entries,
                vec![
                    "press_pre:mod:0:false",
                    "press_post:mod:0:false:true",
                    "release_pre:mod:0",
                    "release_post:mod:0:true",
                ]
            );
            assert!(game.client.screen_state.0.last_click.is_some());

            // 3) Force a handled result on an unhandled click records last_click, so an
            //    immediate second click receives double_click = true on both Pre and Post.
            game.client.screen_state.0.last_click = None;
            *override_press_handled.lock().unwrap() = Some(true);
            move_mouse(game, lp, win_id, 400.0, 400.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(game.client.screen_state.0.last_click.is_some());
            take_log(&log);
            *override_press_handled.lock().unwrap() = None;
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                take_log(&log),
                vec![
                    "press_pre:mod:0:true",
                    "press_post:mod:0:true:false",
                    "release_pre:mod:0",
                    "release_post:mod:0:false",
                ]
            );

            // 4) A focused button consumes a left drag and release, even
            // outside its bounds. Drag.Post is absent; Release.Post says handled.
            move_mouse(game, lp, win_id, 40.0, 110.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, 115.0, 110.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                take_log(&log),
                [
                    "drag_pre:mod",
                    "release_pre:mod:0",
                    "release_post:mod:0:true"
                ]
            );

            // Drag & Scroll Post fire ONLY when unhandled.
            // Handled drag/scroll -> Pre fires, Post does NOT fire.
            handle_drag.store(true, Ordering::SeqCst);
            handle_scroll.store(true, Ordering::SeqCst);
            move_mouse(game, lp, win_id, 40.0, 70.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, 55.0, 70.0);
            send_scroll(game, lp, win_id, 0.0, 1.0);
            assert_eq!(take_log(&log), vec!["drag_pre:mod", "scroll_pre:mod"]);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            //    Unhandled drag/scroll -> Pre AND Post both fire on "mod".
            handle_drag.store(false, Ordering::SeqCst);
            handle_scroll.store(false, Ordering::SeqCst);
            move_mouse(game, lp, win_id, 40.0, 70.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, 50.0, 70.0);
            send_scroll(game, lp, win_id, 0.0, -1.0);
            assert_eq!(
                take_log(&log),
                vec![
                    "drag_pre:mod",
                    "drag_post:mod",
                    "scroll_pre:mod",
                    "scroll_post:mod"
                ]
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // 5) CharacterTyped.Post and Preedit.Post fire when unhandled on "mod".
            take_log(&log);
            game.screen_chars_typed(lp, Some("z"));
            game.ime_preedit(lp, "hi", Some((0, 2)));
            assert_eq!(
                take_log(&log),
                vec![
                    "char_pre:mod:z",
                    "char_post:mod:z",
                    "preedit_pre:mod:hi",
                    "preedit_post:mod:hi",
                ]
            );

            // 6) KeyPressed.Post & KeyReleased.Post: returning Flow::Cancel blocks mapped_key_event_from.
            //    Pressing W on Screen::Mod fires KeyPressed.Pre and KeyPressed.Post on "mod" and
            //    never holds a movement key while a screen is open (matching KeyboardHandler.keyPress).
            game.client.keys.clear();
            cancel_key_post.store(true, Ordering::SeqCst);
            take_log(&log);
            send_key_control(game, lp, "key w down");
            assert!(!game.client.keys.raw(&KeyCode::KeyW));
            assert_eq!(
                take_log(&log),
                vec![
                    "key_press_pre:mod:key.keyboard.w",
                    "key_press_post:mod:key.keyboard.w",
                ]
            );
            cancel_key_post.store(false, Ordering::SeqCst);
            send_key_control(game, lp, "key w down");
            assert!(!game.client.keys.raw(&KeyCode::KeyW));
            assert_eq!(
                take_log(&log),
                vec![
                    "key_press_pre:mod:key.keyboard.w",
                    "key_press_post:mod:key.keyboard.w",
                ]
            );
            //    Releasing through the control socket (`key w up`) runs KeyReleased.Pre and
            //    KeyReleased.Post on the receiving screen; cancelling Post blocks mapped_key_event_from
            //    from releasing an already-held key, while continuing lets the release through.
            game.press_device_key(KeyCode::KeyW, sunrise_client::held::Source::Agent);
            assert!(game.client.keys.raw(&KeyCode::KeyW));
            take_log(&log);
            cancel_key_post.store(true, Ordering::SeqCst);
            send_key_control(game, lp, "key w up");
            assert!(game.client.keys.raw(&KeyCode::KeyW));
            assert_eq!(
                take_log(&log),
                vec![
                    "key_rel_pre:mod:key.keyboard.w",
                    "key_rel_post:mod:key.keyboard.w",
                ]
            );
            cancel_key_post.store(false, Ordering::SeqCst);
            send_key_control(game, lp, "key w up");
            assert!(!game.client.keys.raw(&KeyCode::KeyW));
            assert_eq!(
                take_log(&log),
                vec![
                    "key_rel_pre:mod:key.keyboard.w",
                    "key_rel_post:mod:key.keyboard.w",
                ]
            );
            //    `key w tap` runs both press and release phases through Pre and Post.
            take_log(&log);
            send_key_control(game, lp, "key w tap");
            assert!(!game.client.keys.raw(&KeyCode::KeyW));
            assert_eq!(
                take_log(&log),
                vec![
                    "key_press_pre:mod:key.keyboard.w",
                    "key_press_post:mod:key.keyboard.w",
                    "key_rel_pre:mod:key.keyboard.w",
                    "key_rel_post:mod:key.keyboard.w",
                ]
            );

            // 7) Closing screen from button press still fires MouseButtonPressed.Post with "mod"
            //    even though the screen is now Playing.
            game.client.screen_state.0.last_click = None;
            move_mouse(game, lp, win_id, 40.0, 30.0);
            take_log(&log);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(game.client.screen, Screen::Playing);
            assert_eq!(
                take_log(&log),
                vec!["press_pre:mod:0:false", "press_post:mod:0:false:true"]
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // Advancements consumes its binding itself, so Post never sees it and cannot veto it.
            game.set_screen(lp, Screen::Advancements);
            take_log(&log);
            cancel_key_post.store(true, Ordering::SeqCst);
            send_key_control(game, lp, "key l down");
            assert_eq!(game.client.screen, Screen::Playing);
            assert_eq!(
                take_log(&log),
                ["key_press_pre:advancements:key.keyboard.l"]
            );

            game.set_screen(lp, Screen::Advancements);
            game.client
                .settings
                .keys
                .set("key.advancements", "key.keyboard.u");
            take_log(&log);
            send_key_control(game, lp, "key l down");
            assert_eq!(game.client.screen, Screen::Advancements);
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:advancements:key.keyboard.l",
                    "key_press_post:advancements:key.keyboard.l"
                ]
            );
            send_key_control(game, lp, "key u down");
            assert_eq!(game.client.screen, Screen::Playing);
            assert_eq!(
                take_log(&log),
                ["key_press_pre:advancements:key.keyboard.u"]
            );
            game.client
                .settings
                .keys
                .set("key.advancements", "key.keyboard.l");
            cancel_key_post.store(false, Ordering::SeqCst);

            // 8) Advancements blank-space press/release and no-tab scroll report unhandled.
            game.set_screen(lp, Screen::Advancements);
            take_log(&log);
            move_mouse(game, lp, win_id, 5.0, 5.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            send_scroll(game, lp, win_id, 0.0, 1.0);
            assert_eq!(
                take_log(&log),
                vec![
                    "press_pre:advancements:0:false",
                    "press_post:advancements:0:false:false",
                    "release_pre:advancements:0",
                    "release_post:advancements:0:false",
                    "scroll_pre:advancements",
                    "scroll_post:advancements",
                ]
            );
            // Main Options sends Post for an unhandled key and an unhandled character.
            game.open_options(lp, false);
            take_log(&log);
            send_key_control(game, lp, "key z down");
            game.dispatch_window_keyboard(lp, &NoLoop, None, true, false, None, Some("z"))
                .unwrap();
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:options:key.keyboard.z",
                    "key_press_post:options:key.keyboard.z",
                    "char_pre:options:z",
                    "char_post:options:z",
                ]
            );
            move_mouse(game, lp, win_id, 3.0, 3.0);
            send_scroll(game, lp, win_id, 0.0, 1.0);
            assert_eq!(
                take_log(&log),
                ["scroll_pre:options", "scroll_post:options"]
            );

            // There is a real held button, but Options' blank background did not grab a child.
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, 5.0, 6.0);
            assert_eq!(take_log(&log), ["drag_pre:options", "drag_post:options"]);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // The socket sentinel reports a declined edit, not successful typing. Enter
            // is still a key (Post reports it), never a click on the selected custom child.
            game.set_screen(lp, Screen::Stats);
            take_log(&log);
            assert!(game.type_into_screen(lp, "\\b").is_err());
            send_key_control(game, lp, "key enter down");
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:stats:key.keyboard.enter",
                    "key_press_post:stats:key.keyboard.enter"
                ]
            );

            // A custom child needn't capture keyboard shortcuts to receive independent text.
            assert!(!game.mounted_widget_captures_input());
            game.dispatch_window_keyboard(lp, &NoLoop, None, true, false, None, Some("φ"))
                .unwrap();
            assert_eq!(take_log(&log), ["char_pre:stats:φ", "editor_char:φ"]);

            // Two mounted fields at identical bounds still have distinct focus identities.
            game.set_screen(lp, Screen::Chat);
            game.open_screen_overlay(lp, "link_prompt", |game, _lp| {
                game.client.link_prompt = Some("https://example.com".into())
            });
            assert_eq!(game.client.screen_state.0.widgets.focused_index(), Some(0));
            game.ime_preedit(lp, "old", Some((0, 3)));
            assert!(sunrise_client::preedit::composing());
            send_key_control(game, lp, "key tab down");
            assert_eq!(game.client.screen_state.0.widgets.focused_index(), Some(1));
            game.ime_preedit(lp, "new", Some((0, 3)));
            game.sync_ime(lp); // the redraw must not clear B's newly accepted preedit
            assert!(sunrise_client::preedit::composing());
            game.ime_commit(lp, "new");
            assert_eq!(game.mounted_focused_text_edit(lp, None).unwrap().value, "new");

            // A non-cancelling rewrite can replace the receiver via on_change. Post is owed to the prompt.
            take_log(&log);
            game.screen_chars_typed(lp, Some("~"));
            assert_eq!(game.mod_screen(), Some("target_mod"));
            assert_eq!(
                take_log(&log),
                ["char_pre:link_prompt:~", "char_post:link_prompt:~"]
            );

            // A drag that replaces its screen but declines the event still posts on the old receiver.
            transition_on_drag.store(true, Ordering::SeqCst);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            move_mouse(game, lp, win_id, 40.0, 70.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, 50.0, 70.0);
            assert_eq!(game.client.screen, Screen::Playing);
            assert_eq!(take_log(&log), ["drag_pre:mod", "drag_post:mod"]);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // Closing a confirmation exposes the Chat child before any intervening frame.
            game.set_screen(lp, Screen::Chat);
            game.open_screen_overlay(lp, "link_prompt", |game, _lp| {
                game.client.link_prompt = Some("https://example.com".into())
            });
            let prompt = game.client.screen_state.0.widgets.focused_id();
            game.answer_link_prompt(lp, false);
            assert_ne!(game.client.screen_state.0.widgets.focused_id(), prompt);
            take_log(&log);
            game.screen_chars_typed(lp, Some("c"));
            assert_eq!(game.mounted_focused_text_edit(lp, None).unwrap().value, "c");
            assert_eq!(take_log(&log), ["char_pre:chat:c"]);

            // A held dialog slider consumes drag on the overlay, not on Options under it.
            use sunrise_client::dialog_screen::{Layout, Part};
            let dialog = sunrise_command::snbt::parse_fully(
                r#"{type:"minecraft:notice",title:"Wait",after_action:"wait_for_response",inputs:[{type:"minecraft:number_range",key:"amount",label:"Amount",start:0.0f,end:10.0f,initial:0.0f}]}"#,
            )
            .unwrap();
            game.open_options(lp, false);
            game.show_dialog(lp, &dialog);
            let layout = Layout::new(
                &game.decode_dialog(&dialog, None).unwrap(),
                &game.client.gui.atlas.font,
                game.gui_size(),
            );
            let slider = layout
                .placed(0.0)
                .find_map(|(part, _)| match part {
                    Part::Slider { rect, .. } => Some(rect),
                    _ => None,
                })
                .unwrap();
            let [x, y, width, _] = slider;
            move_mouse(game, lp, win_id, f64::from(x + 4.0), f64::from(y + 6.0));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            take_log(&log);
            move_mouse(game, lp, win_id, f64::from(x + width - 4.0), f64::from(y + 6.0));
            assert_eq!(take_log(&log), ["drag_pre:dialog"]);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            let release = take_log(&log);
            assert_eq!(release.len(), 2, "{release:?}");
            assert_eq!(release[0], "release_pre:dialog:0");
            assert!(
                release[1].starts_with("release_post:dialog:0:"),
                "{release:?}"
            );

            game.sync_mounted_focus(game.mounted_widget_targets()[0]);
            let original = game.client.screen_state.0.widgets.focused_id().unwrap();
            let instance = game.client.screen_state.0.screen_instance;
            let [x, y, _, _] = layout
                .footer
                .iter()
                .find_map(|part| match part {
                    Part::Button { rect, .. } => Some(*rect),
                    _ => None,
                })
                .unwrap();
            // Call the receiving dialog's action without a pointer click moving focus first.
            game.client.cursor = (x + 4.0, y + 6.0);
            veto_dialog.store(true, Ordering::SeqCst);
            assert!(game.dialog_click(lp).unwrap());
            assert!(game.dialog_open());
            assert!(game.dialog_status()["screen"].is_null());
            assert_eq!(game.client.screen_state.0.screen_instance, instance);
            assert_eq!(
                game.client.screen_state.0.widgets.focused_id(),
                Some(original)
            );
            assert_eq!(take_log(&log), ["opening:dialog->dialog"]);

            veto_dialog.store(false, Ordering::SeqCst);
            assert!(game.dialog_click(lp).unwrap());
            assert_eq!(game.dialog_status()["screen"], "waiting_for_response");
            assert_eq!(
                game.client.screen_state.0.screen_instance,
                instance.wrapping_add(1)
            );
            assert_eq!(take_log(&log), ["opening:dialog->dialog", "closing:dialog"]);
            game.dispatch_window_keyboard(lp, &NoLoop, Some(KeyCode::Enter), true, false, None, None)
                .unwrap();
            assert_eq!(
                take_log(&log),
                ["key_press_pre:dialog:key.keyboard.enter", "dialog_press:1"]
            );

            // Warning Back also proposes a new dialog receiver. Keep the warning's
            // focused widget if that proposal is vetoed.
            game.show_dialog(lp, &dialog);
            let [x, y, _, _] = game.dialog_warning_icon().unwrap();
            game.client.cursor = (x + 1.0, y + 1.0);
            assert!(game.dialog_click(lp).unwrap());
            assert_eq!(game.dialog_status()["screen"], "warning");
            let warning = game.client.screen_state.0.widgets.focused_id().unwrap();
            let instance = game.client.screen_state.0.screen_instance;
            take_log(&log);
            veto_dialog.store(true, Ordering::SeqCst);
            assert!(game.dialog_key(lp, KeyCode::Escape, None).unwrap());
            assert_eq!(game.dialog_status()["screen"], "warning");
            assert_eq!(game.client.screen_state.0.screen_instance, instance);
            assert_eq!(
                game.client.screen_state.0.widgets.focused_id(),
                Some(warning)
            );
            assert_eq!(take_log(&log), ["opening:dialog->dialog"]);
            veto_dialog.store(false, Ordering::SeqCst);
            assert!(game.dialog_key(lp, KeyCode::Escape, None).unwrap());
            assert!(game.dialog_status()["screen"].is_null());
            assert_eq!(
                game.client.screen_state.0.screen_instance,
                instance.wrapping_add(1)
            );
            assert_eq!(take_log(&log), ["opening:dialog->dialog", "closing:dialog"]);
            game.close_dialogs();
            game.set_screen(lp, Screen::Playing);

            // Only a real Yes/No hit consumes the press while the pack prompt covers gameplay.
            use sunrise_client::confirm_screen::Confirm;
            use sunrise_game_data::text::Text;
            use sunrise_protocol::packets::configuration::ResourcePackPush;
            game.handle_pack_push(lp, ResourcePackPush {
                id: 1,
                url: "https://example.invalid/pack.zip".into(),
                hash: String::new(),
                required: false,
                prompt: None,
            });
            move_mouse(game, lp, win_id, 4.0, 4.0);
            take_log(&log);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(
                take_log(&log),
                [
                    "press_pre:server_pack_prompt:0:false",
                    "press_post:server_pack_prompt:0:false:false"
                ]
            );
            assert!(game.client.server_packs.0.prompt.is_some());
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            let (_, (no_x, no_y)) = {
                let layout = Confirm::new(
                    &game.client.gui.atlas.font,
                    game.gui_size(),
                    &Text::translate("multiplayer.texturePrompt.line1", &[]),
                    &Text::translate("multiplayer.texturePrompt.line2", &[]),
                );
                (layout.buttons[0], layout.buttons[1])
            };
            move_mouse(game, lp, win_id, f64::from(no_x + 4.0), f64::from(no_y + 4.0));
            take_log(&log);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert!(game.client.server_packs.0.prompt.is_none());
            assert!(game.client.captured);
            assert!(
                !game.mapped_key_down("key.attack"),
                "the prompt's press must not reach the world"
            );
            assert_eq!(
                take_log(&log),
                [
                    "press_pre:server_pack_prompt:0:false",
                    "press_post:server_pack_prompt:0:false:true"
                ]
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // Rebound close skips Post; a rebound slot swap runs even when Post cancels.
            let saved_player = std::mem::take(&mut lp.common.pl.player);
            let _pipe = sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(game, lp);
            lp.common.pl.player = saved_player;
            game.client
                .settings
                .keys
                .set("key.inventory", "key.keyboard.j");
            game.client
                .settings
                .keys
                .set("key.hotbar.1", "key.keyboard.k");
            game.open_player_inventory(lp);
            assert_eq!(game.client.screen, Screen::Inventory);
            lp.common.pl.inventory[9] = Some(sunrise_items::items::ItemStack::new("minecraft:stick", 2));
            let batch = game.gui_batch().unwrap();
            let layout = game.built_container(&batch).unwrap();
            let &(_, [x, y, _, _]) = layout.slots.iter().find(|(slot, _)| *slot == 9).unwrap();
            move_mouse(game, lp, win_id, f64::from(x + 5.0), f64::from(y + 5.0));
            cancel_key_post.store(true, Ordering::SeqCst);
            take_log(&log);
            game.dispatch_window_keyboard(lp, &NoLoop, Some(KeyCode::KeyK), true, false, None, None)
                .unwrap();
            assert!(lp.common.pl.inventory[9].is_none());
            assert_eq!(
                lp.common.pl.inventory[0].as_ref().unwrap().item.as_ref(),
                "minecraft:stick"
            );
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:inventory:key.keyboard.k",
                    "key_press_post:inventory:key.keyboard.k"
                ]
            );
            // The mod browser's search editor declines letter keys. Only the
            // rebound inventory key is handled by the container itself.
            game.panel_items(
                "target_mod",
                vec![mod_api::Stack {
                    item: mod_api::__private::item_key("minecraft:stick").unwrap(),
                    count: 1,
                    components: String::new(),
                }],
            );
            let mut batch = game.gui_batch().unwrap();
            game.draw_mod_browser(lp, &mut batch);
            let search = game.client.panel.search.as_ref().unwrap();
            game.client.cursor = (search.x + 2.0, search.y + 2.0);
            assert!(game.mod_browser_press(lp, false));
            assert!(game.mod_browser_typing());
            cancel_key_post.store(false, Ordering::SeqCst);
            game.dispatch_window_keyboard(lp, &NoLoop, Some(KeyCode::KeyZ), true, false, None, None)
                .unwrap();
            assert_eq!(game.client.screen, Screen::Inventory);
            assert!(game.mod_browser_typing());
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:inventory:key.keyboard.z",
                    "key_press_post:inventory:key.keyboard.z",
                ]
            );
            game.dispatch_window_keyboard(lp, &NoLoop, Some(KeyCode::KeyJ), true, false, None, None)
                .unwrap();
            assert_eq!(game.client.screen, Screen::Playing);
            assert_eq!(take_log(&log), ["key_press_pre:inventory:key.keyboard.j"]);

            // K drops one stick but must not trigger sort via its translated Q.
            // Q sorts the remainder into the earlier empty slot without dropping it.
            use sunrise_items::items::ItemStack;
            use sunrise_level::{chunk::Chunk, containers::BlockEntity};
            let pos = (0, 0, 0);
            lp.common.lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let chest = game
                .pack
                .assets
                .registry
                .default_state("minecraft:chest")
                .unwrap();
            lp.common.lv.world.set(pos.0, pos.1, pos.2, chest).unwrap();
            let mut stacks = vec![None; 27];
            stacks[1] = Some(ItemStack::new("minecraft:stick", 2));
            lp.common.lv
                .world
                .block_entities
                .insert(pos, BlockEntity::Chest(stacks));
            game.client
                .remote
                .as_mut()
                .unwrap()
                .menu
                .set(Some((1, "minecraft:generic_9x3".to_owned())));
            lp.common.pl.container = Some(pos);
            game.client
                .settings
                .keys
                .set("key.hotbar.1", "key.keyboard.1");
            game.client.settings.keys.set("key.drop", "key.keyboard.k");
            game.open_player_inventory(lp);
            let batch = game.gui_batch().unwrap();
            let layout = game.built_container(&batch).unwrap();
            let &(_, [x, y, _, _]) = layout.slots.iter().find(|(slot, _)| *slot == 301).unwrap();
            move_mouse(game, lp, win_id, f64::from(x + 5.0), f64::from(y + 5.0));
            game.dispatch_window_keyboard(lp, &NoLoop, Some(KeyCode::KeyK), true, false, None, None)
                .unwrap();
            assert!(game.slot_view(lp, 300).is_none());
            assert_eq!(game.slot_view(lp, 301).unwrap().count, 1);
            assert_eq!(
                take_log(&log),
                [
                    "key_press_pre:inventory:key.keyboard.k",
                    "key_press_post:inventory:key.keyboard.k"
                ]
            );
        });
        });
    });
}

/// TextField local state, IME & double-click:
/// - Typing, Backspace, Delete, Left/Right/Home/End, Ctrl+A, and Enter update local `EditBox`
///   and fire `on_change` / `on_submit` with no `DrawContext` round-trip.
/// - Focused text field reports `text_field_focused() == true`; `ime_preedit` is taken with no
///   `screen_preedit_post`; `ime_commit` inserts text and fires `on_change`.
/// - Unfocusing (or focusing a non-capturing custom widget) flips `text_field_focused() == false`
///   and routes `ime_preedit` to `screen_preedit_post`.
/// - Double-clicking inside the text field within 250ms selects the word under the cursor; a
///   click outside the window does not set `double_click`.
#[test]
#[ignore = "daily"]
fn text_field_editing_ime_and_double_click_word_selection() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::text_field_editing_ime_and_double_click_word_selection",
        "SUNRISE_WIDGETS_TEXTFIELD_CHILD",
        &["window"],
    ) {
        return;
    }

    struct NonCapturingCustom;
    impl ScreenWidget for NonCapturingCustom {
        fn bounds(&self) -> [f32; 4] {
            [20.0, 60.0, 80.0, 20.0]
        }
        fn mouse_clicked(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _button: i32,
            _modifiers: u32,
            _double_click: bool,
        ) -> bool {
            true
        }
    }

    struct TextFieldMod {
        changes: Arc<Mutex<Vec<String>>>,
        submits: Arc<Mutex<Vec<String>>>,
        preedit_posts: Arc<Mutex<Vec<String>>>,
        pressed_double_clicks: Arc<Mutex<Vec<bool>>>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for TextFieldMod {
        fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if host.mod_screen() != Some("tf_mod") {
                return;
            }
            let changes = self.changes.clone();
            let submits = self.submits.clone();
            let tf_id = event.widgets.add_text_field(
                TextField::new([20.0, 20.0, 200.0, 20.0], 64)
                    .hint(ApiText::literal("Hint"))
                    .on_change(move |text, _host| {
                        changes.lock().unwrap().push(text.to_owned());
                    })
                    .on_submit(move |text, _host| {
                        submits.lock().unwrap().push(text.to_owned());
                    }),
            );
            event.widgets.add_widget(Box::new(NonCapturingCustom));
            assert!(event.widgets.set_initial_focus(tf_id));
        }

        fn screen_preedit_post(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenPreeditPostEvent<'_>,
        ) {
            self.preedit_posts
                .lock()
                .unwrap()
                .push(format!("{}:{}", event.screen.id, event.full_text));
        }

        fn screen_mouse_button_pressed_pre(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonPressedPreEvent<'_>,
        ) -> Flow {
            self.pressed_double_clicks
                .lock()
                .unwrap()
                .push(event.double_click);
            Flow::Continue
        }
    }

    let changes = Arc::new(Mutex::new(Vec::new()));
    let submits = Arc::new(Mutex::new(Vec::new()));
    let preedit_posts = Arc::new(Mutex::new(Vec::new()));
    let pressed_double_clicks = Arc::new(Mutex::new(Vec::new()));
    let mods: Arc<[ModEntry]> = vec![ModEntry::new(
        "tf_mod",
        Box::new(TextFieldMod {
            changes: changes.clone(),
            submits: submits.clone(),
            preedit_posts: preedit_posts.clone(),
            pressed_double_clicks: pressed_double_clicks.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                assert!(game.mod_screen_open(lp, "tf_mod"));

                // Typing directly into the mounted TextField without any render / DrawContext round-trip.
                for ch in "hello world".chars() {
                    assert!(game.mounted_widget_char_typed(lp, ch, 0));
                }
                assert_eq!(
                    changes.lock().unwrap().last().map(String::as_str),
                    Some("hello world")
                );
                changes.lock().unwrap().clear();

                // Backspace deletes 'd', Home moves to start, Delete removes 'h', Right moves past 'e',
                // typing '!' inserts in place, End moves to end.
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Backspace, false, 0));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Home, false, 0));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Delete, false, 0));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::ArrowRight, false, 0));
                assert!(game.mounted_widget_char_typed(lp, '!', 0));
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::End, false, 0));
                assert!(game.mounted_widget_char_typed(lp, '?', 0));
                assert_eq!(
                    take_log(&changes),
                    vec!["hello worl", "ello worl", "e!llo worl", "e!llo worl?"]
                );

                // Ctrl+A selects all, typing replaces the whole selection, Enter fires on_submit.
                let select_mod = if cfg!(target_os = "macos") { 8 } else { 2 };
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::KeyA, false, select_mod));
                for ch in "alpha beta".chars() {
                    assert!(game.mounted_widget_char_typed(lp, ch, 0));
                }
                assert!(game.mounted_widget_key_pressed(lp, KeyCode::Enter, false, 0));
                assert_eq!(take_log(&submits), vec!["alpha beta"]);
                changes.lock().unwrap().clear();

                // Focused text field captures IME preedit and commit.
                assert!(game.text_field_focused(lp));
                game.ime_preedit(lp, "ka", Some((0, 2)));
                assert!(take_log(&preedit_posts).is_empty());
                game.ime_commit(lp, "!");
                assert_eq!(take_log(&changes), vec!["alpha beta!"]);

                // Double-click inside the text field selects the first word ("alpha").
                pressed_double_clicks.lock().unwrap().clear();
                move_mouse(game, lp, win_id, 30.0, 30.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(
                    std::mem::take(&mut *pressed_double_clicks.lock().unwrap()),
                    vec![false, true]
                );
                // Vanilla EditBox.selectWord uses getWordPosition(1, pos, stripSpaces=true), which
                // selects "alpha " including the trailing space; replacing it yields "Xbeta!".
                assert!(game.mounted_widget_char_typed(lp, 'X', 0));
                assert_eq!(take_log(&changes), vec!["Xbeta!"]);

                // Clicking the non-capturing custom widget shifts focus off the text field.
                move_mouse(game, lp, win_id, 40.0, 70.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(!game.text_field_focused(lp));
                game.ime_preedit(lp, "ni", Some((0, 2)));
                assert_eq!(take_log(&preedit_posts), vec!["mod:ni"]);

                // A click that hits no child leaves the current focus unchanged.
                let focused = game.client.screen_state.0.widgets.focused_id().unwrap();
                move_mouse(game, lp, win_id, 400.0, 400.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert_eq!(
                    game.client.screen_state.0.widgets.focused_id(),
                    Some(focused)
                );
                assert!(!game.text_field_focused(lp));
                game.ime_preedit(lp, "go", Some((0, 2)));
                assert_eq!(take_log(&preedit_posts), vec!["mod:go"]);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn title_init_post_lists_and_removes_the_title_screens_own_widgets() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::title_init_post_lists_and_removes_the_title_screens_own_widgets",
        "SUNRISE_WIDGETS_TITLE_CHILDREN",
        &["window"],
    ) {
        return;
    }
    type Children = Vec<(Option<ApiText>, [f32; 4])>;
    struct RemoveOptionsAndNotice {
        remove: Arc<AtomicBool>,
        seen: Arc<Mutex<Children>>,
        pressed: Arc<AtomicBool>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for RemoveOptionsAndNotice {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "title" {
                return;
            }
            let widgets = &mut *event.widgets;
            *self.seen.lock().unwrap() = widgets
                .children()
                .iter()
                .map(|child| (child.message.clone(), child.rect))
                .collect();
            if self.remove.load(Ordering::SeqCst) {
                let options = ApiText::translate("menu.options", vec![]);
                let ids: Vec<_> = widgets
                    .children()
                    .iter()
                    .filter(|child| {
                        child.message.as_ref() == Some(&options)
                            || child.message
                                == Some(ApiText::translate("sunrise.title.not_affiliated", vec![]))
                    })
                    .map(|child| child.id)
                    .collect();
                assert_eq!(ids.len(), 2);
                let rect = widgets
                    .children()
                    .iter()
                    .find(|c| c.id == ids[0])
                    .unwrap()
                    .rect;
                for id in ids {
                    assert!(widgets.remove(id));
                }
                // A replacement where Options... was.
                let pressed = self.pressed.clone();
                widgets.add_button(Button::new(
                    rect,
                    ApiText::literal("Replacement"),
                    move |_, _| pressed.store(true, Ordering::SeqCst),
                ));
            }
        }
    }

    let remove = Arc::new(AtomicBool::new(true));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let pressed = Arc::new(AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "title_children",
        Box::new(RemoveOptionsAndNotice {
            remove: remove.clone(),
            seen: seen.clone(),
            pressed: pressed.clone(),
        }),
    )];
    with_mods(mods.into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                let saves = std::env::temp_dir().join("sunrise-title-children-test-no-saves");
                game.client.title.0 = Some(game.new_title(saves));
                game.observe_screen(lp);
                let children = seen.lock().unwrap().clone();
                let key = |label: &Option<ApiText>| label.clone().unwrap();
                let vanilla: Vec<_> = [
                    "menu.singleplayer",
                    "menu.multiplayer",
                    "menu.online",
                    "gui.friends.open",
                    "options.language",
                    "options.accessibility",
                    "menu.options",
                    "menu.quit",
                    "sunrise.title.not_affiliated",
                ]
                .map(|key| ApiText::translate(key, vec![]))
                .into();
                // The shell adds the Mods button after Realms.
                let listed: Vec<_> = children
                    .iter()
                    .map(|(label, _)| key(label))
                    .filter(|label| vanilla.contains(label))
                    .collect();
                assert_eq!(listed, vanilla);
                assert_eq!(
                    children[..3]
                        .iter()
                        .map(|(l, _)| key(l))
                        .collect::<Vec<_>>(),
                    vanilla[..3]
                );
                assert_eq!(
                    children[children.len() - 6..]
                        .iter()
                        .map(|(l, _)| key(l))
                        .collect::<Vec<_>>(),
                    vanilla[3..]
                );
                // TitleScreen.init's bounds on a 640x480 screen at GUI scale 1.
                let rect = |key: &str| {
                    let key = ApiText::translate(key, vec![]);
                    children
                        .iter()
                        .find(|(label, _)| label.as_ref() == Some(&key))
                        .unwrap()
                        .1
                };
                let top = rect("menu.singleplayer")[1];
                assert_eq!(rect("menu.singleplayer"), [220.0, top, 200.0, 20.0]);
                assert_eq!(rect("menu.options")[2..], [98.0, 20.0]);
                assert_eq!(rect("menu.quit")[0], 322.0);
                assert_eq!(rect("menu.quit")[1], rect("menu.options")[1]);
                let notice = rect("sunrise.title.not_affiliated");
                assert_eq!(
                    (notice[0] + notice[2], notice[1], notice[3]),
                    (638.0, 470.0, 10.0)
                );

                let click_rect = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                  lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                  key: &str| {
                    let [x, y, w, h] = rect(key);
                    move_mouse(
                        game,
                        lp,
                        win_id,
                        f64::from(x + w / 2.0),
                        f64::from(y + h / 2.0),
                    );
                    send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                    send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                };
                let drawn = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                             lp: &mut sunrise_client_gameplay::game::ClientTurn,
                             serial| {
                    let _ = game.hud_layers(lp, [640, 480]);
                    sunrise_client::widgets::end_frame(serial);
                    sunrise_client::widgets::last_labelled()
                        .into_iter()
                        .map(|widget| widget.label)
                        .collect::<Vec<_>>()
                };
                let label = |key: &str| sunrise_client::lang::get(key);
                let shown = drawn(game, lp, 1);
                assert!(shown.contains(&label("menu.quit")));
                assert!(!shown.contains(&label("menu.options")));
                assert!(!shown.contains(&label("sunrise.title.not_affiliated")));
                // Clicking removed bottom notice is blocked and does not open the credits screen.
                click_rect(game, lp, "sunrise.title.not_affiliated");
                assert_eq!(game.client.screen, Screen::Playing);

                // The next init starts from the full set again.
                remove.store(false, Ordering::SeqCst);
                game.test_commit_screen_transition(lp);
                assert_eq!(*seen.lock().unwrap(), children);
                let shown = drawn(game, lp, 2);
                assert!(shown.contains(&label("menu.options")));
                assert!(shown.contains(&label("sunrise.title.not_affiliated")));
                // Restored Options... opens Screen::Options via real pointer input.
                click_rect(game, lp, "menu.options");
                assert_eq!(game.client.screen, Screen::Options);
                game.leave_options(lp);
                assert_eq!(game.client.screen, Screen::Playing);

                // The next click uses the rebuilt widgets before the next frame draws them.
                remove.store(true, Ordering::SeqCst);
                game.test_commit_screen_transition(lp);
                click_rect(game, lp, "menu.options");
                assert_eq!(game.client.screen, Screen::Playing);
                assert!(
                    pressed.load(Ordering::SeqCst),
                    "the replacement took the click"
                );
            });
        });
    });
}

/// Starling: Create New World's game rules take their presses while a mod reads the screens'
/// widgets (#1528: on, no rule, Done nor Cancel answered).
#[test]
#[ignore = "daily"]
fn creation_game_rules_take_presses_while_a_mod_reads_the_widgets() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::creation_game_rules_take_presses_while_a_mod_reads_the_widgets",
        "SUNRISE_WIDGETS_CREATION_RULES",
        &["window"],
    ) {
        return;
    }
    struct ReadsWidgets;
    #[mod_api::__subscriptions]
    impl Hooks for ReadsWidgets {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            let _ = event.widgets.children();
        }
    }
    let mods = vec![ModEntry::new("reads_widgets", Box::new(ReadsWidgets))];
    with_mods(mods.into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, win_id) = attach_offscreen_window(game, lp);
                let saves = std::env::temp_dir().join("sunrise-creation-rules-test-no-saves");
                game.client.title.0 = Some(game.new_title(saves));
                game.client
                    .title
                    .0
                    .as_mut()
                    .unwrap()
                    .open_by_id("world_select");
                game.observe_screen(lp);
                let mut serial = 0;
                let mut drawn =
                    |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                     lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                        serial += 1;
                        let _ = game.hud_layers(lp, [640, 480]);
                        sunrise_client::widgets::end_frame(serial);
                        sunrise_client::widgets::last_labelled()
                    };
                let mut click = |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                                 lp: &mut sunrise_client_gameplay::game::ClientTurn,
                                 key: &str| {
                    let label = sunrise_client::lang::get(key);
                    let shown = drawn(game, lp);
                    let Some(widget) = shown.iter().find(|w| w.label == label) else {
                        let labels: Vec<_> = shown.iter().map(|w| &w.label).collect();
                        panic!("no {label} in {labels:?}");
                    };
                    let (x, y, w, h) = (widget.x, widget.y, widget.w, widget.h);
                    move_mouse(
                        game,
                        lp,
                        win_id,
                        f64::from(x + w / 2.0),
                        f64::from(y + h / 2.0),
                    );
                    send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                    send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                    drawn(game, lp)
                        .iter()
                        .filter(|w| w.label == sunrise_client::lang::get("options.off"))
                        .count()
                };
                click(game, lp, "createWorld.tab.more.title");
                let off = click(game, lp, "selectWorld.gameRules");
                assert_eq!(click(game, lp, "options.on"), off + 1, "a rule turns off");
                assert_eq!(click(game, lp, "options.off"), off, "and on again");
                click(game, lp, "gui.cancel");
                let title = game.client.title.0.as_mut().unwrap();
                assert!(title.creation_rules().is_none(), "Cancel closes the rules");
                click(game, lp, "selectWorld.gameRules");
                click(game, lp, "gui.done");
                let title = game.client.title.0.as_mut().unwrap();
                assert!(title.creation_rules().is_none(), "Done closes the rules");
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn config_opens_the_mods_own_screen_and_closing_it_returns_to_the_mods_screen() {
    use sunrise_client::options_ui::{Event, Page};
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::config_opens_the_mods_own_screen_and_closing_it_returns_to_the_mods_screen",
        "SUNRISE_CONFIG_SCREEN_CHILD",
        &["window"],
    ) {
        return;
    }
    struct ConfigScreen {
        open: Arc<AtomicBool>,
        asked: Arc<AtomicUsize>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for ConfigScreen {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            let (open, asked) = (self.open.clone(), self.asked.clone());
            registrar
                .register_config_screen(Arc::new(move |_: &dyn ClientHost| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    open.load(Ordering::SeqCst)
                }))
                .unwrap();
            let refused = registrar.register_config_screen(Arc::new(|_: &dyn ClientHost| true));
            assert_eq!(
                refused,
                Err("mod configured registers a second config screen".into())
            );
        }
    }
    struct NoScreen;
    #[mod_api::__subscriptions]
    impl Hooks for NoScreen {}

    let open = Arc::new(AtomicBool::new(true));
    let asked = Arc::new(AtomicUsize::new(0));
    let mods = vec![
        ModEntry::new(
            "configured",
            Box::new(ConfigScreen {
                open: open.clone(),
                asked: asked.clone(),
            }),
        ),
        ModEntry::new("plain", Box::new(NoScreen)),
    ];
    with_mods(mods.into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_event_loop, _) = attach_offscreen_window(game, lp);
                assert!(mod_api::__private::has_config_screen("configured"));
                assert!(!mod_api::__private::has_config_screen("plain"));
                game.client.settings.mods.installed = ["configured", "plain"]
                    .map(|id| sunrise_client::mod_list::Installed {
                        id: id.into(),
                        title: id.into(),
                        description: String::new(),
                        problem: None,
                        dev: false,
                        native: Some(sunrise_client::mod_list::NativePage {
                            own_screen: mod_api::__private::has_config_screen(id),
                            ..Default::default()
                        }),
                    })
                    .into();
                let config =
                    |game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
                     lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                        game.handle_option_events(lp, vec![Event::ModConfigScreen(0)])
                            .unwrap();
                    };
                let on_mods = |game: &sunrise_client_gameplay::game::ClientGame<'_>| {
                    assert_eq!(game.client.screen, Screen::Options);
                    assert_eq!(game.client.chat_ui.options.page(), Page::Mods);
                };

                // In a world: over the pause menu's Options > Mods.
                game.open_options(lp, false);
                game.client.chat_ui.options.show(Page::Mods);
                config(game, lp);
                assert_eq!(asked.load(Ordering::SeqCst), 1);
                assert_eq!(game.client.screen, Screen::Mod);
                assert_eq!(game.mod_screen(), Some("configured"));
                game.close_mod_screen(lp);
                on_mods(game);
                assert_eq!(game.mod_screen(), None);

                // Declined: the Mods screen stays.
                open.store(false, Ordering::SeqCst);
                config(game, lp);
                assert_eq!(asked.load(Ordering::SeqCst), 2);
                on_mods(game);

                // On the title: closing returns to the Mods screen, not the title.
                open.store(true, Ordering::SeqCst);
                let saves = std::env::temp_dir().join("sunrise-config-screen-test-no-saves");
                game.client.title.0 = Some(game.new_title(saves));
                game.open_options(lp, true);
                game.client.chat_ui.options.show(Page::Mods);
                config(game, lp);
                assert_eq!(game.mod_screen(), Some("configured"));
                game.close_mod_screen(lp);
                on_mods(game);
                assert!(game.client.title.0.is_some());

                // A mod screen opened another way still closes to the title.
                assert!(game.mod_screen_open(lp, "configured"));
                game.close_mod_screen(lp);
                assert_eq!(game.client.screen, Screen::Playing);
                assert_eq!(game.mod_screen(), None);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn sub_page_switch_clears_mounted_widgets_and_refires_init_post() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::sub_page_switch_clears_mounted_widgets_and_refires_init_post",
        "SUNRISE_WIDGETS_SUBPAGE_CHILD",
        &["options"],
    ) {
        return;
    }

    struct SubPageProbe {
        inits: Arc<AtomicUsize>,
        drops: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for SubPageProbe {
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if !matches!(event.screen.id, "options" | "video_settings") {
                return;
            }
            self.inits.fetch_add(1, Ordering::SeqCst);
            let drop_guard = DropCounter(self.drops.clone());
            event.widgets.add_button(Button::new(
                [10.0, 10.0, 80.0, 20.0],
                ApiText::literal("Marker"),
                move |_state, _host| {
                    let _ = &drop_guard;
                },
            ));
        }
    }

    let inits = Arc::new(AtomicUsize::new(0));
    let drops = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "subpage_probe",
        Box::new(SubPageProbe {
            inits: inits.clone(),
            drops: drops.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, _wid) = attach_offscreen_window(game, lp);
                game.open_options(lp, false);
                game.observe_screen(lp);
                assert_eq!(inits.load(Ordering::SeqCst), 1);
                assert_eq!(drops.load(Ordering::SeqCst), 0);

                // Switching OptionsUi to Page::Video announces ScreenView.id == "video_settings",
                // clears mounted widgets, and re-fires screen_init_post.
                game.client
                    .chat_ui
                    .options
                    .show(sunrise_client::options_ui::Page::Video);
                game.observe_screen(lp);
                assert_eq!(inits.load(Ordering::SeqCst), 2);
                assert_eq!(drops.load(Ordering::SeqCst), 1);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn engine_screens_enumerate_stable_ids_and_modify_widgets_across_frames() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::engine_screens_enumerate_stable_ids_and_modify_widgets_across_frames",
        "SUNRISE_WIDGETS_ENUM_MODIFY_CHILD",
        &["window"],
    ) {
        return;
    }

    struct ProbeMod;

    #[mod_api::__subscriptions]
    impl Hooks for ProbeMod {}

    let mods = vec![ModEntry::new("enum_probe", Box::new(ProbeMod))].into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
            let (_el, win_id) = attach_offscreen_window(game, lp);

            // Check stable enumeration across two frames without input on multiple screens.
            let check_two_frames_stable =
                |game: &mut sunrise_client_gameplay::game::ClientGame<'_>, lp: &mut sunrise_client_gameplay::game::ClientTurn,
                 serial: u64,
                 screen_name: &str|
                 -> Vec<ScreenWidgetId> {
                    let ids_before: Vec<ScreenWidgetId> = game
                        .at(lp)
                        .screen_widgets()
                        .unwrap_or_else(|| panic!("{screen_name} should expose widgets"))
                        .children()
                        .iter()
                        .map(|c| c.id)
                        .collect();
                    assert!(!ids_before.is_empty(), "{screen_name} must list widgets");
                    let _ = game.hud_layers(lp, [640, 480]);
                    sunrise_client::widgets::end_frame(serial);
                    let _ = game.hud_layers(lp, [640, 480]);
                    sunrise_client::widgets::end_frame(serial + 1);
                    let ids_after: Vec<ScreenWidgetId> = game
                        .at(lp)
                        .screen_widgets()
                        .unwrap()
                        .children()
                        .iter()
                        .map(|c| c.id)
                        .collect();
                    assert_eq!(
                        ids_before, ids_after,
                        "{screen_name} widget ids must stay stable across two frames"
                    );
                    ids_after
                };

            // Pause screen
            game.client.pause_menu = true;
            game.set_screen(lp, Screen::Paused);
            game.observe_screen(lp);
            check_two_frames_stable(game, lp, 50_000, "paused");

            // Options screen: rename "Done", verify draw + hit-test, and test setters.
            game.open_options(lp, false);
            game.observe_screen(lp);
            check_two_frames_stable(game, lp, 50_010, "options");
            let done_key = ApiText::translate("gui.done", vec![]);
            let (done_id, done_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let done = widgets
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&done_key))
                    .expect("options screen lists gui.done");
                (done.id, done.rect)
            };
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                assert!(widgets.set_message(done_id, ApiText::literal("Apply Now")));
                assert!(widgets.set_alpha(done_id, 0.75));
                assert!(widgets.set_label_text_color(done_id, Some(0xFFAA_BBCC)));
                assert!(widgets.set_tab_order_group(done_id, 3));
                assert!(widgets.set_tooltip(
                    done_id,
                    Some(WidgetTooltip::new(ApiText::literal("Confirm choices")))
                ));
                assert!(widgets.set_tooltip_delay(done_id, std::time::Duration::from_millis(50)));
                assert!(widgets.set_sprites(done_id, Some(ButtonSprites::new("test:btn"))));
                assert!(widgets.set_override_render_highlighted_sprite(done_id, Some(true)));
                let updated = widgets.children().iter().find(|c| c.id == done_id).unwrap();
                assert_eq!(updated.message, Some(ApiText::literal("Apply Now")));
                assert_eq!(updated.alpha, 0.75);
                assert_eq!(updated.label_text_color, Some(0xFFAA_BBCC));
                assert_eq!(updated.tab_order_group, 3);
                assert_eq!(updated.override_render_highlighted_sprite, Some(true));
            }
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(50_020);
            let drawn_labels: Vec<String> = sunrise_client::widgets::last_labelled()
                .into_iter()
                .map(|w| w.label)
                .collect();
            assert!(drawn_labels.contains(&"Apply Now".to_owned()));
            assert!(!drawn_labels.contains(&sunrise_client::lang::get("gui.done")));

            // Moving Done blocks the old rect and redirects clicks from the new rect.
            let moved_rect = [12.0, 12.0, 120.0, 20.0];
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(done_id, moved_rect)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(50_021);
            move_mouse(
                game,
                lp, win_id,
                f64::from(done_rect[0] + done_rect[2] / 2.0),
                f64::from(done_rect[1] + done_rect[3] / 2.0),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen,
                Screen::Options,
                "click at old rect must be blocked after set_bounds"
            );

            // Hiding Done prevents both drawing and clicking at its moved rect.
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(done_id, false));
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(50_022);
            let hidden_labels: Vec<String> = sunrise_client::widgets::last_labelled()
                .into_iter()
                .map(|w| w.label)
                .collect();
            assert!(!hidden_labels.contains(&"Apply Now".to_owned()));
            move_mouse(
                game,
                lp, win_id,
                f64::from(moved_rect[0] + moved_rect[2] / 2.0),
                f64::from(moved_rect[1] + moved_rect[3] / 2.0),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen,
                Screen::Options,
                "hidden button must not accept clicks"
            );

            // Restoring visibility and disabling blocks clicks; re-enabling lets moved click close Options.
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(done_id, true));
            assert!(game.at(lp).screen_widgets().unwrap().set_active(done_id, false));
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(50_023);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen,
                Screen::Options,
                "inactive button must not accept clicks"
            );

            assert!(game.at(lp).screen_widgets().unwrap().set_active(done_id, true));
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(50_024);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_ne!(
                game.client.screen,
                Screen::Options,
                "clicking moved Done must close Options"
            );

            // Stale ID after rebuild/switch returns false on setters, remove, and press.
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                assert!(!widgets.set_message(done_id, ApiText::literal("Stale")));
                assert!(!widgets.set_bounds(done_id, [0.0, 0.0, 20.0, 20.0]));
                assert!(!widgets.set_active(done_id, false));
                assert!(!widgets.set_visible(done_id, false));
                assert!(!widgets.remove(done_id));
                assert!(!widgets.press(done_id));
            }

            // Options sub-page (Video), Death screen, Title, and World Select all enumerate stably.
            game.open_options(lp, false);
            game.client
                .chat_ui
                .options
                .show(sunrise_client::options_ui::Page::Video);
            game.observe_screen(lp);
            check_two_frames_stable(game, lp, 50_030, "options_video");

            game.set_screen(lp, Screen::Dead);
            game.observe_screen(lp);
            check_two_frames_stable(game, lp, 50_040, "dead");

            game.set_screen(lp, Screen::Playing);
            let saves = std::env::temp_dir().join("sunrise-widgets-enum-test-no-saves");
            game.client.title.0 = Some(game.new_title(saves));
            game.observe_screen(lp);
            let title_ids = check_two_frames_stable(game, lp, 50_050, "title");

            // In-place Title sub-page change (Mode::Main -> Mode::Create when saves is empty):
            // drops the old page's widget IDs and keeps the new page's IDs stable across frames.
            game.client
                .title
                .0
                .as_mut()
                .unwrap()
                .open_by_id("world_select");
            game.observe_screen(lp);
            let create_ids = check_two_frames_stable(game, lp, 50_060, "world_create");
            assert!(
                title_ids.iter().all(|id| !create_ids.contains(id)),
                "in-place Title Mode::Main -> Mode::Create must give up old page IDs"
            );
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                for &old_id in &title_ids {
                    assert!(
                        !widgets.set_visible(old_id, false),
                        "old Title Mode::Main widget id {old_id:?} must be stale after switching to Mode::Create"
                    );
                }
            }
        })
        });
    });
}

#[test]
#[ignore = "daily"]
fn screen_init_pre_cancel_suppresses_engine_widgets_and_still_runs_init_post() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::screen_init_pre_cancel_suppresses_engine_widgets_and_still_runs_init_post",
        "SUNRISE_WIDGETS_INIT_PRE_CHILD",
        &["window"],
    ) {
        return;
    }

    struct InitPreMod {
        cancel: Arc<AtomicBool>,
        log: Arc<Mutex<Vec<String>>>,
        post_children: Arc<Mutex<Vec<Option<ApiText>>>>,
        pre_pressed: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for InitPreMod {
        fn screen_init_pre(
            &self,
            _host: &dyn ClientHost,
            event: &mut ScreenInitPreEvent<'_>,
        ) -> Flow {
            if event.screen.id != "paused" {
                return Flow::Continue;
            }
            self.log.lock().unwrap().push("pre".into());
            let pressed = self.pre_pressed.clone();
            event.widgets.add_button(Button::new(
                [16.0, 16.0, 90.0, 20.0],
                ApiText::literal("PreMount"),
                move |_, _| pressed.store(true, Ordering::SeqCst),
            ));
            if self.cancel.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }

        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            self.log.lock().unwrap().push("post".into());
            *self.post_children.lock().unwrap() = event
                .widgets
                .children()
                .iter()
                .map(|c| c.message.clone())
                .collect();
            event.widgets.add_button(Button::new(
                [16.0, 44.0, 90.0, 20.0],
                ApiText::literal("PostMount"),
                |_, _| {},
            ));
        }
    }

    let cancel = Arc::new(AtomicBool::new(true));
    let log = Arc::new(Mutex::new(Vec::new()));
    let post_children = Arc::new(Mutex::new(Vec::new()));
    let pre_pressed = Arc::new(AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "init_pre_mod",
        Box::new(InitPreMod {
            cancel: cancel.clone(),
            log: log.clone(),
            post_children: post_children.clone(),
            pre_pressed: pre_pressed.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, win_id) = attach_offscreen_window(game, lp);
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);

                assert_eq!(take_log(&log), ["pre", "post"]);
                // Cancelled Init.Pre suppressed all engine widgets; Init.Post sees only PreMount.
                assert_eq!(
                    *post_children.lock().unwrap(),
                    vec![Some(ApiText::literal("PreMount"))]
                );
                let _ = game.hud_layers(lp, [640, 480]);
                sunrise_client::widgets::end_frame(51_000);
                let labels: Vec<String> = sunrise_client::widgets::last_labelled()
                    .into_iter()
                    .map(|w| w.label)
                    .collect();
                assert!(labels.contains(&"PreMount".to_owned()));
                assert!(labels.contains(&"PostMount".to_owned()));
                assert!(!labels.contains(&sunrise_client::lang::get("menu.returnToGame")));
                assert!(!labels.contains(&sunrise_client::lang::get("menu.options")));

                // Clicking PreMount activates it.
                move_mouse(game, lp, win_id, 40.0, 24.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(pre_pressed.load(Ordering::SeqCst));

                // Non-cancelled Init.Pre places PreMount before PauseScreen's own widgets.
                cancel.store(false, Ordering::SeqCst);
                game.set_screen(lp, Screen::Playing);
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);
                assert_eq!(take_log(&log), ["pre", "post"]);
                let seen = post_children.lock().unwrap().clone();
                assert_eq!(seen[0], Some(ApiText::literal("PreMount")));
                assert_eq!(
                    seen[1],
                    Some(ApiText::translate("menu.returnToGame", vec![]))
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn press_id_and_mutating_widgets_from_screen_input_hooks_and_lazy_discovery() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::press_id_and_mutating_widgets_from_screen_input_hooks_and_lazy_discovery",
        "SUNRISE_WIDGETS_PRESS_HOOK_CHILD",
        &["window"],
    ) {
        return;
    }

    struct InputMutator {
        fired: Arc<AtomicBool>,
        last_release_handled: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for InputMutator {
        fn screen_key_pressed_pre(
            &self,
            host: &mut dyn ClientHost,
            event: &mut ScreenKeyPressedPreEvent<'_>,
        ) -> Flow {
            if event.screen.id != "paused" || event.key != "key.keyboard.f" {
                return Flow::Continue;
            }
            let Some(widgets) = host.screen_widgets() else {
                return Flow::Continue;
            };
            let options_key = ApiText::translate("menu.options", vec![]);
            let stats_key = ApiText::translate("gui.stats", vec![]);
            let options_id = widgets
                .children()
                .iter()
                .find(|c| c.message.as_ref() == Some(&options_key))
                .map(|c| c.id)
                .expect("lazy discovery finds menu.options");
            let stats_id = widgets
                .children()
                .iter()
                .find(|c| c.message.as_ref() == Some(&stats_key))
                .map(|c| c.id)
                .expect("lazy discovery finds gui.stats");
            assert!(widgets.set_message(options_id, ApiText::literal("Config")));
            assert!(widgets.set_visible(stats_id, false));
            self.fired.store(true, Ordering::SeqCst);
            Flow::Cancel
        }

        fn screen_mouse_button_released_post(
            &self,
            _host: &mut dyn ClientHost,
            event: &mut ScreenMouseButtonReleasedPostEvent<'_>,
        ) {
            self.last_release_handled
                .store(event.was_release_handled, Ordering::SeqCst);
        }
    }

    let fired = Arc::new(AtomicBool::new(false));
    let last_release_handled = Arc::new(AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "input_mutator",
        Box::new(InputMutator {
            fired: fired.clone(),
            last_release_handled: last_release_handled.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
            let (_el, win_id) = attach_offscreen_window(game, lp);
            game.client.pause_menu = true;
            game.set_screen(lp, Screen::Paused);
            game.observe_screen(lp);

            // No Init listener ran, so pressing F triggers lazy discovery + live mutation in input hook.
            send_key_control(game, lp, "key f down");
            assert!(fired.load(Ordering::SeqCst));
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_000);
            let labels: Vec<String> = sunrise_client::widgets::last_labelled()
                .into_iter()
                .map(|w| w.label)
                .collect();
            assert!(labels.contains(&"Config".to_owned()));
            assert!(!labels.contains(&sunrise_client::lang::get("gui.stats")));

            // press(id) activates mounted buttons and respects visible/active.
            let custom_pressed = Arc::new(AtomicUsize::new(0));
            let counter = custom_pressed.clone();
            let custom_id = game.at(lp).screen_widgets().unwrap().add_button(Button::new(
                [10.0, 10.0, 80.0, 20.0],
                ApiText::literal("Trigger"),
                move |_, _| {
                    counter.fetch_add(1, Ordering::SeqCst);
                },
            ));
            assert!(game.at(lp).screen_widgets().unwrap().press(custom_id));
            assert_eq!(custom_pressed.load(Ordering::SeqCst), 1);

            assert!(game.at(lp).screen_widgets().unwrap().set_visible(custom_id, false));
            assert!(!game.at(lp).screen_widgets().unwrap().press(custom_id));
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(custom_id, true));
            assert!(game.at(lp).screen_widgets().unwrap().set_active(custom_id, false));
            assert!(!game.at(lp).screen_widgets().unwrap().press(custom_id));
            assert_eq!(custom_pressed.load(Ordering::SeqCst), 1);

            // Moving a PauseScreen button still allows press(id) to activate Pause -> Options.
            let options_id = game
                .at(lp)
                .screen_widgets()
                .unwrap()
                .children()
                .iter()
                .find(|c| c.message == Some(ApiText::literal("Config")))
                .unwrap()
                .id;
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(options_id, [18.0, 18.0, 96.0, 20.0])
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_001);
            assert!(game.at(lp).screen_widgets().unwrap().press(options_id));
            assert_eq!(game.client.screen, Screen::Options);
            // Old id is now stale.
            assert!(!game.at(lp).screen_widgets().unwrap().press(options_id));

            // Clicking a moved PauseScreen button directly at its new bounds also activates it.
            game.client.pause_menu = true;
            game.set_screen(lp, Screen::Paused);
            game.observe_screen(lp);
            let options_key = ApiText::translate("menu.options", vec![]);
            let moved_pause_opt = [18.0, 18.0, 96.0, 20.0];
            let pause_opt_id = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let id = widgets
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&options_key))
                    .unwrap()
                    .id;
                assert!(widgets.set_bounds(id, moved_pause_opt));
                id
            };
            let _ = pause_opt_id;
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_002);
            move_mouse(game, lp, win_id, 50.0, 28.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen,
                Screen::Options,
                "clicking moved PauseScreen Options must open Options"
            );

            // InventoryScreen + RecipeBookComponent: unlabelled ImageButtons (`message == None`)
            // appear in `children()` with stable IDs and can be moved and hidden, while labelled
            // sub-components carry vanilla `AbstractWidget.getMessage()`.
            lp.common.pl.creative = false;
            game.set_screen(lp, Screen::Inventory);
            game.observe_screen(lp);
            let search_msg = ApiText::translate("itemGroup.search", vec![]);
            let (toggle_id, orig_toggle_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let toggle = widgets
                    .children()
                    .iter()
                    .find(|c| {
                        c.message.is_none()
                            && (c.rect[2] - 20.0).abs() < 0.5
                            && (c.rect[3] - 18.0).abs() < 0.5
                    })
                    .expect("closed inventory exposes unlabelled recipe book toggle ImageButton");
                (toggle.id, toggle.rect)
            };
            // Move the unlabelled toggle button: clicking its original rect is blocked, while
            // clicking its moved rect opens RecipeBookComponent.
            let moved_toggle = [18.0, 18.0, 20.0, 18.0];
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(toggle_id, moved_toggle)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_003);
            move_mouse(
                game,
                lp, win_id,
                f64::from(orig_toggle_rect[0] + orig_toggle_rect[2] * 0.5),
                f64::from(orig_toggle_rect[1] + orig_toggle_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(
                !game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .children()
                    .iter()
                    .any(|c| c.message.as_ref() == Some(&search_msg)),
                "clicking moved-away unlabelled toggle's original rect must be blocked"
            );
            move_mouse(game, lp, win_id, 28.0, 27.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            let filter_all = ApiText::translate(
                "options.generic_value",
                vec![
                    ApiText::literal(""),
                    ApiText::translate("gui.recipebook.toggleRecipes.all", vec![]),
                ],
            );
            let filter_craftable = ApiText::translate(
                "options.generic_value",
                vec![
                    ApiText::literal(""),
                    ApiText::translate("gui.recipebook.toggleRecipes.craftable", vec![]),
                ],
            );
            let (search_id, tab_id, filter_id) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let toggle_after = children
                    .iter()
                    .find(|c| c.id == toggle_id)
                    .expect("unlabelled toggle keeps stable id after opening book");
                assert_eq!(toggle_after.message, None);
                let search_id = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&search_msg))
                    .expect("clicking moved unlabelled toggle opens RecipeBookComponent with search EditBox")
                    .id;
                let tab_id = children
                    .iter()
                    .find(|c| {
                        c.message.is_none()
                            && (c.rect[2] - 35.0).abs() < 0.5
                            && (c.rect[3] - 27.0).abs() < 0.5
                    })
                    .expect("open recipe book exposes unlabelled RecipeBookTabButton")
                    .id;
                let filter_id = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&filter_all))
                    .expect("open recipe book exposes craftable filter CycleButton")
                    .id;
                (search_id, tab_id, filter_id)
            };
            // Unlabelled RecipeBookTabButton can also be moved and hidden with a stable ID.
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(tab_id, [18.0, 50.0, 35.0, 27.0])
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(tab_id, false));
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let tab = widgets
                    .children()
                    .iter()
                    .find(|c| c.id == tab_id)
                    .expect("hidden unlabelled tab keeps stable id");
                assert_eq!(tab.message, None);
                assert!(!tab.visible);
                assert_eq!(tab.rect, [18.0, 50.0, 35.0, 27.0]);
            }
            // Pressing the craftable filter toggles its vanilla optionNameValue message while
            // keeping the same stable id.
            assert!(game.at(lp).screen_widgets().unwrap().press(filter_id));
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let filter_after = widgets
                    .children()
                    .iter()
                    .find(|c| c.id == filter_id)
                    .expect("filter button keeps stable id across toggle");
                assert_eq!(filter_after.message.as_ref(), Some(&filter_craftable));
                // Hiding the unlabelled toggle blocks both press(id) and clicks at its moved rect.
                assert!(widgets.set_visible(toggle_id, false));
                assert!(!widgets.press(toggle_id));
            }
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_004);
            move_mouse(game, lp, win_id, 28.0, 27.0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                assert!(
                    widgets
                        .children()
                        .iter()
                        .any(|c| c.message.as_ref() == Some(&search_msg)),
                    "clicking hidden unlabelled toggle must not close RecipeBookComponent"
                );
                assert!(widgets.set_visible(search_id, false));
            }
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_005);

            // `press(id)` on Inventory must return false when the click does not reach that widget
            // (not unconditional true from AbstractContainerScreen's press fallback).
            game.common.level.recipe_book.open = [false; 4];
            assert!(
                !game.at(lp).screen_widgets().unwrap().press(filter_id),
                "press(id) must return false when the click does not reach the Inventory widget"
            );

            // Non-Options route: moving a widget on DebugOptions over Done routes clicks
            // exclusively to the moved widget, and a mismatched-button release does not steal
            // the captured target's ownership.
            game.toggle_debug_options(lp);
            game.observe_screen(lp);
            assert_eq!(game.client.screen, Screen::DebugOptions);
            let perf_msg = ApiText::translate("debug.options.profile.performance", vec![]);
            let default_msg = ApiText::translate("debug.options.profile.default", vec![]);
            let done_msg = ApiText::translate("gui.done", vec![]);
            let (perf_id, default_id, done_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let perf = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&perf_msg))
                    .expect("DebugOptions exposes Performance profile button")
                    .id;
                let default_btn = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&default_msg))
                    .expect("DebugOptions exposes Default profile button")
                    .id;
                let done = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&done_msg))
                    .expect("DebugOptions exposes Done button")
                    .rect;
                (perf, default_btn, done)
            };
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(perf_id, done_rect)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_006);
            assert!(
                !game
                    .client
                    .debug_entries
                    .0
                    .is_using_profile(sunrise_client::debug_entries::Profile::Performance)
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(done_rect[0] + done_rect[2] * 0.5),
                f64::from(done_rect[1] + done_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert!(
                game.client
                    .debug_entries
                    .0
                    .is_using_profile(sunrise_client::debug_entries::Profile::Performance),
                "moved Performance button over Done must receive the press"
            );
            assert_eq!(
                game.client.screen,
                Screen::DebugOptions,
                "Done button underneath moved widget on DebugOptions must not close the screen"
            );
            // A mismatched-button release must not take or clear Left's active captured target.
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                Some(0),
                "Left press must keep active_redirect owned by button 0"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Right, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                Some(0),
                "Right release must not take Left's captured target"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                None,
                "Left release must release Left's captured target"
            );
            // Restore Default profile via press(default_id) before moving on to BlockEditor/Stats/Dialog/Options.
            assert!(game.at(lp).screen_widgets().unwrap().press(default_id));
            game.close_debug_options(lp);
            game.observe_screen(lp);

            // BlockEditor: coincident original bounds, moved slider over coincident buttons,
            // wrong-button release, and hiding the slider mid-drag.
            let be_log = game.open_test_coincident_block_editor(lp, (0, 64, 0));
            game.observe_screen(lp);
            assert_eq!(game.client.screen, Screen::BlockEditor);
            let alpha_msg = ApiText::literal("Alpha");
            let beta_msg = ApiText::literal("Beta");
            let gain_msg = ApiText::literal("Gain");
            let mix_msg = ApiText::literal("Mix");
            let (alpha_id, beta_id, gain_id, mix_id, shared_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let alpha = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&alpha_msg))
                    .expect("BlockEditor exposes Alpha button");
                let beta = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&beta_msg))
                    .expect("BlockEditor exposes Beta button");
                let gain = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&gain_msg))
                    .expect("BlockEditor exposes Gain slider");
                let mix = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&mix_msg))
                    .expect("BlockEditor exposes Mix slider");
                assert_eq!(
                    alpha.rect, beta.rect,
                    "Alpha and Beta share identical original bounds"
                );
                (alpha.id, beta.id, gain.id, mix.id, alpha.rect)
            };
            // Pressing Alpha by id activates ONLY button 1, never coincident button 2.
            assert!(game.at(lp).screen_widgets().unwrap().press(alpha_id));
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["button:1".to_owned()],
                "selected-child dispatch must invoke only Alpha even when Beta has identical bounds"
            );
            // Pressing Beta by id activates ONLY button 2.
            assert!(game.at(lp).screen_widgets().unwrap().press(beta_id));
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["button:2".to_owned()],
                "selected-child dispatch must invoke only Beta when Beta is selected"
            );
            // Move the Gain slider onto the coincident buttons' exact rect.
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(gain_id, shared_rect)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_007);
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "moved slider over coincident buttons must receive only slider press"
            );
            // Vanilla MouseHandler.onButton (`:73-76`) + ContainerEventHandler (`:39-71`):
            // with Left held, a Right press and release clears activeButton so subsequent Left
            // motion sends no drag, Right release dispatches no release action, and a later Left
            // release still reaches the focused child.
            send_mouse_button(game, lp, win_id, MouseButton::Right, true);
            send_mouse_button(game, lp, win_id, MouseButton::Right, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                Some(0),
                "Right press/release must not end Left's captured child focus"
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + shared_rect[2] - 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            assert!(
                be_log.lock().unwrap().is_empty(),
                "Left motion after Right press and release must deliver no drag (vanilla MouseHandler)"
            );
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                Some(0)
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                None,
                "later Left release must reach and clear the captured child"
            );

            // Plain Left drag moves the slider, and hiding it mid-drag cancels cleanly without
            // retargeting Alpha/Beta underneath.
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "plain Left press starts slider drag"
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + shared_rect[2] - 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "plain Left drag must move the captured slider"
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(gain_id, false));
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + shared_rect[2] * 0.5),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            assert!(
                be_log.lock().unwrap().is_empty(),
                "hidden slider mid-drag must neither slide nor retarget buttons underneath"
            );
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                None,
                "hiding captured widget mid-drag must cancel gesture ownership"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // Hide-then-release with no move in between must cancel without dispatching release.
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(gain_id, true));
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "slider press starts drag before hide-then-release"
            );
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                Some(0)
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(gain_id, false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                None,
                "hide-then-release with no move between must cancel gesture ownership"
            );
            assert!(
                be_log.lock().unwrap().is_empty(),
                "hide-then-release must not dispatch release to the hidden widget or underneath"
            );

            // Two-receiver BlockEditor drag: programmatic press(mix_id) while a live physical
            // drag owns Gain must not retarget subsequent drag motion to Mix.
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(gain_id, true));
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "physical Left press captures Gain slider"
            );
            assert!(game.at(lp).screen_widgets().unwrap().press(mix_id));
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:4".to_owned()],
                "ID-directed press(mix_id) invokes Mix once"
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(shared_rect[0] + shared_rect[2] - 10.0),
                f64::from(shared_rect[1] + shared_rect[3] * 0.5),
            );
            assert_eq!(
                std::mem::take(&mut *be_log.lock().unwrap()),
                vec!["slider:3".to_owned()],
                "subsequent physical drag motion must still drive Gain, never Mix"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen_state.0.widgets.active_redirect_button(),
                None
            );
            game.close_block_editor(lp);
            game.observe_screen(lp);

            // Stats: moving Done directly over the non-widget scrollbar routes exclusively to Done.
            game.open_stats(lp);
            game.observe_screen(lp);
            assert_eq!(game.client.screen, Screen::Stats);
            let stats_done_id = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                widgets
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&done_msg))
                    .expect("Stats exposes Done button")
                    .id
            };
            let (gw, _) = game.gui_size();
            let bar_x = ((gw - 280.0) / 2.0).floor() + 280.0 + 6.0;
            let bar_rect = [bar_x, 28.0, 6.0, 40.0];
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(stats_done_id, bar_rect)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_008);
            move_mouse(
                game,
                lp, win_id,
                f64::from(bar_rect[0] + 3.0),
                f64::from(bar_rect[1] + 20.0),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.screen,
                Screen::Paused,
                "moved Done over Stats scrollbar must close Stats rather than grabbing the scrollbar"
            );

            // Dialog: moving an action button directly over a non-widget clickable text link
            // runs only the button and never fires the underlying text click event.
            let dialog = sunrise_command::snbt::parse_fully(
                r#"{type:"minecraft:notice",title:"Notice",body:[{type:"minecraft:plain_message",contents:{text:"CopyMe",click_event:{action:"copy_to_clipboard",value:"SHOULD_NOT_COPY"}}}],action:{label:"Dismiss"}}"#,
            )
            .unwrap();
            use sunrise_client::clipboard::Clipboard as _;
            game.client.clipboard.0.set("UNCHANGED");
            game.show_dialog(lp, &dialog);
            game.observe_screen(lp);
            let dismiss_msg = ApiText::literal("Dismiss");
            let dismiss_id = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                widgets
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&dismiss_msg))
                    .expect("Dialog exposes Dismiss button")
                    .id
            };
            let dialog_layout = sunrise_client::dialog_screen::Layout::new(
                &game.decode_dialog(&dialog, None).unwrap(),
                &game.client.gui.atlas.font,
                game.gui_size(),
            );
            let (line_x, line_y) = dialog_layout
                .placed(0.0)
                .find_map(|(part, _)| match part {
                    sunrise_client::dialog_screen::Part::Line(_, x, y) => Some((x, y)),
                    _ => None,
                })
                .expect("Dialog exposes clickable text line");
            let link_rect = [line_x, line_y, 60.0, 12.0];
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(dismiss_id, link_rect)
            );
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_009);
            move_mouse(
                game,
                lp, win_id,
                f64::from(line_x + 10.0),
                f64::from(line_y + 4.0),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(
                !game.dialog_open(),
                "moved Dismiss button over clickable dialog text must close the dialog"
            );
            assert_eq!(
                game.client.clipboard.0.get(),
                "UNCHANGED",
                "non-widget text link underneath moved dialog button must not run"
            );

            // Two-receiver Dialog drag: programmatic press(second_id) while a live physical
            // drag owns First slider must not retarget subsequent drag motion to Second.
            let two_slider_dialog = sunrise_command::snbt::parse_fully(
                r#"{type:"minecraft:notice",title:"Sliders",inputs:[{type:"minecraft:number_range",key:"first",label:"First",start:0.0f,end:100.0f,initial:10.0f},{type:"minecraft:number_range",key:"second",label:"Second",start:0.0f,end:100.0f,initial:10.0f}],action:{label:"CloseSliders"}}"#,
            )
            .unwrap();
            game.show_dialog(lp, &two_slider_dialog);
            game.observe_screen(lp);
            let close_sliders_msg = ApiText::literal("CloseSliders");
            let (first_rect, second_id, close_sliders_id) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let first = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("First"))
                    })
                    .expect("Dialog exposes First slider");
                let second = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("Second"))
                    })
                    .expect("Dialog exposes Second slider");
                let close = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&close_sliders_msg))
                    .expect("Dialog exposes CloseSliders button");
                (first.rect, second.id, close.id)
            };
            move_mouse(
                game,
                lp, win_id,
                f64::from(first_rect[0] + 6.0),
                f64::from(first_rect[1] + first_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert!(game.at(lp).screen_widgets().unwrap().press(second_id));
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_011);
            let (first_before_drag, second_after_press) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let first = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("First"))
                    })
                    .unwrap()
                    .message
                    .clone();
                let second = children
                    .iter()
                    .find(|c| c.id == second_id)
                    .unwrap()
                    .message
                    .clone();
                (first, second)
            };
            move_mouse(
                game,
                lp, win_id,
                f64::from(first_rect[0] + first_rect[2] - 6.0),
                f64::from(first_rect[1] + first_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_012);
            let (first_after_drag, second_after_drag) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let first = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("First"))
                    })
                    .unwrap()
                    .message
                    .clone();
                let second = children
                    .iter()
                    .find(|c| c.id == second_id)
                    .unwrap()
                    .message
                    .clone();
                (first, second)
            };
            assert_ne!(
                first_after_drag, first_before_drag,
                "physical drag must continue moving the captured First dialog slider"
            );
            assert_eq!(
                second_after_drag, second_after_press,
                "ID-directed press(second_id) must not retarget the live physical drag to Second"
            );
            assert!(game.at(lp).screen_widgets().unwrap().press(close_sliders_id));
            assert!(!game.dialog_open());

            // Station declined-press + bound Merchant trade press:
            // 1) Beacon confirm button with no payment/power selected declines even if forced active.
            game.open_station_client(
                lp, sunrise_gameplay_common::game::stations_common::Station::new_kind(
                    sunrise_gameplay_common::game::stations_common::Kind::Beacon,
                    [0, 64, 0],
                ),
            );
            game.set_screen(lp, Screen::Inventory);
            game.observe_screen(lp);
            let beacon_done_id = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                widgets
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&done_msg))
                    .expect("Beacon exposes confirm button")
                    .id
            };
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_active(beacon_done_id, true)
            );
            assert!(
                !game.at(lp).screen_widgets().unwrap().press(beacon_done_id),
                "unpaid Beacon confirm press must decline via bound native identity"
            );
            assert_eq!(
                game.client.screen,
                Screen::Inventory,
                "declined Beacon confirm press must leave the station open"
            );
            game.close_container_client(lp);
            game.set_screen(lp, Screen::Playing);
            game.observe_screen(lp);

            // 2) Merchant trade button moved over another trade button dispatches its bound row.
            use sunrise_items::items::ItemStack;
            let offer_a = sunrise_sim::merchant::MerchantOffer {
                base_cost_a: sunrise_sim::merchant::ItemCost {
                    stack: ItemStack::new("minecraft:emerald", 1),
                },
                cost_b: None,
                result: ItemStack::new("minecraft:bread", 2),
                uses: 0,
                max_uses: 12,
                reward_exp: true,
                special_price_diff: 0,
                demand: 0,
                price_multiplier: 0.0,
                xp: 1,
            };
            let offer_b = sunrise_sim::merchant::MerchantOffer {
                base_cost_a: sunrise_sim::merchant::ItemCost {
                    stack: ItemStack::new("minecraft:emerald", 2),
                },
                cost_b: None,
                result: ItemStack::new("minecraft:apple", 3),
                uses: 0,
                max_uses: 12,
                reward_exp: true,
                special_price_diff: 0,
                demand: 0,
                price_multiplier: 0.0,
                xp: 1,
            };
            game.open_remote_merchant(
                lp, sunrise_sim::merchant::Session::new(vec![offer_a, offer_b], true),
                None,
            );
            game.observe_screen(lp);
            let (trade0_id, trade1_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                assert!(
                    children.len() >= 2,
                    "Merchant exposes both trade offer buttons"
                );
                (children[0].id, children[1].rect)
            };
            if let Some(m) = lp.common.pl
                .station
                .as_mut()
                .and_then(|s| s.merchant.as_mut())
            {
                m.session.selection_hint = 1;
            }
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(trade0_id, trade1_rect)
            );
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_013);
            move_mouse(
                game,
                lp, win_id,
                f64::from(trade1_rect[0] + trade1_rect[2] * 0.5),
                f64::from(trade1_rect[1] + trade1_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl
                    .station
                    .as_ref()
                    .and_then(|s| s.merchant.as_ref())
                    .map(|m| m.focused),
                Some(Some(0)),
                "moved Merchant trade 0 over trade 1 must focus and select bound row 0"
            );
            game.close_container_client(lp);
            game.set_screen(lp, Screen::Playing);
            game.observe_screen(lp);

            // 3) Programmatic press(id) on an Inventory widget must not leak skip_release into
            // a subsequent real slot click/release, and a physical bound widget press/release
            // consumes its own skip_release on release.
            let saved_player = std::mem::take(&mut lp.common.pl.player);
            let _inv_pipe = sunrise_client_gameplay::game::client_side::native_client_session::tests::logged_client(game, lp);
            lp.common.pl.player = saved_player;
            lp.common.pl.creative = false;
            lp.common.pl.carried = None;
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:stone", 8));
            lp.common.pl.inventory[1] = None;
            game.common.level.recipe_book.open = [false; 4];
            game.common.level.recipe_book.filtering = [false; 4];
            {
                use sunrise_protocol::packets::play::Clientbound;
                use sunrise_protocol::packets::recipes::{
                    HolderSet, RecipeBookAdd, RecipeBookEntry, RecipeDisplay, SlotDisplay,
                };
                let (oak_log, spruce_log, oak_planks, spruce_planks, crafting_table, category) = {
                    let builtin = &game.client.remote.as_ref().unwrap().builtin;
                    let items = builtin.get("minecraft:item").unwrap();
                    let category = builtin
                        .get("minecraft:recipe_book_category")
                        .and_then(|ids| ids.id("minecraft:crafting_building_blocks"))
                        .unwrap_or(0);
                    (
                        items.id("minecraft:oak_log").unwrap(),
                        items.id("minecraft:spruce_log").unwrap(),
                        items.id("minecraft:oak_planks").unwrap(),
                        items.id("minecraft:spruce_planks").unwrap(),
                        items.id("minecraft:crafting_table").unwrap(),
                        category,
                    )
                };
                game.apply_packet(lp, Clientbound::RecipeBookAdd(RecipeBookAdd {
                    entries: vec![
                        RecipeBookEntry {
                            id: 1,
                            display: RecipeDisplay::Shapeless {
                                ingredients: vec![SlotDisplay::Item(oak_log)],
                                result: SlotDisplay::Item(oak_planks),
                                station: SlotDisplay::Item(crafting_table),
                            },
                            group: 1,
                            category,
                            requirements: Some(vec![HolderSet::Items(vec![oak_log])]),
                            flags: 0,
                        },
                        RecipeBookEntry {
                            id: 2,
                            display: RecipeDisplay::Shapeless {
                                ingredients: vec![SlotDisplay::Item(spruce_log)],
                                result: SlotDisplay::Item(spruce_planks),
                                station: SlotDisplay::Item(crafting_table),
                            },
                            group: 1,
                            category,
                            requirements: Some(vec![HolderSet::Items(vec![spruce_log])]),
                            flags: 0,
                        },
                    ],
                    replace: true,
                }))
                .unwrap();
            }
            game.set_screen(lp, Screen::Inventory);
            game.observe_screen(lp);
            let inv_toggle_id = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                widgets
                    .children()
                    .iter()
                    .find(|c| {
                        c.message.is_none()
                            && (c.rect[2] - 20.0).abs() < 0.5
                            && (c.rect[3] - 18.0).abs() < 0.5
                    })
                    .expect("Inventory exposes recipe book toggle button")
                    .id
            };
            assert!(game.at(lp).screen_widgets().unwrap().press(inv_toggle_id));
            let (inv_filter_id, inv_filter_rect, planks_slot_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let filter = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("toggleRecipes"))
                    })
                    .expect("open recipe book exposes craftable filter button");
                let slot = children
                    .iter()
                    .find(|c| {
                        c.message.is_none()
                            && (c.rect[2] - 25.0).abs() < 0.5
                            && (c.rect[3] - 25.0).abs() < 0.5
                    })
                    .expect("open recipe book exposes grouped planks recipe slot");
                (filter.id, filter.rect, slot.rect)
            };
            // Vanilla RecipeBookPage.mouseClicked: while the alternatives overlay is open under
            // active widget overrides, a physical click on an underlying book widget (filter)
            // dismisses the overlay without toggling the underlying widget.
            assert!(game.at(lp).screen_widgets().unwrap().set_alpha(inv_filter_id, 0.9));
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_014);
            move_mouse(
                game,
                lp, win_id,
                f64::from(planks_slot_rect[0] + planks_slot_rect[2] * 0.5),
                f64::from(planks_slot_rect[1] + planks_slot_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Right, true);
            send_mouse_button(game, lp, win_id, MouseButton::Right, false);
            assert!(
                game.recipe_book_overlay_open(),
                "right-clicking a grouped recipe slot must open the alternatives overlay"
            );
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_015);
            let filtering_before_overlay_click = game.common.level.recipe_book.filtering[0];
            move_mouse(
                game,
                lp, win_id,
                f64::from(inv_filter_rect[0] + inv_filter_rect[2] * 0.5),
                f64::from(inv_filter_rect[1] + inv_filter_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(
                !game.recipe_book_overlay_open(),
                "physical click on an underlying book widget must dismiss the alternatives overlay"
            );
            assert_eq!(
                game.common.level.recipe_book.filtering[0], filtering_before_overlay_click,
                "physical click while alternatives overlay is open must not toggle the underlying filter button"
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_alpha(inv_filter_id, 1.0));
            let inv_batch = sunrise_client::hud::HudBatch::new(
                [640, 480],
                game.client.settings.gui_scale_inputs(),
            );
            let (inv_ox, inv_oy) = game.inventory_origin(lp, &inv_batch);
            let (inv_s0x, inv_s0y) = game.slot_position(lp, 0);
            let (inv_s1x, inv_s1y) = game.slot_position(lp, 1);
            move_mouse(
                game,
                lp, win_id,
                f64::from(inv_ox + inv_s0x + 8.0),
                f64::from(inv_oy + inv_s0y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(0), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.inventory[0], None,
                "real left click/release on slot 0 after press(id) must pick up the stack"
            );
            assert_eq!(
                lp.common.pl
                    .carried
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:stone", 8)),
                "slot 0 stack must move into carried after press(id)"
            );
            // Press slot 1 with a carried stack, invoke programmatic press(filter_id) (no physical
            // release), then release slot 1: the stack must still place normally.
            move_mouse(
                game,
                lp, win_id,
                f64::from(inv_ox + inv_s1x + 8.0),
                f64::from(inv_oy + inv_s1y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(1), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert!(game.at(lp).screen_widgets().unwrap().press(inv_filter_id));
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.carried, None,
                "programmatic press(id) must not leak skip_release into a real slot release"
            );
            assert_eq!(
                lp.common.pl.inventory[1]
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:stone", 8)),
                "slot 1 release must place carried stack normally after programmatic press(id)"
            );
            // Physical press + release on a bound inventory widget consumes its own skip_release.
            move_mouse(
                game,
                lp, win_id,
                f64::from(inv_filter_rect[0] + inv_filter_rect[2] * 0.5),
                f64::from(inv_filter_rect[1] + inv_filter_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            move_mouse(
                game,
                lp, win_id,
                f64::from(inv_ox + inv_s1x + 8.0),
                f64::from(inv_oy + inv_s1y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(1), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.inventory[1], None,
                "slot 1 click after physical bound widget press/release must pick up stack"
            );
            assert_eq!(
                lp.common.pl
                    .carried
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:stone", 8)),
                "slot click after physical bound widget press/release must move stack into carried"
            );
            lp.common.pl.carried = None;
            lp.common.pl.inventory[0] = None;
            lp.common.pl.inventory[1] = None;
            game.common.level.recipe_book.open = [false; 4];
            game.apply_packet(lp, sunrise_protocol::packets::play::Clientbound::RecipeBookAdd(
                sunrise_protocol::packets::recipes::RecipeBookAdd {
                    entries: Vec::new(),
                    replace: true,
                },
            ))
            .unwrap();
            game.close_container_client(lp);
            game.client.remote = None;
            drop(_inv_pipe);
            game.set_screen(lp, Screen::Playing);
            game.observe_screen(lp);

            // 4) Programmatic press(id) on a Creative page button must not leak skip_release into
            // a subsequent real slot click/release.
            // Starling: in one window; Bedrock Inventory's two have the hotbar in the other.
            game.client.settings.extras.set_bedrock_inventory(false);
            lp.common.pl.creative = true;
            lp.common.pl.carried = None;
            lp.common.pl.inventory[0] = Some(ItemStack::new("minecraft:diamond", 4));
            lp.common.pl.inventory[1] = None;
            lp.common.pl.inventory[2] = None;
            let added_creative_page_tab = if game.client.creative_screen.0.pages() < 2 {
                let mut extra_tab = game.client.creative_screen.0.tabs[0].clone();
                extra_tab.id = "test:page2".into();
                extra_tab.page = 1;
                game.client.creative_screen.0.tabs.push(extra_tab);
                true
            } else {
                false
            };
            game.client.creative_screen.0.set_page(0);
            game.set_screen(lp, Screen::Creative);
            game.observe_screen(lp);
            let next_page_msg = ApiText::literal(">");
            let prev_page_msg = ApiText::literal("<");
            let (next_page_id, next_page_rect, prev_page_id) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let next = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&next_page_msg))
                    .expect("multi-page Creative screen exposes '>' page button");
                let prev = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&prev_page_msg))
                    .expect("multi-page Creative screen exposes '<' page button")
                    .id;
                (next.id, next.rect, prev)
            };
            assert!(game.at(lp).screen_widgets().unwrap().press(next_page_id));
            assert_eq!(game.client.creative_screen.0.page, 1);
            let creative_batch = sunrise_client::hud::HudBatch::new(
                [640, 480],
                game.client.settings.gui_scale_inputs(),
            );
            let (cr_ox, cr_oy) = game.inventory_origin(lp, &creative_batch);
            let (cr_s0x, cr_s0y) = game.slot_position(lp, 0);
            let (cr_s1x, cr_s1y) = game.slot_position(lp, 1);
            let (cr_s2x, cr_s2y) = game.slot_position(lp, 2);
            move_mouse(
                game,
                lp, win_id,
                f64::from(cr_ox + cr_s0x + 8.0),
                f64::from(cr_oy + cr_s0y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(0), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.inventory[0], None,
                "real left click/release on Creative slot 0 after press(id) must pick up the stack"
            );
            assert_eq!(
                lp.common.pl
                    .carried
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:diamond", 4)),
                "Creative slot 0 stack must move into carried after press(id)"
            );
            // Press Creative slot 1 while carrying, invoke programmatic press(prev_page_id), then
            // release slot 1: the carried stack must still place normally.
            move_mouse(
                game,
                lp, win_id,
                f64::from(cr_ox + cr_s1x + 8.0),
                f64::from(cr_oy + cr_s1y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(1), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            assert!(game.at(lp).screen_widgets().unwrap().press(prev_page_id));
            assert_eq!(game.client.creative_screen.0.page, 0);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.carried, None,
                "programmatic Creative page press(id) must not leak skip_release into slot release"
            );
            assert_eq!(
                lp.common.pl.inventory[1]
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:diamond", 4)),
                "Creative slot 1 release must place carried stack normally after press(id)"
            );
            // Declined physical right-click on a Creative page button under active widget
            // overrides must arm skip_release so releasing over the arrow never throws from cursor.
            assert!(game.at(lp).screen_widgets().unwrap().set_alpha(next_page_id, 0.9));
            let _ = game.hud(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_016);
            lp.common.pl.inventory[1] = None;
            lp.common.pl.carried = Some(ItemStack::new("minecraft:diamond", 4));
            move_mouse(
                game,
                lp, win_id,
                f64::from(next_page_rect[0] + next_page_rect[2] * 0.5),
                f64::from(next_page_rect[1] + next_page_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Right, true);
            send_mouse_button(game, lp, win_id, MouseButton::Right, false);
            assert_eq!(
                game.client.creative_screen.0.page, 0,
                "right-clicking Creative '>' page button must decline activation"
            );
            assert_eq!(
                lp.common.pl
                    .carried
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:diamond", 4)),
                "declined right-click/release on Creative page button must not throw carried item"
            );
            // Confirm skip_release was consumed on the right-release: next slot click places
            // normally (use a distinct empty slot so the press does not form a <250 ms
            // double-click PICKUP_ALL chain with the earlier left click on slot 1).
            move_mouse(
                game,
                lp, win_id,
                f64::from(cr_ox + cr_s2x + 8.0),
                f64::from(cr_oy + cr_s2y + 8.0),
            );
            assert_eq!(game.inventory_target(lp), (Some(2), false));
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                lp.common.pl.carried, None,
                "slot 2 release after declined Creative page right-click must place carried stack"
            );
            assert_eq!(
                lp.common.pl.inventory[2]
                    .as_ref()
                    .map(|s| (s.item.as_ref(), s.count)),
                Some(("minecraft:diamond", 4)),
                "slot 2 must receive the 4 diamonds after declined Creative page right-click"
            );
            lp.common.pl.carried = None;
            lp.common.pl.inventory[0] = None;
            lp.common.pl.inventory[1] = None;
            lp.common.pl.inventory[2] = None;
            if added_creative_page_tab {
                game.client.creative_screen.0.tabs.pop();
            }
            lp.common.pl.creative = false;
            game.close_container_client(lp);
            game.set_screen(lp, Screen::Playing);
            game.observe_screen(lp);

            // Programmatic press(slider_b) during a physical drag on Options slider A must not
            // replace the physical drag owner.
            game.open_options(lp, false);
            game.client
                .chat_ui
                .options
                .show(sunrise_client::options_ui::Page::Sound);
            game.observe_screen(lp);
            let (master_id, master_rect, music_id) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let master = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("soundCategory.master"))
                    })
                    .expect("Options Sound exposes Master Volume slider");
                let music = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("soundCategory.music"))
                    })
                    .expect("Options Sound exposes Music Volume slider");
                (master.id, master.rect, music.id)
            };
            assert!(game.at(lp).screen_widgets().unwrap().set_alpha(master_id, 0.9));
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_017);
            game.client.settings.master_volume = 0.2;
            game.client.settings.volumes[1] = 0.2;
            move_mouse(
                game,
                lp, win_id,
                f64::from(master_rect[0] + 10.0),
                f64::from(master_rect[1] + master_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            let master_after_press = game.client.settings.master_volume;
            assert!(game.at(lp).screen_widgets().unwrap().press(music_id));
            let music_after_press = game.client.settings.volumes[1];
            assert!(
                (music_after_press - 0.2).abs() > 0.05,
                "programmatic press(music_id) must activate the Music slider"
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(master_rect[0] + master_rect[2] - 10.0),
                f64::from(master_rect[1] + master_rect[3] * 0.5),
            );
            assert!(
                game.client.settings.master_volume > master_after_press,
                "physical drag must continue moving Options Master slider after press(music_id)"
            );
            assert_eq!(
                game.client.settings.volumes[1], music_after_press,
                "programmatic press(music_id) must not retarget the live physical drag to Music"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);

            // Moving an engine slider over another engine button routes press, drag, and release
            // exclusively to the moved slider; the button underneath receives none.
            game.open_options(lp, false);
            game.observe_screen(lp);
            let online_msg = ApiText::translate("options.online", vec![]);
            let (fov_id, online_rect) = {
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let children = widgets.children();
                let fov = children
                    .iter()
                    .find(|c| {
                        c.message
                            .as_ref()
                            .is_some_and(|m| format!("{m:?}").contains("options.fov"))
                    })
                    .expect("Options Main exposes FOV slider")
                    .id;
                let online = children
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&online_msg))
                    .expect("Options Main exposes Online button")
                    .rect;
                (fov, online)
            };
            assert!(
                game.at(lp).screen_widgets()
                    .unwrap()
                    .set_bounds(fov_id, online_rect)
            );
            let _ = game.hud_layers(lp, [640, 480]);
            sunrise_client::widgets::end_frame(52_010);
            game.client.settings.fov = 70.0;
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            let fov_after_press = game.client.settings.fov;
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + online_rect[2] - 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            let fov_after_drag = game.client.settings.fov;
            assert!(
                fov_after_drag > fov_after_press,
                "moved slider over Online button must receive plain Left press and drag"
            );
            // Vanilla MouseHandler.onButton (`:73-76`) + AbstractWidget.isValidClickButton:
            // with Left held, a Right press and release clears activeButton so subsequent Left
            // motion sends no drag, yet preserves active_pointer so hiding FOV before Left
            // release cancels through release_resolved without emitting ButtonClick/Changed.
            send_mouse_button(game, lp, win_id, MouseButton::Right, true);
            last_release_handled.store(true, Ordering::SeqCst);
            send_mouse_button(game, lp, win_id, MouseButton::Right, false);
            assert!(
                !last_release_handled.load(Ordering::SeqCst),
                "Right release while Left dragged FOV must not dispatch a release action"
            );
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            assert_eq!(
                game.client.settings.fov, fov_after_drag,
                "Left motion after Right press and release must leave FOV unchanged (vanilla MouseHandler)"
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(fov_id, false));
            last_release_handled.store(true, Ordering::SeqCst);
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert!(
                !last_release_handled.load(Ordering::SeqCst),
                "Left release after hiding FOV must cancel via release_resolved without ButtonClick/Changed"
            );

            // Plain Left drag + hide mid-drag cancels further drag motion.
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(fov_id, true));
            game.client.settings.fov = 70.0;
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, true);
            let fov_after_plain_press = game.client.settings.fov;
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + online_rect[2] - 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            let fov_after_plain_drag = game.client.settings.fov;
            assert!(
                fov_after_plain_drag > fov_after_plain_press,
                "re-shown moved slider must receive plain Left press and drag"
            );
            assert!(game.at(lp).screen_widgets().unwrap().set_visible(fov_id, false));
            move_mouse(
                game,
                lp, win_id,
                f64::from(online_rect[0] + 10.0),
                f64::from(online_rect[1] + online_rect[3] * 0.5),
            );
            assert_eq!(
                game.client.settings.fov, fov_after_plain_drag,
                "hiding Options slider mid-drag must cancel further Left drag motion"
            );
            send_mouse_button(game, lp, win_id, MouseButton::Left, false);
            assert_eq!(
                game.client.chat_ui.options.page(),
                sunrise_client::options_ui::Page::Main,
                "button underneath a moved widget must receive neither press, drag, nor release"
            );
        });
        });
    });
}

#[test]
#[ignore = "daily"]
fn resize_rebuilds_default_screens_and_repositions_overriding_screens() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::resize_rebuilds_default_screens_and_repositions_overriding_screens",
        "SUNRISE_WIDGETS_RESIZE_RULES_CHILD",
        &["window"],
    ) {
        return;
    }

    struct ResizeProbe {
        pre_count: Arc<AtomicUsize>,
        post_count: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for ResizeProbe {
        fn screen_init_pre(
            &self,
            _host: &dyn ClientHost,
            _event: &mut ScreenInitPreEvent<'_>,
        ) -> Flow {
            self.pre_count.fetch_add(1, Ordering::SeqCst);
            Flow::Continue
        }

        fn screen_init_post(&self, _host: &dyn ClientHost, _event: &mut ScreenInitPostEvent<'_>) {
            self.post_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    let pre_count = Arc::new(AtomicUsize::new(0));
    let post_count = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "resize_probe",
        Box::new(ResizeProbe {
            pre_count: pre_count.clone(),
            post_count: post_count.clone(),
        }),
    )]
    .into();

    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, win_id) = attach_offscreen_window(game, lp);

                // 1) PauseScreen inherits Screen.repositionElements() -> rebuildWidgets().
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);
                assert_eq!(pre_count.load(Ordering::SeqCst), 1);
                assert_eq!(post_count.load(Ordering::SeqCst), 1);
                let options_key = ApiText::translate("menu.options", vec![]);
                let pause_opt_id = game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&options_key))
                    .unwrap()
                    .id;
                assert!(
                    game.at(lp)
                        .screen_widgets()
                        .unwrap()
                        .set_message(pause_opt_id, ApiText::literal("Renamed"))
                );
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(800, 600)),
                    InputOrigin::User,
                );
                assert_eq!(pre_count.load(Ordering::SeqCst), 2);
                assert_eq!(post_count.load(Ordering::SeqCst), 2);
                // Old id is stale and message reverted to vanilla translation key.
                let rebuilt_opt_id = game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&options_key))
                    .expect("rebuilt pause screen restores menu.options")
                    .id;
                assert_ne!(rebuilt_opt_id, pause_opt_id);

                // 2) OptionsScreen overrides repositionElements(): clears only engine bounds overrides.
                game.open_options(lp, false);
                game.observe_screen(lp);
                let pre_before = pre_count.load(Ordering::SeqCst);
                let post_before = post_count.load(Ordering::SeqCst);
                let done_key = ApiText::translate("gui.done", vec![]);
                let done_id = game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .children()
                    .iter()
                    .find(|c| c.message.as_ref() == Some(&done_key))
                    .unwrap()
                    .id;
                let custom_bounds = [10.0, 10.0, 90.0, 20.0];
                let mounted_bounds = [15.0, 15.0, 60.0, 20.0];
                let mounted_id = {
                    let mut host = game.at(lp);
                    let widgets = host.screen_widgets().unwrap();
                    assert!(widgets.set_bounds(done_id, custom_bounds));
                    assert!(widgets.set_message(done_id, ApiText::literal("Finish")));
                    assert!(widgets.set_active(done_id, false));
                    assert!(widgets.set_alpha(done_id, 0.5));
                    widgets.add_button(Button::new(
                        mounted_bounds,
                        ApiText::literal("Pinned"),
                        |_, _| {},
                    ))
                };
                game.handle_window_event(
                    lp,
                    &NoLoop,
                    win_id,
                    WindowEvent::Resized(PhysicalSize::new(960, 720)),
                    InputOrigin::User,
                );
                assert_eq!(pre_count.load(Ordering::SeqCst), pre_before);
                assert_eq!(post_count.load(Ordering::SeqCst), post_before);
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let done_after = widgets
                    .children()
                    .iter()
                    .find(|c| c.id == done_id)
                    .expect("options Done keeps same id across reposition resize");
                assert_ne!(
                    done_after.rect, custom_bounds,
                    "engine bounds override clears on reposition resize"
                );
                assert_eq!(done_after.message, Some(ApiText::literal("Finish")));
                assert!(!done_after.active);
                assert_eq!(done_after.alpha, 0.5);
                let mounted_after = widgets
                    .children()
                    .iter()
                    .find(|c| c.id == mounted_id)
                    .expect("mounted widget survives reposition resize");
                assert_eq!(
                    mounted_after.rect, mounted_bounds,
                    "mounted mod widget keeps its own bounds on reposition resize"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn custom_widget_mouse_moved_and_should_take_focus_after_interaction() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::custom_widget_mouse_moved_and_should_take_focus_after_interaction",
        "SUNRISE_WIDGETS_CUSTOM_HOVER_FOCUS_CHILD",
        &["window"],
    ) {
        return;
    }

    struct HoverNoFocusWidget {
        moved: Arc<Mutex<Vec<[f32; 2]>>>,
        clicked: Arc<AtomicBool>,
    }

    impl ScreenWidget for HoverNoFocusWidget {
        fn bounds(&self) -> [f32; 4] {
            [200.0, 20.0, 80.0, 20.0]
        }

        fn mouse_moved(&mut self, _host: &mut dyn ClientHost, mouse: [f32; 2]) {
            self.moved.lock().unwrap().push(mouse);
        }

        fn mouse_clicked(
            &mut self,
            _host: &mut dyn ClientHost,
            _mouse: [f32; 2],
            _button: i32,
            _modifiers: u32,
            _double_click: bool,
        ) -> bool {
            self.clicked.store(true, Ordering::SeqCst);
            true
        }

        fn should_take_focus_after_interaction(&self) -> bool {
            false
        }
    }

    with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, win_id) = attach_offscreen_window(game, lp);
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);

                let moved = Arc::new(Mutex::new(Vec::new()));
                let clicked = Arc::new(AtomicBool::new(false));
                let field_id = {
                    let mut host = game.at(lp);
                    let widgets = host.screen_widgets().unwrap();
                    let field_id =
                        widgets.add_text_field(TextField::new([20.0, 20.0, 120.0, 20.0], 32));
                    widgets.add_widget(Box::new(HoverNoFocusWidget {
                        moved: moved.clone(),
                        clicked: clicked.clone(),
                    }));
                    assert!(widgets.set_initial_focus(field_id));
                    field_id
                };
                assert_eq!(
                    game.client.screen_state.0.widgets.focused_id(),
                    Some(field_id)
                );

                move_mouse(game, lp, win_id, 220.0, 30.0);
                assert!(
                    !moved.lock().unwrap().is_empty(),
                    "custom ScreenWidget::mouse_moved must receive pointer movement"
                );

                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);
                assert!(clicked.load(Ordering::SeqCst));
                assert_eq!(
                    game.client.screen_state.0.widgets.focused_id(),
                    Some(field_id),
                    "should_take_focus_after_interaction() == false must leave prior focus intact"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn discovery_replay_has_no_callback_or_live_state_side_effects() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::discovery_replay_has_no_callback_or_live_state_side_effects",
        "SUNRISE_WIDGETS_DISCOVERY_PURE_CHILD",
        &["window"],
    ) {
        return;
    }

    struct BgProbe {
        bg_calls: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for BgProbe {
        fn screen_transparent_background(
            &self,
            _host: &dyn ClientHost,
            _event: &mut mod_api::ScreenTransparentBackgroundEvent<'_>,
        ) -> Flow {
            self.bg_calls.fetch_add(1, Ordering::SeqCst);
            Flow::Continue
        }
    }

    let bg_calls = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "bg_probe",
        Box::new(BgProbe {
            bg_calls: bg_calls.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, _win_id) = attach_offscreen_window(game, lp);

                // 1. Inventory discovery must not dispatch `screen_transparent_background`.
                game.set_screen(lp, Screen::Inventory);
                game.observe_screen(lp);
                let mut host = game.at(lp);
                let _ = host.screen_widgets().expect("inventory screen widgets");
                assert_eq!(
                    bg_calls.load(Ordering::SeqCst),
                    0,
                    "discovery replay must not dispatch screen_transparent_background"
                );

                // 2. Creative Search discovery must not mutate live `creative_screen.0.search` fields.
                game.set_screen(lp, Screen::Creative);
                let search_tab = game
                    .client
                    .creative_screen
                    .0
                    .search_tab()
                    .expect("creative search tab");
                game.client.creative_screen.0.select(search_tab);
                game.client.creative_screen.0.search.x = 7.0;
                game.client.creative_screen.0.search.y = 9.0;
                game.client.creative_screen.0.search.focused = false;
                game.client.creative_screen.0.search.bordered = true;
                game.client.creative_screen.0.search.text_color = 0xFF11_2233;
                game.client.creative_screen.0.search.max_length = 12;
                game.observe_screen(lp);
                let mut host = game.at(lp);
                let _ = host.screen_widgets().expect("creative screen widgets");
                assert_eq!(game.client.creative_screen.0.search.x, 7.0);
                assert_eq!(game.client.creative_screen.0.search.y, 9.0);
                assert!(!game.client.creative_screen.0.search.focused);
                assert!(game.client.creative_screen.0.search.bordered);
                assert_eq!(game.client.creative_screen.0.search.text_color, 0xFF11_2233);
                assert_eq!(game.client.creative_screen.0.search.max_length, 12);

                // 3. Options discovery must not consume or overwrite an in-flight `frame_draw`.
                game.open_options(lp, false);
                game.observe_screen(lp);
                let mut batch = HudBatch::new([640, 480], game.client.settings.gui_scale_inputs());
                let output = game
                    .client
                    .renderer
                    .0
                    .as_ref()
                    .map_or(Default::default(), |r| r.output());
                game.client.chat_ui.options.draw_background(
                    &game.client.settings,
                    output,
                    &mut batch,
                    &game.client.gui.atlas,
                );
                let mut host = game.at(lp);
                let _ = host.screen_widgets().expect("options screen widgets");
                // Completing the in-flight live Options draw must still succeed without panicking.
                game.client.chat_ui.options.draw_contents(
                    &game.client.settings,
                    &mut batch,
                    &game.client.gui.atlas,
                    game.client.cursor,
                );
                game.client.chat_ui.options.draw_overlays(
                    &mut batch,
                    &game.client.gui.atlas,
                    game.client.cursor,
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn callback_clear_and_replace_does_not_overwrite_replacement_slot() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::callback_clear_and_replace_does_not_overwrite_replacement_slot",
        "SUNRISE_WIDGETS_CALLBACK_REPLACE_CHILD",
        &["window"],
    ) {
        return;
    }

    with_mods(Vec::new().into(), || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, win_id) = attach_offscreen_window(game, lp);
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);

                let first_drops = Arc::new(AtomicUsize::new(0));
                let replacement_presses = Arc::new(AtomicUsize::new(0));
                let replacement_id = Arc::new(Mutex::new(None));

                let first_drop_guard = DropCounter(first_drops.clone());
                let rep_presses = replacement_presses.clone();
                let rep_id_slot = replacement_id.clone();

                let first_id = game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .add_button(Button::new(
                        [16.0, 16.0, 120.0, 20.0],
                        ApiText::literal("ReplaceMe"),
                        move |_state, host| {
                            let _ = &first_drop_guard;
                            let widgets = host.screen_widgets().expect("active screen widgets");
                            widgets.clear();
                            let presses = rep_presses.clone();
                            let new_id = widgets.add_button(Button::new(
                                [16.0, 16.0, 120.0, 20.0],
                                ApiText::literal("Replacement"),
                                move |_state, _host| {
                                    presses.fetch_add(1, Ordering::SeqCst);
                                },
                            ));
                            *rep_id_slot.lock().unwrap() = Some(new_id);
                        },
                    ));

                // Click the first button: its callback clears and adds a replacement at slot 0.
                move_mouse(game, lp, win_id, 40.0, 26.0);
                send_mouse_button(game, lp, win_id, MouseButton::Left, true);
                send_mouse_button(game, lp, win_id, MouseButton::Left, false);

                let new_id = replacement_id
                    .lock()
                    .unwrap()
                    .expect("callback added replacement button");
                assert_ne!(new_id, first_id);
                assert_eq!(
                    first_drops.load(Ordering::SeqCst),
                    1,
                    "removed callback owner must be disposed, not restored over slot 0"
                );
                {
                    let mut host = game.at(lp);
                    let widgets = host.screen_widgets().unwrap();
                    let children = widgets.children();
                    assert_eq!(children.len(), 1);
                    assert_eq!(children[0].id, new_id);
                    assert_eq!(children[0].message, Some(ApiText::literal("Replacement")));
                    assert!(widgets.press(new_id));
                }
                assert_eq!(replacement_presses.load(Ordering::SeqCst), 1);
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn render_pre_veto_preserves_widget_ids_and_overrides() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::render_pre_veto_preserves_widget_ids_and_overrides",
        "SUNRISE_WIDGETS_RENDER_VETO_CHILD",
        &["window"],
    ) {
        return;
    }

    struct VetoMod {
        veto: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for VetoMod {
        fn screen_render_pre(
            &self,
            _host: &dyn ClientHost,
            _event: &mut mod_api::ScreenRenderPreEvent<'_>,
        ) -> Flow {
            if self.veto.load(Ordering::SeqCst) {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    let veto = Arc::new(AtomicBool::new(false));
    let mods = vec![ModEntry::new(
        "veto_probe",
        Box::new(VetoMod { veto: veto.clone() }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (_el, _win_id) = attach_offscreen_window(game, lp);
                game.client.pause_menu = true;
                game.set_screen(lp, Screen::Paused);
                game.observe_screen(lp);

                let ids_before: Vec<ScreenWidgetId> = game
                    .at(lp)
                    .screen_widgets()
                    .unwrap()
                    .children()
                    .iter()
                    .map(|c| c.id)
                    .collect();
                assert!(!ids_before.is_empty());
                let target_id = ids_before[0];

                // Veto one rendered frame via ScreenEvent.Render.Pre.
                veto.store(true, Ordering::SeqCst);
                let _ = game.hud_layers(lp, [640, 480]);
                sunrise_client::widgets::end_frame(60_001);

                // Live membership and existing IDs must remain intact after the vetoed frame.
                let mut host = game.at(lp);
                let widgets = host.screen_widgets().unwrap();
                let ids_after: Vec<ScreenWidgetId> =
                    widgets.children().iter().map(|c| c.id).collect();
                assert_eq!(ids_before, ids_after);
                assert!(
                    widgets.set_message(target_id, ApiText::literal("Still Alive")),
                    "existing widget id must remain mutable after a Render.Pre veto"
                );
            });
        });
    });
}

#[test]
#[ignore = "daily"]
fn closing_overlay_preserves_revealed_screen_widgets_without_reinit() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::closing_overlay_preserves_revealed_screen_widgets_without_reinit",
        "SUNRISE_WIDGETS_OVERLAY_REVEAL_CHILD",
        &["window"],
    ) {
        return;
    }

    struct OverlayRevealProbe {
        chat_inits: Arc<AtomicUsize>,
        prompt_inits: Arc<AtomicUsize>,
        chat_drops: Arc<AtomicUsize>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for OverlayRevealProbe {
        fn screen_init_post(&self, _host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id == "chat" {
                self.chat_inits.fetch_add(1, Ordering::SeqCst);
                let drop_guard = DropCounter(self.chat_drops.clone());
                event.widgets.add_button(Button::new(
                    [10.0, 10.0, 90.0, 20.0],
                    ApiText::literal("ChatKeep"),
                    move |_state, _host| {
                        let _ = &drop_guard;
                    },
                ));
            } else if event.screen.id == "link_prompt" {
                self.prompt_inits.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    let chat_inits = Arc::new(AtomicUsize::new(0));
    let prompt_inits = Arc::new(AtomicUsize::new(0));
    let chat_drops = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "overlay_reveal_probe",
        Box::new(OverlayRevealProbe {
            chat_inits: chat_inits.clone(),
            prompt_inits: prompt_inits.clone(),
            chat_drops: chat_drops.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
            let (_el, _win_id) = attach_offscreen_window(game, lp);

            // Open chat screen and verify init fired once with our mounted button.
            game.set_screen(lp, Screen::Chat);
            game.observe_screen(lp);
            assert_eq!(chat_inits.load(Ordering::SeqCst), 1);
            let chat_btn_id = game
                .at(lp)
                .screen_widgets()
                .unwrap()
                .children()
                .iter()
                .find(|c| c.message == Some(ApiText::literal("ChatKeep")))
                .expect("chat mounted button")
                .id;

            // Open a link_prompt overlay over chat.
            game.client.link_prompt = Some("https://example.com".into());
            game.observe_screen(lp);
            assert_eq!(prompt_inits.load(Ordering::SeqCst), 1);
            assert_eq!(
                chat_drops.load(Ordering::SeqCst),
                0,
                "underlying chat widgets must stay alive while overlay is open"
            );
            let overlay_btn_id = {
                let mut host = game.at(lp);
                let overlay_widgets = host.screen_widgets().unwrap();
                assert!(
                    !overlay_widgets
                        .children()
                        .iter()
                        .any(|c| c.id == chat_btn_id),
                    "overlay widget IDs must not collide with suspended background IDs"
                );
                assert!(
                    !overlay_widgets.set_message(chat_btn_id, ApiText::literal("Stale")),
                    "suspended background ID must not mutate an overlay widget"
                );
                assert!(
                    !overlay_widgets.remove(chat_btn_id),
                    "suspended background ID must not remove an overlay widget"
                );
                assert!(
                    !overlay_widgets.press(chat_btn_id),
                    "suspended background ID must not press an overlay widget"
                );
                let id = overlay_widgets.add_button(Button::new(
                    [10.0, 40.0, 90.0, 20.0],
                    ApiText::literal("OverlayBtn"),
                    |_state, _host| {},
                ));
                assert!(
                    id.raw() > chat_btn_id.raw(),
                    "overlay next_id must be seeded from the suspended screen"
                );
                id
            };

            // Close the link_prompt overlay: chat is revealed without re-running Init.Pre/Post.
            game.answer_link_prompt(lp, false);
            game.observe_screen(lp);
            assert_eq!(
                chat_inits.load(Ordering::SeqCst),
                1,
                "closing an overlay must not re-run Init on the revealed screen"
            );
            assert_eq!(chat_drops.load(Ordering::SeqCst), 0);
            let mut host = game.at(lp);
            let revealed = host.screen_widgets().unwrap();
            assert!(
                revealed.children().iter().any(|c| c.id == chat_btn_id),
                "revealed chat screen must keep its existing mounted widget ID"
            );
            let post_reveal_id = revealed.add_button(Button::new(
                [10.0, 70.0, 90.0, 20.0],
                ApiText::literal("AfterReveal"),
                |_state, _host| {},
            ));
            assert!(
                post_reveal_id.raw() > overlay_btn_id.raw(),
                "revealed screen must keep max next_id so old overlay IDs never alias new widgets"
            );
            assert!(
                !revealed.set_message(overlay_btn_id, ApiText::literal("StaleOverlay")),
                "old overlay ID must not act on a revealed screen widget"
            );
            assert!(
                !revealed.remove(overlay_btn_id),
                "old overlay ID must not remove a revealed screen widget"
            );
        });
        });
    });
}

/// #7385: a mounted text field's formatter (`EditBox.addFormatter`) draws in place of the value
/// and never reaches narration (`EditBox.updateWidgetNarration` reads the raw value). A field
/// holding `hunter2` behind a one-`*`-per-character mask draws exactly as the stock edit box
/// holding `*******` and keeps `hunter2` as its value. Each case runs in its own process:
/// - `masked`: the caret at the end, one run at offset 0.
/// - `caret`: the caret inside the value, the second run starts at the caret's offset.
/// - `panics`: a formatter that panics draws nothing of the value, is contained, and is reported.
#[test]
#[ignore = "daily"]
fn a_text_field_formatter_draws_in_place_of_the_value() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::a_text_field_formatter_draws_in_place_of_the_value",
        "SUNRISE_WIDGET_FORMATTER_CHILD",
        &["masked", "caret", "panics"],
    ) {
        return;
    }
    use std::time::{Duration, Instant};
    use sunrise_client::widgets;
    use sunrise_client::widgets::What;
    use sunrise_client_gameplay::game::screen_widgets::MountedWidgetKind;
    let case = std::env::var("SUNRISE_WIDGET_FORMATTER_CHILD").unwrap();
    let runs: Arc<Mutex<Vec<(String, usize)>>> = Arc::default();
    struct Secret {
        case: String,
        runs: Arc<Mutex<Vec<(String, usize)>>>,
    }
    #[mod_api::__subscriptions]
    impl Hooks for Secret {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            let case = self.case.clone();
            let runs = self.runs.clone();
            let field = event.widgets.add_text_field(
                TextField::new([10.0, 40.0, 120.0, 20.0], 32)
                    .value("hunter2")
                    .formatter(move |run, at| {
                        runs.lock().unwrap().push((run.to_owned(), at));
                        if case == "panics" {
                            panic!("the formatter fails");
                        }
                        ApiText::literal("*".repeat(run.chars().count()))
                    }),
            );
            event.widgets.set_initial_focus(field);
        }
    }
    let secret = Secret {
        case: case.clone(),
        runs: runs.clone(),
    };
    with_mods(
        vec![ModEntry::new("secret_field", Box::new(secret))].into(),
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                game.set_screen(lp, Screen::Paused);
                game.client.cursor = (1.0, 1.0);
                let focus_time = Instant::now();
                game.with_mounted_widget(0, |_, entry| {
                    let MountedWidgetKind::TextField { edit_box, .. } = &mut entry.kind else {
                        panic!("expected the secret text field")
                    };
                    assert_eq!(edit_box.value, "hunter2", "the value is untouched");
                    if case == "caret" {
                        edit_box.set_cursor(3, false);
                    }
                    edit_box.reset_blink_at(focus_time);
                });
                let visible_at = focus_time + Duration::from_millis(299);
                widgets::set_narrating(true);
                widgets::begin_screen(|| widgets::ScreenInfo::new("paused", ""));
                let mut ours = HudBatch::scratch([320, 240]);
                game.draw_mounted_screen_widgets_at(lp, &mut ours, visible_at);
                widgets::end_frame(1);
                widgets::set_narrating(false);
                let narration = widgets::take_last_narration();

                let drawn_in_place = matches!(case.as_str(), "masked" | "caret");
                let mut stock = HudBatch::scratch([320, 240]);
                let mut stock_field = sunrise_client::ui::EditBox::new(10.0, 40.0, 120.0, 20.0);
                stock_field.max_length = 32;
                stock_field.set_value(if drawn_in_place { "*******" } else { "hunter2" });
                if case == "caret" {
                    stock_field.set_cursor(3, false);
                }
                stock_field.focused = true;
                stock_field.reset_blink_at(focus_time);
                stock_field.draw_at(&mut stock, &game.client.gui.atlas, None, visible_at);
                assert!(!stock.vertices.is_empty());
                if drawn_in_place {
                    assert_eq!(
                        bytemuck::cast_slice::<_, u8>(&ours.vertices),
                        bytemuck::cast_slice::<_, u8>(&stock.vertices),
                        "the mask draws as the stock field holding the masked text"
                    );
                } else {
                    assert!(
                        ours.vertices.len() < stock.vertices.len(),
                        "a failing formatter draws nothing of the value: {} vertices against {}",
                        ours.vertices.len(),
                        stock.vertices.len()
                    );
                    let notices = mod_api::__private::take_hook_panics();
                    assert_eq!(notices.len(), 1, "{notices:?}");
                    assert_eq!(notices[0].hook, "text_field_format");
                    assert_eq!(notices[0].mod_id, "secret_field");
                }
                if case == "caret" {
                    let runs = runs.lock().unwrap();
                    assert!(
                        runs.contains(&("hun".to_owned(), 0))
                            && runs.contains(&("ter2".to_owned(), 3)),
                        "the second run starts at the caret's offset: {runs:?}"
                    );
                }
                assert!(
                    narration.items.iter().any(
                        |item| matches!(&item.what, What::EditBox { value, .. } if value == "hunter2")
                    ),
                    "narration reads the raw value: {:?}",
                    narration.items.iter().map(|item| &item.what).collect::<Vec<_>>()
                );
            });
            });
        },
    );
}

/// #7364: `screen_focus` names the focused child by live id (initial focus, Tab, removal, moved/hidden overrides, and rows).
#[test]
#[ignore = "daily"]
fn screen_focus_names_the_focused_child() {
    if run_fresh_cases(
        "cut_layout::game::client_side::native_hooks_client::base::screen_widgets_tests::screen_focus_names_the_focused_child",
        "SUNRISE_WIDGET_FOCUS_ID_CHILD",
        &["twins"],
    ) {
        return;
    }
    use mod_api::prelude::{ClientInputClientHost, ScreensClientHost};
    use mod_api::{ClientModifiers, KeyAction};
    static IDS: Mutex<Vec<ScreenWidgetId>> = Mutex::new(Vec::new());
    struct Twins;
    #[mod_api::__subscriptions]
    impl Hooks for Twins {
        fn screen_init_post(&self, _: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
            if event.screen.id != "paused" {
                return;
            }
            let rect = [10.0, 10.0, 80.0, 20.0];
            let first =
                event
                    .widgets
                    .add_button(Button::new(rect, ApiText::literal("A"), |_, _| {}));
            let second =
                event
                    .widgets
                    .add_button(Button::new(rect, ApiText::literal("B"), |_, _| {}));
            assert!(event.widgets.set_initial_focus(second));
            *IDS.lock().unwrap() = vec![first, second];
        }
    }
    with_mods(
        vec![ModEntry::new("twin_buttons", Box::new(Twins))].into(),
        || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (_event_loop, _window) = attach_offscreen_window(game, lp);
                    game.client.pause_menu = true;
                    game.set_screen(lp, Screen::Paused);
                    game.observe_screen(lp);
                    let _ = game.hud_layers(lp, [640, 480]);
                    sunrise_client::widgets::end_frame(1);
                    let ids = IDS.lock().unwrap().clone();
                    assert_eq!(ids.len(), 2, "the twins are mounted");
                    let focus =
                        ScreensClientHost::screen_focus(&game.at_ref(lp)).expect("the second twin");
                    assert_eq!(focus.widget, Some(ids[1]), "the second twin, not the first");

                    let (mut twins, mut own) = (Vec::new(), false);
                    for serial in 2..42 {
                        for action in [KeyAction::Press, KeyAction::Release] {
                            let tab = ClientInputClientHost::inject_key(
                                &mut game.at(lp),
                                "key.keyboard.tab",
                                action,
                                ClientModifiers::default(),
                            );
                            assert!(tab);
                        }
                        let _ = game.hud_layers(lp, [640, 480]);
                        sunrise_client::widgets::end_frame(serial);
                        let Some(focus) = ScreensClientHost::screen_focus(&game.at_ref(lp)) else {
                            continue;
                        };
                        let widget = focus.widget.unwrap_or_else(|| {
                            panic!("Tab on the pause screen names a listed child: {focus:?}")
                        });
                        let rect = game
                            .at(lp)
                            .screen_widgets()
                            .expect("the pause screen is open")
                            .child(widget)
                            .map(|child| child.rect)
                            .expect("the named child is listed");
                        assert!(
                            rect.iter()
                                .zip(focus.rect)
                                .all(|(a, b)| (a - b).abs() < 0.5),
                            "{rect:?} is where focus is: {focus:?}"
                        );
                        if ids.contains(&widget) {
                            if !twins.contains(&widget) {
                                twins.push(widget);
                            }
                        } else {
                            own = true;
                        }
                    }
                    assert_eq!(twins.len(), 2, "Tab names each twin by its own id");
                    assert!(own, "Tab names the pause screen's own buttons");

                    // Removing the focused mounted widget clears `screen_focus().widget` immediately before any redraw.
                    game.client.menu_focus.focus = Some(sunrise_client::widgets::Target {
                        rect: [10.0, 10.0, 80.0, 20.0],
                        kind: sunrise_client::widgets::Kind::Mounted {
                            id: ids[1].raw(),
                            field: false,
                        },
                    });
                    assert_eq!(
                        ScreensClientHost::screen_focus(&game.at_ref(lp)).and_then(|f| f.widget),
                        Some(ids[1])
                    );
                    assert!(game.at(lp).screen_widgets().unwrap().remove(ids[1]));
                    assert_eq!(
                        ScreensClientHost::screen_focus(&game.at_ref(lp)).and_then(|f| f.widget),
                        None,
                        "removed mounted widget must not report its id"
                    );

                    // Verify moved engine button resolves without refreshing `children_cache` and a `Kind::Row` never matches a hidden button.
                    let own_id = game
                        .at(lp)
                        .screen_widgets()
                        .unwrap()
                        .children()
                        .iter()
                        .find(|child| !ids.contains(&child.id))
                        .expect("an engine child")
                        .id;
                    let moved_rect = [220.0, 40.0, 90.0, 20.0];
                    assert!(
                        game.at(lp)
                            .screen_widgets()
                            .unwrap()
                            .set_bounds(own_id, moved_rect)
                    );
                    let _ = game.hud_layers(lp, [640, 480]);
                    sunrise_client::widgets::end_frame(43);
                    game.client.menu_focus.focus = Some(sunrise_client::widgets::Target {
                        rect: moved_rect,
                        kind: sunrise_client::widgets::Kind::Button,
                    });
                    assert_eq!(
                        ScreensClientHost::screen_focus(&game.at_ref(lp)).and_then(|f| f.widget),
                        Some(own_id),
                        "moved engine button resolves without refreshing children_cache"
                    );
                    assert!(
                        game.at(lp)
                            .screen_widgets()
                            .unwrap()
                            .set_visible(own_id, false)
                    );
                    game.client.menu_focus.focus = Some(sunrise_client::widgets::Target {
                        rect: moved_rect,
                        kind: sunrise_client::widgets::Kind::Row,
                    });
                    assert_eq!(
                        ScreensClientHost::screen_focus(&game.at_ref(lp)).and_then(|f| f.widget),
                        None,
                        "list row coinciding with a hidden engine button must not name that button"
                    );
                });
            });
        },
    );
}
