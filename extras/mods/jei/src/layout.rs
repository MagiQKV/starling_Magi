//! JEI 26.3 overlay and recipe-GUI layout engine.
//!
//! Computes exact GUI-pixel rectangles for:
//! - Right-side ingredient list overlay (20px page bar, 18x18 slot grid avoiding exclusion areas,
//!   20px search box + 20x20 config button at bottom)
//! - Left-side bookmark list overlay (20px page bar, 18x18 slot grid avoiding exclusion areas)
//! - Centered Recipe View GUI (`RecipesGui`: top category tabs, left catalyst column, recipe cards,
//!   pagination controls, back button)

use crate::api::Rect2i;

/// JEI standard constants (in GUI pixels).
pub const BORDER_PADDING: i32 = 2;
pub const SLOT_SIZE: i32 = 18;
pub const NAVIGATION_HEIGHT: i32 = 20;
pub const SEARCH_HEIGHT: i32 = 20;
pub const BUTTON_SIZE: i32 = 20;
pub const MIN_OVERLAY_WIDTH: i32 = BUTTON_SIZE * 4;
pub const DEFAULT_MAX_COLUMNS: i32 = 9;
pub const MIN_COLUMNS: i32 = 2;

/// Horizontal alignment of a JEI ingredient grid inside its free area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HorizontalAlign {
    /// Hug the left edge of the free area (bookmark overlay).
    Left,
    /// Hug the right edge of the free area (ingredient list overlay).
    Right,
}

/// Computed layout for one ingredient/bookmark grid overlay.
#[derive(Clone, Debug, Default)]
pub struct OverlayLayout {
    /// Whether there is enough room to display the grid (`columns >= 2 && rows >= 1`).
    pub has_room: bool,
    /// Bounding rectangle of the page navigation bar.
    pub nav_bar: Rect2i,
    /// Previous-page button rectangle.
    pub prev_button: Rect2i,
    /// Next-page button rectangle.
    pub next_button: Rect2i,
    /// Unblocked 18x18 slot rectangles in row-major order.
    pub slots: Vec<Rect2i>,
    /// Union of navigation bar and grid block.
    pub overlay_area: Rect2i,
    /// Search box rectangle (ingredient list only).
    pub search_box: Rect2i,
    /// Config/cheat button rectangle (ingredient list only).
    pub config_button: Rect2i,
}

impl OverlayLayout {
    /// Compute the right-side JEI ingredient list overlay layout.
    ///
    /// `window_rect` is the open container screen's panel `[x, y, width, height]`.
    /// `screen_size` is `[width, height]` in GUI pixels.
    /// `exclusions` combines container exclusions and mod exclusion areas.
    pub fn compute_ingredient_list(
        window_rect: Rect2i,
        screen_size: [i32; 2],
        exclusions: &[Rect2i],
        max_columns: i32,
        center_search_bar: bool,
    ) -> Self {
        let screen_w = screen_size[0];
        let screen_h = screen_size[1];
        if window_rect.is_empty() || screen_w <= 0 || screen_h <= 0 {
            return Self::default();
        }
        let display_left = window_rect.right() + BORDER_PADDING;
        let display_top = BORDER_PADDING;
        let display_w = screen_w - display_left - BORDER_PADDING;
        let display_h = screen_h - BORDER_PADDING * 2;

        let centered_search =
            center_search_bar && (window_rect.bottom() + SEARCH_HEIGHT < screen_h);
        let list_h = if centered_search {
            display_h
        } else {
            display_h - (SEARCH_HEIGHT + BORDER_PADDING)
        };

        let mut layout = compute_grid(
            Rect2i::new(display_left, display_top, display_w, list_h),
            exclusions,
            max_columns.max(MIN_COLUMNS),
            HorizontalAlign::Right,
        );

        if centered_search {
            let search_w = (window_rect.width - (BUTTON_SIZE - 1)).max(0);
            let search_y = screen_h - SEARCH_HEIGHT - BORDER_PADDING;
            layout.search_box = Rect2i::new(window_rect.x, search_y, search_w, SEARCH_HEIGHT);
            layout.config_button = Rect2i::new(
                layout.search_box.right() - 1,
                search_y,
                BUTTON_SIZE,
                BUTTON_SIZE,
            );
        } else if layout.has_room {
            let search_y = display_top + display_h - (SEARCH_HEIGHT + BORDER_PADDING);
            let search_w = (layout.overlay_area.width - (BUTTON_SIZE - 1)).max(0);
            layout.search_box =
                Rect2i::new(layout.overlay_area.x, search_y, search_w, SEARCH_HEIGHT);
            layout.config_button = Rect2i::new(
                layout.search_box.right() - 1,
                search_y,
                BUTTON_SIZE,
                BUTTON_SIZE,
            );
        } else {
            // Even when there is no room for the grid, JEI still draws the config button in the bottom-right corner.
            layout.config_button = Rect2i::new(
                screen_w - BUTTON_SIZE - BORDER_PADDING,
                screen_h - BUTTON_SIZE - BORDER_PADDING,
                BUTTON_SIZE,
                BUTTON_SIZE,
            );
        }

        layout
    }

