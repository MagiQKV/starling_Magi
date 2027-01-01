//! The options screens bound to the game: drawing, input, applying settings
//! (video, sound, chat, font, language) and the F11 fullscreen toggle.
#[path = "options/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
#[cfg(feature = "client")]
use super::shader_packs::{TogglePlan, active_pack, dev_pack, plan_shader_toggle};
use super::{ResizeState, Screen};
#[cfg(feature = "client")]
use crate::game::client_side::pack_discovery_client;
use serde_json::{Value, json};
use sunrise_client::{
    graphics::Graphics,
    hdr_calibration::WindowState,
    hud::HudBatch,
    options_ui::{Event, Page, SkinAction},
    window::{FrameContext, InactivityFpsLimit, framerate_limit},
};
use sunrise_game_data::{Result, lang, text::Text};
use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;
use sunrise_gameplay_common::game::mods::ModGameExt1 as _;
use sunrise_gameplay_common::game::pack_finders_common::CommonGameExt1 as _;
use winit::{event::MouseButton, keyboard::KeyCode, window::Fullscreen};

const UNLIMITED_FRAMERATE: i32 = 260;

/// A Sunrise setting that lowers the frame limit below vanilla's own (#7242), for the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum FrameCap {
    /// The graphics settings' battery mode: 60 in a world, 30 elsewhere.
    Battery,
    /// A mod's `framerate_limit` hook.
    Mod,
}

impl FrameCap {
    /// How the debug overlay names it, after the limit.
    pub(in crate::game) fn label(self) -> &'static str {
        match self {
            Self::Battery => "battery mode",
            Self::Mod => "a mod",
        }
    }
}

/// Which Sunrise setting lowered `vanilla` (vanilla's own limit) to `hooked`: battery mode when
/// it took the limit down to `battery`, else a mod's hook when that lowered it further. A limit
/// no Sunrise setting lowered names nothing, nor does a mod that raised it.
fn frame_cap(vanilla: i32, battery: i32, hooked: i32) -> Option<FrameCap> {
    if hooked < battery {
        Some(FrameCap::Mod)
    } else if battery < vanilla && hooked == battery {
        Some(FrameCap::Battery)
    } else {
        None
    }
}
const SKIPPED_FRAME_RATE: i32 = 10;

/// `CommonLinks.ACCESSIBILITY_HELP`, the Accessibility page's footer link.
pub(in crate::game) const ACCESSIBILITY_HELP_LINK: &str =
    "https://aka.ms/MinecraftJavaAccessibility";

