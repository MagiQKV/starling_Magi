//! A typed slider for mod screens (`AbstractSliderButton` / NeoForge `ExtendedSlider`), mounted
//! with [`ScreenWidgets::add_widget`](crate::ScreenWidgets::add_widget).

use super::{ScreenWidget, WidgetTooltip};
use crate::{ClientHost, DrawContext, Text};

/// `AbstractSliderButton`'s label: `options.generic_value` of the label and the current value.
type LabelFormat = Box<dyn Fn(f64) -> Text + Send>;

/// A slider with a numeric range and step: vanilla's `AbstractSliderButton` with NeoForge's
/// `ExtendedSlider` minimum, maximum and step.
///
/// The engine gives it focus and Tab traversal like any mounted widget; the slider changes its
/// value on a click or drag and, while focused with editing allowed, with the arrow keys (the
/// step), Home and End. Enter or Space toggles that keyboard editing, and losing focus ends it.
/// Its label is drawn as vanilla's "label: value" (`options.generic_value`) and slides when too
/// wide; [`label_format`](Self::label_format) replaces that format.
// no wire: owns in-process change and label-format callbacks.
#[non_exhaustive]
pub struct Slider {
    rect: [f32; 4],
    min: f64,
    max: f64,
    step: f64,
    value: f64,
    label: Text,
    format: LabelFormat,
    message: Text,
    active: bool,
    visible: bool,
    dragging: bool,
    focused: bool,
    can_change_value: bool,
    on_change: Option<Box<dyn FnMut(f64, &mut dyn ClientHost) + Send>>,
    on_release: Option<Box<dyn FnMut(f64, &mut dyn ClientHost) + Send>>,
    tooltip: Option<WidgetTooltip>,
}

impl Slider {
    /// An active slider from `min` to `max` in `step` increments, at `value` (clamped and
    /// snapped), labelled `label`.
    ///
    /// A non-finite bound, or a range whose difference overflows, makes the slider refuse input
    /// (`active` stays true but no value is reported). A zero step means no snapping; the arrow
    /// keys then move by a twentieth of the range.
    pub fn new(
        rect: [f32; 4],
        min: f64,
        max: f64,
        step: f64,
        value: f64,
        label: impl Into<Text>,
    ) -> Self {
        let label = label.into();
        let format = default_format(&label);
        let mut slider = Self {
            rect,
            min,
            max,
            step,
            value,
            label,
            format,
            message: Text::literal(""),
            active: true,
            visible: true,
            dragging: false,
            focused: false,
            can_change_value: false,
            on_change: None,
            on_release: None,
            tooltip: None,
        };
        slider.value = slider.snap(value);
        slider.refresh_message();
        slider
    }

    /// Replace vanilla's "label: value" label with `format`, which receives the current value.
    pub fn label_format(mut self, format: impl Fn(f64) -> Text + Send + 'static) -> Self {
        self.format = Box::new(format);
        self.refresh_message();
        self
    }

    /// The current value.
    pub fn value(&self) -> f64 {
        self.value
    }

    /// Set the value directly, clamped and snapped to the step. Does not run the change callback.
    pub fn set_value(&mut self, value: f64) {
        self.value = self.snap(value);
        self.refresh_message();
    }

    /// The minimum.
    pub fn min(&self) -> f64 {
        self.min
    }

    /// The maximum.
    pub fn max(&self) -> f64 {
        self.max
    }

    /// The step's magnitude (zero means no snapping).
    pub fn step(&self) -> f64 {
        if self.step.is_finite() {
            self.step.abs()
        } else {
            0.0
        }
    }

    /// Set whether the slider takes input and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether the slider is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// Run `callback` after a value change from a click, drag or key.
    pub fn on_change(
        mut self,
        callback: impl FnMut(f64, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(callback));
        self
    }

