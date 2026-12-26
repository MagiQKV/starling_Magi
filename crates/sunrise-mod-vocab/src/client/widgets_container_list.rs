//! A scrolled list of rows that own interactive child [`ScreenWidget`]s
//! (vanilla `ContainerObjectSelectionList` / `OptionsList`), mounted with
//! [`ScreenWidgets::add_widget`](crate::ScreenWidgets::add_widget).
//!
//! Built on the scroll core that `ScrollPanel` and `SelectionList` share (viewport, scrollbar,
//! wheel, and thumb drag), so there is one scroll implementation across list widgets.

use super::scroll_panel::ScrollCore;
use super::{ScreenWidget, WidgetTooltip};
use crate::{
    ClientHost, DrawContext, Gui3dError, Gui3dSubject, Gui3dView, GuiCanvas, GuiClipRefusal,
    GuiDrawError, GuiEntity, GuiEntityError, GuiEntityView, Identifier, ItemKey, ItemStack, Scene,
    SceneError, SceneView, Text, TextFormError, TooltipFont,
};

/// Vanilla `OptionsList` row height in GUI pixels (`25` px for a `20` px widget plus `5` px gap).
pub const DEFAULT_OPTIONS_ROW_HEIGHT: f32 = 25.0;

/// Vanilla `AbstractSelectionList` top/bottom content padding in GUI pixels (`getY() + 2` for
/// the first row and `+ 4` total content height).
const DEFAULT_HEADER_PADDING: f32 = 2.0;

/// One row of a [`ContainerObjectSelectionList`] (`ContainerObjectSelectionList.Entry`), owning
/// interactive child [`ScreenWidget`]s positioned in row-local GUI coordinates (`[0, 0]` is the
/// row's top-left corner inside the list's content column).
// no wire: owns in-process child `ScreenWidget` trait objects.
#[non_exhaustive]
pub struct ContainerListEntry {
    children: Vec<Box<dyn ScreenWidget>>,
    height: Option<f32>,
}

impl ContainerListEntry {
    /// A row owning `children`, positioned in row-local GUI pixels.
    pub fn new(children: Vec<Box<dyn ScreenWidget>>) -> Self {
        Self {
            children,
            height: None,
        }
    }

    /// A row owning one child widget (for example, a full-width slider or header).
    pub fn single(widget: impl ScreenWidget) -> Self {
        Self::new(vec![Box::new(widget)])
    }

    /// A two-widget row (matching vanilla `OptionsList.Entry` left/right option pairs).
    pub fn pair(left: impl ScreenWidget, right: impl ScreenWidget) -> Self {
        Self::new(vec![Box::new(left), Box::new(right)])
    }

    /// Override this row's height in GUI pixels instead of using the list's default row height.
    pub fn height(mut self, height: f32) -> Self {
        if height.is_finite() && height > 0.0 {
            self.height = Some(height);
        }
        self
    }

    /// The child widgets owned by this row.
    pub fn children(&self) -> &[Box<dyn ScreenWidget>] {
        &self.children
    }
}

impl std::fmt::Debug for ContainerListEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerListEntry")
            .field("child_count", &self.children.len())
            .field("height", &self.height)
            .finish()
    }
}

/// A scrolled list of interactive child-widget rows (vanilla `ContainerObjectSelectionList`,
/// used for `OptionsList` and similar settings screens).
///
/// Shares the viewport, scrollbar geometry, and thumb-drag behaviour of `ScrollPanel` and
/// `SelectionList`, and scrolls half a row per wheel notch as `AbstractSelectionList` does.
/// Each row's children are drawn clipped to the viewport and translated to the row's scrolled
/// position; pointer hit-testing is clipped to the viewport and excludes the scrollbar column.
/// Tab and arrow keys traverse active children across rows, scrolling each focused row into view,
/// and hand focus back to the enclosing screen when stepping past the first or last active child.
// no wire: owns in-process child `ScreenWidget` trait objects.
#[non_exhaustive]
pub struct ContainerObjectSelectionList {
    scroll: ScrollCore,
    active: bool,
    visible: bool,
    row_height: f32,
    row_width: Option<f32>,
    header_padding: f32,
    rows_height: f32,
    entries: Vec<ContainerListEntry>,
    focused_child: Option<(usize, usize)>,
    hovered_child: Option<(usize, usize)>,
    active_drag_child: Option<(usize, usize, i32)>,
    list_focused: bool,
    menu_background: Option<(bool, bool)>,
    tooltip: Option<WidgetTooltip>,
}

