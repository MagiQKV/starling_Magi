//! The small vanilla and NeoForge controls a mod screen adds one at a time: `Checkbox`,
//! `CycleButton`, `ImageWidget`, NeoForge's resizable texture image, `SpriteIconButton` and
//! `SolidColorWidget`. Mount each with [`ScreenWidgets::add_widget`]
//! (crate::ScreenWidgets::add_widget).

use super::label::draw_styled;
use super::{ScreenWidget, WidgetNarration, WidgetTooltip};
use crate::{ClientHost, DrawContext, Text};

/// Vanilla's checkbox sprite edge (`Checkbox.getBoxSize`, 17 GUI pixels).
const CHECKBOX_SIZE: f32 = 17.0;
/// The gap between the checkbox and its label (`Checkbox` uses 4).
const CHECKBOX_LABEL_GAP: f32 = 4.0;

/// The button art a mounted control draws: disabled art wins over hover or focus, then the
/// highlighted sprite while hovered or focused, then the normal one. This is the same selection
/// `ui::button_draw_resolved` makes for an engine `Button`.
fn button_sprite(active: bool, hovered: bool, focused: bool) -> &'static str {
    match (active, hovered || focused) {
        (false, _) => "widget/button_disabled",
        (true, true) => "widget/button_highlighted",
        (true, false) => "widget/button",
    }
}

/// The keys a focused button presses on: Space and both Enter keys (`KeyCode.Enter` and
/// `KeyCode.NumpadEnter`, which `AbstractButton.isSelection` accepts).
fn is_press_key(key: &str) -> bool {
    matches!(
        key,
        "key.keyboard.space" | "key.keyboard.enter" | "key.keyboard.keypad.enter"
    )
}

/// `Screen.hasShiftDown` from the GUI modifier mask (Shift is bit 0).
fn shift_down(modifiers: u32) -> bool {
    modifiers & 1 != 0
}

fn inside(rect: [f32; 4], mouse: [f32; 2]) -> bool {
    let [x, y, w, h] = rect;
    w > 0.0 && h > 0.0 && mouse[0] >= x && mouse[1] >= y && mouse[0] < x + w && mouse[1] < y + h
}

/// `Checkbox`: a square toggle followed by a label.
///
/// A left click anywhere in its rectangle, or Space/Enter while focused, flips it and runs the
/// [`on_change`](Self::on_change) callback. `checked()` and [`set_checked`](Self::set_checked) edit
/// it without running the callback. The square uses vanilla's `widget/checkbox` sprites and
/// highlights on hover or focus (`AbstractButton.isHoveredOrFocused`); the label wraps to two
/// lines to the right of the box.
// no wire: owns the in-process change callback.
#[non_exhaustive]
pub struct Checkbox {
    rect: [f32; 4],
    label: Text,
    checked: bool,
    active: bool,
    visible: bool,
    tooltip: Option<WidgetTooltip>,
    on_change: Option<Box<dyn FnMut(bool, &mut dyn ClientHost) + Send>>,
}

impl Checkbox {
    /// A checked or unchecked checkbox labelled `label`.
    pub fn new(rect: [f32; 4], label: impl Into<Text>, checked: bool) -> Self {
        Self {
            rect,
            label: label.into(),
            checked,
            active: true,
            visible: true,
            tooltip: None,
            on_change: None,
        }
    }

    /// Whether it is checked.
    pub fn checked(&self) -> bool {
        self.checked
    }

    /// Check or uncheck it without running the change callback. Returns whether the state changed.
    pub fn set_checked(&mut self, checked: bool) -> bool {
        let changed = self.checked != checked;
        self.checked = checked;
        changed
    }

    /// The label.
    pub fn label(&self) -> &Text {
        &self.label
    }

    /// Replace the label.
    pub fn set_label(&mut self, label: impl Into<Text>) {
        self.label = label.into();
    }

    /// Set whether it accepts clicks and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether it is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// Run `callback` after a click or key flips the checkbox.
    pub fn on_change(
        mut self,
        callback: impl FnMut(bool, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(callback));
        self
    }

    fn toggle(&mut self, host: &mut dyn ClientHost) -> bool {
        self.checked = !self.checked;
        if let Some(callback) = &mut self.on_change {
            callback(self.checked, host);
        }
        true
    }
}

impl std::fmt::Debug for Checkbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checkbox")
            .field("rect", &self.rect)
            .field("label", &self.label)
            .field("checked", &self.checked)
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_on_change", &self.on_change.is_some())
            .finish()
    }
}

