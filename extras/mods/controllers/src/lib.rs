//! Sunrise Controllers — built-in typed-API client mod (`sunrise_controllers`).
//!
//! Owns every part of controller support cleanly outside engine crates:
//! - gilrs hardware polling, SDL/HID layout fallbacks, DualSense rumble / adaptive triggers /
//!   lightbar / HD haptics (`hardware`)
//! - analog movement (`movement_input_update`), right-stick look (`ClientHost::turn_player`),
//!   vanilla key mapping dispatch, toggle sneak, held drop, and virtual pad (`/pad ...`)
//! - radial wheel in play (`radial`, `radial_overlay`, `radial_play`)
//! - gameplay and inventory button guide (`gameplay_guide`, `guide`)
//! - focus & pointer menu navigation, magnetic snapping, direct crafting, action glyphs via
//!   `ScreenWidgets::set_message`, and on-screen keyboard (`menu`, `snap`, `craft`, `actions`, `osk`)
//! - controller settings & radial page editor (`settings_ui`) on `ModScreen("sunrise_controllers")`
//! - connect/disconnect notice (`controller_notice`), button glyphs (`pad_glyph`), and cursor
//!   (`pad_cursor`)
//!
//! Can be toggled at launch via `mod.sunrise_controllers:false` in `sunrise-mods.txt` with zero
//! rebuild on both static and dylib game binaries.

pub mod actions;
pub mod canvas_kit;
pub mod commands;
pub mod controller_notice;
pub mod craft;
pub mod gamepad;
pub mod gameplay_guide;
pub mod guide;
pub mod hardware;
pub mod menu;
pub mod osk;
pub mod pad_cursor;
pub mod pad_glyph;
pub mod radial;
pub mod radial_overlay;
pub mod radial_play;
pub mod settings_ui;
pub mod snap;

