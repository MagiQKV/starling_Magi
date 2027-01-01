//! Touch input (sunrise_client::touch): on the playing screen the touch controls, drawn over the
//! HUD and turned into the virtual pad, mouse motion and the hotbar, laid out as the player's
//! touch-layout.json says (edited in place: a long press on pause); on every other screen the
//! first finger is the pointer, with a close button over the screens a world opens. Android's
//! back key is Escape, and the chat raises the on-screen keyboard and moves above it. On the
//! screens with slots a finger works them as Bedrock's touch inventory does (slots.rs). The player's
//! own buttons are in the layout as the game's own.
mod slots;
mod text_mirror;

use super::input_trace::InputOrigin;
use super::{Screen, event_loop::EventLoopCtl};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use sunrise_client::debug_keys::KeyAction;
use sunrise_client::gamepad::ServerStick;
use sunrise_client::input_mode::InputMode;
use sunrise_client::{
    Result,
    gamepad::Button as Pad,
    hud::HudBatch,
    touch::{
        self, Action, Button, Chip, EditorAction, Interact, Layout, LayoutConfig, LayoutEditor,
        Shape, Show, Target, TouchControls,
    },
    ui_theme::{Face, Ui, color},
};
use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
use winit::{
    event::{ElementState, KeyEvent, TouchPhase, WindowEvent},
    keyboard::{Key, KeyCode, NamedKey},
    window::WindowId,
};

pub(super) const HELP: &[&str] = &[
    "touch-layout [edit|done|reset]  the touch controls' layout (touch-layout.json): show it, edit it in place, save, or go back to the default",
];

/// How long a tap holds the use trigger: vanilla samples input once a tick.
const USE_PULSE: Duration = Duration::from_millis(60);
/// How long the phone buzzes when the player breaks a block, and when a held finger splits a
/// stack (milliseconds).
pub(super) const BREAK_BUZZ: u32 = 25;
const SPLIT_BUZZ: u32 = 15;
/// The layout's file, beside options.txt.
pub(super) const LAYOUT_FILE: &str = "touch-layout.json";

/// A button of the player's own on the touch controls, as it is drawn.
#[derive(Clone, Debug)]
pub(super) struct ModFace {
    /// `<custom buttons>:<button id>`, its name in the layout.
    pub(super) key: String,
    pub(super) label: String,
    /// The atlas sprite drawn on it instead of the label.
    pub(super) icon: Option<String>,
    /// A sprite that is the whole button, and its pressed one (a custom button's look).
    pub(super) skin: Option<(String, String)>,
    pub(super) shape: Shape,
}

/// How one of the game's touch buttons looks: a pack's sprite, else drawn.
pub(super) struct ControlFace {
    pub(super) label: String,
    /// A resource pack's whole button: its sprite and its pressed sprite.
    pub(super) skin: Option<(String, Option<String>)>,
    pub(super) shape: Shape,
}

/// Whether the keyboard is wanted after a tap on `context`'s screen: `on` says whether the tap
/// was on the text box (None where its place is not known), `below_line` that it was below the
/// chat's line, `was_context` and `was_wanted` the state before it.
pub(super) fn keyboard_wanted_after_tap(
    context: &str,
    on: Option<bool>,
    below_line: bool,
    was_context: Option<&str>,
    was_wanted: bool,
) -> bool {
    match (context, on) {
        // Its line, above the keyboard, keeps it; a tap on the rest puts it away, and with it
        // away any tap brings it back.
        ("chat", _) => !was_wanted || below_line,
        (_, Some(on)) => on,
        // Its place isn't known (the recipe book's search): the tap that focused it opens it, then
        // a tap goes either way.
        (_, None) => was_context != Some(context) || !was_wanted,
    }
}

/// The screen a finger lands on, to tell a tap that opened another one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct ScreenMark {
    screen: std::mem::Discriminant<Screen>,
    title: Option<&'static str>,
    preparing: bool,
}