impl ScreenWidget for Checkbox {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        self.active
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        hovered: bool,
        focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        let [x, y, w, h] = self.rect;
        let size = CHECKBOX_SIZE.min(w).min(h);
        if size <= 0.0 {
            return;
        }
        let lit = self.active && (hovered || focused);
        let sprite = match (self.checked, lit) {
            (true, true) => "widget/checkbox_selected_highlighted",
            (true, false) => "widget/checkbox_selected",
            (false, true) => "widget/checkbox_highlighted",
            (false, false) => "widget/checkbox",
        };
        draw.sprite(
            sprite,
            [0.0, 0.0, CHECKBOX_SIZE, CHECKBOX_SIZE],
            [x, y, size, size],
            None,
        );
        let color = if self.active {
            0xFFE0_E0E0
        } else {
            0xFFA0_A0A0
        };
        let label_x = x + size + CHECKBOX_LABEL_GAP;
        let label_w = (x + w - label_x).max(0.0);
        if label_w <= 0.0 {
            return;
        }
        let Ok(lines) = draw.wrap_text(&self.label, label_w) else {
            return;
        };
        for (row, line) in lines.iter().take(2).enumerate() {
            draw_styled(
                draw,
                line,
                [label_x, y + row as f32 * super::label::LINE_HEIGHT],
                color,
            );
        }
    }

    fn mouse_clicked(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
        _double_click: bool,
    ) -> bool {
        if button != 0 || !self.active || !self.visible || !inside(self.rect, mouse) {
            return false;
        }
        self.toggle(host)
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible || !is_press_key(key) {
            return false;
        }
        self.toggle(host)
    }

    fn narration(&self, _mouse: [f32; 2]) -> Option<WidgetNarration> {
        Some(WidgetNarration::Checkbox {
            message: self.label.clone(),
            selected: self.checked,
            active: self.active,
        })
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}

/// `CycleButton`: a push button that steps through a list of values, wrapping at the end.
///
/// A left click, or Space/Enter while focused, moves to the next value and runs
/// [`on_change`](Self::on_change) with its index. Shift reverses the step (`onPress` with Shift),
/// and the wheel moves it forward or back one value per notch. The current value is drawn as the
/// button label (scrolling when too wide) over vanilla's button sprites.
// no wire: owns the in-process change callback.
#[non_exhaustive]
pub struct CycleButton {
    rect: [f32; 4],
    values: Vec<Text>,
    index: usize,
    active: bool,
    visible: bool,
    tooltip: Option<WidgetTooltip>,
    on_change: Option<Box<dyn FnMut(usize, &mut dyn ClientHost) + Send>>,
}

impl CycleButton {
    /// A button over `values`, starting at the first.
    pub fn new(rect: [f32; 4], values: Vec<Text>) -> Self {
        Self {
            rect,
            values,
            index: 0,
            active: true,
            visible: true,
            tooltip: None,
            on_change: None,
        }
    }

    /// The values.
    pub fn values(&self) -> &[Text] {
        &self.values
    }

    /// Replace the values, keeping the current index where it still exists.
    pub fn set_values(&mut self, values: Vec<Text>) {
        self.values = values;
        if self.values.is_empty() {
            self.index = 0;
        } else if self.index >= self.values.len() {
            self.index = self.values.len() - 1;
        }
    }

    /// The index of the shown value.
    pub fn index(&self) -> usize {
        self.index
    }

    /// The shown value, or `None` when the button has no values.
    pub fn value(&self) -> Option<&Text> {
        self.values.get(self.index)
    }

    /// Show the value at `index` without running the change callback. An out-of-range index is
    /// ignored.
    pub fn set_index(&mut self, index: usize) -> bool {
        if index >= self.values.len() || index == self.index {
            return false;
        }
        self.index = index;
        true
    }

    /// Set whether it accepts clicks and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether it is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// Run `callback` after a click or key moves to another value.
    pub fn on_change(
        mut self,
        callback: impl FnMut(usize, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(callback));
        self
    }

    /// Step by `delta` values, wrapping, and run the change callback.
    fn advance(&mut self, delta: isize, host: &mut dyn ClientHost) -> bool {
        let len = self.values.len();
        if len == 0 || delta == 0 {
            return false;
        }
        let len_i = len as isize;
        self.index = (self.index as isize + delta).rem_euclid(len_i) as usize;
        if let Some(callback) = &mut self.on_change {
            callback(self.index, host);
        }
        true
    }

