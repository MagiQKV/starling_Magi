//! Other Android launchers' touch layouts, made GoyControl presets: Zalith Launcher 2's
//! (`control_layouts/*.json`) and the controlmap of MojoLauncher and PojavLauncher
//! (`controlmap/*.json`, which Mojo also writes as a zip of `layout.json` and its buttons'
//! pictures). Written from what the files hold, with none of either launcher's code.
//!
//! Each button becomes a custom button where it sat on a 20:9 phone ([`SCREEN`]), with its keys,
//! colours, corners and behaviour (toggle, pass-through, swipe, in game and in menus). A joystick
//! puts the Movement control in its place; a layout without one hides it, its WASD buttons
//! walking instead. A Pojav drawer's buttons are laid out open. What has no match here (Zalith's
//! layer and chat events and its hidden layers, Pojav's menu and show/hide-controls keys, keys
//! the game has no name for) is left out and counted.
use super::{Control, ControlStyle, CustomButton, JoystickStyle, Placement, Settings};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The phone the layouts are laid out on: 2400 x 1080 px at 2.75 px a dp (a 20:9 phone).
const SCREEN: [f32; 2] = [2400.0, 1080.0];
const DENSITY: f32 = 2.75;
/// A bigger file is no layout.
const MOST: u64 = 4 << 20;
/// The custom buttons a preset keeps (`Settings::sanitize`).
const MOST_BUTTONS: usize = Settings::MOST_CUSTOM_BUTTONS;

/// The launcher a layout is from, as its format tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Zalith,
    /// A controlmap of version 9, whose keys are Android's key codes.
    Mojo,
    /// A controlmap of version 8 or older, whose keys are GLFW's (Mojo's older ones too).
    Pojav,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::Zalith => "Zalith Launcher 2",
            Self::Mojo => "MojoLauncher",
            Self::Pojav => "PojavLauncher",
        }
    }
}

/// A layout made a preset, not yet saved.
#[derive(Clone, Debug)]
pub struct Converted {
    pub source: Source,
    /// The layout's own name, or its file's.
    pub name: String,
    pub settings: Settings,
    /// The buttons with nothing to do here.
    pub left_out: usize,
}

impl Converted {
    /// The preset in `controls/goycontrol/` of `game_home`: its file, and the name it shows (the
    /// layout's, numbered when a preset shows it already).
    pub fn save(&self, game_home: &Path) -> std::io::Result<(PathBuf, String)> {
        let style = ControlStyle::GoyControl;
        let name = Settings::unique_preset_name(game_home, style, &self.name);
        let id = Settings::allocate_unique_preset_id(game_home, style, &name);
        let mut preset = self.settings.clone();
        preset.control_style = style;
        preset.preset_id = id.clone();
        preset.active_profile = id.clone();
        preset.active_goy_preset = id.clone();
        preset.preset_name = name.clone();
        preset.sanitize();
        let path = Settings::system_dir(game_home, style).join(format!("{id}.json"));
        preset.save_to(&path)?;
        Ok((path, name))
    }
}

/// Whether the file at `path` is one of these layouts.
pub fn holds(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MOST)
        && std::fs::read(path)
            .ok()
            .and_then(|bytes| layout_json(&bytes))
            .is_some_and(|layout| source(&layout).is_some())
}

/// The layout in `bytes` (named `file_name`, without its extension) as a GoyControl preset.
pub fn convert(bytes: &[u8], file_name: &str) -> Result<Converted, String> {
    let layout = layout_json(bytes).ok_or("it is not a touch layout")?;
    let source = source(&layout)
        .ok_or("it is not a Zalith Launcher 2, MojoLauncher or PojavLauncher layout")?;
    let mut found = Found::default();
    let name = match source {
        Source::Zalith => zalith(&layout, &mut found),
        Source::Mojo | Source::Pojav => {
            pojav(&layout, &mut found);
            None
        }
    };
    let Found {
        mut buttons,
        stick,
        mut left_out,
    } = found;
    if buttons.is_empty() {
        return Err("none of its buttons has a key the game has".into());
    }
    left_out += buttons.len().saturating_sub(MOST_BUTTONS);
    buttons.truncate(MOST_BUTTONS);
    let name: String = name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| file_name.to_owned())
        .trim()
        .chars()
        .take(48)
        .collect();
    let mut settings = Settings::default_goycontrol();
    settings.custom_buttons = buttons;
    settings.preset_description = format!("Imported from {}", source.name());
    // Both launchers lay the whole layout out in the room a camera cutout leaves (#1370).
    settings.fit_cutout = true;
    // Mojo and Pojav: a tap on the world uses, a hold breaks (their gestures, on by default);
    // Zalith's are off by default, the world only turning the camera.
    settings.crosshair_gestures = source != Source::Zalith;
    settings.button_visibility[Control::Move as usize] = match stick {
        Some(Stick {
            center,
            side,
            floating,
            style,
        }) => {
            for row in &mut settings.layouts {
                let place = &mut row[Control::Move as usize];
                place.center = center;
                place.size = side;
            }
            settings.dynamic_joystick = floating;
            if let Some(style) = style {
                settings.joystick_style = style;
            }
            1
        }
        None => 2,
    };
    settings.sanitize();
    // The name goes on as it is saved (`Converted::save`): a preset still called "default" is
    // named "Default".
    Ok(Converted {
        source,
        name,
        settings,
        left_out,
    })
}

