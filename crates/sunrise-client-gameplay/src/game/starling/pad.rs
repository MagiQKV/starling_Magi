//! Starling: the pad the touch controls, GoyControl and a phone's controllers play through.
//! Sunrise took its controller support out of the game (sync 3, December 2026); the backend-free
//! part (`sunrise_client::gamepad`: buttons, bindings in `sunrise-controller.txt`, deadzones and
//! the look curve) stayed in Starling, and this is the game's side of it, cut down to playing:
//! each loop iteration the touch controls' state, the phone's controller and its keypad are merged,
//! the button edges go to the vanilla key mappings they are bound to (as a rebound key does), the
//! left stick moves the player (`touch_move_stick`, read by the movement tick) and the right one
//! turns the view. In a menu the D-pad, A and the bumpers move the keyboard's focus (Sunrise's
//! `MenuFocus`) as the arrow keys, Enter and Tab do, and B and Start are Escape.
//!
//! The phone's controllers themselves are Sunrise's controllers mod's while it is on (the APK
//! carries it, reading them through crates/starling-pad-bridge): its settings, radial menu,
//! gameplay guide, on-screen keyboard and rumble. With it off on the Mods page they play here.
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use std::time::Instant;
use sunrise_client::gamepad::{self, Button, Edges, PadState, Route};
use sunrise_client::held::Source;
use winit::keyboard::{KeyCode, ModifiersState};

/// The pad's state between loop iterations.
#[derive(Default)]
pub struct Pad {
    /// The pad drove the game last (the mouse and keyboard hand control back).
    pub(in crate::game) in_use: bool,
    /// The touch controls' buttons, sticks and triggers (GoyControl sets them all at once).
    touch: PadState,
    /// Touch buttons pressed for one poll only.
    touch_taps: Vec<Button>,
    edges: Edges,
    /// The merged state of the last poll.
    state: PadState,
    /// Releases go to the actions that received the press, even after a rebind.
    actions: [Vec<&'static str>; 16],
    /// The game tick each button went down in, and releases held back until a tick has passed:
    /// the game samples the mappings once per tick, so a tap shorter than that (a quick jump)
    /// would be lost.
    pressed_at: [Option<u64>; 16],
    late_releases: Vec<Button>,
    /// The drop button, while it is held in play.
    held_drop: Option<gamepad::HeldDrop>,
    /// The drop about to happen is the pad's whole-stack one: it has no Control to hold.
    pub(in crate::game) drop_stack: bool,
    /// The right stick's turn still easing out under the cinematic camera.
    look: gamepad::SmoothLook,
    /// When the last poll ran, for the right stick's turn.
    last_poll: Option<Instant>,
    /// The player's health between polls: a drop is felt (`Rumble::Hurt`).
    health: gamepad::HealthWatch,
    /// The phone's controllers.
    #[cfg(target_os = "android")]
    devices: Devices,
}

/// The phone's controllers seen so far, with their maker (USB vendor id), and the one playing.
#[cfg(target_os = "android")]
#[derive(Default)]
struct Devices {
    seen: Vec<(i32, Option<u16>)>,
    active: Option<i32>,
}

impl Pad {
    /// GoyControl's whole pad at once (game/starling/mobile_controls, Android only).
    #[cfg(target_os = "android")]
    pub(in crate::game) fn set_touch_state(&mut self, state: PadState) {
        self.touch = state;
    }
    /// A touch control held or let go.
    pub(in crate::game) fn touch_hold(&mut self, button: Button, down: bool) {
        self.touch.set(button, down);
    }
    /// A touch control tapped: down for one poll.
    pub(in crate::game) fn touch_tap(&mut self, button: Button) {
        self.touch.set(button, true);
        self.touch_taps.push(button);
    }
    /// The touch controls' stick, `[x, y]` with up positive. Public for the joined pair's tests
    /// (crates/sunrise-client/src/cut_layout).
    pub fn touch_stick(&mut self, stick: [f32; 2]) {
        self.touch.left = stick;
    }
    /// 0: use (left trigger), 1: attack (right trigger).
    pub(in crate::game) fn touch_trigger(&mut self, trigger: usize, value: f32) {
        self.touch.triggers[trigger] = value;
    }

