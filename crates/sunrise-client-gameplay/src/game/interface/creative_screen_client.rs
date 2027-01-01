#[path = "creative_screen/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use super::*;
use crate::game::client_side::creative_shift::CREATIVE_SHIFT;
use sunrise_items::creative_catalog::{item_group_key, mod_item_group_key};

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn creative_origin(batch: &HudBatch) -> (f32, f32) {
        Self::creative_origin_in(batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn creative_origin_in(gui: (f32, f32)) -> (f32, f32) {
        let (x, y) =
            sunrise_client::window::centered_gui_origin(gui, Creative::WIDTH, Creative::HEIGHT);
        (x + CREATIVE_SHIFT.get(), y)
    }
    /// Where the creative screen's window, or both of Bedrock Inventory's, start and end across.
    pub(in crate::game) fn creative_bounds(batch: &HudBatch) -> (f32, f32) {
        let (x, _) = batch.centered_origin(Creative::WIDTH, Creative::HEIGHT);
        let shift = CREATIVE_SHIFT.get().abs();
        (x - shift, x + Creative::WIDTH + shift)
    }

    /// Directly activate a creative screen widget (page buttons or search box) by its bound
    /// native action tag without coordinate re-hit-testing.
    pub(in crate::game) fn creative_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        tag: u64,
        right: bool,
        mapped_cursor: (f32, f32),
        original_rect: [f32; 4],
    ) -> bool {
        match tag {
            1 | 2 => {
                if right {
                    return false;
                }
                let step: i64 = if tag == 1 { -1 } else { 1 };
                let page = self.client.creative_screen.0.page as i64 + step;
                if (0..self.client.creative_screen.0.pages() as i64).contains(&page) {
                    self.play_audio_button_click(lp);
                    self.client.creative_screen.0.set_page(page as u32);
                    self.refresh_saved_hotbars();
                    true
                } else {
                    false
                }
            }
            3 => {
                if right || !self.client.creative_screen.0.tab().search {
                    return false;
                }
                let shift = self.has_shift_down();
                let search = &mut self.client.creative_screen.0.search;
                search.x = original_rect[0];
                search.y = original_rect[1];
                search.width = original_rect[2];
                search.click(&self.client.gui.atlas, mapped_cursor.0, shift, false);
                true
            }
            _ => false,
        }
    }

    pub(in crate::game) fn click_creative(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        if self.mod_browser_press(lp, right) {
            return true;
        }
        let Some(size) = self
            .client
            .renderer
            .0
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return false;
        };
        let frame = self.gui_frame_for(size);
        self.bedrock_side(lp, self.client.cursor.0, frame.size().0);
        self.client.bedrock_held = true;
        let (ox, oy) = Self::creative_origin_in(frame.size());
        let (cx, cy) = self.client.cursor;
        let panel = self.client.bedrock_items.is_some();
        // NeoForge's page buttons, when mods add tabs.
        if !sunrise_client::widgets::is_blocking_engine_widget_click()
            && let Some(step) =
                Self::creative_page_button(ox, oy, (cx, cy), self.client.creative_screen.0.pages())
                    .filter(|_| !panel)
        {
            // Page buttons are outside the inventory panel; their release must
            // not throw a carried stack, including when the button is disabled.
            self.client.inv_clicks.skip_release();
            let page = self.client.creative_screen.0.page as i64 + step;
            if (0..self.client.creative_screen.0.pages() as i64).contains(&page) {
                self.play_audio_button_click(lp);
                self.client.creative_screen.0.set_page(page as u32);
                self.refresh_saved_hotbars();
            }
            return true;
        }
        // Only the clicked tab's index is needed: cloning the tabs here copied
        // every tab's items on each click, saved hotbars' stacks included.
        let creative = &self.client.creative_screen.0;
        let clicked = creative.tabs.iter().position(|t| {
            let (tx, ty) = Creative::tab_position(t);
            // Starling: Bedrock Inventory's own window has no tabs.
            !panel
                && creative.on_page(t)
                && cx >= ox + tx
                && cx < ox + tx + 26.0
                && cy >= oy + ty
                && cy < oy + ty + 32.0
        });
        if let Some(i) = clicked {
            select_creative_tab(
                &mut self.client.creative_screen.0,
                &mut self.client.inv_clicks,
                i,
            );
            self.build_screen(lp);
            self.refresh_saved_hotbars();
            self.client.inv_drag = None;
            self.client.last_inv_click = None;
            return true;
        }
        if self.creative_inventory_open() {
            if Self::creative_trash_hovered_in(frame.size(), self.client.cursor) {
                if self.has_shift_down() {
                    lp.common.pl.inventory.fill(None);
                    lp.common.pl.armor.fill(None);
                    lp.common.pl.offhand = None;
                    lp.common.pl.equipment = Default::default();
                    lp.common.pl.craft_grid[..4].fill(None);
                    self.apply_equipment(lp);
                    if self.client.remote.is_some() {
                        self.send_creative_slots(lp);
                    }
                } else {
                    lp.common.pl.carried = None;
                }
                self.client.inv_drag = None;
                self.client.inv_clicks = Default::default();
                return true;
            } else if self.slot_at_in(lp, frame.size(), cx, cy).is_some()
                || self.clicked_outside_in(lp, frame.size())
            {
                return self.inventory_press(lp, right);
            }
            return false;
        }
        if !right
            && !sunrise_client::widgets::is_blocking_engine_widget_click()
            && self.creative_search_click(ox, oy)
        {
            return true;
        }
        if self.is_redirecting_engine_click() {
            return false;
        }
        // Holding the scrollbar scrolls as the mouse moves (mouseDragged).
        if !right
            && self.client.creative_screen.0.press_scrollbar(
                cx - ox,
                cy - oy,
                &self.common.pack.names,
            )
        {
            return true;
        }
        if self.slot_at_in(lp, frame.size(), cx, cy).is_some()
            || self.clicked_outside_in(lp, frame.size())
        {
            return self.inventory_press(lp, right);
        } else if lp.common.pl.carried.is_some()
            && self.creative_catalog_at(&HudBatch::for_frame(&frame), (cx, cy))
        {
            self.creative_empty_cell_click(lp, right);
            return true;
        }
        false
    }
    /// The stack at a resolved display slot on the active item tab, accounting for scroll.
    pub fn creative_display_stack(&self, slot: usize) -> Option<ItemStack> {
        let shown = self
            .client
            .creative_screen
            .0
            .display_window(&self.common.pack.names);
        shown.stack(slot).cloned()
    }
    pub fn creative_inventory_open(&self) -> bool {
        self.client.screen == Screen::Creative && self.client.creative_screen.0.tab().inventory
    }
    /// NeoForge's creative page buttons, 20 square, 50 above the screen at
    /// its left and right edges: -1 or 1 for the one at `cursor`, when there
    /// is more than one page.
    pub(in crate::game::client_side) fn creative_page_button(
        ox: f32,
        oy: f32,
        cursor: (f32, f32),
        pages: u32,
    ) -> Option<i64> {
        if pages <= 1 {
            return None;
        }
        let y = oy - 50.0;
        let inside =
            |x: f32| cursor.0 >= x && cursor.0 < x + 20.0 && cursor.1 >= y && cursor.1 < y + 20.0;
        if inside(ox) {
            Some(-1)
        } else if inside(ox + Creative::WIDTH - 20.0) {
            Some(1)
        } else {
            None
        }
    }
    /// A click on the search tab's box (`EditBox.onClick`).
    pub(in crate::game::client_side) fn creative_search_click(&mut self, ox: f32, oy: f32) -> bool {
        if !self.client.creative_screen.0.tab().search {
            return false;
        }
        let (x, y, w, h) = (ox + 82.0, oy + 6.0, 80.0, 9.0);
        let (mx, my) = self.client.cursor;
        if mx < x || my < y || mx >= x + w || my >= y + h {
            return false;
        }
        let shift = self.has_shift_down();
        let search = &mut self.client.creative_screen.0.search;
        search.x = x;
        search.y = y;
        search.width = w;
        search.click(&self.client.gui.atlas, mx, shift, false);
        true
    }
    /// An item tab of the creative screen (its ItemPickerMenu).
    pub fn creative_tab_open(&self) -> bool {
        self.client.screen == Screen::Creative && !self.client.creative_screen.0.tab().inventory
    }
    /// A creative tab's title: `itemGroup.*` for vanilla's; a mod tab's
    /// `itemGroup.<mod>.<name>`, else its `title` as a lang key (a mod's own
    /// `itemGroup.<mod>`), else `title` as English text.
    pub(in crate::game::client_side) fn creative_tab_title(
        &self,
        tab: &sunrise_client::creative::Tab,
    ) -> String {
        if let Some((name, _, translate)) = &tab.name {
            return if *translate {
                self.common.translate(name).unwrap_or_else(|| name.clone())
            } else {
                name.clone()
            };
        }
        match item_group_key(&tab.id) {
            Some(key) => self.translate_with_fallback(key, &tab.title),
            None => {
                let own = self.translate_with_fallback(&tab.title, &tab.title);
                self.translate_with_fallback(&mod_item_group_key(&tab.id), &own)
            }
        }
    }
    /// `CreativeModeInventoryScreen.getTooltipFromContainerItem`: the lines
    /// that follow the item's name, none for a category tab's own grid slots
    /// (`grid`): the names of the tabs containing the stack, in blue, then on
    /// the search tab's grid the tags a `#` search shows, in dark purple.
    pub(in crate::game::client_side) fn creative_tooltip_tabs(
        &self,
        stack: &ItemStack,
        grid: bool,
    ) -> Vec<(sunrise_game_data::text::Text, u32)> {
        let screen = &self.client.creative_screen.0;
        let tab = screen.tab();
        let category = !tab.search && !tab.inventory;
        if !sunrise_client::creative::tooltip_lists_tabs(category, grid) {
            return Vec::new();
        }
        let blue = rgba(85, 85, 255, 255);
        let dark_purple = rgba(170, 0, 170, 255);
        let mut lines: Vec<(sunrise_game_data::text::Text, u32)> = screen
            .tabs_containing(stack)
            .into_iter()
            .map(|i| {
                let title = self.creative_tab_title(&screen.tabs[i]);
                (sunrise_game_data::text::Text::literal(title), blue)
            })
            .collect();
        if tab.search && grid {
            for tag in screen.search_tag_lines(stack) {
                lines.push((sunrise_game_data::text::Text::literal(tag), dark_purple));
            }
        }
        lines
    }
    pub(in crate::game::client_side) fn creative_trash_hovered(
        batch: &HudBatch,
        cursor: (f32, f32),
    ) -> bool {
        Self::creative_trash_hovered_in(batch.size(), cursor)
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn creative_trash_hovered_in(
        gui: (f32, f32),
        cursor: (f32, f32),
    ) -> bool {
        let (ox, oy) = Self::creative_origin_in(gui);
        let (x, y) = Creative::TRASH_POSITION;
        cursor.0 >= ox + x
            && cursor.0 < ox + x + 16.0
            && cursor.1 >= oy + y
            && cursor.1 < oy + y + 16.0
    }
    /// `CreativeModeInventoryScreen.extractRenderState`: item slots share the
    /// container screen's hover target for their highlight and tooltip. False if no tab was drawn.
    pub(in crate::game) fn draw_creative(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> bool {
        // CreativeModeInventoryScreen: `CommonComponents.EMPTY` for a title.
        screen_info::begin_container("creative");
        if !self.client.bedrock_held {
            self.bedrock_side(lp, self.client.cursor.0, batch.width);
        }
        if CREATIVE_SHIFT.get() == 0.0 {
            self.render_transparent_background(lp, "creative", batch);
            let drawn = self.draw_creative_window(lp, batch, false);
            if drawn {
                self.draw_creative_tooltips(lp, batch);
            }
            return drawn;
        }
        // Bedrock Inventory: both windows, the one worked with last, so its tooltip is on top.
        self.render_transparent_background(lp, "creative", batch);
        let on_panel = self.client.bedrock_items.is_some();
        self.bedrock_show(lp, !on_panel, batch.width);
        let other = self.draw_creative_window(lp, batch, !on_panel);
        self.bedrock_show(lp, on_panel, batch.width);
        let drawn = self.draw_creative_window(lp, batch, on_panel);
        if drawn {
            self.draw_creative_tooltips(lp, batch);
        }
        drawn || other
    }
    /// One creative window: the item tab's or, with `panel`, Bedrock Inventory's inventory, which
    /// has no tabs of its own.
    fn draw_creative_window(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        panel: bool,
    ) -> bool {
        let (ox, oy) = Self::creative_origin(batch);
        let selected = self.client.creative_screen.0.selected_index();
        // Only what is drawn of the tabs: their stacks stay where they are.
        let tabs = self.client.creative_screen.0.tab_headers();
        let Some(tab) = tabs.get(selected.min(tabs.len().saturating_sub(1))) else {
            return false;
        };
        let tab_sprite = |t: &sunrise_client::creative::Tab, on: bool| {
            format!(
                "container/creative_inventory/tab_{}_{}_{}",
                if t.top { "top" } else { "bottom" },
                if on { "selected" } else { "unselected" },
                t.column + 1
            )
        };
        // Unselected tabs behind the panel, then the panel, then the selected tab.
        for (i, t) in tabs.iter().enumerate() {
            if !panel && i != selected && self.client.creative_screen.0.on_page(t) {
                let (tx, ty) = Creative::tab_position(t);
                sunrise_client::ui::nine_slice(
                    batch,
                    &self.client.gui.atlas,
                    &tab_sprite(t, false),
                    ox + tx,
                    oy + ty,
                    26.0,
                    32.0,
                    u32::MAX,
                );
                let mouse = (self.client.cursor.0 - ox, self.client.cursor.1 - oy);
                if Creative::tab_wants_hand(t, false, mouse) {
                    sunrise_client::widgets::request_cursor(
                        sunrise_client::widgets::Cursor::PointingHand,
                    );
                }
            }
        }
        let background = if tab.search {
            "gui/container/creative_inventory/tab_item_search"
        } else if tab.inventory {
            "gui/container/creative_inventory/tab_inventory"
        } else {
            "gui/container/creative_inventory/tab_items"
        };
        batch.sprite_region(
            &self.client.gui.atlas,
            background,
            [ox, oy, Creative::WIDTH, Creative::HEIGHT],
            256.0,
            256.0,
        );
        // Bedrock Inventory's sixth row of items goes right under the fifth: the texture's
        // row again, then the gap it has above the hotbar's, up to the scrollbar's track.
        if !tab.inventory
            && CREATIVE_SHIFT.get() != 0.0
            && let Some(whole) = self.client.gui.atlas.sprites.get(background).copied()
        {
            const ACROSS: f32 = 172.0;
            for (from, to, height) in [(89.0, 107.0, 18.0), (107.0, 125.0, 4.0)] {
                let mut band = whole;
                let (u, v) = (whole.u1 - whole.u0, whole.v1 - whole.v0);
                band.u1 = whole.u0 + u * ACROSS / whole.w as f32;
                band.v0 = whole.v0 + v * from / whole.h as f32;
                band.v1 = whole.v0 + v * (from + height) / whole.h as f32;
                batch.rect_uv(ox, oy + to, ACROSS, height, band, u32::MAX);
            }
        }
        if panel {
            // The crafting grid the window lacks, and the result's slot, as the game's windows
            // draw a slot.
            for slot in BEDROCK_CRAFT {
                let Some((sx, sy)) = Creative::bedrock_craft_position(slot) else {
                    continue;
                };
                let (x, y) = (ox + sx, oy + sy);
                let atlas = &self.client.gui.atlas;
                batch.fill(atlas, x - 1.0, y - 1.0, 18.0, 18.0, rgba(55, 55, 55, 255));
                batch.fill(atlas, x, y, 17.0, 17.0, u32::MAX);
                batch.fill(atlas, x, y, 16.0, 16.0, rgba(139, 139, 139, 255));
            }
        } else {
            let (tx, ty) = Creative::tab_position(tab);
            sunrise_client::ui::nine_slice(
                batch,
                &self.client.gui.atlas,
                &tab_sprite(tab, true),
                ox + tx,
                oy + ty,
                26.0,
                32.0,
                u32::MAX,
            );
        }
        if !panel {
            self.draw_screen_phase(
                lp,
                batch,
                sunrise_client::screen_draw::RenderPhase::Background,
            );
        }
        for t in tabs
            .iter()
            .filter(|t| !panel && self.client.creative_screen.0.on_page(t))
        {
            let (tx, ty) = Creative::tab_position(t);
            let stack = ItemStack {
                item: Arc::from(t.icon.as_str()),
                count: 1,
                damage: 0,
                extra: None,
            };
            self.draw_item(
                lp,
                batch,
                &stack,
                ox + tx + 5.0,
                oy + ty + if t.top { 9.0 } else { 7.0 },
            );
        }
        let atlas = &self.client.gui.atlas;
        if !tab.inventory {
            let title = self.creative_tab_title(tab);
            batch.text(
                atlas,
                &title,
                ox + 8.0,
                oy + 6.0,
                tab.name
                    .as_ref()
                    .and_then(|n| n.1)
                    .map_or(rgba(64, 64, 64, 255), |c| {
                        rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
                    }),
                false,
            );
        }
        if tab.search {
            // CreativeModeInventoryScreen: an unbordered EditBox of 50 at (82, 6).
            let caret = self.text_caret_shown();
            if sunrise_client::widgets::is_collecting_widgets() {
                let mut search = self.client.creative_screen.0.search.clone();
                search.x = ox + 82.0;
                search.y = oy + 6.0;
                search.width = 80.0;
                search.bordered = false;
                search.focused = caret;
                search.text_color = u32::MAX;
                search.max_length = clipboard::CREATIVE_SEARCH_CHARS;
                sunrise_client::widgets::with_native_action(3, || {
                    search.draw(batch, atlas, None);
                });
            } else {
                let search = &mut self.client.creative_screen.0.search;
                search.x = ox + 82.0;
                search.y = oy + 6.0;
                search.width = 80.0;
                search.bordered = false;
                search.focused = caret;
                search.text_color = u32::MAX;
                search.max_length = clipboard::CREATIVE_SEARCH_CHARS;
                if sunrise_client::widgets::narrating() {
                    search.message = screen_info::tr("itemGroup.search", &[]);
                }
                sunrise_client::widgets::with_native_action(3, || {
                    search.draw(batch, atlas, None);
                });
            }
        }
        // The hovered stack, and whether it is a grid slot (`CustomCreativeSlot`).
        let mut hovered: Option<(ItemStack, bool)> = None;
        // Use the same padded slot bounds as clicks and the other menus, so
        // highlights and tooltips remain visible between adjacent items.
        let hovered_slot = self.slot_at(lp, batch, self.client.cursor.0, self.client.cursor.1);
        if tab.inventory {
            self.draw_player_preview(
                lp,
                batch,
                ox + 73.0,
                oy + 6.0,
                ox + 105.0,
                oy + 49.0,
                20.0,
                0.0625,
            );
            let trash = Self::creative_trash_hovered(batch, self.client.cursor);
            let (tx, ty) = Creative::TRASH_POSITION;
            if trash {
                self.draw_slot_highlight(batch, false, ox + tx, oy + ty);
            }
            self.draw_hovered_slot_highlight(lp, batch, false, ox, oy);
            self.draw_inventory_slots(lp, batch, ox, oy);
            if trash {
                self.draw_slot_highlight(batch, true, ox + tx, oy + ty);
            }
            self.draw_hovered_slot_highlight(lp, batch, true, ox, oy);
        } else {
            let shown = self
                .client
                .creative_screen
                .0
                .display_window(&self.common.pack.names);
            for (slot, (x, y)) in
                Creative::display_slots_for(self.client.creative_screen.0.shown_rows)
            {
                let Some(stack) = shown.stack(slot) else {
                    continue;
                };
                let (x, y) = (ox + x, oy + y);
                let over = hovered_slot == Some(slot);
                if over {
                    self.draw_slot_highlight(batch, false, x, y);
                }
                self.draw_item(lp, batch, stack, x, y);
                if over {
                    self.draw_slot_highlight(batch, true, x, y);
                    hovered = Some((stack.clone(), true));
                }
            }
            let drag = self.drag_view(lp);

            // Starling: Bedrock Inventory's sixth row takes the hotbar's place.
            let six = CREATIVE_SHIFT.get() != 0.0;
            for c in 0..if six { 0 } else { 9 } {
                let (x, y) = (ox + 9.0 + c as f32 * 18.0, oy + 112.0);
                let over = hovered_slot == Some(c);
                if over {
                    self.draw_slot_highlight(batch, false, x, y);
                }
                let stack = lp.common.pl.inventory[c].clone();
                self.draw_slot_item(lp, batch, drag.as_ref(), c, &stack, x, y);
                if over {
                    self.draw_slot_highlight(batch, true, x, y);
                    hovered = lp.common.pl.inventory[c].clone().map(|s| (s, false));
                }
            }
            let scroller = if shown.can_scroll() {
                "container/creative_inventory/scroller"
            } else {
                "container/creative_inventory/scroller_disabled"
            };
            sunrise_client::ui::nine_slice(
                batch,
                &self.client.gui.atlas,
                scroller,
                ox + Creative::SCROLL_X,
                oy + Creative::SCROLL_Y + self.client.creative_screen.0.scroller_offset(),
                12.0,
                15.0,
                u32::MAX,
            );
        }
        if !panel {
            // Past both windows, when there are two.
            let width = if CREATIVE_SHIFT.get() == 0.0 {
                Creative::WIDTH
            } else {
                Creative::WIDTH + 2.0 * BEDROCK_SHIFT
            };
            self.client.creative_effect_tip =
                self.draw_inventory_effects(lp, batch, (ox, oy), width as i32);
            self.draw_creative_pages(batch, ox, oy);
        }
        self.client.creative_hovered = hovered;
        true
    }

    /// What the cursor is over in the window worked with, over everything else.
    fn draw_creative_tooltips(&mut self, lp: &mut crate::game::ClientTurn, batch: &mut HudBatch) {
        let (ox, oy) = Self::creative_origin(batch);
        let tabs = self.client.creative_screen.0.tab_headers();
        let inventory = self.client.creative_screen.0.tab().inventory;
        let hovered = self.client.creative_hovered.take();
        let effect_tip = self.client.creative_effect_tip.take();
        let browser_tip = self.draw_mod_browser(lp, batch);
        self.draw_screen_phase(
            lp,
            batch,
            sunrise_client::screen_draw::RenderPhase::Foreground,
        );
        self.draw_carried(lp, batch);
        if inventory {
            if Self::creative_trash_hovered(batch, self.client.cursor) {
                // `CreativeModeInventoryScreen`: the destroy slot's tooltip is
                // `inventory.binSlot`, not an English literal.
                let destroy = self.translate_with_fallback("inventory.binSlot", "Destroy Item");
                self.tooltip(
                    lp,
                    batch,
                    &destroy,
                    self.client.cursor.0,
                    self.client.cursor.1,
                );
            } else if let Some(slot) =
                self.slot_at(lp, batch, self.client.cursor.0, self.client.cursor.1)
                && let Some(stack) = self.slot_view(lp, slot)
                && self.tooltip_with_carried(lp, &stack)
            {
                let tabs = self.creative_tooltip_tabs(&stack, false);
                self.draw_stack_tooltip_with(
                    lp,
                    batch,
                    &stack,
                    false,
                    self.client.cursor.0,
                    self.client.cursor.1,
                    tabs,
                );
            }
        } else if let Some((item, grid)) = hovered
            && self.tooltip_with_carried(lp, &item)
        {
            let tabs = self.creative_tooltip_tabs(&item, grid);
            // A `CustomCreativeSlot`: TooltipFlag.asCreative.
            self.draw_stack_tooltip_with(
                lp,
                batch,
                &item,
                grid,
                self.client.cursor.0,
                self.client.cursor.1,
                tabs,
            );
        }
        if let Some(lines) = effect_tip {
            self.draw_tooltip_lines(
                lp,
                batch,
                &lines,
                self.client.cursor.0,
                self.client.cursor.1,
            );
        }
        // CreativeModeInventoryScreen.checkTabHovering: a tab says its name.
        if self.client.bedrock_items.is_none()
            && let Some(i) = self
                .client
                .creative_screen
                .0
                .hovered_tab((ox, oy), self.client.cursor)
            && let Some(t) = tabs.get(i)
        {
            let title = self.creative_tab_title(t);
            self.tooltip(
                lp,
                batch,
                &title,
                self.client.cursor.0,
                self.client.cursor.1,
            );
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(lp, batch, tooltip);
        }
    }
    /// The page buttons and "page / pages" between them.
    pub(in crate::game::client_side) fn draw_creative_pages(
        &self,
        batch: &mut HudBatch,
        ox: f32,
        oy: f32,
    ) {
        let pages = self.client.creative_screen.0.pages();
        if pages <= 1 {
            return;
        }
        let atlas = &self.client.gui.atlas;
        draw_creative_page_buttons(
            batch,
            atlas,
            ox,
            oy,
            self.client.cursor,
            self.client.creative_screen.0.page,
            pages,
        );
        let text = format!("{} / {}", self.client.creative_screen.0.page + 1, pages);
        let w = HudBatch::text_width(atlas, &text);
        batch.text(
            atlas,
            &text,
            ox + (Creative::WIDTH - w) / 2.0,
            oy - 44.0,
            u32::MAX,
            true,
        );
    }
    /// Vanilla tooltip: dark box with a purple gradient border, laid out and
    /// drawn like an item tooltip (4 px of padding on every side).
    pub(in crate::game) fn tooltip(
        &self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        text: &str,
        x: f32,
        y: f32,
    ) {
        self.draw_tooltip_lines(
            lp,
            batch,
            &[(sunrise_game_data::text::Text::literal(text), u32::MAX)],
            x,
            y,
        );
    }
}

fn draw_creative_page_buttons(
    batch: &mut HudBatch,
    atlas: &sunrise_client::hud::HudAtlas,
    ox: f32,
    oy: f32,
    cursor: (f32, f32),
    current_page: u32,
    pages: u32,
) {
    let y = oy - 50.0;
    for (x, label, step) in [(ox, "<", -1), (ox + Creative::WIDTH - 20.0, ">", 1)] {
        let hover =
            crate::game::ClientGame::creative_page_button(ox, oy, cursor, pages) == Some(step);
        let page = current_page as i64 + step;
        let active = (0..pages as i64).contains(&page);
        sunrise_client::widgets::with_native_action(if step < 0 { 1 } else { 2 }, || {
            sunrise_client::ui::button(
                batch,
                atlas,
                x,
                y,
                20.0,
                20.0,
                &sunrise_game_data::text::Text::literal(label),
                active,
                hover,
            );
        });
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

#[cfg(test)]
mod page_button_tests {
    use super::*;
    use sunrise_client::{
        hud::{GuiSprite, HudAtlas, Rect},
        widgets::{self, Cursor, ScreenInfo},
    };

    #[test]
    fn creative_page_buttons_record_highlight_and_narrate() {
        let mut atlas =
            HudAtlas::build(&sunrise_assets::resource_source::ResourceSource::directory(
                "/nonexistent/sunrise-test-assets".into(),
            ))
            .unwrap();
        for (n, name) in [
            "widget/button",
            "widget/button_highlighted",
            "widget/button_disabled",
        ]
        .into_iter()
        .enumerate()
        {
            atlas.gui.insert(
                name.into(),
                GuiSprite::Present {
                    rect: Rect {
                        u0: n as f32 / 4.0,
                        v0: 0.0,
                        u1: (n as f32 + 0.5) / 4.0,
                        v1: 0.25,
                        w: 16,
                        h: 16,
                    },
                    scaling: None,
                },
            );
        }
        let saved = widgets::take();
        widgets::set_narrating(true);
        let (ox, oy) = (100.0, 100.0);
        // Page 0 of 2: "<" is disabled, ">" is active. Hovering ">" highlights it and requests hand.
        widgets::end_frame(720);
        widgets::begin_screen(|| ScreenInfo::new("creative", ""));
        let _ = widgets::take_cursor();
        let mut batch = HudBatch::scratch([400, 300]);
        draw_creative_page_buttons(
            &mut batch,
            &atlas,
            ox,
            oy,
            (ox + Creative::WIDTH - 10.0, oy - 40.0),
            0,
            2,
        );
        assert_eq!(widgets::take_cursor(), Cursor::PointingHand);
        let sprite_u0s: Vec<f32> = batch
            .vertices
            .as_chunks::<6>()
            .0
            .iter()
            .filter(|q| q[0].text == 0)
            .map(|q| q[0].uv[0])
            .collect();
        assert_eq!(sprite_u0s, [0.5, 0.25]);
        widgets::end_frame(721);
        let recorded = widgets::last();
        assert_eq!(recorded.len(), 2);
        assert_eq!(
            (recorded[0].label.as_str(), recorded[0].enabled),
            ("<", false)
        );
        assert_eq!(
            (recorded[1].label.as_str(), recorded[1].enabled),
            (">", true)
        );
        let narration = widgets::take_last_narration();
        assert_eq!(narration.items.len(), 2);
        assert_eq!(narration.items[0].hovered, Some(false));
        assert_eq!(narration.items[1].hovered, Some(true));

        // Hovering disabled "<" requests NotAllowed cursor and keeps disabled sprite.
        widgets::begin_screen(|| ScreenInfo::new("creative", ""));
        let _ = widgets::take_cursor();
        let mut batch = HudBatch::scratch([400, 300]);
        draw_creative_page_buttons(&mut batch, &atlas, ox, oy, (ox + 10.0, oy - 40.0), 0, 2);
        assert_eq!(widgets::take_cursor(), Cursor::NotAllowed);
        widgets::end_frame(722);
        let narration = widgets::take_last_narration();
        assert_eq!(narration.items[0].hovered, Some(true));
        assert_eq!(narration.items[1].hovered, Some(false));

        widgets::set_narrating(false);
        widgets::put(saved);
    }
}