impl ScreenMark {
    /// `title` is the title screen's id and whether it is preparing the next one, when it shows.
    pub(super) fn new(screen: &Screen, title: Option<(&'static str, bool)>) -> Self {
        Self {
            screen: std::mem::discriminant(screen),
            title: title.map(|(id, _)| id),
            preparing: title.is_some_and(|(_, preparing)| preparing),
        }
    }
}

/// Whether the tap that ended on `now` opened another screen than the one it landed on (the
/// button of a title screen that opens Create New World, its name box focused): it was not a tap
/// on that screen's text box, wherever the box is.
pub(super) fn tap_opened_screen(landed: Option<ScreenMark>, now: ScreenMark) -> bool {
    landed.is_some_and(|landed| landed != now)
}

/// A wide button: 16 GUI pixels tall, as wide as its label, as vanilla's buttons.
const WIDE_HEIGHT: f32 = 16.0;

/// Whether a held finger, not a tap, uses `info`: food, a bow, armor. A carpet or a saddle is worn
/// by animals only (`Player.canUseSlot`): a tap places the carpet as any block (#785).
#[cfg(target_os = "android")]
pub(super) fn hold_uses(info: &sunrise_client::items::ItemInfo) -> bool {
    !matches!(info.equip_slot.as_deref(), Some("body" | "saddle"))
        && sunrise_gameplay_common::game::remote::item_has_use(info)
}

/// The layout in its file, for the title's options (no game yet).
fn saved_layout() -> LayoutConfig {
    std::fs::read_to_string(LAYOUT_FILE)
        .map_or_else(|_| LayoutConfig::default(), |t| LayoutConfig::from_json(&t))
}

/// The player's own buttons in the layout's file.
pub(super) fn saved_custom_buttons() -> Vec<sunrise_client::settings::CustomButton> {
    saved_layout().custom
}

/// The player's own buttons into the layout's file.
pub(super) fn save_custom_buttons(buttons: Vec<sunrise_client::settings::CustomButton>) {
    let mut layout = saved_layout();
    layout.set_custom(buttons);
    if let Err(e) = std::fs::write(LAYOUT_FILE, layout.to_json()) {
        log::warn!("Sunrise: the touch layout was not saved: {e}");
    }
}

#[derive(Default)]
pub(super) struct Touch {
    controls: TouchControls,
    /// The finger acting as the mouse off the playing screen.
    pointer: touch::TouchPointer,
    /// The finger on a slot and the stack it picked (slots.rs).
    slots: slots::SlotTouch,
    /// A touch was seen (`has_touch`). The controls show while the input mode is the touch
    /// screen: from the start on Android, from this first touch elsewhere (game/input_mode.rs).
    seen: bool,
    /// The controls were live last frame (the playing screen).
    live: bool,
    use_until: Option<Instant>,
    /// A tap on a mob hits it: the attack trigger is held until then.
    attack_until: Option<Instant>,
    /// Where a tap landed, aimed along while its use or hit is held ([`USE_PULSE`]).
    tapped: Option<(Instant, [f32; 2])>,
    /// The press held on the view uses (a mob, the air) rather than breaks.
    hold_uses: bool,
    /// The gyroscope is listened to (the layout aims with it and the controls play).
    gyro_on: bool,
    /// No body of the player yet, as the frame or event began (`menu_world_loading`).
    pub(in crate::game) without_body: bool,
    /// The on-screen keyboard was asked for.
    keyboard: bool,
    /// The keyboard is wanted over the text field shown now: a typing screen opened, or a tap
    /// landed on the field; a tap beside it, the back key or the field going away end it.
    pub(in crate::game) wanted: bool,
    /// The text field the keyboard was last decided for (`text_context`).
    context: Option<&'static str>,
    /// Where the last finger landed: lifted about there, it was a tap (`keyboard_after_tap`).
    tap_from: Option<[f32; 2]>,
    /// The screen that finger landed on: a tap that opened another one decided nothing.
    tap_screen: Option<ScreenMark>,
    /// A tap checked after drawing, when even an unknown screen has reported its focused box.
    field_tap: Option<[f32; 2]>,
    focused_field: Option<[f32; 4]>,
    /// Reissue an explicit show request: floating IMEs can hide without changing their height.
    pub(super) keyboard_request: bool,
    /// The keyboard has shown since it was asked for: its height falling to 0 then means the
    /// player put it away (the back key), which the game is not told otherwise.
    ime_seen: bool,
    /// The keyboard's editor on Android (text_mirror.rs).
    mirror: text_mirror::Mirror,
    /// The player's layout, read from touch-layout.json on the first frame.
    pub(super) config: Option<LayoutConfig>,
    /// The layout editor, while it is open.
    editor: Option<LayoutEditor>,
    /// The chat bar's button last tapped and when (it lights up a moment).
    chat_key: Option<(usize, Instant)>,
    /// The finger on the chat bar: its moves and lift are the bar's.
    chat_finger: Option<u64>,
    /// Fingers on the extra buttons: (finger, group, button id).
    extra_keys: Vec<(u64, String, String)>,
    /// The player's own buttons held now, by their name in the layout.
    custom_down: Vec<String>,
    /// The custom button a picture was asked for: the next one the inbox gets is its.
    import_image: Option<u32>,
    /// The mods' buttons as last offered to the layout.
    faces: Vec<ModFace>,
    /// The Sneak button holds sneak now (`touch_sync_sneak`).
    sneaking: bool,
    /// Keys the touch controls pressed (`control_key_down/up/tap`), sent at the next touch frame
    /// as the control socket's `key` (`touch_keys_flush`).
    pub(in crate::game) pending_keys: Vec<(KeyCode, &'static str)>,
}

/// The chat bar's keys, left to right: history up and down, completion, the cursor; then Paste.
const CHAT_KEYS: [KeyCode; 5] = [
    KeyCode::ArrowUp,
    KeyCode::ArrowDown,
    KeyCode::Tab,
    KeyCode::ArrowLeft,
    KeyCode::ArrowRight,
];

/// A pixel arrow centred on (cx, cy): a head 7 wide and a stem 3 wide. `dir`: 0 up, 1 down,
/// 2 left, 3 right.
fn arrow(
    batch: &mut HudBatch,
    atlas: &sunrise_client::hud::HudAtlas,
    c: [f32; 2],
    dir: u8,
    ink: u32,
) {
    let [cx, cy] = c;
    for k in 0..4 {
        let (k, w) = (k as f32, 2.0 * k as f32 + 1.0);
        let [x, y, w, h] = match dir {
            0 => [cx - k, cy - 3.0 + k, w, 1.0],
            1 => [cx - k, cy + 3.0 - k, w, 1.0],
            2 => [cx - 3.0 + k, cy - k, 1.0, w],
            _ => [cx + 3.0 - k, cy - k, 1.0, w],
        };
        batch.fill(atlas, x, y, w, h, ink);
    }
    let [x, y] = match dir {
        0 => [cx - 1.0, cy + 1.0],
        1 => [cx - 1.0, cy - 3.0],
        2 => [cx + 1.0, cy - 1.0],
        _ => [cx - 3.0, cy - 1.0],
    };
    batch.fill(atlas, x, y, 3.0, 3.0, ink);
}

/// A pixel clipboard centred on (cx, cy), for Paste: a board 9 by 11, its clip and two lines.
fn clipboard(batch: &mut HudBatch, atlas: &sunrise_client::hud::HudAtlas, c: [f32; 2], ink: u32) {
    let [cx, cy] = c;
    let (left, top) = (cx - 4.0, cy - 4.0);
    batch.fill(atlas, left, top, 1.0, 10.0, ink);
    batch.fill(atlas, left + 8.0, top, 1.0, 10.0, ink);
    batch.fill(atlas, left, top + 9.0, 9.0, 1.0, ink);
    batch.fill(atlas, left, top, 2.0, 1.0, ink);
    batch.fill(atlas, left + 7.0, top, 2.0, 1.0, ink);
    batch.fill(atlas, cx - 2.0, top - 1.0, 5.0, 2.0, ink);
    batch.fill(atlas, cx - 2.0, cy, 5.0, 1.0, ink);
    batch.fill(atlas, cx - 2.0, cy + 2.0, 5.0, 1.0, ink);
}

// The controls' looks, in window pixels: a plate, a pressed plate and a label at a control's
// opacity.
fn plate(a: f32) -> u32 {
    color::with_alpha(color::WHITE, 0.16 * a)
}
fn pressed(a: f32) -> u32 {
    color::with_alpha(color::WHITE, 0.38 * a)
}
fn ink(a: f32) -> u32 {
    color::with_alpha(color::WHITE, 0.85 * a)
}
fn circle(ui: &mut Ui, c: [f32; 2], r: f32, fill: u32) {
    let d = ui.density;
    ui.rounded(
        (c[0] - r) / d,
        (c[1] - r) / d,
        2.0 * r / d,
        2.0 * r / d,
        r / d,
        fill,
    );
}
fn label(ui: &mut Ui, c: [f32; 2], r: f32, text: &str, tint: u32) {
    let d = ui.density;
    let size = (r / d * 0.5).clamp(9.0, 16.0);
    ui.text_centered(
        Face::Semibold,
        size,
        c[0] / d,
        c[1] / d - size * 0.62,
        tint,
        text,
    );
}
/// A plate and an outline of any shape (circles as above).
fn plate_of(ui: &mut Ui, shape: Shape, c: [f32; 2], r: f32, fill: u32) {
    let d = ui.density;
    let [hw, hh] = shape.half(r);
    let corner = match shape {
        Shape::Square => r * 0.3,
        Shape::Round | Shape::Wide(_) => r,
    };
    ui.rounded(
        (c[0] - hw) / d,
        (c[1] - hh) / d,
        2.0 * hw / d,
        2.0 * hh / d,
        corner / d,
        fill,
    );
}
fn ring_of(ui: &mut Ui, shape: Shape, c: [f32; 2], r: f32, line: u32) {
    let d = ui.density;
    let [hw, hh] = shape.half(r);
    let corner = match shape {
        Shape::Square => r * 0.3,
        Shape::Round | Shape::Wide(_) => r,
    };
    ui.border(
        (c[0] - hw) / d,
        (c[1] - hh) / d,
        2.0 * hw / d,
        2.0 * hh / d,
        corner / d,
        line,
    );
}
/// A sprite over a button, `share` of its height, at an opacity.
fn icon(ui: &mut Ui, sprite: &str, c: [f32; 2], r: f32, share: f32, a: f32) {
    let gui = ui.batch.scale;
    let side = (2.0 * r * share / gui).round();
    let (x, y) = (
        (c[0] / gui - side / 2.0).round(),
        (c[1] / gui - side / 2.0).round(),
    );
    let tint = sunrise_client::hud::rgba(255, 255, 255, (a.clamp(0.0, 1.0) * 255.0) as u8);
    sunrise_client::ui::sprite_sized(ui.batch, ui.atlas, sprite, x, y, side, side, tint);
}
/// A label's size for a button's radius: a wide button's is its height's, not its width's.
fn text_r(shape: Shape, r: f32) -> f32 {
    match shape {
        Shape::Wide(_) => r * 1.5,
        Shape::Round | Shape::Square => r,
    }
}

/// The layout editor over whatever is behind it (the world, the title, the setup's settings):
/// every control where it will be, the selected one's chips, the opacity slider, and Done, Reset
/// and the movement control. `face` names a button or a mod's button (and gives the latter its
/// icon); `shape` is a button's; `skin` is a sprite drawn whole in a control's place (Starling's
/// look, packaging/touch, or a pack's).
pub(super) fn draw_editor(
    ui: &mut Ui,
    layout: &Layout,
    config: &LayoutConfig,
    editor: &LayoutEditor,
    face: &dyn Fn(Target) -> (String, Option<String>),
    shape: &dyn Fn(Button) -> Shape,
    skin: &dyn Fn(Target) -> Option<String>,
) {
    let d = ui.density;
    let (w, h) = (layout.width, layout.height);
    // The movement control as it moves the player now.
    let dpad = layout.dpad;
    ui.fill(0.0, 0.0, w / d, h / d, color::with_alpha(color::bg(), 0.45));
    for (target, place, c, r) in LayoutEditor::targets(config, w, h) {
        // As it will look (at least faintly, to be found again), outlined if a ghost.
        let a = (place.opacity * config.opacity).max(0.35);
        let shape = match target {
            Target::Extra(i) => config.extra[i].shape,
            Target::Button(b) => shape(b),
            Target::Stick if dpad => Shape::Square,
            Target::Stick => Shape::Round,
        };
        // Drawn as it plays (a ghost only outlined, as it is not drawn while playing).
        if place.show != Show::Ghost
            && let Some(sprite) = skin(target)
        {
            let a = if place.show == Show::Off { 0.4 } else { a };
            icon(ui, &sprite, c, r, 1.0, a);
            if editor.selected == Some(target) {
                ring_of(ui, shape, c, r, color::ACCENT);
            }
            continue;
        }
        match place.show {
            Show::On => plate_of(ui, shape, c, r, pressed(a)),
            Show::Ghost => ring_of(ui, shape, c, r, ink(0.5)),
            Show::Off => plate_of(ui, shape, c, r, plate(0.5)),
        }
        if editor.selected == Some(target) {
            ring_of(ui, shape, c, r, color::ACCENT);
        }
        let (name, sprite) = match target {
            Target::Stick if dpad => ("D-pad".to_owned(), None),
            Target::Stick => ("Move".to_owned(), None),
            _ => face(target),
        };
        let tint = if place.show == Show::Off {
            ink(0.4)
        } else {
            ink(1.0)
        };
        // A mod's button with an icon shows it, as while playing (its name is on the opacity
        // slider once picked).
        let drawn = match target {
            Target::Extra(_) if !matches!(shape, Shape::Wide(_)) => sprite,
            _ => None,
        };
        match drawn {
            Some(sprite) => {
                let a = if place.show == Show::Off { 0.4 } else { 1.0 };
                icon(ui, &sprite, c, r, 0.6, a);
            }
            None => label(ui, c, text_r(shape, r), &name, tint),
        }
    }
    let shown = editor.selected.and_then(|t| {
        LayoutEditor::targets(config, w, h)
            .into_iter()
            .find(|(x, ..)| *x == t)
            .map(|(_, p, ..)| p.show)
    });
    for (chip, c, r) in editor.chips(config, w, h) {
        circle(ui, c, r, color::with_alpha(color::bg(), 0.85));
        let text = match chip {
            Chip::Smaller => "-",
            Chip::Bigger => "+",
            Chip::Visibility => match shown {
                Some(Show::Ghost) => "Ghost",
                Some(Show::Off) => "Off",
                _ => "On",
            },
            Chip::Sneak => config.sneak.label(),
            Chip::Anchor if config.fixed_stick => "Fixed",
            Chip::Anchor => "Float",
            Chip::Delete => "Del",
        };
        label(ui, c, r, text, ink(1.0));
    }
    // The opacity slider: the selected control's, or everyone's.
    let ([x0, y], [x1, _]) = LayoutEditor::opacity_track(w, h);
    let value = editor.opacity(config);
    let u = layout.unit;
    ui.rounded(
        x0 / d,
        (y - 0.08 * u) / d,
        (x1 - x0) / d,
        0.16 * u / d,
        0.08 * u / d,
        color::with_alpha(color::bg(), 0.85),
    );
    ui.rounded(
        x0 / d,
        (y - 0.08 * u) / d,
        (x1 - x0) * value / d,
        0.16 * u / d,
        0.08 * u / d,
        color::ACCENT,
    );
    circle(ui, [x0 + (x1 - x0) * value, y], 0.28 * u, ink(1.0));
    let whose = match editor.selected {
        Some(Target::Stick) => "Move".to_owned(),
        Some(Target::Button(b)) => b.label().to_owned(),
        Some(target @ Target::Extra(_)) => face(target).0,
        None => "all".to_owned(),
    };
    ui.text_centered(
        Face::Semibold,
        12.0,
        (x0 + x1) / 2.0 / d,
        (y - 0.75 * u) / d,
        ink(1.0),
        &format!("Opacity ({whose}): {:.0}%", value * 100.0),
    );
    for (action, c, r) in LayoutEditor::bar(w, h) {
        let fill = match action {
            EditorAction::Done => color::with_alpha(color::ACCENT, 0.9),
            EditorAction::Reset
            | EditorAction::Add
            | EditorAction::Movement
            | EditorAction::Interact
            | EditorAction::Vibrate
            | EditorAction::Gyro
            | EditorAction::ThreeFingers => color::with_alpha(color::bg(), 0.85),
        };
        circle(ui, c, r, fill);
        let text = match action {
            EditorAction::Done => "Done",
            EditorAction::Reset => "Reset",
            EditorAction::Add => "Add",
            // The movement control picked (a press switches it): auto is the D-pad where the
            // stick moves as the keys.
            EditorAction::Movement => match config.dpad {
                Some(true) => "D-pad",
                Some(false) => "Stick",
                None => "Auto",
            },
            // What a tap and a press act on: what is touched, or the crosshair's.
            EditorAction::Interact => config.interact.label(),
            EditorAction::Vibrate if config.vibrate => "Vib on",
            EditorAction::Vibrate => "Vib off",
            EditorAction::Gyro if config.gyro => "Gyro on",
            EditorAction::Gyro => "Gyro off",
            EditorAction::ThreeFingers if config.three_fingers => "3-tap on",
            EditorAction::ThreeFingers => "3-tap off",
        };
        label(ui, c, r, text, ink(1.0));
    }
}

impl crate::game::ClientGame<'_> {
    /// The pointer the options draw with. On the touch screen there is none once the finger
    /// lifts, and the widget it tapped keeps no focus: neither its highlight nor its tooltip stays
    /// where the finger was, over the buttons beside it.
    pub(super) fn options_pointer(
        &self,
        ui: &mut sunrise_client::options_ui::OptionsUi,
    ) -> (f32, f32) {
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            // The port tracks its finger/virtual mouse in TouchUi; release clears direct-touch
            // hover there. The legacy touch.pointer is always idle in this path.
            return self.client.cursor;
        }
        if self.touch_shown() && !self.client.touch.pointer.down() {
            ui.drop_pointer_focus();
            return (-10_000.0, -10_000.0);
        }
        self.client.cursor
    }

    /// The player plays with a touch screen: a touch was seen, and on Android no keyboard, mouse
    /// or controller took over since (game/input_mode.rs).
    pub(super) fn has_touch(&self) -> bool {
        (cfg!(target_os = "android") || self.client.touch.seen) && self.touch_shown()
    }
    fn touch_playing(&self, lp: &crate::game::ClientTurn) -> bool {
        self.client.screen == Screen::Playing
            && self.client.title.0.is_none()
            && lp.common.pl.player.is_some()
            && !self.over_world_screen()
    }

    /// A screen drawn over the world without leaving the playing screen: the sign editor, a
    /// book, a command block, a dialog. Fingers are a pointer there, as on any other screen.
    fn over_world_screen(&self) -> bool {
        self.client.sign_edit.is_some()
            || self.client.book.is_some()
            || self.client.command_block_screen.0.is_some()
            || self.client.server_packs.0.prompting()
            || self.dialog_open()
    }

    /// A screen opened in a world that the back key or the close button leaves.
    fn touch_closable(&self) -> bool {
        self.client.title.0.is_none()
            && (!matches!(self.client.screen, Screen::Playing | Screen::Dead)
                || self.over_world_screen())
    }

