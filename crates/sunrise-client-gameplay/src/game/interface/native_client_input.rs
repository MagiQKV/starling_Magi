//! Typed client-mod input injection and screen focus/target reads
//! (`ClientInputClientHost`, `ScreensClientHost`, `ClientViewClientHost`):
//! vanilla-anchored entry points (`KeyboardHandler.keyPress` / `charTyped`,
//! `MouseHandler.onMove` / `onButton` / `onScroll`, `Entity.turn`,
//! `Minecraft.getLastInputType`, `Screen.isInputCaptured`,
//! `ContainerEventHandler.getCurrentFocusPath`, `AbstractContainerMenu.slots`,
//! `AbstractScrollArea`).

use crate::game::{ClientGame, client_side::saving::ClientQuit, event_loop::EventLoopCtl};
use mod_api::{
    ClientModifiers, InputType, KeyAction, ScreenFocus, ScreenScrollArea, ScreenTargets,
    ScreenWidgetId,
};
use std::cell::Cell;
use sunrise_client::{
    keybinds,
    screen_narrator::InputType as NarratorInputType,
    widgets::{self, Kind},
};
use winit::{event::MouseButton, event_loop::ControlFlow, keyboard::ModifiersState};

struct DeferredEventLoop(Cell<bool>);

impl EventLoopCtl for DeferredEventLoop {
    fn exit(&self) {
        self.0.set(true);
    }

    fn set_control_flow(&self, _: ControlFlow) {}
}

fn client_modifiers_to_winit(modifiers: ClientModifiers) -> ModifiersState {
    let mut state = ModifiersState::empty();
    if modifiers.shift() {
        state |= ModifiersState::SHIFT;
    }
    if modifiers.control() {
        state |= ModifiersState::CONTROL;
    }
    if modifiers.alt() {
        state |= ModifiersState::ALT;
    }
    if modifiers.super_key() {
        state |= ModifiersState::SUPER;
    }
    state
}

fn glfw_to_winit_button(button: i32) -> Option<MouseButton> {
    Some(match button {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        3 => MouseButton::Back,
        4 => MouseButton::Forward,
        _ => return None,
    })
}

fn input_type_from_narrator(input: NarratorInputType) -> InputType {
    match input {
        NarratorInputType::None => InputType::None,
        NarratorInputType::Mouse => InputType::Mouse,
        NarratorInputType::KeyboardArrow => InputType::KeyboardArrow,
        NarratorInputType::KeyboardTab => InputType::KeyboardTab,
    }
}