impl ContainerObjectSelectionList {
    /// An empty, active list at `rect` (`[x, y, width, height]` in GUI pixels) with `row_height`
    /// GUI pixels per row (falls back to [`DEFAULT_OPTIONS_ROW_HEIGHT`] when non-positive).
    pub fn new(rect: [f32; 4], row_height: f32) -> Self {
        let row_height = if row_height.is_finite() && row_height > 0.0 {
            row_height
        } else {
            DEFAULT_OPTIONS_ROW_HEIGHT
        };
        Self {
            scroll: ScrollCore::new(rect, 0.0),
            active: true,
            visible: true,
            row_height,
            row_width: None,
            header_padding: DEFAULT_HEADER_PADDING,
            rows_height: 0.0,
            entries: Vec::new(),
            focused_child: None,
            hovered_child: None,
            active_drag_child: None,
            list_focused: false,
            menu_background: None,
            tooltip: None,
        }
    }

    /// Center each row's content column to `width` GUI pixels inside the list width (matching
    /// vanilla `AbstractSelectionList.getRowWidth`, e.g. `310.0` for `OptionsList`). The
    /// scrollbar stays at the list's right edge, as `ScrollPanel`'s and `SelectionList`'s do.
    pub fn row_width(mut self, width: f32) -> Self {
        if width.is_finite() && width > 0.0 {
            self.row_width = Some(width);
        }
        self
    }

    /// Top and bottom content padding in GUI pixels (defaults to `2.0`).
    pub fn header_padding(mut self, padding: f32) -> Self {
        if padding.is_finite() && padding >= 0.0 {
            self.header_padding = padding;
            self.sync_content_height();
        }
        self
    }

    /// Draw vanilla's tiled menu background (and optional header/footer piping) behind the list
    /// instead of a flat translucent fill.
    pub fn menu_background(mut self, in_world: bool, piping: bool) -> Self {
        self.menu_background = Some((in_world, piping));
        self
    }

    /// Populate the list with `entries`.
    pub fn entries(mut self, entries: Vec<ContainerListEntry>) -> Self {
        self.entries = entries;
        self.recompute_content_height();
        self
    }

    /// Append one row to the list.
    pub fn push_entry(&mut self, entry: ContainerListEntry) {
        let h = entry.height.unwrap_or(self.row_height);
        self.entries.push(entry);
        let next = self.rows_height + h;
        if next.is_finite() {
            self.rows_height = next;
        }
        self.sync_content_height();
    }

    /// Remove all rows and reset scroll and child focus state.
    pub fn clear_entries(&mut self) {
        self.entries.clear();
        self.rows_height = 0.0;
        self.focused_child = None;
        self.hovered_child = None;
        self.active_drag_child = None;
        self.sync_content_height();
    }

    /// Number of rows currently in the list.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Current vertical scroll offset in GUI pixels (`0.0..=max_scroll()`).
    pub fn scroll(&self) -> f32 {
        self.scroll.scroll()
    }

    /// Set the vertical scroll offset, clamped to `0.0..=max_scroll()`.
    pub fn set_scroll(&mut self, scroll: f32) {
        self.scroll.set_scroll(scroll);
    }

    /// Largest valid scroll offset in GUI pixels.
    pub fn max_scroll(&self) -> f32 {
        self.scroll.max_scroll()
    }

    /// Currently focused `(row_index, child_index)`, if any.
    pub fn focused_child(&self) -> Option<(usize, usize)> {
        self.focused_child
    }