    /// Compute the left-side JEI bookmark overlay layout.
    pub fn compute_bookmark_list(
        window_rect: Rect2i,
        screen_size: [i32; 2],
        exclusions: &[Rect2i],
        max_columns: i32,
    ) -> Self {
        let screen_h = screen_size[1];
        if window_rect.is_empty() || screen_h <= 0 {
            return Self::default();
        }
        let display_left = BORDER_PADDING;
        let display_top = BORDER_PADDING;
        let display_w = window_rect.x - BORDER_PADDING * 2;
        let display_h = screen_h - BORDER_PADDING * 2;
        compute_grid(
            Rect2i::new(display_left, display_top, display_w, display_h),
            exclusions,
            max_columns.max(MIN_COLUMNS),
            HorizontalAlign::Left,
        )
    }

    /// Page count (at least 1) for `item_count` items.
    pub fn page_count(&self, item_count: usize) -> usize {
        let per_page = self.slots.len();
        if per_page == 0 || item_count == 0 {
            return 1;
        }
        item_count.div_ceil(per_page)
    }
}

fn compute_grid(
    area: Rect2i,
    exclusions: &[Rect2i],
    max_columns: i32,
    align: HorizontalAlign,
) -> OverlayLayout {
    if area.width < MIN_OVERLAY_WIDTH || area.height < NAVIGATION_HEIGHT + SLOT_SIZE {
        return OverlayLayout::default();
    }

    // Place the navigation bar at the top of `area`, pushing it below any intersecting exclusion.
    let mut nav_y = area.y;
    loop {
        let candidate = Rect2i::new(area.x, nav_y, area.width, NAVIGATION_HEIGHT);
        let mut pushed = false;
        for ex in exclusions {
            if candidate.intersects(*ex) {
                nav_y = ex.bottom() + BORDER_PADDING;
                pushed = true;
                break;
            }
        }
        if !pushed || nav_y + NAVIGATION_HEIGHT + SLOT_SIZE > area.bottom() {
            break;
        }
    }

    let grid_top = nav_y + NAVIGATION_HEIGHT + BORDER_PADDING;
    let grid_h = area.bottom() - grid_top;
    let columns = (area.width / SLOT_SIZE).min(max_columns);
    let rows = grid_h / SLOT_SIZE;
    if columns < MIN_COLUMNS || rows < 1 {
        return OverlayLayout::default();
    }

    let block_w = (columns * SLOT_SIZE).max(MIN_OVERLAY_WIDTH);
    let block_h = rows * SLOT_SIZE;
    let block_x = match align {
        HorizontalAlign::Right => area.right() - block_w,
        HorizontalAlign::Left => area.x,
    };
    let block_y = grid_top + (grid_h - block_h) / 2;

    let nav_bar = Rect2i::new(block_x, nav_y, block_w, NAVIGATION_HEIGHT);
    let btn_size = NAVIGATION_HEIGHT.min(block_w / 2);
    let prev_button = Rect2i::new(nav_bar.x, nav_bar.y, btn_size, btn_size);
    let next_button = Rect2i::new(nav_bar.right() - btn_size, nav_bar.y, btn_size, btn_size);

    let slot_start_x = block_x + ((block_w - columns * SLOT_SIZE) / 2).max(0);
    let mut slots = Vec::with_capacity((columns * rows) as usize);
    for row in 0..rows {
        for col in 0..columns {
            let slot = Rect2i::new(
                slot_start_x + col * SLOT_SIZE,
                block_y + row * SLOT_SIZE,
                SLOT_SIZE,
                SLOT_SIZE,
            );
            if !exclusions.iter().any(|ex| slot.intersects(*ex)) {
                slots.push(slot);
            }
        }
    }

    if slots.is_empty() {
        return OverlayLayout::default();
    }

    OverlayLayout {
        has_room: true,
        nav_bar,
        prev_button,
        next_button,
        slots,
        overlay_area: Rect2i::new(block_x, nav_y, block_w, (block_y + block_h) - nav_y),
        search_box: Rect2i::EMPTY,
        config_button: Rect2i::EMPTY,
    }
}

