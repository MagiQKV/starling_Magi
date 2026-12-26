//! A typed scrolling viewport for mod screens (vanilla `AbstractScrollArea` / NeoForge
//! `ScrollPanel`), mounted with [`ScreenWidgets::add_widget`](crate::ScreenWidgets::add_widget).

use super::{ScreenWidget, WidgetTooltip};
use crate::{ClientHost, DrawContext};

/// Vanilla's scrollbar is six GUI pixels wide and sits against the panel's right edge
/// (`AbstractScrollArea.scrollBarX`, `getScrollbarWidth`).
pub(crate) const SCROLLBAR_W: f32 = 6.0;
/// The shortest scrollbar thumb vanilla draws (`AbstractSelectionList.scrollerHeight`).
pub(crate) const MIN_THUMB_H: f32 = 32.0;
/// How far one wheel notch scrolls.
const WHEEL_STEP: f32 = 20.0;

/// The scroll state a list and a panel share: the viewport, the scrollbar track and thumb, the
/// scroll offset, and the drag capture. It owns no content and no selection, so a caller keeps its
/// own drawing and hit-testing on top of the same geometry and input.
#[derive(Debug)]
pub(crate) struct ScrollCore {
    rect: [f32; 4],
    content_height: f32,
    scroll: f32,
    dragging: Option<f32>,
}

impl ScrollCore {
    pub(crate) fn new(rect: [f32; 4], content_height: f32) -> Self {
        Self {
            rect,
            content_height: content_height.max(0.0),
            scroll: 0.0,
            dragging: None,
        }
    }

    pub(crate) fn rect(&self) -> [f32; 4] {
        self.rect
    }

    pub(crate) fn content_height(&self) -> f32 {
        self.content_height
    }

    pub(crate) fn set_content_height(&mut self, content_height: f32) {
        if content_height.is_finite() {
            self.content_height = content_height.max(0.0);
            self.scroll = self.clamp_scroll(self.scroll);
        }
    }

    pub(crate) fn scroll(&self) -> f32 {
        self.scroll
    }

    pub(crate) fn set_scroll(&mut self, scroll: f32) {
        self.scroll = self.clamp_scroll(scroll);
    }

    pub(crate) fn scroll_by(&mut self, by: f32) {
        self.set_scroll(self.scroll + by);
    }

    /// The largest scroll: how much taller the content is than the viewport.
    pub(crate) fn max_scroll(&self) -> f32 {
        (self.content_height - self.viewport()[3]).max(0.0)
    }

    fn clamp_scroll(&self, scroll: f32) -> f32 {
        if !scroll.is_finite() {
            return 0.0;
        }
        scroll.clamp(0.0, self.max_scroll())
    }

    /// The visible part of the content: the rectangle less the scrollbar column.
    pub(crate) fn viewport(&self) -> [f32; 4] {
        let [x, y, w, h] = self.rect;
        [x, y, (w - SCROLLBAR_W).max(0.0), h]
    }

    /// The scrollbar track: the full height at the right edge, as vanilla's `scrollBarX` and
    /// `scrollerHeight` place it (no inset).
    pub(crate) fn track(&self) -> [f32; 4] {
        let [x, y, w, h] = self.rect;
        [x + w - SCROLLBAR_W, y, SCROLLBAR_W, h.max(0.0)]
    }

    /// The thumb: its height follows the visible fraction between vanilla's minimum and the
    /// track less its eight-pixel travel.
    pub(crate) fn thumb(&self) -> Option<[f32; 4]> {
        let max = self.max_scroll();
        if max <= 0.0 {
            return None;
        }
        let [tx, ty, tw, th] = self.track();
        if th <= 0.0 {
            return None;
        }
        let content = self.content_height.max(1.0);
        let tallest = (th - 8.0).max(0.0);
        let height = if tallest <= 0.0 {
            th
        } else {
            (th * th / content).clamp(MIN_THUMB_H.min(tallest), tallest)
        };
        let y = ty + (th - height) * (self.scroll / max);
        Some([tx, y, tw, height])
    }