    /// Scroll the minimum amount needed to bring `row` completely inside the viewport.
    pub fn scroll_into_view(&mut self, row: usize) {
        let Some((top, height)) = self.row_span(row) else {
            return;
        };
        let viewport_h = self.scroll.viewport()[3];
        if viewport_h <= 0.0 {
            return;
        }
        let current = self.scroll.scroll();
        if top < current {
            self.scroll.set_scroll(top);
        } else if top + height > current + viewport_h {
            self.scroll.set_scroll(top + height - viewport_h);
        }
    }

    /// Set whether the list takes input and Tab focus.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Set whether the list is drawn and interactive.
    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        if !visible {
            self.hovered_child = None;
        }
        self
    }

    /// Attach a fallback tooltip shown when no hovered or focused child supplies one.
    pub fn tooltip(mut self, tooltip: WidgetTooltip) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    fn is_visible(&self) -> bool {
        self.visible
    }

    fn is_active(&self) -> bool {
        self.active
    }

    /// Whether `mouse` is inside the viewport (the list less its scrollbar column).
    fn in_viewport(&self, mouse: [f32; 2]) -> bool {
        let [x, y, w, h] = self.scroll.viewport();
        w > 0.0 && h > 0.0 && mouse[0] >= x && mouse[1] >= y && mouse[0] < x + w && mouse[1] < y + h
    }

    fn row_height_of(&self, row: usize) -> f32 {
        self.entries
            .get(row)
            .and_then(|e| e.height)
            .unwrap_or(self.row_height)
    }

    fn row_span(&self, row: usize) -> Option<(f32, f32)> {
        if row >= self.entries.len() {
            return None;
        }
        let mut y = self.header_padding;
        for i in 0..row {
            y += self.row_height_of(i);
        }
        Some((y, self.row_height_of(row)))
    }

    fn row_origin_x(&self) -> f32 {
        // Vanilla `AbstractSelectionList.getRowLeft`: `x + width / 2 - rowWidth / 2` in full list width.
        let [x, _, w, _] = self.scroll.rect();
        match self.row_width {
            Some(rw) if rw < w => x + ((w - rw) * 0.5).floor(),
            _ => x,
        }
    }

    fn row_origin(&self, row: usize) -> Option<[f32; 2]> {
        let (top, _) = self.row_span(row)?;
        let vy = self.scroll.viewport()[1];
        Some([self.row_origin_x(), vy + top - self.scroll.scroll()])
    }

    fn sync_content_height(&mut self) {
        let total = if self.entries.is_empty() {
            0.0
        } else {
            self.rows_height + 2.0 * self.header_padding
        };
        if total.is_finite() {
            self.scroll.set_content_height(total);
        }
    }

    fn recompute_content_height(&mut self) {
        let sum: f32 = (0..self.entries.len()).map(|i| self.row_height_of(i)).sum();
        self.rows_height = if sum.is_finite() { sum } else { 0.0 };
        self.sync_content_height();
    }

    fn child_is_focusable(&self, row: usize, child: usize) -> bool {
        self.entries
            .get(row)
            .and_then(|e| e.children.get(child))
            .is_some_and(|w| w.visible() && w.active())
    }

    fn set_focused_child(&mut self, next: Option<(usize, usize)>) {
        if self.focused_child == next {
            return;
        }
        if let Some((old_r, old_c)) = self.focused_child
            && let Some(w) = self
                .entries
                .get_mut(old_r)
                .and_then(|e| e.children.get_mut(old_c))
        {
            w.set_focused(false);
        }
        self.focused_child = next;
        if let Some((new_r, new_c)) = next {
            self.scroll_into_view(new_r);
            if let Some(w) = self
                .entries
                .get_mut(new_r)
                .and_then(|e| e.children.get_mut(new_c))
            {
                w.set_focused(true);
            }
        }
    }

    fn focusable_children(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for (r, entry) in self.entries.iter().enumerate() {
            for (c, child) in entry.children.iter().enumerate() {
                if child.visible() && child.active() {
                    out.push((r, c));
                }
            }
        }
        out
    }

    fn step_tab_focus(&mut self, forward: bool) -> bool {
        let list = self.focusable_children();
        if list.is_empty() {
            self.set_focused_child(None);
            return false;
        }
        match self.focused_child {
            None => {
                let target = if forward {
                    list[0]
                } else {
                    list[list.len() - 1]
                };
                self.set_focused_child(Some(target));
                true
            }
            Some(cur) => {
                let pos = list.iter().position(|&item| item == cur);
                let next = match (pos, forward) {
                    (Some(i), true) if i + 1 < list.len() => Some(list[i + 1]),
                    (Some(i), false) if i > 0 => Some(list[i - 1]),
                    (None, true) => Some(list[0]),
                    (None, false) => Some(list[list.len() - 1]),
                    _ => None,
                };
                if let Some(target) = next {
                    self.set_focused_child(Some(target));
                    true
                } else {
                    // Stepping past the end/start hands focus back to the screen.
                    self.set_focused_child(None);
                    false
                }
            }
        }
    }

    fn step_row_focus(&mut self, delta: isize) -> bool {
        let Some((cur_r, cur_c)) = self.focused_child else {
            return self.step_tab_focus(delta >= 0);
        };
        let mut r = cur_r as isize + delta;
        while r >= 0 && (r as usize) < self.entries.len() {
            let row_idx = r as usize;
            let active_cols: Vec<usize> = self.entries[row_idx]
                .children
                .iter()
                .enumerate()
                .filter_map(|(c, w)| (w.visible() && w.active()).then_some(c))
                .collect();
            if !active_cols.is_empty() {
                let target_c = active_cols
                    .iter()
                    .copied()
                    .min_by_key(|&c| c.abs_diff(cur_c))
                    .unwrap_or(active_cols[0]);
                self.set_focused_child(Some((row_idx, target_c)));
                return true;
            }
            r += delta;
        }
        false
    }

    fn hit_test_child(&self, mouse: [f32; 2]) -> Option<(usize, usize, [f32; 2])> {
        if !self.in_viewport(mouse) {
            return None;
        }
        let [_, vy, _, _] = self.scroll.viewport();
        let row_x = self.row_origin_x();
        let mut y = vy + self.header_padding - self.scroll.scroll();
        for (r, entry) in self.entries.iter().enumerate() {
            let h = self.row_height_of(r);
            if mouse[1] >= y && mouse[1] < y + h {
                let local = [mouse[0] - row_x, mouse[1] - y];
                for (c, child) in entry.children.iter().enumerate() {
                    if !child.visible() || !child.active() {
                        continue;
                    }
                    let [cx, cy, cw, ch] = child.bounds();
                    if local[0] >= cx && local[1] >= cy && local[0] < cx + cw && local[1] < cy + ch
                    {
                        return Some((r, c, local));
                    }
                }
            }
            y += h;
        }
        None
    }
}