/// Computed layout for JEI's centered Recipe View screen (`RecipesGui`).
#[derive(Clone, Debug, Default)]
pub struct RecipeGuiLayout {
    /// Main recipe panel rectangle.
    pub panel: Rect2i,
    /// Category tabs along the top of the panel.
    pub tabs: Vec<Rect2i>,
    /// Left catalyst column panel rectangle (if catalysts exist).
    pub catalyst_panel: Rect2i,
    /// Catalyst 18x18 slot rectangles.
    pub catalyst_slots: Vec<Rect2i>,
    /// Back-history button rectangle.
    pub back_button: Rect2i,
    /// Previous-page button rectangle.
    pub prev_page_button: Rect2i,
    /// Next-page button rectangle.
    pub next_page_button: Rect2i,
    /// Top-left positions of each recipe card on the current page.
    pub recipe_cards: Vec<Rect2i>,
}

impl RecipeGuiLayout {
    pub const TAB_WIDTH: i32 = 24;
    pub const TAB_HEIGHT: i32 = 24;
    pub const HEADER_HEIGHT: i32 = 24;
    pub const FOOTER_HEIGHT: i32 = 22;
    pub const CARD_PADDING: i32 = 8;

    /// Compute the centered Recipe View layout for a category with `(card_w, card_h)` cards.
    /// Clamps invalid non-positive plugin dimensions (`<= 0`) to `1` as JEI's `RecipesGui` does,
    /// so a bad category size (e.g. `height == -8`) never divides by zero or overflows.
    pub fn compute(
        screen_size: [i32; 2],
        tab_count: usize,
        catalyst_count: usize,
        card_w: i32,
        card_h: i32,
    ) -> Self {
        let card_w = card_w.max(1);
        let card_h = card_h.max(1);
        let panel_w = card_w.saturating_add(24).max(176);
        let max_panel_h = screen_size[1].saturating_sub(48).max(120);
        let avail_cards_h = max_panel_h
            .saturating_sub(Self::HEADER_HEIGHT + Self::FOOTER_HEIGHT + 12)
            .max(card_h);
        let card_stride = card_h.saturating_add(Self::CARD_PADDING).max(1);
        let cards_per_page = (avail_cards_h / card_stride).clamp(1, 4);
        let panel_h = (Self::HEADER_HEIGHT + Self::FOOTER_HEIGHT)
            .saturating_add(cards_per_page.saturating_mul(card_stride))
            .saturating_add(8);

        let panel_x = (screen_size[0] - panel_w) / 2;
        let panel_y = (screen_size[1] - panel_h) / 2;
        let panel = Rect2i::new(panel_x, panel_y, panel_w, panel_h);

        let max_tabs = (panel_w / Self::TAB_WIDTH).max(1) as usize;
        let shown_tabs = tab_count.min(max_tabs);
        let tabs = (0..shown_tabs)
            .map(|i| {
                Rect2i::new(
                    panel_x + 4 + (i as i32) * Self::TAB_WIDTH,
                    panel_y - Self::TAB_HEIGHT + 2,
                    Self::TAB_WIDTH,
                    Self::TAB_HEIGHT,
                )
            })
            .collect();

        let (catalyst_panel, catalyst_slots) = if catalyst_count > 0 {
            let max_cat = ((panel_h - 12) / SLOT_SIZE).max(1) as usize;
            let shown = catalyst_count.min(max_cat);
            let cat_h = (shown as i32) * SLOT_SIZE + 8;
            let cat_panel =
                Rect2i::new(panel_x - (SLOT_SIZE + 8), panel_y + 4, SLOT_SIZE + 8, cat_h);
            let slots = (0..shown)
                .map(|i| {
                    Rect2i::new(
                        cat_panel.x + 4,
                        cat_panel.y + 4 + (i as i32) * SLOT_SIZE,
                        SLOT_SIZE,
                        SLOT_SIZE,
                    )
                })
                .collect();
            (cat_panel, slots)
        } else {
            (Rect2i::EMPTY, Vec::new())
        };

        let back_button = Rect2i::new(panel_x + 6, panel_y + 4, 16, 16);
        let prev_page_button = Rect2i::new(panel_x + 6, panel.bottom() - 20, 16, 16);
        let next_page_button = Rect2i::new(panel.right() - 22, panel.bottom() - 20, 16, 16);

        let card_x = panel_x + (panel_w - card_w) / 2;
        let cards_top = panel_y + Self::HEADER_HEIGHT + 4;
        let recipe_cards = (0..cards_per_page)
            .map(|i| Rect2i::new(card_x, cards_top + i * card_stride, card_w, card_h))
            .collect();

        Self {
            panel,
            tabs,
            catalyst_panel,
            catalyst_slots,
            back_button,
            prev_page_button,
            next_page_button,
            recipe_cards,
        }
    }

