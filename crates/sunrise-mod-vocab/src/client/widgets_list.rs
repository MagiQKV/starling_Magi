//! A typed scrolling selection list for mod screens (vanilla `AbstractSelectionList` /
//! `ObjectSelectionList`), mounted with [`ScreenWidgets::add_widget`]
//! (crate::ScreenWidgets::add_widget).

use super::scroll_panel::ScrollCore;
use super::{ScreenWidget, WidgetNarration, WidgetTooltip};
use crate::{ClientHost, DrawContext, Text};

/// `ObjectSelectionList`'s default row height.
pub const DEFAULT_ROW_HEIGHT: f32 = 20.0;
/// The horizontal padding inside a row (`AbstractSelectionList.getRowLeft`).
const ROW_PADDING: f32 = 2.0;

/// A clipped list of text rows with one selected row, vanilla's `ObjectSelectionList`.
///
/// The list owns the scroll from `0` to `max_scroll()`. A click on a visible row selects it, a
/// double click also activates it, dragging the scrollbar scrolls, and the wheel scrolls half a
/// row per notch while the pointer is over the list (a horizontal-only notch is ignored). While
/// focused, the arrow keys move the selection, Page Up/Down move it by a viewport, Home/End jump
/// to the first/last row, and Enter or Space activates the selected row. An arrow that has no row
/// left to move to returns `false`, so the focus leaves the list at either end. Clicks in the
/// scrollbar column or outside the list are not row hits.
///
/// Rows draw inside the viewport clip with vanilla's two-rectangle selection
/// (`ObjectSelectionList.renderSelection`); the scrollbar uses vanilla's `widget/scroller` sprites.
// no wire: owns in-process selection and activation callbacks.
#[non_exhaustive]
pub struct SelectionList {
    scroll: ScrollCore,
    entries: Vec<Text>,
    selected: Option<usize>,
    row_height: f32,
    active: bool,
    visible: bool,
    tooltip: Option<WidgetTooltip>,
    on_select: Option<Box<dyn FnMut(usize, &mut dyn ClientHost) + Send>>,
    on_activate: Option<Box<dyn FnMut(usize, &mut dyn ClientHost) + Send>>,
}

impl SelectionList {
    /// An empty, active list over `entries`, with rows `row_height` GUI pixels high
    /// (`ObjectSelectionList.itemHeight`), no selection and the scroll at the top.
    ///
    /// A non-finite or non-positive height is clamped to the smallest positive float so the list
    /// still divides positions; the list imposes no other bound on it.
    pub fn new(rect: [f32; 4], entries: Vec<Text>, row_height: f32) -> Self {
        Self {
            scroll: ScrollCore::new(rect, 0.0),
            entries,
            selected: None,
            row_height: sane_row_height(row_height),
            active: true,
            visible: true,
            tooltip: None,
            on_select: None,
            on_activate: None,
        }
        .with_content_height()
    }

    fn with_content_height(mut self) -> Self {
        self.scroll.set_content_height(self.content_height());
        self
    }