    fn set_from_thumb(&mut self, thumb_top: f32) {
        let [_, ty, _, th] = self.track();
        let thumb_h = self.thumb().map_or(th, |thumb| thumb[3]);
        let travel = th - thumb_h;
        if travel <= 0.0 || !thumb_top.is_finite() {
            return;
        }
        self.set_scroll((thumb_top - ty) / travel * self.max_scroll());
    }

    pub(crate) fn contains(&self, mouse: [f32; 2]) -> bool {
        let [x, y, w, h] = self.rect;
        w > 0.0 && h > 0.0 && mouse[0] >= x && mouse[1] >= y && mouse[0] < x + w && mouse[1] < y + h
    }

    /// Drop a drag capture, including when the pointer leaves the widget or focus moves away.
    pub(crate) fn clear_drag(&mut self) {
        self.dragging = None;
    }

    /// Handle a press on `button` in the scrollbar column. The thumb is dragged relative to where
    /// it was grabbed, so a press elsewhere on the track does not jump the content.
    pub(crate) fn mouse_clicked(
        &mut self,
        mouse: [f32; 2],
        button: i32,
        active: bool,
        visible: bool,
    ) -> bool {
        if button != 0 || !active || !visible || !self.contains(mouse) {
            return false;
        }
        let Some(thumb) = self.thumb() else {
            return false;
        };
        let [tx, ty, tw, th] = self.track();
        if mouse[0] < tx || mouse[0] >= tx + tw || mouse[1] < ty || mouse[1] >= ty + th {
            return false;
        }
        self.dragging = Some(mouse[1] - thumb[1]);
        true
    }

    pub(crate) fn mouse_dragged(&mut self, mouse: [f32; 2], button: i32, active: bool) -> bool {
        let Some(offset) = self.dragging else {
            return false;
        };
        if button != 0 || !active {
            return false;
        }
        self.set_from_thumb(mouse[1] - offset);
        true
    }

    pub(crate) fn mouse_released(&mut self, button: i32) -> bool {
        if button != 0 || self.dragging.is_none() {
            return false;
        }
        self.dragging = None;
        true
    }

    /// Handle one vertical wheel notch over the rectangle, scrolling `step` pixels per notch.
    pub(crate) fn mouse_scrolled(
        &mut self,
        mouse: [f32; 2],
        scroll: [f64; 2],
        active: bool,
        visible: bool,
        step: f32,
    ) -> bool {
        if !active || !visible || !self.contains(mouse) {
            return false;
        }
        // A horizontal-only wheel notch is not this area's vertical scroll.
        if !scroll[1].is_finite() || scroll[1] == 0.0 {
            return false;
        }
        self.scroll_by(-scroll[1] as f32 * step);
        true
    }
}

/// A viewport over content taller than its rectangle, with vanilla's scrollbar.
///
/// Give it its content with [`content`](Self::content): the callback draws inside the panel's
/// clip, at the scroll offset the panel owns. The panel handles the wheel and dragging its
/// scrollbar, and arrow/Page keys while focused; the scroll always clamps to
/// `0..=content_height - height`, and a content change re-clamps it.
// no wire: owns an in-process content callback.
#[non_exhaustive]
pub struct ScrollPanel {
    scroll: ScrollCore,
    active: bool,
    visible: bool,
    content: Option<Box<dyn FnMut(&mut dyn DrawContext, [f32; 4]) + Send>>,
    tooltip: Option<WidgetTooltip>,
}

impl ScrollPanel {
    /// An empty, active panel at `rect`, with `content_height` GUI pixels of content scrolled to
    /// the top.
    pub fn new(rect: [f32; 4], content_height: f32) -> Self {
        Self {
            scroll: ScrollCore::new(rect, content_height),
            active: true,
            visible: true,
            content: None,
            tooltip: None,
        }
    }

    /// Set the callback that draws the content; `viewport` is the visible part of the panel
    /// (`[x, y, w, h]` in GUI pixels) already scrolled. The callback runs inside the panel's clip.
    pub fn content(
        mut self,
        draw: impl FnMut(&mut dyn DrawContext, [f32; 4]) + Send + 'static,
    ) -> Self {
        self.content = Some(Box::new(draw));
        self
    }

    /// The content height in GUI pixels.
    pub fn content_height(&self) -> f32 {
        self.scroll.content_height()
    }