    /// Run `callback` once with the final value when the player lets go of a mouse drag,
    /// at the moment vanilla's `AbstractSliderButton.onRelease` runs (it ends the drag and plays
    /// the click sound; vanilla's `OptionInstance` slider commits there), the moment to commit a setting that is costly to
    /// apply. It runs whether or not the drag changed the value; a keyboard edit commits through
    /// [`on_change`](Self::on_change) on each step, as in vanilla, and never calls it.
    pub fn on_release(
        mut self,
        callback: impl FnMut(f64, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_release = Some(Box::new(callback));
        self
    }

    /// Whether the range and step can produce a value.
    fn usable(&self) -> bool {
        self.min.is_finite()
            && self.max.is_finite()
            && self.max > self.min
            && (self.max - self.min).is_finite()
    }

    /// The magnitude of the step, or a twentieth of the range when there is no step.
    fn step_size(&self) -> f64 {
        if self.step.is_finite() && self.step != 0.0 {
            self.step.abs()
        } else {
            (self.max - self.min) / 20.0
        }
    }

    /// `ExtendedSlider`'s snap: the nearest multiple of the step, then clamped to the range.
    fn snap(&self, value: f64) -> f64 {
        if !value.is_finite() || !self.usable() {
            return self.min;
        }
        let step = self.step_size();
        let value = if step > 0.0 {
            (value / step).round() * step
        } else {
            value
        };
        value.clamp(self.min, self.max)
    }

    /// The fraction of the track the value covers.
    fn ratio(&self) -> f32 {
        if !self.usable() {
            return 0.0;
        }
        (((self.value - self.min) / (self.max - self.min)) as f32).clamp(0.0, 1.0)
    }

    /// `AbstractSliderButton.setValueFromMouse`.
    fn value_at(&self, x: f32) -> f64 {
        let [left, _, width, _] = self.rect;
        let track = width - 8.0;
        let ratio = if track > 0.0 {
            f64::from(((x - left - 4.0) / track).clamp(0.0, 1.0))
        } else {
            0.0
        };
        self.min + ratio * (self.max - self.min)
    }

    /// Moves by `steps` steps, clamped; true when the value changed.
    fn step_by(&mut self, steps: f64) -> bool {
        if !self.usable() {
            return false;
        }
        let before = self.value;
        self.value = self.snap(self.value + steps * self.step_size());
        if self.value != before {
            self.refresh_message();
            true
        } else {
            false
        }
    }

    /// Recompute the cached label after a value change.
    fn refresh_message(&mut self) {
        self.message = (self.format)(self.value);
    }

    fn changed(&mut self, before: f64, host: &mut dyn ClientHost) -> bool {
        if self.value == before {
            return false;
        }
        self.refresh_message();
        if let Some(callback) = &mut self.on_change {
            callback(self.value, host);
        }
        true
    }

    fn set_from_input(&mut self, x: f32, host: &mut dyn ClientHost) {
        let before = self.value;
        self.value = self.snap(self.value_at(x));
        self.changed(before, host);
    }

    /// The label as vanilla draws it: `options.generic_value` of the label and the value, or
    /// the [`label_format`](Self::label_format) replacement, updated when the value changes.
    pub fn message(&self) -> &Text {
        &self.message
    }

    /// The track and handle sprites for the current state, as `AbstractSliderButton` picks them.
    fn sprites(&self, hovered: bool) -> (&'static str, &'static str) {
        let can_change = self.can_change_value || self.dragging;
        let track = if self.active && self.focused && !can_change {
            "widget/slider_highlighted"
        } else {
            "widget/slider"
        };
        let handle = if self.active && (hovered || can_change) {
            "widget/slider_handle_highlighted"
        } else {
            "widget/slider_handle"
        };
        (track, handle)
    }
}

/// Vanilla's value text: whole values without a decimal point.
fn format_value(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

fn default_format(label: &Text) -> LabelFormat {
    let label = label.clone();
    Box::new(move |value| {
        Text::translate(
            "options.generic_value",
            vec![label.clone(), Text::literal(format_value(value))],
        )
    })
}

impl std::fmt::Debug for Slider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slider")
            .field("rect", &self.rect)
            .field("min", &self.min)
            .field("max", &self.max)
            .field("step", &self.step)
            .field("value", &self.value)
            .field("label", &self.label)
            .field("message", &self.message)
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_on_change", &self.on_change.is_some())
            .field("has_on_release", &self.on_release.is_some())
            .finish()
    }
}

impl ScreenWidget for Slider {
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
        self.focused = focused;
        let (track, handle) = self.sprites(hovered);
        draw.gui_nine_slice(track, self.rect, 0xFFFF_FFFF);
        let handle_x = x + (self.ratio() * (w - 8.0)).floor();
        let handle_rect = [handle_x, y, 8.0, h];
        draw.gui_nine_slice(handle, handle_rect, 0xFFFF_FFFF);
        let _ = draw.scrolling_text(self.message(), [x + 2.0, y, w - 4.0, h], 0xFFFF_FFFF);
    }

    fn mouse_clicked(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
        _double_click: bool,
    ) -> bool {
        if button != 0 || !self.active || !self.visible || !self.usable() {
            return false;
        }
        let [x, y, w, h] = self.rect;
        if mouse[0] < x || mouse[1] < y || mouse[0] >= x + w || mouse[1] >= y + h {
            return false;
        }
        self.dragging = true;
        self.can_change_value = true;
        self.set_from_input(mouse[0], host);
        true
    }

    fn mouse_dragged(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _delta: [f32; 2],
        _modifiers: u32,
    ) -> bool {
        if button != 0 || !self.dragging || !self.active {
            return false;
        }
        self.set_from_input(mouse[0], host);
        true
    }

    fn mouse_released(
        &mut self,
        host: &mut dyn ClientHost,
        _mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
    ) -> bool {
        if button != 0 || !self.dragging {
            return false;
        }
        self.dragging = false;
        // AbstractSliderButton.onRelease: the drag is over, with the value it left.
        if let Some(callback) = &mut self.on_release {
            callback(self.value, host);
        }
        true
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible || !self.usable() {
            return false;
        }
        if key == "key.keyboard.enter" || key == "key.keyboard.space" {
            self.can_change_value = !self.can_change_value;
            return true;
        }
        if !self.can_change_value {
            return false;
        }
        let before = self.value;
        let handled = match key {
            "key.keyboard.left" | "key.keyboard.down" => {
                self.step_by(-1.0);
                true
            }
            "key.keyboard.right" | "key.keyboard.up" => {
                self.step_by(1.0);
                true
            }
            "key.keyboard.home" => {
                self.value = self.min;
                true
            }
            "key.keyboard.end" => {
                self.value = self.max;
                true
            }
            _ => return false,
        };
        if handled {
            self.can_change_value = true;
            let changed = self.value != before;
            if changed && let Some(callback) = &mut self.on_change {
                callback(self.value, host);
            }
            if changed {
                self.refresh_message();
            }
        }
        handled
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.can_change_value = focused;
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}