    /// The touch controls turn the view as a grabbed pointer does (mouse.rs).
    pub(super) fn touch_turns(&self) -> bool {
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            return self.client.touch.live
                && self.touch_shown()
                && self.client.mobile.controls.editor.is_none()
                && !self.client.mobile.ui.floating_menu;
        }
        self.client.touch.live && self.client.touch.editor.is_none()
    }

    pub(super) fn touch_size(&self) -> [u32; 2] {
        self.client.window.0.as_ref().map_or([1, 1], |w| {
            let s = w.inner_size();
            [s.width.max(1), s.height.max(1)]
        })
    }

    fn touch_layout(&self) -> Layout {
        let [w, h] = self.touch_size();
        // The scale the HUD is drawn at, which the GUI Scale option only caps.
        let scale = HudBatch::new(
            [w, h],
            sunrise_client::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        )
        .scale;
        let mut layout = match &self.client.touch.config {
            Some(config) => Layout::from_config(config, w as f32, h as f32, scale),
            None => Layout::new(w as f32, h as f32, scale),
        };
        layout.dpad = self.touch_dpad();
        layout
    }

    /// Whether the D-pad moves the player: as the layout picked, else when the stick moves as the
    /// keys on this server (their eight directions on screen).
    fn touch_dpad(&self) -> bool {
        let picked = self.client.touch.config.as_ref().and_then(|c| c.dpad);
        picked.unwrap_or(self.remote_stick_mode() == Some(ServerStick::Keys))
    }

    /// Taps and presses on the view act on what is under the finger now: tap to interact, the
    /// touch controls in play, in first person (the ray goes through the finger from the eyes).
    pub(super) fn touch_taps(&self) -> bool {
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            return self.client.touch.live
                && self.touch_shown()
                && !self.client.mobile.controls.crosshair()
                && self.client.mobile.controls.editor.is_none()
                && self.client.camera_type.is_first_person();
        }
        self.client.touch.live
            && self.client.touch.editor.is_none()
            && self.touch_shown()
            && self.client.camera_type.is_first_person()
            && self
                .client
                .touch
                .config
                .as_ref()
                .is_none_or(|c| c.interact == Interact::Tap)
    }

    /// The window pixel tap to interact aims through: a finger that may still tap or holds, or
    /// a tap whose click is still held.
    fn touch_aim_point(&self) -> Option<[f32; 2]> {
        if !self.touch_taps() {
            return None;
        }
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            return self
                .client
                .mobile
                .controls
                .aim
                .or(self.client.mobile.touch_aim)
                .map(|p| {
                    let [w, h] = self.touch_size();
                    [p[0] * w as f32, p[1] * h as f32]
                });
        }
        if !self.touch_taps() {
            return None;
        }
        self.client.touch.controls.aim().or_else(|| {
            self.client
                .touch
                .tapped
                .filter(|(until, _)| Instant::now() < *until)
                .map(|(_, p)| p)
        })
    }

    /// The unit ray from the eyes through the finger on the screen (the camera's own projection:
    /// its vertical field of view and the window's shape), for [`ClientGame::aim`] and the stored
    /// pick (`refresh_client_pick`).
    pub(in crate::game) fn touch_aim_dir(&self, lp: &crate::game::ClientTurn) -> Option<[f64; 3]> {
        let p = self.touch_aim_point()?;
        let fov = self.client.locator_camera?.3;
        let [w, h] = self.touch_size().map(f64::from);
        let (sx, sy) = (
            2.0 * f64::from(p[0]) / w - 1.0,
            1.0 - 2.0 * f64::from(p[1]) / h,
        );
        let t = (f64::from(fov).to_radians() / 2.0).tan();
        let forward =
            glam::DVec3::from_array(super::view_vector(lp.common.pl.yaw, lp.common.pl.pitch));
        let yaw = f64::from(lp.common.pl.yaw).to_radians();
        // The screen's right (yaw 0 faces +z, its right is -x) and up.
        let right = glam::DVec3::new(-yaw.cos(), 0.0, -yaw.sin());
        let up = right.cross(forward);
        let dir = forward + right * (sx * t * w / h) + up * (sy * t);
        Some(dir.normalize().to_array())
    }

    /// The look along [`ClientGame::touch_aim_dir`] (yaw near the player's own): what the server is
    /// told the player looks at and places with while a finger aims, so a block or mob acted on
    /// off the crosshair is in view to it (and its anticheat).
    pub(super) fn touch_aim_rotation(&self, lp: &crate::game::ClientTurn) -> Option<(f32, f32)> {
        let [x, y, z] = self.touch_aim_dir(lp)?;
        let yaw = (-x).atan2(z).to_degrees() as f32;
        let pitch = (-y).clamp(-1.0, 1.0).asin().to_degrees() as f32;
        let turn = (yaw - lp.common.pl.yaw).rem_euclid(360.0);
        let turn = if turn > 180.0 { turn - 360.0 } else { turn };
        Some((lp.common.pl.yaw + turn, pitch))
    }

    /// A block, with no mob before it, under the finger (or the crosshair), that a press breaks:
    /// a content mod's crank too, which a tap turns (game/kinetics.rs).
    fn touch_on_block(&self, lp: &mut crate::game::ClientTurn) -> bool {
        self.pick_entity_hit(lp).is_none() && self.pick(lp).is_some()
    }

    /// Tap to interact has no crosshair, and outlines a block only while a finger aims at it.
    pub(super) fn touch_hides_crosshair(&self, lp: &crate::game::ClientTurn) -> bool {
        self.touch_taps()
            && !self
                .held(&lp.common)
                .into_iter()
                .chain(lp.common.pl.offhand.as_ref())
                .any(|s| sunrise_client::android_controls::projectile_crosshair(&s.item))
    }
    pub(super) fn touch_hides_outline(&self) -> bool {
        self.touch_taps() && self.touch_aim_point().is_none()
    }

    /// A short buzz of the phone (Bedrock's "Vibrate when breaking blocks" and "when splitting
    /// items"): while the touch screen plays and the layout leaves vibration on. Only the client's
    /// game buzzes: the integrated server's breaks the same block (`player_break_block`) with
    /// controls it never loaded, so their default left the phone buzzing with vibration off.
    pub(super) fn touch_vibrate(&self, millis: u32) {
        if !self.options.execution_role.is_client() {
            return;
        }
        #[cfg(target_os = "android")]
        let on = self.client.mobile.controls.settings.vibrate;
        #[cfg(not(target_os = "android"))]
        let on = self.client.touch.config.as_ref().is_none_or(|c| c.vibrate);
        if !on || !self.has_touch() {
            return;
        }
        #[cfg(target_os = "android")]
        crate::android::vibrate(millis);
        #[cfg(not(target_os = "android"))]
        let _ = millis;
    }

    /// Once a frame: aiming by turning the phone, while the layout asks for it and the touch
    /// controls play (the sensor is listened to only then). Its turn goes on the view as the
    /// mouse's would (`Entity.turn`).
    pub(in crate::game) fn touch_gyro(&mut self, lp: &mut crate::game::ClientTurn) {
        #[cfg(target_os = "android")]
        let wanted = self.client.touch.live
            && self.client.mobile.controls.editor.is_none()
            && self.has_touch()
            && self.client.mobile.controls.settings.gyroscope;
        #[cfg(not(target_os = "android"))]
        let wanted = self.client.touch.live
            && self.client.touch.editor.is_none()
            && self.has_touch()
            && lp.common.pl.player.is_some()
            && self.client.touch.config.as_ref().is_some_and(|c| c.gyro);
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            if wanted != self.client.touch.gyro_on {
                // A phone without a gyroscope says so; it is not asked again until the next change.
                let started = crate::android::gyroscope(wanted);
                self.client.touch.gyro_on = wanted;
                if wanted && !started {
                    log::info!("Sunrise: no gyroscope to aim with");
                }
            }
            if !wanted {
                return;
            }
            let Some([x, y, rotation]) = crate::android::take_gyro() else {
                return;
            };
            let [yaw, pitch] = touch::gyro_turn([x, y], rotation as i32)
                .map(|v| v * self.client.mobile.controls.settings.gyro_sensitivity);
            if yaw == 0.0 && pitch == 0.0 {
                return;
            }
            let mut turn = sunrise_client::mouse::Rotation {
                x_rot: lp.common.pl.pitch,
                y_rot: lp.common.pl.yaw,
                x_rot_o: lp.common.pl.pitch,
                y_rot_o: lp.common.pl.yaw,
            };
            turn.turn(f64::from(yaw / 0.15), f64::from(pitch / 0.15));
            lp.common.pl.yaw = turn.y_rot;
            lp.common.pl.pitch = turn.x_rot;
        }
        #[cfg(not(target_os = "android"))]
        {
            self.client.touch.gyro_on = wanted;
        }
    }

    fn touch_layout_path() -> Result<std::path::PathBuf> {
        Ok(std::env::current_dir()?.join(LAYOUT_FILE))
    }

    fn save_touch_layout(&self) {
        let Some(config) = &self.client.touch.config else {
            return;
        };
        let saved =
            Self::touch_layout_path().and_then(|path| Ok(std::fs::write(path, config.to_json())?));
        if let Err(e) = saved {
            log::warn!("Sunrise: the touch layout was not saved: {e}");
        }
    }

    /// A touch event; true when it was taken (the caller passes the rest on).
    pub(super) fn touch_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        id: WindowId,
        event: &WindowEvent,
    ) -> bool {
        let WindowEvent::Touch(t) = event else {
            return false;
        };
        // Calibrate... holds the camera: no finger moves it until it ends (Back stops it).
        if self.perf_calibrating() {
            return true;
        }
        self.client.touch.seen = true;
        // The touch controls come back with a touch after a keyboard, a mouse or a controller.
        self.input_used(lp, InputMode::Touch);
        self.client.last_input = Instant::now();
        // The offer of the Starling folder, over the title, takes the touches while it shows.
        #[cfg(target_os = "android")]
        if self.files_offer_touch(t)
            || self.update_offer_touch(t)
            || self.native_builds_touch(t)
            || self.catalog_touch(lp, t)
        {
            return true;
        }
        let p = [t.location.x as f32, t.location.y as f32];
        if t.phase == TouchPhase::Started {
            self.client.touch.tap_from = Some(p);
            self.client.touch.tap_screen = Some(self.screen_mark());
        }
        // The chat bar: a tap is its key, and the finger stays the bar's until it lifts.
        if t.phase == TouchPhase::Started
            && let Some(i) = self.chat_bar_at(p)
        {
            self.client.touch.chat_key = Some((i, Instant::now()));
            self.client.touch.chat_finger = Some(t.id);
            match CHAT_KEYS.get(i) {
                Some(&key) => {
                    let _ = self.touch_key_tap(key);
                }
                None => self.chat_paste(),
            }
            return true;
        }
        if self.client.touch.chat_finger == Some(t.id) {
            if matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.client.touch.chat_finger = None;
            }
            return true;
        }
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            self.mobile_touch(lp, t, event_loop, id);
            return true;
        }
        // The extra buttons: held while a finger is on them.
        if t.phase == TouchPhase::Started
            && let Some((id, bind)) = self.extra_button_at(lp, p)
        {
            self.client
                .touch
                .extra_keys
                .push((t.id, id.clone(), bind.clone()));
            self.extra_button(lp, &id, &bind, true);
            return true;
        }
        if let Some(i) = self
            .client
            .touch
            .extra_keys
            .iter()
            .position(|(f, ..)| *f == t.id)
        {
            if matches!(t.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                let (_, id, bind) = self.client.touch.extra_keys.remove(i);
                self.extra_button(lp, &id, &bind, false);
            }
            return true;
        }
        if self.client.touch.editor.is_some()
            && (self.touch_playing(lp) || self.client.title.0.is_some())
        {
            let [w, h] = self.touch_size();
            let config = self
                .client
                .touch
                .config
                .get_or_insert_with(LayoutConfig::default);
            let editor = self.client.touch.editor.as_mut().unwrap();
            let action = editor.event(config, w as f32, h as f32, t.id, t.phase, p);
            if matches!(action, Some(EditorAction::Done | EditorAction::Add)) {
                self.client.touch.editor = None;
                self.save_touch_layout();
            }
            if action == Some(EditorAction::Add) {
                self.open_options_at(
                    lp,
                    self.client.title.0.is_some(),
                    sunrise_client::options_ui::Page::Controls,
                );
                self.open_custom_buttons();
                self.client
                    .chat_ui
                    .options
                    .add_custom_button(&mut self.client.settings);
            }
            return true;
        }
        let layout = self.touch_layout();
        if t.phase == TouchPhase::Started
            && !self.client.touch.pointer.down()
            && self.touch_closable()
            && layout.close_at(p)
        {
            let _ = self.touch_key_tap(KeyCode::Escape);
            return true;
        }
        if !self.touch_playing(lp)
            && !self.client.touch.pointer.owns(t.id)
            && self.slot_touch_event(lp, event_loop, id, t)
        {
            self.keyboard_after_tap(lp, t, p);
            return true;
        }
        // The mouse finger stays the mouse until it lifts, even if the screen closed under it.
        if !self.touch_playing(lp) || self.client.touch.pointer.owns(t.id) {
            let slop = touch::slop(layout.width, layout.height);
            self.touch_menu_pointer(lp, event_loop, id, t, p, slop);
            return true;
        }
        self.client.touch.controls.three_fingers = self
            .client
            .touch
            .config
            .as_ref()
            .is_some_and(|c| c.three_fingers);
        let actions = self
            .client
            .touch
            .controls
            .event(&layout, t.id, t.phase, p, Instant::now());
        self.touch_apply(lp, actions);
        true
    }

    #[cfg(target_os = "android")]
    pub(super) fn touch_menu_owns(&self, id: u64) -> bool {
        self.client.touch.pointer.owns(id)
    }

    pub(super) fn touch_menu_pointer(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        events: &dyn EventLoopCtl,
        id: WindowId,
        t: &winit::event::Touch,
        p: [f32; 2],
        slop: f32,
    ) {
        // A scrollbar drags like a mouse. A list button only activates on a tap,
        // and a list slider only takes a tap or a clearly horizontal drag.
        if t.phase == TouchPhase::Started && !self.client.touch.pointer.down() {
            if self.on_scrollbar(p) {
                self.client.touch.pointer.prefer_drag();
            } else if self.on_options_button(p) {
                self.client.touch.pointer.prefer_scroll();
            } else if self.on_options_slider(p) {
                self.client.touch.pointer.prefer_slider();
            }
        }
        let gui_scale =
            HudBatch::new(self.touch_size(), self.client.settings.gui_scale_inputs()).scale;
        self.client.touch.pointer.set_gui_scale(
            gui_scale,
            self.client.settings.mouse_wheel_sensitivity as f32,
        );
        for mouse in self.client.touch.pointer.event(t, slop, Instant::now()) {
            self.handle_window_event(lp, events, id, mouse, InputOrigin::User);
        }
        self.keyboard_after_tap(lp, t, p);
    }

    /// The catalog is only on Android (`mod_catalog`): elsewhere Back has none to close.
    #[cfg(not(target_os = "android"))]
    fn catalog_back(&mut self) -> bool {
        false
    }

    /// Android's back key: Escape (pause, close a screen), or Done in the layout editor.
    pub(super) fn touch_back_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event: &KeyEvent,
    ) -> bool {
        #[cfg(target_os = "android")]
        if self.mobile_back_key(lp, event) {
            return true;
        }
        #[cfg(not(target_os = "android"))]
        let _ = lp;
        if event.logical_key != Key::Named(NamedKey::BrowserBack) {
            return false;
        }
        if event.state == ElementState::Pressed && !event.repeat {
            if self.catalog_back() {
                // The catalog closes, and the page it was opened from stays.
            } else if self.client.touch.editor.take().is_some() {
                self.save_touch_layout();
            } else {
                let _ = self.touch_key_tap(KeyCode::Escape);
            }
        }
        true
    }

    /// Once per loop iteration, before the pads are read.
    pub(super) fn touch_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
    ) {
        self.touch_keys_flush(lp, event_loop);
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            self.client.touch.live = self.touch_playing(lp);
            self.mobile_frame(lp, event_loop);
            self.touch_slots_frame(lp, event_loop, Instant::now());
            self.touch_keyboard_frame(lp);
            return;
        }
        let now = Instant::now();
        if self.client.touch.config.is_none() {
            let text = Self::touch_layout_path()
                .ok()
                .and_then(|path| std::fs::read_to_string(path).ok());
            self.client.touch.config =
                Some(text.map_or_else(LayoutConfig::default, |t| LayoutConfig::from_json(&t)));
        }
        // The mods' buttons, where the player put them (or their mods do).
        if self.touch_shown() {
            let (faces, offered): (Vec<_>, Vec<_>) = self
                .custom_touch_buttons()
                .into_iter()
                .map(|(face, place)| {
                    let offer = (face.key.clone(), place, face.shape);
                    (face, offer)
                })
                .unzip();
            if let Some(config) = &mut self.client.touch.config
                && (!offered.is_empty() || config.extra.iter().any(|e| e.live))
            {
                config.offer(&offered);
            }
            self.client.touch.faces = faces;
        }
        self.touch_slots_frame(lp, event_loop, now);
        let live = self.touch_playing(lp);
        if self.client.touch.live && !live {
            // A screen opened over the world: let go of everything the fingers held.
            let actions = self.client.touch.controls.reset();
            self.touch_apply(lp, actions);
            self.custom_buttons_up(lp);
            if self.client.touch.editor.take().is_some() {
                self.save_touch_layout();
            }
        }
        self.client.touch.live = live;
        // Fingers resting on the controls send no events: still input for the idle frame cap
        // (Inactivity FPS Limit: AFK), as a held key would be.
        if self.client.touch.controls.touching() || self.client.touch.pointer.down() {
            self.client.last_input = now;
        }
        let actions = self.client.touch.controls.frame(now);
        self.touch_apply(lp, actions);
        if self.client.touch.use_until.is_some_and(|t| now >= t) {
            self.client.touch.use_until = None;
            self.client.pad.touch_trigger(0, 0.0);
        }
        if self.client.touch.attack_until.is_some_and(|t| now >= t) {
            self.client.touch.attack_until = None;
            self.client.pad.touch_trigger(1, 0.0);
        }
        if self.client.touch.tapped.is_some_and(|(t, _)| now >= t) {
            self.client.touch.tapped = None;
        }
        self.touch_gyro(lp);
        self.touch_keyboard_frame(lp);
    }

    /// Once a frame, with either set of touch controls: what a finger held still does on the
    /// screens with slots.
    fn touch_slots_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        event_loop: &dyn EventLoopCtl,
        now: Instant,
    ) {
        let Some(id) = self.client.window.0.as_ref().map(|w| w.id()) else {
            return;
        };
        self.client.touch.pointer.set_hold_presses(
            self.client.title.0.is_none()
                && matches!(self.client.screen, Screen::Inventory | Screen::Creative),
        );
        for mouse in self.client.touch.pointer.frame_events(now) {
            self.handle_window_event(lp, event_loop, id, mouse, InputOrigin::User);
        }
        self.slot_touch_frame(lp, event_loop, id);
    }

    fn touch_keyboard_frame(&mut self, lp: &mut crate::game::ClientTurn) {
        #[cfg(target_os = "android")]
        if self.mobile_keyboard_active() {
            return;
        }
        // The on-screen keyboard (its keys arrive as key events; on Android an editor behind it
        // holds the field, text_mirror.rs). The screens made for typing
        // (chat, sign, book, command block) open it with them; the other text fields on a tap on
        // them. Android shows it only to a focused window: back from the background, it is asked
        // for again once the focus is back.
        let context = self.text_context(lp);
        if context != self.client.touch.context {
            self.client.touch.context = context;
            self.client.touch.wanted = matches!(
                context,
                Some("chat" | "sign" | "book" | "command" | "mod" | "catalog")
            );
            // The finger that opened it lifts on the new screen: that is not a tap beside its field.
            if self.client.touch.wanted {
                self.client.touch.tap_from = None;
            }
        }
        #[cfg(target_os = "android")]
        if self.client.touch.keyboard {
            if crate::android::ime_height() > 0 {
                self.client.touch.ime_seen = true;
            } else if self.client.touch.ime_seen {
                // Put away with the back key: a tap on the field brings it back.
                self.client.touch.wanted = false;
                self.client.touch.ime_seen = false;
            }
        }
        let keyboard = self.touch_shown() && self.client.touch.wanted && self.client.focused;
        // On Android the keyboard's editor shows it (text_mirror.rs).
        #[cfg(target_os = "android")]
        if self.client.window.0.is_some() {
            self.android_keyboard(lp, keyboard);
        }
        #[cfg(not(target_os = "android"))]
        if keyboard != self.client.touch.keyboard
            && let Some(window) = &self.client.window.0
        {
            window.set_ime_allowed(keyboard);
        }
        if keyboard != self.client.touch.keyboard && self.client.window.0.is_some() {
            self.client.touch.keyboard = keyboard;
            self.client.touch.ime_seen = false;
        }
    }

    /// A tap decides the keyboard wherever it landed, a slot too: on the text field it comes up,
    /// beside it it goes away. A finger that moved (a list scrolling) leaves it as it is.
    /// True when the tap opened another screen (it decided nothing: see [`tap_opened_screen`]).
    pub(super) fn keyboard_after_tap(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        t: &winit::event::Touch,
        p: [f32; 2],
    ) -> bool {
        if t.phase != TouchPhase::Ended {
            return false;
        }
        let Some(from) = self.client.touch.tap_from.take() else {
            return false;
        };
        let landed = self.client.touch.tap_screen.take();
        let layout = self.touch_layout();
        let slop = touch::slop(layout.width, layout.height);
        if (p[0] - from[0]).hypot(p[1] - from[1]) >= slop {
            return false;
        }
        if tap_opened_screen(landed, self.screen_mark()) {
            // The screen it opened has a focused box (Create New World's name) that was not
            // tapped: nothing asks for the keyboard, and one up for the screen left goes.
            self.client.touch.wanted = false;
            self.client.touch.field_tap = None;
            return true;
        }
        let batch = self.interface_batch(self.touch_size());
        let gui = self.interface_point(p, batch.scale);
        self.client.touch.field_tap = Some([gui.0, gui.1]);
        let Some(context) = self.text_context(lp) else {
            return false;
        };
        let cursor = std::mem::replace(&mut self.client.cursor, gui);
        let on = self.on_text_field(lp);
        self.client.cursor = cursor;
        let lift = self.keyboard_height() as f32 / batch.scale;
        let wanted = keyboard_wanted_after_tap(
            context,
            on,
            gui.1 + lift >= batch.height - 16.0,
            self.client.touch.context,
            self.client.touch.wanted,
        );
        self.client.touch.wanted = wanted;
        // A tap that just focused the field (the options' boxes start without the focus): the frame
        // must not take it for a new screen's and put the keyboard away.
        if wanted {
            self.client.touch.context = Some(context);
            self.client.touch.keyboard_request = true;
        }
        false
    }

    /// What the screen shown is, for [`tap_opened_screen`].
    fn screen_mark(&self) -> ScreenMark {
        let title = self
            .client
            .title
            .0
            .as_ref()
            .map(|t| (t.mode.id(), t.preparing()));
        ScreenMark::new(&self.client.screen, title)
    }

    /// Whether a text field that holds the focus shows it: with fingers, while the keyboard is up.
    pub(super) fn text_caret_shown(&self) -> bool {
        !self.touch_shown() || self.client.touch.wanted
    }

    /// The text field shown now, by name: the chat, a sign, a book, a command block, the anvil's
    /// name, the creative and recipe searches, the title's forms, the options' searches, the
    /// world options' number boxes.
    /// Whether the keyboard opened for context was put away with its field still up.
    #[cfg(target_os = "android")]
    pub(super) fn keyboard_put_away(&self, context: &str) -> bool {
        self.client.touch.context == Some(context) && !self.client.touch.wanted
    }

    #[cfg(target_os = "android")]
    pub(super) fn touch_request_keyboard(&mut self, lp: &mut crate::game::ClientTurn) {
        self.client.touch.context = self.text_context(lp).or(Some("manual"));
        self.client.touch.wanted = true;
        self.client.touch.keyboard_request = true;
        self.android_keyboard(lp, true);
    }

    #[cfg(target_os = "android")]
    pub(super) fn touch_field_click(&mut self) {
        self.client.touch.field_tap = Some([self.client.cursor.0, self.client.cursor.1]);
    }

    /// Use the widget's focus report, not a list of screen names. Called after GUI drawing,
    /// so the very tap that focused a mod's EditBox can open the keyboard too.
    pub(super) fn touch_text_field(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        field: Option<[f32; 4]>,
    ) {
        self.client.touch.focused_field = field;
        if let Some([px, py]) = self.client.touch.field_tap.take()
            && let Some([x, y, w, h]) = field
            && px >= x
            && px < x + w
            && py >= y
            && py < y + h
        {
            #[cfg(target_os = "android")]
            self.touch_request_keyboard(lp);
        }
        #[cfg(not(target_os = "android"))]
        let _ = lp;
    }

    pub(super) fn widget_text_focused(&self) -> bool {
        self.client.touch.focused_field.is_some()
    }

    pub(super) fn text_context(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<&'static str> {
        #[cfg(target_os = "android")]
        if self.catalog_typing() {
            return Some("catalog");
        }
        // A server's dialog takes the input over whatever is under it (`text_field_focused`).
        if self.dialog_open() {
            return self.dialog_typing().then_some("dialog");
        }
        if self.client.screen == Screen::Chat {
            Some("chat")
        } else if self.client.sign_edit.is_some() {
            Some("sign")
        } else if matches!(
            self.client.book,
            Some(super::books::BookScreen::Edit { .. })
        ) {
            Some("book")
        } else if self.client.command_block_screen.0.is_some() {
            Some("command")
        } else if self.station_typing(lp) {
            Some("anvil")
        } else if self.client.screen == Screen::Creative
            && self.client.creative_screen.0.tab().search
        {
            Some("creative")
        } else if self.recipe_search_focused(lp) {
            Some("recipe")
        } else if self
            .client
            .title
            .0
            .as_mut()
            .is_some_and(|t| t.text_focused())
        {
            Some("title")
        } else if self.client.screen == Screen::Options
            && self.client.chat_ui.options.text_focused()
        {
            Some("options")
        } else if self.client.screen == Screen::WorldOptions && self.world_options_typing() {
            // The open world's game rules and the LAN port: boxes of digits.
            Some("world")
        } else if self.text_field_focused(lp) {
            // TextMirror supports richer selection sync for known fields.
            // All other fields supported by the normal IME path use the
            // native keyboard without adding a per-screen allowlist here.
            Some("native-field")
        } else if self.client.touch.context == Some("manual") && self.pad_in_menu() {
            // The optional Keys shortcut can request the native keyboard before a field is known.
            Some("manual")
        } else {
            None
        }
    }

    /// Whether the cursor (where a tap just landed) is on the text field shown now; None where
    /// the field's place is not known.
    pub(super) fn on_text_field(&mut self, lp: &mut crate::game::ClientTurn) -> Option<bool> {
        let (size, cursor) = (self.gui_size(), self.client.cursor);
        let inside = |r: [f32; 4]| {
            cursor.0 >= r[0] && cursor.0 < r[0] + r[2] && cursor.1 >= r[1] && cursor.1 < r[1] + r[3]
        };
        match self.text_context(lp)? {
            "title" => self
                .client
                .title
                .0
                .as_mut()
                .map(|t| t.text_field_at(cursor, size)),
            "options" => Some(
                self.client
                    .chat_ui
                    .options
                    .text_field_at(cursor.0, cursor.1),
            ),
            // The tap's click focused the box under it, or none.
            "world" => Some(self.world_options_typing()),
            "dialog" => Some(self.dialog_typing()),
            "native-field" => Some(match self.client.touch.focused_field {
                Some(rect) => inside(rect),
                None => self.text_field_focused(lp),
            }),
            context => self.text_field_rect(lp, context).map(inside),
        }
    }

    /// The text field's box in GUI pixels, a little larger for a finger, on the screens that
    /// draw one at a known place (vanilla's layouts).
    fn text_field_rect(&self, lp: &crate::game::ClientTurn, context: &str) -> Option<[f32; 4]> {
        let batch = self.interface_batch(self.touch_size());
        let w = batch.width;
        match context {
            // SignEditScreen and HangingSignEditScreen's board, around (w / 2, 90..125).
            "sign" => Some([w / 2.0 - 50.0, 60.0, 100.0, 110.0]),
            // BookEditScreen's page text, inside the 192x192 book at (w / 2 - 96, 2).
            "book" => Some([w / 2.0 - 66.0, 26.0, 132.0, 140.0]),
            // CommandBlockEditScreen's command box.
            "command" => Some([w / 2.0 - 150.0, 50.0, 300.0, 20.0]),
            // AnvilScreen's name box (62, 24), 103 wide.
            "anvil" => {
                let (ox, oy) = self.inventory_origin(lp, &batch);
                Some([ox + 60.0, oy + 21.0, 107.0, 16.0])
            }
            // CreativeModeInventoryScreen's search box (82, 6), 80 wide.
            "creative" => {
                let (ox, oy) = Self::creative_origin(&batch);
                Some([ox + 80.0, oy + 3.0, 86.0, 14.0])
            }
            _ => None,
        }
    }

    /// Whether a finger landing at window pixel `p` is on a scrollbar's track, which it should
    /// drag like a held mouse instead of scrolling the list.
    pub(super) fn on_scrollbar(&self, p: [f32; 2]) -> bool {
        let batch = self.interface_batch(self.touch_size());
        let (x, y) = self.interface_point(p, batch.scale);
        // A custom button's canvas: a finger paints, it doesn't scroll.
        if self.client.screen == Screen::Options
            && (self.client.chat_ui.options.painting()
                || self
                    .client
                    .chat_ui
                    .options
                    .wardrobe_preview_at((batch.width, batch.height), (x, y)))
        {
            return true;
        }
        // The title screen's player turns under the finger whichever way it moves.
        if self.on_title_player((x, y)) {
            return true;
        }
        if self.client.screen == Screen::Creative {
            let (ox, oy) = Self::creative_origin(&batch);
            return self
                .client
                .creative_screen
                .0
                .inside_scrollbar(x - ox, y - oy);
        }
        false
    }

    #[cfg(target_os = "android")]
    pub(super) fn on_wardrobe_preview(&self, p: [f32; 2]) -> bool {
        if self.client.screen != Screen::Options {
            return false;
        }
        let batch = self.interface_batch(self.touch_size());
        self.client.chat_ui.options.wardrobe_preview_at(
            (batch.width, batch.height),
            self.interface_point(p, batch.scale),
        )
    }

    /// Whether a finger landing at window pixel `p` is on a button of the options (a cycle button,
    /// a row of Video Settings), which a drag starting sideways would press: it only scrolls.
    fn on_options_button(&mut self, p: [f32; 2]) -> bool {
        if self.client.screen != Screen::Options {
            return false;
        }
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        let batch = self.interface_batch(size);
        let cursor = self.interface_point(p, batch.scale);
        self.client.chat_ui.options.list_button_at(
            &self.client.settings,
            (batch.width, batch.height),
            cursor,
        )
    }

    /// Whether a finger landing at window pixel `p` is on a slider of the settings pages, which
    /// it takes only moving clearly sideways (`TouchPointer::prefer_slider`).
    fn on_options_slider(&mut self, p: [f32; 2]) -> bool {
        if self.client.screen != Screen::Options {
            return false;
        }
        let size = self
            .client
            .renderer
            .0
            .as_ref()
            .map_or([1280, 720], |r| [r.config.width, r.config.height]);
        let batch = self.interface_batch(size);
        let cursor = self.interface_point(p, batch.scale);
        self.client.chat_ui.options.list_slider_at(
            &self.client.settings,
            (batch.width, batch.height),
            cursor,
        )
    }

    fn touch_apply(&mut self, lp: &mut crate::game::ClientTurn, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Stick(stick) => self.client.pad.touch_stick(stick),
                // Held as the left stick's click (key.sprint) while the stick sprints.
                Action::Sprint(on) => self.client.pad.touch_hold(Pad::LeftStick, on),
                // Relative motion as a grabbed mouse makes it (MouseHandler.onMove).
                Action::Look(dx, dy) => self.client.mouse.add_motion(dx as f64, dy as f64),
                Action::Press(Button::Jump) => self.client.pad.touch_hold(Pad::South, true),
                Action::Release(Button::Jump) => self.client.pad.touch_hold(Pad::South, false),
                Action::Press(Button::Attack) => self.client.pad.touch_trigger(1, 1.0),
                Action::Release(Button::Attack) => self.client.pad.touch_trigger(1, 0.0),
                // Held on a block it breaks it; on a mob or the air it is the right button
                // held (interact, eat, draw a bow), as Bedrock's press.
                Action::HoldStart(_) => {
                    self.client.touch.hold_uses = !self.touch_on_block(lp);
                    let trigger = if self.client.touch.hold_uses { 0 } else { 1 };
                    self.client.pad.touch_trigger(trigger, 1.0);
                }
                Action::HoldStop => {
                    let trigger = if self.client.touch.hold_uses { 0 } else { 1 };
                    self.client.touch.hold_uses = false;
                    self.client.pad.touch_trigger(trigger, 0.0);
                }
                Action::Press(Button::Use) => {
                    self.client.touch.use_until = None;
                    self.client.pad.touch_trigger(0, 1.0);
                }
                Action::Release(Button::Use) => self.client.pad.touch_trigger(0, 0.0),
                // Sneak holds the key itself, in its own mode (touch_sync_sneak); the pad's
                // buttons for the rest (docs/controllers.md).
                Action::Press(Button::Sneak) => {}
                Action::Press(Button::Inventory) => self.client.pad.touch_tap(Pad::North),
                Action::Press(Button::Chat) => self.client.pad.touch_tap(Pad::DPadRight),
                Action::Press(Button::Pause) => self.client.pad.touch_tap(Pad::Start),
                Action::Press(Button::Drop) => self.client.pad.touch_tap(Pad::East),
                Action::Press(Button::Offhand) => self.client.pad.touch_tap(Pad::West),
                Action::Press(Button::Camera) => self.client.pad.touch_tap(Pad::DPadUp),
                Action::Press(Button::Command) => {
                    // key.command: the chat opened with a slash.
                    let _ = self.touch_key_tap(KeyCode::Slash);
                }
                // F3 held as the key while the finger is on it (KeyboardHandler: its release
                // toggles the debug screen).
                Action::Press(Button::Debug) => {
                    self.client.physical_keys.insert(KeyCode::F3);
                    self.debug_key(lp, KeyCode::F3, KeyAction::Press);
                }
                Action::Release(Button::Debug) => {
                    self.client.physical_keys.remove(&KeyCode::F3);
                    self.debug_key(lp, KeyCode::F3, KeyAction::Release);
                }
                // A combination's key pressed and let go while F3 is held: KeyboardHandler runs it,
                // and F3's release then leaves the debug screen as it was.
                Action::DebugCombo(i) => {
                    let binding = touch::DEBUG_COMBOS[i].0;
                    if let Some(key) =
                        sunrise_client::keybinds::key_code(self.client.settings.keys.get(binding))
                    {
                        self.client.physical_keys.insert(key);
                        self.debug_key(lp, key, KeyAction::Press);
                        self.client.physical_keys.remove(&key);
                        self.debug_key(lp, key, KeyAction::Release);
                    }
                }
                // F3 is used now: its release leaves the debug screen as it was.
                Action::FunctionKeys => self.client.debug_keys.used_debug_key_as_modifier = true,
                Action::FunctionKey(i) => {
                    const KEYS: [KeyCode; touch::FUNCTION_KEYS.len()] = [
                        KeyCode::F1,
                        KeyCode::F2,
                        KeyCode::F4,
                        KeyCode::F5,
                        KeyCode::F6,
                        KeyCode::F7,
                        KeyCode::F8,
                        KeyCode::F9,
                        KeyCode::F10,
                        KeyCode::F11,
                        KeyCode::F12,
                    ];
                    let _ = self.touch_key_tap(KEYS[i]);
                }
                Action::Press(Button::Pick) => self.client.pad.touch_tap(Pad::DPadLeft),
                // Held as the pad's View (key.playerlist) while the finger is on it.
                Action::Press(Button::Players) => self.client.pad.touch_hold(Pad::Select, true),
                Action::Release(Button::Players) => self.client.pad.touch_hold(Pad::Select, false),
                Action::Release(_) => {}
                Action::Tap(p) => {
                    let now = Instant::now();
                    // Tap to interact aims where it landed while the click is held.
                    if self.touch_taps() {
                        self.client.touch.tapped = Some((now + USE_PULSE * 2, p));
                    }
                    // A mob under the finger is hit, as Bedrock's tap; the rest is used.
                    if self.touch_taps() && self.pick_entity_hit(lp).is_some() {
                        self.client.pad.touch_trigger(1, 1.0);
                        self.client.touch.attack_until = Some(now + USE_PULSE);
                    } else {
                        self.client.pad.touch_trigger(0, 1.0);
                        self.client.touch.use_until = Some(now + USE_PULSE);
                    }
                }
                Action::Slot(slot) => lp.common.pl.selected = slot,
                Action::ToggleStats => self.toggle_stats_overlay(),
                Action::EditLayout => self.open_touch_editor(lp),
            }
        }
        self.touch_sync_sneak(lp);
    }

    /// A toggle mapping (0 sneak, 1 sprint) held or let go by the touch controls: its state is the
    /// vanilla mapping's (Sunrise keeps the four `ToggleKeyMapping`s there). The Sneak button's
    /// hold counts for sneak whatever the key says.
    pub(in crate::game) fn touch_set_toggle(&mut self, slot: usize, down: bool) {
        let down = down || (slot == 0 && self.touch_sneaking());
        self.client
            .vanilla_mappings
            .toggle_state_mut(slot)
            .set_down(down, false);
    }

    /// Whether the touch Sneak button holds sneak now (`touch_set_toggle` adds it to the key's state).
    pub(super) fn touch_sneaking(&self) -> bool {
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            return self.mobile_sneak_held()
                || self
                    .client
                    .mobile
                    .controls
                    .state()
                    .held(sunrise_client::gamepad::Button::RightStick);
        }
        self.client.touch.sneaking
    }

    /// Hold or let go of sneak as the Sneak button says, in its mode and with the player's flight:
    /// only on the playing screen, as vanilla lets go of the keys under a screen and gives a
    /// toggled one back when it closes.
    fn touch_sync_sneak(&mut self, lp: &mut crate::game::ClientTurn) {
        let flying = lp.common.pl.player.as_ref().is_some_and(|p| p.flying);
        let mode = self
            .client
            .touch
            .config
            .as_ref()
            .map(|c| c.sneak)
            .unwrap_or_default();
        self.client.touch.controls.set_sneak(mode, flying);
        // The death screen: KeyMapping.resetToggleKeys when the player respawns.
        if self.client.screen == Screen::Dead {
            self.client.touch.controls.clear_sneak();
        }
        let sneaking = self.touch_playing(lp) && self.client.touch.controls.sneaking();
        // Also when something let go of the keys under it (the window losing focus).
        let lost = sneaking && !self.client.vanilla_mappings.toggle_state(0).is_down;
        if sneaking != self.client.touch.sneaking || lost {
            let pressed = sneaking && !self.client.touch.sneaking;
            self.client.touch.sneaking = sneaking;
            self.touch_set_toggle(0, false);
            // As a press of the key reaches the game (it gets a sleeper up).
            if pressed {
                let _ = self.key_pressed(lp, KeyCode::ShiftLeft, KeyCode::ShiftLeft);
            }
        }
    }

    pub(super) fn open_touch_editor(&mut self, lp: &mut crate::game::ClientTurn) {
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            self.mobile_open_editor(lp);
            return;
        }
        let actions = self.client.touch.controls.reset();
        self.touch_apply(lp, actions);
        self.client.touch.editor = Some(LayoutEditor::default());
    }

    /// The controls over the HUD while playing (or the layout editor), the close button over
    /// screens.
    pub(super) fn draw_touch(&self, lp: &crate::game::ClientTurn, batch: &mut HudBatch) {
        // Calibrate... shows nothing over the test world but its line above the hotbar.
        if self.perf_calibrating() {
            return;
        }
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            self.mobile_draw(lp, batch);
            return;
        }
        if !self.touch_shown() {
            return;
        }
        let (playing, closable) = (self.touch_playing(lp), self.touch_closable());
        // F1 hides the buttons with the HUD; they still work, and F3 held shows them again.
        if playing
            && self.client.chat_ui.hide_gui
            && !self.client.touch.controls.held(Button::Debug)
        {
            return;
        }
        // The editor also over the title, before a world.
        if !playing && !closable && self.client.touch.editor.is_none() {
            return;
        }
        let layout = self.touch_layout();
        let mut ui = Ui::new(&self.client.gui.atlas, batch, (-1.0, -1.0));
        // A mod's button: its plate, its icon or its label.
        let face_of = |key: &str| self.client.touch.faces.iter().find(|f| f.key == key);
        if closable {
            let (c, r) = layout.close;
            circle(&mut ui, c, r, color::with_alpha(color::bg(), 0.7));
            label(&mut ui, c, r, "X", ink(1.0));
        } else if let (Some(editor), Some(config)) =
            (&self.client.touch.editor, &self.client.touch.config)
        {
            let face = |target: Target| match target {
                Target::Button(b) => (self.control_face(b).label, None),
                Target::Extra(i) => {
                    let key = &config.extra[i].key;
                    let face = face_of(key);
                    (
                        face.map_or_else(|| key.clone(), |f| f.label.clone()),
                        face.and_then(|f| f.icon.clone()),
                    )
                }
                Target::Stick => (String::new(), None),
            };
            let shape = |b: Button| self.control_face(b).shape;
            let skin = |target: Target| match target {
                Target::Button(b) => self.control_face(b).skin.map(|(sprite, _)| sprite),
                Target::Stick if !layout.dpad => self.mod_sprite("starling:touch/stick"),
                Target::Extra(i) => {
                    let skin = face_of(&config.extra[i].key).and_then(|f| f.skin.as_ref());
                    skin.map(|(sprite, _)| sprite.clone())
                }
                Target::Stick => None,
            };
            draw_editor(&mut ui, &layout, config, editor, &face, &shape, &skin);
        } else {
            let (base, knob) = self
                .client
                .touch
                .controls
                .stick
                .unwrap_or((layout.stick_home, layout.stick_home));
            // A ghost stick shows only while a finger holds it.
            let a = if self.client.touch.controls.stick.is_some() {
                layout.stick_alpha.max(0.6)
            } else {
                layout.stick_alpha
            };
            // Starling's own look (packaging/touch), or a pack's, when the atlas has it.
            let skin = |name: &str| self.mod_sprite(&format!("starling:touch/{name}"));
            if layout.dpad {
                // Bedrock's D-pad: four arrows, the one held lit; the middle holds nothing yet.
                let a = layout.stick_alpha.max(0.35);
                let held = self.client.touch.controls.dpad;
                for (cell, c, half) in layout.dpad_buttons() {
                    let on = held == Some(cell);
                    let (text, name) = match cell {
                        [0, -1] => ("↑", "dpad_up"),
                        [-1, 0] => ("←", "dpad_left"),
                        [1, 0] => ("→", "dpad_right"),
                        _ => ("↓", "dpad_down"),
                    };
                    let lit = skin(&format!("{name}_pressed")).filter(|_| on);
                    if let Some(sprite) = lit.or_else(|| skin(name)) {
                        icon(&mut ui, &sprite, c, half, 1.0, a);
                        continue;
                    }
                    plate_of(
                        &mut ui,
                        Shape::Square,
                        c,
                        half,
                        if on { pressed(a) } else { plate(a) },
                    );
                    label(&mut ui, c, half, text, ink(a));
                }
            } else if a > 0.0 {
                // The knob half the frame's size, as Bedrock's (and Starling's own) sprites are.
                match (skin("stick"), skin("stick_knob")) {
                    (Some(ring), Some(top)) => {
                        icon(&mut ui, &ring, base, layout.stick_radius, 1.0, a);
                        icon(&mut ui, &top, knob, layout.stick_radius * 0.5, 1.0, a);
                    }
                    _ => {
                        circle(&mut ui, base, layout.stick_radius, plate(a));
                        circle(&mut ui, knob, layout.stick_radius * 0.5, pressed(a));
                    }
                }
            }
            // Where the finger aims (tap to interact), as Horizon Android's (Vasysik, MIT): a
            // white ring outlined dark, and while it breaks a block, a whole disc growing inside
            // it to the rim as the block cracks (its size, never its angle, shows the progress).
            if let Some(p) = self.touch_aim_point() {
                let rgba = sunrise_client::hud::rgba;
                let gui = ui.batch.scale;
                let radius = 16.0 * gui;
                ring_of(
                    &mut ui,
                    Shape::Round,
                    p,
                    radius + 0.7 * gui,
                    rgba(0, 0, 0, 110),
                );
                ring_of(&mut ui, Shape::Round, p, radius, rgba(255, 255, 255, 210));
                let breaking = self.client.touch.controls.holding() && !self.client.touch.hold_uses;
                let progress = lp.common.pl.mining.as_ref().map_or(0.0, |m| m.progress);
                let inner = (radius - 1.5 * gui).max(0.0) * progress.clamp(0.0, 1.0);
                if breaking && inner > 0.0 {
                    circle(&mut ui, p, inner, rgba(255, 255, 255, 90));
                    ring_of(&mut ui, Shape::Round, p, inner, rgba(255, 255, 255, 220));
                }
            }
            let sneaking = lp
                .common
                .pl
                .player
                .as_ref()
                .is_some_and(|p| p.shift_key_down);
            for (button, c, r, a) in &layout.buttons {
                if *a <= 0.0 {
                    continue;
                }
                let on = self.client.touch.controls.held(*button)
                    || (*button == Button::Sneak && sneaking);
                let face = self.control_face(*button);
                // A pack's button is drawn whole, else it is a plate with its label.
                if let Some((skin, lit)) = &face.skin {
                    let sprite = lit.as_ref().filter(|_| on).unwrap_or(skin);
                    icon(&mut ui, sprite, *c, *r, 1.0, *a);
                    continue;
                }
                let fill = if on { pressed(*a) } else { plate(*a) };
                plate_of(&mut ui, face.shape, *c, *r, fill);
                label(&mut ui, *c, *r, &face.label, ink(*a));
            }
            // F3 held: its combinations, for another finger or the F3 finger sliding onto one.
            if self.client.touch.controls.held(Button::Debug) {
                let other = self.client.touch.controls.function_keys;
                let chips = if other {
                    layout.function_chips()
                } else {
                    layout.debug_chips()
                };
                for (i, c, half) in chips {
                    let shape = Shape::Wide(half[0] / half[1]);
                    plate_of(
                        &mut ui,
                        shape,
                        c,
                        half[1],
                        color::with_alpha(color::bg(), 0.85),
                    );
                    label(
                        &mut ui,
                        c,
                        half[1] * 1.6,
                        if other {
                            touch::FUNCTION_KEYS[i]
                        } else {
                            touch::DEBUG_COMBOS.get(i).map_or("F keys", |c| c.1)
                        },
                        ink(1.0),
                    );
                }
            }
            // The player's own buttons, lit while held.
            for (i, c, r, a, shape) in &layout.extra {
                let extra = self
                    .client
                    .touch
                    .config
                    .as_ref()
                    .and_then(|c| c.extra.get(*i));
                let (Some(extra), true) = (extra.map(|e| e.key.clone()), *a > 0.0) else {
                    continue;
                };
                let Some(face) = face_of(&extra) else {
                    continue;
                };
                let on = self.client.touch.custom_down.contains(&extra);
                if let Some((skin, lit)) = &face.skin {
                    // One image for both: dimmed while held.
                    let held = if on && skin == lit { *a * 0.6 } else { *a };
                    icon(&mut ui, if on { lit } else { skin }, *c, *r, 1.0, held);
                    continue;
                }
                let fill = if on { pressed(*a) } else { plate(*a) };
                plate_of(&mut ui, *shape, *c, *r, fill);
                match (&face.icon, shape) {
                    (Some(sprite), Shape::Round | Shape::Square) => {
                        icon(&mut ui, sprite, *c, *r, 0.6, *a)
                    }
                    _ => label(&mut ui, *c, text_r(*shape, *r), &face.label, ink(*a)),
                }
            }
        }
        ui.finish();
    }

    /// Let go of everything the fingers held (the app went to the background, or the player took
    /// up a keyboard, a mouse or a controller).
    pub(super) fn touch_release_all(&mut self, lp: &mut crate::game::ClientTurn) {
        #[cfg(target_os = "android")]
        self.android_release_touch_keys(lp, true);
        let actions = self.client.touch.controls.reset();
        self.touch_apply(lp, actions);
        // No window events here: the screen gets them back when the app returns.
        let _ = self.client.touch.pointer.cancel();
        // The gyroscope rests in the background; the next frame that aims listens again.
        #[cfg(target_os = "android")]
        if std::mem::take(&mut self.client.touch.gyro_on) {
            crate::android::gyroscope(false);
        }
        // The system put the keyboard away: ask for it again when the chat is back.
        self.client.touch.keyboard = false;
    }

    /// The extra button under window pixel `p` while playing (not in the layout editor): its
    /// group, button id.
    fn extra_button_at(
        &self,
        lp: &crate::game::ClientTurn,
        p: [f32; 2],
    ) -> Option<(String, String)> {
        if !self.touch_playing(lp) || self.client.touch.editor.is_some() {
            return None;
        }
        let config = self.client.touch.config.as_ref()?;
        let i = self.touch_layout().extra_at(p)?;
        let (id, button) = config.extra.get(i)?.key.split_once(':')?;
        Some((id.to_owned(), button.to_owned()))
    }
    /// Whether the chat bar shows: the chat open on a touch screen.
    fn chat_bar_shown(&self) -> bool {
        self.client.screen == Screen::Chat && self.touch_shown()
    }
    /// The chat bar's buttons in GUI pixels (x, y, w, h): at the right, just above the text
    /// field (lifted with it over the keyboard, and out of a camera cutout's strip with it).
    fn chat_bar(&self, batch: &HudBatch) -> [[f32; 4]; 6] {
        let (w, h, gap) = (24.0, 16.0, 2.0);
        let y = batch.height - 14.0 - h - 2.0;
        let left = batch.width - 2.0 - 6.0 * w - 5.0 * gap;
        std::array::from_fn(|i| [left + i as f32 * (w + gap), y, w, h])
    }
    /// The chat bar's button under window pixel `p`.
    fn chat_bar_at(&self, p: [f32; 2]) -> Option<usize> {
        if !self.chat_bar_shown() {
            return None;
        }
        let batch = self.interface_batch(self.touch_size());
        let lift = self.keyboard_height() as f32 / batch.scale;
        let (x, y) = self.interface_point(p, batch.scale);
        let y = y + lift;
        self.chat_bar(&batch)
            .iter()
            .position(|r| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3])
    }
    /// The chat bar: vanilla buttons for ↑ ↓ Tab ← → and Paste, the one just tapped lit.
    pub(super) fn draw_chat_bar(&self, batch: &mut HudBatch) {
        if !self.chat_bar_shown() {
            return;
        }
        let atlas = &self.client.gui.atlas;
        let lit = self
            .client
            .touch
            .chat_key
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(150))
            .map(|(i, _)| i);
        let ink = sunrise_client::hud::rgba(255, 255, 255, 255);
        for (i, r) in self.chat_bar(batch).iter().enumerate() {
            let sprite = if lit == Some(i) {
                "widget/button_highlighted"
            } else {
                "widget/button"
            };
            sunrise_client::ui::nine_slice(batch, atlas, sprite, r[0], r[1], r[2], r[3], u32::MAX);
            let c = [(r[0] + r[2] / 2.0).floor(), (r[1] + r[3] / 2.0).floor()];
            match i {
                2 => {
                    let tw = HudBatch::text_width(atlas, "Tab");
                    batch.text(
                        atlas,
                        "Tab",
                        (c[0] - tw / 2.0).floor() + 1.0,
                        c[1] - 4.0,
                        ink,
                        true,
                    );
                }
                0 => arrow(batch, atlas, c, 0, ink),
                1 => arrow(batch, atlas, c, 1, ink),
                3 => arrow(batch, atlas, c, 2, ink),
                4 => arrow(batch, atlas, c, 3, ink),
                _ => clipboard(batch, atlas, c, ink),
            }
        }
    }
    /// How far the on-screen keyboard covers the window, in pixels (Android).
    fn keyboard_height(&self) -> u32 {
        #[cfg(target_os = "android")]
        if self.client.touch.keyboard {
            return crate::android::ime_height();
        }
        0
    }

    /// How far, in GUI pixels at `scale`, [`Self::lift_over_keyboard`] moves the chat up: what a
    /// point on the screen adds to its height to be where the chat lays it out (#245, #226).
    pub(in crate::game) fn chat_lift(&self, scale: f32) -> f32 {
        let height = self.keyboard_height();
        if self.client.screen != Screen::Chat || height == 0 || scale <= 0.0 {
            return 0.0;
        }
        height as f32 / scale
    }

    /// With the chat open over the on-screen keyboard, the HUD moves up above it. What reads the
    /// pointer over it takes [`Self::chat_lift`] back.
    pub(super) fn lift_over_keyboard(&self, batch: &mut HudBatch) {
        let height = self.keyboard_height();
        if self.client.screen != Screen::Chat || height == 0 {
            return;
        }
        let lift = self.chat_lift(batch.scale);
        for vertex in &mut batch.vertices {
            vertex.pos[1] -= lift;
        }
        for (_, blend) in &mut batch.blends {
            if let sunrise_client::hud::Blend::Depth(rect) = blend {
                rect[1] = rect[1].saturating_sub(height);
            }
        }
    }

    /// `touch-layout`: the layout, or open, close (saving) or reset its editor.
    /// `touch down|move|up|tap X Y [FINGER]`: a finger at a GUI pixel, as the touch screen's.
    pub(super) fn touch_input_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
        event_loop: &dyn EventLoopCtl,
    ) -> Result<Option<Value>> {
        if words.first() != Some(&"touch") {
            return Ok(None);
        }
        let number = |i: usize| -> Result<f64> {
            let word = words.get(i).ok_or("touch down|move|up|tap X Y [FINGER]")?;
            Ok(word
                .parse::<f64>()
                .map_err(|_| format!("{word} is not a number"))?)
        };
        let phases: &[TouchPhase] = match words.get(1).copied() {
            Some("down") => &[TouchPhase::Started],
            Some("move") => &[TouchPhase::Moved],
            Some("up") => &[TouchPhase::Ended],
            Some("tap") => &[TouchPhase::Started, TouchPhase::Ended],
            _ => return Err("touch down|move|up|tap X Y [FINGER]".into()),
        };
        let scale = HudBatch::new(
            self.touch_size(),
            sunrise_client::hud::GuiScale {
                requested: 0,
                unicode: false,
            },
        )
        .scale;
        let location = winit::dpi::PhysicalPosition::new(
            number(2)? * f64::from(scale),
            number(3)? * f64::from(scale),
        );
        let finger = if words.len() > 4 {
            number(4)? as u64
        } else {
            0
        };
        let id = self
            .client
            .window
            .0
            .as_ref()
            .map(|w| w.id())
            .ok_or("no window yet")?;
        for &phase in phases {
            let touch = winit::event::Touch {
                device_id: winit::event::DeviceId::dummy(),
                phase,
                location,
                force: None,
                id: finger,
            };
            self.handle_window_event(
                lp,
                event_loop,
                id,
                WindowEvent::Touch(touch),
                InputOrigin::User,
            );
        }
        Ok(Some(json!({ "ok": true, "screen": self.screen_label(lp) })))
    }

    pub(super) fn touch_command(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        words: &[&str],
    ) -> Result<Option<Value>> {
        if words.first() != Some(&"touch-layout") {
            return Ok(None);
        }
        #[cfg(target_os = "android")]
        if self.mobile_controls_enabled() {
            return self.mobile_layout_command(lp, words);
        }
        match words.get(1).copied() {
            None => {}
            Some("edit") => self.open_touch_editor(lp),
            Some("done") => {
                if self.client.touch.editor.take().is_some() {
                    self.save_touch_layout();
                }
            }
            Some("reset") => {
                self.client.touch.config = Some(LayoutConfig::default());
                self.save_touch_layout();
            }
            Some(other) => {
                return Err(format!("touch-layout takes edit, done or reset, not {other}").into());
            }
        }
        let config = self.client.touch.config.clone().unwrap_or_default();
        let layout: Value = serde_json::from_str(&config.to_json()).unwrap_or(Value::Null);
        Ok(Some(json!({
            "ok": true,
            "editing": self.client.touch.editor.is_some(),
            "selected": self.client.touch.editor.as_ref().and_then(|e| e.selected).map(|t| match t {
                Target::Stick => "stick".to_owned(),
                Target::Button(b) => b.id().to_owned(),
                Target::Extra(i) => config.extra.get(i).map_or_else(String::new, |e| e.key.clone()),
            }),
            "layout": layout,
        })))
    }

    /// A finger landed on or lifted from one of the layout's extra buttons: one of the player's
    /// own.
    fn extra_button(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: &str,
        bind: &str,
        finger: bool,
    ) {
        use sunrise_client::settings::CustomAction;
        if id != touch::CUSTOM_BUTTONS {
            return;
        }
        let held = format!("{id}:{bind}");
        let button = self
            .client
            .touch
            .config
            .as_ref()
            .and_then(|c| c.custom.iter().find(|b| b.id.to_string() == bind))
            .cloned();
        // A toggle flips with each press, and its finger lifting does nothing.
        let toggle = button.as_ref().is_some_and(|b| b.toggle);
        if toggle && !finger {
            return;
        }
        let on = if toggle {
            !self.client.touch.custom_down.contains(&held)
        } else {
            finger
        };
        self.client.touch.custom_down.retain(|k| *k != held);
        if on {
            self.client.touch.custom_down.push(held);
        }
        match button.map(|b| b.action) {
            Some(CustomAction::Send(line)) if finger => self.handle_chat_input(lp, &line),
            Some(action) => self.custom_key(lp, &action, on),
            None => {}
        }
    }

    /// The custom buttons on let go, as a screen opening lets go of every key.
    fn custom_buttons_up(&mut self, lp: &mut crate::game::ClientTurn) {
        for held in std::mem::take(&mut self.client.touch.custom_down) {
            let action = self.client.touch.config.as_ref().and_then(|c| {
                let id = held
                    .strip_prefix(touch::CUSTOM_BUTTONS)?
                    .strip_prefix(':')?;
                let button = c.custom.iter().find(|b| b.id.to_string() == id)?;
                Some(button.action.clone())
            });
            if let Some(action) = action {
                self.custom_key(lp, &action, false);
            }
        }
    }

    /// A custom button's key goes down or up.
    fn custom_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        action: &sunrise_client::settings::CustomAction,
        pressed: bool,
    ) {
        use sunrise_client::settings::CustomAction;
        let key = match action {
            CustomAction::Send(_) => return,
            CustomAction::Key(name) => {
                sunrise_client::keybinds::key_code(self.client.settings.keys.get(name))
            }
            CustomAction::Input(name) => sunrise_client::keybinds::key_code(name),
        };
        let Some(key) = key else { return };
        // F3 acts on its release, through its own handler (the game's F3 button too).
        if key == KeyCode::F3 {
            let state = if pressed {
                self.client.physical_keys.insert(key);
                KeyAction::Press
            } else {
                self.client.physical_keys.remove(&key);
                KeyAction::Release
            };
            self.debug_key(lp, key, state);
        } else if pressed {
            let _ = self.control_key_down(key);
        } else {
            self.control_key_up(key);
            self.client.keys.remove(&key);
            self.client.physical_keys.remove(&key);
        }
    }

    /// The drawing page's Import PNG: the system's picker, whose file comes through the inbox.
    pub(super) fn pick_button_image(&mut self, id: u32) {
        if sunrise_client::platform::pick_file() {
            self.client.touch.import_image = Some(id);
        } else {
            self.client
                .imports
                .say_failed("No file picker opened".into());
        }
    }

    /// The canvas waiting for the picture it asked for: what the inbox gets goes on it, whatever
    /// its size, and never through the imports. True while it waits; off the canvas it no longer
    /// does.
    pub(super) fn button_image_wait(&mut self) -> bool {
        if self.client.touch.import_image.is_none() {
            return false;
        }
        if self.client.screen != Screen::Options || !self.client.chat_ui.options.painting() {
            self.client.touch.import_image = None;
            return false;
        }
        let Some(picture) = sunrise_client::import::take_picture() else {
            return true;
        };
        self.client.touch.import_image = None;
        match picture {
            Ok((w, h, pixels)) => {
                self.client
                    .chat_ui
                    .options
                    .import_button_image(w, h, &pixels);
                self.client
                    .imports
                    .say("Picture imported", "On the canvas: Done keeps it".into());
            }
            Err(e) => self.client.imports.say_failed(e),
        }
        true
    }

    /// The Custom Buttons page opened: it shows what the layout has.
    pub(super) fn open_custom_buttons(&mut self) {
        let config = self.client.touch.config.as_ref();
        self.client.settings.custom_buttons = config.map(|c| c.custom.clone()).unwrap_or_default();
    }

    /// The page changed the player's buttons: the layout takes them, and forgets the places of
    /// those that went.
    pub(super) fn save_custom_buttons(&mut self) {
        let buttons = self.client.settings.custom_buttons.clone();
        let config = self
            .client
            .touch
            .config
            .get_or_insert_with(LayoutConfig::default);
        config.set_custom(buttons);
        self.save_touch_layout();
    }

    /// A key press and release from the touch side (the back key, the close button).
    fn touch_key_tap(&mut self, key: KeyCode) -> Result<()> {
        self.control_key_tap(key);
        self.client.keys.remove(&key);
        self.client.physical_keys.remove(&key);
        Ok(())
    }
}