    /// The value a press moves to, for narration.
    fn next_value(&self) -> Text {
        if self.values.is_empty() {
            return Text::literal("");
        }
        self.values[(self.index + 1) % self.values.len()].clone()
    }
}

impl std::fmt::Debug for CycleButton {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CycleButton")
            .field("rect", &self.rect)
            .field("values", &self.values)
            .field("index", &self.index)
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_on_change", &self.on_change.is_some())
            .finish()
    }
}

impl ScreenWidget for CycleButton {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        self.active
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        hovered: bool,
        focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        draw.gui_nine_slice(
            button_sprite(self.active, hovered, focused),
            self.rect,
            0xFFFF_FFFF,
        );
        if let Some(value) = self.values.get(self.index) {
            let [x, y, w, h] = self.rect;
            let _ = draw.scrolling_text(value, [x + 2.0, y, (w - 4.0).max(0.0), h], 0xFFFF_FFFF);
        }
    }

    fn mouse_clicked(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        modifiers: u32,
        _double_click: bool,
    ) -> bool {
        if button != 0 || !self.active || !self.visible || !inside(self.rect, mouse) {
            return false;
        }
        let delta = if shift_down(modifiers) { -1 } else { 1 };
        self.advance(delta, host)
    }

    fn mouse_scrolled(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        scroll: [f64; 2],
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible || !inside(self.rect, mouse) {
            return false;
        }
        if !scroll[1].is_finite() || scroll[1] == 0.0 {
            return false;
        }
        let delta = if scroll[1] > 0.0 { 1 } else { -1 };
        self.advance(delta, host)
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible || !is_press_key(key) {
            return false;
        }
        self.advance(1, host)
    }

    fn narration(&self, _mouse: [f32; 2]) -> Option<WidgetNarration> {
        Some(WidgetNarration::Cycle {
            message: self
                .values
                .get(self.index)
                .cloned()
                .unwrap_or_else(|| Text::literal("")),
            next: self.next_value(),
            active: self.active,
        })
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}

/// `ImageWidget`: a GUI image drawn into its rectangle.
///
/// Vanilla has two forms: a `Sprite` (`GuiGraphics.blitSprite`, which honours the sprite's
/// `gui.scaling` — stretch, tile or nine-slice) and a `Texture` (a raw texture region stretched
/// into the rectangle). [`new`](Self::new) builds the sprite form and
/// [`texture`](Self::texture) builds the texture form; [`region`](Self::region) reads the raw
/// region, `None` for the metadata-aware sprite form. It is decoration: it takes no focus and no
/// input.
#[derive(Clone, Debug, PartialEq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ImageWidget {
    rect: [f32; 4],
    sprite: String,
    region: Option<[f32; 4]>,
    visible: bool,
}

impl ImageWidget {
    /// The sprite form of image `sprite` (a GUI atlas id, `mymod:icons/star`) in `rect`, drawn
    /// as its `gui.scaling` says (`blitSprite`).
    pub fn new(rect: [f32; 4], sprite: impl Into<String>) -> Self {
        Self {
            rect,
            sprite: sprite.into(),
            region: None,
            visible: true,
        }
    }

    /// The texture form: `region` (`[x, y, w, h]` in sprite pixels) of `sprite`, stretched into
    /// `rect` without the sprite's `gui.scaling`.
    pub fn texture(rect: [f32; 4], sprite: impl Into<String>, region: [f32; 4]) -> Self {
        Self {
            rect,
            sprite: sprite.into(),
            region: Some(region),
            visible: true,
        }
    }

    /// The sprite id.
    pub fn sprite(&self) -> &str {
        &self.sprite
    }

    /// The raw texture region, `None` for the metadata-aware sprite form.
    pub fn region(&self) -> Option<[f32; 4]> {
        self.region
    }

    /// Replace the sprite.
    pub fn set_sprite(&mut self, sprite: impl Into<String>) {
        self.sprite = sprite.into();
    }

    /// Use a raw texture region (`Some`) or the metadata-aware whole sprite (`None`).
    pub fn set_region(&mut self, region: Option<[f32; 4]>) {
        self.region = region;
    }

    /// Set whether it is drawn.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

impl ScreenWidget for ImageWidget {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        false
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        _hovered: bool,
        _focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        match self.region {
            Some(region) => {
                draw.sprite_region(&self.sprite, region, self.rect, None);
            }
            None => {
                draw.sprite_whole(&self.sprite, self.rect, None);
            }
        }
    }
}