impl std::fmt::Debug for ContainerObjectSelectionList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContainerObjectSelectionList")
            .field("scroll", &self.scroll)
            .field("row_height", &self.row_height)
            .field("row_width", &self.row_width)
            .field("entry_count", &self.entries.len())
            .field("focused_child", &self.focused_child)
            .finish()
    }
}

impl ScreenWidget for ContainerObjectSelectionList {
    fn bounds(&self) -> [f32; 4] {
        self.scroll.rect()
    }

    fn visible(&self) -> bool {
        self.is_visible()
    }

    fn active(&self) -> bool {
        self.is_active()
    }

    fn render(
        &mut self,
        host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        mouse: [f32; 2],
        hovered: bool,
        focused: bool,
        partial_tick: f32,
    ) {
        if !self.is_visible() {
            return;
        }
        let rect = self.scroll.rect();
        let viewport = self.scroll.viewport();
        match self.menu_background {
            Some((in_world, piping)) => {
                draw.draw_menu_background_with_piping(rect, in_world, piping);
            }
            None => {
                draw.fill(rect, 0x8000_0000);
            }
        }

        self.hovered_child = if hovered {
            self.hit_test_child(mouse).map(|(r, c, _)| (r, c))
        } else {
            None
        };

        let row_x = self.row_origin_x();
        let scroll = self.scroll.scroll();
        let header_padding = self.header_padding;
        let default_row_h = self.row_height;
        let focused_child = if focused { self.focused_child } else { None };
        let hovered_child = self.hovered_child;
        let entries = &mut self.entries;

        let mut draw_rows = |draw: &mut dyn DrawContext| {
            let mut y = viewport[1] + header_padding - scroll;
            let clip_bottom = viewport[1] + viewport[3];
            for (r, entry) in entries.iter_mut().enumerate() {
                let h = entry.height.unwrap_or(default_row_h);
                if y + h > viewport[1] && y < clip_bottom {
                    let local_mouse = [mouse[0] - row_x, mouse[1] - y];
                    let mut offset_draw = OffsetDrawContext {
                        inner: draw,
                        offset: [row_x, y],
                        clip: viewport,
                    };
                    for (c, child) in entry.children.iter_mut().enumerate() {
                        if !child.visible() {
                            continue;
                        }
                        let is_hovered = hovered_child == Some((r, c));
                        let is_focused = focused_child == Some((r, c));
                        child.render(
                            host,
                            &mut offset_draw,
                            local_mouse,
                            is_hovered,
                            is_focused,
                            partial_tick,
                        );
                    }
                }
                y += h;
            }
        };
        let _ = draw.with_scissor(viewport, &mut draw_rows);
        if let Some(thumb) = self.scroll.thumb() {
            draw.gui_nine_slice(
                "widget/scroller_background",
                self.scroll.track(),
                0xFFFF_FFFF,
            );
            draw.gui_nine_slice("widget/scroller", thumb, 0xFFFF_FFFF);
        }
    }