    /// Set the row height in GUI pixels (`ObjectSelectionList.itemHeight`). A non-finite or
    /// non-positive height is ignored.
    pub fn row_height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.row_height = height;
            self.scroll.set_content_height(self.content_height());
        }
        self
    }

    /// The row height in GUI pixels.
    pub fn row_height_value(&self) -> f32 {
        self.row_height
    }

    /// The rows.
    pub fn entries(&self) -> &[Text] {
        &self.entries
    }

    /// Replace the rows, clearing a selection that no longer exists and re-clamping the scroll.
    pub fn set_entries(&mut self, entries: Vec<Text>) {
        self.entries = entries;
        if let Some(index) = self.selected
            && index >= self.entries.len()
        {
            self.selected = None;
        }
        self.scroll.set_content_height(self.content_height());
    }

    /// The selected row, if any.
    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    /// Select `index` without running the selection callback. Returns whether the selection
    /// changed; an out-of-range index clears the selection.
    pub fn set_selected(&mut self, index: Option<usize>) -> bool {
        let index = index.filter(|index| *index < self.entries.len());
        if self.selected == index {
            return false;
        }
        self.selected = index;
        if let Some(index) = index {
            self.ensure_visible(index);
        }
        true
    }

    /// Select `index` and scroll it into view without running the selection callback. Returns
    /// whether the selection changed.
    pub fn select(&mut self, index: usize) -> bool {
        self.set_selected(Some(index))
    }

    /// The current scroll, from 0 to [`max_scroll`](Self::max_scroll).
    pub fn scroll(&self) -> f32 {
        self.scroll.scroll()
    }

    /// Scroll to `scroll`, clamped.
    pub fn set_scroll(&mut self, scroll: f32) {
        self.scroll.set_scroll(scroll);
    }

    /// The largest scroll: the content taller than the viewport.
    pub fn max_scroll(&self) -> f32 {
        self.scroll.max_scroll()
    }

    /// Set whether the list accepts input and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether the list is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// Attach a tooltip shown on hover or keyboard focus.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    /// Run `callback` when a click or key selects another row.
    pub fn on_select(
        mut self,
        callback: impl FnMut(usize, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_select = Some(Box::new(callback));
        self
    }

    /// Run `callback` on Enter, Space, or a double click on the selected row.
    pub fn on_activate(
        mut self,
        callback: impl FnMut(usize, &mut dyn ClientHost) + Send + 'static,
    ) -> Self {
        self.on_activate = Some(Box::new(callback));
        self
    }

    fn content_height(&self) -> f32 {
        self.entries.len() as f32 * self.row_height
    }

    /// The visible part of the content: the list less the scrollbar column.
    fn viewport(&self) -> [f32; 4] {
        self.scroll.viewport()
    }

    /// The rectangle of row `index`, scrolled and padded (`AbstractSelectionList.getRowLeft` /
    /// `getRowWidth`). It may lie outside the viewport; callers clip.
    fn row_rect(&self, index: usize) -> [f32; 4] {
        let [vx, vy, vw, _] = self.viewport();
        let left = vx + ROW_PADDING;
        let width = (vw - 2.0 * ROW_PADDING).max(0.0);
        let top = vy - self.scroll.scroll() + index as f32 * self.row_height;
        [left, top, width, self.row_height]
    }

    /// The row under `mouse`, only inside the viewport and inside the row's padded width.
    fn index_at(&self, mouse: [f32; 2]) -> Option<usize> {
        let [_, vy, _, vh] = self.viewport();
        let scrolled = mouse[1] - vy + self.scroll.scroll();
        if vh <= 0.0 || scrolled < 0.0 {
            return None;
        }
        let index = (scrolled / self.row_height).floor() as usize;
        if index >= self.entries.len() {
            return None;
        }
        let row = self.row_rect(index);
        if mouse[0] < row[0]
            || mouse[0] >= row[0] + row[2]
            || mouse[1] < row[1]
            || mouse[1] >= row[1] + row[3]
        {
            return None;
        }
        Some(index)
    }

    /// How many whole rows the viewport shows, at least one.
    fn visible_rows(&self) -> usize {
        let rows = (self.viewport()[3] / self.row_height).floor();
        if rows.is_finite() && rows >= 1.0 {
            rows as usize
        } else {
            1
        }
    }

    /// Scroll just enough to make row `index` fully visible.
    fn ensure_visible(&mut self, index: usize) {
        let viewport_h = self.viewport()[3];
        let scroll = self.scroll.scroll();
        let top = index as f32 * self.row_height;
        let bottom = top + self.row_height;
        if top < scroll {
            self.scroll.set_scroll(top);
        } else if bottom > scroll + viewport_h {
            self.scroll.set_scroll(bottom - viewport_h);
        }
    }

    fn notify_select(&mut self, index: usize, changed: bool, host: &mut dyn ClientHost) {
        if changed && let Some(callback) = &mut self.on_select {
            callback(index, host);
        }
    }

    fn activate(&mut self, host: &mut dyn ClientHost) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        if let Some(callback) = &mut self.on_activate {
            callback(index, host);
        }
        true
    }

    /// The selected and hovered rows with their narration, for the screen reader.
    fn narrate(&self, mouse: [f32; 2]) -> WidgetNarration {
        let row = |index: usize| self.entries.get(index).map(|entry| (index, entry.clone()));
        WidgetNarration::List {
            total: self.entries.len(),
            hovered: self.index_at(mouse).and_then(row),
            selected: self.selected.and_then(row),
        }
    }
}

fn sane_row_height(height: f32) -> f32 {
    if height.is_finite() && height > 0.0 {
        height
    } else {
        f32::MIN_POSITIVE
    }
}

impl std::fmt::Debug for SelectionList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectionList")
            .field("rect", &self.scroll.rect())
            .field("entries", &self.entries)
            .field("selected", &self.selected)
            .field("scroll", &self.scroll.scroll())
            .field("row_height", &self.row_height)
            .field("active", &self.active)
            .field("visible", &self.visible)
            .field("has_on_select", &self.on_select.is_some())
            .field("has_on_activate", &self.on_activate.is_some())
            .finish()
    }
}