/// A custom button's size until it is placed, on a window this big.
pub(super) fn custom_button_size(w: f32, h: f32) -> f32 {
    let scale = HudBatch::new(
        [w as u32, h as u32],
        sunrise_client::hud::GuiScale {
            requested: 0,
            unicode: false,
        },
    )
    .scale;
    WIDE_HEIGHT / 2.0 * scale / touch::unit(w, h)
}

impl crate::game::ClientGame<'_> {
    /// The atlas key of a GUI sprite: `<namespace>:my_icon` (a content mod's or a pack's,
    /// `assets/<namespace>/textures/gui/sprites/my_icon.png`) or a plain path.
    pub(super) fn mod_sprite(&self, sprite: &str) -> Option<String> {
        let atlas = &self.client.gui.atlas;
        let (ns, path) = sprite.split_once(':').unwrap_or(("minecraft", sprite));
        [
            format!("gui/sprites/{path}"),
            format!("{ns}:gui/sprites/{path}"),
            sprite.to_owned(),
        ]
        .into_iter()
        .filter(|k| ns == "minecraft" || !k.starts_with("gui/"))
        .find(|k| atlas.sprites.contains_key(k))
    }

    /// The player's own buttons on the touch controls: wide, what they do on them, in a column
    /// until they are placed.
    pub(super) fn custom_touch_buttons(&self) -> Vec<(ModFace, touch::Place)> {
        let Some(config) = &self.client.touch.config else {
            return Vec::new();
        };
        let [w, h] = self.touch_size();
        let size = custom_button_size(w as f32, h as f32);
        config
            .custom
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let label: String = b.label().chars().take(14).collect();
                let width = HudBatch::text_width(&self.client.gui.atlas, &label) + 10.0;
                let sprite = |name: &str| self.mod_sprite(&format!("starling:touch/{name}"));
                let own = |slot: u32| sprite(&format!("own_{slot}"));
                let icon = |end: &str| {
                    let icon = b.icon.as_deref()?;
                    sprite(&format!("custom_{icon}{end}"))
                };
                let up = if b.image { own(b.id) } else { icon("") };
                // Its pressed image; else its own image, dim while pressed, or the icon's sprite.
                let down = if b.pressed {
                    own(sunrise_client::own_buttons::pressed_slot(b.id))
                } else if b.image {
                    own(b.id)
                } else {
                    icon("_pressed")
                };
                let skin = match (up, down) {
                    (Some(up), Some(down)) => Some((up, down)),
                    (None, Some(down)) => sprite("custom_blank").map(|up| (up, down)),
                    _ => None,
                };
                let face = ModFace {
                    key: format!("{}:{}", touch::CUSTOM_BUTTONS, b.id),
                    label,
                    icon: None,
                    shape: if skin.is_some() {
                        Shape::Square
                    } else {
                        Shape::Wide(width / WIDE_HEIGHT)
                    },
                    skin,
                };
                let place = touch::Place {
                    x: 0.5,
                    y: 0.25 + 0.1 * (i % 5) as f32,
                    size: if face.skin.is_some() { 0.5 } else { size },
                    show: Show::On,
                    opacity: 1.0,
                };
                (face, place)
            })
            .collect()
    }

    /// How one of the game's touch buttons looks now.
    pub(super) fn control_face(&self, button: Button) -> ControlFace {
        let name = button.id();
        let skin = self.mod_sprite(&format!("starling:touch/{name}")).map(|s| {
            let pressed = self.mod_sprite(&format!("starling:touch/{name}_pressed"));
            (s, pressed)
        });
        ControlFace {
            label: button.label().to_owned(),
            skin,
            shape: Shape::Round,
        }
    }
}

