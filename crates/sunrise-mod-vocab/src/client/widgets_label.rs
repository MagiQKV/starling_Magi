//! Multi-line and single-line labels for mod screens (vanilla `MultiLineTextWidget` /
//! `StringWidget`), mounted with [`ScreenWidgets::add_widget`]
//! (crate::ScreenWidgets::add_widget).

use super::ScreenWidget;
use crate::{ClientHost, DrawContext, Identifier, Text, TextFormError};
use std::cell::RefCell;
use std::sync::OnceLock;

/// Vanilla's font line height (`Font.lineHeight`, 9 GUI pixels).
pub const LINE_HEIGHT: f32 = 9.0;

/// The layout cache vanilla keeps per label (`MultiLineLabel.getFreshCacheKey`): the same
/// message, width and row budget reuse the split lines and their measured widths instead of
/// re-splitting styled text every frame.
const CACHE_CAPACITY: usize = 32;
thread_local! {
    static LAYOUT_CACHE: RefCell<Vec<LayoutEntry>> = const { RefCell::new(Vec::new()) };
}

struct LayoutEntry {
    text: Text,
    width_bits: u32,
    rows: usize,
    lines: Vec<(Text, f32)>,
}

/// `StringWidget`: one line of text in its rectangle, aligned to the left by default and clamped
/// to its width with `...` when it overflows (`StringWidget`'s `Alignment.LEFT` and
/// `StringWidget.clip`). Call [`scrolling`](Self::scrolling) for vanilla `drawScrollingString`.
///
/// It is decoration: it takes no focus and no input.
// no wire: decoration only; it owns no callback.
#[derive(Clone, Debug, PartialEq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct StringWidget {
    rect: [f32; 4],
    text: Text,
    color: u32,
    centered: bool,
    scrolling: bool,
    visible: bool,
}

impl StringWidget {
    /// A left-aligned label of `text` in `rect`, in opaque white.
    pub fn new(rect: [f32; 4], text: impl Into<Text>) -> Self {
        Self {
            rect,
            text: text.into(),
            color: 0xFFFF_FFFF,
            centered: false,
            scrolling: false,
            visible: true,
        }
    }

    /// Set the label's ARGB colour.
    pub fn color(mut self, argb: u32) -> Self {
        self.color = argb;
        self
    }

    /// Centre the line (`true`) instead of aligning it to the left.
    pub fn centered(mut self, centered: bool) -> Self {
        self.centered = centered;
        self
    }

    /// Slide an overflowing line back and forth on the GUI clock
    /// (`GuiGraphics.drawScrollingString`) instead of clamping it with `...`.
    pub fn scrolling(mut self, scrolling: bool) -> Self {
        self.scrolling = scrolling;
        self
    }

    /// The label.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Replace the label.
    pub fn set_text(&mut self, text: impl Into<Text>) {
        self.text = text.into();
    }

    /// Set whether it is drawn.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }
}

impl ScreenWidget for StringWidget {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        false
    }

    fn should_take_focus_after_interaction(&self) -> bool {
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
        let [x, y, w, h] = self.rect;
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if self.scrolling {
            let _ = draw.scrolling_text(&self.text, self.rect, self.color);
            return;
        }
        let Ok(line) = draw.ellipsize(&self.text, w) else {
            return;
        };
        let line_w = draw.text_width_styled(&line).min(w);
        let left = if self.centered {
            x + (w - line_w) / 2.0
        } else {
            x
        };
        let top = y + (h - LINE_HEIGHT) / 2.0;
        draw_styled(draw, &line, [left, top], self.color);
    }
}

/// `MultiLineTextWidget`: a label wrapped to its width, one line per row.
///
/// The label is left-aligned by default (`MultiLineTextWidget`'s `Alignment.LEFT`) and split with
/// [`DrawContext::wrap_text`], keeping component styles. When the row budget cuts the text, the
/// last drawn line ends in a styled `...` (`MultiLineLabel.create`). The split lines and their
/// widths are cached per `(message, width, rows)`, so a steady frame neither re-splits styled
/// text nor reallocates. It is decoration: it takes no focus and no input.
// no wire: decoration only; it owns no callback.
#[derive(Clone, Debug, PartialEq, sunrise_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct MultiLineTextWidget {
    rect: [f32; 4],
    text: Text,
    color: u32,
    line_height: f32,
    centered: bool,
    max_rows: Option<usize>,
    visible: bool,
}

impl MultiLineTextWidget {
    /// A wrapped label of `text` inside `rect`, in opaque white.
    pub fn new(rect: [f32; 4], text: impl Into<Text>) -> Self {
        Self {
            rect,
            text: text.into(),
            color: 0xFFFF_FFFF,
            line_height: LINE_HEIGHT,
            centered: false,
            max_rows: None,
            visible: true,
        }
    }