    /// The phone's active controller.
    #[cfg(target_os = "android")]
    fn read(&mut self) -> PadState {
        let Some((device, state)) = crate::android::pad_state() else {
            return PadState::default();
        };
        if !self.devices.seen.iter().any(|(d, _)| *d == device) {
            let vendor = crate::android::pad_vendor(device);
            log::info!(
                "Controller in use: {} (vendor {:04x})",
                crate::android::pad_name(device).unwrap_or_default(),
                vendor.unwrap_or(0)
            );
            self.devices.seen.push((device, vendor));
        }
        self.devices.active = Some(device);
        state
    }
    #[cfg(not(target_os = "android"))]
    fn read(&mut self) -> PadState {
        PadState::default()
    }
}

impl crate::game::ClientGame<'_> {
    /// A menu, a screen, the title, a sign, a book or a prompt is open: the pad drives it instead
    /// of the player.
    pub(in crate::game) fn pad_in_menu(&self) -> bool {
        self.client.title.0.is_some()
            || self.client.screen != Screen::Playing
            || self.screen_over_playing()
            || self.prompt_open()
    }

    /// The window has the focus (a pad pressed with another window in front plays nothing).
    fn pad_focused(&self) -> bool {
        self.client.focused
    }

    /// Once per loop iteration, after the touch frame: the pad's edges to the mappings, and the
    /// right stick's turn.
    pub(in crate::game) fn pad_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        let enabled = self.client.settings.controller.enabled;
        // Sunrise's controllers mod plays the phone's controllers when it is on (its
        // hardware/starling.rs, crates/starling-pad-bridge): this pad keeps the touch controls,
        // GoyControl and the keypad, and of the controller only says that it is what plays, so the
        // touch controls hide. It neither presses nor rumbles for it.
        #[cfg(target_os = "android")]
        let claimed = starling_pad_bridge::claimed();
        #[cfg(not(target_os = "android"))]
        let claimed = false;
        // The mod's rumble obeys the launcher's Vibrate switch, as the touch controls' buzz does
        // (#1356: in 0.9.0 that buzz was the controller's only rumble).
        #[cfg(target_os = "android")]
        starling_pad_bridge::allow_rumble(self.client.mobile.controls.settings.vibrate);
        let hardware = if enabled || claimed {
            self.client.pad.read()
        } else {
            self.client.pad.in_use = false;
            PadState::default()
        };
        let (hardware, mods_pad) = if claimed {
            #[cfg(target_os = "android")]
            {
                self.client.pad.devices.active = None;
            }
            (PadState::default(), hardware)
        } else {
            (hardware, PadState::default())
        };
        if claimed && mods_pad.active(&self.client.settings.controller) && self.pad_focused() {
            self.client.last_input = Instant::now();
            self.input_used(lp, sunrise_client::input_mode::InputMode::Pad);
        }
        #[cfg(target_os = "android")]
        let hardware = {
            self.client
                .mobile
                .keypad
                .configure(&self.client.settings.keypad);
            let keypad = if !self.client.settings.keypad.enabled
                || self.pad_in_menu()
                || !self.client.focused
            {
                self.client.mobile.keypad.clear();
                Default::default()
            } else {
                self.client.mobile.keypad.poll()
            };
            hardware.merge(&keypad)
        };
        if enabled && hardware.active(&self.client.settings.controller) && self.pad_focused() {
            self.client.last_input = Instant::now();
            self.input_used(lp, sunrise_client::input_mode::InputMode::Pad);
            self.client.pad.in_use =
                self.client.input_mode == sunrise_client::input_mode::InputMode::Pad;
        }
        // Damage from any source, here or on a server; nothing counts on the title screen.
        let health = lp
            .common
            .pl
            .player
            .as_ref()
            .filter(|_| self.client.title.0.is_none())
            .map(|p| p.health.health());
        if let Some(damage) = self.client.pad.health.observe(health)
            && enabled
        {
            self.pad_rumble(gamepad::Rumble::Hurt(damage));
        }
        let state = hardware.merge(&self.client.pad.touch);
        for button in std::mem::take(&mut self.client.pad.touch_taps) {
            self.client.pad.touch.set(button, false);
        }
        let threshold = self.client.settings.controller.trigger_threshold;
        let edges = self.client.pad.edges.update(&state, threshold);
        self.client.pad.state = state;
        let ticking = self.client.title.0.is_none()
            && self.client.screen == Screen::Playing
            && !self.common.pause;
        let mut due = Vec::new();
        for button in std::mem::take(&mut self.client.pad.late_releases) {
            if !ticking || self.client.pad.pressed_at[button as usize] != Some(self.common.ticks) {
                due.push(button);
            } else {
                self.client.pad.late_releases.push(button);
            }
        }
        for button in due {
            self.pad_button_logged(lp, event_loop, button, false);
        }
        for (button, down) in edges {
            self.pad_edge(lp, event_loop, button, down);
        }
        self.pad_drop_frame(lp);
        let now = Instant::now();
        let seconds = self
            .client
            .pad
            .last_poll
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f32());
        self.pad_look(lp, seconds);
        #[cfg(target_os = "android")]
        self.mobile_pad_end(state.triggers == [0.; 2] && self.client.pad.late_releases.is_empty());
    }

    /// Something happened to the player (a block broken, a totem, an explosion nearby) that the
    /// phone's controller lets them feel.
    pub(in crate::game) fn pad_feedback(&mut self, event: sunrise_client::input_source::Feedback) {
        self.pad_rumble(event.into());
    }

    /// The local player was replaced (a respawn, a dimension change): its health is not compared
    /// with the old body's.
    pub(in crate::game) fn pad_player_replaced(&mut self) {
        self.client.pad.health.forget();
    }

    /// Vibrate the phone's active controller, when vibration is on and the pad is what plays (a
    /// controller lying idle while the touch screen plays stays still). With Sunrise's controllers
    /// mod on, the mod plays and rumbles the controller and this pad has none (`pad_frame`).
    fn pad_rumble(&mut self, rumble: gamepad::Rumble) {
        let settings = &self.client.settings.controller;
        if !settings.enabled || !settings.vibration || !self.client.pad.in_use {
            return;
        }
        let Some(pulse) = rumble.pulse() else {
            return;
        };
        #[cfg(target_os = "android")]
        if let Some(device) = self.client.pad.devices.active {
            let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as i32;
            crate::android::vibrate_pad(
                device,
                i32::try_from(pulse.millis).unwrap_or(i32::MAX),
                level(pulse.strong),
                level(pulse.weak),
            );
        }
        #[cfg(not(target_os = "android"))]
        let _ = pulse;
    }

    fn pad_edge(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) {
        let ticking = self.client.title.0.is_none()
            && self.client.screen == Screen::Playing
            && !self.common.pause;
        if down {
            // Pressed again before its held-back release went out.
            if let Some(i) = self
                .client
                .pad
                .late_releases
                .iter()
                .position(|b| *b == button)
            {
                self.client.pad.late_releases.remove(i);
                self.pad_button_logged(lp, event_loop, button, false);
            }
            self.client.pad.pressed_at[button as usize] = Some(self.common.ticks);
        } else if ticking && self.client.pad.pressed_at[button as usize] == Some(self.common.ticks)
        {
            self.client.pad.late_releases.push(button);
            return;
        }
        self.pad_button_logged(lp, event_loop, button, down);
    }

    fn pad_button_logged(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) {
        if let Err(e) = self.pad_button(lp, event_loop, button, down) {
            log::warn!("Starling: controller {}: {e}", button.name());
        }
    }

    fn pad_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) -> Result<()> {
        if down && !self.pad_focused() {
            return Ok(());
        }
        let playing = !self.pad_in_menu();
        if down && playing && !self.client.captured && self.client.focused {
            // Like a click into the window: take the pointer.
            self.capture(lp, true);
        }
        if !playing {
            self.pad_menu_button(lp, event_loop, button, down)?;
            if down {
                return Ok(());
            }
        } else if button == Button::Start {
            return if down { self.pad_back() } else { Ok(()) };
        }
        // Releases always reach the mappings, so nothing stays held when a screen opened in
        // between. The radial menu is Sunrise's controller code that went: its opener does
        // nothing here.
        let actions = if down {
            let mut actions = self.client.settings.controller.actions_of(button);
            actions.retain(|action| *action != gamepad::RADIAL);
            self.client.pad.actions[button as usize] = actions.clone();
            actions
        } else {
            std::mem::take(&mut self.client.pad.actions[button as usize])
        };
        for action in actions {
            self.pad_action(lp, action, down)?;
        }
        Ok(())
    }

    /// A button in a menu: the keyboard's focus keys (`MenuFocus`). The touch controls are hidden
    /// in menus, so this is a controller's or a keypad's.
    pub(in crate::game) fn pad_menu_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        button: Button,
        down: bool,
    ) -> Result<()> {
        let (key, mods) = match button {
            Button::DPadUp => (KeyCode::ArrowUp, ModifiersState::empty()),
            Button::DPadDown => (KeyCode::ArrowDown, ModifiersState::empty()),
            Button::DPadLeft => (KeyCode::ArrowLeft, ModifiersState::empty()),
            Button::DPadRight => (KeyCode::ArrowRight, ModifiersState::empty()),
            Button::South => (KeyCode::Enter, ModifiersState::empty()),
            Button::RightBumper => (KeyCode::Tab, ModifiersState::empty()),
            Button::LeftBumper => (KeyCode::Tab, ModifiersState::SHIFT),
            Button::East | Button::Start => {
                return if down { self.pad_back() } else { Ok(()) };
            }
            _ => return Ok(()),
        };
        self.client.pad.in_use = true;
        self.inject_key_with_loop(lp, event_loop, key, down, false, mods)
    }

    /// B and Start: what Escape does where the pad is (the touch keys' path, which every screen,
    /// prompt and editor takes, `control_key_tap`).
    pub(in crate::game) fn pad_back(&mut self) -> Result<()> {
        self.control_key_tap(KeyCode::Escape);
        Ok(())
    }

    /// A bound action: a vanilla mapping acts as its default key or mouse button, like a rebound
    /// keyboard key. (The touch chat and camera buttons act through it too,
    /// game/starling/mobile_controls.)
    pub(in crate::game) fn pad_action(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        action: &str,
        down: bool,
    ) -> Result<()> {
        let Some(route) = gamepad::route(action) else {
            log::warn!("Starling: controller action {action} has no handler");
            return Ok(());
        };
        match route {
            Route::Radial => Ok(()),
            Route::HotbarStep { next } => {
                if down && self.hotbar_takes_wheel(lp) {
                    self.hotbar_wheel_step(lp, if next { -1 } else { 1 }, 0);
                }
                Ok(())
            }
            #[cfg(target_os = "android")]
            Route::Sneak if self.touch_shown() && self.client.mobile.controls.vertical_movement => {
                (self.client.vanilla_mappings)
                    .toggle_state_mut(sunrise_client::keymapping::SNEAK)
                    .is_down = down;
                if down {
                    self.key_pressed(lp, KeyCode::ShiftLeft, KeyCode::ShiftLeft)?;
                }
                Ok(())
            }
            Route::Sneak
                if self.client.settings.controller.toggle_sneak
                    && !self.client.settings.toggle_crouch
                    && !self.touch_sneak_follows_option(down) =>
            {
                // A stick click flips sneaking instead of holding it, as vanilla's toggle crouch
                // does: a screen opening releases it and closing restores it (ToggleKeyMapping).
                if !down {
                    return Ok(());
                }
                let screen_open =
                    self.client.screen != Screen::Playing || self.client.title.0.is_some();
                self.client.keys.resume_device_input(&KeyCode::ShiftLeft);
                if !screen_open {
                    let state = (self.client.vanilla_mappings)
                        .toggle_state_mut(sunrise_client::keymapping::SNEAK);
                    state.pad_toggle();
                    state.click();
                }
                self.key_pressed(lp, KeyCode::ShiftLeft, KeyCode::ShiftLeft)
            }
            Route::Sneak => self.mapped_key(
                lp,
                KeyCode::ShiftLeft,
                down,
                false,
                KeyCode::ShiftLeft,
                Source::Pad,
            ),
            Route::Screenshot => {
                if down {
                    self.screenshot_action();
                }
                Ok(())
            }
            Route::SmoothCamera => {
                if down {
                    self.queue_mapping_click("key.smoothCamera");
                }
                Ok(())
            }
            Route::Fullscreen => {
                if down {
                    self.toggle_fullscreen(lp);
                }
                Ok(())
            }
            // KeyboardHandler: F3 alone, let go, shows or hides the debug screen.
            Route::DebugOverlay => {
                if down {
                    self.client.debug = !self.client.debug;
                }
                Ok(())
            }
            Route::Held => {
                if let Some(key) =
                    sunrise_client::actions::Action::parse(action).and_then(|a| a.key())
                {
                    self.mapped_key(lp, key, down, false, key, Source::Pad)?;
                }
                Ok(())
            }
            Route::Mouse(button) => {
                let playing =
                    self.client.title.0.is_none() && self.client.screen == Screen::Playing;
                if !down || playing {
                    self.mouse_mapping(lp, button, down, Source::Pad)?;
                }
                Ok(())
            }
            Route::Key(KeyCode::KeyQ) => {
                self.client.pad.drop_stack = false;
                self.client.pad.held_drop = down.then(|| {
                    let delay = self.client.settings.controller.repeat_delay;
                    gamepad::HeldDrop::new(
                        Instant::now(),
                        std::time::Duration::from_secs_f32(delay),
                    )
                });
                self.mapped_key(lp, KeyCode::KeyQ, down, false, KeyCode::KeyQ, Source::Pad)
            }
            Route::Key(key) => self.mapped_key(lp, key, down, false, key, Source::Pad),
        }
    }

    /// Each poll: a held drop button, as a held Q's key repeats reach the mapping.
    fn pad_drop_frame(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.pad_in_menu() {
            return;
        }
        let interval =
            std::time::Duration::from_secs_f32(self.client.settings.controller.repeat_interval);
        let step = (self.client.pad.held_drop.as_mut())
            .and_then(|held| held.due(Instant::now(), interval));
        let Some(step) = step else {
            return;
        };
        self.client.pad.drop_stack = step == gamepad::DropStep::Stack;
        if let Err(e) = self.mapped_key(lp, KeyCode::KeyQ, true, true, KeyCode::KeyQ, Source::Pad) {
            log::warn!("Starling: controller drop: {e}");
        }
    }

    /// The left stick as the move vector, while playing: the controller's, or with controllers off
    /// the touch controls' (and GoyControl's). Read by the movement tick (`tick_client.rs`).
    pub(in crate::game) fn touch_move_stick(&self) -> Option<[f32; 2]> {
        let settings = &self.client.settings.controller;
        if self.pad_in_menu() || !self.pad_focused() {
            return None;
        }
        let stick = if settings.enabled {
            self.client.pad.state.left
        } else {
            self.client.pad.touch.left
        };
        #[cfg(target_os = "android")]
        if self.touch_shown()
            && (!self.client.mobile.controls.settings.analog_movement
                || self.client.mobile.controls.settings.mode
                    == sunrise_client::android_controls::Mode::Dpad)
        {
            return gamepad::java_move_vector(stick, settings.move_deadzone);
        }
        gamepad::move_vector(stick, settings.move_deadzone)
    }

    /// The right stick turns the view, once per frame (`Entity.turn`).
    fn pad_look(&mut self, lp: &mut crate::game::ClientTurn, seconds: f32) {
        let settings = &self.client.settings.controller;
        if !settings.enabled
            || self.pad_in_menu()
            || lp.common.pl.player.is_none()
            || !self.pad_focused()
        {
            return;
        }
        // A long frame (a hitch) must not spin the view.
        let seconds = seconds.min(0.1);
        let turn = gamepad::look_delta(
            self.client.pad.state.right,
            settings,
            seconds,
            self.scoping(lp),
        );
        // The cinematic camera eases the stick's turn in and out, as it does the mouse's.
        let smooth = self.client.smooth_camera;
        let (yaw, pitch) = self.client.pad.look.turn(turn, seconds, smooth);
        if yaw == 0.0 && pitch == 0.0 {
            return;
        }
        self.look_turn(lp, yaw / 0.15, pitch / 0.15);
    }
}