    fn mouse_moved(&mut self, host: &mut dyn ClientHost, mouse: [f32; 2]) {
        if !self.is_visible() {
            self.hovered_child = None;
            return;
        }
        self.hovered_child = self.hit_test_child(mouse).map(|(r, c, _)| (r, c));
        if !self.in_viewport(mouse) {
            return;
        }
        let [_, vy, _, vh] = self.scroll.viewport();
        let row_x = self.row_origin_x();
        let mut y = vy + self.header_padding - self.scroll.scroll();
        for entry in &mut self.entries {
            let h = entry.height.unwrap_or(self.row_height);
            if y + h > vy && y < vy + vh {
                let local = [mouse[0] - row_x, mouse[1] - y];
                for child in &mut entry.children {
                    if child.visible() {
                        child.mouse_moved(host, local);
                    }
                }
            }
            y += h;
        }
    }

    fn mouse_clicked(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        modifiers: u32,
        double_click: bool,
    ) -> bool {
        if !self.is_active() || !self.is_visible() {
            return false;
        }
        if self
            .scroll
            .mouse_clicked(mouse, button, self.active, self.visible)
        {
            return true;
        }
        let Some((r, c, local)) = self.hit_test_child(mouse) else {
            return false;
        };
        let Some(child) = self.entries.get_mut(r).and_then(|e| e.children.get_mut(c)) else {
            return false;
        };
        let handled = child.mouse_clicked(host, local, button, modifiers, double_click);
        if handled {
            let wants_focus = child.should_take_focus_after_interaction();
            self.active_drag_child = Some((r, c, button));
            if wants_focus {
                self.set_focused_child(Some((r, c)));
            }
        }
        handled
    }

    fn mouse_dragged(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        delta: [f32; 2],
        modifiers: u32,
    ) -> bool {
        if !self.is_active() || !self.is_visible() {
            return false;
        }
        if self.scroll.mouse_dragged(mouse, button, self.active) {
            return true;
        }
        let Some((r, c, pressed_button)) = self.active_drag_child else {
            return false;
        };
        if button != pressed_button {
            return false;
        }
        let Some(origin) = self.row_origin(r) else {
            return false;
        };
        let local = [mouse[0] - origin[0], mouse[1] - origin[1]];
        self.entries
            .get_mut(r)
            .and_then(|e| e.children.get_mut(c))
            .is_some_and(|child| child.mouse_dragged(host, local, button, delta, modifiers))
    }