    /// Bounding box including the left catalyst column, used by the ingredient/bookmark overlays.
    pub fn full_window_rect(&self) -> Rect2i {
        if self.catalyst_panel.is_empty() {
            self.panel
        } else {
            Rect2i::new(
                self.catalyst_panel.x,
                self.panel.y,
                self.panel.right() - self.catalyst_panel.x,
                self.panel.height,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingredient_list_skips_exclusion_areas() {
        // Standard 176x166 container centered in a 640x360 GUI screen.
        let window = Rect2i::new(232, 97, 176, 166);
        let screen = [640, 360];
        let no_excl =
            OverlayLayout::compute_ingredient_list(window, screen, &[], DEFAULT_MAX_COLUMNS, false);
        assert!(no_excl.has_room);

        // Two exclusion rectangles in the top-right corner (160x32 each).
        let area1 = Rect2i::new(480, 0, 160, 32);
        let area2 = Rect2i::new(480, 32, 160, 32);
        let with_excl = OverlayLayout::compute_ingredient_list(
            window,
            screen,
            &[area1, area2],
            DEFAULT_MAX_COLUMNS,
            false,
        );
        assert!(with_excl.has_room);
        assert!(
            with_excl.nav_bar.y >= area2.bottom(),
            "nav bar should push below exclusion areas"
        );
        for slot in &with_excl.slots {
            assert!(!slot.intersects(area1));
            assert!(!slot.intersects(area2));
        }
    }

    #[test]
    fn bookmark_list_hugs_left_edge() {
        let window = Rect2i::new(232, 97, 176, 166);
        let layout =
            OverlayLayout::compute_bookmark_list(window, [640, 360], &[], DEFAULT_MAX_COLUMNS);
        assert!(layout.has_room);
        assert_eq!(layout.overlay_area.x, BORDER_PADDING);
    }

    #[test]
    fn recipe_gui_layout_handles_bad_plugin_sizes_without_panic() {
        for (w, h) in [
            (100, -8),
            (-8, -8),
            (0, 0),
            (-100, -100),
            (i32::MIN, i32::MIN),
            (i32::MAX, i32::MAX),
        ] {
            let layout = RecipeGuiLayout::compute([640, 360], 2, 1, w, h);
            assert!(
                !layout.recipe_cards.is_empty() && layout.recipe_cards.len() <= 4,
                "bad category size ({w}, {h}) must clamp cleanly"
            );
            assert!(layout.panel.width >= 176);
            assert!(layout.panel.height > 0);
        }
    }
}
