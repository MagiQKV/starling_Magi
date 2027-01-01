//! Vanilla keyboard focus navigation runtime (`Screen.keyPressed`,
//! `ContainerEventHandler.nextFocusPath`, `AbstractSliderButton`, 26.3).
//!
//! Neutral engine runtime extracted from `pad_menu.rs` so keyboard menu focus
//! runs independently of controllers (`poll_pads`, `controller.enabled`).

use super::Screen;
use super::event_loop::EventLoopCtl;
use crate::game::client_side::key_focus::{self, Act, Nav};
use sunrise_client::{
    creative::Creative,
    focus_nav::{self, FocusDir, Rect},
    hud::HudBatch,
    screen_narrator::InputType,
    widgets::{self, Kind, Target},
    window::PointerSample,
};
use winit::{
    event::{DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent},
    keyboard::KeyCode,
    window::WindowId,
};

/// Scrolls a step may try to reveal the next row of a list.
pub(in crate::game::client_side) const SCROLL_TRIES: u8 = 4;
/// Frames after a scroll that may still have been drawn before it: their rectangles are stale.
pub(in crate::game::client_side) const STALE_FRAMES: u64 = 1;

/// Whether the frames drawn since `pad_reveal` scrolled a row, at frame `revealed`, may still
/// show the list where it was.
pub(in crate::game::client_side) fn reveal_pending(revealed: Option<u64>, now: u64) -> bool {
    revealed.is_some_and(|at| now <= at + STALE_FRAMES)
}

/// A keyboard focus step that ran off the visible part of a list: the list was
/// scrolled and the step runs again once a new frame is drawn.
#[derive(Clone)]
struct FocusPending {
    dir: FocusDir,
    from: Rect,
    generation: u64,
    tries: u8,
    before: Vec<Rect>,
    /// How far the list was scrolled, when it has a scrollbar.
    amount: Option<f32>,
}

/// The targets at the screen size they were drawn for, to carry keyboard focus
/// over when that changes (a window resize, the GUI scale).
struct FocusLayout {
    screen: u64,
    size: (f32, f32),
    rects: Vec<Rect>,
    /// What the focused widget is called (`widgets::slug`): how many rows fit
    /// changes with the size, so the same place in the draw order can be another widget.
    focus_name: Option<String>,
    /// The size last seen, once it's not `size`, and the frame drawn when it
    /// changed: the new targets come with a later frame.
    resized: Option<((f32, f32), u64)>,
}

/// What the focused widget is called (`widgets::slug`), found again by that when it moves: a list
/// scrolled another row into its place, a filter or a new layout moved it.
#[derive(Clone)]
struct FocusName {
    screen: u64,
    /// The focus it was read from: once the focus is elsewhere, it isn't this one's name.
    rect: Rect,
    name: String,
}

/// The focus left on a screen (`MenuFocus::remembered`), restored when returning to it.
pub(in crate::game::client_side) struct Remembered {
    pub(in crate::game::client_side) rect: Rect,
    name: Option<String>,
}

/// Menu focus state owned by the engine, shared across keyboard and injected input.
#[derive(Default)]
pub struct MenuFocus {
    /// Menu focus navigation is active (`key_focus`: Tab, the arrows, Enter).
    pub(in crate::game) active: bool,
    /// The focused target as last drawn.
    pub focus: Option<Target>,
    /// Where menu focus parked the virtual pointer (GUI pixels); `None`
    /// while the real mouse has hover control.
    pub(in crate::game) pointer: Option<(f32, f32)>,
    /// The focused slider's arrows change its value (`AbstractSliderButton.canChangeValue`).
    slider_edit: bool,
    /// What the last click landed on: vanilla focuses it, so the next Tab
    /// or arrow goes on from there (`ContainerEventHandler.mouseClicked`).
    pub(in crate::game) origin: Option<Rect>,
    /// The focused slider being nudged and where menu focus put its handle.
    nudge: Option<(Rect, f32)>,
    pending: Option<FocusPending>,
    /// The frame count when `menu_focus_reveal` scrolled the focused row into view.
    revealed: Option<u64>,
    /// A pointer event `MenuFocus`'s keyboard-to-pointer adapter sent is being handled.
    pub synthetic: bool,
    /// The real mouse's last sample, independent of the virtual pointer.
    real_pointer: Option<PointerSample>,
    /// The screen the focus is on (`ClientGame::key_screen`), and the
    /// frame drawn when another one opened.
    key_screen: u64,
    key_restart: Option<u64>,
    /// The frame drawn when focus last left a screen (`beside()` runs only on same-screen rebuilds).
    left_screen: u64,
    /// Per-screen remembered focus (`ClientGame::key_screen`), cleared when leaving menus.
    remembered: sunrise_core::fast_hash::FxHashMap<u64, Remembered>, // LOOKUP
    /// The focused widget's slug on the current screen, for refinding after rebuilds.
    focus_name: Option<FocusName>,
    layout: Option<FocusLayout>,
}