impl ScreenWidget for SelectionList {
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
        mouse: [f32; 2],
        _hovered: bool,
        focused: bool,
        _partial_tick: f32,
    ) {
        if !self.visible {
            return;
        }
        let viewport = self.viewport();
        if viewport[2] <= 0.0 || viewport[3] <= 0.0 {
            return;
        }
        let hovered = if self.active {
            self.index_at(mouse)
        } else {
            None
        };
        let selected = self.selected;
        let entries = &self.entries;
        let mut paint = |draw: &mut dyn DrawContext| {
            for (index, entry) in entries.iter().enumerate() {
                let row = self.row_rect(index);
                if row[1] + row[3] <= viewport[1] || row[1] >= viewport[1] + viewport[3] {
                    continue;
                }
                if selected == Some(index) {
                    // `ObjectSelectionList.renderSelection`: an outer band and a lighter inner
                    // one, one GUI pixel apart, brighter while the list is focused.
                    let inner = if focused { 0xFFFF_FFFF } else { 0xFF80_8080 };
                    draw.fill(
                        [row[0] - 1.0, row[1] - 2.0, row[2] + 2.0, row[3] + 4.0],
                        0xFF00_0000,
                    );
                    draw.fill([row[0], row[1] - 1.0, row[2], row[3] + 2.0], inner);
                } else if hovered == Some(index) {
                    draw.fill(row, 0x33FF_FFFF);
                }
                let color = if selected == Some(index) {
                    0xFFFF_FFFF
                } else {
                    0xFFE0_E0E0
                };
                let _ = draw.scrolling_text(entry, row, color);
            }
        };
        let _ = draw.with_scissor(viewport, &mut paint);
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
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        _modifiers: u32,
        double_click: bool,
    ) -> bool {
        if button != 0 || !self.active || !self.visible {
            return false;
        }
        if !self.scroll.contains(mouse) {
            return false;
        }
        if self
            .scroll
            .mouse_clicked(mouse, button, self.active, self.visible)
        {
            return true;
        }
        let Some(index) = self.index_at(mouse) else {
            return false;
        };
        let changed = self.selected != Some(index);
        self.selected = Some(index);
        self.notify_select(index, changed, host);
        if double_click {
            self.activate(host);
        }
        true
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
        // `AbstractSelectionList.mouseScrolled`: half an item per notch.
        let step = self.row_height / 2.0;
        self.scroll
            .mouse_scrolled(mouse, scroll, self.active, self.visible, step)
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        _repeat: bool,
        _modifiers: u32,
    ) -> bool {
        if !self.active || !self.visible {
            return false;
        }
        let before = self.selected;
        match key {
            "key.keyboard.up" => {
                let Some(index) = self.selected else {
                    self.set_selected(Some(0));
                    return self.notify_selection(before, host);
                };
                // At the first row there is no row above, so the focus can leave the list.
                if index == 0 {
                    return false;
                }
                self.set_selected(Some(index - 1));
            }
            "key.keyboard.down" => {
                let Some(index) = self.selected else {
                    if self.entries.is_empty() {
                        return false;
                    }
                    self.set_selected(Some(0));
                    return self.notify_selection(before, host);
                };
                if index + 1 >= self.entries.len() {
                    return false;
                }
                self.set_selected(Some(index + 1));
            }
            "key.keyboard.page.up" => {
                let index = self.selected.unwrap_or(0);
                let step = self.visible_rows().min(index);
                let next = index.saturating_sub(step);
                self.set_selected(Some(next));
            }
            "key.keyboard.page.down" => {
                let index = self.selected.unwrap_or(0);
                let remaining = self.entries.len().saturating_sub(index + 1);
                let step = self.visible_rows().min(remaining);
                // Bound the step before adding: `visible_rows` may saturate for a tiny row
                // height, and `index + usize::MAX` must never overflow.
                let next = index + step;
                self.set_selected(Some(next));
            }
            "key.keyboard.home" => {
                if self.entries.is_empty() {
                    return false;
                }
                self.set_selected(Some(0));
            }
            "key.keyboard.end" => {
                if self.entries.is_empty() {
                    return false;
                }
                self.set_selected(Some(self.entries.len() - 1));
            }
            "key.keyboard.enter" | "key.keyboard.space" => return self.activate(host),
            _ => return false,
        }
        self.notify_selection(before, host)
    }

    fn set_focused(&mut self, focused: bool) {
        if focused {
            // `AbstractSelectionList.setFocused(true)` selects the first row when none was
            // picked, so the list is usable from the keyboard as soon as it is tabbed into.
            if self.selected.is_none() && !self.entries.is_empty() {
                self.selected = Some(0);
            }
        } else {
            // A focus change ends any scrollbar drag: the press capture is gone.
            self.scroll.clear_drag();
        }
    }

    fn narration(&self, mouse: [f32; 2]) -> Option<WidgetNarration> {
        Some(self.narrate(mouse))
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        self.tooltip.clone()
    }
}

impl SelectionList {
    fn notify_selection(&mut self, before: Option<usize>, host: &mut dyn ClientHost) -> bool {
        if let Some(index) = self.selected
            && before != self.selected
        {
            self.notify_select(index, true, host);
        }
        true
    }
}