    /// Set the content height, keeping the scroll inside the new range.
    pub fn set_content_height(&mut self, content_height: f32) {
        self.scroll.set_content_height(content_height);
    }

    /// The current scroll, from 0 to [`max_scroll`](Self::max_scroll).
    pub fn scroll(&self) -> f32 {
        self.scroll.scroll()
    }

    /// Scroll to `scroll`, clamped.
    pub fn set_scroll(&mut self, scroll: f32) {
        self.scroll.set_scroll(scroll);
    }

    /// Scroll by `by` GUI pixels, clamped.
    pub fn scroll_by(&mut self, by: f32) {
        self.scroll.scroll_by(by);
    }

    /// The largest scroll: how much taller the content is than the panel.
    pub fn max_scroll(&self) -> f32 {
        self.scroll.max_scroll()
    }

    /// Set whether the panel takes input and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether the panel is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    fn viewport(&self) -> [f32; 4] {
        self.scroll.viewport()
    }

    /// The scrollbar thumb, for the engine's own tests.
    #[cfg(test)]
    pub(crate) fn thumb(&self) -> Option<[f32; 4]> {
        self.scroll.thumb()
    }
}

impl std::fmt::Debug for ScrollPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScrollPanel")
            .field("rect", &self.scroll.rect())
            .field("content_height", &self.scroll.content_height())
            .field("scroll", &self.scroll.scroll())
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_content", &self.content.is_some())
            .finish()
    }
}

impl ScreenWidget for ScrollPanel {
    fn bounds(&self) -> [f32; 4] {
        self.scroll.rect()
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
        _hovered: bool,
        _focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        let viewport = self.viewport();
        draw.fill(self.scroll.rect(), 0x8000_0000);
        let content_height = self.scroll.content_height();
        if let Some(content) = &mut self.content {
            let scroll = self.scroll.scroll();
            let mut clipped = |draw: &mut dyn DrawContext| {
                content(
                    draw,
                    [
                        viewport[0],
                        viewport[1] - scroll,
                        viewport[2],
                        content_height,
                    ],
                );
            };
            let _ = draw.with_scissor(viewport, &mut clipped);
        }
        if let Some(thumb) = self.scroll.thumb() {
            draw.gui_nine_slice(
                "widget/scroller_background",
                self.scroll.track(),
                0xFFFF_FFFF,
            );
            draw.gui_nine_slice("widget/scroller", thumb, 0xFFFF_FFFF);
        }
    }

    fn mouse_clicked(
        &mut self,
        _host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
        _double_click: bool,
    ) -> bool {
        self.scroll
            .mouse_clicked(mouse, button, self.active, self.visible)
    }

    fn mouse_dragged(
        &mut self,
        _host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _delta: [f32; 2],
        _modifiers: u32,
    ) -> bool {
        self.scroll.mouse_dragged(mouse, button, self.active)
    }

    fn mouse_released(
        &mut self,
        _host: &mut dyn ClientHost,
        _mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
    ) -> bool {
        self.scroll.mouse_released(button)
    }

    fn mouse_scrolled(
        &mut self,
        _host: &mut dyn ClientHost,
        mouse: [f32; 2],
        scroll: [f64; 2],
        _modifiers: u32,
    ) -> bool {
        self.scroll
            .mouse_scrolled(mouse, scroll, self.active, self.visible, WHEEL_STEP)
    }

    fn key_pressed(
        &mut self,
        _host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible {
            return false;
        }
        let page = self.scroll.viewport()[3];
        match key {
            "key.keyboard.up" => self.scroll.scroll_by(-WHEEL_STEP),
            "key.keyboard.down" => self.scroll.scroll_by(WHEEL_STEP),
            "key.keyboard.page.up" => self.scroll.scroll_by(-page),
            "key.keyboard.page.down" => self.scroll.scroll_by(page),
            "key.keyboard.home" => self.scroll.set_scroll(0.0),
            "key.keyboard.end" => self.scroll.set_scroll(self.scroll.max_scroll()),
            _ => return false,
        }
        true
    }

    fn set_focused(&mut self, focused: bool) {
        if !focused {
            self.scroll.clear_drag();
        }
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}