impl MenuFocus {
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_active(&self) -> bool {
        self.active
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_origin(&self) -> Option<Rect> {
        self.origin
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_pointer(&self) -> Option<(f32, f32)> {
        self.pointer
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_slider_edit(&self) -> bool {
        self.slider_edit
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_nudge(&self) -> Option<(Rect, f32)> {
        self.nudge
    }

    /// `Screen.clearFocus`: nothing is focused any more, and no click focus
    /// is kept for the next Tab (`ComponentPath.applyFocus(false)`).
    pub(in crate::game::client_side) fn clear_focus(&mut self) {
        self.focus = None;
        self.origin = None;
        self.slider_edit = false;
        self.pending = None;
        self.key_restart = None;
        self.focus_name = None;
    }

    fn clear_for_screen_exit(&mut self) {
        self.active = false;
        self.slider_edit = false;
        self.pointer = None;
        self.focus = None;
        self.pending = None;
        self.layout = None;
        self.nudge = None;
        self.revealed = None;
        self.key_restart = None;
        self.focus_name = None;
        self.remembered.clear();
    }
}

/// The target nearest `rect` on its line, for a focus whose widget disappeared on rebuild
/// (e.g. pressing Reset or Undo removed itself).
fn beside(rect: Rect, targets: &[Rect]) -> Option<usize> {
    let middle = rect[1] + rect[3] / 2.0;
    let centre = |r: &Rect| r[0] + r[2] / 2.0;
    targets
        .iter()
        .enumerate()
        .filter(|(_, r)| r[1] <= middle && middle < r[1] + r[3])
        .min_by(|(_, a), (_, b)| {
            let from = centre(&rect);
            (centre(a) - from)
                .abs()
                .total_cmp(&(centre(b) - from).abs())
        })
        .map(|(i, _)| i)
}

/// The target of the one widget called `name` (`widgets::slug`). None when several are: the
/// rectangles have to tell them apart.
pub(in crate::game::client_side) fn named_target(
    name: &str,
    labelled: &[widgets::Widget],
    rects: &[Rect],
) -> Option<usize> {
    let mut same = labelled.iter().filter(|w| widgets::slug(&w.label) == name);
    let w = same.next().filter(|_| same.next().is_none())?;
    let rect = [w.x, w.y, w.w, w.h];
    rects
        .iter()
        .position(|r| r.iter().zip(&rect).all(|(a, b)| (a - b).abs() < 0.5))
}

/// How far the list holding `rect` is scrolled.
pub(in crate::game::client_side) fn list_amount(
    areas: &[focus_nav::ScrollArea],
    rect: &Rect,
) -> Option<f32> {
    areas.iter().find(|a| a.holds(rect)).map(|a| a.amount)
}

/// How far the rows of a list moved, by what its scrollbar says: `None` when it
/// has none to ask, `Some(None)` when they didn't.
pub(in crate::game::client_side) fn list_shift(
    was: Option<f32>,
    now: Option<f32>,
) -> Option<Option<f32>> {
    let dy = was?.trunc() - now?.trunc();
    Some((dy.abs() >= 0.5).then_some(dy))
}

impl crate::game::ClientGame<'_> {
    /// A screen the keyboard's focus can drive is open. A prompt over the world isn't one: its
    /// keys are its own.
    pub(in crate::game::client_side) fn key_focus_screen(&self) -> bool {
        self.client.title.0.is_some()
            || self.client.screen != Screen::Playing
            || self.client.sign_edit.is_some()
            || self.client.book.is_some()
            || self.observed_overlay_now() == Some("dialog")
            || (self.prompt_open() && !self.client.screen_state.0.widgets.is_empty())
    }

    /// Which prompt is up: another one starts the controller's focus again.
    pub(in crate::game::client_side) fn prompt_key(&self) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        if !self.prompt_open() {
            return None;
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (
            self.client.command_prompt.0.is_some(),
            self.client.link_prompt.is_some(),
            self.client.code_of_conduct.is_some(),
            self.client.server_packs.0.prompt.is_some(),
        )
            .hash(&mut hasher);
        self.dialog_screen_key().hash(&mut hasher);
        Some(hasher.finish())
    }

    pub fn gui_batch(&self) -> Option<HudBatch> {
        self.renderer_gui_frame()
            .map(|frame| HudBatch::for_frame(&frame))
    }

    /// The targets the keyboard reaches: no slots, no inventory tabs, paired with
    /// each target's collector identity and `tab_order_group`.
    pub(in crate::game::client_side) fn key_targets_with_meta(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<(Target, widgets::TargetMeta)> {
        // Advancements' tabs aren't widgets either: vanilla clicks them by hand. Statistics'
        // stay out too until a parity check settles where its tab bar sits in the order.
        let inventory = self.client.title.0.is_none()
            && matches!(
                self.client.screen,
                Screen::Inventory | Screen::Creative | Screen::Advancements | Screen::Stats
            );
        let mut entries = self.all_focus_targets_with_meta(lp);
        if let Some(frame) = self.renderer_gui_frame() {
            let (w, h) = frame.size();
            let (w, h) = (w + 0.5, h + 0.5);
            entries.retain(|(t, _)| {
                let [x, y, tw, th] = t.rect;
                x >= -0.5 && y >= -0.5 && x + tw <= w && y + th <= h
            });
        }
        entries.retain(|(t, _)| match t.kind {
            Kind::Slot => false,
            Kind::Tab(_) => !inventory,
            _ => true,
        });
        entries
    }

    /// The targets the keyboard reaches: no slots, no inventory tabs.
    pub(in crate::game::client_side) fn key_targets(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<Target> {
        self.key_targets_with_meta(lp)
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }

    /// The focusable targets of the open screen (keyboard-reachable when focus
    /// navigation is active, else all visible targets including slots and tabs).
    pub fn screen_focus_targets(&self, lp: &crate::game::ClientTurn) -> Vec<Target> {
        if self.client.menu_focus.active {
            self.key_targets(lp)
        } else {
            self.visible_focus_targets(lp)
        }
    }

    pub fn visible_focus_targets(&self, lp: &crate::game::ClientTurn) -> Vec<Target> {
        let targets = self.all_focus_targets(lp);
        match self.renderer_gui_frame() {
            Some(frame) => key_focus::on_screen(targets, frame.size()),
            None => targets,
        }
    }

    /// The inventory screen's slots as targets, at the positions the
    /// frame draws them (a mod screen's moved slots included).
    pub fn inventory_slot_targets(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Vec<Target> {
        self.inventory_slot_targets_in(lp, batch.size())
    }

    #[inline(always)]
    fn inventory_slot_targets_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> Vec<Target> {
        let (ox, oy) = self.inventory_origin_in(lp, gui);
        self.slots(lp)
            .into_iter()
            .map(|i| {
                let (x, y) = self.slot_position(lp, i);
                Target {
                    rect: [ox + x, oy + y, 16.0, 16.0],
                    kind: Kind::Slot,
                }
            })
            .collect()
    }

    fn all_focus_targets(&self, lp: &crate::game::ClientTurn) -> Vec<Target> {
        self.all_focus_targets_with_meta(lp)
            .into_iter()
            .map(|(t, _)| t)
            .collect()
    }

    fn all_focus_targets_with_meta(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<(Target, widgets::TargetMeta)> {
        let mut targets = key_focus::drawn_targets_with_meta();
        targets.extend(
            self.mounted_widget_targets()
                .into_iter()
                .map(|t| (t, widgets::TargetMeta::default())),
        );
        if self.client.title.0.is_some()
            || self.client.sign_edit.is_some()
            || self.client.book.is_some()
            || self.prompt_open()
        {
            return targets;
        }
        let Some(frame) = self.renderer_gui_frame() else {
            return targets;
        };
        let slot = |x: f32, y: f32| {
            (
                Target {
                    rect: [x, y, 16.0, 16.0],
                    kind: Kind::Slot,
                },
                widgets::TargetMeta::default(),
            )
        };
        match self.client.screen {
            Screen::Inventory => {
                let (ox, oy) = self.inventory_origin_in(lp, frame.size());
                targets.extend(
                    self.inventory_slot_targets_in(lp, frame.size())
                        .into_iter()
                        .map(|t| (t, widgets::TargetMeta::default())),
                );
                targets.extend(self.station_targets(lp).into_iter().map(|[x, y, w, h]| {
                    (
                        Target {
                            rect: [ox + x, oy + y, w, h],
                            kind: Kind::Button,
                        },
                        widgets::TargetMeta::default(),
                    )
                }));
                targets.extend(
                    self.recipe_book_targets(lp)
                        .into_iter()
                        .map(|t| (t, widgets::TargetMeta::default())),
                );
            }
            Screen::Creative => {
                let (ox, oy) = Self::creative_origin_in(frame.size());
                if self.creative_inventory_open() {
                    targets.extend(self.slots(lp).into_iter().map(|i| {
                        let (x, y) = self.slot_position(lp, i);
                        slot(ox + x, oy + y)
                    }));
                } else {
                    for r in 0..5 {
                        for c in 0..9 {
                            targets.push(slot(
                                ox + 9.0 + c as f32 * 18.0,
                                oy + 18.0 + r as f32 * 18.0,
                            ));
                        }
                    }
                    for c in 0..9 {
                        targets.push(slot(ox + 9.0 + c as f32 * 18.0, oy + 112.0));
                    }
                }
                for (i, t) in self.client.creative_screen.0.tabs.iter().enumerate() {
                    // A tab of another page of mods' tabs isn't drawn: its place is another's.
                    if !self.client.creative_screen.0.on_page(t) {
                        continue;
                    }
                    let (x, y) = Creative::tab_position(t);
                    targets.push((
                        Target {
                            rect: [ox + x, oy + y, 26.0, 32.0],
                            kind: Kind::Tab(i == self.client.creative_screen.0.selected_index()),
                        },
                        widgets::TargetMeta::default(),
                    ));
                }
            }
            _ => {}
        }
        targets
    }

    /// Send the window a pointer move to `at` (GUI pixels), as the mouse would.
    fn menu_pointer_to(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
    ) {
        let (Some(window), Some(projection)) = (
            self.client.window.0.as_ref(),
            self.renderer_pointer_projection(),
        ) else {
            return;
        };
        let id = window.id();
        // Starling: `at` is in the interface's own space (the menus' safe area on a phone); the
        // window's pointer is not.
        let [ox, oy] = self.interface_origin();
        let at = (
            at.0.clamp(-ox, projection.gui.size[0] as f32 - ox - 1.0) + ox,
            at.1.clamp(-oy, projection.gui.size[1] as f32 - oy - 1.0) + oy,
        );
        let position = projection.window_pointer(at);
        self.menu_synthetic_event(
            lp,
            event_loop,
            id,
            WindowEvent::CursorMoved {
                device_id: DeviceId::dummy(),
                position,
            },
            None,
        );
        // Read back what the window made of it, so a real mouse move shows.
        self.client.menu_focus.pointer = Some(self.client.cursor);
    }

    fn menu_pointer_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        right: bool,
        pressed: bool,
    ) {
        let Some(id) = self.client.window.0.as_ref().map(|w| w.id()) else {
            return;
        };
        let button = if right {
            MouseButton::Right
        } else {
            MouseButton::Left
        };
        let state = if pressed {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        self.menu_synthetic_event(
            lp,
            event_loop,
            id,
            WindowEvent::MouseInput {
                device_id: DeviceId::dummy(),
                state,
                button,
            },
            None,
        );
    }

    /// A pointer event keyboard focus sends, as the window would send it
    /// (marked, so it isn't taken for the real mouse).
    pub(in crate::game) fn menu_synthetic_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        event: WindowEvent,
        retained_sample: Option<PointerSample>,
    ) {
        let was = std::mem::replace(&mut self.client.menu_focus.synthetic, true);
        self.handle_window_event_with_sample(
            lp,
            event_loop,
            id,
            event,
            super::input_trace::InputOrigin::Game,
            retained_sample,
        );
        self.client.menu_focus.synthetic = was;
    }

    /// The pointer event being handled was synthesized by `MenuFocus`'s
    /// internal keyboard-to-pointer adapter (not a real or injected mouse).
    pub fn menu_focus_synthetic_pointer(&self) -> bool {
        self.client.menu_focus.synthetic
    }

    fn menu_click_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
        right: bool,
    ) {
        self.menu_pointer_to(lp, event_loop, at);
        self.menu_pointer_button(lp, event_loop, right, true);
        self.menu_pointer_button(lp, event_loop, right, false);
    }

    /// Inject a key press or release through the vanilla keyboard entry point
    /// (`KeyboardHandler.keyPress`), updating `InputType` narration and holding
    /// any requested modifier keys for the duration of the call.
    pub(in crate::game::client_side) fn inject_key_with_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        mods: winit::keyboard::ModifiersState,
    ) -> sunrise_game_data::Result<()> {
        let mut held = Vec::new();
        for (flag, mod_key) in [
            (mods.shift_key(), KeyCode::ShiftLeft),
            (mods.control_key(), KeyCode::ControlLeft),
            (mods.alt_key(), KeyCode::AltLeft),
            (mods.super_key(), KeyCode::SuperLeft),
        ] {
            if flag {
                held.push(sunrise_client_input::modifiers::hold(
                    &mut self.client.modifiers,
                    &mut self.client.physical_keys,
                    mod_key,
                ));
            }
        }
        crate::game::client_side::narrator::narrate_key(&mut self.client.narration, key, pressed);
        let shortcut_consumed = pressed && self.screenshot_shortcut(key, repeat);
        let menu_active = self.context_menu_key_active();
        let menu_modal = menu_active
            && (self.context_menu_open(lp)
                || ((!pressed || repeat)
                    && self.context_menu_owns_key(sunrise_client::held::Source::Keyboard, key)));
        let debug_consumed = if shortcut_consumed {
            true
        } else {
            use sunrise_client::debug_keys::KeyAction;
            if !pressed {
                self.press_modifier_key(key, false);
                if !menu_active
                    || !self
                        .client
                        .screen_state
                        .0
                        .context_menu_input
                        .holds_other_source(sunrise_client::held::Source::Keyboard, key)
                {
                    self.client.physical_keys.remove(&key);
                }
                if menu_modal {
                    self.debug_key_release_cleanup(key);
                } else {
                    self.debug_key(lp, key, KeyAction::Release);
                }
                false
            } else {
                self.press_modifier_key(key, true);
                self.client.physical_keys.insert(key);
                !menu_modal && self.debug_key(lp, key, KeyAction::Press)
            }
        };
        let result = if debug_consumed {
            Ok(())
        } else {
            self.dispatch_window_keyboard(lp, event_loop, Some(key), pressed, repeat, None, None)
        };
        for restore in held.into_iter().rev() {
            sunrise_client_input::modifiers::restore(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                restore,
            );
        }
        self.settle_title_mode(lp);
        result
    }

    /// Inject typed characters through the vanilla character entry point
    /// (`KeyboardHandler.charTyped`).
    pub(in crate::game::client_side) fn inject_text_with_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        text: &str,
    ) {
        self.screen_chars_typed(lp, Some(text));
    }

    /// Inject a pointer move (`MouseHandler.onMove`) to GUI pixel `at`.
    pub(in crate::game::client_side) fn inject_pointer_move_with_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
    ) {
        if let (Some(window), Some(projection)) = (
            self.client.window.0.as_ref(),
            self.renderer_pointer_projection(),
        ) {
            let id = window.id();
            let clamped = (
                at.0.clamp(0.0, projection.gui.size[0] as f32 - 1.0),
                at.1.clamp(0.0, projection.gui.size[1] as f32 - 1.0),
            );
            let position = projection.window_pointer(clamped);
            self.handle_window_event_with_sample(
                lp,
                event_loop,
                id,
                WindowEvent::CursorMoved {
                    device_id: DeviceId::dummy(),
                    position,
                },
                super::input_trace::InputOrigin::Game,
                None,
            );
        } else {
            self.client.cursor = at;
        }
    }

    /// Inject a mouse button press or release (`MouseHandler.onButton`) at the
    /// current cursor position, holding any requested modifiers around it.
    pub(in crate::game::client_side) fn inject_pointer_button_with_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        button: MouseButton,
        pressed: bool,
        mods: winit::keyboard::ModifiersState,
    ) {
        let mut held = Vec::new();
        for (flag, mod_key) in [
            (mods.shift_key(), KeyCode::ShiftLeft),
            (mods.control_key(), KeyCode::ControlLeft),
            (mods.alt_key(), KeyCode::AltLeft),
            (mods.super_key(), KeyCode::SuperLeft),
        ] {
            if flag {
                held.push(sunrise_client_input::modifiers::hold(
                    &mut self.client.modifiers,
                    &mut self.client.physical_keys,
                    mod_key,
                ));
            }
        }
        let state = if pressed {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        if let Some(id) = self.client.window.0.as_ref().map(|w| w.id()) {
            self.handle_window_event_with_sample(
                lp,
                event_loop,
                id,
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state,
                    button,
                },
                super::input_trace::InputOrigin::Game,
                None,
            );
        } else if self.common.options.headless {
            self.handle_window_event_with_sample(
                lp,
                event_loop,
                WindowId::dummy(),
                WindowEvent::MouseInput {
                    device_id: DeviceId::dummy(),
                    state,
                    button,
                },
                super::input_trace::InputOrigin::Game,
                None,
            );
        }
        for restore in held.into_iter().rev() {
            sunrise_client_input::modifiers::restore(
                &mut self.client.modifiers,
                &mut self.client.physical_keys,
                restore,
            );
        }
    }

    /// Inject a mouse-wheel event (`MouseHandler.onScroll`) delivered at GUI
    /// pixel `at` without disturbing the resting pointer position.
    pub(in crate::game::client_side) fn inject_scroll_with_loop(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        at: (f32, f32),
        dx: f32,
        dy: f32,
    ) {
        let saved_cursor = self.client.cursor;
        let saved_window_cursor = self.client.window_cursor;
        if let Some(projection) = self.renderer_pointer_projection() {
            let clamped = (
                at.0.clamp(0.0, projection.gui.size[0] as f32 - 1.0),
                at.1.clamp(0.0, projection.gui.size[1] as f32 - 1.0),
            );
            let position = projection.window_pointer(clamped);
            let sample = self.pointer_space([1, 1]).physical_sample(position);
            self.set_window_cursor(sample, projection);
        } else {
            self.client.cursor = at;
        }
        if let Some(id) = self.client.window.0.as_ref().map(|w| w.id()) {
            self.handle_window_event_with_sample(
                lp,
                event_loop,
                id,
                WindowEvent::MouseWheel {
                    device_id: DeviceId::dummy(),
                    delta: MouseScrollDelta::LineDelta(dx, dy),
                    phase: TouchPhase::Moved,
                },
                super::input_trace::InputOrigin::Game,
                None,
            );
        } else if self.common.options.headless {
            self.handle_window_event_with_sample(
                lp,
                event_loop,
                WindowId::dummy(),
                WindowEvent::MouseWheel {
                    device_id: DeviceId::dummy(),
                    delta: MouseScrollDelta::LineDelta(dx, dy),
                    phase: TouchPhase::Moved,
                },
                super::input_trace::InputOrigin::Game,
                None,
            );
        }
        self.client.cursor = saved_cursor;
        self.client.window_cursor = saved_window_cursor;
    }

    /// Scroll a list area during a vertical focus step past its visible rows.
    /// Aims at an uncovered point inside `area` so cycle widgets never eat it.
    fn menu_step_wheel(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        dir: FocusDir,
        area: Rect,
        covered: &[Rect],
    ) {
        let y = if dir == FocusDir::Up { 1.0 } else { -1.0 };
        let at = focus_nav::scroll_point(area, covered);
        let was = std::mem::replace(&mut self.client.menu_focus.synthetic, true);
        self.inject_scroll_with_loop(lp, event_loop, at, 0.0, y);
        self.client.menu_focus.synthetic = was;
    }

    /// Run `f` with `key` held as a keyboard holds it, in the modifier word
    /// screens read as well as the physical keys, then put both back. The
    /// pad's only way to send Shift or Ctrl, so it can't fall out of step
    /// with what the keyboard sends.
    pub(in crate::game::client_side) fn with_synthetic_modifier<T>(
        &mut self,
        key: KeyCode,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let held = sunrise_client_input::modifiers::hold(
            &mut self.client.modifiers,
            &mut self.client.physical_keys,
            key,
        );
        let result = f(self);
        sunrise_client_input::modifiers::restore(
            &mut self.client.modifiers,
            &mut self.client.physical_keys,
            held,
        );
        result
    }

    /// `AbstractSelectionList.setSelected`: a settings row the focus lands on,
    /// or presses, while its list hides part of it scrolls all into view first.
    /// Returns the adjusted target and whether the list scrolled.
    pub(in crate::game::client_side) fn reveal_options_target(
        &mut self,
        target: Target,
    ) -> (Target, bool) {
        if self.client.screen != Screen::Options || matches!(target.kind, Kind::Mounted { .. }) {
            return (target, false);
        }
        let size = self.gui_size();
        let mut moved = target;
        if let Some(dy) =
            self.client
                .chat_ui
                .options
                .reveal(&self.client.settings, size, target.rect)
        {
            moved.rect[1] += dy;
            return (moved, true);
        }
        (moved, false)
    }

    fn menu_focus_reveal(&mut self, target: Target) -> Target {
        let (moved, scrolled) = self.reveal_options_target(target);
        if scrolled {
            self.client.menu_focus.revealed = Some(widgets::generation());
        }
        moved
    }

    /// Left or right on a focused value the screen steps with them
    /// (`widgets::steps_value`: the settings shell's choices): Right presses it,
    /// Left presses it with Shift, the screen's own step back.
    fn menu_focus_step_value(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        dir: FocusDir,
        focus: Target,
    ) -> bool {
        if !dir.is_horizontal() || !widgets::last_steps_value(focus.rect) {
            return false;
        }
        let focus = self.menu_focus_reveal(focus);
        self.client.menu_focus.focus = Some(focus);
        if dir == FocusDir::Left {
            self.with_synthetic_modifier(KeyCode::ShiftLeft, |game| {
                game.menu_click_at(lp, event_loop, focus.center(), false)
            });
        } else {
            self.menu_click_at(lp, event_loop, focus.center(), false);
        }
        true
    }

    /// Move a focused slider's handle by `by` GUI pixels (one pixel is
    /// vanilla's arrow-key step, `value + 1 / (width - 8)`), as a click there.
    fn menu_focus_nudge(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        focus: Target,
        by: f32,
    ) {
        let Kind::Slider { value, track } = focus.kind else {
            return;
        };
        let from = match self.client.menu_focus.nudge {
            Some((rect, x)) if rect == focus.rect => x,
            _ => focus_nav::slider_x(track, value),
        };
        let x = (from + by).clamp(track[0], track[0] + track[1]);
        self.client.menu_focus.nudge = Some((focus.rect, x));
        self.menu_click_at(lp, event_loop, (x, focus.center().1), false);
    }

    /// Step keyboard focus in `dir`: vanilla's arrow-key navigation; a step out
    /// of a list that can still scroll that way (`focus_nav::list_step`) scrolls
    /// it and goes on once the next frame is drawn.
    fn menu_focus_move(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        dir: FocusDir,
        focus: Target,
        targets: &[Target],
    ) {
        if self.client.menu_focus.pending.is_some() {
            return;
        }
        if reveal_pending(self.client.menu_focus.revealed, widgets::generation()) {
            return;
        }
        let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
        let vertical = dir.is_vertical();
        // A step the screen declared comes first (`widgets::focus_link`).
        let linked = vertical
            .then(|| widgets::linked_step(focus.rect, dir == FocusDir::Down))
            .flatten()
            .and_then(|to| focus_nav::refind(to, &rects, 0.0));
        if let Some(i) = linked {
            self.menu_focus_on(lp, event_loop, targets[i]);
            return;
        }
        let areas = widgets::last_scroll_areas();
        let step = if vertical {
            focus_nav::list_step(focus.rect, dir, &rects, &areas)
        } else {
            focus_nav::focus_step_rect(focus.rect, dir, &rects)
        };
        let in_area = areas.iter().find(|a| a.holds(&focus.rect)).copied();
        match step {
            Some(i) => self.menu_focus_on(lp, event_loop, targets[i]),
            None if vertical => {
                if let Some(area) = in_area {
                    // Off the visible rows of a scrollable list: scroll it and try again on the next frame.
                    self.menu_step_wheel(lp, event_loop, dir, area.rect, &rects);
                    self.client.menu_focus.pending = Some(FocusPending {
                        dir,
                        from: focus.rect,
                        generation: widgets::generation(),
                        tries: 1,
                        before: rects,
                        amount: Some(area.amount),
                    });
                } else if let Some(i) = focus_nav::focus_step_vague(focus.rect, dir, &rects) {
                    self.menu_focus_on(lp, event_loop, targets[i]);
                }
            }
            None => {}
        }
    }

    fn menu_focus_on(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        target: Target,
    ) {
        let target = self.menu_focus_reveal(target);
        let left = self.client.menu_focus.focus.replace(target);
        if left.is_some_and(|l| !l.same_focus_target(target)) {
            self.clear_screen_click_focus();
        }
        self.sync_mounted_focus(target);
        if self.client.screen == Screen::Options {
            let size = self.gui_size();
            self.client.chat_ui.options.sync_navigation_focus(
                &self.client.settings,
                size,
                Some(target.center()),
                true,
            );
        }
        self.client.menu_focus.pending = None;
        self.client.menu_focus.nudge = None;
        // Vanilla `Screen.keyPressed` -> `changeFocus` does not move the mouse cursor, so
        // focus moves must not park the pointer over the focused widget.
        // The key itself was narrated (`narrate_input`).
        self.key_focus_landed(lp, event_loop, left, target);
    }

    fn menu_focus_name(&self) -> Option<String> {
        let [x, y, w, h] = self.client.menu_focus.focus?.rect;
        widgets::last_labelled()
            .iter()
            .find(|l| {
                (l.x - x).abs() < 0.5
                    && (l.y - y).abs() < 0.5
                    && (l.w - w).abs() < 0.5
                    && (l.h - h).abs() < 0.5
            })
            .map(|l| widgets::slug(&l.label))
            .filter(|name| !name.is_empty())
    }

    /// The focused widget where its slug says it is now, on the same screen and
    /// from the focus the slug was recorded for.
    fn menu_named_focus(&self, focus: Target, rects: &[Rect]) -> Option<usize> {
        let named = self
            .client
            .menu_focus
            .focus_name
            .as_ref()
            .filter(|n| n.rect == focus.rect && n.screen == self.key_screen())?;
        named_target(&named.name, &widgets::last_labelled(), rects)
    }

    /// Remember the currently focused widget for `screen` before switching to another menu.
    pub(in crate::game::client_side) fn menu_focus_remember(&mut self, screen: u64) {
        self.client.menu_focus.left_screen = widgets::generation();
        if self.prompt_open() {
            return;
        }
        let Some(focus) = self.client.menu_focus.focus else {
            return;
        };
        let name = self.menu_focus_name();
        let remembered = &mut self.client.menu_focus.remembered;
        if remembered.len() > 32 && !remembered.contains_key(&screen) {
            remembered.clear();
        }
        remembered.insert(
            screen,
            Remembered {
                rect: focus.rect,
                name,
            },
        );
    }

    fn menu_focus_restore(&self, screen: u64, targets: &[Target]) -> Option<Target> {
        if self.prompt_open() {
            return None;
        }
        let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
        self.client
            .menu_focus
            .remembered
            .get(&screen)
            .and_then(|r| {
                r.name
                    .as_ref()
                    .and_then(|n| named_target(n, &widgets::last_labelled(), &rects))
                    .or_else(|| focus_nav::refind(r.rect, &rects, 2.0))
            })
            .map(|i| targets[i])
    }

    /// Each poll while keyboard focus is active: if the screen's size changed
    /// (window resize or GUI scale), hold off normal focus follow until the new
    /// layout is drawn and re-find the focused widget.
    fn menu_focus_follow_resize(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        let Some(frame) = self.renderer_gui_frame() else {
            return false;
        };
        let (screen, size) = (self.key_screen(), frame.size());
        let Some(mut layout) = self
            .client
            .menu_focus
            .layout
            .take()
            .filter(|l| l.screen == screen)
        else {
            self.client.menu_focus.layout = Some(FocusLayout {
                screen,
                size,
                rects: self.key_targets(lp).iter().map(|t| t.rect).collect(),
                focus_name: self.menu_focus_name(),
                resized: None,
            });
            return false;
        };
        let generation = widgets::generation();
        if size == layout.size {
            layout.resized = None;
            layout.rects = self.key_targets(lp).iter().map(|t| t.rect).collect();
            layout.focus_name = self.menu_focus_name();
            self.client.menu_focus.layout = Some(layout);
            return false;
        }
        if layout.resized.is_none_or(|(seen, _)| seen != size) {
            layout.resized = Some((size, generation));
        }
        // Two frames on: the first may have been drawn before the size changed.
        if layout.resized.is_some_and(|(_, at)| generation <= at + 1) {
            self.client.menu_focus.layout = Some(layout);
            return true;
        }
        let targets = self.key_targets(lp);
        let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
        let (before, old) = (std::mem::take(&mut layout.rects), layout.size);
        let found = |from: Rect| focus_nav::refind_resized(from, &before, &rects, old, size);
        self.client.menu_focus.pending = None;
        self.client.menu_focus.nudge = None;
        let named = layout
            .focus_name
            .take()
            .and_then(|name| named_target(&name, &widgets::last_labelled(), &rects));
        self.client.menu_focus.focus = named
            .or_else(|| {
                self.client
                    .menu_focus
                    .focus
                    .and_then(|focus| found(focus.rect))
            })
            .map(|i| targets[i]);
        self.client.menu_focus.layout = Some(FocusLayout {
            screen,
            size,
            rects,
            focus_name: None,
            resized: None,
        });
        false
    }

    /// Each poll while keyboard focus is active: find the focused widget in the
    /// new frame, finish a step that scrolled a list, and keep the virtual
    /// pointer on the focused widget.
    fn menu_focus_follow(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        targets: &[Target],
    ) {
        let rects: Vec<Rect> = targets.iter().map(|t| t.rect).collect();
        let ready = self
            .client
            .menu_focus
            .pending
            .as_ref()
            // Two frames on: the first may have been drawn before the scroll.
            .map(|p| widgets::generation() > p.generation + 1);
        if ready == Some(true)
            && let Some(p) = self.client.menu_focus.pending.take()
        {
            let areas = widgets::last_scroll_areas();
            let shift = list_shift(p.amount, list_amount(&areas, &p.from)).unwrap_or_else(|| {
                focus_nav::scroll_shift(&p.before, &rects, p.dir == FocusDir::Down)
            });
            let mut from = p.from;
            let step = if let Some(dy) = shift {
                from[1] += dy;
                self.client.menu_focus.focus =
                    focus_nav::refind(from, &rects, 2.0).map(|i| targets[i]);
                focus_nav::list_step(from, p.dir, &rects, &areas)
            } else {
                focus_nav::focus_step_rect(p.from, p.dir, &rects)
            };
            match step {
                Some(i) => self.menu_focus_on(lp, event_loop, targets[i]),
                None if shift.is_some() && p.tries < SCROLL_TRIES => {
                    if let Some(area) = areas.iter().find(|a| a.holds(&from)).copied() {
                        self.menu_step_wheel(lp, event_loop, p.dir, area.rect, &rects);
                        self.client.menu_focus.pending = Some(FocusPending {
                            from,
                            generation: widgets::generation(),
                            tries: p.tries + 1,
                            before: rects.clone(),
                            amount: Some(area.amount),
                            ..p
                        });
                    }
                }
                None => {}
            }
        } else if ready.is_none()
            && !reveal_pending(self.client.menu_focus.revealed, widgets::generation())
        {
            let opened = (self.client.screen == Screen::Options)
                .then(|| self.client.chat_ui.options.shell_opened_focus())
                .flatten()
                .and_then(|rect| focus_nav::refind(rect, &rects, 2.0));
            if let Some(i) = opened {
                self.client.chat_ui.options.clear_shell_opened_focus();
                self.client.menu_focus.focus = Some(targets[i]);
            } else if let Some(focus) = self.client.menu_focus.focus {
                let named = self.menu_named_focus(focus, &rects);
                self.client.menu_focus.focus = if matches!(focus.kind, Kind::Mounted { .. }) {
                    targets.iter().copied().find(|t| t.same_focus_target(focus))
                } else {
                    named
                        .filter(|&i| !matches!(targets[i].kind, Kind::Mounted { .. }))
                        .map(|i| targets[i])
                        .or_else(|| targets.iter().copied().find(|t| t.same_focus_target(focus)))
                        .or_else(|| {
                            focus_nav::refind(focus.rect, &rects, 12.0)
                                .map(|i| targets[i])
                                .filter(|t| !matches!(t.kind, Kind::Mounted { .. }))
                        })
                };
                if self.client.menu_focus.focus.is_none() {
                    // The widget disappeared on this screen (e.g. Reset or Undo took itself
                    // away when pressed): move to what sits beside it on the same row.
                    let next_to = (widgets::generation() > self.client.menu_focus.left_screen + 1)
                        .then(|| beside(focus.rect, &rects))
                        .flatten()
                        .map(|i| targets[i]);
                    if let Some(next) = next_to {
                        self.client.menu_focus.focus = Some(next);
                        self.sync_mounted_focus(next);
                    } else if self.client.menu_focus.pointer.is_some()
                        && let Some(first) = self
                            .menu_focus_restore(self.key_screen(), targets)
                            .or_else(|| {
                                key_focus::tab_step(targets, None, true).map(|i| targets[i])
                            })
                    {
                        // Screen.setInitialFocus after a keyboard press.
                        self.menu_focus_on(lp, event_loop, first);
                    }
                }
            } else if self.client.menu_focus.pointer.is_some() {
                let centres: Vec<(f32, f32)> = targets.iter().map(Target::center).collect();
                self.client.menu_focus.focus = if self.prompt_open() {
                    self.screen_initial_focus_target(targets)
                        .or_else(|| key_focus::tab_step(targets, None, true).map(|i| targets[i]))
                } else {
                    focus_nav::nearest(self.client.cursor, &centres, f32::INFINITY)
                        .map(|i| targets[i])
                };
            }
        }
        self.client.menu_focus.focus_name = self.client.menu_focus.focus.and_then(|focus| {
            let name = self.menu_focus_name()?;
            let (screen, rect) = (self.key_screen(), focus.rect);
            Some(FocusName { screen, rect, name })
        });
        let Some(focus) = self.client.menu_focus.focus else {
            return;
        };
        if self.client.menu_focus.pointer.is_none() {
            return;
        }
        let at = match self.client.menu_focus.nudge {
            Some((rect, x)) if rect == focus.rect => (x, focus.center().1),
            _ => focus.center(),
        };
        // A text field the keyboard focused keeps the pointer where its click
        // put the caret.
        let [x, y, w, h] = focus.rect;
        let inside = (x..x + w).contains(&self.client.cursor.0)
            && (y..y + h).contains(&self.client.cursor.1);
        if matches!(focus.kind, Kind::Field | Kind::Mounted { field: true, .. }) && inside {
            return;
        }
        if (at.0 - self.client.cursor.0).abs() > 0.5 || (at.1 - self.client.cursor.1).abs() > 0.5 {
            self.menu_pointer_to(lp, event_loop, at);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_menu_focus_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        self.menu_focus_frame(lp, event_loop);
    }

    /// Once per event-loop iteration: maintain keyboard focus across frames,
    /// independent of controllers (`poll_pads` and `controller.enabled`).
    pub(in crate::game::client_side) fn menu_focus_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        self.key_focus_frame(lp);
        if !self.key_focus_screen() {
            self.client.menu_focus.clear_for_screen_exit();
            return;
        }
        if !self.client.menu_focus.active {
            return;
        }
        // A real mouse move stops parking the virtual pointer so mouse hover
        // works naturally, while leaving focus active (`MouseHandler.java:68`:
        // vanilla never clears focus on a mouse move, only on a button press).
        if let Some(at) = self.client.menu_focus.pointer
            && ((at.0 - self.client.cursor.0).abs() > 0.5
                || (at.1 - self.client.cursor.1).abs() > 0.5)
        {
            self.client.menu_focus.pointer = None;
        }
        if self.context_menu_open(lp) {
            return;
        }
        let targets = self.key_targets(lp);
        let resizing = self.menu_focus_follow_resize(lp);
        if !targets.is_empty() && !resizing && !self.key_focus_restart(lp, event_loop, &targets) {
            self.menu_focus_follow(lp, event_loop, &targets);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_draw_menu_focus(&self, batch: &mut HudBatch) {
        self.draw_menu_focus(batch);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_focus_target(&mut self, target: Target) {
        self.client.menu_focus.active = true;
        self.client.menu_focus.focus = Some(target);
        self.client.menu_focus.key_screen = self.key_screen();
        self.client.menu_focus.key_restart = None;
        self.client.menu_focus.pointer = Some(target.center());
        self.sync_mounted_focus(target);
    }

    /// Draw vanilla's keyboard focus outline (white 1px border on focused list
    /// rows and text fields) and publish the active screen key for widget hit
    /// testing, independent of controllers.
    pub(in crate::game::client_side) fn draw_menu_focus(&self, batch: &mut HudBatch) {
        widgets::set_action_screen(self.key_screen());
        if !self.key_focus_screen() || !self.client.menu_focus.active {
            return;
        }
        if let Some(focus) = self.client.menu_focus.focus {
            key_focus::draw_outline(&self.client.gui.atlas, batch, focus);
        }
    }

    /// The currently focused target, if menu focus is active.
    pub fn menu_focus_target(&self) -> Option<Target> {
        self.client
            .menu_focus
            .focus
            .filter(|_| self.client.menu_focus.active && self.key_focus_screen())
    }

    /// The currently focused widget rectangle, if menu focus is active.
    pub fn screen_focus_rect(&self) -> Option<[f32; 4]> {
        self.menu_focus_target().map(|t| t.rect)
    }

    /// Whether the focused widget is a slider currently taking arrow edits
    /// (`AbstractSliderButton.canChangeValue`).
    pub fn menu_focus_slider_editing(&self) -> bool {
        self.menu_focus_target().is_some_and(|t| {
            matches!(t.kind, Kind::Slider { .. }) && self.client.menu_focus.slider_edit
        })
    }

    /// Vanilla's arrow navigation moves a screen's focus off the widget a
    /// click focused: the screens that draw that click focus themselves drop
    /// it, so only the pad's focus shows. The screen it clears need not be
    /// the one in front (a screen that just opened leaves the old focus
    /// behind it), so every menu's click focus goes.
    pub(in crate::game::client_side) fn clear_screen_click_focus(&mut self) {
        if let Some(title) = self.client.title.0.as_mut()
            && !matches!(title.mode, sunrise_client::title::Mode::MissingMods { .. })
        {
            title.focused_button = None;
        }
        self.client.pause_focus = None;
        self.client.death_focus = None;
        self.client.chat_ui.options.clear_click_focus();
        if let Some(options) = self.client.world_options.0.as_mut() {
            options.clear_click_focus();
        }
    }

    /// `Gui.setScreen` clears the focus of the screen it leaves
    /// (`Screen.clearFocus`): the screen that opens starts with none, so the
    /// button a click focused is not still highlighted
    /// (`AbstractWidget.isHoveredOrFocused`) when the player comes back to it.
    /// The frame after another screen is front, `key_screen` names a new one.
    pub(in crate::game::client_side) fn drop_left_screen_focus(&mut self) {
        let screen = self.key_screen();
        if another_screen_is_front(&mut self.client.focus_screen, screen) {
            self.clear_screen_click_focus();
        }
    }

    /// The keyboard drives the open menu's focus.
    pub(in crate::game::client_side) fn key_focus_driving(&self) -> bool {
        self.client.menu_focus.active && self.key_focus_screen()
    }

    /// A pointer event the keyboard sends (a press, the hidden pointer on
    /// the focused widget) is being handled: the screen's narration doesn't
    /// take it for the mouse (`InputType` stays the keyboard's).
    pub(in crate::game::client_side) fn key_focus_quiet(&self) -> bool {
        self.client.menu_focus.synthetic && self.client.menu_focus.active
    }

    /// The screen keeps the navigation keys for itself: typing in chat (Tab
    /// completes a command), a sign, a book, the creative, recipe-book and
    /// mods searches, the anvil's name, a command block, a key or
    /// button being bound, the credits, the on-screen keyboard.
    fn key_focus_blocked(&self, lp: &crate::game::ClientTurn) -> bool {
        if self.observed_overlay_now() == Some("dialog") {
            return false;
        }
        let playing_screen = |screen| self.client.title.0.is_none() && self.client.screen == screen;
        playing_screen(Screen::Chat)
            || self.client.sign_edit.is_some()
            || matches!(
                self.client.book,
                Some(super::books::BookScreen::Edit { .. })
            )
            || (playing_screen(Screen::Creative) && self.client.creative_screen.0.tab().search)
            || self.recipe_search_focused(lp)
            || self.mod_browser_typing()
            || self.station_typing(lp)
            || self.client.screen == Screen::CommandBlock
            || self.client.screen == Screen::Win
            || (self.client.screen == Screen::Options && self.options_waiting_for_key())
    }

    /// `Screen.clearFocus`, which `Gui.setScreen` runs on the screen it takes
    /// down: the menu's focus belongs to that screen. A key bound to the
    /// container's own close key can move the focus and close the screen in
    /// one press (Tab bound to the inventory), and vanilla clears the focus
    /// before the next frame, so nothing stays highlighted.
    pub fn clear_screen_focus(&mut self) {
        self.client.menu_focus.clear_focus();
        self.client.chat_ui.options.clear_navigation_focus();
    }

    /// A key pressed in a menu, before the screen takes it
    /// (`Screen.keyPressed`): Tab, Shift+Tab and the arrows move the focus,
    /// Enter, Space and keypad Enter press the focused widget; the focused
    /// widget's own keys come first (a text field's caret, a slider's
    /// value). Whether the key was used; when not, the screen has it (a
    /// container also has Tab and the arrows once they moved the focus).
    pub fn key_focus_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        key: KeyCode,
    ) -> Option<bool> {
        if self
            .client
            .title
            .0
            .as_ref()
            .is_some_and(|t| matches!(t.mode, sunrise_client::title::Mode::MissingMods { .. }))
        {
            return None;
        }
        // Vanilla `TabNavigationBar.keyPressed` (`CreateWorldScreen`, `StatsScreen`,
        // `RealmsConfigureWorldScreen`) handles Ctrl+Tab / Ctrl+Shift+Tab before
        // `Screen.keyPressed`'s focus TabNavigation.
        if key == KeyCode::Tab
            && self.has_control_down_with_quirk()
            && self.observed_overlay_now().is_none()
            && (self.client.screen == Screen::Stats
                || (self.title_input_active()
                    && self
                        .client
                        .title
                        .0
                        .as_ref()
                        .is_some_and(sunrise_client::title::Title::has_tab_bar)))
        {
            return None;
        }
        // Vanilla `ServerSelectionList.OnlineServerEntry.keyPressed`
        // (`JoinMultiplayerScreen`) handles Shift+Up / Shift+Down to reorder a
        // saved server before `Screen.keyPressed`'s focus ArrowNavigation.
        if matches!(key, KeyCode::ArrowUp | KeyCode::ArrowDown)
            && self.has_shift_down()
            && self.observed_overlay_now().is_none()
            && self.title_input_active()
            && self
                .client
                .title
                .0
                .as_ref()
                .is_some_and(sunrise_client::title::Title::is_multiplayer_list)
        {
            return None;
        }
        let nav = key_focus::nav_of(key, self.has_shift_down())?;
        if !self.key_focus_screen()
            || (self.key_focus_blocked(lp) && !self.client.screen_state.0.widgets.has_focus())
        {
            return None;
        }
        let dialog = self.observed_overlay_now() == Some("dialog");
        let mut entries = self.key_targets_with_meta(lp);
        if entries.is_empty() {
            return None;
        }
        if dialog
            && matches!(nav, Nav::Tab { .. })
            && let Some(order) = self.dialog_navigation_order()
        {
            entries.sort_by_key(|(target, _)| {
                if matches!(target.kind, Kind::Mounted { .. }) {
                    order.len() + 1
                } else {
                    order
                        .iter()
                        .position(|rect| *rect == target.rect)
                        .unwrap_or(order.len())
                }
            });
        }
        let targets: Vec<Target> = entries.iter().map(|(t, _)| *t).collect();
        let mounted = self
            .client
            .screen_state
            .0
            .widgets
            .focused_id()
            .map(|id| id.raw());
        // The focus: the keyboard's or the controller's, else what a click
        // focused (a slider a click focused changes with the arrows).
        let mut slider_edit = self.client.menu_focus.slider_edit;
        let mut focus = if let Some(id) = mounted {
            targets
                .iter()
                .copied()
                .find(|t| matches!(t.kind, Kind::Mounted { id: candidate, .. } if candidate == id))
        } else {
            self.client
                .menu_focus
                .focus
                .filter(|_| self.client.menu_focus.active)
                .and_then(|focus| targets.iter().copied().find(|t| t.same_focus_target(focus)))
        };
        if focus.is_none()
            && mounted.is_none()
            && dialog
            && let Some(rect) = self.dialog_navigation_focus()
        {
            focus = targets
                .iter()
                .copied()
                .find(|target| !matches!(target.kind, Kind::Mounted { .. }) && target.rect == rect);
        }
        if focus.is_none()
            && let Some(origin) = self.client.menu_focus.origin
            && let Some(clicked) = targets.iter().copied().find(|t| {
                !matches!(t.kind, Kind::Mounted { .. })
                    && t.rect.iter().zip(origin).all(|(a, b)| (a - b).abs() < 0.5)
            })
        {
            focus = Some(clicked);
            slider_edit = true;
        }
        let ctx = key_focus::Context {
            slider_edit,
            typing: self.edit_box_focused(lp),
            rows_take_enter: self
                .client
                .title
                .0
                .as_ref()
                .is_some_and(|t| t.list_focused()),
            gui: self.gui_size(),
        };
        let act = if matches!(nav, Nav::Tab { .. }) {
            let warning = dialog.then(|| self.dialog_warning_icon()).flatten();
            key_focus::act_with_tab_groups(nav, focus, &targets, ctx, |idx, target| {
                let group = self.tab_order_group_for_target(*target, &entries[idx].1);
                if group != 0 {
                    group
                } else if !matches!(target.kind, Kind::Mounted { .. })
                    && Some(target.rect) == warning
                {
                    -10
                } else {
                    0
                }
            })
        } else {
            key_focus::act(nav, focus, &targets, ctx)
        };
        if act == Act::Pass {
            return None;
        }
        let screen = self.key_screen();
        if !self.client.menu_focus.active {
            self.client.menu_focus.key_screen = screen;
        } else if screen != self.client.menu_focus.key_screen {
            let previous = self.client.menu_focus.key_screen;
            self.menu_focus_remember(previous);
            self.client.menu_focus.key_screen = screen;
        }
        self.client.menu_focus.key_restart = None;
        let menu = &mut self.client.menu_focus;
        menu.active = true;
        menu.origin = None;
        menu.focus = focus;
        menu.slider_edit = slider_edit;
        if menu.pointer.is_none() {
            menu.pointer = Some(self.client.cursor);
        }
        let mut handled = !key_focus::moves_focus(act);
        match (act, focus) {
            (Act::Focus(i), _) => {
                self.menu_focus_on(lp, event_loop, targets[i]);
                self.client.menu_focus.slider_edit = key_focus::slider_edit_on_focus(nav);
            }
            (Act::Step(dir), Some(focus)) => {
                handled = !matches!(focus.kind, Kind::Mounted { .. })
                    && self.menu_focus_step_value(lp, event_loop, dir, focus);
                if !handled {
                    self.menu_focus_move(lp, event_loop, dir, focus, &targets);
                }
            }
            (Act::Press, Some(focus)) => {
                let focus = self.menu_focus_reveal(focus);
                self.client.menu_focus.focus = Some(focus);
                // AbstractButton.keyPressed: activate the selected child by widget identity.
                if !self.press_focused_target(lp, focus) {
                    self.menu_click_at(lp, event_loop, focus.center(), false);
                }
            }
            (Act::ToggleSlider, _) => self.client.menu_focus.slider_edit = !slider_edit,
            (Act::Nudge(sign), Some(focus)) => self.menu_focus_nudge(lp, event_loop, focus, sign),
            _ => {}
        }
        // The narration reads a focused slider's `canChangeValue` from the
        // input type (Tab: it can, an arrow: it can't); keep them in step
        // after Enter flipped it or a click let it.
        if let Some(Target {
            kind: Kind::Slider { .. },
            ..
        }) = self.client.menu_focus.focus
        {
            self.client
                .narration
                .set_input(if self.client.menu_focus.slider_edit {
                    InputType::KeyboardTab
                } else {
                    InputType::KeyboardArrow
                });
        }
        Some(handled)
    }

    /// Which screen is open, as far as the keyboard's focus cares.
    pub fn key_screen(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(&self.client.screen).hash(&mut hasher);
        self.remote_menu_id().hash(&mut hasher);
        if self.client.screen == Screen::Options {
            std::mem::discriminant(&self.client.chat_ui.options.page()).hash(&mut hasher);
        }
        self.client
            .title
            .0
            .as_ref()
            .map(|t| t.screen_key())
            .hash(&mut hasher);
        (self.client.sign_edit.is_some(), self.client.book.is_some()).hash(&mut hasher);
        self.prompt_key().hash(&mut hasher);
        hasher.finish()
    }

    /// If the newly opened screen already gave initial focus to a text field
    /// (`Screen.setInitialFocus`, e.g. Create World's name box, Edit World,
    /// Direct Connection, or a Dialog's text input), align `MenuFocus` to that
    /// target rather than jumping over it to widget 0.
    fn screen_initial_focus_target(&self, targets: &[Target]) -> Option<Target> {
        let rect = if self.observed_overlay_now() == Some("dialog") {
            self.dialog_navigation_focus()
        } else {
            self.title_input_active()
                .then(|| {
                    let size = self.gui_size();
                    self.client.title.0.as_ref()?.focused_rect(size)
                })
                .flatten()
        }?;
        targets.iter().copied().find(|t| {
            t.kind == Kind::Field && t.rect.iter().zip(rect).all(|(a, b)| (a - b).abs() < 0.5)
        })
    }

    /// Each poll while the keyboard has the focus: another screen opened
    /// (a pressed button opened it), so once it is drawn the focus starts on
    /// its first widget (`Screen.setInitialFocus` after a key). Whether the
    /// focus is waiting for that or just started again.
    fn key_focus_restart(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        targets: &[Target],
    ) -> bool {
        if !self.client.menu_focus.active {
            return false;
        }
        let screen = self.key_screen();
        if screen != self.client.menu_focus.key_screen {
            let previous = self.client.menu_focus.key_screen;
            self.menu_focus_remember(previous);
            self.client.menu_focus.key_screen = screen;
            self.client.menu_focus.key_restart = Some(widgets::generation());
            self.client.menu_focus.pending = None;
            self.client.menu_focus.slider_edit = false;
        }
        let Some(changed_at) = self.client.menu_focus.key_restart else {
            return false;
        };
        // Two frames on: the first may have been drawn before the click.
        if widgets::generation() > changed_at + 1 {
            self.client.menu_focus.key_restart = None;
            self.client.menu_focus.focus = None;
            if let Some(first) = self
                .menu_focus_restore(screen, targets)
                .or_else(|| self.screen_initial_focus_target(targets))
                .or_else(|| key_focus::tab_step(targets, None, true).map(|i| targets[i]))
            {
                self.menu_focus_on(lp, event_loop, first);
            }
        }
        true
    }

    /// The keyboard's focus moved from `left` to `target`
    /// (`ComponentPath.applyFocus`): a slider's arrows don't change it yet,
    /// a text field takes the typing (a click at its end, where Tab leaves
    /// the caret) and the one left behind lets go of it, and a world row is
    /// selected (`AbstractSelectionList.setFocused`).
    fn key_focus_landed(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        left: Option<Target>,
        target: Target,
    ) {
        self.client.menu_focus.slider_edit = false;
        if left.is_some_and(|l| l.same_focus_target(target)) {
            return;
        }
        if self.observed_overlay_now() == Some("dialog") {
            self.set_dialog_navigation_focus(target);
            return;
        }
        if target.kind != Kind::Field {
            if let Some(title) = self.client.title.0.as_mut() {
                title.blur_field();
            }
            self.client.chat_ui.options.blur_field();
            if let Some(options) = self.client.world_options.0.as_mut() {
                options.blur_field();
            }
        }
        match target.kind {
            Kind::Field => {
                self.menu_click_at(lp, event_loop, key_focus::field_click(target.rect), false);
            }
            Kind::Row => {
                let size = self.gui_size();
                if let Some(title) = self.client.title.0.as_mut() {
                    title.focus_world_row(target.center(), size);
                }
            }
            _ => {}
        }
    }

    /// The real mouse, before the screen takes it: where it is, and a button
    /// press hands focus back to mouse input (`MouseHandler.java:68`:
    /// `setLastInputType(MOUSE)`). Moving the mouse or scrolling never clears
    /// keyboard focus in vanilla.
    pub(in crate::game::client_side) fn key_focus_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        event: &WindowEvent,
        sample: Option<PointerSample>,
    ) {
        if self.menu_focus_synthetic_pointer() {
            return;
        }
        match event {
            WindowEvent::CursorMoved { .. } => {
                self.client.menu_focus.real_pointer = sample;
                self.client.menu_focus.pointer = None;
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } => self.key_focus_to_mouse(lp, event_loop),
            _ => {}
        }
    }

    /// The first built-in child under the pointer. A previous screen's frame
    /// must not keep its bounds in the new screen's input order.
    pub(in crate::game::client_side) fn native_pointer_child(&self) -> Option<Target> {
        if !widgets::last_input_screen_is(self.key_screen()) {
            return None;
        }
        if self.engine_overrides_suppress_all() {
            return None;
        }
        let inventory = self.observed_overlay_now().is_none()
            && matches!(self.client.screen, Screen::Inventory | Screen::Creative);
        let (cx, cy) = self.client.cursor;
        key_focus::drawn_targets_with_meta()
            .into_iter()
            .filter(|(t, meta)| {
                !matches!(t.kind, Kind::Mounted { .. })
                    && !(inventory && matches!(t.kind, Kind::Slot))
                    && meta
                        .key
                        .as_ref()
                        .is_none_or(|k| !self.engine_key_blocked(k))
            })
            .map(|(t, _)| t)
            .find(|t| {
                let [x, y, w, h] = t.rect;
                cx >= x && cy >= y && cx < x + w && cy < y + h
            })
    }

    pub(in crate::game::client_side) fn focus_native_pointer_child(&mut self, child: Target) {
        if !self.menu_focus_synthetic_pointer() && self.key_focus_screen() {
            self.clear_mounted_widget_focus();
            self.client.menu_focus.origin = Some(child.rect);
        }
    }

    /// The keyboard lets go of the pointer: it goes back to the real mouse.
    /// Widget hover uses the real mouse while keyboard navigation moves the virtual pointer.
    pub(in crate::game::client_side) fn widget_tooltip_cursor(&self) -> (f32, f32) {
        if !self.key_focus_driving() {
            return self.client.cursor;
        }
        self.client
            .menu_focus
            .real_pointer
            .zip(self.renderer_gui_frame())
            .map_or((0.0, 0.0), |(sample, frame)| {
                let cursor = frame
                    .with_pointer_space(self.pointer_space(frame.target))
                    .pointer_to_gui(sample)
                    .subpixel();
                if frame.contains(cursor) {
                    cursor
                } else {
                    (-1.0e6, -1.0e6)
                }
            })
    }

    fn key_focus_to_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        if !std::mem::take(&mut self.client.menu_focus.active) {
            return;
        }
        let menu = &mut self.client.menu_focus;
        menu.origin = menu.focus.take().map(|t| t.rect);
        menu.pointer = None;
        menu.pending = None;
        menu.nudge = None;
        menu.layout = None;
        menu.focus_name = None;
        let real = menu.real_pointer;
        if let (Some(sample), Some(id)) = (real, self.client.window.0.as_ref().map(|w| w.id())) {
            self.menu_synthetic_event(
                lp,
                event_loop,
                id,
                WindowEvent::CursorMoved {
                    device_id: DeviceId::dummy(),
                    position: self.pointer_space([1, 1]).physical_position(sample),
                },
                Some(sample),
            );
        }
    }

    /// Each poll: what a click focused is forgotten once it is gone (the
    /// screen changed), and out of menus.
    fn key_focus_frame(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(origin) = self.client.menu_focus.origin else {
            return;
        };
        let there = self.key_focus_screen()
            && self
                .key_targets(lp)
                .iter()
                .any(|t| t.rect.iter().zip(origin).all(|(a, b)| (a - b).abs() < 0.5));
        if !there {
            self.client.menu_focus.origin = None;
        }
    }

    /// The keyboard focus the title had while resources loaded
    /// (`StartupMenu`), carried into the game's.
    pub(in crate::game::client_side) fn key_focus_adopt(
        &mut self,
        focus: Target,
        slider_edit: bool,
    ) {
        let screen = self.key_screen();
        let menu = &mut self.client.menu_focus;
        menu.key_screen = screen;
        menu.key_restart = None;
        menu.active = true;
        menu.focus = Some(focus);
        menu.slider_edit = slider_edit;
        menu.pointer = Some(self.client.cursor);
    }
}

/// Whether `front` is another screen than the one `shown` names yet, and
/// records it: the menu focus belongs to the screen that showed it
/// (`Gui.setScreen` clears the focus of the screen it leaves).
pub(in crate::game::client_side) fn another_screen_is_front(shown: &mut u64, front: u64) -> bool {
    std::mem::replace(shown, front) != front
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labelled(label: &str, rect: Rect) -> widgets::Widget {
        let [x, y, w, h] = rect;
        widgets::Widget {
            label: label.to_owned(),
            x,
            y,
            w,
            h,
            enabled: true,
            kind: Kind::Button,
        }
    }

    #[test]
    fn a_named_widget_is_found_wherever_it_moved() {
        let (first, second) = ([10.0, 40.0, 100.0, 20.0], [10.0, 64.0, 100.0, 20.0]);
        let labels = [labelled("FOV: 80", second), labelled("Done", first)];
        // Its value changed its label and another row took its place: the name still finds it.
        assert_eq!(named_target("fov", &labels, &[first, second]), Some(1));
        // Clipped away: no target where the label says, so the rectangles decide.
        assert_eq!(named_target("fov", &labels, &[first]), None);
        assert_eq!(named_target("music", &labels, &[first, second]), None);
    }

    #[test]
    fn two_widgets_of_one_name_leave_it_to_the_rectangles() {
        let (first, second) = ([10.0, 40.0, 40.0, 20.0], [10.0, 64.0, 40.0, 20.0]);
        let labels = [labelled("Reset", first), labelled("Reset", second)];
        assert_eq!(named_target("reset", &labels, &[first, second]), None);
    }

    #[test]
    fn a_new_screen_is_a_new_place_for_the_focus() {
        let mut shown = 7;
        assert!(!another_screen_is_front(&mut shown, 7), "the same screen");
        assert!(another_screen_is_front(&mut shown, 8), "another screen");
        assert!(!another_screen_is_front(&mut shown, 8), "still that one");
        assert_eq!(shown, 8);
    }

    #[test]
    fn a_scrollbar_tells_how_far_rows_moved_when_rectangles_cannot() {
        // A whole row a notch: the same rectangles, so only the amount shows it.
        assert_eq!(list_shift(Some(0.0), Some(24.0)), Some(Some(-24.0)));
        assert_eq!(list_shift(Some(24.0), Some(0.0)), Some(Some(24.0)));
        assert_eq!(list_shift(Some(24.0), Some(24.0)), Some(None));
        // No scrollbar on either frame: nothing to ask.
        assert_eq!(list_shift(None, Some(24.0)), None);
        assert_eq!(list_shift(Some(24.0), None), None);
    }

    #[test]
    fn a_focus_that_lost_its_widget_goes_beside_it() {
        let reset = [200.0, 50.0, 40.0, 20.0];
        let targets = [
            [0.0, 0.0, 100.0, 16.0],
            [100.0, 50.0, 90.0, 20.0],
            [0.0, 50.0, 40.0, 20.0],
            [200.0, 80.0, 40.0, 20.0],
        ];
        assert_eq!(beside(reset, &targets), Some(1));
        assert_eq!(beside(reset, &targets[3..]), None);
    }

    #[test]
    fn menu_focus_clear_leaves_nothing_focused() {
        let mut menu = MenuFocus {
            active: true,
            focus: Some(Target {
                rect: [229.0, 98.0, 20.0, 18.0],
                kind: Kind::Button,
            }),
            origin: Some([229.0, 98.0, 20.0, 18.0]),
            slider_edit: true,
            ..MenuFocus::default()
        };
        menu.clear_focus();
        assert!(menu.focus.is_none());
        assert!(menu.origin.is_none());
        assert!(!menu.slider_edit);
    }
}
