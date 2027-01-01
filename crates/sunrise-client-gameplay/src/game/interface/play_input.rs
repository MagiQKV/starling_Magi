//! Key and mouse mappings in play: toggled sneak and sprint, keys after rebinding, keys held
//! across screens, the hotbar's wheel and bumper steps, and mouse buttons while playing.
use super::*;
use crate::game::client_side::key_codes::{gameplay_has_keyboard, glfw_modifiers, keyboard_button};
#[path = "play_input/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;

impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn toggle_options(&self) -> [bool; 4] {
        [
            self.client.settings.toggle_crouch,
            self.client.settings.toggle_sprint,
            self.client.settings.toggle_attack,
            self.client.settings.toggle_use,
        ]
    }
    pub(in crate::game::client_side) fn reset_toggle_keys(&mut self) {
        self.client.vanilla_mappings.reset_toggle_keys();
    }

    pub(in crate::game::client_side) fn smooth_camera_action(&mut self) {
        self.client.smooth_camera = !self.client.smooth_camera;
    }

    pub fn held_mapping(&self, action: sunrise_client::actions::Action) -> bool {
        self.mapped_key_down(action.name())
    }

    pub fn press_device_key(&mut self, key: KeyCode, source: Source) -> bool {
        let edge = self.client.keys.press(key, source);
        self.sync_device_key(key, true);
        edge
    }

    pub(in crate::game) fn release_device_key(&mut self, key: &KeyCode, source: Source) -> bool {
        let up = self.client.keys.release(key, source);
        self.sync_device_key(*key, !up);
        up
    }

    pub fn insert_device_key(&mut self, key: KeyCode) -> bool {
        let edge = self.client.keys.insert(key);
        self.sync_device_key(key, true);
        edge
    }

    pub fn remove_device_key(&mut self, key: &KeyCode) -> bool {
        let held = self.client.keys.remove(key);
        self.sync_device_key(*key, false);
        held
    }

    pub fn clear_device_keys(&mut self) {
        self.client.keys.clear();
        let options = self.toggle_options();
        self.client
            .vanilla_mappings
            .set_keys_up_on_focus_loss(options);
    }

    fn sync_device_key(&mut self, key: KeyCode, down: bool) {
        if let Some(slot) = sunrise_client::keybinds::VanillaMappingSlot::by_default_key(key) {
            self.client.vanilla_mappings.state_mut(slot).is_down = down;
        }
    }

    pub fn update_modifiers(&mut self, state: winit::keyboard::ModifiersState) {
        self.client.modifiers = state;
        if let Some(title) = &mut self.client.title.0 {
            title.set_alt_down(state.alt_key());
        }
        let released = sunrise_client_input::modifiers::reconcile(
            self.client.modifiers,
            &mut self.client.physical_keys,
            &self.client.settings.keys,
            &mut self.client.vanilla_mappings,
            [
                self.client.settings.toggle_crouch,
                self.client.settings.toggle_sprint,
            ],
            [false, false],
        );
        for (slot, key) in [(SNEAK, KeyCode::ShiftLeft), (SPRINT, KeyCode::ControlLeft)] {
            if released[slot] {
                self.client.keys.resume_device_input(&key);
            }
        }
    }
    /// Let a held sneak, sprint or modifier key go when the keyboard reports
    /// its modifier up. A release does not always reach the mapping: a screen
    /// reads presses only, and an unfocused window is given no release at all,
    /// so the latch would keep the player sneaking or sprinting until the key
    /// is tapped again. The modifier state is what the keyboard itself
    /// asserts, so it settles the question. A mapping that toggles, or one a
    /// pad latched, keeps its state: `set_down(false, needs_toggle)` leaves
    /// those alone, and a toggle the player asked for is meant to outlive the
    /// key. A mapping rebound away from its modifier is left alone too: the
    /// modifier says nothing about it, and so is one a controller holds.
    ///
    /// Only `physical_keys` is cleared directly here; the logical `self.keys`
    /// entries for sneak and sprint are left to the toggle loop below, because
    /// they stand for the mapping and not the physical Shift or Control.
    /// `Screen.hasShiftDown` and `hasControlDown` read the physical state
    /// (vanilla's `InputConstants.isKeyDown`), so a Shift no one is holding
    /// makes every inventory click a shift-click and every throw a whole-stack
    /// drop. Those do not care what sneak and sprint are bound to. A modifier
    /// says nothing about which side is down, so one being up means both
    /// Shifts, or both Controls, are.
    pub fn heal_hold_latches(&mut self) {
        self.update_modifiers(self.platform_modifiers());
    }
    /// Whether the other device still holds the sneak or sprint mapping `source` released.
    pub(in crate::game::client_side) fn toggle_held_elsewhere(
        &self,
        _slot: usize,
        key: KeyCode,
        source: Source,
    ) -> bool {
        match source {
            Source::Keyboard | Source::Agent => false,
            Source::Pad => self.client.physical_keys.iter().any(|physical| {
                self.client
                    .settings
                    .keys
                    .translate_all(*physical)
                    .contains(&Ok(key))
            }),
        }
    }
    /// Apply a physical key to every mapping bound to it.
    pub fn mapped_key_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
    ) -> Result<()> {
        self.mapped_key_event_from(lp, key, pressed, repeat, Source::Keyboard)
    }
    /// Apply a physical key edge from `source` to every mapping bound to it, once per binding
    /// (`KeyboardHandler.keyPress` -> `KeyMapping.set` / `KeyMapping.click`).
    pub(in crate::game::client_side) fn mapped_key_event_from(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        source: Source,
    ) -> Result<()> {
        let action = match (pressed, repeat) {
            (false, _) => KeyAction::Release,
            (_, false) => KeyAction::Press,
            (_, true) => KeyAction::Repeat,
        };
        if let Some(name) = sunrise_client::keybinds::key_name(key) {
            let screen_open = self.mod_mappings_screen_open();
            self.client.vanilla_mappings.key_event(
                &self.client.settings.keys,
                name,
                action,
                screen_open,
            );
            if !screen_open
                && matches!(action, KeyAction::Press | KeyAction::Repeat)
                && self.has_control_down()
                && self
                    .client
                    .settings
                    .keys
                    .translated_mappings(name)
                    .any(|m| m == "key.drop")
            {
                self.client.drop_stack_queued = true;
            }
        }
        for mapped in self.client.settings.keys.translate_all(key) {
            match mapped {
                Ok(k) => {
                    self.mapped_key_dispatch(lp, k, pressed, repeat, key, source, true)?;
                }
                Err(button) => {
                    if let Some(pressed) = keyboard_button(!self.mod_mappings_screen_open(), action)
                        && button != MouseButton::Middle
                    {
                        self.mouse_mapping(lp, button, pressed, source)?;
                    }
                }
            }
        }
        Ok(())
    }
    /// Apply a physical mouse button to every mapping bound to it.
    pub fn mapped_mouse_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        input: &str,
        pressed: bool,
    ) -> Result<()> {
        self.mapped_mouse_event_from(lp, button, input, pressed, Source::Keyboard)
    }
    /// Apply a physical mouse button edge from `source` to every mapping bound to `input`,
    /// once per binding (`MouseHandler.onButton` -> `KeyMapping.set` / `KeyMapping.click`).
    pub(in crate::game::client_side) fn mapped_mouse_event_from(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        input: &str,
        pressed: bool,
        source: Source,
    ) -> Result<()> {
        // A screenshot bound to a mouse button: check the raw button, before any
        // mapping translates it, so an unrelated binding cannot fire it.
        if pressed
            && self.client.settings.keys.get("key.screenshot") == input
            && self.screenshot_action()
        {
            return Ok(());
        }
        let screen_open = self.mod_mappings_screen_open();
        self.client.vanilla_mappings.mouse_event(
            &self.client.settings.keys,
            input,
            pressed,
            screen_open,
        );
        for mapped in self.client.settings.keys.translate_mouse_all(button) {
            match mapped {
                Err(MouseButton::Middle) => {}
                Err(b) => self.mouse_mapping(lp, b, pressed, source)?,
                Ok(k) => self.mapped_key_dispatch(lp, k, pressed, false, k, source, true)?,
            }
        }
        Ok(())
    }
    /// A key event after rebinding, as the default key of its mapping (the
    /// keyboard and controllers both end here). `raw` is the physical key
    /// the event started from (`key` where the caller started from no window
    /// key): the screens act in that keyspace (`Screen.keyPressed`), where
    /// `key`, the vanilla default the mapping translated to, may itself be
    /// another mapping's rebound key. `source` is the device the event came
    /// from: a key stays held while any device holds it.
    #[sunrise_mod_api_macros::replaceable]
    pub fn mapped_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        raw: KeyCode,
        source: Source,
    ) -> Result<()> {
        self.mapped_key_dispatch(
            lp,
            key,
            pressed,
            repeat,
            raw,
            source,
            source == Source::Keyboard,
        )
    }
    fn mapped_key_dispatch(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
        raw: KeyCode,
        source: Source,
        vanilla_queued: bool,
    ) -> Result<()> {
        if self.mobile_holds_key(key, pressed) {
            return Ok(());
        }
        // Sneak and sprint are ToggleKeyMappings: a press (or a key
        // repeat) flips them when toggling; only releases reach them
        // behind a screen (KeyboardHandler.keyPress).
        let toggle = match key {
            KeyCode::ShiftLeft => Some((0, self.client.settings.toggle_crouch)),
            KeyCode::ControlLeft => Some((1, self.client.settings.toggle_sprint)),
            _ => None,
        };
        if let Some((slot, option)) = toggle {
            let action = match (pressed, repeat) {
                (false, _) => KeyAction::Release,
                (_, false) => KeyAction::Press,
                (_, true) => KeyAction::Repeat,
            };
            self.client.keys.resume_device_input(&key);
            // One device letting go doesn't let go for the other still holding it.
            if !pressed && self.toggle_held_elsewhere(slot, key, source) {
                return Ok(());
            }
            let screen_open = self.mod_mappings_screen_open();
            self.client
                .vanilla_mappings
                .toggle_state_mut(slot)
                .key(action, screen_open, option);
            if !pressed {
                return Ok(());
            }
        } else if !pressed {
            self.release_device_key(&key, source);
            return Ok(());
        } else if !self.mod_mappings_screen_open() {
            self.press_device_key(key, source);
            if let Some(slot) = sunrise_client::keybinds::VanillaMappingSlot::by_default_key(key)
                && slot.definition().2 == "movement"
            {
                self.client.vanilla_mappings.click(slot);
            }
        }
        // The window and mapped-input paths already queued their mapping clicks by resolved slot.
        // Screen keys still see the immediately delivered input; direct controller edges queue here.
        if vanilla_queued {
            self.immediate_key_pressed(lp, key, raw)
        } else if !repeat || key == KeyCode::KeyQ {
            self.key_pressed(lp, key, raw)
        } else {
            Ok(())
        }
    }
    /// `KeyMapping.releaseAll` when a screen opens and
    /// `restoreToggleStatesOnScreenClosed` when it closes.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn track_toggle_screens(&mut self) {
        let playing = !self.mod_mappings_screen_open();
        if playing == self.client.was_playing {
            return;
        }
        self.client.was_playing = playing;
        if playing {
            let options = self.toggle_options();
            self.client
                .vanilla_mappings
                .restore_toggles_on_screen_closed(options);
        } else {
            self.release_screen_mappings();
        }
    }
    /// Immediately release gameplay mappings when a screen opens, even if it closes
    /// again before the redraw's screen tracking.
    pub(in crate::game::client_side) fn release_screen_mappings(&mut self) {
        self.client.was_playing = false;
        self.client.drop_stack_queued = false;
        self.client.keys.clear();
        let options = self.toggle_options();
        self.client.vanilla_mappings.release_all(options);
    }
    /// `MouseHandler.onScroll`: the hotbar (or the spectator menu) takes the wheel only when no
    /// screen is open; a book, lectern, sign or prompt drawn over gameplay is one.
    pub(in crate::game::client_side) fn hotbar_takes_wheel(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> bool {
        !self.mod_mappings_screen_open()
            && lp.common.pl.sleeping.is_none()
            && lp.common.pl.player.is_some()
    }
    /// A mod's `MouseScrolling` cancels the step about to turn the hotbar.
    pub(in crate::game::client_side) fn hotbar_scroll_canceled(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        scroll: [f64; 2],
        steps: [i32; 2],
    ) -> bool {
        if self.client.synthetic_input.get() {
            return false;
        }
        let mut canceled = false;
        self.native_mouse_scrolling(
            lp,
            scroll,
            steps,
            [
                self.client.physical_buttons.contains(&MouseButton::Left),
                self.client.physical_buttons.contains(&MouseButton::Middle),
                self.client.physical_buttons.contains(&MouseButton::Right),
            ],
            [self.client.cursor.0, self.client.cursor.1],
            glfw_modifiers(self.client.modifiers),
            &mut canceled,
        );
        canceled
    }
    /// What one whole wheel step does in play (`MouseHandler.onScroll`): a spectator's menu or
    /// flying speed, else the selected hotbar slot.
    pub(in crate::game::client_side) fn hotbar_wheel_step(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        wheel: i32,
        vertical_steps: i32,
    ) {
        if self.own_player_is_spectator(lp) && self.client.spectator_gui.is_menu_active() {
            self.spectator_scroll(-wheel);
        } else if self.own_player_is_spectator(lp) {
            let speed = lp.common.pl.player.as_mut().map(|player| {
                player.flying_speed = sunrise_game_data::move_input::spectator_flying_speed(
                    player.flying_speed,
                    vertical_steps,
                );
                player.flying_speed
            });
            if let Some(speed) = speed {
                self.set_remote_flying_speed(lp, speed);
            }
        } else {
            lp.common.pl.selected = sunrise_client::mouse::ScrollWheelHandler::next_selection(
                f64::from(wheel),
                lp.common.pl.selected as i32,
                9,
            ) as usize;
        }
    }
    /// A mouse mapping pressed or let go by `source`. A release waits while another device holds
    /// the mapping, so letting go of one can't end what the other still presses, as for keys
    /// (`HeldKeys`).
    pub fn mouse_mapping(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        pressed: bool,
        source: Source,
    ) -> Result<()> {
        if self.mod_mappings_screen_open() {
            return Ok(());
        }
        if !pressed && self.mouse_mapping_held_elsewhere(button, source) {
            // The other device's hold takes over again, even after a direct setDown(false).
            // In toggle mode a release does not change the mapping.
            let toggled = match button {
                MouseButton::Left => self.client.settings.toggle_attack,
                MouseButton::Right => self.client.settings.toggle_use,
                _ => return Ok(()),
            };
            if !toggled {
                self.set_mapping_held(
                    if button == MouseButton::Left {
                        "key.attack"
                    } else {
                        "key.use"
                    },
                    true,
                );
            }
            return Ok(());
        }
        self.play_mouse(lp, button, pressed)
    }
    /// Whether a device other than `source` holds what `button` stands for. Asks each device's own
    /// live state rather than keeping a count: a screen takes a mouse release without telling the
    /// mappings, and a count would then hold the attack for good. A script keeps no such state, so
    /// nothing waits for a script's mouse hold.
    pub(in crate::game::client_side) fn mouse_mapping_held_elsewhere(
        &self,
        button: MouseButton,
        source: Source,
    ) -> bool {
        if !matches!(button, MouseButton::Left | MouseButton::Right) {
            return false;
        }
        match source {
            Source::Keyboard | Source::Agent => false,
            Source::Pad => {
                let keys = &self.client.settings.keys;
                self.client
                    .physical_buttons
                    .iter()
                    .any(|held| keys.translate_mouse_all(*held).contains(&Err(button)))
                    || self
                        .client
                        .physical_keys
                        .iter()
                        .any(|held| keys.translate_all(*held).contains(&Err(button)))
            }
        }
    }
    /// A translated mouse mapping (`Left` = attack, `Right` = use, `Middle` = middle pair) while playing.
    #[sunrise_mod_api_macros::replaceable]
    pub fn play_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
        pressed: bool,
    ) -> Result<()> {
        if self.mobile_holds_mouse(button, pressed) {
            return Ok(());
        }
        if lp.common.pl.sleeping.is_some() {
            return Ok(());
        }
        let names: &[&str] = match button {
            MouseButton::Left => &["key.attack"],
            MouseButton::Right => &["key.use"],
            MouseButton::Middle => &["key.pickItem", "key.spectatorHotbar"],
            _ => return Ok(()),
        };
        // Starling: a finger's attack or use is never toggled. With the Attack or Use option on
        // Toggle, one tap kept placing blocks wherever the player looked until the next one
        // (#1423); the touch buttons have a toggle of their own.
        let finger = self.client.input_mode == sunrise_client::input_mode::InputMode::Touch;
        for name in names {
            let slot =
                sunrise_client::keybinds::VanillaMappingSlot::by_name(name).expect("known mapping");
            let enabled = !finger
                && sunrise_client::keymapping::toggle_index(slot)
                    .is_some_and(|i| self.toggle_options()[i]);
            self.client
                .vanilla_mappings
                .state_mut(slot)
                .button(pressed, false, enabled);
        }
        Ok(())
    }
}