    fn mouse_released(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        button: i32,
        modifiers: u32,
    ) -> bool {
        if self.scroll.mouse_released(button) {
            return true;
        }
        let Some((r, c, pressed_button)) = self.active_drag_child else {
            return false;
        };
        if button != pressed_button {
            return false;
        }
        self.active_drag_child = None;
        let Some(origin) = self.row_origin(r) else {
            return false;
        };
        let local = [mouse[0] - origin[0], mouse[1] - origin[1]];
        self.entries
            .get_mut(r)
            .and_then(|e| e.children.get_mut(c))
            .is_some_and(|child| child.mouse_released(host, local, button, modifiers))
    }

    fn mouse_scrolled(
        &mut self,
        host: &mut dyn ClientHost,
        mouse: [f32; 2],
        scroll: [f64; 2],
        modifiers: u32,
    ) -> bool {
        if !self.is_active() || !self.is_visible() || !self.scroll.contains(mouse) {
            return false;
        }
        if let Some((r, c, local)) = self.hit_test_child(mouse)
            && self
                .entries
                .get_mut(r)
                .and_then(|e| e.children.get_mut(c))
                .is_some_and(|child| child.mouse_scrolled(host, local, scroll, modifiers))
        {
            return true;
        }
        // `AbstractSelectionList.mouseScrolled`: half an item per notch.
        let step = self.row_height / 2.0;
        self.scroll
            .mouse_scrolled(mouse, scroll, self.active, self.visible, step)
    }

    fn key_pressed(
        &mut self,
        host: &mut dyn ClientHost,
        key: &str,
        repeat: bool,
        modifiers: u32,
    ) -> bool {
        if !self.is_active() || !self.is_visible() {
            return false;
        }
        if let Some((r, c)) = self.focused_child
            && self.child_is_focusable(r, c)
            && self
                .entries
                .get_mut(r)
                .and_then(|e| e.children.get_mut(c))
                .is_some_and(|child| child.key_pressed(host, key, repeat, modifiers))
        {
            return true;
        }
        match key {
            "key.keyboard.tab" => {
                let shift = (modifiers & 1) != 0;
                self.step_tab_focus(!shift)
            }
            "key.keyboard.up" => self.step_row_focus(-1),
            "key.keyboard.down" => self.step_row_focus(1),
            _ => false,
        }
    }

    fn key_released(&mut self, host: &mut dyn ClientHost, key: &str, modifiers: u32) -> bool {
        if !self.is_active() || !self.is_visible() {
            return false;
        }
        let Some((r, c)) = self.focused_child else {
            return false;
        };
        self.entries
            .get_mut(r)
            .and_then(|e| e.children.get_mut(c))
            .is_some_and(|child| child.key_released(host, key, modifiers))
    }

    fn char_typed(&mut self, host: &mut dyn ClientHost, c: char, modifiers: u32) -> bool {
        if !self.is_active() || !self.is_visible() {
            return false;
        }
        let Some((r, col)) = self.focused_child else {
            return false;
        };
        self.entries
            .get_mut(r)
            .and_then(|e| e.children.get_mut(col))
            .is_some_and(|child| child.char_typed(host, c, modifiers))
    }

    fn captures_input(&self) -> bool {
        let Some((r, c)) = self.focused_child else {
            return false;
        };
        self.entries
            .get(r)
            .and_then(|e| e.children.get(c))
            .is_some_and(|child| child.captures_input())
    }

    fn tooltip(&self) -> Option<WidgetTooltip> {
        let lookup = |pos: (usize, usize)| {
            self.entries
                .get(pos.0)
                .and_then(|e| e.children.get(pos.1))
                .and_then(|w| w.tooltip())
        };
        self.hovered_child
            .and_then(lookup)
            .or_else(|| {
                self.list_focused
                    .then_some(self.focused_child)
                    .flatten()
                    .and_then(lookup)
            })
            .or_else(|| self.tooltip.clone())
    }

    fn set_focused(&mut self, focused: bool) {
        self.list_focused = focused;
        if focused {
            if self.focused_child.is_none()
                || self
                    .focused_child
                    .is_some_and(|(r, c)| !self.child_is_focusable(r, c))
            {
                let first = self.focusable_children().into_iter().next();
                self.set_focused_child(first);
            }
        } else {
            self.set_focused_child(None);
        }
    }
}