    /// Set the label's ARGB colour.
    pub fn color(mut self, argb: u32) -> Self {
        self.color = argb;
        self
    }

    /// Set the line height in GUI pixels (vanilla's is 9). A non-finite or non-positive height is
    /// ignored.
    pub fn line_height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.line_height = height;
        }
        self
    }

    /// Centre each line (`true`) instead of aligning it to the left (the default).
    pub fn centered(mut self, centered: bool) -> Self {
        self.centered = centered;
        self
    }

    /// Cap the drawn rows (`MultiLineTextWidget`'s `maxRows`), ellipsizing the last one. Without
    /// it the rectangle's height decides.
    pub fn max_rows(mut self, rows: usize) -> Self {
        self.max_rows = Some(rows);
        self
    }

    /// The label.
    pub fn text(&self) -> &Text {
        &self.text
    }

    /// Replace the label.
    pub fn set_text(&mut self, text: impl Into<Text>) {
        self.text = text.into();
    }

    /// Set whether it is drawn.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// The rows the widget would draw at `width` and the rectangle's height, or an empty list when
    /// the area has none. [`TextFormError`] when the text's component metadata cannot be
    /// represented.
    pub fn lines(&self, draw: &dyn DrawContext, width: f32) -> Result<Vec<Text>, TextFormError> {
        if !width.is_finite() || width <= 0.0 {
            return Ok(Vec::new());
        }
        let rows = self.row_budget();
        if rows == 0 {
            return Ok(Vec::new());
        }
        let lines = cached_layout(draw, &self.text, width, rows)?;
        Ok(lines.into_iter().map(|(line, _)| line).collect())
    }

    fn row_budget(&self) -> usize {
        if let Some(rows) = self.max_rows {
            return rows;
        }
        let h = self.rect[3];
        if !h.is_finite() || h <= 0.0 || self.line_height <= 0.0 {
            return 0;
        }
        (h / self.line_height).floor() as usize
    }
}

impl ScreenWidget for MultiLineTextWidget {
    fn bounds(&self) -> [f32; 4] {
        self.rect
    }

    fn visible(&self) -> bool {
        self.visible
    }

    fn active(&self) -> bool {
        false
    }

    fn should_take_focus_after_interaction(&self) -> bool {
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
        let [x, y, w, h] = self.rect;
        let rows = self.row_budget();
        if w <= 0.0 || h <= 0.0 || rows == 0 {
            return;
        }
        let Ok(lines) = cached_layout(draw, &self.text, w, rows) else {
            return;
        };
        for (row, (line, line_w)) in lines.iter().enumerate() {
            let left = if self.centered {
                x + (w - line_w.min(w)) / 2.0
            } else {
                x
            };
            let line_y = y + row as f32 * self.line_height;
            draw_styled(draw, line, [left, line_y], self.color);
        }
    }
}

/// Split `text` for `(width, rows)`, reusing the previous split when the key is unchanged.
fn cached_layout(
    draw: &dyn DrawContext,
    text: &Text,
    width: f32,
    rows: usize,
) -> Result<Vec<(Text, f32)>, TextFormError> {
    let width_bits = width.to_bits();
    if let Some(entry) = LAYOUT_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|entry| {
                entry.width_bits == width_bits && entry.rows == rows && entry.text == *text
            })
            .map(|entry| entry.lines.clone())
    }) {
        return Ok(entry);
    }
    let mut lines = draw.wrap_text(text, width)?;
    if lines.len() > rows {
        lines.truncate(rows);
        if let Some(last) = lines.last_mut() {
            let style = last.style.clone();
            let ellipsis = Text::literal("...").with_style(style);
            let room = (width - draw.text_width_styled(&ellipsis)).max(0.0);
            let head = draw.ellipsize(last, room)?;
            *last = head.append(ellipsis);
        }
    }
    let measured: Vec<(Text, f32)> = lines
        .into_iter()
        .map(|line| {
            let w = draw.text_width_styled(&line);
            (line, w)
        })
        .collect();
    LAYOUT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_CAPACITY {
            cache.remove(0);
        }
        cache.push(LayoutEntry {
            text: text.clone(),
            width_bits,
            rows,
            lines: measured.clone(),
        });
    });
    Ok(measured)
}

/// The default GUI font, looked up once; `minecraft:default` always parses.
fn default_font() -> Option<&'static Identifier> {
    static FONT: OnceLock<Option<Identifier>> = OnceLock::new();
    FONT.get_or_init(|| Identifier::parse_namespaced("minecraft:default"))
        .as_ref()
}

/// Draw styled text at its measured position (`GuiGraphics.drawString`), not centred.
pub(super) fn draw_styled(draw: &mut dyn DrawContext, text: &Text, at: [f32; 2], argb: u32) {
    if let Some(font) = default_font() {
        let _ = draw.text_with_font(font, text, at, argb, true);
    }
}