pub(in crate::game) const CONTROL_HELP: &[&str] = &[
    "options-get [KEY...]           options.txt values by key, with their type, range or choices",
    "options-set KEY VALUE          set an option (enums by name, keys as key.keyboard.w, lists as JSON), apply and save it",
    "graphics-get [KEY...]          Sunrise's graphics settings (graphics.txt) by key",
    "graphics-set KEY VALUE         set a Sunrise graphics setting (resolutionScale 25..200, presentMode, workers...), apply and save it",
];

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub(in crate::game::client_side) fn save_title_options(&mut self) {
        if let Some(title) = &self.client.title.0
            && (title.last_server != self.client.settings.file.string("lastServer")
                || title.skip_multiplayer_warning
                    != self.client.settings.file.bool("skipMultiplayerWarning"))
        {
            self.client.settings.file.set(
                "lastServer",
                sunrise_client::options_file::V::Str(title.last_server.clone()),
            );
            self.client.settings.file.set(
                "skipMultiplayerWarning",
                sunrise_client::options_file::V::Bool(title.skip_multiplayer_warning),
            );
            self.client
                .settings
                .save(&sunrise_gameplay_common::game::options_path());
        }
    }
    /// `options-get`, `options-set`, `graphics-get` and `graphics-set`; None for other commands.
    pub(in crate::game::client_side) fn options_control(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
        line: &str,
    ) -> Result<Option<Value>> {
        match words[0] {
            "options-get" => {
                let file = self.client.settings.to_file();
                let wanted: Vec<&str> = if words.len() > 1 {
                    words[1..].to_vec()
                } else {
                    sunrise_client::options_file::keys()
                };
                let mut options = serde_json::Map::new();
                for key in wanted {
                    let described = file.describe(key).ok_or_else(|| {
                        format!("unknown option {key}; options-get lists them all")
                    })?;
                    options.insert(key.to_owned(), described);
                }
                Ok(Some(json!({ "options": options })))
            }
            "options-set" => {
                let key = words.get(1).ok_or("options-set KEY VALUE")?;
                // The value runs to the end of the line (lists, server names).
                let value = line
                    .trim_start() // java-string: control command text, not vanilla
                    .strip_prefix("options-set")
                    .and_then(|rest| rest.trim_start().strip_prefix(key)) // java-string: control command text, not vanilla
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or("options-set KEY VALUE: missing the value")?;
                let narrator = self.client.settings.narrator();
                let reduced = self.client.settings.reduced_debug_info;
                let before_atlas = self.client.settings.texture_atlas_settings();
                self.client.settings = self.client.settings.with_option(key, value)?;
                if self.client.settings.reduced_debug_info != reduced {
                    self.client.debug_entries.0.invalidate();
                }
                // As the options screen applies a change (OptionInstance.set
                // runs the narrator's onValueUpdate for a new value only).
                let mut events = vec![Event::Changed];
                if self.client.settings.narrator() != narrator {
                    events.push(Event::Narrator);
                }
                self.handle_option_events(lp, events)?;
                match *key {
                    "lang" => {
                        self.load_language(&self.client.settings.language.clone());
                    }
                    "resourcePacks" | "incompatibleResourcePacks" => self.reload_packs(lp),
                    _ if self.client.settings.texture_atlas_settings() != before_atlas => {
                        self.reload_packs(lp);
                    }
                    _ => {}
                }
                // Labels change (a language, a value): `ui` reads the redrawn screen.
                self.client.ui_wait.0.clicked();
                let now = self.client.settings.to_file().describe(key);
                Ok(Some(json!({ "ok": true, "key": key, "option": now })))
            }
            "graphics-get" => {
                let text = self.client.settings.sunrise.serialize();
                let all: Vec<(&str, &str)> =
                    text.lines().filter_map(|l| l.split_once(':')).collect();
                if let Some(key) = words[1..]
                    .iter()
                    .find(|k| !all.iter().any(|(a, _)| a == *k))
                {
                    return Err(
                        format!("unknown graphics key {key}; graphics-get lists them all").into(),
                    );
                }
                let graphics: serde_json::Map<String, Value> = all
                    .into_iter()
                    .filter(|(k, _)| words.len() == 1 || words[1..].contains(k))
                    .map(|(k, v)| (k.to_owned(), v.into()))
                    .collect();
                Ok(Some(json!({ "graphics": graphics })))
            }
            "graphics-set" => {
                let (Some(key), Some(_)) = (words.get(1), words.get(2)) else {
                    return Err("graphics-set KEY VALUE".into());
                };
                let value = words[2..].join(" ");
                // graphics.txt's own reading, with the new line last.
                let text = self.client.settings.sunrise.serialize();
                let line = |text: &str| {
                    text.lines()
                        .find(|l| l.split_once(':').is_some_and(|(k, _)| k == *key))
                        .map(str::to_owned)
                };
                let before = line(&text).ok_or_else(|| {
                    format!("unknown graphics key {key}; graphics-get lists them all")
                })?;
                let graphics = Graphics::parse(&format!("{text}{key}:{value}\n"));
                let after = line(&graphics.serialize()).unwrap_or_default();
                if after == before && after != format!("{key}:{value}") {
                    return Err(format!("{key} does not take {value}; it stays {before}").into());
                }
                self.client.settings.sunrise = graphics;
                self.handle_option_events(lp, vec![Event::Changed])?;
                let now = after.split_once(':').map_or("", |(_, v)| v).to_owned();
                // The worker pool and the graphics API are made once, at start.
                let restart = matches!(*key, "workers" | "graphicsApi");
                Ok(Some(
                    json!({ "ok": true, "key": key, "value": now, "restart": restart }),
                ))
            }
            _ => Ok(None),
        }
    }
    /// `shaderpacks/` in the game folder.
    pub(in crate::game::client_side) fn shader_packs_dir() -> std::path::PathBuf {
        sunrise_gameplay_common::game::game_dir().join(sunrise_client::shader_pack_list::DIR)
    }
    pub fn gui_size(&self) -> (f32, f32) {
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        self.gui_frame_for(size).size()
    }
    /// Close the options screens (`OptionsScreen.onClose`) back to where they
    /// were opened: the recipe book's settings, World Options, the title or
    /// the pause menu.
    pub fn leave_options(&mut self, lp: &mut crate::game::ClientTurn) {
        if let Some(crate::game::client_side::ParentScreen::Mod(parent_mod)) =
            self.client.screen_parent_stack.pop()
        {
            self.apply_screen_keeping_parents(lp, Screen::Mod, Some(&parent_mod));
            self.show_calibration((0.0, 0.0));
            return;
        }
        let to_game = self.client.options_from_title;
        let back = if let Some(screen) = self.client.panel.recipes_settings_return.take() {
            screen
        } else if std::mem::take(&mut self.client.options_to_world_options) {
            Screen::WorldOptions
        } else if self.client.options_from_title {
            Screen::Playing
        } else {
            Screen::Paused
        };
        self.set_screen(lp, back);
        // Vanilla grabs only on `setScreen(null)`: back on the title, which
        // is still shown, the pointer stays free (#1999). The startup handoff
        // can enter a world while its options are open, and closing them then
        // returns to that world, as `capture_loaded_world` grabs.
        if to_game && self.client.title.0.is_none() {
            self.capture(lp, true);
        }
        // Closed from calibration (sunrise-ctl, a lost window): out of it.
        self.show_calibration((0.0, 0.0));
    }
    /// Open the options screens (OptionsScreen) from the title or pause menu.
    pub fn open_options(&mut self, lp: &mut crate::game::ClientTurn, from_title: bool) {
        self.open_options_at(lp, from_title, Page::Main);
    }
    pub fn open_options_at(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        from_title: bool,
        page: Page,
    ) {
        #[cfg(target_os = "android")]
        self.mobile_options_open(lp);
        // Gameplay keys must not stay held behind the options screen, where
        // bindings can also change before the physical key is released.
        self.clear_device_keys();
        self.client.options_from_title = from_title;
        let minecart_improvements = self.minecart_improvements();
        let ui = &mut self.client.chat_ui.options;
        // The game puts the skin on (game/own_skin.rs).
        ui.skin_page = true;
        ui.wardrobe_enabled = cfg!(target_os = "android");
        ui.profile_name = sunrise_client::accounts::player_name();
        ui.profile_key = sunrise_client::accounts::player_key();
        ui.skin_cloud = sunrise_client::accounts::skin_cloud();
        ui.offer_catalog();
        ui.open_at(!from_title && self.client.title.0.is_none(), page);
        ui.capture_video_atlas(&self.client.settings);
        ui.minecart_improvements = minecart_improvements;
        ui.languages = lang::available(&[&self.common.pack.source]);
        self.set_screen(lp, Screen::Options);
        self.refresh_pack_lists(lp);
        if let Page::NativeMod(index) = page {
            self.native_settings_refresh(lp, index);
        }
    }
    /// Per-tick options work (`PackSelectionScreen.tick` at `PackSelectionScreen.java:175-180`):
    /// polls the resource-pack and data-pack folder watchers outside `draw_options`.
    pub(in crate::game::client_side) fn tick_options(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.client.screen != Screen::Options {
            self.client.pack_folder = None;
            return;
        }
        self.watch_pack_folder(lp);
        if self.client.chat_ui.options.page() == Page::Packs {
            let size = self.gui_size();
            self.client
                .chat_ui
                .options
                .watch_data_packs(&self.client.gui.atlas, size);
        }
    }
    /// While the resource pack screen is open, `resourcepacks/` is looked at once a second
    /// and the list found again when its packs changed (`PackSelectionScreen.tick`'s
    /// watcher).
    fn watch_pack_folder(&mut self, lp: &mut crate::game::ClientTurn) {
        if !self.client.chat_ui.options.resource_packs_open() {
            self.client.pack_folder = None;
            return;
        }
        let now = std::time::Instant::now();
        if self
            .client
            .pack_folder
            .as_ref()
            .is_some_and(|(at, _)| now.duration_since(*at).as_secs_f32() < 1.0)
        {
            return;
        }
        let signature: Vec<(String, u64, Option<std::time::SystemTime>)> =
            std::fs::read_dir(super::packs::packs_dir())
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| {
                    let meta = e.metadata().ok();
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        meta.as_ref().map_or(0, |m| m.len()),
                        meta.and_then(|m| m.modified().ok()),
                    )
                })
                .collect();
        let changed = self
            .client
            .pack_folder
            .as_ref()
            .is_some_and(|(_, seen)| *seen != signature);
        self.client.pack_folder = Some((now, signature));
        if changed {
            let infos = self.resource_pack_infos(lp);
            self.client.chat_ui.options.update_pack_infos(infos);
            self.client.chat_ui.options.pack_configs =
                super::packs::pack_configs(&self.common.vanilla_root());
        }
    }
    pub(in crate::game::client_side) fn draw_options(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        allowed: bool,
    ) {
        if !allowed {
            self.client.chat_ui.options.discard_draw();
            return;
        }
        self.poll_diagnostics();
        self.perf_calibrate_page();
        self.show_skin_cloud(lp);
        let mut ui = std::mem::take(&mut self.client.chat_ui.options);
        let cursor = self.options_pointer(&mut ui);
        self.client.chat_ui.options = ui;
        let output = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or(Default::default(), |r| r.output());
        self.client.chat_ui.options.draw_background(
            &self.client.settings,
            output,
            batch,
            &self.client.gui.atlas,
        );
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Background,
        );
        self.client.chat_ui.options.draw_contents(
            &self.client.settings,
            batch,
            &self.client.gui.atlas,
            cursor,
        );
        #[cfg(target_os = "android")]
        self.draw_wardrobe_preview(lp, batch);
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Foreground,
        );
        self.client
            .chat_ui
            .options
            .draw_overlays(batch, &self.client.gui.atlas, cursor);
    }
    /// HDR calibration's test picture to the renderer, full screen while it runs: the
    /// window goes fullscreen for it and back after, as it was (maximized, say).
    pub(in crate::game::client_side) fn show_calibration(&mut self, size: (f32, f32)) {
        let picture = (self.client.screen == Screen::Options)
            .then(|| {
                self.client
                    .chat_ui
                    .options
                    .calibration_picture(&self.client.gui.atlas, size)
            })
            .flatten();
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.set_hdr_calibration(picture.map(|(step, nits, band)| {
                sunrise_client::gfx::HdrCalibration {
                    step: step.number(),
                    nits,
                    band,
                }
            }));
        }
        let Some(window) = &self.client.window.0 else {
            return;
        };
        match (
            picture.is_some(),
            self.client.chat_ui.options.calibration_window,
        ) {
            (true, None) => {
                // Before entering fullscreen, which un-maximizes a window on Windows.
                let was = WindowState::of(window.fullscreen().is_some(), window.is_maximized());
                if was != WindowState::Fullscreen {
                    let borderless = sunrise_client::window::borderless_fullscreen(window);
                    sunrise_client::window::enter_fullscreen(window, borderless);
                }
                self.client.chat_ui.options.calibration_window = Some(was);
            }
            (false, Some(was)) => {
                let (leave_fullscreen, maximize) = was.leaving();
                if leave_fullscreen {
                    window.set_fullscreen(None);
                }
                if maximize {
                    window.set_maximized(true);
                }
                self.client.chat_ui.options.calibration_window = None;
            }
            _ => {}
        }
    }
    pub(in crate::game::client_side) fn options_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pressed: bool,
        right: bool,
    ) -> Result<bool> {
        if !pressed {
            if right {
                return Ok(false);
            }
            let size = self.gui_size();
            let mut ui = std::mem::take(&mut self.client.chat_ui.options);
            let (events, handled) =
                ui.release_with_outcome(&self.client.settings, &self.client.gui.atlas, size);
            self.client.chat_ui.options = ui;
            self.handle_option_events(lp, events)?;
            return Ok(handled);
        }
        let size = self.gui_size();
        let framebuffer = self.client.renderer.0.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        let mut ui = std::mem::take(&mut self.client.chat_ui.options);
        ui.shift = self.client.modifiers.shift_key();
        let (events, handled) = ui.click_with_outcome(
            &mut self.client.settings,
            &self.client.gui.atlas,
            self.client.cursor.0,
            self.client.cursor.1,
            size,
            framebuffer,
            false,
            right,
        );
        self.client.chat_ui.options = ui;
        self.handle_option_events(lp, events)?;
        Ok(handled)
    }
    pub(in crate::game::client_side) fn options_drag(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Result<bool> {
        let size = self.gui_size();
        let framebuffer = self.client.renderer.0.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        let mut ui = std::mem::take(&mut self.client.chat_ui.options);
        let (handled, events) = ui.drag(
            &mut self.client.settings,
            &self.client.gui.atlas,
            self.client.cursor,
            size,
            framebuffer,
            false,
        );
        self.client.chat_ui.options = ui;
        self.handle_option_events(lp, events)?;
        Ok(handled)
    }
    pub(in crate::game::client_side) fn options_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        text: Option<&str>,
    ) -> Result<bool> {
        let handled =
            self.with_screen_input_overrides(|game| game.options_key_inner(lp, key, text))?;
        self.refresh_screen_widgets(lp);
        Ok(handled)
    }
    fn options_key_inner(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
        text: Option<&str>,
    ) -> Result<bool> {
        let size = self.gui_size();
        let shift = self.has_shift_down();
        let framebuffer = self.client.renderer.0.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        self.client.chat_ui.options.size = size;
        self.client.chat_ui.options.framebuffer = framebuffer;
        let mut ui = std::mem::take(&mut self.client.chat_ui.options);
        ui.modifiers = self.modifiers().bits;
        let (handled, events) = ui.key_input(
            &mut self.client.settings,
            &self.client.gui.atlas,
            key,
            text,
            shift,
        );
        self.client.chat_ui.options = ui;
        self.handle_option_events(lp, events)?;
        Ok(handled)
    }
    pub(in crate::game::client_side) fn options_key_released(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: KeyCode,
    ) -> Result<bool> {
        self.client.chat_ui.options.modifiers = self.modifiers().bits;
        let events = self
            .client
            .chat_ui
            .options
            .key_released(&mut self.client.settings, key);
        let handled = !events.is_empty();
        self.handle_option_events(lp, events)?;
        Ok(handled)
    }
    /// Ctrl+A/C/V/X in the options' search boxes; false when none has focus.
    pub(in crate::game::client_side) fn options_shortcut(
        &mut self,
        shortcut: sunrise_client::clipboard::EditShortcut,
    ) -> bool {
        self.client.chat_ui.options.shortcut(
            &self.client.gui.atlas,
            shortcut,
            &mut self.client.clipboard.0,
        )
    }
    /// The wheel on the options. A finger's scroll (`finger`) only scrolls: a list moved by a
    /// finger that landed on a cycle button must not cycle it at each step, as a mouse wheel over it
    /// does (`CycleButton.mouseScrolled`).
    pub(in crate::game::client_side) fn options_scroll(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        amount: f32,
        finger: bool,
    ) -> Result<bool> {
        let framebuffer = self.client.renderer.0.as_ref().map_or([1280, 720], |r| {
            [r.config.width as i32, r.config.height as i32]
        });
        if self.client.chat_ui.options.video_open() && self.has_control_down() {
            // VideoSettingsScreen.mouseScrolled: Ctrl with the wheel steps the GUI scale.
            let mut ui = std::mem::take(&mut self.client.chat_ui.options);
            let events = ui.video_wheel_gui_scale(&mut self.client.settings, framebuffer, amount);
            self.client.chat_ui.options = ui;
            self.handle_option_events(lp, events)?;
            return Ok(true);
        }
        let size = self.gui_size();
        if finger {
            self.client.chat_ui.options.finger_scroll_at(
                &self.client.settings,
                size,
                self.client.cursor,
                amount,
            );
            return Ok(true);
        }
        let (handled, events) = self.client.chat_ui.options.wheel_input(
            &mut self.client.settings,
            size,
            self.client.cursor,
            framebuffer,
            amount,
        );
        self.handle_option_events(lp, events)?;
        Ok(handled)
    }
    /// Mouse buttons pressed while a key is being bound.
    pub(in crate::game::client_side) fn options_waiting_for_key(&self) -> bool {
        self.client.chat_ui.options.selected_key.is_some()
    }
    /// A mouse button pressed now binds the waiting key; on Starling's key list it picks a row.
    pub(in crate::game::client_side) fn options_waiting_for_mouse(&self) -> bool {
        self.client.chat_ui.options.waiting_for_mouse()
    }
    pub(in crate::game::client_side) fn options_bind_mouse(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        button: MouseButton,
    ) -> Result<()> {
        self.client.chat_ui.options.modifiers = self.modifiers().bits;
        let events = self
            .client
            .chat_ui
            .options
            .bind_mouse(&mut self.client.settings, button);
        self.handle_option_events(lp, events)
    }
    pub fn handle_option_events(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: Vec<Event>,
    ) -> Result<()> {
        for e in events {
            match e {
                Event::DiagnosticsExport => self.export_diagnostics(),
                Event::DiagnosticsOpen => self.open_diagnostics(),
                Event::DiagnosticsRecord => self.toggle_diagnostic_recording(lp),
                Event::DiagnosticsGpu => self.toggle_diagnostic_gpu(),
                Event::PerfLab(i) => self.perf_lab_next(i),
                Event::Calibrate(i) => self.perf_calibrate_button(lp, i),
                Event::ButtonClick => self.play_audio_button_click(lp),
                Event::DebugEntriesChanged => self.client.debug_entries.0.invalidate(),
                Event::Changed => {
                    let applied_before = self.common.mods.applied.clone();
                    let code_before = code_switches_snapshot();
                    #[cfg(target_os = "android")]
                    self.mobile_options_apply(lp, true);
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());
                    self.client.settings.keys.sync_action_bindings();
                    self.apply_settings(lp);
                    self.switch_mods(lp, false);
                    self.sync_native_switches();
                    if self.common.mods.applied != applied_before
                        || code_switches_snapshot() != code_before
                    {
                        self.client
                            .native_shaders
                            .translation
                            .mods_changed(self.client.renderer.0.as_deref_mut());
                    }
                    self.sync_pregen_option();
                    self.sync_agent_control();
                    self.client.chat_ui.options.agent_status = self.agent_status_lines();
                }
                // Every step of a drag: applied, and written once when the slider is let go
                // (`Changed`).
                Event::SliderDrag => {
                    #[cfg(target_os = "android")]
                    self.mobile_options_apply(lp, false);
                    self.apply_settings(lp);
                }
                // Options.createSoundSliderOptionInstance: the preview plays
                // only without a level (on the title screen's options).
                Event::Volume(source, volume) if self.client.title.0.is_some() => {
                    self.client.audio.0.preview(source, volume);
                }
                Event::Volume(..) => {}
                Event::CopyAgentDetails => {
                    use sunrise_client::clipboard::Clipboard;
                    let text = self.agent_details();
                    self.client.clipboard.0.set(&text);
                }
                // The AI Agent page's repro buttons (game/runtime/repro.rs).
                Event::ToggleRecording => self.toggle_recording_key(lp),
                Event::ExportRepro => self.export_repro_key(lp),
                // The Music page: the situations' tracks, and playing one now.
                Event::ListMusicTracks => {
                    self.client.chat_ui.options.music_groups = self.music_groups()
                }
                Event::PlayMusicTrack(event, track) => self.play_music_track(lp, &event, &track),
                Event::Close if self.client.chat_ui.options.resource_error.is_some() => {}
                Event::Close => {
                    // A drag that ended without a release (`Changed`) still has its touch settings
                    // written.
                    #[cfg(target_os = "android")]
                    self.mobile_options_apply(lp, true);
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());

                    // The mods switched on the Mods page, in one reload (`switch_mods`).
                    self.switch_mods(lp, true);
                    self.leave_options(lp);
                }
                Event::Language(code) => {
                    if let Some(live) = self.load_language(&code) {
                        self.commit_language(&live);
                    }
                }
                Event::Packs(_) => {
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());
                    self.reload_packs(lp);
                }
                Event::ReloadTextures => {
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());
                    self.apply_settings(lp);
                    self.reload_packs(lp);
                }
                Event::PackOptions { entries, chosen } => {
                    super::packs::save_pack_options(&entries, chosen);
                    self.client.chat_ui.options.pack_configs =
                        super::packs::pack_configs(&self.common.vanilla_root());
                    self.reload_packs(lp);
                }
                Event::OpenPackFolder => self.open_game_folder(&super::packs::packs_dir()),
                Event::OpenModFolder => self.open_game_folder(
                    &sunrise_gameplay_common::game::game_dir()
                        .join(sunrise_mod_package::mod_list::DIR),
                ),
                Event::ImportPacks(paths) => {
                    let additional = self
                        .discover_mod_packs(lp, mod_api::PackType::ClientResources)
                        .into_iter()
                        .map(pack_discovery_client::into_resource_pack)
                        .collect::<Vec<_>>();
                    let vanilla = self.common.vanilla_root();
                    super::packs::import_resource_packs(
                        &mut self.client.chat_ui.options,
                        &vanilla,
                        &self.client.server_packs.0.active,
                        &paths,
                        &additional,
                    );
                }
                #[cfg(target_os = "android")]
                Event::OpenCatalog(shelf) => self.open_catalog_on(catalog_shelf(shelf)),
                #[cfg(not(target_os = "android"))]
                Event::OpenCatalog(_) => {}
                Event::DataPacks(ids) => {
                    let resources = self.common.vanilla_root();
                    if let Some(title) = &mut self.client.title.0 {
                        title.offer_data_packs(&resources, ids);
                    }
                }
                Event::OpenDataPackFolder(dir) => self.open_game_folder(&dir),
                // The editor works over the world, or over the title before one: the menus
                // close for it.
                Event::TouchLayout => {
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());
                    self.client.screen = Screen::Playing;
                    // The press that opened it drags nothing in the editor.
                    self.client.drag_button = None;
                    self.open_touch_editor(lp);
                }
                // The Mods screen's links go through ConfirmLinkScreen, back to the options.
                Event::OpenLink(url) => self.confirm_untrusted_link(lp, &url, Screen::Options),
                Event::CopyText(text) => {
                    use sunrise_client::clipboard::Clipboard;
                    self.client.clipboard.0.set(&text);
                }
                Event::ListShaderPacks => {
                    let (key, _) = sunrise_client::shader_pack_list::resolve(
                        &Self::shader_packs_dir(),
                        &self.client.settings.sunrise.shader_pack,
                    );
                    if key != self.client.settings.sunrise.shader_pack {
                        self.client.settings.sunrise.shader_pack = key;
                        self.client
                            .settings
                            .save(&sunrise_gameplay_common::game::options_path());
                    }
                    self.client.settings.shader_packs =
                        sunrise_client::shader_pack_list::scan(&Self::shader_packs_dir());
                    self.client.native_shaders.pick_hdr.get_mut().forget();
                    self.client
                        .native_shaders
                        .translation
                        .pack_files_changed(self.client.renderer.0.as_deref_mut());
                    self.refresh_identity();
                }
                Event::ListMods => self.list_copied_native_mods(),
                Event::ModToggled(i) => self.mod_toggled(i),
                Event::NativeGame(act) => self.native_game_button(act),
                // Saved; the next frame's `shader_pack_inputs` loads the pick.
                Event::ShaderPack => {
                    self.client
                        .native_shaders
                        .translation
                        .pick_changed(self.client.renderer.0.as_deref_mut());
                    self.client
                        .settings
                        .save(&sunrise_gameplay_common::game::options_path());
                }
                Event::OpenCustomButtons => self.open_custom_buttons(),
                Event::CustomButtons => self.save_custom_buttons(),
                Event::CustomImage(id, pixels) => {
                    if let Err(e) = sunrise_client::own_buttons::save(id, &pixels) {
                        log::warn!("Sunrise: the button image was not saved: {e}");
                    }
                    self.save_custom_buttons();
                }
                Event::ImportButtonImage(id) => self.pick_button_image(id),
                Event::OpenShaderOptions => self.open_shader_options(),
                Event::ShaderOptions => self.save_shader_options(),
                Event::NativePackOptions(i) => {
                    if let Some(pack) = self.client.settings.shader_packs.get(i) {
                        pack.save_values(&Self::shader_packs_dir());
                    }
                }
                Event::OpenShaderPackFolder => self.open_game_folder(&Self::shader_packs_dir()),
                Event::ImportGpuDriver => {
                    sunrise_client::platform::pick_file();
                }
                Event::RestartGame => {
                    #[cfg(target_os = "android")]
                    crate::android::restart_app();
                }
                Event::NativeSettings(i) => self.native_settings_refresh(lp, i),
                Event::ModConfigScreen(i) => {
                    let Some(id) = self
                        .client
                        .settings
                        .mods
                        .installed
                        .get(i)
                        .map(|m| m.id.clone())
                    else {
                        continue;
                    };
                    match mod_api::__private::create_config_screen(
                        &crate::game::client_side::ClientAt {
                            g: &mut *self,
                            lp: &mut *lp,
                        },
                        &id,
                    ) {
                        Some(Ok(true)) => {
                            self.mod_screen_open_child(lp, &id);
                        }
                        Some(Err(reason)) => log::error!("mod {id}: {reason}"),
                        Some(Ok(false)) | None => {}
                    }
                }
                Event::NativeSetting(i, j) => self.native_setting_event(lp, i, j),
                Event::Credits => self.open_win_screen(lp, false, super::win::Finish::Options),
                // AccessibilityOptionsScreen's link button: ConfirmLinkScreen
                // back to the options screen.
                Event::AccessibilityHelp => {
                    self.confirm_trusted_link(lp, ACCESSIBILITY_HELP_LINK, Screen::Options)
                }
                Event::Narrator => self.narrator_status_changed(lp),
            }
        }
        for action in self.client.chat_ui.options.take_skin_actions() {
            match action {
                SkinAction::Name(name) => self.keep_player_name(&name),
                SkinAction::Choice(choice) => self.choose_own_skin(choice),
                SkinAction::Cape(choice) => {
                    #[cfg(target_os = "android")]
                    self.choose_own_cape(choice);
                    #[cfg(not(target_os = "android"))]
                    let _ = choice;
                }
                SkinAction::PickCape => {
                    #[cfg(target_os = "android")]
                    self.pick_wardrobe_png(sunrise_client::ha_launcher::skins::library::Kind::Cape);
                }
                SkinAction::LoadAccountCapes =>
                {
                    #[cfg(target_os = "android")]
                    if let Err(error) = self.account_capes(None) {
                        self.client.chat_ui.options.skin_warning(error);
                    }
                }
                SkinAction::SaveWardrobe { cape, skin } => {
                    #[cfg(target_os = "android")]
                    self.save_wardrobe(lp, cape, skin);
                    #[cfg(not(target_os = "android"))]
                    let _ = (cape, skin);
                }
                SkinAction::OpenFolder => self.open_game_folder(&Self::skins_dir()),
                SkinAction::OpenWardrobeFolder => {
                    #[cfg(target_os = "android")]
                    self.open_game_folder(&Self::wardrobe_root().join("images"));
                }
                SkinAction::PickFile => self.pick_skin_file(),
                SkinAction::ElyBy(on) => self.keep_elyby(on),
                SkinAction::Upload(choice) => {
                    if let Err(error) = self.upload_own_skin(choice) {
                        self.client.chat_ui.options.skin_warning(error);
                    }
                }
                SkinAction::ElySite => self.open_ely_skins(),
            }
        }
        // Settle any deferred Options subscreen transition immediately so input and drawing
        // see the exact same identity, including the first click before the next draw.
        self.settle_options_page(lp);
        Ok(())
    }
    /// LanguageManager.setSelected + reload: translations, then re-wrap chat; a refused stack changes nothing.
    pub(in crate::game::client_side) fn load_language(
        &mut self,
        code: &str,
    ) -> Option<crate::game::packs::LangCode> {
        let live = self.select_language(code)?;
        self.client.chat_ui.chat.rescale(&self.client.gui.atlas);
        self.client.creative_screen.0.forget_items();
        // Text meshes keep the old language's translations and direction: they go stale, as on
        // the resource reload vanilla's language switch is.
        self.client.text_meshes.get_mut().clear();
        Some(live)
    }

    /// Makes `Settings.language`, the options layout and the saved options follow the live language.
    pub(in crate::game) fn commit_language(&mut self, live: &crate::game::packs::LangCode) {
        self.client.settings.language = live.to_string();
        self.client.chat_ui.options.layout_changed();
        self.client
            .settings
            .save(&sunrise_gameplay_common::game::options_path());
    }
    /// Window.updateFullscreenIfChanged: only a changed option asks the
    /// window to change, so applying settings never undoes a fullscreen
    /// the compositor set up.
    fn apply_fullscreen(&mut self) {
        if let Some(w) = self.client.window.0.clone() {
            let monitor = w.current_monitor().or_else(|| w.primary_monitor());
            if let Some(modes) = self
                .client
                .video_modes
                .0
                .refresh(monitor, sunrise_client::window::monitor_video_modes)
            {
                self.client.settings.video_modes = modes;
            }
            let in_video_screen =
                self.client.screen == Screen::Options && self.client.chat_ui.options.video_open();
            let wanted = self.client.settings.fullscreen;
            let exclusive = self.client.settings.file.bool("exclusiveFullscreen");
            let preferred = self
                .client
                .settings
                .file
                .fullscreen_resolution
                .as_deref()
                .and_then(sunrise_client::window::VideoMode::read);
            self.client
                .fullscreen
                .apply(&w, wanted, exclusive, preferred, in_video_screen);
        }
    }
    /// Settings that Sunrise applies beyond render distance, volume and GUI scale.
    pub fn apply_ui_settings(&mut self, lp: &mut crate::game::ClientTurn) {
        let scale = self.world_scale();
        sunrise_sim::parallel::set_setting(self.client.settings.sunrise.parallel_tick);
        if sunrise_client_render::mipmap::set_dither_cutouts(
            self.client.settings.sunrise.dither_cutout_mips,
        ) {
            self.reload_packs(lp);
        }
        self.apply_fullscreen();
        // A failed HDR start that named no driver becomes the window's driver's, and another
        // driver's is dropped, so HDR output is tried again.
        if let Some(driver) = self.client.renderer.0.as_ref().and_then(|r| r.hdr_driver())
            && self.client.settings.sunrise.settle_failed_start(driver)
            && let Some(dir) = sunrise_gameplay_common::game::options_path().parent()
        {
            self.client.settings.sunrise.save(dir);
        }
        let vsync = self.effective_vsync();
        let s = &self.client.settings;
        if let Some(r) = self.client.renderer.0.as_mut() {
            r.gamma = s.gamma as f32;
            r.improved_transparency = s.improved_transparency;
            r.set_present_mode(vsync, s.sunrise.present_mode);
            r.animated_textures = s.sunrise.animated_textures;
            r.screenshot_quality = s.sunrise.screenshot_quality;
            r.set_mipmap_levels(s.mipmap_levels.max(0) as u32);
            r.set_texture_filtering(
                s.file.int("textureFiltering"),
                s.file.int("maxAnisotropyBit"),
            );
            // Dynamic Resolution turned off starts over at the floor.
            if !s.sunrise.dynamic_resolution {
                self.client.dynamic_resolution.reset();
            }
            r.set_world_post(
                scale,
                s.sunrise.fxaa,
                s.sunrise.taa,
                s.sunrise.upscaling.ratio(),
                s.sunrise.upscaling_sharpness as f32 / 100.0,
            );
            // Starling: never on Android, where turning it on crashed phones (promised 23/11).
            r.set_frame_generation(
                !cfg!(target_os = "android")
                    && s.sunrise.frame_generation != sunrise_client::graphics::FrameGeneration::Off,
            );
            r.set_hdr_lighting(s.sunrise.hdr_lighting);
            // Where it is offered (`Renderer::gpu_culling_offer`); unchanged, it does nothing.
            // Auto has it on while its measurements say so (`GpuCullingAuto`), and starts over
            // when the choice is another one.
            let gpu_culling = match s.sunrise.gpu_culling {
                sunrise_client::graphics::GpuCullingMode::Off => false,
                sunrise_client::graphics::GpuCullingMode::On => true,
                sunrise_client::graphics::GpuCullingMode::Auto => self.client.gpu_culling_auto.on(),
            };
            if s.sunrise.gpu_culling != sunrise_client::graphics::GpuCullingMode::Auto {
                self.client.gpu_culling_auto.reset();
            }
            let _ = r.set_gpu_culling(gpu_culling);
            r.update_output(
                &s.sunrise,
                &sunrise_gameplay_common::game::options_path()
                    .with_file_name(sunrise_client::graphics::HDR_MARKER),
            );
        }
        let mut volumes = s.volumes.map(|gain| gain as f32);
        volumes[0] = 1.0;
        sunrise_client::settings::set_source_volumes(volumes);
        super::narrator::sync(s);
        let chat = s.chat_options();
        let rescale = {
            let o = &self.client.chat_ui.chat.options;
            o.width != chat.width || o.scale != chat.scale || o.line_spacing != chat.line_spacing
        };
        self.client.chat_ui.chat.options = chat;
        if rescale {
            self.client.chat_ui.chat.rescale(&self.client.gui.atlas);
        }
        let font = &mut self.client.gui.atlas.font;
        if font.uniform != s.force_unicode || font.japanese != s.japanese_glyphs {
            font.uniform = s.force_unicode;
            font.japanese = s.japanese_glyphs;
            font.reset_cache();
            self.client.chat_ui.chat.rescale(&self.client.gui.atlas);
        }
        if self.client.gui_safe_area.is_some()
            && self.gui_frame().geometry() != self.client.resize_gui_geometry
        {
            self.refresh_window_cursor();
        }
        self.notify_window_resize(lp);
        // GUI-scale changes rebuild mounted children before the next input.
        self.refresh_screen_widgets(lp);
    }
    pub(in crate::game::client_side) fn resize_state_of(
        &self,
        size: winit::dpi::PhysicalSize<u32>,
    ) -> ResizeState {
        let viewport = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([size.width, size.height], |r| {
                [r.config.width, r.config.height]
            });
        ResizeState {
            size,
            gui_size: self.gui_frame_for(viewport).gui.size,
        }
    }
    /// Fires `window_resize` once when the physical or GUI-scaled dimensions change.
    pub fn notify_window_resize(&mut self, lp: &mut crate::game::ClientTurn) {
        // The size `ClientOptionsClientHost::window_size` reads, so the two agree.
        let Some([width, height]) = self.window_size() else {
            return;
        };
        let now = self.resize_state_of(winit::dpi::PhysicalSize::new(width, height));
        let geometry = self.gui_frame().geometry();
        let old_geometry = std::mem::replace(&mut self.client.resize_gui_geometry, geometry);
        if now.differs_from(&mut self.client.resize_state) || geometry != old_geometry {
            self.native_window_resize(
                lp,
                now.size.width,
                now.size.height,
                now.gui_size[0],
                now.gui_size[1],
            );
            self.refresh_screen_widgets(lp);
        }
    }
    /// `Window.updateFullscreenState`: a fullscreen change made by the window
    /// system is adopted by the option (`Minecraft.fullscreenStateChanged`).
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn observe_fullscreen(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        // HDR calibration's own fullscreen is not the player's option: it
        // goes back to what it was when the calibration ends.
        if self.client.chat_ui.options.calibration_window.is_some() {
            return;
        }
        let Some(w) = &self.client.window.0 else {
            return;
        };
        if let Some(now) = self.client.fullscreen.observe(w.fullscreen().is_some())
            && self.client.settings.fullscreen != now
        {
            self.client.settings.fullscreen = now;
            self.client
                .settings
                .save(&sunrise_gameplay_common::game::options_path());
            self.notify_window_resize(lp);
        }
    }
    /// F11 (key.fullscreen): Window.toggleFullScreen, remembered in options.txt.
    pub(in crate::game::client_side) fn toggle_fullscreen(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.client.settings.fullscreen = !self.client.settings.fullscreen;
        self.client
            .settings
            .save(&sunrise_gameplay_common::game::options_path());
        self.apply_ui_settings(lp);
    }
    /// Toggle the persisted Shaders-page pick, leaving reload to the normal selection path.
    pub(in crate::game::client_side) fn toggle_shader_pack(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let present = |key: &str| {
            sunrise_client::shader_pack_list::resolve(&Self::shader_packs_dir(), key)
                .1
                .exists()
        };
        let plan = plan_shader_toggle(
            &self.client.settings.sunrise.shader_pack,
            &self.client.settings.extras.last_shader_pack,
            dev_pack().is_some(),
            present,
            |key| !active_pack(key, &self.client.settings.mods).is_empty(),
        );
        match plan {
            TogglePlan::Noop => {}
            TogglePlan::Hint => {
                self.client_system_message(lp, Text::tr("sunrise.shaders.noPack", &[]));
            }
            TogglePlan::HintClearLast => {
                self.client.settings.extras.last_shader_pack.clear();
                self.client
                    .settings
                    .save(&sunrise_gameplay_common::game::options_path());
                self.client_system_message(lp, Text::tr("sunrise.shaders.noPack", &[]));
            }
            TogglePlan::HintModOff(name) => {
                self.client_system_message(lp, Text::tr("sunrise.shaders.modOff", &[&name]));
            }
            TogglePlan::Off(name) => {
                self.client.settings.set_shader_pick("");
                self.client
                    .native_shaders
                    .translation
                    .pick_changed(self.client.renderer.0.as_deref_mut());
                self.client
                    .settings
                    .save(&sunrise_gameplay_common::game::options_path());
                self.client_system_message(lp, Text::tr("sunrise.shaders.suspended", &[&name]));
            }
            TogglePlan::On(name) => {
                self.client.settings.set_shader_pick(&name);
                self.client
                    .native_shaders
                    .translation
                    .pick_changed(self.client.renderer.0.as_deref_mut());
                self.client
                    .settings
                    .save(&sunrise_gameplay_common::game::options_path());
                self.client_system_message(lp, Text::tr("sunrise.shaders.resumed", &[&name]));
            }
        }
    }
    /// `FramerateLimitTracker.getFramerateLimit` plus the mod override, where zero skips this render.
    pub(in crate::game) fn framerate_limit(&self, lp: &crate::game::ClientTurn) -> i32 {
        self.framerate_limit_and_cap(lp).0
    }
    /// [`Self::framerate_limit`], and the Sunrise setting that lowered it below what vanilla's
    /// own limiter asks, if one did (#7242): battery mode, or a mod's framerate hook. Vanilla's
    /// throttles (a menu without a world, an idle player, a minimized window) name nothing, as in
    /// vanilla's overlay.
    pub(in crate::game) fn framerate_limit_and_cap(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> (i32, Option<FrameCap>) {
        let context = FrameContext {
            inactivity: if self.client.settings.inactivity_fps_limit == "minimized" {
                InactivityFpsLimit::Minimized
            } else {
                InactivityFpsLimit::Afk
            },
            iconified: self
                .client
                .window
                .0
                .as_ref()
                .is_some_and(|w| w.is_minimized().unwrap_or(false)),
            focused: self.client.focused,
            // Window.isExclusiveFullscreen.
            exclusive_fullscreen: self
                .client
                .window
                .0
                .as_ref()
                .is_some_and(|w| matches!(w.fullscreen(), Some(Fullscreen::Exclusive(_)))),
            now_ms: self.client.started.elapsed().as_millis() as i64,
            latest_input_ms: self
                .client
                .last_input
                .duration_since(self.client.started)
                .as_millis() as i64,
            has_level: self.client.title.0.is_none(),
            has_screen: self.client.title.0.is_some()
                || self.client.screen != super::Screen::Playing,
            has_overlay: false,
        };
        // Starling: a phone's menu over the world draws at most 60 frames a second, as vanilla's own
        // menu limit does (`menu_frame_cap`). No `cfg` here: dynamic_fps_for_rust hooks this
        // function, and horizon-mixins refuses a target body with one.
        let vanilla = menu_frame_cap(
            framerate_limit(self.client.settings.max_fps as i32, context),
            context.has_screen,
        );
        let limit = self.client.settings.sunrise.battery_limit(
            vanilla,
            self.client.title.0.is_none(),
            self.client.focused,
        );
        let mut hooked = limit;
        self.native_framerate_limit(
            lp,
            mod_focus(self.client.focused),
            context.iconified,
            self.client.title.0.is_none(),
            &mut hooked,
        );
        let hooked = if hooked >= 0 {
            hooked.min(UNLIMITED_FRAMERATE)
        } else {
            limit
        };
        (hooked, frame_cap(vanilla, limit, hooked))
    }
    /// `Minecraft.runTick`'s frame limiter: `FramerateLimiter.limitDisplayFPS`
    /// below 260 frames per second, sleeping then spin-waiting until the
    /// frame's slot ends (not in scripted frame-count runs).
    pub(in crate::game) fn limit_frame(&mut self, limit: i32) {
        if self.common.options.frames.is_some() {
            return;
        }
        let limit = if limit == 0 {
            SKIPPED_FRAME_RATE
        } else {
            limit
        };
        match self.client.settings.sunrise.pacing {
            sunrise_client::graphics::Pacing::Precise => sunrise_client::window::end_frame(
                &mut self.client.limiter,
                limit,
                &mut self.client.frame_clock,
            ),
            sunrise_client::graphics::Pacing::Efficient => {
                let mut clock = sunrise_client::window::SleepingClock(self.client.frame_clock);
                sunrise_client::window::end_frame_on_grid(
                    &mut self.client.limiter,
                    limit,
                    &mut clock,
                );
            }
        }
    }
}