/// Translates 2D GUI coordinates for a child widget rendered inside a scrolled row, intersecting
/// any child scissor with the enclosing viewport clip.
struct OffsetDrawContext<'a> {
    inner: &'a mut dyn DrawContext,
    offset: [f32; 2],
    clip: [f32; 4],
}

impl OffsetDrawContext<'_> {
    #[inline]
    fn pt(&self, p: [f32; 2]) -> [f32; 2] {
        [p[0] + self.offset[0], p[1] + self.offset[1]]
    }

    #[inline]
    fn rect(&self, r: [f32; 4]) -> [f32; 4] {
        [r[0] + self.offset[0], r[1] + self.offset[1], r[2], r[3]]
    }

    fn intersect_clip(&self, r: [f32; 4]) -> [f32; 4] {
        let x0 = r[0].max(self.clip[0]);
        let y0 = r[1].max(self.clip[1]);
        let x1 = (r[0] + r[2]).min(self.clip[0] + self.clip[2]);
        let y1 = (r[1] + r[3]).min(self.clip[1] + self.clip[3]);
        [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
    }
}

impl DrawContext for OffsetDrawContext<'_> {
    fn size(&self) -> [f32; 2] {
        self.inner.size()
    }

    fn item_model(&mut self, item: ItemKey, model: &str, at: [f32; 2], size: f32) -> bool {
        self.inner.item_model(item, model, self.pt(at), size)
    }

    fn quad(&mut self, points: [[f32; 2]; 4], argb: u32) {
        let pts = points.map(|p| self.pt(p));
        self.inner.quad(pts, argb);
    }

    fn fill(&mut self, rect: [f32; 4], argb: u32) {
        self.inner.fill(self.rect(rect), argb);
    }

    fn fill_gradient(&mut self, rect: [f32; 4], top: u32, bottom: u32) {
        self.inner.fill_gradient(self.rect(rect), top, bottom);
    }

    fn sprite(&mut self, name: &str, src: [f32; 4], dst: [f32; 4], tint: Option<u32>) -> bool {
        self.inner.sprite(name, src, self.rect(dst), tint)
    }

    fn item(&mut self, item: ItemKey, at: [f32; 2], size: f32) -> bool {
        self.inner.item(item, self.pt(at), size)
    }

    fn text(&mut self, text: &str, at: [f32; 2], argb: u32, shadow: bool) {
        self.inner.text(text, self.pt(at), argb, shadow);
    }

    fn text_with_font(
        &mut self,
        font: &Identifier,
        text: &Text,
        at: [f32; 2],
        argb: u32,
        shadow: bool,
    ) -> Result<f32, TextFormError> {
        self.inner
            .text_with_font(font, text, self.pt(at), argb, shadow)
    }

    fn with_tooltip_font_raw(&self, font: &Identifier, f: &mut dyn FnMut(&dyn TooltipFont)) {
        self.inner.with_tooltip_font_raw(font, f);
    }

    fn text_scaled(&mut self, text: &str, at: [f32; 2], scale: f32, argb: u32, shadow: bool) {
        self.inner
            .text_scaled(text, self.pt(at), scale, argb, shadow);
    }

    fn item_stack(&mut self, stack: &ItemStack, at: [f32; 2], size: f32) -> bool {
        self.inner.item_stack(stack, self.pt(at), size)
    }

    fn draw_gui(
        &mut self,
        _draw: &mut dyn FnMut(&mut dyn GuiCanvas) -> Result<(), GuiDrawError>,
    ) -> Result<(), GuiDrawError> {
        Err(GuiDrawError::Unavailable)
    }

    fn gui_nine_slice(&mut self, sprite: &str, rect: [f32; 4], color: u32) {
        self.inner.gui_nine_slice(sprite, self.rect(rect), color);
    }

    fn gui_tooltip(&mut self, lines: &[Text], at: [f32; 2]) -> Result<(), TextFormError> {
        self.inner.gui_tooltip(lines, self.pt(at))
    }

    fn text_width(&self, text: &str) -> f32 {
        self.inner.text_width(text)
    }

    fn fluid(&mut self, fluid: &str, at: [f32; 2], size: f32) {
        self.inner.fluid(fluid, self.pt(at), size);
    }

    fn draw_scene(
        &mut self,
        rect: [f32; 4],
        scene: &Scene,
        view: SceneView,
    ) -> Result<(), SceneError> {
        let translated = [
            rect[0] + self.offset[0],
            rect[1] + self.offset[1],
            rect[2] + self.offset[0],
            rect[3] + self.offset[1],
        ];
        self.inner.draw_scene(translated, scene, view)
    }

    fn with_scissor(
        &mut self,
        rect: [f32; 4],
        draw: &mut dyn FnMut(&mut dyn DrawContext),
    ) -> Result<(), GuiClipRefusal> {
        let clipped = self.intersect_clip(self.rect(rect));
        let offset = self.offset;
        let mut inner_cb = |ctx: &mut dyn DrawContext| {
            let mut nested = OffsetDrawContext {
                inner: ctx,
                offset,
                clip: clipped,
            };
            draw(&mut nested);
        };
        self.inner.with_scissor(clipped, &mut inner_cb)
    }

    fn entity(&mut self, entity: &GuiEntity, view: GuiEntityView) -> Result<(), GuiEntityError> {
        let mut shifted = view;
        shifted.rect = [
            shifted.rect[0] + self.offset[0],
            shifted.rect[1] + self.offset[1],
            shifted.rect[2] + self.offset[0],
            shifted.rect[3] + self.offset[1],
        ];
        self.inner.entity(entity, shifted)
    }

    fn model_3d(&mut self, subject: Gui3dSubject<'_>, view: Gui3dView) -> Result<(), Gui3dError> {
        let mut shifted = view;
        shifted.at = self.pt(shifted.at);
        self.inner.model_3d(subject, shifted)
    }

    fn draw_menu_background(&mut self, rect: [f32; 4], in_world: bool) {
        self.inner.draw_menu_background(self.rect(rect), in_world);
    }

    fn draw_menu_background_with_piping(&mut self, rect: [f32; 4], in_world: bool, piping: bool) {
        self.inner
            .draw_menu_background_with_piping(self.rect(rect), in_world, piping);
    }

    fn scrolling_text(
        &mut self,
        text: &Text,
        rect: [f32; 4],
        argb: u32,
    ) -> Result<(), TextFormError> {
        self.inner.scrolling_text(text, self.rect(rect), argb)
    }

    fn ellipsize(&self, text: &Text, width: f32) -> Result<Text, TextFormError> {
        self.inner.ellipsize(text, width)
    }

    fn wrap_text(&self, text: &Text, width: f32) -> Result<Vec<Text>, TextFormError> {
        self.inner.wrap_text(text, width)
    }

    fn text_width_styled(&self, text: &Text) -> f32 {
        self.inner.text_width_styled(text)
    }

    fn sprite_inscribed(&mut self, name: &str, rect: [f32; 4]) -> bool {
        self.inner.sprite_inscribed(name, self.rect(rect))
    }

    fn sprite_whole(&mut self, name: &str, dst: [f32; 4], tint: Option<u32>) -> bool {
        self.inner.sprite_whole(name, self.rect(dst), tint)
    }

    fn sprite_region(
        &mut self,
        name: &str,
        src: [f32; 4],
        dst: [f32; 4],
        tint: Option<u32>,
    ) -> bool {
        self.inner.sprite_region(name, src, self.rect(dst), tint)
    }

    fn tiled_sprite(&mut self, sprite: &str, rect: [f32; 4], size: f32, argb: u32) -> bool {
        self.inner.tiled_sprite(sprite, self.rect(rect), size, argb)
    }

    fn gui_draw_item_with(&mut self, stack: &ItemStack, at: [f32; 2], text: Option<&str>) {
        self.inner.gui_draw_item_with(stack, self.pt(at), text);
    }
}
