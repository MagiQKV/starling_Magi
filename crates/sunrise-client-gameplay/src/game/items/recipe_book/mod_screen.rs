//! A mod menu's book uses the shared painter, but never vanilla storage ordinals.
use super::*;
use sunrise_sim::recipe_book::mod_presentation::ModPresentation;
#[path = "mod_screen/ghost.rs"]
mod ghost;
#[path = "mod_screen/layout.rs"]
mod layout;
#[path = "mod_screen/placement.rs"]
mod placement;
#[path = "mod_screen/predicate.rs"]
mod predicate;
#[path = "mod_screen/resolve.rs"]
#[cfg(feature = "client")]
mod resolve;

#[derive(Default)]
pub(in crate::game) struct ModRecipeUi {
    binding: Option<(String, String)>,
    selected: Option<String>,
    page: usize,
    presented_page: usize,
    tab_page: usize,
    presentation: Option<ModPresentation>,
    prepared: Option<sunrise_sim::recipe_book::mod_presentation::PreparedBook>,
    overlay: Option<placement::PlacementOverlay>,
    stocks: Vec<ItemStack>,
    inventory_len: usize,
    query: String,
    filtering: bool,
    refused: bool,
}

impl ModRecipeUi {
    fn category_pages(&self) -> usize {
        self.presentation
            .as_ref()
            .map_or(0, |p| p.tabs.len().saturating_sub(1).div_ceil(4))
    }
    fn visible_tabs(&self) -> Vec<usize> {
        let total = self.presentation.as_ref().map_or(0, |p| p.tabs.len());
        if total == 0 {
            return Vec::new();
        }
        let first = 1 + self.tab_page * 4;
        std::iter::once(0)
            .chain(first..total.min(first + 4))
            .collect()
    }
    fn turn_categories(&mut self, next: bool) -> bool {
        let page = if next {
            self.tab_page
                .checked_add(1)
                .filter(|p| *p < self.category_pages())
        } else {
            self.tab_page.checked_sub(1)
        };
        let Some(page) = page else { return false };
        self.tab_page = page;
        true
    }
    pub(in crate::game) fn turn_page(&mut self, next: bool) -> bool {
        let pages = self
            .presentation
            .as_ref()
            .map_or(0, |p| p.recipes.len().div_ceil(20));
        let page = if next {
            self.page.checked_add(1).filter(|p| *p < pages)
        } else {
            self.page.checked_sub(1)
        };
        let Some(page) = page else { return false };
        self.page = page;
        self.overlay = None;
        true
    }
}

fn tab_arrows(
    ui: &ModRecipeUi,
    xo: f32,
    yo: f32,
) -> impl Iterator<Item = (bool, [f32; 4], &'static str, &'static str)> + use<> {
    [
        (
            ui.tab_page > 0,
            false,
            [xo - 28.0, yo + 143.0, 12.0, 17.0],
            "page_backward",
            "gui.recipebook.previous_page",
        ),
        (
            ui.tab_page + 1 < ui.category_pages(),
            true,
            [xo - 11.0, yo + 143.0, 12.0, 17.0],
            "page_forward",
            "gui.recipebook.next_page",
        ),
    ]
    .into_iter()
    .filter_map(|(show, next, rect, sprite, key)| show.then_some((next, rect, sprite, key)))
}

fn draw_registered_book(
    layout: &Layout<'_>,
    ui: &ModRecipeUi,
    (xo, yo): (f32, f32),
    cursor: (f32, f32),
) -> (screen::DrawnBook, usize) {
    let mut drawn = screen::draw_grouped(layout);
    // The tab sprites, and the category arrows painted beside them (none under an overlay).
    let first_category_arrow = drawn.calls.len();
    if ui.overlay.is_none() {
        for (_, [x, y, w, h], name, key) in tab_arrows(ui, xo, yo) {
            let hover = inside(cursor, x, y, w, h);
            let id = format!(
                "recipe_book/{name}{}",
                if hover { "_highlighted" } else { "" }
            );
            let start = drawn.calls.len();
            drawn.calls.push(Drawn {
                call: Call::Sprite {
                    id,
                    x: x as i32,
                    y: y as i32,
                    w: w as i32,
                    h: h as i32,
                },
                pose: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            });
            if hover {
                drawn.calls.push(Drawn {
                    call: Call::Tooltip(vec![vec![screen::Run::plain((layout.translate)(key))]]),
                    pose: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                });
            }
            drawn.widgets.push(screen::BookWidget {
                range: start..drawn.calls.len(),
                bucket: sunrise_client::widgets::WidgetBucket::Button,
                explicit_key: format!("recipe_book/category_{name}"),
                message: screen::BookWidgetMessage::Translate(key.to_owned()),
                tooltip_key: Some(key.to_owned()),
                rect: [x, y, w, h],
                hovered: hover,
                focused: false,
                active: true,
                highlightable: true,
            });
        }
    }
    (drawn, first_category_arrow)
}