/// What a layout's lists gave.
#[derive(Default)]
struct Found {
    buttons: Vec<CustomButton>,
    stick: Option<Stick>,
    left_out: usize,
}

/// A layout's first joystick as the Movement control holds it.
struct Stick {
    /// Its ring's centre, in fractions of the screen.
    center: [f32; 2],
    /// Its ring's width, a fraction of the screen's height.
    side: f32,
    /// It starts where the thumb lands (Mojo's not `absolute`); Zalith's never moves.
    floating: bool,
    /// Its colours, where the layout keeps them (Mojo and Pojav; Zalith keeps them in its settings).
    style: Option<JoystickStyle>,
}

impl Found {
    fn add(&mut self, button: Option<CustomButton>) {
        match button {
            Some(button) => self.buttons.push(button),
            None => self.left_out += 1,
        }
    }
}

/// The layout in a file's bytes: its JSON, or the `layout.json` of Mojo's zip.
fn layout_json(bytes: &[u8]) -> Option<Value> {
    if bytes.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
        let mut entry = archive.by_name("layout.json").ok()?;
        let mut json = Vec::new();
        (&mut entry).take(MOST).read_to_end(&mut json).ok()?;
        return serde_json::from_slice(&json).ok();
    }
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if text.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    serde_json::from_slice(text).ok()
}

fn source(layout: &Value) -> Option<Source> {
    if layout.get("editorVersion").is_some_and(Value::is_number)
        && layout.get("layers").is_some_and(Value::is_array)
    {
        return Some(Source::Zalith);
    }
    if layout.get("mControlDataList").is_some_and(Value::is_array) {
        return Some(if pojav_version(layout) >= 9 {
            Source::Mojo
        } else {
            Source::Pojav
        });
    }
    None
}

/// A button as the launchers lay it out, on [`SCREEN`].
struct Widget {
    /// Left, top, width and height in px.
    rect: [f32; 4],
    label: String,
    keys: Vec<String>,
    opacity: f32,
    fill: u32,
    stroke: u32,
    stroke_dp: f32,
    radius_dp: f32,
    pressed_fill: u32,
    pressed_stroke: u32,
    /// The label's colour; 0 for the theme's.
    text: u32,
    toggle: bool,
    passthrough: bool,
    swipeable: bool,
    in_game: bool,
    in_menu: bool,
}

impl Widget {
    /// The custom button, in the same place on a screen as wide; none for a button with no key
    /// here, none that shows, or no size.
    fn button(self) -> Option<CustomButton> {
        let [x, y, w, h] = self.rect;
        if self.keys.is_empty()
            || !(self.in_game || self.in_menu)
            || !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite())
            || !(x.is_finite() && y.is_finite())
        {
            return None;
        }
        let [sw, sh] = SCREEN;
        let aspect = sw / sh;
        let (fw, fh) = (w / sw, h / sh);
        // A size between its width and height, so the two ratios stay in bounds.
        let size = (fw * aspect * fh).sqrt().clamp(0.045, 0.45);
        let mut place = Placement::new(x / sw + fw / 2.0, y / sh + fh / 2.0, size);
        place.width_ratio = fw * aspect / size;
        place.height_ratio = fh / size;
        place.use_goy_style = true;
        place.opacity = self.opacity;
        place.button_color = self.fill;
        place.stroke_color = self.stroke;
        place.stroke_size = self.stroke_dp;
        place.on_click_color = self.pressed_fill;
        place.on_click_stroke_color = self.pressed_stroke;
        place.on_toggle_color = self.pressed_fill;
        place.on_toggle_stroke_color = self.pressed_stroke;
        place.text_color = self.text;
        place.shadow_size = 0.0;
        // Round all along its shorter side: a circle or a pill.
        let pill = self.radius_dp * DENSITY >= w.min(h) / 2.0 * 0.98;
        place.shape = if pill { 2 } else { 0 };
        place.roundness = self.radius_dp;
        place.stroke_roundness = self.radius_dp;
        place.toggleable = self.toggle;
        place.passthrough = self.passthrough;
        place.swipeable = self.swipeable;
        place.visible_in_game = self.in_game;
        place.visible_in_menu = self.in_menu;
        place.sanitize();
        let label = readable(&self.label, &self.keys);
        let mut keys = self.keys.into_iter();
        Some(CustomButton {
            key: keys.next()?,
            second_key: keys.next().unwrap_or_default(),
            third_key: keys.next().unwrap_or_default(),
            custom_label: label,
            always_visible: self.in_menu,
            layouts: [place; 3],
        })
    }
}

/// A button's label as the game shows it. One of shapes and arrows only (Mojo's ▲ ◀ ▼ ▶ ◇ ⬛,
/// Zalith's □), which the game's font does not draw, is its key's short name ("W", "Shift"):
/// the key's full name ("Left Shift") was cut to "Left ..." on a D-pad's button (#1370).
fn readable(label: &str, keys: &[String]) -> String {
    let shape = |c: char| matches!(c, '\u{2190}'..='\u{21FF}' | '\u{25A0}'..='\u{25FF}' | '\u{2B00}'..='\u{2BFF}');
    let label = label.trim();
    if label.chars().filter(|c| !c.is_whitespace()).all(shape) {
        return keys.first().map(|key| short_key(key)).unwrap_or_default();
    }
    label.chars().take(24).collect()
}