fn code_switches_snapshot() -> Vec<bool> {
    mod_api::__private::installed_code_ids()
        .map(|id| mod_api::__private::mod_index(id).is_some_and(mod_api::__private::mod_index_on))
        .collect()
}

#[cfg(test)]
mod frame_cap_tests {
    use super::{FrameCap, frame_cap};

    /// The overlay names the Sunrise setting that lowered vanilla's limit (#7242): battery mode
    /// taking an unlimited 260 to 60, a mod lowering it further, and nothing for a limit vanilla's
    /// own limiter set, a mod that raised it, or battery mode that changed nothing.
    #[test]
    fn the_cap_names_the_sunrise_setting_that_lowered_the_limit() {
        assert_eq!(frame_cap(260, 60, 60), Some(FrameCap::Battery));
        assert_eq!(frame_cap(260, 60, 30), Some(FrameCap::Mod));
        assert_eq!(frame_cap(260, 260, 120), Some(FrameCap::Mod));
        assert_eq!(frame_cap(260, 260, 260), None);
        // Vanilla's own menu throttle, and battery mode with nothing to lower.
        assert_eq!(frame_cap(60, 60, 60), None);
        assert_eq!(frame_cap(30, 30, 30), None);
        // A mod that raises the limit caps nothing.
        assert_eq!(frame_cap(30, 30, 120), None);
    }
}

#[cfg(test)]
mod menu_frame_cap_tests {
    use super::menu_frame_cap;

    /// A phone's menu over the world draws at most 60 FPS; the world itself, and a computer's
    /// menu, keep the limit.
    #[test]
    fn a_menu_caps_the_frame_rate_on_a_phone_only() {
        let capped = if cfg!(target_os = "android") { 60 } else { 300 };
        assert_eq!(menu_frame_cap(300, true), capped);
        assert_eq!(menu_frame_cap(300, false), 300);
        assert_eq!(menu_frame_cap(30, true), 30);
    }
}