fn registered_book_tab_bounds(calls: &[Drawn], first_category_arrow: usize) -> Option<[f32; 4]> {
    screen::sprite_bounds(calls, |index, id| {
        index >= first_category_arrow || screen::is_tab_sprite(id)
    })
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    fn mod_book_panel(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<sunrise_sim::recipe_book::ModBookPanel<'_>> {
        let key = self.native_screen_book(lp)?;
        let menu = self.native_screen_menu(lp)?;
        if mod_api::RecipeBookLayout::declaring_mod(menu).is_some() {
            let view = self.common.native_net.placement.view.as_ref()?;
            if !self.native_book_placement_catalog_matches(lp, &view.identity) {
                return None;
            }
            return view.index.panel(menu, key);
        }
        self.common
            .recipe_tables
            .books
            .as_ref()?
            .as_ref()
            .ok()?
            .panel(menu, key)
    }
    fn mod_book_layout(
        &self,
        lp: &crate::game::ClientTurn,
        width: f32,
        open: bool,
    ) -> Option<layout::BookLayout> {
        let frame = self.recipe_book_frame()?;
        layout::layout(
            [width, frame.size().1],
            [
                self.native_screen_width(lp)?,
                self.native_screen_height(lp)?,
            ],
            self.native_screen_toggle(lp),
            open,
        )
    }
    pub(in crate::game) fn mod_book_shift(&self, lp: &crate::game::ClientTurn, width: f32) -> f32 {
        self.mod_book_layout(lp, width, true)
            .map_or(0.0, |layout| layout.shift)
    }
    pub(in crate::game) fn mod_book_overlay(
        &self,
        lp: &crate::game::ClientTurn,
        width: f32,
    ) -> bool {
        self.mod_book_layout(lp, width, false)
            .is_some_and(|layout| layout.overlay)
    }
    pub(in crate::game) fn mod_book_flags(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<(bool, bool)> {
        self.mod_book_panel(lp)?;
        let frame = self.recipe_book_frame()?;
        self.mod_book_layout(lp, frame.size().0, false)?;
        self.mod_book_layout(lp, frame.size().0, true)?;
        let flags = self.custom_book_settings(self.native_screen_book(lp)?)?;
        Some((flags.open, flags.filtering))
    }
    pub(in crate::game) fn mod_book_open(&self, lp: &crate::game::ClientTurn) -> bool {
        self.mod_book_flags(lp).is_some_and(|flags| flags.0)
    }
    fn refresh_mod_book(&mut self, lp: &mut crate::game::ClientTurn) {
        if self.mod_book_panel(lp).is_some()
            && self.recipe_book_frame().is_some_and(|frame| {
                self.mod_book_layout(lp, frame.size().0, false).is_none()
                    || self.mod_book_layout(lp, frame.size().0, true).is_none()
            })
        {
            if !self.client.recipe_ui.0.custom.refused {
                if let Some(block) = self.native_screen_block(lp) {
                    eprintln!(
                        "{}",
                        layout::refusal(
                            block,
                            self.native_screen_menu(lp).unwrap_or_default(),
                            self.native_screen_toggle(lp).is_some()
                        )
                    );
                }
                self.client.recipe_ui.0.custom.refused = true;
            }
            return;
        }
        let Some((open, filtering)) = self.mod_book_flags(lp) else {
            return;
        };
        let Some(key) = self.native_screen_book(lp) else {
            return;
        };
        let binding = (
            self.native_screen_menu(lp).unwrap_or_default().to_owned(),
            key.as_str().to_owned(),
        );
        if self.client.recipe_ui.0.custom.binding.as_ref() != Some(&binding) {
            self.client.recipe_ui.0.reset_screen();
            self.client.recipe_ui.0.custom.binding = Some(binding);
        }
        self.ensure_recipe_search();
        if !open {
            self.client.recipe_ui.0.custom.overlay = None;
            if let Some(search) = self.client.recipe_ui.0.search.as_mut() {
                search.focused = false;
            }
            return;
        }
        let query = self
            .client
            .recipe_ui
            .0
            .search
            .as_ref()
            .map_or("", |s| s.value.as_str())
            .to_owned();
        let mut stocks: Vec<_> = lp.common.pl.inventory.iter().flatten().cloned().collect();
        let inventory_len = stocks.len();
        for slot in self.native_screen_slots(lp).unwrap_or_default() {
            if let Some(stack) = self.slot_mut(lp, slot).clone() {
                stocks.push(stack);
            }
        }
        let ui = &self.client.recipe_ui.0.custom;
        if ui.presentation.is_some()
            && ui.presented_page == ui.page
            && ui.query == query
            && ui.filtering == filtering
            && ui.stocks == stocks
            && ui.inventory_len == inventory_len
        {
            return;
        }
        let placement_stocks = self.mod_book_placement_stocks(lp);
        let ui = &self.client.recipe_ui.0.custom;
        let mut stacked = Stacked::default();
        for (index, stack) in stocks.iter().enumerate() {
            let max = sunrise_sim::menu::item_max_stack(self.items(), stack);
            if index < inventory_len {
                stacked.account_simple(stack, max);
            } else {
                stacked.account_stack(stack, max);
            }
        }
        let resolver = resolve::Resolver::new(lp, self, &stacked, &placement_stocks);
        let Some(panel) = self.mod_book_panel(lp) else {
            return;
        };
        let prepared = ui.prepared.is_none().then(|| panel.prepare(&resolver));
        let book = ui.prepared.as_ref().or(prepared.as_ref()).unwrap();
        let mut presentation = book.presentation(
            ui.selected.as_deref(),
            &query,
            filtering,
            ui.page,
            &resolver,
        );
        let page = ui
            .page
            .min(presentation.recipes.len().div_ceil(20).saturating_sub(1));
        if page != ui.page {
            presentation =
                book.presentation(ui.selected.as_deref(), &query, filtering, page, &resolver);
        }
        let ui = &mut self.client.recipe_ui.0.custom;
        if let Some(prepared) = prepared {
            ui.prepared = Some(prepared);
        }
        ui.query = query;
        ui.filtering = filtering;
        ui.stocks = stocks;
        ui.inventory_len = inventory_len;
        ui.page = ui
            .page
            .min(presentation.recipes.len().div_ceil(20).saturating_sub(1));
        ui.presented_page = ui.page;
        ui.overlay = None;
        ui.presentation = Some(presentation);
    }
    /// A mod menu's book toggle edges before the window moves to make room.
    #[allow(dead_code)]
    pub(in crate::game) fn mod_book_toggle_span(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<[f32; 2]> {
        self.mod_book_toggle_span_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn mod_book_toggle_span_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> Option<[f32; 2]> {
        let (open, _) = self.mod_book_flags(lp)?;
        Some(self.mod_book_layout(lp, gui.0, open)?.toggle_span())
    }
    fn mod_book_button(&self, lp: &crate::game::ClientTurn, batch: &HudBatch) -> (f32, f32) {
        self.mod_book_button_in(lp, batch.size())
    }

    #[inline(always)]
    fn mod_book_button_in(&self, lp: &crate::game::ClientTurn, gui: (f32, f32)) -> (f32, f32) {
        self.mod_book_layout(lp, gui.0, self.mod_book_open(lp))
            .map_or((0.0, 0.0), |layout| {
                layout.shifted_toggle(self.screen_room_offset_in(lp, gui))
            })
    }
    pub(in crate::game) fn draw_mod_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> Option<Vec<(Text, u32)>> {
        self.refresh_mod_book(lp);
        let (open, filtering) = self.mod_book_flags(lp)?;
        let (bx, by) = self.mod_book_button(lp, batch);
        self.draw_recipe_book_toggle(batch, bx, by);
        if !self.shift_down_or_ctrl() {
            self.client.recipe_ui.0.time += self.client.frame_ticks;
        }
        self.draw_mod_book_ghosts(lp, batch);
        if !open {
            return None;
        }
        let (xo, yo) = self.book_origin(lp, batch);
        let search = match self.client.recipe_ui.0.search.as_mut() {
            Some(edit) => {
                edit.x = xo + 25.0;
                edit.y = yo + 13.0;
                let (display, blink_ms) = edit.view_state(&self.client.gui.atlas);
                Search {
                    value: edit.value.clone(),
                    cursor: edit.cursor,
                    highlight: edit.highlight,
                    display,
                    focused: edit.focused,
                    blink_ms,
                }
            }
            None => Search::default(),
        };
        let ui = &self.client.recipe_ui.0.custom;
        let presentation = ui.presentation.as_ref()?;
        let buttons: Vec<_> = presentation
            .recipes
            .iter()
            .skip(ui.page * 20)
            .take(20)
            .map(|r| r.button.clone())
            .collect();
        let tabs: Vec<_> = ui
            .visible_tabs()
            .into_iter()
            .map(|index| presentation.tabs[index].clone())
            .collect();
        let translate = |key: &str| self.translate_with_fallback(key, key);
        let text_width = |s: &str| HudBatch::text_width(&self.client.gui.atlas, s) as i32;
        let layout = Layout {
            book: BookType::Crafting,
            origin: (xo as i32, yo as i32),
            mouse: (self.client.cursor.0 as i32, self.client.cursor.1 as i32),
            index: self.swap_index(),
            filtering,
            filter_look: mod_api::RecipeBookFilterLook::registered(self.native_screen_book(lp)?),
            search: &search,
            tabs: &tabs,
            buttons: &buttons,
            page: ui.page,
            pages: presentation.recipes.len().div_ceil(20),
            overlay: ui.overlay.as_ref().map(|overlay| &overlay.view),
            ghost: None,
            translate: &translate,
            text_width: &text_width,
        };
        let (drawn, first_category_arrow) =
            draw_registered_book(&layout, ui, (xo, yo), self.client.cursor);
        // The tabs and arrows as painted are the region `ScreenView::regions` reports.
        if self.screen_view_listened() {
            self.client
                .screen_state
                .0
                .drawn_book_tabs
                .set(registered_book_tab_bounds(
                    &drawn.calls,
                    first_category_arrow,
                ));
        }
        self.paint_book_grouped(lp, batch, &drawn)
    }
    pub(in crate::game) fn mod_book_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
        right: bool,
        mapped_cursor: (f32, f32),
        original_rect: [f32; 4],
        physical: bool,
    ) -> bool {
        self.refresh_mod_book(lp);
        let Some((open, filtering)) = self.mod_book_flags(lp) else {
            return false;
        };
        let Some(frame) = self.recipe_book_frame() else {
            return false;
        };
        self.apply_mod_book_action(
            lp,
            frame.size(),
            open,
            filtering,
            action,
            super::RecipeBookClick {
                right,
                cursor: mapped_cursor,
                rect: original_rect,
                physical,
            },
        )
    }

    fn apply_mod_book_action(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        gui: (f32, f32),
        open: bool,
        filtering: bool,
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
        click: super::RecipeBookClick,
    ) -> bool {
        use crate::game::client_side::screen_widgets::RecipeBookAction;
        let super::RecipeBookClick {
            right,
            cursor: mapped_cursor,
            rect: original_rect,
            physical,
        } = click;
        let capture_drag = physical && !right;
        if physical
            && open
            && !self.common.spectator(&lp.common)
            && self.client.recipe_ui.0.custom.overlay.is_some()
        {
            let idx = match action {
                RecipeBookAction::OverlayRecipe(idx) => Some(idx),
                _ => None,
            };
            let _ = self.consume_mod_book_overlay_entry(lp, idx, right);
            return true;
        }
        if matches!(action, RecipeBookAction::Toggle) {
            if right {
                return false;
            }
            if let Some(book) = self.native_screen_book(lp).cloned() {
                self.request_custom_book_settings(
                    lp,
                    &book,
                    mod_api::RecipeBookSettings {
                        open: !open,
                        filtering,
                    },
                );
                return true;
            }
            return false;
        }
        if !open || self.common.spectator(&lp.common) {
            return false;
        }
        let (xo, yo) = self.book_origin_in(lp, gui);
        if right && !matches!(action, RecipeBookAction::Slot(_)) {
            return false;
        }
        match action {
            RecipeBookAction::Toggle => false,
            RecipeBookAction::Search => {
                if let Some(search) = self.client.recipe_ui.0.search.as_mut() {
                    search.x = original_rect[0];
                    search.y = original_rect[1];
                    if capture_drag {
                        self.client.recipe_ui.0.search_drag = true;
                    }
                    search.focused = true;
                    search.reset_blink();
                    if mapped_cursor.0 >= search.x {
                        let index = search.index_at(&self.client.gui.atlas, mapped_cursor.0);
                        search.set_cursor(index, false);
                    }
                    return true;
                }
                false
            }
            RecipeBookAction::Filter => {
                if let Some(book) = self.native_screen_book(lp).cloned() {
                    self.request_custom_book_settings(
                        lp,
                        &book,
                        mod_api::RecipeBookSettings {
                            open,
                            filtering: !filtering,
                        },
                    );
                    return true;
                }
                false
            }
            RecipeBookAction::PageForward => self.client.recipe_ui.0.custom.turn_page(true),
            RecipeBookAction::PageBackward => self.client.recipe_ui.0.custom.turn_page(false),
            RecipeBookAction::CategoryPageForward => {
                self.client.recipe_ui.0.custom.turn_categories(true)
            }
            RecipeBookAction::CategoryPageBackward => {
                self.client.recipe_ui.0.custom.turn_categories(false)
            }
            RecipeBookAction::Tab(tab_idx) => {
                let ui = &mut self.client.recipe_ui.0.custom;
                let Some(index) = ui.visible_tabs().get(tab_idx).copied() else {
                    return false;
                };
                let Some(id) = ui
                    .presentation
                    .as_ref()
                    .and_then(|p| p.tab_ids.get(index))
                    .cloned()
                else {
                    return false;
                };
                ui.selected = (index != 0).then_some(id);
                ui.page = 0;
                ui.presentation = None;
                true
            }
            RecipeBookAction::Slot(slot_idx) => {
                let swap_index = self.swap_index();
                let placeable = self
                    .native_screen_menu(lp)
                    .is_some_and(|menu| mod_api::RecipeBookLayout::declaring_mod(menu).is_some());
                let ui = &mut self.client.recipe_ui.0.custom;
                let Some(recipe) = ui
                    .presentation
                    .as_ref()
                    .and_then(|p| p.recipes.get(ui.page * 20 + slot_idx))
                else {
                    return false;
                };
                if !right && placeable {
                    let id = recipe.recipe.clone();
                    let source = recipe.sources[swap_index % recipe.sources.len()];
                    self.request_mod_book_recipe(lp, id, source);
                    return true;
                }
                let (bx, by) = Self::button_pos(xo, yo, slot_idx);
                let (x, y) = screen::overlay_origin(
                    bx as i32,
                    by as i32,
                    recipe.overlay.len(),
                    xo as i32,
                    yo as i32,
                );
                let overlay_recipes = recipe.overlay.clone();
                let recipe_id = recipe.recipe.clone();
                let sources = recipe.sources.clone();
                ui.overlay = Some(placement::PlacementOverlay {
                    view: OverlayView {
                        x,
                        y,
                        recipes: overlay_recipes,
                    },
                    recipe: recipe_id,
                    sources,
                });
                true
            }
            RecipeBookAction::OverlayRecipe(overlay_idx) => {
                self.consume_mod_book_overlay_entry(lp, Some(overlay_idx), right)
            }
        }
    }
    pub(in crate::game) fn mod_book_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        self.refresh_mod_book(lp);
        let Some((open, filtering)) = self.mod_book_flags(lp) else {
            return false;
        };
        let Some(frame) = self.recipe_book_frame() else {
            return false;
        };
        let cursor = self.client.cursor;
        let consumed = self.mod_book_click_panel_in(lp, frame.size(), open, filtering, right);
        if !consumed
            && self
                .slot_at_in(lp, frame.size(), cursor.0, cursor.1)
                .is_some_and(|slot| slot >= 300)
        {
            self.client.recipe_ui.0.ghost.clear();
        }
        consumed
    }
    #[inline(always)]
    fn mod_book_click_panel_in(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        gui: (f32, f32),
        open: bool,
        filtering: bool,
        right: bool,
    ) -> bool {
        use crate::game::client_side::screen_widgets::RecipeBookAction;
        let (bx, by) = self.mod_book_button_in(lp, gui);
        let cursor = self.client.cursor;
        let physical_click = |rect| super::RecipeBookClick {
            right,
            cursor,
            rect,
            physical: true,
        };
        if inside(cursor, bx, by, 20.0, 18.0) {
            return self.apply_mod_book_action(
                lp,
                gui,
                open,
                filtering,
                RecipeBookAction::Toggle,
                physical_click([bx, by, 20.0, 18.0]),
            );
        }
        if !open {
            return false;
        }
        let narrow = self.mod_book_overlay(lp, gui.0);
        if self.common.spectator(&lp.common) {
            return narrow;
        }
        let (xo, yo) = self.book_origin_in(lp, gui);
        if self.consume_mod_book_overlay(lp, right) {
            return true;
        }
        if inside(cursor, xo + 110.0, yo + 12.0, 26.0, 16.0) {
            return self.apply_mod_book_action(
                lp,
                gui,
                open,
                filtering,
                RecipeBookAction::Filter,
                physical_click([xo + 110.0, yo + 12.0, 26.0, 16.0]),
            );
        }
        if let Some(search) = self.client.recipe_ui.0.search.as_mut() {
            search.x = xo + 25.0;
            search.y = yo + 13.0;
            let rect = [search.x, search.y, search.width, search.height];
            if inside(cursor, xo + 8.0, yo + 13.0, 98.0, 14.0) {
                return self.apply_mod_book_action(
                    lp,
                    gui,
                    open,
                    filtering,
                    RecipeBookAction::Search,
                    physical_click(rect),
                );
            }
            search.focused = false;
        }
        let (pages, page, visible_tabs_len, visible_slots, cat_arrow_hit) = {
            let ui = &self.client.recipe_ui.0.custom;
            let Some(presentation) = &ui.presentation else {
                return narrow;
            };
            let pages = presentation.recipes.len().div_ceil(20);
            let visible_tabs_len = ui.visible_tabs().len();
            let visible_slots = presentation
                .recipes
                .len()
                .saturating_sub(ui.page * 20)
                .min(20);
            let cat_arrow_hit = tab_arrows(ui, xo, yo)
                .find(|(_, [x, y, w, h], _, _)| inside(cursor, *x, *y, *w, *h))
                .map(|(next, rect, _, _)| (next, rect));
            (
                pages,
                ui.page,
                visible_tabs_len,
                visible_slots,
                cat_arrow_hit,
            )
        };
        if page + 1 < pages && inside(cursor, xo + 93.0, yo + 137.0, 12.0, 17.0) {
            return self.apply_mod_book_action(
                lp,
                gui,
                open,
                filtering,
                RecipeBookAction::PageForward,
                physical_click([xo + 93.0, yo + 137.0, 12.0, 17.0]),
            );
        }
        if page > 0 && inside(cursor, xo + 38.0, yo + 137.0, 12.0, 17.0) {
            return self.apply_mod_book_action(
                lp,
                gui,
                open,
                filtering,
                RecipeBookAction::PageBackward,
                physical_click([xo + 38.0, yo + 137.0, 12.0, 17.0]),
            );
        }
        if let Some((next, rect)) = cat_arrow_hit {
            let action = if next {
                RecipeBookAction::CategoryPageForward
            } else {
                RecipeBookAction::CategoryPageBackward
            };
            return self.apply_mod_book_action(
                lp,
                gui,
                open,
                filtering,
                action,
                physical_click(rect),
            );
        }
        for n in 0..visible_tabs_len {
            let rect = [xo - 30.0, yo + 3.0 + 27.0 * n as f32, 35.0, 27.0];
            if inside(cursor, rect[0], rect[1], rect[2], rect[3]) {
                return self.apply_mod_book_action(
                    lp,
                    gui,
                    open,
                    filtering,
                    RecipeBookAction::Tab(n),
                    physical_click(rect),
                );
            }
        }
        for n in 0..visible_slots {
            let (x, y) = Self::button_pos(xo, yo, n);
            if inside(cursor, x, y, 25.0, 25.0) {
                return self.apply_mod_book_action(
                    lp,
                    gui,
                    open,
                    filtering,
                    RecipeBookAction::Slot(n),
                    physical_click([x, y, 25.0, 25.0]),
                );
            }
        }
        narrow
    }
    #[allow(dead_code)]
    pub(in crate::game) fn mod_book_area(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<(bool, bool)> {
        self.mod_book_area_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn mod_book_area_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> Option<(bool, bool)> {
        let (open, _) = self.mod_book_flags(lp)?;
        let (xo, yo) = self.book_origin_in(lp, gui);
        let ui = &self.client.recipe_ui.0.custom;
        let hovered = ui.presentation.as_ref().is_some_and(|p| {
            ui.visible_tabs().into_iter().enumerate().any(|(n, index)| {
                p.tabs[index].selected
                    && inside(
                        self.client.cursor,
                        xo - 30.0,
                        yo + 3.0 + 27.0 * n as f32,
                        35.0,
                        27.0,
                    )
            })
        });
        let arrow = tab_arrows(ui, xo, yo)
            .any(|(_, [x, y, w, h], _, _)| inside(self.client.cursor, x, y, w, h));
        Some((open, open && (hovered || arrow)))
    }
    pub(in crate::game) fn mod_book_targets(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<sunrise_client::widgets::Target> {
        use sunrise_client::widgets::{Kind, Target};
        let (Some((open, _)), Some(frame)) = (self.mod_book_flags(lp), self.recipe_book_frame())
        else {
            return Vec::new();
        };
        let button = |rect| Target {
            rect,
            kind: Kind::Button,
        };
        let (bx, by) = self.mod_book_button_in(lp, frame.size());
        let mut targets = vec![button([bx, by, 20.0, 18.0])];
        if !open || self.common.spectator(&lp.common) {
            return targets;
        }
        let (xo, yo) = self.book_origin_in(lp, frame.size());
        let ui = &self.client.recipe_ui.0.custom;
        if let Some(overlay) = &ui.overlay {
            let columns = if overlay.view.recipes.len() <= 16 {
                4
            } else {
                5
            };
            return (0..overlay.view.recipes.len())
                .map(|n| {
                    button([
                        overlay.view.x as f32 + 4.0 + 25.0 * (n % columns) as f32,
                        overlay.view.y as f32 + 5.0 + 25.0 * (n / columns) as f32,
                        24.0,
                        24.0,
                    ])
                })
                .collect();
        }
        targets.push(Target {
            rect: [xo + 25.0, yo + 13.0, 81.0, 14.0],
            kind: Kind::Field,
        });
        targets.push(button([xo + 110.0, yo + 12.0, 26.0, 16.0]));
        let Some(p) = &ui.presentation else {
            return targets;
        };
        targets.extend(tab_arrows(ui, xo, yo).map(|(_, rect, _, _)| button(rect)));
        for (n, index) in ui.visible_tabs().into_iter().enumerate() {
            let tab = &p.tabs[index];
            targets.push(Target {
                rect: [xo - 30.0, yo + 3.0 + 27.0 * n as f32, 35.0, 27.0],
                kind: Kind::Tab(tab.selected),
            });
        }
        for n in 0..p.recipes.len().saturating_sub(ui.page * 20).min(20) {
            let (x, y) = Self::button_pos(xo, yo, n);
            targets.push(button([x, y, 25.0, 25.0]));
        }
        if ui.page > 0 {
            targets.push(button([xo + 38.0, yo + 137.0, 12.0, 17.0]));
        }
        if ui.page + 1 < p.recipes.len().div_ceil(20) {
            targets.push(button([xo + 93.0, yo + 137.0, 12.0, 17.0]));
        }
        targets
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use sunrise_sim::recipe_book::mod_presentation::PresentedRecipe;

    #[test]
    fn overflow_tabs_are_reachable_without_moving_search_offscreen() {
        let tabs = (0..14)
            .map(|_| TabView {
                icons: ("minecraft:stone".into(), None),
                selected: false,
                anim: 0.0,
            })
            .collect();
        let mut ui = ModRecipeUi {
            presentation: Some(ModPresentation {
                tab_ids: (0..14).map(|i| format!("test:tab{i}")).collect(),
                tabs,
                recipes: Vec::new(),
            }),
            ..ModRecipeUi::default()
        };
        let mut reached = BTreeSet::new();
        loop {
            let indices = ui.visible_tabs();
            assert_eq!(indices[0], 0);
            assert!(indices.len() <= 5);
            reached.extend(indices);
            if !ui.turn_categories(true) {
                break;
            }
        }
        assert_eq!(reached, (0..14).collect());
        assert_eq!(ui.visible_tabs(), vec![0, 13]);
        assert!(ui.turn_categories(false));
        assert_eq!(ui.visible_tabs(), vec![0, 9, 10, 11, 12]);
    }

    #[test]
    fn the_registered_book_region_excludes_recipe_page_arrows() {
        let tab = TabView {
            icons: ("minecraft:compass".into(), None),
            selected: true,
            anim: 0.0,
        };
        let layout = Layout {
            book: BookType::Crafting,
            origin: (54, 37),
            mouse: (0, 0),
            index: 0,
            filtering: false,
            filter_look: None,
            search: &Search::default(),
            tabs: &[tab],
            buttons: &[],
            page: 0,
            pages: 2,
            overlay: None,
            ghost: None,
            translate: &str::to_owned,
            text_width: &|s| s.len() as i32,
        };
        // Search plus five categories gives two category pages. Both forward
        // arrows then use the same sprite, but only the category arrow is a tab region.
        let ui = ModRecipeUi {
            presentation: Some(ModPresentation {
                tabs: vec![layout.tabs[0].clone(); 6],
                tab_ids: (0..6).map(|i| format!("test:tab{i}")).collect(),
                recipes: Vec::new(),
            }),
            ..ModRecipeUi::default()
        };
        let (drawn, first_category_arrow) =
            draw_registered_book(&layout, &ui, (54.0, 37.0), (0.0, 0.0));
        assert!(drawn.calls.iter().any(|call| {
            matches!(&call.call, Call::Sprite { id, x: 147, .. }
                if id == "recipe_book/page_forward")
        }));
        assert_eq!(
            registered_book_tab_bounds(&drawn.calls, first_category_arrow),
            Some([22.0, 40.0, 35.0, 157.0])
        );
    }

    #[test]
    fn paging_stays_within_the_current_view_and_dismisses_preview() {
        let mut ui = ModRecipeUi::default();
        assert!(!ui.turn_page(true));
        assert!(!ui.turn_page(false));
        ui.presentation = Some(ModPresentation {
            tab_ids: vec!["test:search".into()],
            tabs: vec![TabView {
                icons: ("minecraft:compass".into(), None),
                selected: true,
                anim: 0.0,
            }],
            recipes: (0..21)
                .map(|index| PresentedRecipe {
                    recipe: format!("test:r{index}"),
                    sources: vec![0],
                    button: ButtonView {
                        has_craftable: true,
                        entries: vec![vec![ItemStack::new("minecraft:stone", 1)]],
                        anim: 0.0,
                    },
                    overlay: Vec::new(),
                })
                .collect(),
        });
        ui.overlay = Some(placement::PlacementOverlay {
            view: OverlayView {
                x: 0,
                y: 0,
                recipes: Vec::new(),
            },
            recipe: "test:recipe".into(),
            sources: Vec::new(),
        });
        assert!(ui.turn_page(true));
        assert_eq!(ui.page, 1);
        assert!(ui.overlay.is_none());
        assert!(!ui.turn_page(true));
        assert_eq!(ui.page, 1);
        assert!(ui.turn_page(false));
        assert_eq!(ui.page, 0);
        assert!(!ui.turn_page(false));
    }
}