impl crate::game::ClientGame<'_> {
    /// Asks the mods about each gameplay mapping a physical input (a key's or a mouse button's
    /// name) is bound to, before the game acts on it: true when one cancels a press. Only while
    /// playing, and nothing is asked with no mod listening.
    pub fn key_mapping_canceled(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        input: Option<&str>,
        pressed: bool,
    ) -> bool {
        let Some(input) = input else {
            return false;
        };
        if !mod_api::__private::listened(mod_api::HookId::KeyMappingPre)
            || !gameplay_has_keyboard(
                self.client.screen,
                self.client.title.0.is_some(),
                self.dialog_open(),
            )
        {
            return false;
        }
        let names: Vec<&'static str> = self
            .client
            .settings
            .keys
            .translated_mappings(input)
            .collect();
        let mut canceled = false;
        for name in names {
            let mut this = false;
            self.native_key_mapping_pre(lp, name, pressed, &mut this);
            canceled |= this;
        }
        canceled && pressed
    }
    /// `key_mapping_canceled` for a key event, and what a cancel leaves of the key's hold: a first
    /// press that is cancelled never happened, so `restore_held_keys` must not hold it (nor its
    /// repeats); a cancelled repeat only drops its own action and keeps the hold an accepted
    /// press made.
    #[sunrise_mod_api_macros::replaceable]
    pub fn key_press_canceled(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        pressed: bool,
        repeat: bool,
    ) -> bool {
        if !repeat {
            self.client.rejected_keys.remove(&key);
        }
        let name = sunrise_client::keybinds::key_name(key);
        if !self.key_mapping_canceled(lp, name, pressed) {
            return false;
        }
        if !repeat {
            self.client.rejected_keys.insert(key);
        }
        if self.client.rejected_keys.contains(&key) {
            self.client.physical_keys.remove(&key);
        }
        true
    }
}

