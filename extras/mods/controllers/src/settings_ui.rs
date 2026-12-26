//! Controller Settings screen (`ModScreen("sunrise_controllers")`) + Controls-page entry point.
//!
//! Covers all 4 sub-views on top of `ScreenWidgets` + `GuiCanvas`, rebuilt live in place:
//! - `Main`: 2-column settings-shell layout — left sidebar (Search, General / Bindings / Device
//!   tabs, Undo, Done) and right pane (`Editing: <player>`, scrollable rows, bottom description
//!   strip), with A-to-edit sliders, Left/Right choice stepping, live binding capture, and
//!   cross-tab search by label and description.
//! - `Radial`: Radial Menu Pages editor — left sidebar (page tabs, Undo, Done) and right pane
//!   (8 directional slots with Left/Right stepping & picker, Rename, New Page, Delete Page,
//!   Reset All Pages, Opener bind row, and bottom description strip).
//! - `RadialPick`: Picker for `(page, slot)` listing Empty + every `RadialAction`, opening
//!   scrolled to and focused on `<Name>: Current`.
//! - `RadialRename`: Page rename view with `Done`, `Cancel`, and an initially focused `TextField`.
//!
//! Also mounts `"Controller Settings..."` on vanilla's Options -> Controls page in
//! `screen_init_post` when this mod is active, and serves `Options > Mods > Config`.
use crate::canvas_kit::{self, palette};
use crate::gamepad::{
    self, Button, Device, GlyphOf, GlyphStyle, GuideDetail, Lightbar, MenuJob, PadSettings,
    RadialMode, RadialStick, Rect, TextKeyboard, TriggerIntensity,
};
use crate::pad_glyph::{self, Glyph, Glyphs};
use crate::radial::{self, Pages, RadialAction, SLOTS, Slot};
use crate::radial_overlay::{page_label, slot_caption};
use crate::{MOD_ID, SHARED};
use mod_api::client::widgets::{
    Button as ApiButton, ScreenWidgetId, ScreenWidgets, TextField, WidgetTooltip,
};
use mod_api::text::TextContent;
use mod_api::{ClientHost, GuiCanvas, Text};
use std::path::PathBuf;

/// Sub-tabs of the main Controller Settings screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    General,
    Bindings,
    Device,
}

impl Tab {
    pub(crate) const ALL: [Tab; 3] = [Tab::General, Tab::Bindings, Tab::Device];
    pub(crate) fn label_key(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Bindings => "Bindings",
            Tab::Device => "Device",
        }
    }
    pub(crate) fn about_key(self) -> &'static str {
        match self {
            Tab::General => "How the sticks turn and move you, and how menus repeat and scroll.",
            Tab::Bindings => "Which button does what. Each player has their own.",
            Tab::Device => "The controller the game sees, its button glyphs and its feedback.",
        }
    }
}

/// Which view inside `ModScreen("sunrise_controllers")` is currently showing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Main,
    Radial,
    RadialPick {
        page: usize,
        slot: usize,
    },
    RadialRename {
        page: usize,
        draft: String,
    },
}

/// Logical identity of a mounted widget so live rebuilds preserve focus accurately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusKey {
    Search,
    MainTab(Tab),
    Opt(PadOpt),
    OpenRadial,
    Bind(&'static str),
    BindReset(&'static str),
    ResetAllBinds,
    MainUndo,
    MainDone,
    RadialPageTab(usize),
    RadialSlot(usize),
    RadialRename,
    RadialNewPage,
    RadialDelete,
    RadialReset,
    RadialOpener,
    RadialUndo,
    RadialDone,
    RadialPickChoice(usize),
    RadialPickCancel,
    RadialRenameField,
    RadialRenameDone,
    RadialRenameCancel,
}

/// All 23 controller options exposed on the General & Device tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PadOpt {
    Enabled,
    PlayInBackground,
    LookSensitivity,
    InvertX,
    InvertY,
    LookDeadzone,
    ToggleSneak,
    MoveDeadzone,
    GameplayGuide,
    CraftOnServers,
    TriggerThreshold,
    RadialMode,
    RadialStick,
    PointerSpeed,
    ScrollSpeed,
    RepeatDelay,
    RepeatInterval,
    Keyboard,
    Glyphs,
    NintendoButtons,
    Vibration,
    AdaptiveTriggers,
    Lightbar,
}