impl ClientGame<'_> {
    fn with_deferred_loop<T>(&mut self, f: impl FnOnce(&mut Self, &dyn EventLoopCtl) -> T) -> T {
        let loop_ctl = DeferredEventLoop(Cell::new(false));
        let out = f(self, &loop_ctl);
        if loop_ctl.0.get() && self.client.client_quit.get() == ClientQuit::Running {
            self.client.client_quit.set(ClientQuit::Requested);
        }
        out
    }

    fn with_synthetic_input<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let prev = self.client.synthetic_input.replace(true);
        let out = f(self);
        self.client.synthetic_input.set(prev);
        out
    }

    /// `ClientInputClientHost::inject_key` (`KeyboardHandler.keyPress`).
    pub fn inject_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: &str,
        action: KeyAction,
        modifiers: ClientModifiers,
    ) -> bool {
        if !self.common.options.execution_role.is_client() {
            return false;
        }
        let Some(code) = keybinds::key_code(key) else {
            return false;
        };
        let (pressed, repeat) = match action {
            KeyAction::Press => (true, false),
            KeyAction::Repeat => (true, true),
            KeyAction::Release => (false, false),
        };
        let mods = client_modifiers_to_winit(modifiers);
        self.with_synthetic_input(|game| {
            game.with_deferred_loop(|game, event_loop| {
                game.inject_key_with_loop(lp, event_loop, code, pressed, repeat, mods)
            })
        })
        .is_ok()
    }

    /// `ClientInputClientHost::inject_char` (`KeyboardHandler.charTyped`).
    pub fn inject_char(&mut self, lp: &mut crate::game::ClientTurn, ch: char) -> bool {
        if !self.common.options.execution_role.is_client()
            || ch == '\0'
            || (self.observed_screen_view(lp).is_none()
                && self.headless_screen_snapshot(lp).is_none())
        {
            return false;
        }
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        self.with_synthetic_input(|game| game.inject_text_with_loop(lp, text));
        true
    }

    /// `ClientInputClientHost::inject_pointer_move` (`MouseHandler.onMove`).
    pub fn inject_pointer_move(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        x: f32,
        y: f32,
    ) -> bool {
        if !self.common.options.execution_role.is_client() || !(x.is_finite() && y.is_finite()) {
            return false;
        }
        self.with_synthetic_input(|game| {
            game.with_deferred_loop(|game, event_loop| {
                game.inject_pointer_move_with_loop(lp, event_loop, (x, y))
            })
        });
        true
    }

    /// `ClientInputClientHost::inject_pointer_button` (`MouseHandler.onButton`).
    pub fn inject_pointer_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: i32,
        pressed: bool,
        modifiers: ClientModifiers,
    ) -> bool {
        if !self.common.options.execution_role.is_client() {
            return false;
        }
        let Some(mouse_button) = glfw_to_winit_button(button) else {
            return false;
        };
        let mods = client_modifiers_to_winit(modifiers);
        self.with_synthetic_input(|game| {
            game.with_deferred_loop(|game, event_loop| {
                game.inject_pointer_button_with_loop(lp, event_loop, mouse_button, pressed, mods)
            })
        });
        true
    }

    /// `ClientInputClientHost::inject_scroll` (`MouseHandler.onScroll`).
    pub fn inject_scroll(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    ) -> bool {
        if !self.common.options.execution_role.is_client()
            || !(x.is_finite() && y.is_finite() && dx.is_finite() && dy.is_finite())
        {
            return false;
        }
        self.with_synthetic_input(|game| {
            game.with_deferred_loop(|game, event_loop| {
                game.inject_scroll_with_loop(lp, event_loop, (x, y), dx, dy)
            })
        });
        true
    }

    /// `ClientInputClientHost::set_os_cursor_hidden`.
    pub fn set_os_cursor_hidden(&mut self, hidden: bool) -> bool {
        if !self.common.options.execution_role.is_client() {
            return false;
        }
        self.client.os_cursor_hidden = hidden;
        if !self.internal_grab()
            && let Some(window) = &self.client.window.0
        {
            window.set_cursor_visible(!self.client.captured && !hidden);
        }
        true
    }

    /// `ClientInputClientHost::last_input_type` (`Minecraft.getLastInputType`).
    pub fn last_input_type(&self) -> InputType {
        input_type_from_narrator(self.client.narration.last_input_type())
    }

    /// `ScreensClientHost::screen_focus` (`ContainerEventHandler.getCurrentFocusPath` + slider edit state).
    pub fn screen_focus(&self) -> Option<ScreenFocus> {
        if let Some(target) = self.menu_focus_target() {
            let widget = match target.kind {
                Kind::Mounted { id, .. } => {
                    let id = ScreenWidgetId::from_raw(id);
                    let inner = self.client.screen_state.0.widgets.inner.borrow();
                    inner
                        .entries
                        .iter()
                        .any(|entry| entry.as_ref().is_some_and(|w| w.id == id))
                        .then_some(id)
                }
                Kind::Row | Kind::Slot => None,
                _ => self.engine_child_for(target),
            };
            return Some(
                ScreenFocus::new(target.rect, self.menu_focus_slider_editing()).with_widget(widget),
            );
        }
        let widgets = &self.client.screen_state.0.widgets;
        if let Some(rect) = widgets.focused_rect() {
            return Some(ScreenFocus::new(rect, false).with_widget(widgets.focused_id()));
        }
        None
    }

    /// Resolve a non-mounted focus target via collector key metadata against live `engine_children` (never stale `children_cache`).
    fn engine_child_for(&self, target: sunrise_client::widgets::Target) -> Option<ScreenWidgetId> {
        let inner = self.client.screen_state.0.widgets.inner.borrow();
        let is_live_visible =
            |id: ScreenWidgetId, key: &sunrise_client::widgets::EngineWidgetKey| {
                inner.engine_children.iter().any(|slot| slot.id == id)
                    && inner
                        .engine_overrides
                        .overrides
                        .get(key)
                        .and_then(|ov| ov.visible)
                        != Some(false)
            };
        let mut by_key = sunrise_client::widgets::last_drawn_targets_with_meta()
            .into_iter()
            .filter(|(drawn, _)| drawn.kind == target.kind && drawn.same_focus_target(target))
            .filter_map(|(_, meta)| {
                let key = meta.key?;
                let id = *inner.engine_id_by_key.get(&key)?;
                is_live_visible(id, &key).then_some(id)
            });
        if let Some(first) = by_key.next() {
            return by_key.next().is_none().then_some(first);
        }
        let mut by_rect = inner.engine_children.iter().filter_map(|slot| {
            let ov = inner.engine_overrides.overrides.get(&slot.key);
            if ov.and_then(|ov| ov.visible) == Some(false) {
                return None;
            }
            let rect = ov.and_then(|ov| ov.rect).unwrap_or(slot.default_rect);
            rect.iter()
                .zip(target.rect)
                .all(|(a, b)| (a - b).abs() < 0.5)
                .then_some(slot.id)
        });
        let first = by_rect.next()?;
        by_rect.next().is_none().then_some(first)
    }

    /// `ScreensClientHost::screen_targets`
    /// (`AbstractContainerMenu.slots` and `AbstractScrollArea`).
    pub fn screen_targets(&self, lp: &crate::game::ClientTurn) -> ScreenTargets {
        if !self.key_focus_screen() && !self.prompt_open() {
            return ScreenTargets::default();
        }
        let slots = self
            .visible_focus_targets(lp)
            .into_iter()
            .filter_map(|t| (t.kind == Kind::Slot).then_some(t.rect))
            .collect();
        let scroll_areas = if widgets::last_input_screen_is(self.key_screen()) {
            widgets::last_scroll_areas()
                .into_iter()
                .map(|a| ScreenScrollArea::new(a.rect, a.amount, a.max))
                .collect()
        } else {
            Vec::new()
        };
        ScreenTargets::new(slots, scroll_areas)
    }

    /// `ClientViewClientHost::turn_player` (`Entity.turn`).
    #[sunrise_mod_api_macros::replaceable]
    pub fn turn_player(&mut self, lp: &mut crate::game::ClientTurn, dx: f64, dy: f64) -> bool {
        if !self.common.options.execution_role.is_client()
            || self.native_session().is_none()
            || lp.common.pl.player.is_none()
            || !(dx.is_finite() && dy.is_finite())
        {
            return false;
        }
        self.client.tutorial.mouse(dx, dy);
        self.apply_player_turn(lp, dx, dy);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glfw_button_mapping_covers_five_standard_buttons_and_rejects_others() {
        assert_eq!(glfw_to_winit_button(0), Some(MouseButton::Left));
        assert_eq!(glfw_to_winit_button(1), Some(MouseButton::Right));
        assert_eq!(glfw_to_winit_button(2), Some(MouseButton::Middle));
        assert_eq!(glfw_to_winit_button(3), Some(MouseButton::Back));
        assert_eq!(glfw_to_winit_button(4), Some(MouseButton::Forward));
        assert_eq!(glfw_to_winit_button(-1), None);
        assert_eq!(glfw_to_winit_button(5), None);
    }

    #[test]
    fn client_modifiers_preserve_every_glfw_bit() {
        assert_eq!(
            client_modifiers_to_winit(ClientModifiers::new(0)),
            ModifiersState::empty()
        );
        assert_eq!(
            client_modifiers_to_winit(ClientModifiers::new(1 | 2 | 4 | 8)),
            ModifiersState::SHIFT
                | ModifiersState::CONTROL
                | ModifiersState::ALT
                | ModifiersState::SUPER
        );
    }

    #[test]
    fn narrator_input_type_maps_one_to_one() {
        assert_eq!(
            input_type_from_narrator(NarratorInputType::None),
            InputType::None
        );
        assert_eq!(
            input_type_from_narrator(NarratorInputType::Mouse),
            InputType::Mouse
        );
        assert_eq!(
            input_type_from_narrator(NarratorInputType::KeyboardArrow),
            InputType::KeyboardArrow
        );
        assert_eq!(
            input_type_from_narrator(NarratorInputType::KeyboardTab),
            InputType::KeyboardTab
        );
    }

    #[test]
    #[ignore = "daily"]
    fn synthetic_key_and_wheel_do_not_fire_device_hooks() {
        use crate::game::native_entity_refs::tests::with_client_game;
        use mod_api::{
            ClientHost, Flow, Hooks, InputKeyEvent, ModEntry, MouseScrollingEvent,
            ScreenKeyPressedPreEvent,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        struct Spy {
            input_keys: Arc<AtomicUsize>,
            screen_keys: Arc<AtomicUsize>,
            scrolls: Arc<AtomicUsize>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for Spy {
            fn input_key(&self, _: &mut dyn ClientHost, _: &mut InputKeyEvent<'_>) {
                self.input_keys.fetch_add(1, Ordering::Relaxed);
            }

            fn screen_key_pressed_pre(
                &self,
                _: &mut dyn ClientHost,
                _: &mut ScreenKeyPressedPreEvent<'_>,
            ) -> Flow {
                self.screen_keys.fetch_add(1, Ordering::Relaxed);
                Flow::Continue
            }

            fn mouse_scrolling(&self, _: &mut dyn ClientHost, _: &mut MouseScrollingEvent) -> Flow {
                self.scrolls.fetch_add(1, Ordering::Relaxed);
                Flow::Continue
            }
        }

        let input_keys = Arc::new(AtomicUsize::new(0));
        let screen_keys = Arc::new(AtomicUsize::new(0));
        let scrolls = Arc::new(AtomicUsize::new(0));
        let mods = vec![ModEntry::new(
            "synthetic_input_spy",
            Box::new(Spy {
                input_keys: input_keys.clone(),
                screen_keys: screen_keys.clone(),
                scrolls: scrolls.clone(),
            }),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_client_game(|game| {
                game.with_here(|game, lp| {
                    // Synthetic key & wheel injection must bypass all device-input hooks.
                    assert!(game.inject_key(
                        lp,
                        "key.keyboard.e",
                        KeyAction::Press,
                        ClientModifiers::new(0)
                    ));
                    assert!(game.inject_scroll(lp, 0.0, 0.0, 0.0, 1.0));
                    assert_eq!(input_keys.load(Ordering::Relaxed), 0);
                    assert_eq!(screen_keys.load(Ordering::Relaxed), 0);
                    assert_eq!(scrolls.load(Ordering::Relaxed), 0);

                    // Direct non-synthetic device dispatch still fires the hooks.
                    game.key_input(
                        lp,
                        Some("key.keyboard.e"),
                        Some("key.keyboard.e"),
                        0,
                        KeyAction::Press,
                        0,
                    );
                    let _ = game.hotbar_scroll_canceled(lp, [0.0, 1.0], [0, 1]);
                    assert_eq!(input_keys.load(Ordering::Relaxed), 1);
                    assert_eq!(scrolls.load(Ordering::Relaxed), 1);
                })
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn injected_f2_queues_a_screenshot_with_chat_open() {
        use crate::game::native_entity_refs::tests::{test_window, with_game_role_client};
        use mod_api::{ClientModifiers, KeyAction};
        use sunrise_core::prepared_test_support::{SERVER_INPUTS, STREAMING_INPUTS};
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        use sunrise_protocol::connection::Pipe;

        const FRESH: &str = "SUNRISE_TOUCH_F2_FRESH_CASE";
        if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases_with_env(
            "game::client_side::native_client_input::tests::injected_f2_queues_a_screenshot_with_chat_open",
            FRESH,
            &["f2"],
            1,
            &[("WGPU_BACKEND", "vulkan")],
        ) {
            return;
        }
        let root = crate::prepared_test_root::prepared_root(&[
            STREAMING_INPUTS,
            SERVER_INPUTS,
            &["gameplay-facts.json"],
        ]);
        with_game_role_client(root, ExecutionRole::Client, |game| {
            // Attach a renderer so `take_screenshot` records the queued capture.
            let (_event_loop, window) = test_window([854, 480]);
            game.common.options.offscreen = true;
            game.client.settings.sunrise.api = sunrise_client::graphics::GraphicsApi::Vulkan;
            let renderer = game.new_renderer(window.clone()).unwrap();
            game.set_renderer(renderer);
            game.client.window.0 = Some(window.clone());

            game.with_here(|game, lp| {
                // Open chat so the test verifies the screenshot fires before screen consumption.
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "TouchF2Test").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.joined = true;
                remote.has_logical_player = true;
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(
                        game.common.motion,
                        sunrise_core::geometry::Vec3::ZERO,
                    ));
                game.client.screen = super::super::Screen::Playing;
                game.open_chat_method(lp, "");
                assert!(game.client.screen == super::super::Screen::Chat);

                // Host-injected F2 arrives through `ClientHost::inject_key` rather than a window event.
                assert!(game.inject_key(
                    lp,
                    "key.keyboard.f2",
                    KeyAction::Press,
                    ClientModifiers::new(0)
                ));
                assert!(
                    game.client
                        .renderer
                        .0
                        .as_ref()
                        .unwrap()
                        .screenshot
                        .is_some(),
                    "injected F2 did not queue a screenshot"
                );
                assert!(
                    !game.client.chat_ui.screenshot_messages.is_empty(),
                    "injected F2 did not report a screenshot"
                );
                let queued = game
                    .client
                    .renderer
                    .0
                    .as_ref()
                    .unwrap()
                    .screenshot
                    .as_ref()
                    .unwrap()
                    .path
                    .clone();
                // Releasing the key must not take another screenshot.
                assert!(game.inject_key(
                    lp,
                    "key.keyboard.f2",
                    KeyAction::Release,
                    ClientModifiers::new(0)
                ));
                assert_eq!(
                    game.client
                        .renderer
                        .0
                        .as_ref()
                        .unwrap()
                        .screenshot
                        .as_ref()
                        .unwrap()
                        .path,
                    queued
                );
            });
        });
    }
}