/// Movement sampling and device-key queries in play.
impl crate::game::ClientGame<'_> {
    fn apply_movement_writes(&self, [left, forward]: [f32; 2]) -> [f32; 2] {
        let axis = |value: f32, positive, negative| {
            let component = |key, value| match self.client.keys.override_for(&key) {
                Some(true) => 1.0,
                Some(false) => 0.0,
                None => value,
            };
            component(positive, value.max(0.0)) - component(negative, (-value).max(0.0))
        };
        [
            axis(left, KeyCode::KeyA, KeyCode::KeyD),
            axis(forward, KeyCode::KeyW, KeyCode::KeyS),
        ]
    }

    /// KeyboardInput.tick: classify the original stick first; a direct write changes only
    /// its own flag and analog component, never a different direction's classification.
    #[sunrise_mod_api_macros::replaceable]
    pub fn sample_movement_keys(&self, stick: Option<[f32; 2]>) -> sunrise_sim::sprint::Keys {
        use sunrise_sim::sprint::Keys;
        let mut keys = Keys {
            forward: self.mapped_key_down("key.forward"),
            backward: self.mapped_key_down("key.back"),
            left: self.mapped_key_down("key.left"),
            right: self.mapped_key_down("key.right"),
            jump: self.mapped_key_down("key.jump"),
            shift: self.mapped_key_down("key.sneak"),
            sprint: self.mapped_key_down("key.sprint"),
            ..Keys::default()
        }
        .with_stick(stick);
        for (down, key) in [
            (&mut keys.forward, KeyCode::KeyW),
            (&mut keys.backward, KeyCode::KeyS),
            (&mut keys.left, KeyCode::KeyA),
            (&mut keys.right, KeyCode::KeyD),
        ] {
            if let Some(value) = self.client.keys.override_for(&key) {
                *down = value;
            }
        }
        keys.analog = stick.map(|stick| self.apply_movement_writes(stick));
        keys
    }

    /// Whether `key` is held as a movement key.
    pub fn movement_key_held(&self, key: KeyCode) -> bool {
        if let Some(down) = self.client.keys.override_for(&key) {
            return down;
        }
        sunrise_client::keybinds::VanillaMappingSlot::by_default_key(key)
            .is_some_and(|slot| self.client.vanilla_mappings.is_down(slot))
    }
}

use sunrise_gameplay_common::game::game_mode_common::GameModeCommonGameExt1 as _;