impl PadOpt {
    pub(crate) fn caption_key(self) -> &'static str {
        match self {
            PadOpt::Enabled => "sunrise.options.controller",
            PadOpt::Vibration => "sunrise.options.vibration",
            PadOpt::PlayInBackground => "sunrise.options.play_in_background",
            PadOpt::AdaptiveTriggers => "sunrise.options.adaptive_triggers",
            PadOpt::Lightbar => "sunrise.options.lightbar",
            PadOpt::LookSensitivity => "sunrise.options.look_sensitivity",
            PadOpt::PointerSpeed => "sunrise.options.pointer_speed",
            PadOpt::ScrollSpeed => "sunrise.options.scroll_speed",
            PadOpt::RepeatDelay => "sunrise.options.repeat_delay",
            PadOpt::RepeatInterval => "sunrise.options.repeat_interval",
            PadOpt::InvertX => "sunrise.options.invert_x",
            PadOpt::InvertY => "sunrise.options.invert_y",
            PadOpt::CraftOnServers => "sunrise.options.craft_on_servers",
            PadOpt::ToggleSneak => "sunrise.options.sneak_button",
            PadOpt::MoveDeadzone => "sunrise.options.move_deadzone",
            PadOpt::LookDeadzone => "sunrise.options.look_deadzone",
            PadOpt::TriggerThreshold => "sunrise.options.trigger_threshold",
            PadOpt::Glyphs => "sunrise.options.button_glyphs",
            PadOpt::NintendoButtons => "sunrise.options.nintendo_buttons",
            PadOpt::Keyboard => "sunrise.options.on_screen_keyboard",
            PadOpt::GameplayGuide => "sunrise.options.gameplay_guide",
            PadOpt::RadialMode => "sunrise.options.radial_mode",
            PadOpt::RadialStick => "sunrise.options.radial_stick",
        }
    }

    pub(crate) fn about_key(self) -> &'static str {
        match self {
            PadOpt::Enabled => "Off, the game ignores every controller for this player.",
            PadOpt::PlayInBackground => {
                "The controller keeps playing while this window isn't focused, and losing focus won't pause."
            }
            PadOpt::LookSensitivity => "How fast the right stick turns the view.",
            PadOpt::InvertX => "Turn the view the other way, left and right.",
            PadOpt::InvertY => "Turn the view the other way, up and down.",
            PadOpt::LookDeadzone => {
                "How far the right stick moves before the view turns. Raise it if the view drifts."
            }
            PadOpt::ToggleSneak => {
                "Hold the button to sneak, or press it once to start and again to stop."
            }
            PadOpt::MoveDeadzone => {
                "How far the left stick moves before you walk. Raise it if you drift."
            }
            PadOpt::GameplayGuide => {
                "Show the buttons for what you can do, while you play with a controller."
            }
            PadOpt::CraftOnServers => {
                "Lets LT + A craft on servers other than your own worlds. Some servers count it as a macro."
            }
            PadOpt::TriggerThreshold => "How far a trigger is pulled before it counts as pressed.",
            PadOpt::RadialMode => "sunrise.options.radial_mode.about",
            PadOpt::RadialStick => "sunrise.options.radial_stick.about",
            PadOpt::PointerSpeed => "How fast the stick moves the crosshair in inventories.",
            PadOpt::ScrollSpeed => "How fast the right stick scrolls a list.",
            PadOpt::RepeatDelay => "How long a held direction waits before it repeats.",
            PadOpt::RepeatInterval => "How long a held direction takes between repeats.",
            PadOpt::Keyboard => "Which on-screen keyboard opens when a text field is pressed.",
            PadOpt::Glyphs => "Follow the controller, or always show one family's buttons.",
            PadOpt::NintendoButtons => {
                "Whether a Nintendo controller's A and B work by where they sit or by their letters."
            }
            PadOpt::Vibration => "Rumble when something happens to you.",
            PadOpt::AdaptiveTriggers => "A DualSense's triggers push back on bows and tools.",
            PadOpt::Lightbar => "What a DualSense's light shows, over USB or Bluetooth.",
        }
    }

    /// Choice rows stepped in place by Left/Right arrows without leaving the row.
    pub(crate) fn is_choice(self) -> bool {
        matches!(
            self,
            PadOpt::ToggleSneak
                | PadOpt::GameplayGuide
                | PadOpt::RadialMode
                | PadOpt::RadialStick
                | PadOpt::Keyboard
                | PadOpt::Glyphs
                | PadOpt::NintendoButtons
                | PadOpt::AdaptiveTriggers
                | PadOpt::Lightbar
        )
    }

    pub(crate) fn is_slider(self, s: &PadSettings) -> bool {
        self.slider_fraction(s).is_some()
    }

    pub(crate) fn slider_fraction(self, s: &PadSettings) -> Option<f64> {
        let unit = |v: f32, lo: f32, hi: f32| {
            ((f64::from(v) - f64::from(lo)) / f64::from(hi - lo)).clamp(0.0, 1.0)
        };
        Some(match self {
            PadOpt::LookSensitivity => f64::from(s.look_sensitivity).clamp(0.0, 1.0),
            PadOpt::PointerSpeed => unit(s.pointer_speed, 0.25, 3.0),
            PadOpt::ScrollSpeed => unit(s.scroll_speed, 1.0, 36.0),
            PadOpt::RepeatDelay => unit(s.repeat_delay, 0.1, 1.0),
            PadOpt::RepeatInterval => unit(s.repeat_interval, 0.03, 0.3),
            PadOpt::MoveDeadzone => unit(s.move_deadzone, 0.0, 0.5),
            PadOpt::LookDeadzone => unit(s.look_deadzone, 0.0, 0.5),
            PadOpt::TriggerThreshold => unit(s.trigger_threshold, 0.1, 0.9),
            _ => return None,
        })
    }

    pub(crate) fn set_slider(self, s: &mut PadSettings, frac: f64) {
        let t = frac.clamp(0.0, 1.0) as f32;
        match self {
            PadOpt::LookSensitivity => s.look_sensitivity = t,
            PadOpt::PointerSpeed => s.pointer_speed = 0.25 + t * (3.0 - 0.25),
            PadOpt::ScrollSpeed => s.scroll_speed = 1.0 + t * (36.0 - 1.0),
            PadOpt::RepeatDelay => s.repeat_delay = 0.1 + t * (1.0 - 0.1),
            PadOpt::RepeatInterval => s.repeat_interval = 0.03 + t * (0.3 - 0.03),
            PadOpt::MoveDeadzone => s.move_deadzone = (t * 50.0).round() / 100.0,
            PadOpt::LookDeadzone => s.look_deadzone = (t * 50.0).round() / 100.0,
            PadOpt::TriggerThreshold => s.trigger_threshold = 0.1 + (t * 80.0).round() / 100.0,
            _ => {}
        }
    }

    pub(crate) fn step(self, s: &mut PadSettings, back: bool) {
        if let Some(frac) = self.slider_fraction(s) {
            let delta = if back { -0.05 } else { 0.05 };
            self.set_slider(s, frac + delta);
            return;
        }
        let dir = if back { -1isize } else { 1isize };
        match self {
            PadOpt::Enabled => s.enabled = !s.enabled,
            PadOpt::PlayInBackground => s.play_in_background = !s.play_in_background,
            PadOpt::InvertX => s.invert_x = !s.invert_x,
            PadOpt::InvertY => s.invert_y = !s.invert_y,
            PadOpt::ToggleSneak => s.toggle_sneak = !s.toggle_sneak,
            PadOpt::CraftOnServers => s.craft_on_servers = !s.craft_on_servers,
            PadOpt::NintendoButtons => s.nintendo_letters = !s.nintendo_letters,
            PadOpt::Vibration => s.vibration = !s.vibration,
            PadOpt::AdaptiveTriggers => {
                let all = TriggerIntensity::ALL;
                let i = all
                    .iter()
                    .position(|x| *x == s.adaptive_triggers)
                    .unwrap_or(0) as isize;
                s.adaptive_triggers = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::GameplayGuide => {
                let all = GuideDetail::ALL;
                let i = all.iter().position(|x| *x == s.guide_detail).unwrap_or(0) as isize;
                s.guide_detail = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::Glyphs => {
                let all = GlyphStyle::ALL;
                let i = all.iter().position(|x| *x == s.glyphs).unwrap_or(0) as isize;
                s.glyphs = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::Keyboard => {
                let all = TextKeyboard::ALL;
                let i = all.iter().position(|x| *x == s.keyboard).unwrap_or(0) as isize;
                s.keyboard = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::Lightbar => {
                let all = Lightbar::ALL;
                let i = all.iter().position(|x| *x == s.lightbar).unwrap_or(0) as isize;
                s.lightbar = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::RadialMode => {
                let all = RadialMode::ALL;
                let i = all.iter().position(|x| *x == s.radial_mode).unwrap_or(0) as isize;
                s.radial_mode = all[(i + dir).rem_euclid(all.len() as isize) as usize];
            }
            PadOpt::RadialStick => {
                let all = RadialStick::ALL;
                let i = all.iter().position(|x| *x == s.radial_stick).unwrap_or(0) as isize;
                let next = all[(i + dir).rem_euclid(all.len() as isize) as usize];
                s.set_radial_stick(next);
            }
            _ => {}
        }
    }

    pub(crate) fn value_text(self, host: &dyn ClientHost, s: &PadSettings) -> String {
        let on_off = |b: bool| {
            canvas_kit::tr_or(
                host,
                if b { "options.on" } else { "options.off" },
                if b { "ON" } else { "OFF" },
            )
        };
        match self {
            PadOpt::Enabled => on_off(s.enabled),
            PadOpt::PlayInBackground => on_off(s.play_in_background),
            PadOpt::InvertX => on_off(s.invert_x),
            PadOpt::InvertY => on_off(s.invert_y),
            PadOpt::CraftOnServers => on_off(s.craft_on_servers),
            PadOpt::Vibration => on_off(s.vibration),
            PadOpt::AdaptiveTriggers => canvas_kit::tr(host, s.adaptive_triggers.caption()),
            PadOpt::ToggleSneak => canvas_kit::tr_or(
                host,
                if s.toggle_sneak {
                    "options.key.toggle"
                } else {
                    "options.key.hold"
                },
                if s.toggle_sneak { "Toggle" } else { "Hold" },
            ),
            PadOpt::LookSensitivity => format!("{}%", (200.0 * s.look_sensitivity).round() as i32),
            PadOpt::PointerSpeed => format!("{}%", (100.0 * s.pointer_speed).round() as i32),
            PadOpt::ScrollSpeed => format!("{}%", (100.0 * s.scroll_speed / 12.0).round() as i32),
            PadOpt::RepeatDelay => format!("{} ms", (1000.0 * s.repeat_delay).round() as i32),
            PadOpt::RepeatInterval => format!("{} ms", (1000.0 * s.repeat_interval).round() as i32),
            PadOpt::MoveDeadzone => format!("{}%", (100.0 * s.move_deadzone).round() as i32),
            PadOpt::LookDeadzone => format!("{}%", (100.0 * s.look_deadzone).round() as i32),
            PadOpt::TriggerThreshold => {
                format!("{}%", (100.0 * s.trigger_threshold).round() as i32)
            }
            PadOpt::GameplayGuide => canvas_kit::tr(host, s.guide_detail.caption()),
            PadOpt::Glyphs => canvas_kit::tr(host, s.glyphs.caption()),
            PadOpt::NintendoButtons => canvas_kit::tr(
                host,
                if s.nintendo_letters {
                    "sunrise.options.nintendo_buttons.letter"
                } else {
                    "sunrise.options.nintendo_buttons.position"
                },
            ),
            PadOpt::Keyboard => canvas_kit::tr(host, s.keyboard.caption()),
            PadOpt::Lightbar => canvas_kit::tr(host, s.lightbar.caption()),
            PadOpt::RadialMode => canvas_kit::tr(host, s.radial_mode.caption()),
            PadOpt::RadialStick => canvas_kit::tr(host, s.radial_stick.caption()),
        }
    }

    pub(crate) fn label(self, host: &dyn ClientHost, s: &PadSettings) -> String {
        let name = canvas_kit::tr(host, self.caption_key());
        let val = self.value_text(host, s);
        format!("{name}: {val}")
    }

    /// Starling: whether the page shows it here. A phone has no use for a DualSense's own output
    /// (its pads rumble through Android, hardware/starling.rs), Steam's keyboard, or playing in
    /// the background, where Android stops the game; Starling's controller page hid them too.
    pub(crate) fn on_this_platform(self) -> bool {
        Self::on_a_phone(self) || !cfg!(target_os = "android")
    }

    fn on_a_phone(self) -> bool {
        !matches!(
            self,
            PadOpt::PlayInBackground
                | PadOpt::Keyboard
                | PadOpt::AdaptiveTriggers
                | PadOpt::Lightbar
        )
    }
}

const GENERAL_OPTS: &[PadOpt] = &[
    PadOpt::Enabled,
    PadOpt::PlayInBackground,
    PadOpt::LookSensitivity,
    PadOpt::InvertX,
    PadOpt::InvertY,
    PadOpt::LookDeadzone,
    PadOpt::ToggleSneak,
    PadOpt::MoveDeadzone,
    PadOpt::GameplayGuide,
    PadOpt::CraftOnServers,
    PadOpt::TriggerThreshold,
    PadOpt::RadialMode,
    PadOpt::RadialStick,
    PadOpt::PointerSpeed,
    PadOpt::ScrollSpeed,
    PadOpt::RepeatDelay,
    PadOpt::RepeatInterval,
    PadOpt::Keyboard,
];

const DEVICE_OPTS: &[PadOpt] = &[
    PadOpt::Glyphs,
    PadOpt::NintendoButtons,
    PadOpt::Vibration,
    PadOpt::AdaptiveTriggers,
    PadOpt::Lightbar,
];

fn step_radial_slot(current: &Slot, back: bool) -> Slot {
    let mut choices: Vec<Slot> = Vec::with_capacity(1 + RadialAction::ALL.len());
    choices.push(Slot::Empty);
    choices.extend(RadialAction::ALL.into_iter().map(Slot::Action));
    let idx = choices.iter().position(|s| s == current).unwrap_or(0) as isize;
    let dir = if back { -1 } else { 1 };
    choices[(idx + dir).rem_euclid(choices.len() as isize) as usize].clone()
}

/// Persistent UI state for `ModScreen("sunrise_controllers")`.
#[derive(Default)]
pub(crate) struct SettingsUi {
    pub(crate) view: View,
    pub(crate) tab: Tab,
    pub(crate) radial_page: usize,
    pub(crate) scroll: usize,
    pub(crate) search: String,
    /// Action currently waiting for a gamepad button press (Main Bindings or Radial Opener).
    pub(crate) waiting_bind: Option<&'static str>,
    /// Slider currently held in A-to-edit mode (Left/Right steps only while held).
    pub(crate) editing_slider: Option<PadOpt>,
    /// Snapshot of settings when Main opened, for Undo.
    pub(crate) undo_main: Option<PadSettings>,
    /// Snapshot of radial pages + opener when Radial opened, for Undo.
    pub(crate) undo_radial: Option<(Pages, Option<Button>)>,
    /// Need to rebuild mounted widgets live on this screen.
    pub(crate) needs_rebuild: bool,
    /// Keep the Search `TextField` widget mounted and focused during live rebuild.
    pub(crate) rebuild_keep_search: bool,
    /// Logical widget to focus after the next rebuild.
    pub(crate) pending_focus: Option<FocusKey>,
    /// Last screen rectangle observed during `screen_init_post`.
    pub(crate) last_rect: Option<Rect>,
    /// Mounted Search `TextField` ID (preserved across search keystrokes).
    pub(crate) search_field_id: Option<ScreenWidgetId>,
    /// Mounted bottom description strip widget ID (updated live on focus change).
    pub(crate) desc_widget_id: Option<ScreenWidgetId>,
    /// Last description text applied to `desc_widget_id`.
    pub(crate) last_desc_text: String,
    /// Active slider drag `(opt, button_rect)`.
    pub(crate) dragging: Option<(PadOpt, Rect)>,
    /// Slider rects currently drawn on screen, for click/drag hit-testing & overlay fill.
    pub(crate) slider_rects: Vec<(PadOpt, Rect)>,
    /// Binding button rects currently drawn on screen, for glyph overlay in `screen_render_post`.
    pub(crate) bind_rects: Vec<(&'static str, Rect)>,
    /// Mounted focusable widget rects mapped to their logical `FocusKey`.
    pub(crate) widget_keys: Vec<(FocusKey, Rect)>,
    /// Full list of rows in the current scrollable view `(key, active)`.
    pub(crate) list_rows: Vec<(Option<FocusKey>, bool)>,
    /// Visible rows currently mounted `(key, rect, full_index)`.
    pub(crate) visible_row_keys: Vec<(FocusKey, Rect, usize)>,
    /// Total rows in the current scrollable view (for clamping scroll).
    pub(crate) total_rows: usize,
    pub(crate) visible_rows: usize,
}

/// Whether Controller Settings currently has a slider held in A-to-edit mode.
pub(crate) fn is_holding_slider() -> bool {
    SHARED
        .lock()
        .ok()
        .is_some_and(|sh| sh.ui.editing_slider.is_some())
}

/// Release A-to-edit slider hold if active; returns `true` if one was held.
pub(crate) fn release_slider_edit() -> bool {
    SHARED
        .lock()
        .ok()
        .is_some_and(|mut sh| sh.ui.editing_slider.take().is_some())
}

/// Open `ModScreen("sunrise_controllers")` if not open, or rebuild it live in place if already open.
/// Caller MUST NOT hold `SHARED`.
pub(crate) fn open_or_rebuild(host: &mut dyn ClientHost) {
    if host.mod_screen() == Some(MOD_ID) {
        rebuild_live(host, false);
    } else {
        let _ = host.mod_screen_open(MOD_ID);
    }
}

/// Rebuild `ModScreen("sunrise_controllers")` live if `needs_rebuild` is set.
/// Caller MUST NOT hold `SHARED`.
pub(crate) fn rebuild_if_needed(host: &mut dyn ClientHost) {
    if host.mod_screen() != Some(MOD_ID) {
        return;
    }
    let (needed, keep_search) = {
        let Ok(sh) = SHARED.lock() else {
            return;
        };
        (sh.ui.needs_rebuild, sh.ui.rebuild_keep_search)
    };
    if needed {
        rebuild_live(host, keep_search);
    }
}

/// Update the bottom description strip in place when focus moves across widgets on our mod screen.
/// Caller MUST NOT hold `SHARED`.
pub(crate) fn sync_description_live(host: &mut dyn ClientHost) {
    if host.mod_screen() != Some(MOD_ID) {
        return;
    }
    let focus_rect = host.screen_focus().map(|f| f.rect);
    let update = {
        let Ok(mut sh) = SHARED.lock() else {
            return;
        };
        let Some(desc_id) = sh.ui.desc_widget_id else {
            return;
        };
        let glyphs = sh.glyphs();
        let text = sh.ui.describe_focus(host, &sh.settings, glyphs, focus_rect);
        if text != sh.ui.last_desc_text {
            sh.ui.last_desc_text = text.clone();
            Some((desc_id, text))
        } else {
            None
        }
    };
    if let Some((desc_id, text)) = update
        && let Some(widgets) = host.screen_widgets()
    {
        let _ = widgets.set_message(desc_id, Text::literal(text));
    }
}

/// Rebuild all widgets on the currently open `ModScreen("sunrise_controllers")` in place.
/// Caller MUST NOT hold `SHARED`.
pub(crate) fn rebuild_live(host: &mut dyn ClientHost, preserve_search: bool) {
    if host.mod_screen() != Some(MOD_ID) {
        return;
    }
    let (plan, existing_search_id) = {
        let Ok(mut sh) = SHARED.lock() else {
            return;
        };
        let screen_rect = sh.ui.last_rect.unwrap_or_else(|| {
            if let (Some([w, h]), Some(scale)) = (host.window_size(), host.gui_scale()) {
                let s = scale.max(1) as f32;
                [0.0, 0.0, (w as f32 / s).ceil(), (h as f32 / s).ceil()]
            } else {
                [0.0, 0.0, 427.0, 240.0]
            }
        });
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
        let search_id = sh.ui.search_field_id;
        let plan = sh.ui.plan_mod_screen(
            host,
            screen_rect,
            &settings,
            device.as_ref(),
            detected,
            glyphs,
        );
        (plan, search_id)
    };
    let Some(widgets) = host.screen_widgets() else {
        return;
    };
    let mounted = apply_plan(widgets, plan, preserve_search, existing_search_id);
    if let Ok(mut sh) = SHARED.lock() {
        sh.ui.search_field_id = mounted.search_id;
        sh.ui.desc_widget_id = mounted.desc_id;
    }
}

enum PlannedKind {
    Button(ApiButton),
    TextField(TextField),
}

struct PlannedWidget {
    key: Option<FocusKey>,
    is_search: bool,
    is_desc: bool,
    kind: PlannedKind,
}

struct ScreenPlan {
    widgets: Vec<PlannedWidget>,
    focus_key: Option<FocusKey>,
}

struct AppliedIds {
    search_id: Option<ScreenWidgetId>,
    desc_id: Option<ScreenWidgetId>,
}

fn apply_plan(
    widgets: &mut dyn ScreenWidgets,
    plan: ScreenPlan,
    preserve_search: bool,
    existing_search_id: Option<ScreenWidgetId>,
) -> AppliedIds {
    let keep_search = preserve_search
        && existing_search_id.is_some_and(|sid| widgets.children().iter().any(|c| c.id == sid));
    if keep_search {
        let sid = existing_search_id.expect("checked");
        let to_remove: Vec<ScreenWidgetId> = widgets
            .children()
            .iter()
            .map(|c| c.id)
            .filter(|id| *id != sid)
            .collect();
        for id in to_remove {
            let _ = widgets.remove(id);
        }
    } else {
        widgets.clear();
    }

    let mut search_id = if keep_search {
        existing_search_id
    } else {
        None
    };
    let mut desc_id = None;
    let mut focus_id = None;

    for item in plan.widgets {
        if item.is_search && keep_search {
            continue;
        }
        let id = match item.kind {
            PlannedKind::Button(btn) => widgets.add_button(btn),
            PlannedKind::TextField(tf) => widgets.add_text_field(tf),
        };
        if item.is_search {
            search_id = Some(id);
        }
        if item.is_desc {
            desc_id = Some(id);
        }
        if !keep_search && item.key.is_some() && item.key == plan.focus_key {
            focus_id = Some(id);
        }
    }

    if let Some(fid) = focus_id {
        let _ = widgets.set_initial_focus(fid);
    }

    AppliedIds { search_id, desc_id }
}

impl SettingsUi {
    /// Prepare Controller Settings state for opening on the requested view & tab.
    /// Caller MUST drop `SHARED` before calling `open_or_rebuild(host)`.
    pub(crate) fn prepare_open(&mut self, settings: &PadSettings, view: View, tab: Tab) {
        self.view = view;
        self.tab = tab;
        self.scroll = 0;
        self.waiting_bind = None;
        self.editing_slider = None;
        self.dragging = None;
        self.pending_focus = match self.view {
            View::Radial => Some(FocusKey::RadialSlot(0)),
            View::RadialRename { .. } => Some(FocusKey::RadialRenameField),
            _ => None,
        };
        self.needs_rebuild = true;
        self.rebuild_keep_search = false;
        if self.undo_main.is_none() {
            self.undo_main = Some(settings.clone());
        }
        if matches!(self.view, View::Radial) && self.undo_radial.is_none() {
            self.undo_radial = Some((settings.radial.clone(), settings.binding(gamepad::RADIAL)));
        }
    }

    pub(crate) fn on_close(&mut self, settings: &PadSettings, config_dir: Option<&PathBuf>) {
        if let Some(dir) = config_dir {
            settings.save(dir);
        }
        self.waiting_bind = None;
        self.editing_slider = None;
        self.dragging = None;
        self.undo_main = None;
        self.undo_radial = None;
        self.pending_focus = None;
        self.search_field_id = None;
        self.desc_widget_id = None;
        self.last_desc_text.clear();
        self.search.clear();
        self.scroll = 0;
        self.view = View::Main;
    }

    /// Switch Controller Settings tab (or Radial Editor page) via LB/RB.
    /// Caller MUST drop `SHARED` and call `rebuild_live(host, false)` when `true` is returned.
    pub(crate) fn step_tab(&mut self, settings: &PadSettings, next: bool) -> bool {
        self.editing_slider = None;
        match &self.view {
            View::Main => {
                let all = Tab::ALL;
                let cur = all.iter().position(|t| *t == self.tab).unwrap_or(0) as isize;
                let step = if next { 1 } else { -1 };
                self.tab = all[(cur + step).rem_euclid(all.len() as isize) as usize];
                self.scroll = 0;
                self.waiting_bind = None;
                self.pending_focus = Some(FocusKey::MainTab(self.tab));
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                true
            }
            View::Radial => {
                let count = settings.radial.len().max(1) as isize;
                let cur = self.radial_page.min(count as usize - 1) as isize;
                let step = if next { 1 } else { -1 };
                self.radial_page = (cur + step).rem_euclid(count) as usize;
                self.scroll = 0;
                self.waiting_bind = None;
                self.pending_focus = Some(FocusKey::RadialPageTab(self.radial_page));
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                true
            }
            _ => false,
        }
    }

    /// Whether a gamepad binding capture is currently active.
    pub(crate) fn is_capturing(&self) -> bool {
        self.waiting_bind.is_some()
    }

    /// Deliver a gamepad button press to an active binding capture.
    /// Returns `true` if the press was consumed by capture.
    pub(crate) fn capture_button(
        &mut self,
        settings: &mut PadSettings,
        config_dir: Option<&PathBuf>,
        button: Button,
    ) -> bool {
        let Some(action) = self.waiting_bind.take() else {
            return false;
        };
        if button != Button::Start && settings.can_bind(action, button) {
            settings.bind(action, Some(button));
            if let Some(dir) = config_dir {
                settings.save(dir);
            }
        }
        self.pending_focus = Some(
            if matches!(self.view, View::Radial) && action == gamepad::RADIAL {
                FocusKey::RadialOpener
            } else {
                FocusKey::Bind(action)
            },
        );
        self.needs_rebuild = true;
        self.rebuild_keep_search = false;
        true
    }

    /// Mount `"Controller Settings..."` on vanilla's Options -> Controls page.
    pub(crate) fn mount_controls_button(
        host: &dyn ClientHost,
        screen_rect: Rect,
        widgets: &mut dyn ScreenWidgets,
    ) {
        let keybinds_label = canvas_kit::tr_or(host, "controls.keybinds", "Key Binds...");
        let mouse_label = canvas_kit::tr_or(host, "options.mouse_settings", "Mouse Settings...");
        let done_label = canvas_kit::tr_or(host, "gui.done", "Done");
        let children = widgets.children().to_vec();
        let has_keybinds = children.iter().any(|c| {
            c.visible
                && c.message.as_ref().is_some_and(|m| {
                    matches!(&m.content, TextContent::Translatable { key, .. } if key == "controls.keybinds")
                        || host.text_string(m).trim() == keybinds_label.trim()
                })
        });
        let has_mouse = children.iter().any(|c| {
            c.visible
                && c.message.as_ref().is_some_and(|m| {
                    matches!(&m.content, TextContent::Translatable { key, .. } if key == "options.mouse_settings")
                        || host.text_string(m).trim() == mouse_label.trim()
                })
        });
        if !has_keybinds || !has_mouse {
            return;
        }
        let w = screen_rect[2];
        let h = screen_rect[3];
        let cx = (w / 2.0).floor();
        let footer_y = h - 27.0;
        let last_list_bottom = children
            .iter()
            .filter(|c| c.visible && c.rect[1] + c.rect[3] < footer_y - 4.0)
            .map(|c| c.rect[1] + c.rect[3])
            .fold(60.0_f32, f32::max);
        let btn_rect = if last_list_bottom + 25.0 <= h - 33.0 {
            [cx - 155.0, last_list_bottom + 5.0, 310.0, 20.0]
        } else {
            if let Some(done) = children.iter().find(|c| {
                c.visible
                    && c.rect[1] >= footer_y - 6.0
                    && c.message
                        .as_ref()
                        .is_some_and(|m| host.text_string(m).trim() == done_label.trim())
            }) {
                let _ = widgets.set_bounds(done.id, [cx - 154.0, footer_y, 150.0, 20.0]);
            }
            [cx + 4.0, footer_y, 150.0, 20.0]
        };
        let label = Text::translate("sunrise.pages.open.controller", vec![]);
        let tooltip =
            WidgetTooltip::new(Text::translate("sunrise.pages.controller.tooltip", vec![]));
        let btn = ApiButton::new(btn_rect, label, |_, host| {
            if let Ok(mut st) = SHARED.lock() {
                let snap = st.settings.clone();
                st.ui.prepare_open(&snap, View::Main, Tab::General);
            }
            let _ = host.mod_screen_open(MOD_ID);
        })
        .tooltip(tooltip);
        widgets.add_button(btn);
    }

    /// Mount all widgets for `ModScreen("sunrise_controllers")` during `screen_init_post`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn init_mod_screen(
        &mut self,
        host: &dyn ClientHost,
        screen_rect: Rect,
        settings: &PadSettings,
        device: Option<&Device>,
        detected: GlyphStyle,
        glyphs: Glyphs,
        widgets: &mut dyn ScreenWidgets,
    ) {
        let plan = self.plan_mod_screen(host, screen_rect, settings, device, detected, glyphs);
        let mounted = apply_plan(widgets, plan, false, None);
        self.search_field_id = mounted.search_id;
        self.desc_widget_id = mounted.desc_id;
    }

    fn describe_focus(
        &self,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
        focus_rect: Option<Rect>,
    ) -> String {
        if self.waiting_bind.is_some() {
            let start = Glyph::menu(MenuJob::Start, glyphs).label();
            return canvas_kit::tr_args(host, "Press the button for this. %s cancels.", &[start]);
        }
        let key = focus_rect.and_then(|r| {
            self.widget_keys
                .iter()
                .find(|(_, kr)| crate::menu::same_rect(*kr, r))
                .map(|(k, _)| *k)
        });
        match key {
            Some(FocusKey::Opt(opt)) => canvas_kit::tr(host, opt.about_key()),
            Some(FocusKey::OpenRadial) => canvas_kit::tr(
                host,
                "Named pages of eight actions, held open with a button.",
            ),
            Some(FocusKey::Bind(action) | FocusKey::BindReset(action)) => {
                if let Some(btn) = settings.binding(action) {
                    let shared: Vec<String> = gamepad::ACTIONS
                        .iter()
                        .filter(|(other, _)| {
                            *other != action && settings.binding(other) == Some(btn)
                        })
                        .map(|(other, _)| canvas_kit::tr(host, gamepad::action_caption(other)))
                        .collect();
                    if !shared.is_empty() {
                        let joined = shared.join(", ");
                        return canvas_kit::tr_args(host, "This button also does: %s", &[&joined]);
                    }
                    canvas_kit::tr(host, "Press this row, then the button that should do it.")
                } else {
                    canvas_kit::tr(
                        host,
                        "Not bound: press this row, then the button that should do it.",
                    )
                }
            }
            Some(FocusKey::ResetAllBinds) => {
                canvas_kit::tr(host, "Every action back on its default button.")
            }
            Some(FocusKey::MainTab(tab)) => canvas_kit::tr(host, tab.about_key()),
            Some(FocusKey::RadialSlot(_)) => canvas_kit::tr(host, "sunrise.radial.slot.about"),
            Some(FocusKey::RadialRename) => canvas_kit::tr(host, "sunrise.radial.rename.about"),
            Some(FocusKey::RadialNewPage) => canvas_kit::tr(host, "sunrise.radial.new_page.about"),
            Some(FocusKey::RadialDelete) => {
                if settings.radial.len() <= 1 {
                    canvas_kit::tr(host, "sunrise.radial.delete_page.last")
                } else {
                    canvas_kit::tr(host, "sunrise.radial.delete_page.about")
                }
            }
            Some(FocusKey::RadialReset) => {
                if settings.radial == Pages::default() {
                    canvas_kit::tr(host, "sunrise.radial.reset.default")
                } else {
                    canvas_kit::tr(host, "sunrise.radial.reset.about")
                }
            }
            Some(FocusKey::RadialOpener) => canvas_kit::tr(
                host,
                match settings.radial_stick {
                    RadialStick::Right => "sunrise.radial.opener.about",
                    RadialStick::Left => "sunrise.radial.opener.about.left",
                    RadialStick::Either => "sunrise.radial.opener.about.either",
                },
            ),
            _ => match self.view {
                View::Main => canvas_kit::tr(host, self.tab.about_key()),
                View::Radial => {
                    let count = settings.radial.len().to_string();
                    let cur = (self.radial_page + 1).to_string();
                    canvas_kit::tr_args(host, "sunrise.radial.page_of", &[&cur, &count])
                }
                View::RadialPick { .. } => canvas_kit::tr(host, "sunrise.radial.pick.about"),
                View::RadialRename { .. } => canvas_kit::tr(host, "sunrise.radial.rename.about"),
            },
        }
    }

    fn plan_mod_screen(
        &mut self,
        host: &dyn ClientHost,
        screen_rect: Rect,
        settings: &PadSettings,
        device: Option<&Device>,
        detected: GlyphStyle,
        glyphs: Glyphs,
    ) -> ScreenPlan {
        self.last_rect = Some(screen_rect);
        self.needs_rebuild = false;
        self.rebuild_keep_search = false;
        self.slider_rects.clear();
        self.bind_rects.clear();
        self.widget_keys.clear();
        self.list_rows.clear();
        self.visible_row_keys.clear();
        let w = screen_rect[2];
        let h = screen_rect[3];
        let cx = (w / 2.0).floor();
        if self.undo_main.is_none() {
            self.undo_main = Some(settings.clone());
        }

        let sidebar_w = 110.0_f32;
        let pane_w = (w - sidebar_w - 36.0).clamp(210.0, 270.0);
        let total_w = sidebar_w + 8.0 + pane_w;
        let sidebar_x = (cx - total_w / 2.0).floor().max(8.0);
        let pane_x = sidebar_x + sidebar_w + 8.0;
        let list_top = 42.0_f32;
        let desc_y = (h - 38.0).max(list_top + 44.0);
        let list_bottom = desc_y - 2.0;
        let row_h = 22.0_f32;
        let visible = ((list_bottom - list_top) / row_h).floor().max(1.0) as usize;
        self.visible_rows = visible;

        let mut planned: Vec<PlannedWidget> = Vec::new();
        let mut focus_key = self.pending_focus.take();

        match self.view.clone() {
            View::Main => {
                // Search field in left sidebar top (`tab_order_group(-1)` so Tab lands here first).
                let search_rect = [sidebar_x, 20.0, sidebar_w, 18.0];
                let search_field = TextField::new(search_rect, 64)
                    .value(self.search.clone())
                    .hint(Text::translate("Search options", vec![]))
                    .tab_order_group(-1)
                    .on_change(|val, _| {
                        if let Ok(mut st) = SHARED.lock()
                            && st.ui.search != val
                        {
                            st.ui.search = val.to_owned();
                            st.ui.scroll = 0;
                            st.ui.editing_slider = None;
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = true;
                        }
                    });
                self.widget_keys.push((FocusKey::Search, search_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::Search),
                    is_search: true,
                    is_desc: false,
                    kind: PlannedKind::TextField(search_field),
                });

                // Left sidebar page tabs (General, Bindings, Device).
                for (idx, tab) in Tab::ALL.into_iter().enumerate() {
                    let y = list_top + idx as f32 * row_h;
                    let rect = [sidebar_x, y, sidebar_w, 20.0];
                    let text = canvas_kit::tr(host, tab.label_key());
                    let btn = ApiButton::new(rect, Text::literal(text), move |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.ui.tab = tab;
                            st.ui.scroll = 0;
                            st.ui.waiting_bind = None;
                            st.ui.editing_slider = None;
                            st.ui.pending_focus = Some(FocusKey::MainTab(tab));
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    });
                    self.widget_keys.push((FocusKey::MainTab(tab), rect));
                    planned.push(PlannedWidget {
                        key: Some(FocusKey::MainTab(tab)),
                        is_search: false,
                        is_desc: false,
                        kind: PlannedKind::Button(btn),
                    });
                }

                // Header strip ("Editing: <player>") — inactive so Right from Search lands in list.
                let player_name = host
                    .local_player()
                    .and_then(|p| p.name(host))
                    .unwrap_or("Player")
                    .to_owned();
                let editing_label = canvas_kit::tr_args(host, "Editing: %s", &[&player_name]);
                planned.push(PlannedWidget {
                    key: None,
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(ApiButton::inactive(
                        [pane_x, 20.0, pane_w, 18.0],
                        Text::literal(editing_label),
                    )),
                });

                // Build rows: when searching, match across ALL 3 tabs by label AND description.
                let query = self.search.trim().to_lowercase();
                let mut row_items: Vec<MainRow> = Vec::new();
                if !query.is_empty() {
                    for &opt in GENERAL_OPTS.iter().chain(DEVICE_OPTS.iter()) {
                        // Starling: not what a phone has no use for.
                        if !opt.on_this_platform() {
                            continue;
                        }
                        let label = opt.label(host, settings).to_lowercase();
                        let about = canvas_kit::tr(host, opt.about_key()).to_lowercase();
                        if label.contains(&query) || about.contains(&query) {
                            row_items.push(MainRow::Opt(opt));
                        }
                    }
                    let rad_label = canvas_kit::tr(host, "sunrise.pages.open.controller_radial");
                    let rad_about = canvas_kit::tr(
                        host,
                        "Named pages of eight actions, held open with a button.",
                    );
                    if rad_label.to_lowercase().contains(&query)
                        || rad_about.to_lowercase().contains(&query)
                    {
                        row_items.push(MainRow::OpenRadial);
                    }
                    for &(action, _) in gamepad::ACTIONS {
                        let name = canvas_kit::tr(host, gamepad::action_caption(action));
                        if name.to_lowercase().contains(&query) {
                            row_items.push(MainRow::Bind(action));
                        }
                    }
                } else {
                    match self.tab {
                        Tab::General => {
                            // Starling: not what a phone has no use for.
                            for &opt in GENERAL_OPTS.iter().filter(|o| o.on_this_platform()) {
                                row_items.push(MainRow::Opt(opt));
                            }
                        }
                        Tab::Bindings => {
                            row_items.push(MainRow::OpenRadial);
                            for &(action, _) in gamepad::ACTIONS {
                                row_items.push(MainRow::Bind(action));
                            }
                            row_items.push(MainRow::ResetAllBinds);
                        }
                        Tab::Device => {
                            let dev_name = device.map(|d| d.name.clone()).unwrap_or_else(|| {
                                canvas_kit::tr_or(host, "No controller", "No controller")
                            });
                            let ids = match device.and_then(|d| d.vendor.zip(d.product)) {
                                Some((v, p)) => format!("{v:04x}:{p:04x}"),
                                None => canvas_kit::tr_or(host, "Unknown", "Unknown"),
                            };
                            let det_name = glyphs_name(host, detected);
                            let use_name = glyphs_name(host, glyphs.family());
                            for (k, v) in [
                                ("Player profile", player_name),
                                ("Controller", dev_name),
                                ("Vendor and product", ids),
                                ("Detected glyphs", det_name),
                                ("Glyphs in use", use_name),
                            ] {
                                let line = format!("{}: {v}", canvas_kit::tr(host, k));
                                row_items.push(MainRow::Info(line));
                            }
                            // Starling: not what a phone has no use for.
                            for &opt in DEVICE_OPTS.iter().filter(|o| o.on_this_platform()) {
                                row_items.push(MainRow::Opt(opt));
                            }
                        }
                    }
                }

                self.list_rows = row_items
                    .iter()
                    .map(|row| match row {
                        MainRow::Opt(opt) => (Some(FocusKey::Opt(*opt)), true),
                        MainRow::OpenRadial => (Some(FocusKey::OpenRadial), true),
                        MainRow::Bind(action) => (Some(FocusKey::Bind(action)), true),
                        MainRow::ResetAllBinds => (Some(FocusKey::ResetAllBinds), true),
                        MainRow::Info(_) => (None, false),
                    })
                    .collect();
                self.total_rows = row_items.len();

                if let Some(fk) = focus_key
                    && let Some(pos) = self.list_rows.iter().position(|(k, _)| *k == Some(fk))
                {
                    ensure_row_visible(&mut self.scroll, pos, visible, self.total_rows);
                }
                let max_scroll = self.total_rows.saturating_sub(visible);
                if self.scroll > max_scroll {
                    self.scroll = max_scroll;
                }

                for (i, row) in row_items.iter().skip(self.scroll).take(visible).enumerate() {
                    let full_idx = self.scroll + i;
                    let y = list_top + i as f32 * row_h;
                    match row {
                        MainRow::Opt(opt) => {
                            let opt = *opt;
                            let rect = [pane_x, y, pane_w, 20.0];
                            let is_slider = opt.is_slider(settings);
                            if is_slider {
                                self.slider_rects.push((opt, rect));
                            }
                            let label = opt.label(host, settings);
                            let btn = ApiButton::new(rect, Text::literal(label), move |_, host| {
                                if let Ok(mut st) = SHARED.lock() {
                                    if is_slider {
                                        st.ui.editing_slider = if st.ui.editing_slider == Some(opt)
                                        {
                                            None
                                        } else {
                                            Some(opt)
                                        };
                                        st.ui.pending_focus = Some(FocusKey::Opt(opt));
                                    } else {
                                        let back = host.modifiers().shift();
                                        opt.step(&mut st.settings, back);
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus = Some(FocusKey::Opt(opt));
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                }
                            });
                            let fk = FocusKey::Opt(opt);
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        MainRow::OpenRadial => {
                            let rect = [pane_x, y, pane_w, 20.0];
                            let btn = ApiButton::new(
                                rect,
                                Text::translate("sunrise.pages.open.controller_radial", vec![]),
                                |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.ui.view = View::Radial;
                                        st.ui.scroll = 0;
                                        st.ui.waiting_bind = None;
                                        st.ui.editing_slider = None;
                                        st.ui.undo_radial = Some((
                                            st.settings.radial.clone(),
                                            st.settings.binding(gamepad::RADIAL),
                                        ));
                                        st.ui.pending_focus = Some(FocusKey::RadialSlot(0));
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::OpenRadial;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        MainRow::Bind(action) => {
                            let action = *action;
                            let name = canvas_kit::tr(host, gamepad::action_caption(action));
                            let waiting = self.waiting_bind == Some(action);
                            let bound_label =
                                match Glyph::of(GlyphOf::Bound(action), settings, glyphs) {
                                    Some(g) => g.label().to_owned(),
                                    None => {
                                        canvas_kit::tr_or(host, "key.keyboard.unknown", "Not Bound")
                                    }
                                };
                            let val_text = if waiting {
                                format!("> {bound_label} <")
                            } else if settings.conflicts(action) {
                                format!("[ {bound_label} ]")
                            } else {
                                bound_label
                            };
                            let reset_w = 48.0;
                            let bind_rect = [pane_x, y, pane_w - reset_w - 4.0, 20.0];
                            self.bind_rects.push((action, bind_rect));
                            let btn = ApiButton::new(
                                bind_rect,
                                Text::literal(format!("{name}: {val_text}")),
                                move |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.ui.waiting_bind = if st.ui.waiting_bind == Some(action) {
                                            None
                                        } else {
                                            Some(action)
                                        };
                                        st.ui.pending_focus = Some(FocusKey::Bind(action));
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::Bind(action);
                            self.widget_keys.push((fk, bind_rect));
                            self.visible_row_keys.push((fk, bind_rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });

                            let reset_rect = [pane_x + pane_w - reset_w, y, reset_w, 20.0];
                            let is_def = settings.is_default(action);
                            let reset = ApiButton::new(
                                reset_rect,
                                Text::translate("controls.reset", vec![]),
                                move |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.settings.bind(action, PadSettings::default_of(action));
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus = Some(FocusKey::Bind(action));
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            )
                            .active(!is_def);
                            let rfk = FocusKey::BindReset(action);
                            self.widget_keys.push((rfk, reset_rect));
                            planned.push(PlannedWidget {
                                key: Some(rfk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(reset),
                            });
                        }
                        MainRow::ResetAllBinds => {
                            let rect = [pane_x, y, pane_w, 20.0];
                            let btn = ApiButton::new(
                                rect,
                                Text::translate("controls.resetAll", vec![]),
                                |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.settings.reset_bindings();
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus = Some(FocusKey::ResetAllBinds);
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::ResetAllBinds;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        MainRow::Info(line) => {
                            let rect = [pane_x, y, pane_w, 20.0];
                            planned.push(PlannedWidget {
                                key: None,
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(ApiButton::inactive(
                                    rect,
                                    Text::literal(line.clone()),
                                )),
                            });
                        }
                    }
                }

                // Sidebar footer: Undo (when changed) + Done.
                if self.main_changed(settings) {
                    let undo_rect = [sidebar_x, h - 50.0, sidebar_w, 20.0];
                    let undo =
                        ApiButton::new(undo_rect, Text::translate("Undo", vec![]), |_, _| {
                            if let Ok(mut st) = SHARED.lock()
                                && let Some(before) = st.ui.undo_main.clone()
                            {
                                let radial = std::mem::take(&mut st.settings.radial);
                                st.settings = before;
                                st.settings.radial = radial;
                                if let Some(dir) = st.config_dir.as_ref() {
                                    st.settings.save(dir);
                                }
                                st.ui.editing_slider = None;
                                st.ui.pending_focus = Some(FocusKey::MainTab(st.ui.tab));
                                st.ui.needs_rebuild = true;
                                st.ui.rebuild_keep_search = false;
                            }
                        });
                    self.widget_keys.push((FocusKey::MainUndo, undo_rect));
                    planned.push(PlannedWidget {
                        key: Some(FocusKey::MainUndo),
                        is_search: false,
                        is_desc: false,
                        kind: PlannedKind::Button(undo),
                    });
                }

                let done_rect = [sidebar_x, h - 26.0, sidebar_w, 20.0];
                let done =
                    ApiButton::new(done_rect, Text::translate("gui.done", vec![]), |_, host| {
                        host.mod_screen_close(MOD_ID);
                    });
                self.widget_keys.push((FocusKey::MainDone, done_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::MainDone),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(done),
                });

                // Bottom description strip.
                let desc_focus = focus_key
                    .and_then(|fk| {
                        self.widget_keys
                            .iter()
                            .find(|(k, _)| *k == fk)
                            .map(|(_, r)| *r)
                    })
                    .or_else(|| host.screen_focus().map(|f| f.rect));
                let desc_text = self.describe_focus(host, settings, glyphs, desc_focus);
                self.last_desc_text = desc_text.clone();
                planned.push(PlannedWidget {
                    key: None,
                    is_search: false,
                    is_desc: true,
                    kind: PlannedKind::Button(ApiButton::inactive(
                        [pane_x, desc_y, pane_w, 32.0],
                        Text::literal(desc_text),
                    )),
                });
            }

            View::Radial => {
                let pages = &settings.radial;
                let page_idx = pages.clamp(self.radial_page);
                self.radial_page = page_idx;

                // Left sidebar page tabs (exact page labels, no brackets).
                for p in 0..pages.len() {
                    let y = list_top + p as f32 * row_h;
                    let rect = [sidebar_x, y, sidebar_w, 20.0];
                    let name = page_label(host, pages.page(p));
                    let btn = ApiButton::new(rect, Text::literal(name), move |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.ui.radial_page = p;
                            st.ui.scroll = 0;
                            st.ui.waiting_bind = None;
                            st.ui.pending_focus = Some(FocusKey::RadialPageTab(p));
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    });
                    self.widget_keys.push((FocusKey::RadialPageTab(p), rect));
                    planned.push(PlannedWidget {
                        key: Some(FocusKey::RadialPageTab(p)),
                        is_search: false,
                        is_desc: false,
                        kind: PlannedKind::Button(btn),
                    });
                }

                let mut rows: Vec<RadialEditorRow> = (0..SLOTS)
                    .map(|slot| RadialEditorRow::Slot(page_idx, slot))
                    .collect();
                rows.push(RadialEditorRow::Rename(page_idx));
                rows.push(RadialEditorRow::NewPage);
                rows.push(RadialEditorRow::Delete(page_idx));
                rows.push(RadialEditorRow::Reset);
                rows.push(RadialEditorRow::Opener);

                self.list_rows = rows
                    .iter()
                    .map(|r| match *r {
                        RadialEditorRow::Slot(_, s) => (Some(FocusKey::RadialSlot(s)), true),
                        RadialEditorRow::Rename(_) => (Some(FocusKey::RadialRename), true),
                        RadialEditorRow::NewPage => (
                            Some(FocusKey::RadialNewPage),
                            pages.len() < radial::MAX_PAGES,
                        ),
                        RadialEditorRow::Delete(_) => {
                            (Some(FocusKey::RadialDelete), pages.len() > 1)
                        }
                        RadialEditorRow::Reset => {
                            (Some(FocusKey::RadialReset), *pages != Pages::default())
                        }
                        RadialEditorRow::Opener => (Some(FocusKey::RadialOpener), true),
                    })
                    .collect();
                self.total_rows = rows.len();

                if let Some(fk) = focus_key
                    && let Some(pos) = self.list_rows.iter().position(|(k, _)| *k == Some(fk))
                {
                    ensure_row_visible(&mut self.scroll, pos, visible, self.total_rows);
                }
                let max_scroll = self.total_rows.saturating_sub(visible);
                if self.scroll > max_scroll {
                    self.scroll = max_scroll;
                }

                for (i, row) in rows.iter().skip(self.scroll).take(visible).enumerate() {
                    let full_idx = self.scroll + i;
                    let y = list_top + i as f32 * row_h;
                    let rect = [pane_x, y, pane_w, 20.0];
                    match *row {
                        RadialEditorRow::Slot(p, s) => {
                            let dir = canvas_kit::tr(host, &format!("sunrise.radial.slot.{s}"));
                            let cap = slot_caption(host, pages.page(p).slot(s))
                                .unwrap_or_else(|| canvas_kit::tr(host, "sunrise.radial.empty"));
                            let btn = ApiButton::new(
                                rect,
                                Text::literal(format!("{dir}: {cap}")),
                                move |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        let cur = st.settings.radial.page(p).slot(s).action();
                                        let cur_idx = match cur {
                                            None => 0,
                                            Some(a) => RadialAction::ALL
                                                .iter()
                                                .position(|x| *x == a)
                                                .map_or(0, |k| k + 1),
                                        };
                                        st.ui.view = View::RadialPick { page: p, slot: s };
                                        st.ui.scroll = 0;
                                        st.ui.pending_focus =
                                            Some(FocusKey::RadialPickChoice(cur_idx));
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::RadialSlot(s);
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        RadialEditorRow::Rename(p) => {
                            let current = page_label(host, pages.page(p));
                            let btn = ApiButton::new(
                                rect,
                                Text::translate("sunrise.radial.rename", vec![]),
                                move |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.ui.view = View::RadialRename {
                                            page: p,
                                            draft: current.clone(),
                                        };
                                        st.ui.pending_focus = Some(FocusKey::RadialRenameField);
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::RadialRename;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        RadialEditorRow::NewPage => {
                            let can_add = pages.len() < radial::MAX_PAGES;
                            let btn = ApiButton::new(
                                rect,
                                Text::translate(radial::NEW_PAGE_NAME, vec![]),
                                |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        if let Some(new_idx) = st.settings.radial.add() {
                                            st.ui.radial_page = new_idx;
                                        }
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus =
                                            Some(if st.settings.radial.len() < radial::MAX_PAGES {
                                                FocusKey::RadialNewPage
                                            } else {
                                                FocusKey::RadialRename
                                            });
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            )
                            .active(can_add);
                            let fk = FocusKey::RadialNewPage;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        RadialEditorRow::Delete(p) => {
                            let can_del = pages.len() > 1;
                            let btn = ApiButton::new(
                                rect,
                                Text::translate("sunrise.radial.delete_page", vec![]),
                                move |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.settings.radial.remove(p);
                                        st.ui.radial_page = st.settings.radial.clamp(p);
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus =
                                            Some(if st.settings.radial.len() > 1 {
                                                FocusKey::RadialDelete
                                            } else {
                                                FocusKey::RadialNewPage
                                            });
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            )
                            .active(can_del);
                            let fk = FocusKey::RadialDelete;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        RadialEditorRow::Reset => {
                            let not_default = *pages != Pages::default();
                            let btn = ApiButton::new(
                                rect,
                                Text::translate("sunrise.radial.reset", vec![]),
                                |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.settings.radial = Pages::default();
                                        st.ui.radial_page = 0;
                                        if let Some(dir) = st.config_dir.as_ref() {
                                            st.settings.save(dir);
                                        }
                                        st.ui.pending_focus = Some(FocusKey::RadialDelete);
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            )
                            .active(not_default);
                            let fk = FocusKey::RadialReset;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                        RadialEditorRow::Opener => {
                            let action = gamepad::RADIAL;
                            let name = canvas_kit::tr(host, "sunrise.radial.opener");
                            let bound = match Glyph::of(GlyphOf::Bound(action), settings, glyphs) {
                                Some(g) => g.label().to_owned(),
                                None => {
                                    canvas_kit::tr_or(host, "key.keyboard.unknown", "Not Bound")
                                }
                            };
                            let val = if self.waiting_bind == Some(action) {
                                format!("> {bound} <")
                            } else {
                                bound
                            };
                            self.bind_rects.push((action, rect));
                            let btn = ApiButton::new(
                                rect,
                                Text::literal(format!("{name}: {val}")),
                                |_, _| {
                                    if let Ok(mut st) = SHARED.lock() {
                                        st.ui.waiting_bind =
                                            if st.ui.waiting_bind == Some(gamepad::RADIAL) {
                                                None
                                            } else {
                                                Some(gamepad::RADIAL)
                                            };
                                        st.ui.pending_focus = Some(FocusKey::RadialOpener);
                                        st.ui.needs_rebuild = true;
                                        st.ui.rebuild_keep_search = false;
                                    }
                                },
                            );
                            let fk = FocusKey::RadialOpener;
                            self.widget_keys.push((fk, rect));
                            self.visible_row_keys.push((fk, rect, full_idx));
                            planned.push(PlannedWidget {
                                key: Some(fk),
                                is_search: false,
                                is_desc: false,
                                kind: PlannedKind::Button(btn),
                            });
                        }
                    }
                }

                if self.radial_changed(settings) {
                    let undo_rect = [sidebar_x, h - 50.0, sidebar_w, 20.0];
                    let undo =
                        ApiButton::new(undo_rect, Text::translate("Undo", vec![]), |_, _| {
                            if let Ok(mut st) = SHARED.lock()
                                && let Some((pages, opener)) = st.ui.undo_radial.clone()
                            {
                                st.settings.radial = pages;
                                st.settings.bind(gamepad::RADIAL, opener);
                                st.ui.radial_page = st.settings.radial.clamp(st.ui.radial_page);
                                if let Some(dir) = st.config_dir.as_ref() {
                                    st.settings.save(dir);
                                }
                                st.ui.pending_focus =
                                    Some(FocusKey::RadialPageTab(st.ui.radial_page));
                                st.ui.needs_rebuild = true;
                                st.ui.rebuild_keep_search = false;
                            }
                        });
                    self.widget_keys.push((FocusKey::RadialUndo, undo_rect));
                    planned.push(PlannedWidget {
                        key: Some(FocusKey::RadialUndo),
                        is_search: false,
                        is_desc: false,
                        kind: PlannedKind::Button(undo),
                    });
                }

                let done_rect = [sidebar_x, h - 26.0, sidebar_w, 20.0];
                let back =
                    ApiButton::new(done_rect, Text::translate("gui.done", vec![]), |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.ui.view = View::Main;
                            st.ui.tab = Tab::Bindings;
                            st.ui.scroll = 0;
                            st.ui.waiting_bind = None;
                            st.ui.undo_radial = None;
                            st.ui.pending_focus = Some(FocusKey::OpenRadial);
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    });
                self.widget_keys.push((FocusKey::RadialDone, done_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::RadialDone),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(back),
                });

                // Bottom description strip.
                let desc_focus = focus_key
                    .and_then(|fk| {
                        self.widget_keys
                            .iter()
                            .find(|(k, _)| *k == fk)
                            .map(|(_, r)| *r)
                    })
                    .or_else(|| host.screen_focus().map(|f| f.rect));
                let desc_text = self.describe_focus(host, settings, glyphs, desc_focus);
                self.last_desc_text = desc_text.clone();
                planned.push(PlannedWidget {
                    key: None,
                    is_search: false,
                    is_desc: true,
                    kind: PlannedKind::Button(ApiButton::inactive(
                        [pane_x, desc_y, pane_w, 32.0],
                        Text::literal(desc_text),
                    )),
                });
            }

            View::RadialPick { page, slot } => {
                let pick_top = 34.0_f32;
                let pick_bottom = h - 34.0;
                let pick_visible = ((pick_bottom - pick_top) / row_h).floor().max(1.0) as usize;
                self.visible_rows = pick_visible;

                let current = settings.radial.page(page).slot(slot).action();
                let choices: Vec<Option<RadialAction>> = std::iter::once(None)
                    .chain(RadialAction::ALL.into_iter().map(Some))
                    .collect();
                self.list_rows = (0..choices.len())
                    .map(|idx| (Some(FocusKey::RadialPickChoice(idx)), true))
                    .collect();
                self.total_rows = choices.len();

                if focus_key.is_none() {
                    let cur_idx = choices.iter().position(|c| *c == current).unwrap_or(0);
                    focus_key = Some(FocusKey::RadialPickChoice(cur_idx));
                }
                if let Some(FocusKey::RadialPickChoice(idx)) = focus_key {
                    ensure_row_visible(&mut self.scroll, idx, pick_visible, self.total_rows);
                }
                let max_scroll = self.total_rows.saturating_sub(pick_visible);
                if self.scroll > max_scroll {
                    self.scroll = max_scroll;
                }

                for (i, choice) in choices
                    .iter()
                    .skip(self.scroll)
                    .take(pick_visible)
                    .enumerate()
                {
                    let full_idx = self.scroll + i;
                    let y = pick_top + i as f32 * row_h;
                    let choice_slot: Slot = (*choice).into();
                    let mut name = slot_caption(host, &choice_slot)
                        .unwrap_or_else(|| canvas_kit::tr(host, "sunrise.radial.empty"));
                    if *choice == current {
                        let mark = canvas_kit::tr(host, "sunrise.radial.pick.current");
                        name = format!("{name}: {mark}");
                    }
                    let chosen = *choice;
                    let rect = [cx - 155.0, y, 310.0, 20.0];
                    let btn = ApiButton::new(rect, Text::literal(name), move |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.settings.radial.set_slot(page, slot, chosen.into());
                            if let Some(dir) = st.config_dir.as_ref() {
                                st.settings.save(dir);
                            }
                            st.ui.view = View::Radial;
                            st.ui.pending_focus = Some(FocusKey::RadialSlot(slot));
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    });
                    let fk = FocusKey::RadialPickChoice(full_idx);
                    self.widget_keys.push((fk, rect));
                    self.visible_row_keys.push((fk, rect, full_idx));
                    planned.push(PlannedWidget {
                        key: Some(fk),
                        is_search: false,
                        is_desc: false,
                        kind: PlannedKind::Button(btn),
                    });
                }

                let cancel_rect = [cx - 100.0, h - 27.0, 200.0, 20.0];
                let cancel = ApiButton::new(
                    cancel_rect,
                    Text::translate("gui.cancel", vec![]),
                    move |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.ui.view = View::Radial;
                            st.ui.pending_focus = Some(FocusKey::RadialSlot(slot));
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    },
                );
                self.widget_keys
                    .push((FocusKey::RadialPickCancel, cancel_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::RadialPickCancel),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(cancel),
                });
            }

            View::RadialRename { page, draft } => {
                let top = ((h - 80.0) / 2.0).floor().max(36.0);
                // Mount Done FIRST and Cancel SECOND so `labels(game)[:2] == ['Done', 'Cancel']`.
                let done_rect = [cx - 100.0, top + 28.0, 98.0, 20.0];
                let done = ApiButton::new(
                    done_rect,
                    Text::translate("gui.done", vec![]),
                    move |_, host| {
                        if let Ok(mut st) = SHARED.lock() {
                            if let View::RadialRename { draft, .. } = &st.ui.view {
                                let new_name = draft.clone();
                                let old = page_label(host, st.settings.radial.page(page));
                                if new_name != old {
                                    st.settings.radial.rename(page, &new_name);
                                    if let Some(dir) = st.config_dir.as_ref() {
                                        st.settings.save(dir);
                                    }
                                }
                            }
                            st.ui.view = View::Radial;
                            st.ui.pending_focus = Some(FocusKey::RadialRename);
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    },
                );
                self.widget_keys
                    .push((FocusKey::RadialRenameDone, done_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::RadialRenameDone),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(done),
                });

                let cancel_rect = [cx + 2.0, top + 28.0, 98.0, 20.0];
                let cancel = ApiButton::new(
                    cancel_rect,
                    Text::translate("gui.cancel", vec![]),
                    |_, _| {
                        if let Ok(mut st) = SHARED.lock() {
                            st.ui.view = View::Radial;
                            st.ui.pending_focus = Some(FocusKey::RadialRename);
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    },
                );
                self.widget_keys
                    .push((FocusKey::RadialRenameCancel, cancel_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::RadialRenameCancel),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::Button(cancel),
                });

                let field_rect = [cx - 100.0, top, 200.0, 20.0];
                let field = TextField::new(field_rect, radial::NAME_MAX)
                    .value(draft)
                    .tab_order_group(-1)
                    .on_change(|val, _| {
                        if let Ok(mut st) = SHARED.lock()
                            && let View::RadialRename { draft, .. } = &mut st.ui.view
                        {
                            *draft = val.to_owned();
                        }
                    })
                    .on_submit(move |val, host| {
                        if let Ok(mut st) = SHARED.lock() {
                            let old = page_label(host, st.settings.radial.page(page));
                            if val != old {
                                st.settings.radial.rename(page, val);
                                if let Some(dir) = st.config_dir.as_ref() {
                                    st.settings.save(dir);
                                }
                            }
                            st.ui.view = View::Radial;
                            st.ui.pending_focus = Some(FocusKey::RadialRename);
                            st.ui.needs_rebuild = true;
                            st.ui.rebuild_keep_search = false;
                        }
                    });
                self.widget_keys
                    .push((FocusKey::RadialRenameField, field_rect));
                planned.push(PlannedWidget {
                    key: Some(FocusKey::RadialRenameField),
                    is_search: false,
                    is_desc: false,
                    kind: PlannedKind::TextField(field),
                });
                if focus_key.is_none() {
                    focus_key = Some(FocusKey::RadialRenameField);
                }
            }
        }

        ScreenPlan {
            widgets: planned,
            focus_key,
        }
    }

    fn main_changed(&self, settings: &PadSettings) -> bool {
        let Some(before) = &self.undo_main else {
            return false;
        };
        let mut now = settings.clone();
        now.radial = before.radial.clone();
        now != *before
    }

    fn radial_changed(&self, settings: &PadSettings) -> bool {
        let Some((pages, opener)) = &self.undo_radial else {
            return false;
        };
        settings.radial != *pages || settings.binding(gamepad::RADIAL) != *opener
    }

    /// Handle mouse scroll over `ModScreen("sunrise_controllers")`.
    /// Caller MUST drop `SHARED` and call `rebuild_live(host, false)` when `true` is returned.
    pub(crate) fn on_scroll(&mut self, dy: f64) -> bool {
        let max_scroll = self.total_rows.saturating_sub(self.visible_rows);
        if max_scroll == 0 {
            return false;
        }
        let next = if dy > 0.0 {
            self.scroll.saturating_sub(1)
        } else if dy < 0.0 {
            (self.scroll + 1).min(max_scroll)
        } else {
            self.scroll
        };
        if next != self.scroll {
            self.scroll = next;
            self.needs_rebuild = true;
            self.rebuild_keep_search = false;
            return true;
        }
        false
    }

    /// Handle key press on `ModScreen("sunrise_controllers")`:
    /// - Escape cancels binding wait or leaves a sub-view;
    /// - Up/Down releases held slider and scrolls list rows at top/bottom edges;
    /// - Left/Right steps a held slider, a choice row, or a radial slot in place.
    ///
    /// Returns `(consumed, rebuild_now)`.
    pub(crate) fn on_key(
        &mut self,
        host: &dyn ClientHost,
        settings: &mut PadSettings,
        config_dir: Option<&PathBuf>,
        key: &str,
    ) -> (bool, bool) {
        if self.waiting_bind.is_some() {
            if key == "key.keyboard.escape" {
                let action = self.waiting_bind.take();
                self.pending_focus = action.map(|a| {
                    if matches!(self.view, View::Radial) && a == gamepad::RADIAL {
                        FocusKey::RadialOpener
                    } else {
                        FocusKey::Bind(a)
                    }
                });
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                return (true, true);
            }
            return (false, false);
        }

        if key == "key.keyboard.escape" {
            self.editing_slider = None;
            if !matches!(self.view, View::Main) {
                let back_focus = match self.view {
                    View::RadialPick { slot, .. } => Some(FocusKey::RadialSlot(slot)),
                    View::RadialRename { .. } => Some(FocusKey::RadialRename),
                    View::Radial => Some(FocusKey::OpenRadial),
                    View::Main => None,
                };
                self.view = match self.view {
                    View::RadialPick { .. } | View::RadialRename { .. } => View::Radial,
                    View::Radial => {
                        self.undo_radial = None;
                        self.tab = Tab::Bindings;
                        View::Main
                    }
                    View::Main => View::Main,
                };
                self.pending_focus = back_focus;
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                return (true, true);
            }
            return (false, false);
        }

        let focused = host.screen_focus().and_then(|f| {
            self.widget_keys
                .iter()
                .find(|(_, r)| crate::menu::same_rect(*r, f.rect))
                .map(|(k, r)| (*k, *r))
        });

        // Up/Down releases any held slider and scrolls the visible list window when at its edges.
        if matches!(key, "key.keyboard.up" | "key.keyboard.down") {
            self.editing_slider = None;
            let down = key == "key.keyboard.down";
            if let Some((_, frect)) = focused
                && let Some(&(_, _, full_idx)) = self
                    .visible_row_keys
                    .iter()
                    .find(|(_, r, _)| crate::menu::same_rect(*r, frect))
            {
                let at_bottom = down
                    && full_idx + 1 >= self.scroll + self.visible_rows
                    && full_idx + 1 < self.total_rows;
                let at_top = !down && full_idx == self.scroll && self.scroll > 0;
                if at_bottom {
                    if let Some((next_idx, next_key)) = self
                        .list_rows
                        .iter()
                        .enumerate()
                        .skip(full_idx + 1)
                        .find_map(|(i, (k, active))| {
                            active.then_some(*k).flatten().map(|fk| (i, fk))
                        })
                    {
                        let max_scroll = self.total_rows.saturating_sub(self.visible_rows);
                        self.scroll =
                            ((next_idx + 1).saturating_sub(self.visible_rows) + 1).min(max_scroll);
                        self.pending_focus = Some(next_key);
                        self.needs_rebuild = true;
                        self.rebuild_keep_search = false;
                        return (true, true);
                    }
                } else if at_top
                    && let Some((prev_idx, prev_key)) = self
                        .list_rows
                        .iter()
                        .enumerate()
                        .take(full_idx)
                        .rev()
                        .find_map(|(i, (k, active))| {
                            active.then_some(*k).flatten().map(|fk| (i, fk))
                        })
                {
                    self.scroll = prev_idx.saturating_sub(1);
                    self.pending_focus = Some(prev_key);
                    self.needs_rebuild = true;
                    self.rebuild_keep_search = false;
                    return (true, true);
                }
            }
            return (false, false);
        }

        // Left/Right: step held slider, choice option, or radial slot in place.
        if matches!(key, "key.keyboard.left" | "key.keyboard.right") {
            let back = key == "key.keyboard.left";
            if let Some(opt) = self.editing_slider {
                if focused.is_some_and(|(k, _)| k == FocusKey::Opt(opt)) {
                    opt.step(settings, back);
                    if let Some(dir) = config_dir {
                        settings.save(dir);
                    }
                    self.pending_focus = Some(FocusKey::Opt(opt));
                    self.needs_rebuild = true;
                    self.rebuild_keep_search = false;
                    return (true, true);
                }
                self.editing_slider = None;
            }
            if let Some((FocusKey::Opt(opt), _)) = focused
                && opt.is_choice()
            {
                opt.step(settings, back);
                if let Some(dir) = config_dir {
                    settings.save(dir);
                }
                self.pending_focus = Some(FocusKey::Opt(opt));
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                return (true, true);
            }
            if let Some((FocusKey::RadialSlot(slot), _)) = focused
                && matches!(self.view, View::Radial)
            {
                let page = settings.radial.clamp(self.radial_page);
                let next = step_radial_slot(settings.radial.page(page).slot(slot), back);
                settings.radial.set_slot(page, slot, next);
                if let Some(dir) = config_dir {
                    settings.save(dir);
                }
                self.pending_focus = Some(FocusKey::RadialSlot(slot));
                self.needs_rebuild = true;
                self.rebuild_keep_search = false;
                return (true, true);
            }
        }

        (false, false)
    }

    /// Handle mouse press / drag on slider bars. Returns `(consumed, rebuild_now)`.
    pub(crate) fn on_mouse_down(
        &mut self,
        settings: &mut PadSettings,
        config_dir: Option<&PathBuf>,
        mouse: [f32; 2],
        button: i32,
    ) -> (bool, bool) {
        if button != 0 {
            return (false, false);
        }
        if let Some((opt, rect)) = self
            .slider_rects
            .iter()
            .find(|(_, r)| {
                mouse[0] >= r[0]
                    && mouse[0] <= r[0] + r[2]
                    && mouse[1] >= r[1]
                    && mouse[1] <= r[1] + r[3]
            })
            .copied()
        {
            let frac = f64::from(((mouse[0] - rect[0]) / rect[2].max(1.0)).clamp(0.0, 1.0));
            opt.set_slider(settings, frac);
            if let Some(dir) = config_dir {
                settings.save(dir);
            }
            self.dragging = Some((opt, rect));
            self.editing_slider = None;
            self.pending_focus = Some(FocusKey::Opt(opt));
            self.needs_rebuild = true;
            self.rebuild_keep_search = false;
            return (true, true);
        }
        (false, false)
    }

    pub(crate) fn on_mouse_drag(
        &mut self,
        settings: &mut PadSettings,
        config_dir: Option<&PathBuf>,
        mouse: [f32; 2],
    ) -> bool {
        let Some((opt, rect)) = self.dragging else {
            return false;
        };
        let frac = f64::from(((mouse[0] - rect[0]) / rect[2].max(1.0)).clamp(0.0, 1.0));
        opt.set_slider(settings, frac);
        if let Some(dir) = config_dir {
            settings.save(dir);
        }
        self.pending_focus = Some(FocusKey::Opt(opt));
        self.needs_rebuild = true;
        self.rebuild_keep_search = false;
        true
    }

    pub(crate) fn on_mouse_up(&mut self) {
        self.dragging = None;
    }

    /// Draw title banner, active-tab marker, slider fill indicators, and binding glyphs in
    /// `screen_render_post`.
    pub(crate) fn draw_overlay(
        &self,
        canvas: &mut dyn GuiCanvas,
        host: &dyn ClientHost,
        settings: &PadSettings,
        glyphs: Glyphs,
    ) {
        let [w, _] = canvas.size();
        let title_key = match self.view {
            View::Main => "sunrise.pages.controller",
            View::Radial => "sunrise.pages.controller_radial",
            View::RadialPick { .. } => "sunrise.radial.pick_title",
            View::RadialRename { .. } => "sunrise.radial.name_title",
        };
        let title = canvas_kit::tr(host, title_key);
        let tw = canvas_kit::text_width(host, &title);
        let _ = canvas.text(
            &Text::literal(title),
            [((w - tw) / 2.0).floor(), 6.0],
            palette::TEXT_WHITE,
            true,
        );

        // Active tab left accent bar.
        let active_tab_key = match self.view {
            View::Main => Some(FocusKey::MainTab(self.tab)),
            View::Radial => Some(FocusKey::RadialPageTab(self.radial_page)),
            _ => None,
        };
        if let Some(ak) = active_tab_key
            && let Some((_, rect)) = self.widget_keys.iter().find(|(k, _)| *k == ak)
        {
            let _ = canvas.fill(
                [rect[0] + 1.0, rect[1] + 2.0, 2.0, rect[3] - 4.0],
                canvas_kit::colour(palette::ACCENT_FILL, 0xFF),
            );
        }

        // Draw subtle slider fill bar along the bottom edge of each slider button.
        for &(opt, rect) in &self.slider_rects {
            if let Some(frac) = opt.slider_fraction(settings) {
                let fill_w = ((rect[2] - 4.0) * frac as f32).max(2.0);
                let _ = canvas.fill(
                    [rect[0] + 2.0, rect[1] + rect[3] - 3.0, fill_w, 2.0],
                    canvas_kit::colour(palette::ACCENT_FILL, 0xCC),
                );
            }
        }

        // Draw crisp pad glyphs inside binding buttons.
        for &(action, rect) in &self.bind_rects {
            if let Some(glyph) = Glyph::of(GlyphOf::Bound(action), settings, glyphs) {
                let gw = pad_glyph::width(glyph);
                let gx = rect[0] + rect[2] - gw - 5.0;
                let gy = rect[1] + ((rect[3] - 8.0) / 2.0).floor();
                pad_glyph::draw(canvas, glyph, gx, gy, 1.0);
            }
        }
    }
}

fn ensure_row_visible(scroll: &mut usize, row_idx: usize, visible: usize, total: usize) {
    if visible == 0 || total == 0 {
        *scroll = 0;
        return;
    }
    let max_scroll = total.saturating_sub(visible);
    if row_idx < *scroll {
        *scroll = row_idx;
    } else if row_idx >= *scroll + visible {
        *scroll = (row_idx + 1).saturating_sub(visible);
    }
    if *scroll > max_scroll {
        *scroll = max_scroll;
    }
}

enum MainRow {
    Opt(PadOpt),
    OpenRadial,
    Bind(&'static str),
    ResetAllBinds,
    Info(String),
}

#[derive(Clone, Copy)]
enum RadialEditorRow {
    Slot(usize, usize),
    Rename(usize),
    NewPage,
    Delete(usize),
    Reset,
    Opener,
}

fn glyphs_name(host: &dyn ClientHost, style: GlyphStyle) -> String {
    canvas_kit::tr(
        host,
        match style {
            GlyphStyle::Auto => "Unknown",
            GlyphStyle::Xbox => "sunrise.options.glyphs.xbox",
            GlyphStyle::PlayStation => "sunrise.options.glyphs.playstation",
            GlyphStyle::Nintendo => "sunrise.options.glyphs.nintendo",
        },
    )
}

#[cfg(test)]
mod starling_tests {
    use super::*;

    /// Starling: a phone's page leaves out what the phone has no use for, and nothing else.
    #[test]
    fn a_phone_leaves_out_the_dualsense_steam_and_background_options() {
        let left_out: Vec<PadOpt> = GENERAL_OPTS
            .iter()
            .chain(DEVICE_OPTS)
            .copied()
            .filter(|o| !o.on_a_phone())
            .collect();
        assert_eq!(
            left_out,
            [
                PadOpt::PlayInBackground,
                PadOpt::Keyboard,
                PadOpt::AdaptiveTriggers,
                PadOpt::Lightbar
            ]
        );
        assert!(PadOpt::Vibration.on_a_phone());
        assert_eq!(
            PadOpt::Lightbar.on_this_platform(),
            !cfg!(target_os = "android")
        );
    }
}