/// A key's name short enough for a small button: `key.keyboard.left.shift` is "Shift",
/// `key.keyboard.w` "W", `key.keyboard.space` "Space"; the mouse and the rest as the game
/// names them (none here: the button's own label).
fn short_key(key: &str) -> String {
    let Some(name) = key.strip_prefix("key.keyboard.") else {
        return String::new();
    };
    let name = name
        .strip_prefix("left.")
        .or_else(|| name.strip_prefix("right."))
        .unwrap_or(name);
    match name {
        "control" => "Ctrl".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        _ => name
            .split('.')
            .map(|part| {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// The keys a button presses, each once, the first three (what a custom button holds).
fn keys(found: impl IntoIterator<Item = Option<String>>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for key in found.into_iter().flatten() {
        if !keys.contains(&key) && keys.len() < 3 {
            keys.push(key);
        }
    }
    keys
}

/// A colour as a pressed button shows it: under white at 60 of 255, as Mojo lays it over.
fn pressed(color: u32) -> u32 {
    const OVER: u32 = 60;
    let a = color >> 24;
    let alpha = OVER + a * (255 - OVER) / 255;
    let channel = |shift: u32| {
        let c = (color >> shift) & 0xFF;
        // White over the colour, in the colour's own straight alpha.
        let mixed = (255 * OVER + c * a * (255 - OVER) / 255) / alpha.max(1);
        mixed.min(255) << shift
    };
    (alpha << 24) | channel(16) | channel(8) | channel(0)
}

fn num(v: &Value, key: &str) -> Option<f32> {
    v.get(key)?
        .as_f64()
        .map(|n| n as f32)
        .filter(|n| n.is_finite())
}

fn flag(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

// --- MojoLauncher and PojavLauncher (controlmap) ---

fn pojav_version(layout: &Value) -> i64 {
    layout.get("version").and_then(Value::as_i64).unwrap_or(1)
}

/// The controlmap's buttons, its drawers' (laid out open) and its first joystick.
fn pojav(layout: &Value, found: &mut Found) {
    let version = pojav_version(layout);
    // Sizes were saved at this button scale; the game's is 100.
    let scale = 100.0
        / num(layout, "scaledAt")
            .filter(|s| *s >= 1.0)
            .unwrap_or(100.0);
    for button in list(layout, "mControlDataList") {
        let widget = pojav_rect(button, version, scale).map(|r| pojav_widget(button, r, version));
        found.add(widget.and_then(Widget::button));
    }
    let margin = (2.0 * DENSITY).floor();
    for drawer in list(layout, "mDrawerDataList") {
        let buttons = list(drawer, "buttonProperties");
        let at = drawer
            .get("properties")
            .and_then(|p| pojav_rect(p, version, scale));
        let orientation = drawer
            .get("orientation")
            .and_then(Value::as_str)
            .unwrap_or("LEFT");
        for (i, button) in buttons.iter().enumerate() {
            // Out of the drawer one after another, the drawer's size, unless they are placed freely.
            let step = (i + 1) as f32;
            let rect = match (orientation, at) {
                ("FREE", _) => pojav_rect(button, version, scale),
                (_, None) => None,
                (direction, Some([x, y, w, h])) => Some(match direction {
                    "RIGHT" => [x + (w + margin) * step, y, w, h],
                    "UP" => [x, y - (h + margin) * step, w, h],
                    "DOWN" => [x, y + (h + margin) * step, w, h],
                    _ => [x - (w + margin) * step, y, w, h],
                }),
            };
            let widget = rect.map(|r| pojav_widget(button, r, version));
            found.add(widget.and_then(Widget::button));
        }
    }
    // The stick is as wide as the rectangle's shorter side, at its bottom (a tall one stands
    // above it), its ring three quarters of that.
    if let Some((stick, [x, y, w, h])) = list(layout, "mJoystickDataList")
        .iter()
        .find_map(|stick| Some((stick, pojav_rect(stick, version, scale)?)))
    {
        let [sw, sh] = SCREEN;
        let side = w.min(h);
        found.stick = Some(Stick {
            center: [(x + w / 2.0) / sw, (y + h - side / 2.0) / sh],
            side: side * 0.75 / sh,
            floating: !flag(stick, "absolute", false),
            style: Some(pojav_stick_style(stick)),
        });
    }
}

/// A controlmap joystick's look, as Mojo's ControlJoystick draws it: its ring the button's
/// `bgColor` inside a `strokeColor` border `strokeWidth` dp wide, a round black knob a third of
/// the ring (JoystickView's own), the whole at the button's opacity.
fn pojav_stick_style(stick: &Value) -> JoystickStyle {
    let opacity = num(stick, "opacity").unwrap_or(1.0).clamp(0.0, 1.0);
    JoystickStyle {
        stick_stroke: 0.0,
        stick_color: 0xFF00_0000,
        stick_opacity: opacity,
        stick_size: 1.0 / 3.0,
        base_stroke: num(stick, "strokeWidth").unwrap_or(0.0),
        base_stroke_color: pojav_color(stick, "strokeColor").unwrap_or(0xFFFF_FFFF),
        base_color: pojav_color(stick, "bgColor").unwrap_or(0x4D00_0000),
        base_opacity: opacity,
        base_roundness: 50.0,
        ..JoystickStyle::default()
    }
}

/// Where a controlmap button sits on [`SCREEN`], in px: its size from dp (px before version 2)
/// at the scale it was saved at, its corner from `dynamicX` and `dynamicY` (or the old `x`
/// and `y`).
fn pojav_rect(button: &Value, version: i64, scale: f32) -> Option<[f32; 4]> {
    let unit = if version >= 2 { DENSITY } else { 1.0 };
    let w = num(button, "width").unwrap_or(50.0) * unit * scale;
    let h = num(button, "height").unwrap_or(50.0) * unit * scale;
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let [sw, sh] = SCREEN;
    let vars = [
        ("screen_width", sw),
        ("screen_height", sh),
        ("width", w),
        ("height", h),
        ("right", sw - w),
        ("bottom", sh - h),
        ("top", 0.0),
        ("left", 0.0),
        ("margin", (2.0 * DENSITY).floor()),
        ("preferred_scale", 100.0),
    ];
    let at = |dynamic: &str, plain: &str| match button.get(dynamic).and_then(Value::as_str) {
        Some(text) => expression(text, &vars),
        None => Some(num(button, plain).unwrap_or(100.0)),
    };
    let x = at("dynamicX", "x")?;
    let y = at("dynamicY", "y")?;
    (x.is_finite() && y.is_finite()).then_some([x, y, w, h])
}

fn pojav_widget(button: &Value, rect: [f32; 4], version: i64) -> Widget {
    let [_, _, w, h] = rect;
    let old = version < 2;
    let fill = if old {
        0x4D00_0000
    } else {
        pojav_color(button, "bgColor").unwrap_or(0x4D00_0000)
    };
    let stroke = if old {
        0
    } else {
        pojav_color(button, "strokeColor").unwrap_or(0xFFFF_FFFF)
    };
    let stroke_width = num(button, "strokeWidth").unwrap_or(0.0);
    let stroke_dp = match version {
        ..2 => 0.0,
        // A percentage of half the longer side.
        2..=5 => w.max(h) / 2.0 * stroke_width / 100.0 / DENSITY,
        _ => stroke_width,
    };
    // A percentage of half the shorter side.
    let corner = if old {
        if flag(button, "isRound", false) {
            35.0
        } else {
            0.0
        }
    } else {
        num(button, "cornerRadius").unwrap_or(0.0)
    };
    let opacity = if old {
        (100.0 - num(button, "transparency").unwrap_or(0.0)) / 100.0
    } else {
        num(button, "opacity").unwrap_or(1.0)
    };
    Widget {
        rect,
        // Mojo and Pojav write their buttons' names in capitals.
        label: button
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_uppercase(),
        keys: keys(
            pojav_keys(button, version)
                .into_iter()
                .map(|code| pojav_key(code, version)),
        ),
        opacity,
        fill,
        stroke,
        stroke_dp,
        radius_dp: w.min(h) / 2.0 * corner.clamp(0.0, 100.0) / 100.0 / DENSITY,
        pressed_fill: pressed(fill),
        pressed_stroke: stroke,
        text: 0,
        toggle: flag(button, "isToggle", false),
        passthrough: flag(button, "passThruEnabled", false),
        swipeable: flag(button, "isSwipeable", false),
        in_game: flag(button, "displayInGame", true),
        in_menu: flag(button, "displayInMenu", true),
    }
}

/// ARGB as the controlmap keeps it: a signed 32-bit number.
fn pojav_color(button: &Value, key: &str) -> Option<u32> {
    let v = button.get(key)?;
    v.as_i64()
        .map(|n| n as u32)
        .or_else(|| v.as_u64().map(|n| n as u32))
        .map(drawn)
}

/// A file's ARGB in the order the controls keep and draw a colour (`hud::rgba`: red in the low
/// byte). Kept as ARGB, every imported layout came out with red and blue swapped (cyan borders
/// drawn yellow).
fn drawn(c: u32) -> u32 {
    super::layout::argb(c)
}

/// A button's key codes, pressed together (0 is none). Version 1 had one, and Shift, Ctrl and
/// Alt held with it as flags.
fn pojav_keys(button: &Value, version: i64) -> Vec<i64> {
    let codes: Vec<i64> = if version < 2 {
        // The held keys go down before the key itself.
        let held = [("holdShift", 340), ("holdCtrl", 341), ("holdAlt", 342)];
        held.into_iter()
            .filter(|(name, _)| flag(button, name, false))
            .map(|(_, code)| code)
            .chain(std::iter::once(
                button.get("keycode").and_then(Value::as_i64).unwrap_or(0),
            ))
            .collect()
    } else {
        list(button, "keycodes")
            .iter()
            .filter_map(Value::as_i64)
            .collect()
    };
    codes.into_iter().filter(|&code| code != 0).collect()
}

/// A controlmap key as the game names it: GLFW's codes up to version 8, Android's from 9, and
/// the launchers' own below 0.
fn pojav_key(code: i64, version: i64) -> Option<String> {
    let own = match code {
        -1 | -10 => "mouse.keyboard",
        -3 => "key.mouse.left",
        -4 => "key.mouse.right",
        -5 => "mouse.virtual.toggle",
        -6 => "key.mouse.middle",
        // Their "scroll up" turns the wheel down (the next hotbar slot), "scroll down" up.
        -7 => "mouse.scroll.down",
        -8 => "mouse.scroll.up",
        // -2 shows and hides the controls, -9 opens the launcher's menu: none here.
        ..0 => return None,
        _ if version >= 9 => return android_key(code),
        _ => return glfw_key(code),
    };
    Some(own.into())
}

// --- Zalith Launcher 2 ---

/// The layout's visible layers' buttons and first joystick; the layout's name.
fn zalith(layout: &Value, found: &mut Found) -> Option<String> {
    let version = layout
        .get("editorVersion")
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    // Editor version 1 kept places and percentages out of 1000, not 10000.
    let tenths = if version < 2.0 { 10.0 } else { 1.0 };
    let common = version > 10.0;
    let styles = list(layout, "styles");
    for layer in list(layout, "layers") {
        let buttons = list(layer, "normalButtons");
        // A hidden layer shows only when one of its buttons is pressed: nothing does that here.
        if flag(layer, "hide", false) {
            found.left_out += buttons.len();
            continue;
        }
        let (layer_game, layer_menu) = zalith_shows(layer);
        for button in buttons {
            let (game, menu) = zalith_shows(button);
            let widget = zalith_widget(button, styles, tenths, common).map(|mut widget| {
                widget.in_game &= game && layer_game;
                widget.in_menu &= menu && layer_menu;
                widget
            });
            found.add(widget.and_then(Widget::button));
        }
        if found.stick.is_none()
            && let Some(stick) = list(layer, "joystickButtons").first()
        {
            found.stick = zalith_stick(stick);
        }
    }
    layout
        .get("info")
        .and_then(|info| zalith_text(info.get("name")?))
}

/// In game, in menus.
fn zalith_shows(v: &Value) -> (bool, bool) {
    match v.get("visibilityType").and_then(Value::as_str) {
        Some("in_game") => (true, false),
        Some("in_menu") => (false, true),
        _ => (true, true),
    }
}

/// A translatable text's own words.
fn zalith_text(text: &Value) -> Option<String> {
    match text {
        Value::String(s) => Some(s.clone()),
        _ => Some(text.get("default")?.as_str()?.to_owned()),
    }
}

fn zalith_widget(button: &Value, styles: &[Value], tenths: f32, common: bool) -> Option<Widget> {
    let label = button.get("text").and_then(zalith_text).unwrap_or_default();
    let [w, h] = zalith_size(button.get("buttonSize")?, &label, tenths)?;
    let [x, y] = zalith_position(button.get("position")?, [w, h], tenths)?;
    let style = button
        .get("buttonStyle")
        .and_then(Value::as_str)
        .and_then(|id| {
            styles
                .iter()
                .find(|s| s.get("uuid").and_then(Value::as_str) == Some(id))
        })
        .and_then(|s| {
            // Files of editor version 10 and older had no common style.
            if common && flag(s, "commonStyle", true) {
                s.get("lightStyle")
            } else {
                // The game's touch controls are dark.
                s.get("darkStyle").or_else(|| s.get("lightStyle"))
            }
        });
    // No style: half-black, gray when pressed.
    let (opacity, fill, stroke, stroke_dp, radius_dp, pressed_fill, pressed_stroke) = match style {
        Some(s) => {
            let fill = zalith_color(s, "backgroundColor").unwrap_or(0x8000_0000);
            let stroke = zalith_color(s, "borderColor").unwrap_or(0);
            (
                num(s, "alpha").unwrap_or(1.0),
                fill,
                stroke,
                num(s, "borderWidth").unwrap_or(0.0),
                s.get("borderRadius")
                    .map_or(0.0, zalith_radius)
                    .clamp(0.0, 50.0)
                    / 100.0
                    * w.min(h)
                    / DENSITY,
                zalith_color(s, "pressedBackgroundColor").unwrap_or_else(|| pressed(fill)),
                zalith_color(s, "pressedBorderColor").unwrap_or(stroke),
            )
        }
        None => (1.0, 0x8000_0000, 0, 0.0, 0.0, 0xB380_8080, 0),
    };
    let text = style
        .and_then(|s| zalith_color(s, "contentColor"))
        .unwrap_or(0);
    Some(Widget {
        rect: [x, y, w, h],
        label,
        keys: keys(list(button, "clickEvents").iter().map(zalith_event)),
        opacity,
        fill,
        stroke,
        stroke_dp,
        radius_dp,
        pressed_fill,
        pressed_stroke,
        text,
        toggle: flag(button, "isToggleable", false),
        passthrough: flag(button, "isPenetrable", false),
        swipeable: flag(button, "isSwipple", false),
        in_game: true,
        in_menu: true,
    })
}

/// A widget's width and height in px: in dp, in hundredths of a percent of the screen's width or
/// height, or around its text.
fn zalith_size(size: &Value, label: &str, tenths: f32) -> Option<[f32; 2]> {
    let [sw, sh] = SCREEN;
    let side = |key: &str| match size.get(key).and_then(Value::as_str) {
        Some("screen_width") => sw,
        _ => sh,
    };
    let [w, h] = match size.get("type").and_then(Value::as_str) {
        Some("percentage") => [
            num(size, "widthPercentage")? * tenths / 10000.0 * side("widthReference"),
            num(size, "heightPercentage")? * tenths / 10000.0 * side("heightReference"),
        ],
        // Its text alone, at 16 sp (a character about 0.55 of that wide, a line 1.1 high).
        Some("wrap_content") => [
            (label.chars().count().max(1) as f32 * 16.0 * 0.55) * DENSITY,
            16.0 * 1.1 * DENSITY,
        ],
        _ => [
            num(size, "widthDp").unwrap_or(50.0) * DENSITY,
            num(size, "heightDp").unwrap_or(50.0) * DENSITY,
        ],
    };
    (w > 0.0 && h > 0.0).then_some([w, h])
}

/// A widget's left and top in px: out of 10000 of the room the screen leaves it.
fn zalith_position(position: &Value, [w, h]: [f32; 2], tenths: f32) -> Option<[f32; 2]> {
    let [sw, sh] = SCREEN;
    Some([
        (sw - w) * num(position, "x")? * tenths / 10000.0,
        (sh - h) * num(position, "y")? * tenths / 10000.0,
    ])
}

/// A joystick, square and fixed. Editor version 1 kept its place and size as they are now.
fn zalith_stick(stick: &Value) -> Option<Stick> {
    let [sw, sh] = SCREEN;
    let side = match stick.get("sizeType").and_then(Value::as_str) {
        Some("dp") => num(stick, "sizeDp").unwrap_or(200.0).max(20.0) * DENSITY,
        _ => num(stick, "sizePercentage").unwrap_or(2500.0).max(2000.0) / 10000.0 * sh,
    };
    let [x, y] = zalith_position(stick.get("position")?, [side, side], 1.0)?;
    Some(Stick {
        center: [(x + side / 2.0) / sw, (y + side / 2.0) / sh],
        side: side / sh,
        floating: false,
        style: None,
    })
}

/// A style's corners as one, in percent of the button's shorter side (50 rounds it all along):
/// each corner may have its own there (the default layout's D-pad rounds only its outer ones).
fn zalith_radius(radius: &Value) -> f32 {
    let corners: Vec<f32> = ["topStart", "topEnd", "bottomEnd", "bottomStart"]
        .into_iter()
        .filter_map(|corner| num(radius, corner))
        .collect();
    if corners.is_empty() {
        0.0
    } else {
        corners.iter().sum::<f32>() / corners.len() as f32
    }
}

/// ARGB as an unsigned number; older files kept it in the upper 32 bits.
fn zalith_color(style: &Value, key: &str) -> Option<u32> {
    let v = style.get(key)?;
    let n = v.as_u64().or_else(|| v.as_i64().map(|n| n as u64))?;
    Some(drawn(if n >> 32 != 0 {
        (n >> 32) as u32
    } else {
        n as u32
    }))
}

/// A click event's key as the game names it: keys by their GLFW names, the mouse, scrolling and
/// the keyboard (switching layers and sending chat have no match).
fn zalith_event(event: &Value) -> Option<String> {
    let key = event.get("key")?.as_str()?;
    let kind = event.get("type")?.as_str()?;
    match kind {
        "key" if !key.starts_with("GLFW_MOUSE_") => glfw_named(key),
        // A mouse button may be a key event too.
        "key" | "launcher_event" => {
            let own = match key {
                "GLFW_MOUSE_BUTTON_LEFT" | "GLFW_MOUSE_BUTTON_1" => "key.mouse.left",
                "GLFW_MOUSE_BUTTON_RIGHT" | "GLFW_MOUSE_BUTTON_2" => "key.mouse.right",
                "GLFW_MOUSE_BUTTON_MIDDLE" | "GLFW_MOUSE_BUTTON_3" => "key.mouse.middle",
                "launcher.event.switch_ime" => "mouse.keyboard",
                "launcher.event.scroll_up" | "launcher.event.scroll_up.single" => "mouse.scroll.up",
                "launcher.event.scroll_down" | "launcher.event.scroll_down.single" => {
                    "mouse.scroll.down"
                }
                _ => {
                    let n: u32 = key.strip_prefix("GLFW_MOUSE_BUTTON_")?.parse().ok()?;
                    return (4..=8).contains(&n).then(|| format!("key.mouse.{n}"));
                }
            };
            Some(own.into())
        }
        _ => None,
    }
}

// --- Key codes ---

/// GLFW's keys other than the letters, digits, F keys and keypad digits: code, name after
/// `GLFW_KEY_`, and the game's name.
const GLFW: &[(i32, &str, &str)] = &[
    (32, "SPACE", "key.keyboard.space"),
    (39, "APOSTROPHE", "key.keyboard.apostrophe"),
    (44, "COMMA", "key.keyboard.comma"),
    (45, "MINUS", "key.keyboard.minus"),
    (46, "PERIOD", "key.keyboard.period"),
    (47, "SLASH", "key.keyboard.slash"),
    (59, "SEMICOLON", "key.keyboard.semicolon"),
    (61, "EQUAL", "key.keyboard.equal"),
    (91, "LEFT_BRACKET", "key.keyboard.left.bracket"),
    (92, "BACKSLASH", "key.keyboard.backslash"),
    (93, "RIGHT_BRACKET", "key.keyboard.right.bracket"),
    (96, "GRAVE_ACCENT", "key.keyboard.grave.accent"),
    (161, "WORLD_1", "key.keyboard.world.1"),
    (256, "ESCAPE", "key.keyboard.escape"),
    (257, "ENTER", "key.keyboard.enter"),
    (258, "TAB", "key.keyboard.tab"),
    (259, "BACKSPACE", "key.keyboard.backspace"),
    (260, "INSERT", "key.keyboard.insert"),
    (261, "DELETE", "key.keyboard.delete"),
    (262, "RIGHT", "key.keyboard.right"),
    (263, "LEFT", "key.keyboard.left"),
    (264, "DOWN", "key.keyboard.down"),
    (265, "UP", "key.keyboard.up"),
    (266, "PAGE_UP", "key.keyboard.page.up"),
    (267, "PAGE_DOWN", "key.keyboard.page.down"),
    (268, "HOME", "key.keyboard.home"),
    (269, "END", "key.keyboard.end"),
    (280, "CAPS_LOCK", "key.keyboard.caps.lock"),
    (281, "SCROLL_LOCK", "key.keyboard.scroll.lock"),
    (282, "NUM_LOCK", "key.keyboard.num.lock"),
    (283, "PRINT_SCREEN", "key.keyboard.print.screen"),
    (284, "PAUSE", "key.keyboard.pause"),
    (330, "KP_DECIMAL", "key.keyboard.keypad.period"),
    (331, "KP_DIVIDE", "key.keyboard.keypad.divide"),
    (332, "KP_MULTIPLY", "key.keyboard.keypad.multiply"),
    (333, "KP_SUBTRACT", "key.keyboard.keypad.subtract"),
    (334, "KP_ADD", "key.keyboard.keypad.add"),
    (335, "KP_ENTER", "key.keyboard.keypad.enter"),
    (336, "KP_EQUAL", "key.keyboard.keypad.equal"),
    (340, "LEFT_SHIFT", "key.keyboard.left.shift"),
    (341, "LEFT_CONTROL", "key.keyboard.left.control"),
    (342, "LEFT_ALT", "key.keyboard.left.alt"),
    (343, "LEFT_SUPER", "key.keyboard.left.win"),
    (344, "RIGHT_SHIFT", "key.keyboard.right.shift"),
    (345, "RIGHT_CONTROL", "key.keyboard.right.control"),
    (346, "RIGHT_ALT", "key.keyboard.right.alt"),
    (347, "RIGHT_SUPER", "key.keyboard.right.win"),
    (348, "MENU", "key.keyboard.menu"),
];

/// A GLFW key code as the game names the key.
fn glfw_key(code: i64) -> Option<String> {
    let code = i32::try_from(code).ok()?;
    Some(match code {
        48..=57 => format!("key.keyboard.{}", code - 48),
        65..=90 => format!("key.keyboard.{}", char::from(b'a' + (code - 65) as u8)),
        290..=313 => format!("key.keyboard.f{}", code - 289),
        320..=329 => format!("key.keyboard.keypad.{}", code - 320),
        _ => GLFW.iter().find(|(c, ..)| *c == code)?.2.to_owned(),
    })
}

/// A GLFW key by its constant's name (`GLFW_KEY_W`) as the game names it.
fn glfw_named(name: &str) -> Option<String> {
    let name = name.strip_prefix("GLFW_KEY_")?;
    let number = |prefix: &str| name.strip_prefix(prefix)?.parse::<i32>().ok();
    let code = match name.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => i32::from(*c),
        _ => {
            if let Some(n) = number("KP_").filter(|n| (0..=9).contains(n)) {
                320 + n
            } else if let Some(n) = number("F").filter(|n| (1..=25).contains(n)) {
                289 + n
            } else {
                GLFW.iter().find(|(_, n, _)| *n == name)?.0
            }
        }
    };
    glfw_key(code.into())
}

/// Android's key codes (the controlmap's from version 9) other than the letters, digits, F1 to
/// F12 and the keypad's digits, as GLFW's.
const ANDROID: &[(i32, i32)] = &[
    (19, 265),  // DPAD_UP
    (20, 264),  // DPAD_DOWN
    (21, 263),  // DPAD_LEFT
    (22, 262),  // DPAD_RIGHT
    (55, 44),   // COMMA
    (56, 46),   // PERIOD
    (57, 342),  // ALT_LEFT
    (58, 346),  // ALT_RIGHT
    (59, 340),  // SHIFT_LEFT
    (60, 344),  // SHIFT_RIGHT
    (61, 258),  // TAB
    (62, 32),   // SPACE
    (66, 257),  // ENTER
    (67, 259),  // DEL (backspace)
    (68, 96),   // GRAVE
    (69, 45),   // MINUS
    (70, 61),   // EQUALS
    (71, 91),   // LEFT_BRACKET
    (72, 93),   // RIGHT_BRACKET
    (73, 92),   // BACKSLASH
    (74, 59),   // SEMICOLON
    (75, 39),   // APOSTROPHE
    (76, 47),   // SLASH
    (82, 348),  // MENU
    (92, 266),  // PAGE_UP
    (93, 267),  // PAGE_DOWN
    (111, 256), // ESCAPE
    (112, 261), // FORWARD_DEL
    (113, 341), // CTRL_LEFT
    (114, 345), // CTRL_RIGHT
    (115, 280), // CAPS_LOCK
    (116, 281), // SCROLL_LOCK
    (117, 343), // META_LEFT
    (118, 347), // META_RIGHT
    (120, 283), // SYSRQ
    (121, 284), // BREAK
    (122, 268), // MOVE_HOME
    (123, 269), // MOVE_END
    (124, 260), // INSERT
    (143, 282), // NUM_LOCK
    (154, 331), // NUMPAD_DIVIDE
    (155, 332), // NUMPAD_MULTIPLY
    (156, 333), // NUMPAD_SUBTRACT
    (157, 334), // NUMPAD_ADD
    (158, 330), // NUMPAD_DOT
    (160, 335), // NUMPAD_ENTER
    (161, 336), // NUMPAD_EQUALS
];

/// An Android key code as the game names the key.
fn android_key(code: i64) -> Option<String> {
    let code = i32::try_from(code).ok()?;
    let glfw = match code {
        7..=16 => 48 + code - 7,
        29..=54 => 65 + code - 29,
        131..=142 => 290 + code - 131,
        144..=153 => 320 + code - 144,
        _ => ANDROID.iter().find(|(android, _)| *android == code)?.1,
    };
    glfw_key(glfw.into())
}

// --- The controlmap's positions ---

/// `text` with its `${name}`s put in, worked out as the controlmap does: numbers, `+ - * / % ^`,
/// brackets, the common functions, and `px()` and `dp()` between dp and px.
fn expression(text: &str, vars: &[(&str, f32)]) -> Option<f32> {
    let mut text = text.to_owned();
    for (name, value) in vars {
        text = text.replace(&format!("${{{name}}}"), &format!("({value})"));
    }
    let mut parser = Parser {
        s: text.as_bytes(),
        i: 0,
    };
    let value = parser.sum()?;
    parser.skip();
    (parser.i == parser.s.len() && value.is_finite()).then_some(value as f32)
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn skip(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.skip();
        let found = self.s.get(self.i) == Some(&c);
        if found {
            self.i += 1;
        }
        found
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        loop {
            if self.eat(b'+') {
                value += self.product()?;
            } else if self.eat(b'-') {
                value -= self.product()?;
            } else {
                return Some(value);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        loop {
            if self.eat(b'*') {
                value *= self.power()?;
            } else if self.eat(b'/') {
                value /= self.power()?;
            } else if self.eat(b'%') {
                value %= self.power()?;
            } else {
                return Some(value);
            }
        }
    }

    /// A sign binds closer than `^`, as the controlmap's maths has it: `-2^2` is 4.
    fn power(&mut self) -> Option<f64> {
        let base = self.signed()?;
        if self.eat(b'^') {
            return Some(base.powf(self.power()?));
        }
        Some(base)
    }

    fn signed(&mut self) -> Option<f64> {
        if self.eat(b'-') {
            return Some(-self.signed()?);
        }
        if self.eat(b'+') {
            return self.signed();
        }
        self.atom()
    }

    fn atom(&mut self) -> Option<f64> {
        if self.eat(b'(') {
            let value = self.sum()?;
            return self.eat(b')').then_some(value);
        }
        let start = self.i;
        let first = *self.s.get(self.i)?;
        if first.is_ascii_digit() || first == b'.' {
            let digits = |p: &mut Self| {
                while p
                    .s
                    .get(p.i)
                    .is_some_and(|c| c.is_ascii_digit() || *c == b'.')
                {
                    p.i += 1;
                }
            };
            digits(self);
            if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
                let mark = self.i;
                self.i += 1;
                if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                    self.i += 1;
                }
                if self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                    digits(self);
                } else {
                    self.i = mark;
                }
            }
            return std::str::from_utf8(&self.s[start..self.i])
                .ok()?
                .parse()
                .ok();
        }
        if !first.is_ascii_alphabetic() {
            return None;
        }
        while self
            .s
            .get(self.i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            self.i += 1;
        }
        let name = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        match name {
            "pi" => return Some(std::f64::consts::PI),
            "e" => return Some(std::f64::consts::E),
            _ => {}
        }
        if !self.eat(b'(') {
            return None;
        }
        let x = self.sum()?;
        if !self.eat(b')') {
            return None;
        }
        let density = f64::from(DENSITY);
        Some(match name {
            "px" => x * density,
            "dp" => x / density,
            "abs" => x.abs(),
            "floor" => x.floor(),
            "ceil" => x.ceil(),
            "sqrt" => x.sqrt(),
            "cbrt" => x.cbrt(),
            "exp" => x.exp(),
            "log" => x.ln(),
            "log10" => x.log10(),
            "log2" => x.log2(),
            "sin" => x.sin(),
            "cos" => x.cos(),
            "tan" => x.tan(),
            "asin" => x.asin(),
            "acos" => x.acos(),
            "atan" => x.atan(),
            "sinh" => x.sinh(),
            "cosh" => x.cosh(),
            "tanh" => x.tanh(),
            "signum" if x == 0.0 => 0.0,
            "signum" => x.signum(),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests;