#[cfg(test)]
mod keyboard_tap_tests {
    use super::keyboard_wanted_after_tap as wanted;

    #[test]
    fn a_tap_beside_a_known_text_box_puts_the_keyboard_away_and_one_on_it_brings_it_back() {
        assert!(!wanted(
            "creative",
            Some(false),
            false,
            Some("creative"),
            true
        ));
        assert!(wanted(
            "creative",
            Some(true),
            false,
            Some("creative"),
            false
        ));
    }

    #[test]
    fn an_item_tapped_after_typing_in_the_recipe_search_puts_the_keyboard_away() {
        // The recipe book's search has no known place: with its keyboard up (`wanted`, for the
        // same context) any tap goes away from it; with it away the next tap opens it again.
        assert!(!wanted("recipe", None, false, Some("recipe"), true));
        assert!(wanted("recipe", None, false, Some("recipe"), false));
        assert!(wanted("recipe", None, false, None, false));
    }

    #[test]
    fn the_chat_keeps_the_keyboard_for_a_tap_on_its_line_only() {
        assert!(wanted("chat", Some(false), true, Some("chat"), true));
        assert!(!wanted("chat", Some(false), false, Some("chat"), true));
        assert!(wanted("chat", Some(false), false, Some("chat"), false));
    }

    /// The slot path of the phone's menus is the one a tap on an item takes (it does not reach
    /// `android_menu_touch`): it must decide the keyboard too, or an item tapped after typing in
    /// the recipe or creative search leaves the keyboard up.
    #[test]
    fn a_tap_on_a_slot_of_the_phones_menus_decides_the_keyboard() {
        let source = include_str!("../mobile_controls/mod.rs");
        let call = source
            .find("self.slot_touch_event(lp, events, id, t)")
            .expect("mobile_touch hands the menus' slots to slot_touch_event");
        let branch = &source[call..];
        let branch = &branch[..branch.find("return;").expect("the branch returns")];
        assert!(
            branch.contains("self.keyboard_after_tap("),
            "the slot branch of mobile_touch must call keyboard_after_tap before it returns"
        );
    }