/// NeoForge's resizable texture image: a whole sprite (or a texture region) stretched to its
/// rectangle, with an optional tint.
///
/// The whole-sprite form still honours the sprite's `gui.scaling` (`blitSprite`); give it a
/// [`region`](Self::region) for a raw stretched texture region, which ignores that metadata. It
/// is decoration: it takes no focus and no input.
#[derive(Clone, Debug, PartialEq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct ResizableImageWidget {
    rect: [f32; 4],
    sprite: Option<String>,
    region: Option<[f32; 4]>,
    tint: Option<u32>,
    visible: bool,
}

impl ResizableImageWidget {
    /// A stretchable image of `sprite` filling `rect`.
    pub fn new(rect: [f32; 4], sprite: impl Into<String>) -> Self {
        Self {
            rect,
            sprite: Some(sprite.into()),
            region: None,
            tint: None,
            visible: true,
        }
    }

    /// The sprite id, if one is set.
    pub fn sprite(&self) -> Option<&str> {
        self.sprite.as_deref()
    }

    /// The raw texture region, `None` for the whole sprite.
    pub fn texture_region(&self) -> Option<[f32; 4]> {
        self.region
    }

    /// Replace the sprite.
    pub fn set_sprite(&mut self, sprite: impl Into<String>) {
        self.sprite = Some(sprite.into());
    }

    /// Stretch `region` (`[x, y, w, h]` in sprite pixels) instead of the whole sprite.
    pub fn region(mut self, region: [f32; 4]) -> Self {
        self.region = Some(region);
        self
    }

    /// Drop the sprite, drawing nothing.
    pub fn clear_sprite(&mut self) {
        self.sprite = None;
    }

    /// Multiply every texel by ARGB `tint`.
    pub fn tint(mut self, argb: u32) -> Self {
        self.tint = Some(argb);
        self
    }

    /// Set whether it is drawn.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

impl ScreenWidget for ResizableImageWidget {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        false
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        _hovered: bool,
        _focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        let Some(sprite) = &self.sprite else {
            return;
        };
        match self.region {
            Some(region) => {
                draw.sprite_region(sprite, region, self.rect, self.tint);
            }
            None => {
                draw.sprite_whole(sprite, self.rect, self.tint);
            }
        }
    }
}

/// Where a [`SpriteIconButton`] puts its icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// no wire: draw-time layout choice of the icon button.
#[non_exhaustive]
pub enum IconLayout {
    /// `CenteredIcon`: the icon alone, centred at the size the caller picked.
    #[default]
    Centered,
    /// `TextAndIcon`: the icon at the right edge and the label centred in the space left of it.
    TextAndIcon,
}

/// `SpriteIconButton`: a button with a sprite icon and an optional label.
///
/// A left click, or Space/Enter while focused, runs the press callback. The button art is
/// nine-sliced; [`IconLayout`] places the icon, and the label scrolls when too wide.
// no wire: owns the in-process press callback.
#[non_exhaustive]
pub struct SpriteIconButton {
    rect: [f32; 4],
    icon: String,
    label: Option<Text>,
    layout: IconLayout,
    icon_size: Option<f32>,
    active: bool,
    visible: bool,
    tooltip: Option<WidgetTooltip>,
    on_press: Option<Box<dyn FnMut(&mut dyn ClientHost) + Send>>,
}

impl SpriteIconButton {
    /// A `TextAndIcon` button of `icon` and `label` that runs `on_press`.
    pub fn new(
        rect: [f32; 4],
        icon: impl Into<String>,
        label: impl Into<Text>,
        on_press: impl FnMut(&mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        Self {
            rect,
            icon: icon.into(),
            label: Some(label.into()),
            layout: IconLayout::TextAndIcon,
            icon_size: None,
            active: true,
            visible: true,
            tooltip: None,
            on_press: Some(Box::new(on_press)),
        }
    }

    /// A `CenteredIcon` button of `icon` alone (no label) that runs `on_press`.
    pub fn icon_only(
        rect: [f32; 4],
        icon: impl Into<String>,
        on_press: impl FnMut(&mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        let mut button = Self::new(rect, icon, Text::literal(""), on_press);
        button.label = None;
        button.layout = IconLayout::Centered;
        button
    }

    /// The icon sprite id.
    pub fn icon(&self) -> &str {
        &self.icon
    }

    /// The label, `None` for an icon-only button.
    pub fn label(&self) -> Option<&Text> {
        self.label.as_ref()
    }

    /// Where the icon goes.
    pub fn icon_layout(mut self, layout: IconLayout) -> Self {
        self.layout = layout;
        self
    }

    /// The icon's size in GUI pixels (`CenteredIcon` takes it from the caller). Without it the
    /// icon fills the button inset by two pixels, square.
    pub fn icon_size(mut self, size: f32) -> Self {
        if size.is_finite() && size > 0.0 {
            self.icon_size = Some(size);
        }
        self
    }

    /// Set whether it accepts clicks and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether it is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    fn press(&mut self, host: &mut dyn ClientHost) -> bool {
        if let Some(callback) = &mut self.on_press {
            callback(host);
        }
        true
    }
}

impl std::fmt::Debug for SpriteIconButton {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpriteIconButton")
            .field("rect", &self.rect)
            .field("icon", &self.icon)
            .field("label", &self.label)
            .field("layout", &self.layout)
            .field("icon_size", &self.icon_size)
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_on_press", &self.on_press.is_some())
            .finish()
    }
}