use crate::actions::ActionsState;
use crate::canvas_kit::{Clock, HudRoom};
use crate::controller_notice::{Notice, NoticeClock, NoticeSlot};
use crate::gamepad::{
    Button, Device, DropStep, Edges, GlyphStyle, HealthWatch, HeldDrop, MenuJob, PadSettings,
    PadState, Pulse, Route, Rumble, SmoothLook,
};
use crate::guide::GuideState;
use crate::hardware::{Connection, Devices};
use crate::menu::MenuState;
use crate::pad_glyph::{Glyph, Glyphs};
use crate::radial_play::{PollStep, RadialRuntime};
use crate::settings_ui::SettingsUi;
use mod_api::{
    ClientHost, ClientModifiers, ClientPauseChangePreEvent, ClientPlayerCloneEvent,
    ClientSetupContext, ClientSetupEvent, ClientTickPreEvent, Flow, GuiLayerPreEvent, Hand,
    HostSide, InputKeyEvent, KeyAction, MouseButtonPreEvent, MovementInputUpdateEvent,
    PlaySoundEvent, PlayerDestroyedBlockEvent, RegisterClientCommandsEvent, Registrar,
    RegistrationContext, RenderFramePreEvent, RenderGuiPostEvent, ScreenCharTypedPreEvent,
    ScreenClosingEvent, ScreenInitPostEvent, ScreenKeyPressedPreEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseDraggedPreEvent, ScreenMouseMovedPreEvent, ScreenMouseScrolledPreEvent,
    ScreenOpening, ScreenOpeningEvent, ScreenRenderPostEvent,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Built-in mod identifier (matches `id` in `sunrise-mod.toml`).
pub const MOD_ID: &str = "sunrise_controllers";
/// Embedded `sunrise-mod.toml` — the single source of truth for `id`, `version`, `side`, and
/// `default_enabled` passed to `sunrise_game::BuiltInMod`.
pub const MANIFEST_TOML: &str = include_str!("../sunrise-mod.toml");

/// Active while `sunrise_controllers` itself is injecting synthetic input into `ClientHost`,
/// so input hooks never yield to our own synthetic events and never need to touch `RUNTIME`.
pub(crate) static INJECTING: AtomicBool = AtomicBool::new(false);

/// Set by `screen_closing` so `guide.clear_shown()` runs without touching `RUNTIME`.
pub(crate) static GUIDE_CLEAR: AtomicBool = AtomicBool::new(false);

/// RAII guard for [`INJECTING`].
pub(crate) struct InjectGuard(bool);

impl InjectGuard {
    pub(crate) fn enter() -> Self {
        Self(INJECTING.swap(true, Ordering::AcqRel))
    }
}

impl Drop for InjectGuard {
    fn drop(&mut self) {
        INJECTING.store(self.0, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PadContext {
    screen_open: bool,
    focused: bool,
    osk: bool,
    enabled: bool,
}

/// Settings, device metadata, and Controller Settings UI state.
///
/// Strict lock discipline: `SHARED` is a leaf lock — it is NEVER held across any re-entrant
/// `ClientHost` call (`inject_*`, `mod_screen_open`, `mod_screen_close`, `close_screen`,
/// `ScreenWidgets::press`) and NEVER acquires `RUNTIME` or `ACTIONS`.
pub(crate) struct SharedState {
    pub(crate) loaded: bool,
    pub(crate) config_dir: Option<PathBuf>,
    pub(crate) settings: PadSettings,
    pub(crate) in_use: bool,
    pub(crate) keyboard_took_over: bool,
    pub(crate) style: GlyphStyle,
    pub(crate) device: Option<Device>,
    pub(crate) ui: SettingsUi,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            loaded: false,
            config_dir: None,
            settings: PadSettings::default(),
            in_use: false,
            keyboard_took_over: false,
            style: GlyphStyle::Auto,
            device: None,
            ui: SettingsUi::default(),
        }
    }
}

impl SharedState {
    pub(crate) fn ensure_loaded(&mut self, host: &dyn ClientHost) {
        if self.loaded {
            return;
        }
        let dir = host.config_dir().to_path_buf();
        self.settings = PadSettings::load_or_migrate(&dir);
        self.config_dir = Some(dir);
        self.loaded = true;
    }

    pub(crate) fn glyphs(&self) -> Glyphs {
        Glyphs::of(&self.settings, self.style)
    }
}

/// Snapshot of [`SharedState`] data needed during frame polling or rendering without holding
/// `SHARED` across host calls.
#[derive(Clone)]
pub(crate) struct SharedSnapshot {
    pub(crate) settings: PadSettings,
    pub(crate) in_use: bool,
    pub(crate) keyboard_took_over: bool,
    pub(crate) style: GlyphStyle,
}

impl SharedSnapshot {
    pub(crate) fn take(host: &dyn ClientHost) -> Self {
        let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        sh.ensure_loaded(host);
        Self {
            settings: sh.settings.clone(),
            in_use: sh.in_use,
            keyboard_took_over: sh.keyboard_took_over,
            style: sh.style,
        }
    }

    /// Read already-loaded settings without performing any disk I/O (used by render hooks).
    pub(crate) fn read_loaded() -> Option<Self> {
        let sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        sh.loaded.then(|| Self {
            settings: sh.settings.clone(),
            in_use: sh.in_use,
            keyboard_took_over: sh.keyboard_took_over,
            style: sh.style,
        })
    }

    pub(crate) fn glyphs(&self) -> Glyphs {
        Glyphs::of(&self.settings, self.style)
    }
}

/// Per-frame polling, menu navigation, radial wheel, guide, and hardware state.
///
/// Never locked by re-entrant callbacks (`screen_init_post`, `screen_closing`, `screen_opening`,
/// widget `on_press`/`on_change`/`on_submit`, or input hooks while [`INJECTING`] is true).
pub(crate) struct RuntimeState {
    pub(crate) devices: Devices,
    pub(crate) injected: PadState,
    pub(crate) taps: Vec<Button>,
    pub(crate) edges: Edges,
    pub(crate) activity: gamepad::Activity,
    context: Option<PadContext>,
    pub(crate) blocked_sticks: [bool; 2],
    pub(crate) actions_held: [Vec<&'static str>; 16],
    pub(crate) pressed_at: [Option<u64>; 16],
    pub(crate) late_releases: Vec<Button>,
    pub(crate) state: PadState,
    pub(crate) connections: Vec<Connection>,
    pub(crate) look: SmoothLook,
    pub(crate) menu: MenuState,
    pub(crate) radial: RadialRuntime,
    pub(crate) peaks: [[f32; 2]; 2],
    pub(crate) last_rumble: Option<(&'static str, Pulse)>,
    pub(crate) held_drop: Option<HeldDrop>,
    pub(crate) health: HealthWatch,
    pub(crate) guide: GuideState,
    pub(crate) notice: NoticeSlot,
    pub(crate) pad_sneak_latched: bool,
    pub(crate) tick: u64,
    pub(crate) hud_clock: Clock,
    pub(crate) prev_screen_open: bool,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            devices: Devices::default(),
            injected: PadState::default(),
            taps: Vec::new(),
            edges: Edges::default(),
            activity: gamepad::Activity::default(),
            context: None,
            blocked_sticks: [false; 2],
            actions_held: Default::default(),
            pressed_at: [None; 16],
            late_releases: Vec::new(),
            state: PadState::default(),
            connections: Vec::new(),
            look: SmoothLook::default(),
            menu: MenuState::default(),
            radial: RadialRuntime::default(),
            peaks: [[0.0; 2]; 2],
            last_rumble: None,
            held_drop: None,
            health: HealthWatch::default(),
            guide: GuideState::default(),
            notice: NoticeSlot::default(),
            pad_sneak_latched: false,
            tick: 0,
            hud_clock: Clock::live(),
            prev_screen_open: false,
        }
    }
}

pub(crate) static SHARED: LazyLock<Mutex<SharedState>> =
    LazyLock::new(|| Mutex::new(SharedState::default()));

pub(crate) static ACTIONS: LazyLock<Mutex<ActionsState>> =
    LazyLock::new(|| Mutex::new(ActionsState::default()));

pub(crate) static RUNTIME: LazyLock<Mutex<RuntimeState>> =
    LazyLock::new(|| Mutex::new(RuntimeState::default()));

impl RuntimeState {
    pub(crate) fn pad_focused(&self, host: &dyn ClientHost, settings: &PadSettings) -> bool {
        host.window_focused() || settings.play_in_background
    }

    pub(crate) fn radial_captures(&self) -> bool {
        self.menu.osk.is_none() && self.radial.menu.is_open()
    }

    pub(crate) fn pad_move(
        &self,
        host: &dyn ClientHost,
        settings: &PadSettings,
    ) -> Option<[f32; 2]> {
        if !settings.enabled
            || host.observed_screen_id().is_some()
            || !self.pad_focused(host, settings)
            || (self.radial_captures() && self.radial.selects(settings, 0))
        {
            return None;
        }
        gamepad::move_vector(self.state.left, settings.move_deadzone)
    }

    fn pad_context(&self, host: &dyn ClientHost, settings: &PadSettings) -> PadContext {
        PadContext {
            screen_open: host.observed_screen_id().is_some(),
            focused: host.window_focused(),
            osk: self.menu.osk.is_some(),
            enabled: settings.enabled,
        }
    }

    fn rumble(&mut self, settings: &PadSettings, in_use: bool, rumble: Rumble) {
        if !settings.enabled || !settings.vibration || !in_use {
            return;
        }
        let Some(pulse) = rumble.pulse() else {
            return;
        };
        self.last_rumble = Some((rumble.name(), pulse));
        let has_window = self
            .context
            .is_some_and(|c| c.focused || settings.play_in_background);
        self.devices.vibrate(rumble, pulse, has_window);
    }

    fn connection_notice(
        &mut self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        in_use: &mut bool,
        change: Connection,
    ) {
        if matches!(change, Connection::Disconnected { active: true }) {
            *in_use = false;
            if let Ok(mut sh) = SHARED.lock() {
                sh.in_use = false;
            }
        }
        if !settings.enabled {
            return;
        }
        let notice = match change {
            Connection::Connected(family) => Notice::new(
                canvas_kit::tr(host, "sunrise.controller.notice.controller_connected"),
                canvas_kit::tr(host, "sunrise.pad.notice.connected.press"),
            )
            .with_glyph(Glyph::menu(MenuJob::Confirm, Glyphs::of(settings, family))),
            Connection::Disconnected { .. } => Notice::new(
                canvas_kit::tr(host, "sunrise.controller.notice.controller_disconnected"),
                canvas_kit::tr(
                    host,
                    "sunrise.controller.notice.controller_disconnected.hint",
                ),
            ),
        };
        self.notice.raise(notice, NoticeClock::Real);
    }

    fn cancel_inputs(&mut self, host: &mut dyn ClientHost, settings: &PadSettings, in_use: bool) {
        self.menu.armed = None;
        self.menu.trigger = None;
        self.radial.cancel(
            settings,
            &mut self.state,
            &mut self.peaks,
            &mut self.blocked_sticks,
            &mut self.held_drop,
        );
        self.menu.stop_craft();
        let held_sticks = [
            gamepad::radial(self.state.left, settings.move_deadzone) != [0.0; 2],
            gamepad::radial(self.state.right, settings.look_deadzone) != [0.0; 2],
        ];
        for (blocked, held) in self.blocked_sticks.iter_mut().zip(held_sticks) {
            *blocked |= held;
        }
        self.state.left = [0.0; 2];
        self.state.right = [0.0; 2];
        self.late_releases.clear();
        for (button, down) in self.edges.cancel() {
            self.handle_button(host, settings, in_use, button, down);
        }
        for button in Button::ALL {
            let held = std::mem::take(&mut self.actions_held[button as usize]);
            for action in held {
                self.dispatch_action(host, settings, in_use, action, false);
            }
        }
        self.menu.cancel(host, in_use);
    }

    pub(crate) fn yield_to_kb_mouse(host: &mut dyn ClientHost) {
        let (was_in_use, settings) = {
            let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            sh.keyboard_took_over = true;
            let was = sh.in_use;
            sh.in_use = false;
            (was, sh.settings.clone())
        };
        if was_in_use {
            if let Ok(mut actions) = ACTIONS.lock() {
                actions.restore_all(host);
            }
            if let Ok(mut rt) = RUNTIME.lock() {
                rt.cancel_inputs(host, &settings, false);
                rt.menu.show_os_pointer(host, true);
            }
        }
    }

    fn poll_frame(&mut self, host: &mut dyn ClientHost, elapsed: Duration) {
        self.hud_clock = Clock::live();

        // Flush any deferred settings UI rebuild (e.g. from button on_press or search on_change).
        settings_ui::rebuild_if_needed(host);
        let mut snap = SharedSnapshot::take(host);

        // Restore/release pad toggle sneak across screen open/close transitions.
        let screen_open = host.observed_screen_id().is_some();
        if screen_open != self.prev_screen_open {
            self.prev_screen_open = screen_open;
            if self.pad_sneak_latched
                && snap.settings.toggle_sneak
                && !host.input_options().toggle_crouch
            {
                self.dispatch_vanilla_mapping(host, "key.sneak", !screen_open);
            }
        }

        let context = self.pad_context(host, &snap.settings);
        if self.context.is_some_and(|old| old != context) {
            self.cancel_inputs(host, &snap.settings, snap.in_use);
        }
        self.context = Some(context);

        if !snap.settings.enabled {
            self.devices.output_off();
            self.cancel_inputs(host, &snap.settings, false);
            self.radial.look.observe(None, Instant::now());
            self.state = PadState::default();
            if snap.in_use {
                if let Ok(mut sh) = SHARED.lock() {
                    sh.in_use = false;
                }
                if let Ok(mut actions) = ACTIONS.lock() {
                    actions.restore_all(host);
                }
            }
            self.menu
                .frame(host, &snap.settings, &self.edges, &self.state, false);
            return;
        }

        let poll = self.devices.read();
        if poll.active_changed {
            let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            sh.device = poll.device;
            if let Some(style) = poll.style {
                sh.style = style;
                snap.style = style;
            }
        }
        self.peaks = poll.peaks;
        self.connections.extend(poll.connections);
        let hardware = if snap.settings.by_letter(snap.style) {
            poll.state.by_letter()
        } else {
            poll.state
        };

        for change in std::mem::take(&mut self.connections) {
            self.connection_notice(host, &snap.settings, &mut snap.in_use, change);
        }

        let mut state = hardware.merge(&self.injected);
        let activity = self.activity.observe(&state, &snap.settings);
        let focused = self.pad_focused(host, &snap.settings);
        for (i, (stick, deadzone)) in [
            (&mut state.left, snap.settings.move_deadzone),
            (&mut state.right, snap.settings.look_deadzone),
        ]
        .into_iter()
        .enumerate()
        {
            if gamepad::radial(*stick, deadzone) == [0.0; 2] {
                self.blocked_sticks[i] = false;
            }
            if self.blocked_sticks[i] || !focused {
                *stick = [0.0; 2];
                self.peaks[i] = [0.0; 2];
            }
        }
        if !focused {
            state = PadState::default();
            self.peaks = [[0.0; 2]; 2];
        }
        for button in std::mem::take(&mut self.taps) {
            self.injected.set(button, false);
        }
        let edges = self.edges.update(&state, snap.settings.trigger_threshold);
        if activity && focused && (!snap.in_use || snap.keyboard_took_over) {
            snap.in_use = true;
            snap.keyboard_took_over = false;
            if let Ok(mut sh) = SHARED.lock() {
                sh.in_use = true;
                sh.keyboard_took_over = false;
            }
        }
        self.state = state;

        // Radial wheel frame update.
        let radial_rumbles = self.radial.frame(
            host,
            &snap.settings,
            &mut self.state,
            &mut self.peaks,
            &mut self.blocked_sticks,
            &mut self.held_drop,
            self.menu.osk.is_some(),
        );
        for r in radial_rumbles {
            self.rumble(&snap.settings, snap.in_use, r);
        }

        // Held drop repeat.
        self.drop_frame(host, &snap.settings);

        // DualSense adaptive triggers + lightbar.
        let health = host
            .local_player()
            .and_then(|p| p.body(host))
            .and_then(|b| host.living(b.entity()))
            .and_then(|l| l.health(host));
        let in_menu = host.observed_screen_id().is_some();
        let has_window = host.window_focused() || snap.settings.play_in_background;
        let breaking_hardness = host
            .vanilla_key_mapping("key.attack")
            .ok()
            .and_then(|m| m.is_down(host).ok())
            .filter(|down| *down)
            .and_then(|_| match host.crosshair_target() {
                Some(mod_api::CrosshairTarget::Block { state, .. }) => {
                    use mod_api::HostBlockStates;
                    host.block_states().destroy_speed(state)
                }
                _ => None,
            });
        self.devices.update_outputs(
            host,
            &snap.settings,
            snap.in_use,
            has_window,
            breaking_hardness,
        );

        // Health drop -> hurt rumble.
        if let Some(damage) = self.health.observe(health) {
            self.rumble(&snap.settings, snap.in_use, Rumble::Hurt(damage));
        }

        // Process delayed releases & button edges.
        let ticking = host.playing() && !host.is_paused() && !in_menu;
        let mut due = Vec::new();
        for button in std::mem::take(&mut self.late_releases) {
            if !ticking || self.pressed_at[button as usize] != Some(self.tick) {
                due.push(button);
            } else {
                self.late_releases.push(button);
            }
        }
        let order = radial_play::poll_order(due, edges, self.radial_captures());
        for step in order {
            match step {
                PollStep::Late(button) => {
                    self.handle_button(host, &snap.settings, snap.in_use, button, false);
                }
                PollStep::Edge(button, down) => {
                    self.handle_edge(host, &snap.settings, snap.in_use, button, down, ticking);
                    // Refresh snapshot in case an on_press / capture_button mutated settings.
                    snap = SharedSnapshot::take(host);
                    let now_ctx = self.pad_context(host, &snap.settings);
                    if self.context.is_some_and(|old| old != now_ctx) {
                        self.cancel_inputs(host, &snap.settings, snap.in_use);
                        self.context = Some(now_ctx);
                        break;
                    }
                }
            }
        }

        // Right stick camera look (in-world).
        self.pad_look(host, &snap.settings, elapsed.as_secs_f32());

        // Menu navigation frame (focus/pointer/OSK/craft).
        self.menu
            .frame(host, &snap.settings, &self.edges, &self.state, snap.in_use);

        // Flush any settings UI rebuild queued by this frame's button/menu callbacks, then sync
        // the bottom description strip with live focus before syncing action glyph padding.
        settings_ui::rebuild_if_needed(host);
        settings_ui::sync_description_live(host);

        // Sync ScreenWidgets::set_message action glyph padding in place.
        let (glyphs, binding_wait, in_use) = {
            let sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            (sh.glyphs(), sh.ui.is_capturing(), sh.in_use)
        };
        let glyphs_on = in_use
            && self.menu.osk.is_none()
            && self.menu.pos.is_some()
            && host.observed_screen_id().is_some();
        let focus_rect = host.screen_focus().map(|f| f.rect);
        if let Ok(mut actions) = ACTIONS.lock() {
            actions.sync(host, glyphs_on, binding_wait, focus_rect, glyphs);
        }
    }

    fn handle_edge(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        in_use: bool,
        button: Button,
        down: bool,
        ticking: bool,
    ) {
        if down {
            if let Some(i) = self.late_releases.iter().position(|b| *b == button) {
                self.late_releases.remove(i);
                self.handle_button(host, settings, in_use, button, false);
            }
            self.pressed_at[button as usize] = Some(self.tick);
        } else if ticking && self.pressed_at[button as usize] == Some(self.tick) {
            self.late_releases.push(button);
            return;
        }
        self.handle_button(host, settings, in_use, button, down);
    }

    fn handle_button(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        in_use: bool,
        button: Button,
        down: bool,
    ) {
        if down && !self.pad_focused(host, settings) {
            return;
        }
        if !down {
            self.radial.button_up(settings, button);
        }
        // Live binding capture on Controller Settings / Radial Opener.
        if down && host.mod_screen() == Some(MOD_ID) {
            let captured = {
                let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
                let SharedState {
                    ui,
                    settings: cur,
                    config_dir,
                    ..
                } = &mut *sh;
                ui.capture_button(cur, config_dir.as_ref(), button)
            };
            if captured {
                settings_ui::rebuild_live(host, false);
                return;
            }
        }
        // Radial menu intercepts buttons while open.
        if down && self.radial_captures() {
            let (consumed, action, rumble) = self.radial.button_down(
                host,
                settings,
                &mut self.state,
                &mut self.peaks,
                &mut self.blocked_sticks,
                &mut self.held_drop,
                button,
            );
            if let Some(r) = rumble {
                self.rumble(settings, in_use, r);
            }
            if let Some(act) = action {
                self.run_radial_action(host, settings, in_use, act);
            }
            if consumed {
                return;
            }
        }

        let in_menu = host.observed_screen_id().is_some();
        if down && !in_menu && self.radial.settling(settings, &self.state, button) {
            self.actions_held[button as usize].clear();
            return;
        }
        if down && !in_menu && !host.is_mouse_grabbed() && host.window_focused() && host.playing() {
            host.set_mouse_grabbed(true);
        }
        if in_menu {
            if down
                && host.mod_screen() == Some(MOD_ID)
                && matches!(button, Button::LeftBumper | Button::RightBumper)
                && !self.menu.held[0]
                && self.menu.armed.is_none()
                && self.menu.osk.is_none()
            {
                let stepped = {
                    let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
                    let SharedState {
                        ui, settings: cur, ..
                    } = &mut *sh;
                    ui.step_tab(cur, button == Button::RightBumper)
                };
                if stepped {
                    settings_ui::rebuild_live(host, false);
                    return;
                }
            }
            self.menu.button(host, settings, &self.edges, button, down);
            if down {
                return;
            }
        } else if button == Button::Start {
            if down {
                self.menu
                    .inject_key_tap(host, "key.keyboard.escape", ClientModifiers::default());
            }
            return;
        }

        let actions = if down {
            let mut actions = settings.actions_of(button);
            if actions.contains(&gamepad::RADIAL) {
                if RadialRuntime::can_open(host, self.menu.osk.is_some()) {
                    actions = vec![gamepad::RADIAL];
                } else {
                    actions.retain(|a| *a != gamepad::RADIAL);
                }
            }
            self.actions_held[button as usize] = actions.clone();
            actions
        } else {
            std::mem::take(&mut self.actions_held[button as usize])
        };
        for action in actions {
            self.dispatch_action(host, settings, in_use, action, down);
        }
    }

    fn run_radial_action(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        in_use: bool,
        action: radial::RadialAction,
    ) {
        let name = action.action();
        self.dispatch_action(host, settings, in_use, name, true);
        self.dispatch_action(host, settings, in_use, name, false);
        if host.observed_screen_id().is_some() {
            self.radial.look.cut();
        }
    }

    fn dispatch_action(
        &mut self,
        host: &mut dyn ClientHost,
        settings: &PadSettings,
        in_use: bool,
        action: &str,
        down: bool,
    ) {
        let Some(route) = gamepad::route(action) else {
            log::warn!("Sunrise Controllers: action {action} has no route");
            return;
        };
        match route {
            Route::Radial => {
                if down {
                    self.radial.open(settings, &self.state, self.peaks);
                } else {
                    let (act, rumble) = self.radial.release_opener(
                        host,
                        settings,
                        &mut self.state,
                        &mut self.peaks,
                        &mut self.blocked_sticks,
                        &mut self.held_drop,
                    );
                    if let Some(r) = rumble {
                        self.rumble(settings, in_use, r);
                    }
                    if let Some(act) = act {
                        self.run_radial_action(host, settings, in_use, act);
                    }
                }
            }
            Route::HotbarStep { next } => {
                if down
                    && let Some(player) = host.local_player()
                    && let Some(cur) = player.selected_slot(host)
                {
                    let slot = if next { (cur + 1) % 9 } else { (cur + 8) % 9 };
                    let _ = host.select_hotbar_slot(slot as u8);
                }
            }
            Route::Sneak => {
                if settings.toggle_sneak && !host.input_options().toggle_crouch {
                    if !down {
                        return;
                    }
                    if host.observed_screen_id().is_none() {
                        self.pad_sneak_latched = !self.pad_sneak_latched;
                        self.dispatch_vanilla_mapping(host, "key.sneak", self.pad_sneak_latched);
                    }
                } else {
                    self.dispatch_vanilla_mapping(host, "key.sneak", down);
                }
            }
            Route::Drop => {
                self.held_drop = down.then(|| {
                    HeldDrop::new(
                        Instant::now(),
                        Duration::from_secs_f32(settings.repeat_delay),
                    )
                });
                self.dispatch_vanilla_mapping(host, "key.drop", down);
            }
            Route::Screenshot => {
                if down {
                    let key = Self::bound_or_default(host, "key.screenshot", "key.keyboard.f2");
                    self.menu
                        .inject_key_tap(host, &key, ClientModifiers::default());
                }
            }
            Route::Fullscreen => {
                if down {
                    let key = Self::bound_or_default(host, "key.fullscreen", "key.keyboard.f11");
                    self.menu
                        .inject_key_tap(host, &key, ClientModifiers::default());
                }
            }
            Route::DebugOverlay => {
                if down {
                    let key = Self::bound_or_default(host, "key.debug.overlay", "key.keyboard.f3");
                    self.menu
                        .inject_key_tap(host, &key, ClientModifiers::default());
                }
            }
            Route::VanillaMapping(name) => {
                self.dispatch_vanilla_mapping(host, name, down);
            }
        }
    }

    fn dispatch_vanilla_mapping(&mut self, host: &mut dyn ClientHost, name: &str, down: bool) {
        let binding = host
            .vanilla_key_mapping(name)
            .ok()
            .and_then(|m| m.binding(host).ok().map(str::to_owned));
        if let Some(key) = binding
            .as_deref()
            .filter(|k| k.starts_with("key.keyboard.") && *k != "key.keyboard.unknown")
        {
            let action = if down {
                KeyAction::Press
            } else {
                KeyAction::Release
            };
            self.menu.with_injecting(|_| {
                let _ = host.inject_key(key, action, ClientModifiers::default());
            });
        } else if let Ok(m) = host.vanilla_key_mapping(name) {
            let _ = m.set_down(host, down);
            if down {
                let _ = m.click(host);
            }
        }
    }

    fn bound_or_default(host: &dyn ClientHost, mapping: &str, fallback: &str) -> String {
        host.vanilla_key_mapping(mapping)
            .ok()
            .and_then(|m| {
                m.binding(host)
                    .ok()
                    .filter(|b| !b.is_empty() && *b != "key.keyboard.unknown")
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| fallback.to_owned())
    }

    fn drop_frame(&mut self, host: &mut dyn ClientHost, settings: &PadSettings) {
        if host.observed_screen_id().is_some() || self.radial_captures() {
            return;
        }
        let interval = Duration::from_secs_f32(settings.repeat_interval);
        let step = self
            .held_drop
            .as_mut()
            .and_then(|held| held.due(Instant::now(), interval));
        let Some(step) = step else {
            return;
        };
        match step {
            DropStep::One => {
                let key = Self::bound_or_default(host, "key.drop", "key.keyboard.q");
                if key.starts_with("key.keyboard.") {
                    self.menu
                        .inject_key_tap(host, &key, ClientModifiers::default());
                } else if let Ok(m) = host.vanilla_key_mapping("key.drop") {
                    let _ = m.click(host);
                }
            }
            DropStep::Stack => {
                let key = Self::bound_or_default(host, "key.drop", "key.keyboard.q");
                self.menu
                    .inject_key_tap(host, &key, ClientModifiers::new(2));
            }
        }
    }

    fn pad_look(&mut self, host: &mut dyn ClientHost, settings: &PadSettings, seconds: f32) {
        if !settings.enabled
            || host.observed_screen_id().is_some()
            || !host.playing()
            || !self.pad_focused(host, settings)
            || (self.radial_captures() && self.radial.selects(settings, 1))
        {
            return;
        }
        let seconds = seconds.min(0.1);
        let scoping = host.local_item_use().is_some_and(|u| {
            host.local_player().is_some_and(|p| {
                let slot = match u.hand {
                    Hand::Main => p.selected_slot(host).unwrap_or(0) as u32,
                    Hand::Off => 40,
                };
                p.with_inventory(host, |inv| {
                    inv.get(slot).and_then(|v| v.item().id(host)) == Some("minecraft:spyglass")
                })
                .unwrap_or(false)
            })
        });
        let turn = gamepad::look_delta(self.state.right, settings, seconds, scoping);
        let smooth = host.input_options().smooth_camera;
        let (yaw, pitch) = self.look.turn(turn, seconds, smooth);
        if yaw == 0.0 && pitch == 0.0 {
            return;
        }
        let _ = host.turn_player(yaw / 0.15, pitch / 0.15);
    }

    pub(crate) fn status_json(
        &mut self,
        host: &mut dyn ClientHost,
        snap: &SharedSnapshot,
    ) -> Value {
        if GUIDE_CLEAR.swap(false, Ordering::AcqRel) {
            self.guide.clear_shown();
        }
        let shown_for =
            Duration::from_secs_f64(5.0 * f64::from(host.gui_options().notification_display_time));
        self.notice.update(NoticeClock::Real, shown_for);
        let held: Vec<&str> = Button::ALL
            .into_iter()
            .filter(|b| self.edges.is_held(*b))
            .map(Button::name)
            .collect();
        let glyphs = snap.glyphs();
        let menu_status = {
            let actions = ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
            self.menu
                .status(host, &snap.settings, &actions, snap.in_use, glyphs)
        };
        let radial_status = self.radial.status(
            host,
            &snap.settings,
            &self.state,
            self.peaks,
            glyphs,
            self.hud_clock,
        );
        let guide_status = self.guide.status(&snap.settings, glyphs);
        let mut status = json!({
            "enabled": snap.settings.enabled,
            "glyphs": snap.style.name(),
            "last_rumble": self.last_rumble.map(|(why, p)| json!({
                "reason": why, "strong": p.strong, "weak": p.weak, "ms": p.millis,
            })),
            "in_use": snap.in_use,
            "notice": self.notice.showing().map(|(title, body)| {
                json!({ "title": title, "body": body })
            }),
            "menu": menu_status,
            "radial": radial_status,
            "guide": guide_status,
            "held": held,
            "left": self.state.left,
            "right": self.state.right,
            "triggers": self.state.triggers,
        });
        if let (Some(map), Value::Object(devs)) = (status.as_object_mut(), self.devices.status()) {
            map.extend(devs);
        }
        status
    }
}

/// The `sunrise_controllers` built-in mod hooks implementation.
#[derive(Default)]
pub struct Controllers;

#[mod_api::sunrise_mod]
impl mod_api::Hooks for Controllers {
    fn register(&self, registrar: &mut dyn Registrar, _context: &RegistrationContext) {
        let _ = registrar.register_config_screen(Arc::new(|_host: &dyn ClientHost| {
            if let Ok(mut sh) = SHARED.lock() {
                let snap = sh.settings.clone();
                sh.ui
                    .prepare_open(&snap, settings_ui::View::Main, settings_ui::Tab::General);
            }
            true
        }));
    }

    fn client_setup(&self, host: &mut dyn ClientSetupContext, _event: &mut ClientSetupEvent) {
        if let Ok(mut sh) = SHARED.lock() {
            let dir = host.config_dir().to_path_buf();
            sh.settings = PadSettings::load_or_migrate(&dir);
            sh.config_dir = Some(dir);
            sh.loaded = true;
        }
        // Starling: on a phone the mod plays its controllers, not the game's own pad.
        if cfg!(target_os = "android") {
            hardware::starling::claim();
        }
    }

    fn register_client_commands(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        commands::register(event);
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        if let Ok(mut sh) = SHARED.lock() {
            sh.ensure_loaded(host);
        }
        if let Ok(mut rt) = RUNTIME.lock() {
            rt.tick = rt.tick.wrapping_add(1);
        }
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, event: &mut RenderFramePreEvent) {
        if let Ok(mut rt) = RUNTIME.lock() {
            rt.poll_frame(host, event.elapsed);
        }
    }

    fn movement_input_update(
        &self,
        host: &dyn ClientHost,
        event: &mut MovementInputUpdateEvent<'_>,
    ) {
        let settings = {
            let Ok(sh) = SHARED.lock() else {
                return;
            };
            sh.settings.clone()
        };
        let Ok(rt) = RUNTIME.lock() else {
            return;
        };
        let Some([x, z]) = rt.pad_move(host, &settings) else {
            return;
        };
        apply_pad_move(event.input, [x, z]);
    }

    fn gui_layer_pre(&self, _host: &dyn ClientHost, event: &mut GuiLayerPreEvent<'_>) -> Flow {
        if matches!(event.layer, "minecraft:crosshair" | "minecraft:chat")
            && let Ok(rt) = RUNTIME.lock()
            && rt.radial.shown()
        {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        let Some(snap) = SharedSnapshot::read_loaded() else {
            return;
        };
        let Ok(mut rt) = RUNTIME.lock() else {
            return;
        };
        if GUIDE_CLEAR.swap(false, Ordering::AcqRel) {
            rt.guide.clear_shown();
        }
        let clock = rt.hud_clock;
        let glyphs = snap.glyphs();
        let radial_shown = rt.radial.shown();
        let osk_open = rt.menu.osk.is_some();
        let tick = rt.tick;
        let shown_for =
            Duration::from_secs_f64(5.0 * f64::from(host.gui_options().notification_display_time));
        let measure = |s: &str| canvas_kit::text_width(host, s);
        let _ = event.draw.draw_gui(&mut |canvas| {
            let [w, h] = canvas.size();
            let top_y = HudRoom::from_host(host, w, h).below_top(18.0);
            rt.guide.draw_gameplay(
                canvas,
                host,
                &snap.settings,
                glyphs,
                snap.in_use,
                snap.keyboard_took_over,
                radial_shown,
                osk_open,
                tick,
            );
            rt.radial.draw(canvas, host, &snap.settings, glyphs, clock);
            if host.observed_screen_id().is_none() {
                rt.notice
                    .draw(canvas, top_y, NoticeClock::Real, shown_for, &measure);
            }
            Ok(())
        });
    }

    fn screen_opening(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenOpeningEvent<'_>,
    ) -> Option<ScreenOpening> {
        if event.current.id == "playing"
            && event.new.id == "paused"
            && !host.window_focused()
            && let Ok(sh) = SHARED.lock()
            && sh.settings.enabled
            && sh.settings.play_in_background
            && sh.in_use
        {
            return Some(ScreenOpening::Cancel);
        }
        None
    }

    fn screen_init_post(&self, host: &dyn ClientHost, event: &mut ScreenInitPostEvent<'_>) {
        if let Ok(mut actions) = ACTIONS.lock() {
            actions.clear();
        }
        // Starling: a phone's Controls page has its own Controller Settings row (options_ui).
        if event.screen.id == "options" && !cfg!(target_os = "android") {
            SettingsUi::mount_controls_button(host, event.screen.rect, event.widgets);
        } else if event.screen.mod_screen == Some(MOD_ID) {
            let Ok(mut sh) = SHARED.lock() else {
                return;
            };
            sh.ensure_loaded(host);
            let settings = sh.settings.clone();
            let device = sh.device.clone().or_else(|| {
                sh.in_use.then(|| Device {
                    name: "Virtual controller".to_owned(),
                    vendor: None,
                    product: None,
                })
            });
            let detected = sh.style;
            let glyphs = sh.glyphs();
            sh.ui.init_mod_screen(
                host,
                event.screen.rect,
                &settings,
                device.as_ref(),
                detected,
                glyphs,
                event.widgets,
            );
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        let Some(snap) = SharedSnapshot::read_loaded() else {
            return;
        };
        let glyphs = snap.glyphs();
        let shown_for =
            Duration::from_secs_f64(5.0 * f64::from(host.gui_options().notification_display_time));
        let is_ours = event.screen.mod_screen == Some(MOD_ID);
        let screen = event.screen;
        let _ = event.draw.draw_gui(&mut |canvas| {
            if is_ours && let Ok(sh) = SHARED.lock() {
                sh.ui.draw_overlay(canvas, host, &snap.settings, glyphs);
            }
            if let Ok(mut rt) = RUNTIME.lock() {
                if GUIDE_CLEAR.swap(false, Ordering::AcqRel) {
                    rt.guide.clear_shown();
                }
                let osk_open = rt.menu.osk.is_some();
                rt.guide.draw_menu(
                    canvas,
                    host,
                    screen,
                    &snap.settings,
                    glyphs,
                    snap.in_use,
                    snap.keyboard_took_over,
                    osk_open,
                );
                let RuntimeState { menu, notice, .. } = &mut *rt;
                let measure = |s: &str| canvas_kit::text_width(host, s);
                if let Ok(mut actions) = ACTIONS.lock() {
                    menu.draw(canvas, host, screen.id, &mut actions, snap.in_use, glyphs);
                }
                notice.draw(canvas, 18.0, NoticeClock::Real, shown_for, &measure);
            }
            Ok(())
        });
    }

    fn screen_closing(&self, _host: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
        if let Ok(mut actions) = ACTIONS.lock() {
            actions.clear();
        }
        GUIDE_CLEAR.store(true, Ordering::Release);
        if event.screen.mod_screen == Some(MOD_ID)
            && let Ok(mut sh) = SHARED.lock()
        {
            let settings = sh.settings.clone();
            let dir = sh.config_dir.clone();
            sh.ui.on_close(&settings, dir.as_ref());
        }
    }

    fn screen_key_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        let injecting = INJECTING.load(Ordering::Acquire);
        if !injecting {
            RuntimeState::yield_to_kb_mouse(host);
        }
        if event.screen.mod_screen == Some(MOD_ID) {
            let (consumed, rebuild) = {
                let Ok(mut sh) = SHARED.lock() else {
                    return Flow::Continue;
                };
                let SharedState {
                    ui,
                    settings,
                    config_dir,
                    ..
                } = &mut *sh;
                ui.on_key(host, settings, config_dir.as_ref(), event.key)
            };
            if rebuild {
                settings_ui::rebuild_live(host, false);
            }
            if consumed {
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn screen_char_typed_pre(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        if !INJECTING.load(Ordering::Acquire) {
            RuntimeState::yield_to_kb_mouse(host);
        }
        Flow::Continue
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if INJECTING.load(Ordering::Acquire) {
            return Flow::Continue;
        }
        RuntimeState::yield_to_kb_mouse(host);
        if event.screen.mod_screen == Some(MOD_ID) {
            let (consumed, rebuild) = {
                let Ok(mut sh) = SHARED.lock() else {
                    return Flow::Continue;
                };
                let SharedState {
                    ui,
                    settings,
                    config_dir,
                    ..
                } = &mut *sh;
                ui.on_mouse_down(
                    settings,
                    config_dir.as_ref(),
                    event.screen.mouse,
                    event.button,
                )
            };
            if rebuild {
                let click = mod_api::SoundPlay::ui("minecraft:ui.button.click").with_volume(0.25);
                let _ = host.play_local_sound(&click, 0);
                settings_ui::rebuild_live(host, false);
            }
            if consumed {
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn screen_mouse_button_released_pre(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if !INJECTING.load(Ordering::Acquire)
            && event.screen.mod_screen == Some(MOD_ID)
            && let Ok(mut sh) = SHARED.lock()
        {
            sh.ui.on_mouse_up();
        }
        Flow::Continue
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if INJECTING.load(Ordering::Acquire) || event.screen.mod_screen != Some(MOD_ID) {
            return Flow::Continue;
        }
        let consumed = {
            let Ok(mut sh) = SHARED.lock() else {
                return Flow::Continue;
            };
            let SharedState {
                ui,
                settings,
                config_dir,
                ..
            } = &mut *sh;
            ui.on_mouse_drag(settings, config_dir.as_ref(), event.screen.mouse)
        };
        if consumed {
            settings_ui::rebuild_live(host, false);
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn screen_mouse_moved_pre(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ScreenMouseMovedPreEvent<'_>,
    ) -> Flow {
        if !INJECTING.load(Ordering::Acquire) {
            RuntimeState::yield_to_kb_mouse(host);
        }
        Flow::Continue
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if INJECTING.load(Ordering::Acquire) {
            return Flow::Continue;
        }
        RuntimeState::yield_to_kb_mouse(host);
        if event.screen.mod_screen == Some(MOD_ID) {
            let consumed = {
                let Ok(mut sh) = SHARED.lock() else {
                    return Flow::Continue;
                };
                sh.ui.on_scroll(event.scroll[1])
            };
            if consumed {
                settings_ui::rebuild_live(host, false);
                return Flow::Cancel;
            }
        }
        Flow::Continue
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && !INJECTING.load(Ordering::Acquire) {
            RuntimeState::yield_to_kb_mouse(host);
        }
    }

    fn mouse_button_pre(&self, host: &mut dyn ClientHost, event: &mut MouseButtonPreEvent) -> Flow {
        if event.pressed && !INJECTING.load(Ordering::Acquire) {
            RuntimeState::yield_to_kb_mouse(host);
        }
        Flow::Continue
    }

    fn client_player_clone(&self, _host: &mut dyn ClientHost, _event: &mut ClientPlayerCloneEvent) {
        let settings = {
            let Ok(sh) = SHARED.lock() else {
                return;
            };
            sh.settings.clone()
        };
        if let Ok(mut rt) = RUNTIME.lock() {
            let RuntimeState {
                health,
                pad_sneak_latched,
                radial,
                state,
                peaks,
                blocked_sticks,
                held_drop,
                ..
            } = &mut *rt;
            health.forget();
            *pad_sneak_latched = false;
            radial.cancel(&settings, state, peaks, blocked_sticks, held_drop);
        }
    }

    fn client_pause_change_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientPauseChangePreEvent,
    ) -> Flow {
        if event.paused
            && let Ok(sh) = SHARED.lock()
            && sh.settings.enabled
            && sh.settings.play_in_background
            && sh.in_use
            && !host.window_focused()
        {
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn play_sound(&self, host: &mut dyn ClientHost, event: &mut PlaySoundEvent<'_>) {
        if !event.starting {
            return;
        }
        let id = event.original.identifier.as_str();
        if id != "minecraft:item.totem.use" && id != "minecraft:entity.generic.explode" {
            return;
        }
        let (settings, in_use) = {
            let Ok(sh) = SHARED.lock() else {
                return;
            };
            (sh.settings.clone(), sh.in_use)
        };
        let Ok(mut rt) = RUNTIME.try_lock() else {
            return;
        };
        let a = event.original.position;
        let dist = host
            .local_player()
            .and_then(|p| p.body(host))
            .and_then(|b| b.entity().position(host))
            .map(|b| {
                let dx = a[0] - b[0];
                let dy = a[1] - b[1];
                let dz = a[2] - b[2];
                (dx * dx + dy * dy + dz * dz).sqrt()
            });
        if id == "minecraft:item.totem.use" {
            if event.original.relative || dist.is_none_or(|d| d <= 2.5) {
                rt.rumble(&settings, in_use, Rumble::Totem);
            }
        } else if let Some(distance) = dist {
            rt.rumble(
                &settings,
                in_use,
                Rumble::Explosion {
                    distance,
                    radius: 4.0,
                },
            );
        }
    }

    fn player_destroyed_block(&self, host: HostSide<'_>, _event: &mut PlayerDestroyedBlockEvent) {
        if matches!(host, HostSide::Client(_))
            && let Ok((settings, in_use)) = SHARED.lock().map(|sh| (sh.settings.clone(), sh.in_use))
            && let Ok(mut rt) = RUNTIME.try_lock()
        {
            rt.rumble(&settings, in_use, Rumble::BlockBroken);
        }
    }
}

/// Applies an analog stick `[x, z]` vector to `MovementInput`, deriving the directional
/// `key_presses` booleans so vanilla systems reading `keyPresses` (such as
/// `MovementTutorialStepInstance.onInput`) see controller movement. The keys are those of the
/// nearest of their eight directions: a thumb never pushes exactly ahead, and the slightest
/// slant turned a boat, which steers by the keys, and told a server the player went sideways
/// (starling#1391, starling#1395).
fn apply_pad_move(input: &mut mod_api::MovementInput, [x, z]: [f32; 2]) {
    if input.move_vector == [0.0, 0.0] {
        input.move_vector = [x, z];
    }
    let [forward, backward, left, right] = gamepad::eight_direction_keys([x, z]);
    input.key_presses.forward |= forward;
    input.key_presses.backward |= backward;
    input.key_presses.left |= left;
    input.key_presses.right |= right;
}

/// Entry point passed to `sunrise_game::BuiltInMod { hooks: sunrise_controllers::mod_hooks, .. }`.
pub fn mod_hooks() -> Box<dyn mod_api::Hooks> {
    hooks()
}

#[cfg(test)]
mod asset_and_config_tests {
    use super::*;
    use std::path::Path;

    fn pkg_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
    }

    #[test]
    fn all_49_controller_textures_are_packaged_in_builtin_mod() {
        let tex_dir = pkg_dir().join("assets/sunrise_controllers/textures/gui/controller");
        assert!(
            tex_dir.is_dir(),
            "missing texture dir {}",
            tex_dir.display()
        );
        let pngs: Vec<_> = std::fs::read_dir(&tex_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "png"))
            .collect();
        assert_eq!(pngs.len(), 49, "expected 48 glyphs + crosshair_inv.png");
        assert!(tex_dir.join("crosshair_inv.png").is_file());
        for (stem, _) in pad_glyph::shipped_files() {
            assert!(
                tex_dir.join(format!("{stem}.png")).is_file(),
                "missing glyph PNG {stem}.png"
            );
        }
    }

    #[test]
    fn all_99_locale_files_are_valid_json_and_have_en_us_keys() {
        let lang_dir = pkg_dir().join("assets/sunrise_controllers/lang");
        assert!(lang_dir.is_dir(), "missing lang dir {}", lang_dir.display());
        let files: Vec<_> = std::fs::read_dir(&lang_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            .collect();
        assert_eq!(files.len(), 99, "expected 87 base + 12 alias locales");
        for entry in files {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            let parsed: serde_json::Map<String, Value> = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("invalid JSON in {}: {e}", entry.path().display()));
            assert!(
                !parsed.is_empty(),
                "empty locale {}",
                entry.path().display()
            );
        }
        let en = std::fs::read_to_string(lang_dir.join("en_us.json")).unwrap();
        let map: serde_json::Map<String, Value> = serde_json::from_str(&en).unwrap();
        for key in [
            "sunrise.pages.open.controller",
            "sunrise.pages.controller",
            "sunrise.controller.notice.controller_connected",
            "sunrise.controller.guide.break",
            "sunrise.radial.page.general",
        ] {
            assert!(map.contains_key(key), "missing en_us key {key}");
        }
    }

    #[test]
    fn config_load_or_migrate_moves_legacy_file_without_overwriting_existing() {
        let tmp = std::env::temp_dir().join(format!(
            "sunrise-controllers-migrate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let cfg = tmp.join("config");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join(gamepad::FILE), "invertY:true\n").unwrap();
        let loaded = PadSettings::load_or_migrate(&cfg);
        assert!(loaded.invert_y);
        assert!(cfg.join(gamepad::FILE).is_file());
        assert!(!tmp.join(gamepad::FILE).exists());

        // Existing config/sunrise-controller.txt is never overwritten by a legacy file.
        std::fs::write(tmp.join(gamepad::FILE), "invertY:false\n").unwrap();
        let kept = PadSettings::load_or_migrate(&cfg);
        assert!(kept.invert_y);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pad_move_sets_analog_vector_and_key_presses() {
        let mut input = mod_api::MovementInput {
            move_vector: [0.0, 0.0],
            key_presses: mod_api::MovementKeys::default(),
        };
        apply_pad_move(&mut input, [0.6, 0.8]);
        assert_eq!(input.move_vector, [0.6, 0.8]);
        assert!(input.key_presses.left);
        assert!(input.key_presses.forward);
        assert!(!input.key_presses.right);
        assert!(!input.key_presses.backward);

        let mut back_right = mod_api::MovementInput {
            move_vector: [0.0, 0.0],
            key_presses: mod_api::MovementKeys::default(),
        };
        apply_pad_move(&mut back_right, [-0.5, -0.7]);
        assert!(back_right.key_presses.right);
        assert!(back_right.key_presses.backward);
        assert!(!back_right.key_presses.left);
        assert!(!back_right.key_presses.forward);

        // Ahead with the slant of a thumb is ahead, so a boat goes straight.
        let mut ahead = mod_api::MovementInput {
            move_vector: [0.0, 0.0],
            key_presses: mod_api::MovementKeys::default(),
        };
        apply_pad_move(&mut ahead, [0.08, 0.97]);
        assert_eq!(ahead.move_vector, [0.08, 0.97]);
        assert!(ahead.key_presses.forward);
        assert!(!ahead.key_presses.left && !ahead.key_presses.right);
    }

    #[test]
    fn shared_snapshot_read_loaded_does_not_load_from_disk() {
        let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        let prev = sh.loaded;
        sh.loaded = false;
        drop(sh);
        assert!(SharedSnapshot::read_loaded().is_none());
        let mut sh = SHARED.lock().unwrap_or_else(|e| e.into_inner());
        sh.loaded = prev;
    }

    #[test]
    fn shipping_pad_command_rejects_synthetic_input_and_hardware_simulation() {
        for sub in [
            "stick",
            "trigger",
            "connection",
            "family",
            "release",
            "south",
        ] {
            assert!(
                !commands::HELP.iter().any(|h| h.contains(sub)),
                "shipping /pad help must not advertise synthetic subcommand {sub}"
            );
        }
    }
}