    /// The phone's branch of `touch_frame` returns early: a finger held on a stack splits it only
    /// if that branch runs the slots' frame too (#786).
    #[test]
    fn the_phones_frame_runs_the_held_finger_on_a_slot() {
        let source = include_str!("mod.rs");
        let frame = source
            .find("pub(super) fn touch_frame(")
            .expect("touch_frame");
        let branch = &source[frame..];
        let branch = &branch[..branch.find("return;").expect("the phone's branch returns")];
        assert!(branch.contains("self.touch_slots_frame("));
    }
}

#[cfg(test)]
mod tap_screen_tests {
    use super::{Screen, ScreenMark, tap_opened_screen};

    #[test]
    fn a_tap_that_opens_create_world_is_not_a_tap_on_its_name_box() {
        let select = ScreenMark::new(&Screen::Playing, Some(("select_world", false)));
        let preparing = ScreenMark::new(&Screen::Playing, Some(("select_world", true)));
        let create = ScreenMark::new(&Screen::Playing, Some(("create_world", false)));
        // The title's button opens it at once (no saved worlds), or after the read it starts.
        assert!(tap_opened_screen(Some(select), create));
        assert!(tap_opened_screen(Some(select), preparing));
        // A tap on the screen that stays is a tap there; so is one with no landing recorded.
        assert!(!tap_opened_screen(Some(create), create));
        assert!(!tap_opened_screen(None, create));
    }

    #[test]
    fn a_tap_that_opens_a_game_screen_over_the_title_or_the_world_counts_too() {
        let world = ScreenMark::new(&Screen::Playing, None);
        let inventory = ScreenMark::new(&Screen::Inventory, None);
        assert!(tap_opened_screen(Some(world), inventory));
        assert!(!tap_opened_screen(Some(inventory), inventory));
    }
}