impl ScreenWidget for SpriteIconButton {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        self.active
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        hovered: bool,
        focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        draw.gui_nine_slice(
            button_sprite(self.active, hovered, focused),
            self.rect,
            0xFFFF_FFFF,
        );
        let [x, y, w, h] = self.rect;
        let side = self
            .icon_size
            .unwrap_or((h - 4.0).max(0.0).min((w - 4.0).max(0.0)));
        if side <= 0.0 {
            return;
        }
        match self.layout {
            IconLayout::Centered => {
                let icon_rect = [x + (w - side) / 2.0, y + (h - side) / 2.0, side, side];
                draw.sprite_inscribed(&self.icon, icon_rect);
                if let Some(label) = &self.label
                    && !label_blank(label)
                {
                    let _ = draw.scrolling_text(
                        label,
                        [x + 2.0, y, (w - 4.0).max(0.0), h],
                        0xFFFF_FFFF,
                    );
                }
            }
            IconLayout::TextAndIcon => {
                let icon_rect = [x + w - side - 2.0, y + (h - side) / 2.0, side, side];
                draw.sprite_inscribed(&self.icon, icon_rect);
                if let Some(label) = &self.label {
                    let text_x = x + 2.0;
                    let text_w = (icon_rect[0] - 2.0 - text_x).max(0.0);
                    if text_w > 0.0 {
                        let _ = draw.scrolling_text(label, [text_x, y, text_w, h], 0xFFFF_FFFF);
                    }
                }
            }
        }
    }

    fn mouse_clicked(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
        _double_click: bool,
    ) -> bool {
        if button != 0 || !self.active || !self.visible || !inside(self.rect, mouse) {
            return false;
        }
        self.press(host)
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible || !is_press_key(key) {
            return false;
        }
        self.press(host)
    }

    fn narration(&self, _mouse: [f32; 2]) -> Option<WidgetNarration> {
        let message = self.label.clone().unwrap_or_else(|| Text::literal(""));
        Some(WidgetNarration::Button {
            message,
            active: self.active,
        })
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}

fn label_blank(label: &Text) -> bool {
    matches!(&label.content, crate::text::TextContent::Literal(text) if text.is_empty())
        && label.children.is_empty()
}

/// NeoForge's `SolidColorWidget`: a plain ARGB fill, drawn as given.
///
/// It is decoration: it takes no focus and no input.
#[derive(Clone, PartialEq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct SolidColorWidget {
    rect: [f32; 4],
    argb: u32,
    visible: bool,
}

impl SolidColorWidget {
    /// A fill of `argb` (`0xAARRGGBB`) over `rect`.
    pub fn new(rect: [f32; 4], argb: u32) -> Self {
        Self {
            rect,
            argb,
            visible: true,
        }
    }

    /// The fill colour.
    pub fn argb(&self) -> u32 {
        self.argb
    }

    /// Replace the fill colour.
    pub fn set_argb(&mut self, argb: u32) {
        self.argb = argb;
    }

    /// Set whether it is drawn.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

impl std::fmt::Debug for SolidColorWidget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SolidColorWidget")
            .field("rect", &self.rect)
            .field("argb", &format_args!("{:#010X}", self.argb))
            .field("visible", &self.visible)
            .finish()
    }
}

impl ScreenWidget for SolidColorWidget {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        false
    }

    fn render(
        &mut self,
        _host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        _mouse: [f32; 2],
        _hovered: bool,
        _focused: bool,
        _partial_tick: f32,
    ) {
        if self.visible {
            draw.fill(self.rect, self.argb);
        }
    }
}
