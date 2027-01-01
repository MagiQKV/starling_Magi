//! The recipe book of the inventory, crafting table and furnace screens
//! (`RecipeBookComponent`): the green book button, the tabs by category, the
//! search box, the craftable filter, the pages of recipe buttons with the
//! alternatives overlay, ghost recipes, and placing a recipe in the grid
//! (`ServerPlaceRecipe`). Which recipes are known comes from the advancement
//! rewards; the open and filter settings are saved with the player.
#[path = "recipe_book/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
#[path = "recipe_book/mod_screen.rs"]
pub(in crate::game) mod mod_screen;

use super::Screen;
use mod_api::{RecipeTransferCheck, RecipeTransferResult};
use std::{
    hash::{Hash, Hasher},
    time::{Duration, Instant},
};
use sunrise_client::{
    hud::{HudBatch, rgba},
    recipe_book_screen::{
        self as screen, ButtonView, Call, Drawn, GhostView, ItemCall, OverlayRecipe, OverlayView,
        Screen as Layout, Search, TabView,
    },
    ui::EditBox,
};
use sunrise_game_data::text::{Style, Text};
use sunrise_items::items::ItemStack;
use sunrise_level::{
    containers::{BlockEntity, FurnaceKind},
    random_source,
};
use sunrise_sim::{
    menu::place::Stacked,
    recipe_book::{Book, BookType, ClientBook, Collection, Entry, GhostSlot, GhostTarget, Tab},
};

pub(in crate::game) const WIDTH: f32 = 147.0;
pub(in crate::game) const HEIGHT: f32 = 166.0;
/// `RecipeBookComponent.TICKS_TO_SWAP_SLOT`.
pub(in crate::game) const SWAP_TICKS: f32 = 30.0;
/// Widest GUI at which the book sits next to the menu (`widthTooNarrow`).
pub(in crate::game) const NARROW: f32 = 379.0;

/// `RecipeBookComponent.isOffsetNextToMainGUI`: false in a window narrower than
/// `NARROW`, where the open book covers the menu. Escape closes only the book
/// there (`keyPressed`), not the container.
pub(in crate::game::client_side) fn escape_closes_book(width: f32, open: bool) -> bool {
    open && width < NARROW
}

/// A ghost recipe slot: the items it cycles through.
pub(in crate::game) struct Ghost {
    pub(in crate::game) slot: usize,
    pub(in crate::game) items: Vec<ItemStack>,
    pub(in crate::game) result: bool,
}
/// The alternatives overlay of a recipe button (`OverlayRecipeComponent`).
pub(in crate::game) struct Overlay {
    pub(in crate::game) x: f32,
    pub(in crate::game) y: f32,
    /// (entry index, craftable)
    pub(in crate::game) entries: Vec<(usize, bool)>,
}
/// Common click context shared by coordinate and bound-child recipe book dispatch.
#[derive(Clone, Copy)]
pub(super) struct RecipeBookClick {
    pub(super) right: bool,
    pub(super) cursor: (f32, f32),
    pub(super) rect: [f32; 4],
    pub(super) physical: bool,
}
/// One recipe button: the collection's recipes shown in the current view.
#[derive(Clone, Default)]
pub(in crate::game) struct Button {
    /// (entry index, craftable)
    pub(in crate::game) entries: Vec<(usize, bool)>,
}
impl Button {
    pub(in crate::game) fn craftable(&self) -> bool {
        self.entries.iter().any(|e| e.1)
    }
}
#[derive(Default)]
pub struct View {
    /// Visible tabs.
    pub tabs: Vec<Tab>,
    pub(in crate::game) buttons: Vec<Button>,
}

#[derive(Default)]
pub struct RecipeUi {
    /// Explicit viewport for renderer-less resource-backed fixtures.
    #[cfg(any(test, feature = "test-support"))]
    pub test_viewport: Option<[u32; 2]>,
    pub(in crate::game) custom: mod_screen::ModRecipeUi,
    pub(in crate::game) book: Option<Book>,
    pub(in crate::game) tab: Option<Tab>,
    pub(in crate::game) search: Option<EditBox>,
    pub(in crate::game) page: usize,
    /// Ticks, for the ghost and button cycling (`RecipeBookComponent.time`).
    pub(in crate::game) time: f32,
    pub(in crate::game) ghost: Vec<Ghost>,
    pub(in crate::game) overlay: Option<Overlay>,
    /// Last-drawn hovered recipe entry (`(entry_index, craftable, alternatives)`),
    /// recorded by `draw_book_panel` from `RecipeBookPage.extractRenderState`.
    pub(in crate::game) drawn_hovered_entry: Option<(usize, bool, usize)>,
    /// A press landed in the search box, so a drag selects text in it.
    pub(in crate::game) search_drag: bool,
    pub(in crate::game) view: View,
    pub(in crate::game) view_key: u64,
    /// Squeeze animations of new recipes: ticks left per button index and tab.
    pub(in crate::game) button_anim: Vec<(usize, f32)>,
    pub(in crate::game) tab_anim: Vec<(Tab, f32)>,
    /// The client's copy of the known recipes (`ClientRecipeBook`), its order deciding the buttons'.
    pub(in crate::game) client: ClientBook,
    pub(in crate::game) client_version: u64,
    /// Pending `recipe_book_changed` awaiting the local player so `known_recipes` sees the new numbering.
    pub(in crate::game) book_changed_pending: bool,
    /// The entries a server's packets carried, by display id: the book is
    /// made with them over its own (`Book::use_server_entries`).
    pub(in crate::game) server_entries:
        std::collections::BTreeMap<i32, sunrise_protocol::packets::recipes::RecipeBookEntry>,
    /// The display a click last placed (`lastRecipe`), which Enter and Space
    /// place again; slot clicks keep it.
    pub(in crate::game) last_clicked: Option<i32>,
    /// The server's checks of viewer transfers (`transfer_recipe_check`).
    pub checks: TransferChecks,
}

/// The recipe viewer channels the server said it answers: `sunrise:recipe_transfer`
/// and `sunrise:recipe_check` (`lan::recipes::advertise_viewer_channels`).
#[derive(Clone, Copy, Debug, Default)]
pub struct ViewerChannels {
    pub(in crate::game) transfer: bool,
    pub check: bool,
}

/// The server's answers to `sunrise:recipe_check`, for what the client last
/// saw of the open menu: its window, its state id, and the inventory and
/// grid. Any change there forgets them.
#[derive(Default)]
pub struct TransferChecks {
    pub(in crate::game) seen: Option<(i32, i32, Vec<Option<ItemStack>>)>,
    pub(in crate::game) answers: Vec<CheckAnswer>,
    /// The one request out: its tag, its recipe and when it went.
    pub asked: Option<(i32, String, Instant)>,
}

impl TransferChecks {
    /// The last answer remains usable while a refresh is pending.
    pub(in crate::game) fn lookup(
        &self,
        recipe: &str,
        now: Instant,
    ) -> (Option<&RecipeTransferCheck>, bool) {
        let answer = self.answers.iter().find(|a| a.recipe == recipe);
        let refresh_due = answer.is_none_or(|a| now >= a.refreshes);
        let waiting = self
            .asked
            .as_ref()
            .is_some_and(|(_, _, at)| now.duration_since(*at) < CHECK_WAIT);
        (answer.map(|a| &a.check), refresh_due && !waiting)
    }

    pub(in crate::game) fn ask(&mut self, recipe: &str, now: Instant) -> Option<i32> {
        static NEXT_TAG: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
        let tag = NEXT_TAG
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |tag| tag.checked_add(1),
            )
            .ok()?;
        self.asked = Some((tag, recipe.to_owned(), now));
        Some(tag)
    }

    /// Make room for a new answer and return its refresh deadline.
    pub(in crate::game) fn prepare_answer(&mut self, recipe: &str, now: Instant) -> Instant {
        self.answers.retain(|a| a.recipe != recipe);
        if self.answers.len() >= CHECK_KEPT {
            self.answers.remove(0);
        }
        now + CHECK_REFRESH
    }
}

/// One answer of `TransferChecks`.
pub(in crate::game) struct CheckAnswer {
    pub(in crate::game) recipe: String,
    /// When this answer becomes eligible to refresh.
    pub(in crate::game) refreshes: Instant,
    pub check: RecipeTransferCheck,
}

/// How long an answer stays fresh (chests beside a station change without
/// the client seeing it).
pub(in crate::game) const CHECK_REFRESH: Duration = Duration::from_secs(1);
/// A request with no answer this long is given up, and another may go.
pub(in crate::game) const CHECK_WAIT: Duration = Duration::from_millis(500);
/// The answers kept for one view of the menu.
pub(in crate::game) const CHECK_KEPT: usize = 64;

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod transfer_check_cache_tests {
    use super::*;

    #[test]
    fn a_wanted_answer_refreshes_every_second_without_a_view_change() {
        let start = Instant::now();
        let recipe = "minecraft:stick";
        let check = RecipeTransferCheck {
            result: RecipeTransferResult::Missing,
            missing_cells: vec![1],
            craftable_cells: Vec::new(),
        };
        let mut checks = TransferChecks {
            seen: Some((1, 0, Vec::new())),
            ..Default::default()
        };
        for second in 0..20 {
            // An immediate reply resets the deadline, without a new menu view.
            let received = start + Duration::from_secs(second);
            checks.asked = None;
            let refreshes = checks.prepare_answer(recipe, received);
            checks.answers.push(CheckAnswer {
                recipe: recipe.into(),
                refreshes,
                check: check.clone(),
            });
            let early = received + Duration::from_millis(999);
            let stale = received + Duration::from_secs(1);
            assert_eq!(checks.lookup(recipe, early), (Some(&check), false));
            assert_eq!(checks.lookup(recipe, stale), (Some(&check), true));
            assert!(checks.ask(recipe, stale).is_some());
            assert_eq!(checks.lookup(recipe, stale), (Some(&check), false));
        }
    }
}

impl RecipeUi {
    /// A new screen starts without a ghost recipe, overlay or search focus.
    pub fn reset_screen(&mut self) {
        self.ghost.clear();
        self.overlay = None;
        self.tab = None;
        self.page = 0;
        if let Some(search) = self.search.as_mut() {
            search.focused = false;
            search.set_value("");
        }
        self.view_key = 0;
        self.last_clicked = None;
        self.custom = mod_screen::ModRecipeUi::default();
    }
}

pub(in crate::game) fn inside(p: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}
pub(in crate::game) fn sprite(name: &str) -> String {
    format!("recipe_book/{name}")
}

fn map_ghost_slots(book_type: BookType, slots: Vec<GhostSlot>) -> Vec<Ghost> {
    slots
        .into_iter()
        .map(|g| Ghost {
            slot: match (g.target, book_type) {
                (GhostTarget::Result, BookType::Crafting) => 200,
                (GhostTarget::Result, _) => 302,
                (GhostTarget::Grid(i), _) => 100 + i,
                (GhostTarget::Input, _) => 300,
                (GhostTarget::Fuel, _) => 301,
            },
            result: g.target == GhostTarget::Result,
            items: g.items,
        })
        .collect()
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// A viewer's transfer of a recipe by id, into a mod menu or a grid.
    pub(in crate::game) fn transfer_recipe_id(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        recipe: &str,
        max: bool,
    ) {
        self.transfer_viewer_recipe_id(lp, recipe, max);
    }

    /// The vanilla book the open screen has, if any.
    pub fn active_book(&self, lp: &crate::game::ClientTurn) -> Option<BookType> {
        if self.client.screen != Screen::Inventory || lp.common.pl.station.is_some() {
            return None;
        }
        // Explicitly assigned mod panels use their own identity and flags.
        if self.mount_active() || self.native_screen_height(lp).is_some() {
            return None;
        }
        match self.common.container_kind(&lp.common) {
            // The inventory's grid, or a crafting table's (`CraftingScreen`); a server's
            // other menus have no crafting book.
            None if lp.common.pl.container.is_none()
                && self.client.remote.as_ref().is_none_or(|r| {
                    (r.menu.as_ref()).is_none_or(|(_, menu)| menu == "minecraft:crafting")
                }) =>
            {
                Some(BookType::Crafting)
            }
            Some(BlockEntity::Furnace(f)) => Some(match f.kind {
                FurnaceKind::Furnace => BookType::Furnace,
                FurnaceKind::BlastFurnace => BookType::BlastFurnace,
                FurnaceKind::Smoker => BookType::Smoker,
            }),
            _ => None,
        }
    }
    pub(in crate::game) fn book_open(&self, book: BookType) -> bool {
        self.common.level.recipe_book.open[book.index()]
    }
    pub(in crate::game) fn book_filtering(&self, book: BookType) -> bool {
        self.common.level.recipe_book.filtering[book.index()]
    }
    /// How far the open book pushes the menu to the right
    /// (`RecipeBookComponent.updateScreenPosition`).
    pub(in crate::game::client_side) fn recipe_book_shift(
        &self,
        lp: &crate::game::ClientTurn,
        width: f32,
    ) -> f32 {
        if self.mod_book_open(lp) {
            return self.mod_book_shift(lp, width);
        }
        match self.active_book(lp) {
            Some(book) if self.book_open(book) && width >= NARROW => 77.0,
            _ => 0.0,
        }
    }
    /// `AbstractRecipeBookScreen.isHovering` is false while the book is
    /// visible in a window narrower than `NARROW`: the book covers the menu,
    /// so no slot is hovered or clicked.
    pub(in crate::game::client_side) fn book_covers_menu(
        &self,
        lp: &crate::game::ClientTurn,
        width: f32,
    ) -> bool {
        (self.mod_book_open(lp) && self.mod_book_overlay(lp, width))
            || (width < NARROW && self.active_book(lp).is_some_and(|b| self.book_open(b)))
    }
    /// Whether typed keys go to the search box.
    pub fn recipe_search_focused(&self, lp: &crate::game::ClientTurn) -> bool {
        (self.mod_book_open(lp) || self.active_book(lp).is_some_and(|b| self.book_open(b)))
            && self
                .client
                .recipe_ui
                .0
                .search
                .as_ref()
                .is_some_and(|s| s.focused)
    }
    /// `keyChat` focuses the search box.
    pub fn recipe_focus_search(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        if (self.mod_book_open(lp) || self.active_book(lp).is_some_and(|b| self.book_open(b)))
            && let Some(s) = self.client.recipe_ui.0.search.as_mut()
        {
            s.focused = true;
            s.reset_blink();
            return true;
        }
        false
    }
    /// Text typed (or one backspace) into the search box.
    pub(in crate::game::client_side) fn recipe_text(
        &mut self,
        text: Option<&str>,
        backspace: bool,
    ) {
        let Some(search) = self.client.recipe_ui.0.search.as_mut() else {
            return;
        };
        if backspace {
            search.delete_chars(-1);
        } else if let Some(text) = text {
            search.insert_text(text);
        }
    }
    /// Ctrl+A/C/V/X in the search box.
    pub(in crate::game::client_side) fn recipe_shortcut(
        &mut self,
        shortcut: sunrise_client::clipboard::EditShortcut,
    ) {
        if let Some(search) = self.client.recipe_ui.0.search.as_mut() {
            search.shortcut(shortcut, &mut self.client.clipboard.0);
        }
    }
    /// A key press while the search box has focus.
    pub(in crate::game::client_side) fn recipe_key(
        &mut self,
        key: winit::keyboard::KeyCode,
        shortcut: Option<sunrise_client::clipboard::EditShortcut>,
    ) -> bool {
        if let Some(shortcut) = shortcut {
            self.recipe_shortcut(shortcut);
            return true;
        }
        let (ctrl, shift) = (self.has_control_down(), self.has_shift_down());
        let Some(search) = self.client.recipe_ui.0.search.as_mut() else {
            return false;
        };
        let handled = search.key(key, ctrl, shift);
        search.reset_blink();
        handled
    }

    /// `RecipeToast.addOrUpdate` for each display of the recipes just
    /// unlocked: its crafting station and result join the toast still
    /// queued or shown, or a new one.
    pub(in crate::game) fn recipe_toast(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        recipes: &[String],
    ) {
        if recipes.is_empty() || self.common.adv.quiet {
            return;
        }
        self.ensure_book();
        let index = self.display_index();
        let book = self.client.recipe_ui.0.book.as_ref();
        // SmithingTrimDemoSlotDisplay draws from a random of its own.
        let mut random = random_source::entity();
        let mut items = Vec::new();
        for id in recipes {
            let Some(station) = index.toast_station(id) else {
                continue;
            };
            for display in index.display_ids(id) {
                // The book's displays carry their resolved results; the
                // other recipe types name theirs, and trims are demos.
                let result = book
                    .and_then(|b| {
                        b.entry_of_display(display)
                            .map(|i| b.entries[i].result.clone())
                    })
                    .or_else(|| index.result(id).map(|r| ItemStack::new(r, 1)))
                    .or_else(|| {
                        self.stations().recipes.trim_demo(
                            &self.stations().enchantments,
                            id,
                            &mut |n| {
                                sunrise_core::random::RandomSource::next_int_bound(
                                    &mut random,
                                    n as i32,
                                )
                                .unwrap_or(0) as usize
                            },
                        )
                    });
                if let Some(result) = result {
                    items.push((station.to_owned(), result));
                }
            }
        }
        if items.is_empty() {
            return;
        }
        match self.client.toast_manager.find_mut(|entry| match entry {
            super::toast_manager::Toast::Advancement(t) if t.is_recipe() => Some(t),
            _ => None,
        }) {
            Some(toast) => toast.add_recipes(items),
            None => self.add_advancement_toast(
                lp,
                crate::game::client_side::advancement_toast::Toast::recipe(items),
            ),
        }
    }

    // ---- recipes and what can be crafted ----

    /// The grid size of the open crafting menu.
    pub(in crate::game) fn book_grid(&self, lp: &crate::game::ClientTurn) -> (usize, usize) {
        (lp.common.pl.craft_size, lp.common.pl.craft_size)
    }
    /// The items the book counts (`RecipeBookComponent.updateStackedContents`):
    /// the inventory and the menu's crafting slots, as the menu engine counts them.
    pub(in crate::game) fn book_available(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        _book: BookType,
    ) -> Stacked {
        if self.client.remote.is_some() {
            // A server's menu: the slots it last sent, counted the same way.
            use sunrise_sim::menu::{Env, Kind, Menu};
            let table = lp.common.pl.craft_size == 3;
            let grid: Vec<_> = (0..lp.common.pl.craft_size * lp.common.pl.craft_size)
                .map(|k| self.slot_mut(lp, 100 + k).clone())
                .collect();
            let mut menu = Menu::new(if table {
                Kind::Crafting
            } else {
                Kind::Inventory
            });
            let at = crate::game::client_side::ClientAtRef {
                g: &*self,
                lp: &*lp,
            };
            let env = Env {
                crafting_remainder: Some(&at),
                player: None,
                player_entity_id: None,
                loop_context: &self.common.loop_context,
                items: self.items(),
                recipes: self.recipes(),
                brewing: &self.stations().brewing,
                banners: &self.stations().banners,
                station_recipes: self.station_recipes(),
                enchantments: &self.stations().enchantments,
                names: &self.common.pack.names,
                trade: None,
                maps: None,
                limited_crafting: self.limited_crafting(),
                can_equip: None,
                known_recipes: Some(&self.common.level.recipe_book),
                slot_rules: Some(&at),
                stacked: None,
            };
            for i in 0..36 {
                menu.set_player_item(i, lp.common.pl.inventory[i].clone());
            }
            for (k, stack) in grid.into_iter().enumerate() {
                menu.set_slot(&env, 1 + k, stack);
            }
            return menu.stacked_contents(&env);
        }
        let mut out = Stacked::default();
        let stock = &mut out;
        self.menu_session(lp, |menu, env, _| {
            *stock = menu.stacked_contents(env);
            Some(false)
        });
        out
    }
    /// Every entry of the book, in its order (`native_recipes`).
    #[cfg(test)]
    pub(in crate::game::client_side) fn recipe_book_entries(&mut self) -> Vec<Entry> {
        self.ensure_book();
        self.client
            .recipe_ui
            .0
            .book
            .as_ref()
            .map_or_else(Vec::new, |b| b.entries.clone())
    }
    /// The display ids the player's book holds, and a number that changes
    /// whenever they do (`known_recipes`).
    pub(in crate::game::client_side) fn recipe_book_displays(&mut self) -> (u64, Vec<i32>) {
        (
            self.client.recipe_ui.0.client_version,
            self.client.recipe_ui.0.client.displays(),
        )
    }
    /// The book's model is made again from `Game::recipes` when next needed:
    /// the server's recipes arrived, or a new session began.
    pub(in crate::game) fn forget_book(&mut self, lp: &mut crate::game::ClientTurn) {
        self.client.recipe_ui.0.book = None;
        self.client.recipe_ui.0.custom = mod_screen::ModRecipeUi::default();
        self.common.recipe_tables.books = None;
        self.client_invalidate_mod_book_placement_catalogues(lp);
    }
    /// Clear the client's packet-owned recipe book and cached displays on disconnect.
    pub(in crate::game::client_side) fn reset_client_recipe_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.forget_book(lp);
        let ui = &mut self.client.recipe_ui.0;
        ui.client.clear();
        ui.client_version += 1;
        ui.book_changed_pending = false;
        ui.server_entries.clear();
        ui.last_clicked = None;
    }
    /// Fires `native_recipe_book_changed` once the player exists, coalescing pre-spawn updates.
    pub(in crate::game::client_side) fn recipe_book_changed_now(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        if lp.common.pl.player.is_some()
            && std::mem::take(&mut self.client.recipe_ui.0.book_changed_pending)
            && mod_api::__private::enabled_listened(mod_api::HookId::RecipeBookChanged)
        {
            self.native_recipe_book_changed(lp);
        }
    }
    /// Resolves server recipe-display names from the connection's registries; a
    /// tag's items are the ones the client knows for it (the server's tags are
    /// not read).
    fn with_packet_names<R>(
        &self,
        f: impl FnOnce(&sunrise_sim::recipe_book::PacketNames<'_>) -> R,
    ) -> Option<R> {
        let r = self.client.remote.as_ref()?;
        let items = self.items();
        use sunrise_protocol::{item::Names, registry::SyncedNames};
        let names = SyncedNames {
            builtin: &r.builtin,
            dynamic: &r.registries,
        };
        let name_of = |registry: &str, id: i32| names.name(registry, id);
        let item = |id: i32| name_of("minecraft:item", id);
        let category = |id: i32| {
            name_of("minecraft:recipe_book_category", id).or_else(|| {
                sunrise_sim::recipe_book::Category::from_id(id).map(|c| c.name().to_owned())
            })
        };
        let tag = |name: &str| items.item_tag_order.get(name).cloned().unwrap_or_default();
        Some(f(&sunrise_sim::recipe_book::PacketNames {
            item: &item,
            category: &category,
            component: &|id| name_of("minecraft:data_component_type", id),
            tag: &tag,
        }))
    }
    /// Puts a server's entries over `book` (`Book::use_server_entries`).
    pub(in crate::game) fn server_entries_over<'a>(
        &self,
        book: &mut Book,
        entries: impl IntoIterator<Item = &'a sunrise_protocol::packets::recipes::RecipeBookEntry>,
    ) {
        self.with_packet_names(|names| book.use_server_entries(entries, names));
    }
    pub(in crate::game) fn ensure_book(&mut self) {
        if self.client.recipe_ui.0.book.is_none() {
            let mut book = Book::build(self.recipes(), self.items());
            book.set_display_ids(self.display_index());
            // A server numbers and describes its recipes itself.
            self.server_entries_over(&mut book, self.client.recipe_ui.0.server_entries.values());
            self.client.recipe_ui.0.book = Some(book);
        }
        self.ensure_recipe_search();
    }
    pub fn ensure_recipe_search(&mut self) {
        if self.client.recipe_ui.0.search.is_none() {
            let mut search = EditBox::new(0.0, 0.0, 81.0, 14.0);
            search.message = super::screen_info::tr("itemGroup.search", &[]);
            search.max_length = 50;
            search.focused = false;
            search.text_color = u32::MAX;
            self.client.recipe_ui.0.search = Some(search);
        }
    }
    /// Rebuilds the tab and button lists when anything they depend on changed.
    pub(in crate::game) fn refresh_book_view(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
    ) {
        self.ensure_book();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for s in lp.common.pl.inventory.iter().flatten() {
            (&s.item, s.count, s.damage).hash(&mut h);
        }
        for slot in [
            100usize, 101, 102, 103, 104, 105, 106, 107, 108, 300, 301, 302,
        ] {
            let stack =
                if slot < 109 && self.active_book(lp) == Some(BookType::Crafting) || slot >= 300 {
                    self.slot_mut(lp, slot).clone()
                } else {
                    None
                };
            stack.map(|s| (s.item, s.count)).hash(&mut h);
        }
        lp.common.pl.craft_size.hash(&mut h);
        self.client.recipe_ui.0.client_version.hash(&mut h);
        self.book_filtering(book_type).hash(&mut h);
        self.client
            .recipe_ui
            .0
            .tab
            .map(|t| format!("{t:?}"))
            .hash(&mut h);
        self.client
            .recipe_ui
            .0
            .search
            .as_ref()
            .map(|s| s.value.clone())
            .hash(&mut h);
        book_type.index().hash(&mut h);
        let key = h.finish();
        if key == self.client.recipe_ui.0.view_key && !self.client.recipe_ui.0.view.tabs.is_empty()
        {
            return;
        }
        let ui = std::mem::take(&mut self.client.recipe_ui.0);
        let view = self.build_view(lp, &ui, book_type);
        self.client.recipe_ui.0 = ui;
        self.client.recipe_ui.0.view = view;
        self.client.recipe_ui.0.view_key = key;
        let pages = self.client.recipe_ui.0.view.buttons.len().div_ceil(20);
        if self.client.recipe_ui.0.page >= pages.max(1) {
            self.client.recipe_ui.0.page = 0;
        }
        self.start_new_recipe_animations(lp, book_type);
    }
    /// `RecipeBookTabButton.startAnimation` and `RecipeButton.init`: tabs
    /// holding a recipe still to be displayed squeeze, and the buttons of the
    /// shown page squeeze once and clear their recipes' highlight.
    pub(in crate::game) fn start_new_recipe_animations(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
    ) {
        if self.common.level.recipe_book.to_be_displayed.is_empty() {
            return;
        }
        let Some(book) = self.client.recipe_ui.0.book.take() else {
            return;
        };
        let filtering = self.book_filtering(book_type);
        let (gw, gh) = self.book_grid(lp);
        let available = self.book_available(lp, book_type);
        let shown = |e: &Entry| {
            (book_type != BookType::Crafting || e.fits(gw, gh))
                && (!filtering || book.can_craft(e, &available))
        };
        let new = |level: &Self, e: &Entry| level.level.recipe_book.to_be_displayed.contains(&e.id);
        let mut tabs = Vec::new();
        for tab in self.client.recipe_ui.0.view.tabs.clone() {
            if tab == Tab::Search {
                continue;
            }
            let hit = self
                .client
                .recipe_ui
                .0
                .client
                .collections(&book, book_type, tab)
                .iter()
                .flat_map(|c| c.entries.iter())
                .any(|&i| shown(&book.entries[i]) && new(self, &book.entries[i]));
            if hit {
                tabs.push((tab, 15.0));
            }
        }
        self.client.recipe_ui.0.tab_anim = tabs;
        let first = self.client.recipe_ui.0.page * 20;
        let mut buttons = Vec::new();
        let mut cleared = Vec::new();
        for (n, button) in self
            .client
            .recipe_ui
            .0
            .view
            .buttons
            .iter()
            .skip(first)
            .take(20)
            .enumerate()
        {
            let ids: Vec<&String> = button
                .entries
                .iter()
                .map(|e| &book.entries[e.0].id)
                .filter(|id| self.common.level.recipe_book.to_be_displayed.contains(*id))
                .collect();
            if !ids.is_empty() {
                buttons.push((first + n, 15.0));
                cleared.extend(ids.into_iter().cloned());
            }
        }
        self.common
            .level
            .recipe_book
            .to_be_displayed
            .retain(|id| !cleared.contains(id));
        self.client.recipe_ui.0.button_anim = buttons;
        self.client.recipe_ui.0.book = Some(book);
    }
    pub(in crate::game) fn build_view(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ui: &RecipeUi,
        book_type: BookType,
    ) -> View {
        let Some(book) = ui.book.as_ref() else {
            return View::default();
        };
        let available = self.book_available(lp, book_type);
        let (gw, gh) = self.book_grid(lp);
        let selected = |e: &Entry| match book_type {
            BookType::Crafting => e.fits(gw, gh),
            _ => true,
        };
        let craftable = |e: &Entry| selected(e) && book.can_craft(e, &available);
        let filtering = self.book_filtering(book_type);
        let mut tabs = Vec::new();
        for tab in book_type.tabs() {
            let visible = tab == Tab::Search
                || ui
                    .client
                    .collections(book, book_type, tab)
                    .iter()
                    .any(|c| c.entries.iter().any(|&i| selected(&book.entries[i])));
            if visible {
                tabs.push(tab);
            }
        }
        let tab = ui.tab.filter(|t| tabs.contains(t)).unwrap_or(Tab::Search);
        let query = ui
            .search
            .as_ref()
            .map(|s| s.value.clone())
            .unwrap_or_default();
        let collections: Vec<Collection> = ui.client.collections(book, book_type, tab);
        let mut buttons = Vec::new();
        for c in collections {
            if !c.entries.iter().any(|&i| selected(&book.entries[i])) {
                continue;
            }
            if !query.is_empty()
                && !book.collection_matches(&c.entries, &query, &|stack| {
                    let mut lines = sunrise_client::item_tooltip::lines(
                        stack,
                        self.items().get(&stack.item),
                        &crate::game::native_hooks::HookedAttributeTooltips::new(lp, self, None),
                        sunrise_client::item_tooltip::TooltipHolders::Definitions(
                            self.item_enchantments(),
                        ),
                        false,
                        &|k| self.common.pack.names.display_get(k),
                        &|attribute| self.attribute_style(lp, attribute, false),
                    );
                    // The resolved name (a mod item's Part included) is the name line.
                    if let Some(first) = lines.first_mut() {
                        *first = self.common.stack_hover_name_text(stack).plain();
                    }
                    lines
                })
            {
                continue;
            }
            let entries: Vec<(usize, bool)> = c
                .entries
                .iter()
                .filter(|&&i| selected(&book.entries[i]))
                .map(|&i| (i, craftable(&book.entries[i])))
                .collect();
            if filtering && !entries.iter().any(|e| e.1) {
                continue;
            }
            let entries = if filtering {
                entries.into_iter().filter(|e| e.1).collect()
            } else {
                entries
            };
            buttons.push(Button { entries });
        }
        View { tabs, buttons }
    }

    // ---- geometry ----

    /// Move the vanilla recipe book origin with the window when mods reserve room.
    pub fn book_origin(&self, lp: &crate::game::ClientTurn, batch: &HudBatch) -> (f32, f32) {
        self.book_origin_in(lp, batch.size())
    }

    #[inline(always)]
    pub fn book_origin_in(&self, lp: &crate::game::ClientTurn, gui: (f32, f32)) -> (f32, f32) {
        let (x, y) = self.book_origin_in_place_in(lp, gui);
        (x + self.screen_room_offset_in(lp, gui), y)
    }
    /// The visible left edge, including the selected tab, of the book beside
    /// the window before room moves it; none while no book is open or it covers the
    /// window of a narrow screen.
    pub fn open_book_left(&self, lp: &crate::game::ClientTurn, batch: &HudBatch) -> Option<f32> {
        self.open_book_left_in(lp, batch.size())
    }

    #[inline(always)]
    pub fn open_book_left_in(&self, lp: &crate::game::ClientTurn, gui: (f32, f32)) -> Option<f32> {
        if !self.mod_book_open(lp) {
            self.active_book(lp).filter(|b| self.book_open(*b))?;
        }
        (!self.book_covers_menu(lp, gui.0)).then(|| self.book_origin_in_place_in(lp, gui).0 - 32.0)
    }
    /// `book_origin` before the mods' room moves it.
    #[allow(dead_code)]
    pub(in crate::game) fn book_origin_in_place(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> (f32, f32) {
        self.book_origin_in_place_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn book_origin_in_place_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> (f32, f32) {
        let narrow = if self.native_screen_book(lp).is_some() {
            self.mod_book_overlay(lp, gui.0)
        } else {
            gui.0 < NARROW
        };
        let offset = if narrow { 0.0 } else { 86.0 };
        (
            ((gui.0 - WIDTH) / 2.0).floor() - offset,
            ((gui.1 - HEIGHT) / 2.0).floor(),
        )
    }
    /// The open book's panel, `[x, y, width, height]` in GUI pixels; none
    /// while the screen has no book or it is closed.
    #[allow(dead_code)]
    pub(in crate::game::client_side) fn recipe_book_rect(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<[f32; 4]> {
        self.recipe_book_rect_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn recipe_book_rect_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> Option<[f32; 4]> {
        if !self.mod_book_open(lp) {
            self.active_book(lp).filter(|b| self.book_open(*b))?;
        }
        let (x, y) = self.book_origin_in(lp, gui);
        Some([x, y, WIDTH, HEIGHT])
    }
    /// The green book button's top-left corner.
    pub(in crate::game) fn book_button_pos(
        &self,
        lp: &crate::game::ClientTurn,
        book: BookType,
        ox: f32,
        batch: &HudBatch,
    ) -> (f32, f32) {
        self.book_button_pos_in(lp, book, ox, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn book_button_pos_in(
        &self,
        lp: &crate::game::ClientTurn,
        book: BookType,
        ox: f32,
        gui: (f32, f32),
    ) -> (f32, f32) {
        let mid = (gui.1 / 2.0).floor();
        match book {
            BookType::Crafting if lp.common.pl.craft_size == 2 => (ox + 104.0, mid - 22.0),
            BookType::Crafting => (ox + 5.0, mid - 49.0),
            _ => (ox + 20.0, mid - 49.0),
        }
    }
    pub fn tab_pos(&self, xo: f32, yo: f32, index: usize) -> (f32, f32) {
        (xo - 30.0, yo + 3.0 + 27.0 * index as f32)
    }
    pub fn button_pos(xo: f32, yo: f32, i: usize) -> (f32, f32) {
        (
            xo + 11.0 + 25.0 * (i % 5) as f32,
            yo + 31.0 + 25.0 * (i / 5) as f32,
        )
    }
    /// `RecipeBookComponent.slotSelectTime`.
    pub(in crate::game) fn swap_index(&self) -> usize {
        (self.client.recipe_ui.0.time / SWAP_TICKS).floor() as usize
    }
    #[allow(dead_code)]
    pub(in crate::game) fn batch_for_size(&self) -> Option<HudBatch> {
        self.recipe_book_frame()
            .map(|frame| HudBatch::for_frame(&frame))
    }

    #[inline(always)]
    pub(in crate::game) fn recipe_book_frame(&self) -> Option<sunrise_client::window::GuiFrame> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(size) = self.client.recipe_ui.0.test_viewport {
            return Some(self.gui_frame_for(size));
        }
        self.renderer_gui_frame()
    }

    // ---- clicks ----

    /// Directly activate a recipe book widget by its bound native action without
    /// coordinate re-hit-testing. `physical` is true only for live pointer presses so
    /// programmatic `press(id)` never retargets an in-flight search selection drag and addresses
    /// its target directly, while physical clicks preserve vanilla `RecipeBookPage.mouseClicked`
    /// overlay precedence.
    pub(in crate::game) fn recipe_book_press_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
        right: bool,
        mapped_cursor: (f32, f32),
        original_rect: [f32; 4],
        physical: bool,
    ) -> bool {
        if self.native_screen_shown(lp) {
            return self.mod_book_press_child(
                lp,
                action,
                right,
                mapped_cursor,
                original_rect,
                physical,
            );
        }
        let Some(book_type) = self.active_book(lp) else {
            return false;
        };
        let Some(frame) = self.recipe_book_frame() else {
            return false;
        };
        let gui = frame.size();
        self.ensure_book();
        self.apply_recipe_book_action(
            lp,
            book_type,
            gui,
            action,
            RecipeBookClick {
                right,
                cursor: mapped_cursor,
                rect: original_rect,
                physical,
            },
        )
    }

    fn consume_recipe_book_overlay(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
        gui: (f32, f32),
        overlay_idx: Option<usize>,
        right: bool,
    ) -> bool {
        let Some(overlay) = self.client.recipe_ui.0.overlay.take() else {
            return false;
        };
        if !right
            && let Some(idx) = overlay_idx
            && let Some(&(entry, _)) = overlay.entries.get(idx)
        {
            let shift = self.shift_down();
            if self.try_place(lp, entry, shift) {
                self.remember_click(entry);
                self.close_narrow_book_in(lp, book_type, gui);
            }
            return true;
        }
        false
    }

    fn apply_recipe_book_action(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
        gui: (f32, f32),
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
        click: RecipeBookClick,
    ) -> bool {
        use crate::game::client_side::screen_widgets::RecipeBookAction;
        let RecipeBookClick {
            right,
            cursor: mapped_cursor,
            rect: original_rect,
            physical,
        } = click;
        let capture_drag = physical && !right;
        // Vanilla `RecipeBookPage.mouseClicked`: while the alternatives overlay is open, a real
        // pointer click goes to the overlay first and consumes the click even when it misses the
        // overlay entries (dismissing the overlay instead of activating an underlying book widget).
        if physical
            && self.book_open(book_type)
            && !self.common.spectator(&lp.common)
            && self.client.recipe_ui.0.overlay.is_some()
        {
            let idx = match action {
                RecipeBookAction::OverlayRecipe(idx) => Some(idx),
                _ => None,
            };
            let _ = self.consume_recipe_book_overlay(lp, book_type, gui, idx, right);
            return true;
        }
        if matches!(action, RecipeBookAction::Toggle) {
            if right {
                return false;
            }
            let open = !self.book_open(book_type);
            self.common.level.recipe_book.open[book_type.index()] = open;
            // The open book moves the menu beside it: the build follows now,
            // so this click's hit tests use the new place.
            self.build_screen(lp);
            self.send_book_settings(lp, book_type);
            if !open {
                self.client.recipe_ui.0.overlay = None;
            }
            self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
            return true;
        }
        if !self.book_open(book_type) || self.common.spectator(&lp.common) {
            return false;
        }
        self.refresh_book_view(lp, book_type);
        let (xo, yo) = self.book_origin_in(lp, gui);
        if right && !matches!(action, RecipeBookAction::Slot(_)) {
            return false;
        }
        match action {
            RecipeBookAction::Toggle
            | RecipeBookAction::CategoryPageForward
            | RecipeBookAction::CategoryPageBackward => false,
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
                        let char_idx = search.index_at(&self.client.gui.atlas, mapped_cursor.0);
                        search.set_cursor(char_idx, false);
                    }
                    return true;
                }
                false
            }
            RecipeBookAction::Filter => {
                let filtering = !self.book_filtering(book_type);
                self.common.level.recipe_book.filtering[book_type.index()] = filtering;
                self.send_book_settings(lp, book_type);
                self.client.recipe_ui.0.page = 0;
                self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                true
            }
            RecipeBookAction::PageForward => {
                let pages = self.client.recipe_ui.0.view.buttons.len().div_ceil(20);
                if pages > 1 && self.client.recipe_ui.0.page + 1 < pages {
                    self.client.recipe_ui.0.page += 1;
                    self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                    true
                } else {
                    false
                }
            }
            RecipeBookAction::PageBackward => {
                let pages = self.client.recipe_ui.0.view.buttons.len().div_ceil(20);
                if pages > 1 && self.client.recipe_ui.0.page > 0 {
                    self.client.recipe_ui.0.page -= 1;
                    self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                    true
                } else {
                    false
                }
            }
            RecipeBookAction::Tab(tab_idx) => {
                let Some(tab) = self.client.recipe_ui.0.view.tabs.get(tab_idx).copied() else {
                    return false;
                };
                if self.client.recipe_ui.0.tab.unwrap_or(Tab::Search) != tab {
                    self.client.recipe_ui.0.tab = Some(tab);
                    self.client.recipe_ui.0.page = 0;
                }
                self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
                true
            }
            RecipeBookAction::Slot(slot_idx) => {
                let first = self.client.recipe_ui.0.page * 20;
                let Some(button) = self
                    .client
                    .recipe_ui
                    .0
                    .view
                    .buttons
                    .get(first + slot_idx)
                    .cloned()
                else {
                    return false;
                };
                if right {
                    if button.entries.len() > 1 {
                        let (x, y) = Self::button_pos(xo, yo, slot_idx);
                        self.open_overlay(&button, x, y, xo, yo);
                    }
                } else {
                    let step = self.swap_index();
                    let (entry, _) = button.entries[step % button.entries.len()];
                    let shift = self.shift_down();
                    if self.try_place(lp, entry, shift) {
                        self.remember_click(entry);
                        self.close_narrow_book_in(lp, book_type, gui);
                    }
                }
                true
            }
            RecipeBookAction::OverlayRecipe(overlay_idx) => {
                self.consume_recipe_book_overlay(lp, book_type, gui, Some(overlay_idx), right)
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn recipe_book_overlay_open(&self) -> bool {
        self.client.recipe_ui.0.overlay.is_some()
    }

    pub(in crate::game) fn recipe_book_drag_child(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
        mapped_cursor: (f32, f32),
    ) -> bool {
        if !matches!(
            action,
            crate::game::client_side::screen_widgets::RecipeBookAction::Search
        ) || !self.client.recipe_ui.0.search_drag
            || !(self.mod_book_open(lp) || self.active_book(lp).is_some_and(|b| self.book_open(b)))
        {
            return false;
        }
        if let Some(search) = self.client.recipe_ui.0.search.as_mut()
            && search.focused
        {
            search.drag_to(&self.client.gui.atlas, mapped_cursor.0);
            return true;
        }
        false
    }

    pub(in crate::game) fn recipe_book_release_child(
        &mut self,
        action: crate::game::client_side::screen_widgets::RecipeBookAction,
    ) -> bool {
        matches!(
            action,
            crate::game::client_side::screen_widgets::RecipeBookAction::Search
        ) && std::mem::take(&mut self.client.recipe_ui.0.search_drag)
    }

    /// used it.
    pub(in crate::game::client_side) fn recipe_book_click(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        right: bool,
    ) -> bool {
        use crate::game::client_side::screen_widgets::RecipeBookAction;
        if self.native_screen_shown(lp) {
            return self.mod_book_click(lp, right);
        }
        let Some(book_type) = self.active_book(lp) else {
            return false;
        };
        let Some(frame) = self.recipe_book_frame() else {
            return false;
        };
        let gui = frame.size();
        self.ensure_book();
        let cursor = self.client.cursor;
        let (ox, _) = self.inventory_origin_in(lp, gui);
        // Clicking a crafting slot drops the ghost recipe (`slotClicked`).
        if let Some(slot) = self.slot_at_in(lp, gui, cursor.0, cursor.1)
            && self.is_book_slot(book_type, slot)
        {
            self.client.recipe_ui.0.ghost.clear();
        }
        let physical_click = |rect| RecipeBookClick {
            right,
            cursor,
            rect,
            physical: true,
        };
        let (bx, by) = self.book_button_pos_in(lp, book_type, ox, gui);
        if inside(cursor, bx, by, 20.0, 18.0) {
            return self.apply_recipe_book_action(
                lp,
                book_type,
                gui,
                RecipeBookAction::Toggle,
                physical_click([bx, by, 20.0, 18.0]),
            );
        }
        if !self.book_open(book_type) {
            return false;
        }
        // AbstractRecipeBookScreen.mouseClicked: in a narrow window the visible
        // book takes every click, even one it does not use itself.
        let narrow = gui.0 < NARROW;
        if self.common.spectator(&lp.common) {
            return narrow;
        }
        self.refresh_book_view(lp, book_type);
        let (xo, yo) = self.book_origin_in(lp, gui);
        // The alternatives overlay captures the click first.
        if let Some(overlay) = &self.client.recipe_ui.0.overlay {
            let maxrow = if overlay.entries.len() <= 16 { 4 } else { 5 };
            let hit = (!right)
                .then(|| {
                    (0..overlay.entries.len()).find(|&n| {
                        let x = overlay.x + 4.0 + 25.0 * (n % maxrow) as f32;
                        let y = overlay.y + 5.0 + 25.0 * (n / maxrow) as f32;
                        inside(cursor, x, y, 24.0, 24.0)
                    })
                })
                .flatten();
            let _ = self.consume_recipe_book_overlay(lp, book_type, gui, hit, right);
            return true;
        }
        let pages = self.client.recipe_ui.0.view.buttons.len().div_ceil(20);
        // Page arrows.
        if pages > 1 {
            if self.client.recipe_ui.0.page + 1 < pages
                && inside(cursor, xo + 93.0, yo + 137.0, 12.0, 17.0)
            {
                return self.apply_recipe_book_action(
                    lp,
                    book_type,
                    gui,
                    RecipeBookAction::PageForward,
                    physical_click([xo + 93.0, yo + 137.0, 12.0, 17.0]),
                );
            }
            if self.client.recipe_ui.0.page > 0 && inside(cursor, xo + 38.0, yo + 137.0, 12.0, 17.0)
            {
                return self.apply_recipe_book_action(
                    lp,
                    book_type,
                    gui,
                    RecipeBookAction::PageBackward,
                    physical_click([xo + 38.0, yo + 137.0, 12.0, 17.0]),
                );
            }
        }
        // Recipe buttons.
        let first = self.client.recipe_ui.0.page * 20;
        let visible_slots = self
            .client
            .recipe_ui
            .0
            .view
            .buttons
            .len()
            .saturating_sub(first)
            .min(20);
        for n in 0..visible_slots {
            let (x, y) = Self::button_pos(xo, yo, n);
            if inside(cursor, x, y, 25.0, 25.0) {
                return self.apply_recipe_book_action(
                    lp,
                    book_type,
                    gui,
                    RecipeBookAction::Slot(n),
                    physical_click([x, y, 25.0, 25.0]),
                );
            }
        }
        // Search box.
        if let Some(search) = self.client.recipe_ui.0.search.as_mut() {
            search.x = xo + 25.0;
            search.y = yo + 13.0;
            // RecipeBookComponent's magnifierIconPlacement: from the book's
            // left edge plus eight to the search box's own left edge.
            let magnifier = inside(cursor, xo + 8.0, yo + 13.0, search.x - xo, 14.0);
            let rect = [search.x, search.y, search.width, search.height];
            if magnifier || inside(cursor, rect[0], rect[1], rect[2], rect[3]) {
                return self.apply_recipe_book_action(
                    lp,
                    book_type,
                    gui,
                    RecipeBookAction::Search,
                    physical_click(rect),
                );
            }
            search.focused = false;
        }
        // The craftable filter.
        if inside(cursor, xo + 110.0, yo + 12.0, 26.0, 16.0) {
            return self.apply_recipe_book_action(
                lp,
                book_type,
                gui,
                RecipeBookAction::Filter,
                physical_click([xo + 110.0, yo + 12.0, 26.0, 16.0]),
            );
        }
        // Tabs.
        let tab_count = self.client.recipe_ui.0.view.tabs.len();
        for n in 0..tab_count {
            let (x, y) = self.tab_pos(xo, yo, n);
            if inside(cursor, x, y, 35.0, 27.0) {
                return self.apply_recipe_book_action(
                    lp,
                    book_type,
                    gui,
                    RecipeBookAction::Tab(n),
                    physical_click([x, y, 35.0, 27.0]),
                );
            }
        }
        narrow
    }
    /// `RecipeBookComponent.mouseClicked` after a placed recipe: it becomes
    /// `lastRecipe`.
    pub(in crate::game) fn remember_click(&mut self, entry: usize) {
        self.client.recipe_ui.0.last_clicked = self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|b| b.entries.get(entry))
            .map(|e| e.display_id);
    }
    /// `RecipeBookComponent.keyPressed`: Enter or Space (`isSelection`) places
    /// the recipe clicked last again, key repeats included, as many as fit
    /// with Shift. The focused search box takes the key first.
    pub(in crate::game::client_side) fn recipe_book_key(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: winit::keyboard::KeyCode,
    ) -> bool {
        use winit::keyboard::KeyCode;
        if !matches!(key, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space) {
            return false;
        }
        let Some(book_type) = self.active_book(lp) else {
            return false;
        };
        if !self.book_open(book_type)
            || self.common.spectator(&lp.common)
            || self.recipe_search_focused(lp)
        {
            return false;
        }
        let Some(display) = self.client.recipe_ui.0.last_clicked else {
            return false;
        };
        // The craft just taken changed what is craftable.
        self.refresh_book_view(lp, book_type);
        let Some(entry) = self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|b| b.entry_of_display(display))
        else {
            return false;
        };
        self.play_audio(lp, "minecraft:ui.button.click", None, 0.25, 1.0);
        let shift = self.shift_down();
        self.try_place(lp, entry, shift)
    }
    /// `RecipeBookComponent.mouseDragged`: while the search box is focused a
    /// drag moves its selection end to the pointer (`EditBox.onDrag`).
    pub(in crate::game::client_side) fn recipe_book_drag(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        if !self.client.recipe_ui.0.search_drag
            || !(self.mod_book_open(lp) || self.active_book(lp).is_some_and(|b| self.book_open(b)))
        {
            return false;
        }
        let x = self.client.cursor.0;
        if let Some(search) = self.client.recipe_ui.0.search.as_mut()
            && search.focused
        {
            search.drag_to(&self.client.gui.atlas, x);
            return true;
        }
        false
    }
    /// A mouse button let go: a drag no longer selects in the search box.
    pub(in crate::game::client_side) fn recipe_book_release(&mut self) -> bool {
        std::mem::take(&mut self.client.recipe_ui.0.search_drag)
    }
    /// `RecipeBookComponent.sendUpdateSettings`: the server owns the saved book.
    pub(in crate::game) fn send_book_settings(
        &self,
        lp: &crate::game::ClientTurn,
        book_type: BookType,
    ) {
        self.send(
            lp,
            sunrise_protocol::packets::play::Serverbound::RecipeBookChangeSettings(
                sunrise_protocol::packets::recipes::RecipeBookChangeSettings {
                    book_type: book_type.index() as i32,
                    open: self.book_open(book_type),
                    filtering: self.book_filtering(book_type),
                },
            ),
        );
    }
    pub(in crate::game::client_side) fn recipe_book_flags(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<(bool, bool)> {
        if self.native_screen_shown(lp) {
            return self.mod_book_flags(lp);
        }
        let book = self.active_book(lp)?;
        Some((self.book_open(book), self.book_filtering(book)))
    }
    /// How many displays the client's book holds.
    pub(in crate::game::client_side) fn recipe_book_known(&self) -> usize {
        self.client.recipe_ui.0.client.displays().len()
    }
    /// `RecipeBookComponent.isVisible`, `RecipeBookPage.hoveredButton`, and
    /// `RecipeButton.getCollection` / `getCurrentRecipe` for the typed client mod API.
    /// `None` when the open screen has no vanilla recipe book.
    pub(in crate::game) fn recipe_book(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<mod_api::RecipeBookView> {
        use sunrise_gameplay_common::game::api_values::TryIntoApi;
        let book_type = self.active_book(lp)?;
        if !self.book_open(book_type) || self.common.spectator(&lp.common) {
            return Some(mod_api::RecipeBookView::new(false, None));
        }
        let hovered = self.client.recipe_ui.0.drawn_hovered_entry.and_then(
            |(entry_index, craftable, alternatives)| {
                let entry = self
                    .client
                    .recipe_ui
                    .0
                    .book
                    .as_ref()?
                    .entries
                    .get(entry_index)?;
                let results = entry
                    .results()
                    .iter()
                    .filter_map(|stack| stack.try_into_api().ok())
                    .collect();
                Some(mod_api::RecipeEntry::new(
                    entry.id.clone(),
                    entry.display_id,
                    craftable,
                    alternatives,
                    results,
                ))
            },
        );
        Some(mod_api::RecipeBookView::new(true, hovered))
    }
    /// The recipe book's buttons keyboard/controller focus can reach: the book button,
    /// recipes, page arrows, the craftable filter and the tabs (GUI pixels;
    /// the search box registers itself as a field).
    pub(in crate::game::client_side) fn recipe_book_targets(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<sunrise_client::widgets::Target> {
        if self.native_screen_shown(lp) {
            return self.mod_book_targets(lp);
        }
        use sunrise_client::widgets::{Kind, Target};
        let (Some(book_type), Some(frame)) = (self.active_book(lp), self.recipe_book_frame())
        else {
            return Vec::new();
        };
        let button = |rect| Target {
            rect,
            kind: Kind::Button,
        };
        let (ox, _) = self.inventory_origin_in(lp, frame.size());
        let (bx, by) = self.book_button_pos_in(lp, book_type, ox, frame.size());
        let mut out = vec![button([bx, by, 20.0, 18.0])];
        if !self.book_open(book_type) || self.common.spectator(&lp.common) {
            return out;
        }
        let (xo, yo) = self.book_origin_in(lp, frame.size());
        if self.client.recipe_ui.0.overlay.is_none() {
            // The search box is painted by hand: a field, for the pad's keyboard.
            out.push(Target {
                rect: [xo + 25.0, yo + 13.0, 81.0, 14.0],
                kind: Kind::Field,
            });
        }
        if let Some(overlay) = &self.client.recipe_ui.0.overlay {
            // The alternatives overlay takes every click while open.
            let maxrow = if overlay.entries.len() <= 16 { 4 } else { 5 };
            return (0..overlay.entries.len())
                .map(|n| {
                    let x = overlay.x + 4.0 + 25.0 * (n % maxrow) as f32;
                    let y = overlay.y + 5.0 + 25.0 * (n / maxrow) as f32;
                    button([x, y, 24.0, 24.0])
                })
                .collect();
        }
        let first = self.client.recipe_ui.0.page * 20;
        let shown = self
            .client
            .recipe_ui
            .0
            .view
            .buttons
            .len()
            .saturating_sub(first)
            .min(20);
        out.extend((0..shown).map(|n| {
            let (x, y) = Self::button_pos(xo, yo, n);
            button([x, y, 25.0, 25.0])
        }));
        let pages = self.client.recipe_ui.0.view.buttons.len().div_ceil(20);
        if pages > 1 && self.client.recipe_ui.0.page + 1 < pages {
            out.push(button([xo + 93.0, yo + 137.0, 12.0, 17.0]));
        }
        if pages > 1 && self.client.recipe_ui.0.page > 0 {
            out.push(button([xo + 38.0, yo + 137.0, 12.0, 17.0]));
        }
        out.push(button([xo + 110.0, yo + 12.0, 26.0, 16.0]));
        let selected = self.client.recipe_ui.0.tab.unwrap_or(Tab::Search);
        for (n, tab) in self.client.recipe_ui.0.view.tabs.iter().enumerate() {
            let (x, y) = self.tab_pos(xo, yo, n);
            out.push(Target {
                rect: [x, y, 35.0, 27.0],
                kind: Kind::Tab(*tab == selected),
            });
        }
        out
    }
    pub(in crate::game) fn shift_down(&self) -> bool {
        self.has_shift_down()
    }
    /// The open screen's book for `hasClickedOutside`: (visible, selected tab
    /// hovered); None when the screen has no book.
    #[allow(dead_code)]
    pub(in crate::game::client_side) fn recipe_book_area(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
    ) -> Option<(bool, bool)> {
        self.recipe_book_area_in(lp, batch.size())
    }

    #[inline(always)]
    pub(in crate::game::client_side) fn recipe_book_area_in(
        &self,
        lp: &crate::game::ClientTurn,
        gui: (f32, f32),
    ) -> Option<(bool, bool)> {
        if self.native_screen_shown(lp) {
            return self.mod_book_area_in(lp, gui);
        }
        let book = self.active_book(lp)?;
        if !self.book_open(book) {
            return Some((false, false));
        }
        let (xo, yo) = self.book_origin_in(lp, gui);
        let tabs = &self.client.recipe_ui.0.view.tabs;
        let selected = self.client.recipe_ui.0.tab.unwrap_or(Tab::Search);
        let hovered = tabs.iter().position(|t| *t == selected).is_some_and(|n| {
            let (x, y) = self.tab_pos(xo, yo, n);
            inside(self.client.cursor, x, y, 35.0, 27.0)
        });
        Some((true, hovered))
    }
    /// The grid, result and furnace slots clicks on which end a ghost recipe.
    pub(in crate::game) fn is_book_slot(&self, book: BookType, slot: usize) -> bool {
        match book {
            BookType::Crafting => (100..109).contains(&slot) || slot == 200,
            _ => (300..303).contains(&slot),
        }
    }
    /// `OverlayRecipeComponent.init`.
    pub(in crate::game) fn open_overlay(
        &mut self,
        button: &Button,
        bx: f32,
        by: f32,
        xo: f32,
        yo: f32,
    ) {
        let mut entries: Vec<(usize, bool)> =
            button.entries.iter().copied().filter(|e| e.1).collect();
        entries.extend(button.entries.iter().copied().filter(|e| !e.1));
        let (x, y) =
            screen::overlay_origin(bx as i32, by as i32, entries.len(), xo as i32, yo as i32);
        let (x, y) = (x as f32, y as f32);
        self.client.recipe_ui.0.overlay = Some(Overlay { x, y, entries });
    }

    // ---- placing a recipe ----

    /// What the book's click handler does once a recipe was placed: a book
    /// that is not offset next to the menu (`!isOffsetNextToMainGUI`, a window
    /// narrower than `NARROW`) closes with `setVisible(false)`.
    #[allow(dead_code)]
    pub(in crate::game) fn close_narrow_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
        batch: &HudBatch,
    ) {
        self.close_narrow_book_in(lp, book_type, batch.size())
    }

    #[inline(always)]
    pub(in crate::game) fn close_narrow_book_in(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        book_type: BookType,
        gui: (f32, f32),
    ) {
        if gui.0 >= NARROW {
            return;
        }
        self.common.level.recipe_book.open[book_type.index()] = false;
        self.build_screen(lp);
        self.send_book_settings(lp, book_type);
        self.client.recipe_ui.0.overlay = None;
    }
    /// `RecipeBookComponent.keyPressed`: Escape closes the book, not the
    /// screen, while it covers a narrow menu; a wide window's Escape reaches
    /// the container.
    pub(in crate::game::client_side) fn recipe_book_escape(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) -> bool {
        let Some(book_type) = self.active_book(lp) else {
            return false;
        };
        let Some(frame) = self.recipe_book_frame() else {
            return false;
        };
        if !escape_closes_book(frame.size().0, self.book_open(book_type)) {
            return false;
        }
        self.close_narrow_book_in(lp, book_type, frame.size());
        true
    }
    /// `RecipeBookComponent.tryPlaceRecipe`: false when the click is refused.
    pub(in crate::game) fn try_place(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        entry_index: usize,
        use_max: bool,
    ) -> bool {
        let Some(book_type) = self.active_book(lp) else {
            return false;
        };
        if self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|b| b.entries.get(entry_index))
            .is_none()
        {
            return false;
        }
        self.client.recipe_ui.0.ghost.clear();
        self.place_book_recipe(lp, book_type, entry_index, use_max);
        true
    }
    /// Whether the open screen takes `native_place_recipe`: a crafting grid's
    /// book (the inventory's or a crafting table's), or a mod menu type's
    /// crafting grid.
    pub fn mod_recipe_screen(&self, lp: &crate::game::ClientTurn) -> bool {
        self.client.screen == Screen::Inventory
            && (self.active_book(lp) == Some(BookType::Crafting) || self.mod_crafting_open())
            && !self.common.spectator(&lp.common)
    }
    /// Whether the open menu is a mod menu type with a crafting grid.
    pub(in crate::game) fn mod_crafting_open(&self) -> bool {
        self.client
            .remote
            .as_ref()
            .and_then(|r| r.menu.as_ref())
            .and_then(|(_, menu)| sunrise_level::containers::mod_menu_type(menu))
            .is_some_and(|t| t.crafting.is_some())
    }
    /// `native_place_recipe`: the book's click on the recipe with this display
    /// id, refused as `handlePlaceRecipe` refuses it (no crafting screen,
    /// not in the player's book; an impossible one in `place_recipe`).
    pub(in crate::game::client_side) fn mod_place_recipe(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        display_id: i32,
        all: bool,
    ) {
        if !self.mod_recipe_screen(lp)
            || !self
                .client
                .recipe_ui
                .0
                .client
                .displays()
                .contains(&display_id)
        {
            return;
        }
        self.ensure_book();
        let Some(index) = self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|b| b.entries.iter().position(|e| e.display_id == display_id))
        else {
            return;
        };
        self.client.recipe_ui.0.ghost.clear();
        self.place_book_recipe(lp, BookType::Crafting, index, all);
    }
    /// Whether the open menu is a content mod's menu type.
    pub(in crate::game) fn mod_menu_open(&self) -> bool {
        self.remote_menu_type()
            .and_then(sunrise_level::containers::mod_menu_type)
            .is_some()
    }
    /// A viewer's transfer of a recipe by id (`transfer_recipe_id`): sent to the server, whose
    /// `menu_transfer` parts on a mod menu answer first, then its grid transfer. Only a server
    /// that takes viewer transfers is asked: elsewhere it shows as not into this menu.
    pub(in crate::game::client_side) fn transfer_viewer_recipe_id(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        recipe: &str,
        max: bool,
    ) {
        self.client.panel.transfer_warning = None;
        let open = self.client.screen == Screen::Inventory
            && !self.common.spectator(&lp.common)
            && (self.mod_menu_open() || self.mod_recipe_screen(lp));
        if !open
            || !self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.recipe_viewer.transfer)
        {
            self.show_transfer_result(lp, RecipeTransferResult::NotIntoMenu);
            return;
        }
        let mut request = ::sunrise_core::vanilla_bytes::Writer::new();
        request.varint(self.remote_menu_id());
        request.string(recipe);
        request.u8(u8::from(max));
        self.send(
            lp,
            sunrise_protocol::packets::play::Serverbound::CustomPayload(
                sunrise_protocol::packets::configuration::CustomPayload {
                    channel: sunrise_sim::lan::recipes::TRANSFER_CHANNEL.into(),
                    data: request.data,
                },
            ),
        );
    }
    /// The display ids of `recipe_id` that the server sent and this book
    /// numbers the same way (`Book::confirmed_ids`): the entries
    /// `transfer_viewer_recipe` finds. A server numbers the recipes it sent
    /// itself, so the display index's ids are not evidence of its own.
    pub(in crate::game::client_side) fn viewer_book_ids(
        &mut self,
        recipe_id: &str,
    ) -> std::sync::Arc<[i32]> {
        self.ensure_book();
        self.client
            .recipe_ui
            .0
            .book
            .as_ref()
            .map_or_else(Default::default, |book| book.confirmed_ids(recipe_id))
    }
    /// A viewer's transfer of one set of ingredients.
    pub fn transfer_viewer_recipe(&mut self, lp: &mut crate::game::ClientTurn, display_id: i32) {
        self.client.panel.transfer_warning = None;
        if !self.mod_recipe_screen(lp)
            || (lp.common.pl.creative && lp.common.pl.craft_size != 3 && !self.mod_crafting_open())
        {
            self.show_transfer_result(lp, RecipeTransferResult::NotIntoMenu);
            return;
        }
        if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| !r.recipe_viewer.transfer)
        {
            // Older Sunrise and vanilla servers still accept book clicks.
            if self.recipe_place(lp, display_id, false).is_err() {
                self.client.panel.transfer_warning = Some((
                    "sunrise.recipe_transfer.unsupported",
                    "Server requires a known recipe",
                ));
            }
            return;
        }
        self.ensure_book();
        let Some(id) = self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|book| {
                book.entries
                    .iter()
                    .find(|entry| entry.display_id == display_id)
            })
            .map(|entry| entry.id.clone())
        else {
            self.show_transfer_result(lp, RecipeTransferResult::NotIntoMenu);
            return;
        };
        if self.client.remote.is_some() {
            let mut request = ::sunrise_core::vanilla_bytes::Writer::new();
            request.varint(self.remote_menu_id());
            request.string(&id);
            self.send(
                lp,
                sunrise_protocol::packets::play::Serverbound::CustomPayload(
                    sunrise_protocol::packets::configuration::CustomPayload {
                        channel: sunrise_sim::lan::recipes::TRANSFER_CHANNEL.into(),
                        data: request.data,
                    },
                ),
            );
            return;
        }
        self.show_transfer_result(lp, RecipeTransferResult::NotIntoMenu);
    }

    /// A payload on one of the recipe viewer's channels
    /// (`lan::recipes::viewer_channel`); with no data, the server's word that
    /// it answers that channel.
    pub(in crate::game::client_side) fn remote_recipe_viewer(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        channel: &str,
        data: &[u8],
    ) {
        use sunrise_sim::lan::recipes::TRANSFER_CHANNEL;
        if data.is_empty() {
            if let Some(remote) = &mut self.client.remote {
                let channels = &mut remote.recipe_viewer;
                *(if channel == TRANSFER_CHANNEL {
                    &mut channels.transfer
                } else {
                    &mut channels.check
                }) = true;
            }
        } else if channel == TRANSFER_CHANNEL {
            self.remote_recipe_transfer(lp, data);
        } else {
            self.remote_recipe_check(data);
        }
    }

    pub(in crate::game) fn remote_recipe_transfer(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        data: &[u8],
    ) {
        if let Ok(Some((container, result))) =
            sunrise_sim::lan::recipes::decode_transfer_reply(data)
            && container == self.remote_menu_id()
            && (self.mod_recipe_screen(lp) || self.mod_menu_open())
            && self.client.panel.recipes.is_some()
        {
            match sunrise_sim::lan::recipes::byte_result(result) {
                Some(result) => self.show_transfer_result(lp, result),
                None => self.client.panel.transfer_warning = None,
            }
        }
    }

    pub(in crate::game) fn show_transfer_result(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        result: RecipeTransferResult,
    ) {
        if result == RecipeTransferResult::Moves {
            self.close_transferred_recipe(lp);
        }
        self.client.panel.transfer_warning = match result {
            RecipeTransferResult::Moves => None,
            RecipeTransferResult::Missing => {
                Some(("sunrise.recipe_transfer.missing", "Missing Items"))
            }
            RecipeTransferResult::NoRoom => {
                Some(("sunrise.recipe_transfer.no_room", "Inventory full"))
            }
            RecipeTransferResult::NotIntoMenu => Some((
                "sunrise.recipe_transfer.unavailable",
                "Recipe does not fit this menu",
            )),
        };
    }

    /// `RecipesClientHost::transfer_recipe_check`: the server's latest check of a viewer
    /// transfer of `recipe` (its id) into the open menu. Asked for when
    /// there is no answer for what the client sees now (the window, its state
    /// id, the inventory and the grid), and again when the answer is one second
    /// old while it is wanted: chests a station takes from change where the client
    /// can't see them. One request out at a time. None until the answer comes,
    /// outside a screen that takes recipes, and on a server that doesn't advertise
    /// `sunrise:recipe_check`.
    pub fn transfer_recipe_check(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        recipe: &str,
    ) -> Option<RecipeTransferCheck> {
        let eligible_menu = self.mod_recipe_screen(lp)
            || (self.client.screen == Screen::Inventory
                && !self.common.spectator(&lp.common)
                && self.mod_menu_open());
        if !eligible_menu
            || !self
                .client
                .remote
                .as_ref()
                .is_some_and(|r| r.recipe_viewer.check)
        {
            return None;
        }
        let now = Instant::now();
        let seen = (
            self.remote_menu_id(),
            self.client.remote.as_ref().map_or(0, |r| r.state_id),
            (lp.common.pl.inventory.iter().take(36))
                .chain(&lp.common.pl.craft_grid)
                .cloned()
                .collect::<Vec<_>>(),
        );
        let checks = &mut self.client.recipe_ui.0.checks;
        if checks.seen.as_ref() != Some(&seen) {
            *checks = TransferChecks {
                seen: Some(seen),
                ..Default::default()
            };
        }
        let (answer, request_due) = checks.lookup(recipe, now);
        let answer = answer.cloned();
        if request_due {
            let mut request = ::sunrise_core::vanilla_bytes::Writer::new();
            request.varint(self.remote_menu_id());
            let Some(tag) = self.client.recipe_ui.0.checks.ask(recipe, now) else {
                return answer;
            };
            request.varint(tag);
            request.string(recipe);
            self.send(
                lp,
                sunrise_protocol::packets::play::Serverbound::CustomPayload(
                    sunrise_protocol::packets::configuration::CustomPayload {
                        channel: sunrise_sim::lan::recipes::CHECK_CHANNEL.into(),
                        data: request.data,
                    },
                ),
            );
        }
        answer
    }

    /// The server's answer to `sunrise:recipe_check`. Kept only as the answer
    /// to the request out, for the view of the menu it was asked for.
    pub(in crate::game) fn remote_recipe_check(&mut self, data: &[u8]) {
        let Some((container, tag, check)) = sunrise_sim::lan::recipes::decode_check_reply(data)
        else {
            return;
        };
        let checks = &mut self.client.recipe_ui.0.checks;
        if checks.asked.as_ref().map(|(id, _, _)| *id) != Some(tag)
            || checks.seen.as_ref().map(|s| s.0) != Some(container)
        {
            return;
        }
        let (_, recipe, _) = checks.asked.take().unwrap();
        let refreshes = checks.prepare_answer(&recipe, Instant::now());
        checks.answers.push(CheckAnswer {
            recipe,
            refreshes,
            check,
        });
    }

    /// `ServerboundPlaceRecipePacket`: the server places the recipe
    /// (`ServerPlaceRecipe` on the menu engine) and answers with a ghost
    /// recipe when the items are missing.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game) fn place_book_recipe(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        _book_type: BookType,
        entry_index: usize,
        use_max: bool,
    ) {
        let Some(entry) = self
            .client
            .recipe_ui
            .0
            .book
            .as_ref()
            .and_then(|b| b.entries.get(entry_index))
            .cloned()
        else {
            return;
        };
        if self.client.remote.is_none() {
            return;
        }
        // The server places it and answers with the slots, or a ghost.
        let container = self.remote_menu_id();
        self.send(
            lp,
            sunrise_protocol::packets::play::Serverbound::PlaceRecipe(
                sunrise_protocol::packets::recipes::PlaceRecipe {
                    container,
                    recipe: entry.display_id,
                    use_max,
                },
            ),
        );
    }

    // ---- a server's recipe book ----

    /// ClientboundRecipeBookAddPacket (`ClientRecipeBook.add`): the
    /// displays join the book, highlighted when new, and the recipes whose
    /// entries ask for it show the toast.
    pub(in crate::game::client_side) fn remote_recipe_book_add(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: sunrise_protocol::packets::recipes::RecipeBookAdd,
    ) {
        let ui = &mut self.client.recipe_ui.0;
        // `display_index`, borrowed by field beside the book.
        let index = match &self.common.recipe_tables.synced_index {
            Some(index) => index,
            None => &self.common.res.stations().recipe_index,
        };
        if p.replace {
            ui.client.clear();
            ui.server_entries.clear();
        }
        let mut toast = Vec::new();
        for e in &p.entries {
            ui.client.add(e.id);
            ui.server_entries.insert(e.id, e.clone());
            if e.flags & 2 != 0 {
                ui.client.highlight.insert(e.id);
            }
            if e.flags & 1 != 0
                && let Some(id) = index.recipe_of_display(e.id)
                && !toast.iter().any(|t| t == id)
            {
                toast.push(id.to_owned());
            }
        }
        ui.client_version += 1;
        // A replacing packet starts the book again from its own recipes; a
        // later one puts its entries over the book as it is.
        if p.replace {
            ui.book = None;
        } else if let Some(mut book) = ui.book.take() {
            self.server_entries_over(&mut book, p.entries.iter());
            self.client.recipe_ui.0.book = Some(book);
        }
        self.recipe_toast(lp, &toast);
        if mod_api::__private::enabled_listened(mod_api::HookId::RecipeBookChanged) {
            self.client.recipe_ui.0.book_changed_pending = true;
            self.recipe_book_changed_now(lp);
        }
    }
    /// ClientboundRecipeBookRemovePacket.
    pub(in crate::game::client_side) fn remote_recipe_book_remove(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: sunrise_protocol::packets::recipes::RecipeBookRemove,
    ) {
        for id in p.ids {
            self.client.recipe_ui.0.client.remove(id);
            self.client.recipe_ui.0.server_entries.remove(&id);
            if let Some(book) = self.client.recipe_ui.0.book.as_mut() {
                book.unconfirm(id);
            }
        }
        self.client.recipe_ui.0.client_version += 1;
        if mod_api::__private::enabled_listened(mod_api::HookId::RecipeBookChanged) {
            self.client.recipe_ui.0.book_changed_pending = true;
            self.recipe_book_changed_now(lp);
        }
    }
    /// ClientboundRecipeBookSettingsPacket: each book's open and filter flags.
    pub(in crate::game::client_side) fn remote_recipe_book_settings(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: sunrise_protocol::packets::recipes::RecipeBookSettings,
    ) {
        for (i, (open, filtering)) in p.books.into_iter().enumerate() {
            self.common.level.recipe_book.open[i] = open;
            self.common.level.recipe_book.filtering[i] = filtering;
        }
        self.build_screen(lp);
    }
    /// ClientboundPlaceGhostRecipePacket (`ClientPacketListener.handlePlaceRecipe`
    /// -> `RecipeBookComponent.showGhostRecipe`): fill directly from the server's
    /// display for the open menu.
    pub(in crate::game::client_side) fn remote_ghost_recipe(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        p: sunrise_protocol::packets::recipes::PlaceGhostRecipe,
    ) {
        let open = self.remote_menu_id();
        let Some(book_type) = self.active_book(lp) else {
            return;
        };
        if p.container != open {
            return;
        }
        let grid = lp.common.pl.craft_size;
        let fuel_empty = self.slot_mut(lp, 301).is_none();
        if let Some(slots) = self.with_packet_names(|names| {
            sunrise_sim::recipe_book::ghost_from_display(
                &p.display,
                names,
                book_type,
                grid,
                fuel_empty,
                self.items(),
                |stack| self.decode_remote_stack(stack),
            )
        }) {
            self.client.recipe_ui.0.ghost = map_ghost_slots(book_type, slots);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn ghost_slots(&self) -> Vec<(usize, String, bool)> {
        self.client
            .recipe_ui
            .0
            .ghost
            .iter()
            .filter_map(|g| {
                g.items
                    .first()
                    .map(|stack| (g.slot, stack.item.to_string(), g.result))
            })
            .collect()
    }

    // ---- drawing ----

    /// The recipe book's toggle `ImageButton` (`AbstractRecipeBookScreen`), shared by vanilla
    /// and mod-menu books.
    pub(in crate::game) fn draw_recipe_book_toggle(
        &mut self,
        batch: &mut HudBatch,
        bx: f32,
        by: f32,
    ) {
        let hover = inside(self.client.cursor, bx, by, 20.0, 18.0);
        let rect = [bx, by, 20.0, 18.0];
        let resolved = crate::game::client_side::screen_widgets::InventoryNativeAction::RecipeBook(
            crate::game::client_side::screen_widgets::RecipeBookAction::Toggle,
        )
        .with_tag(|| {
            sunrise_client::widgets::resolve_engine_widget(
                sunrise_client::widgets::EngineWidgetInput {
                    bucket: sunrise_client::widgets::WidgetBucket::Button,
                    rect,
                    label: None,
                    explicit_key: Some("recipe_book/button"),
                    active: true,
                    hovered: hover,
                    focused: false,
                    tab_order_group: 0,
                },
            )
        });
        let draw = match resolved {
            sunrise_client::widgets::ResolvedEngineWidget::Skip => None,
            sunrise_client::widgets::ResolvedEngineWidget::Unchanged => {
                Some((hover, [bx, by, 20.0, 18.0], u32::MAX))
            }
            sunrise_client::widgets::ResolvedEngineWidget::Draw(props) => {
                let lit = props
                    .override_render_highlighted_sprite
                    .unwrap_or(props.active && props.hovered);
                Some((
                    lit,
                    props.rect,
                    sunrise_client::widgets::white_abgr_alpha(props.alpha),
                ))
            }
        };
        if let Some((lit, r, tint)) = draw {
            sunrise_client::ui::nine_slice(
                batch,
                &self.client.gui.atlas,
                &sprite(if lit { "button_highlighted" } else { "button" }),
                r[0],
                r[1],
                r[2],
                r[3],
                tint,
            );
        }
    }

    /// The book button, ghost recipe and open book, returning its deferred tooltip.
    pub(in crate::game::client_side) fn draw_recipe_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) -> Option<Vec<(Text, u32)>> {
        // No column until this frame draws one: a closed book draws none.
        self.client.screen_state.0.drawn_book_tabs.set(None);
        if self.native_screen_shown(lp) {
            return self.draw_mod_book(lp, batch);
        }
        let book_type = self.active_book(lp)?;
        self.ensure_book();
        if !self.shift_down_or_ctrl() {
            self.client.recipe_ui.0.time += self.client.frame_ticks;
        }
        let (ox, _) = self.inventory_origin(lp, batch);
        let (bx, by) = self.book_button_pos(lp, book_type, ox, batch);
        self.draw_recipe_book_toggle(batch, bx, by);
        self.draw_ghost(lp, batch, book_type);
        let tooltip = if self.book_open(book_type) {
            self.refresh_book_view(lp, book_type);
            self.draw_book_panel(lp, batch, book_type)
        } else {
            None
        };
        self.narrate_recipe_book(lp, batch, book_type, [bx, by, 20.0, 18.0]);
        tooltip
    }
    /// `AbstractRecipeBookScreen`'s narratables: the book button (an
    /// `ImageButton` without a message) and the `RecipeBookComponent`, which
    /// narrates its recipe buttons, search box, filter and tabs while open.
    pub(in crate::game) fn narrate_recipe_book(
        &self,
        lp: &crate::game::ClientTurn,
        batch: &HudBatch,
        book_type: BookType,
        button: [f32; 4],
    ) {
        use sunrise_client::widgets::{self, Narratable, key_of};
        if !widgets::narrating() {
            return;
        }
        // The button moves with the book: it keeps the focus a click gave it.
        widgets::narratable(|| {
            Narratable::button("", button, true).key(key_of(&"recipe_book/button"))
        });
        let open = self.book_open(book_type);
        let (xo, yo) = self.book_origin(lp, batch);
        let group = key_of(&"recipe_book");
        widgets::narratable(|| Narratable::group(open, [xo, yo, WIDTH, HEIGHT]).key(group));
        if !open {
            return;
        }
        let in_book = |n: Narratable, i: usize| n.key(key_of(&(group, i))).in_group(group);
        let ui = &self.client.recipe_ui.0;
        let first = ui.page * 20;
        let shown = ui.view.buttons.iter().skip(first).take(20);
        if let Some(book) = ui.book.as_ref() {
            for (n, b) in shown.enumerate() {
                widgets::narratable(|| {
                    // RecipeButton: the result it shows now.
                    let results: Vec<Vec<ItemStack>> = b
                        .entries
                        .iter()
                        .map(|e| vec![book.entries[e.0].result.clone()])
                        .collect();
                    let stack = screen::display_stack(&results, self.swap_index());
                    let item = self.common.stack_hover_name(&stack);
                    let (x, y) = Self::button_pos(xo, yo, n);
                    in_book(
                        Narratable::recipe(item, b.entries.len() > 1, [x, y, 25.0, 25.0]),
                        n,
                    )
                });
            }
        }
        let tr = |key: &str, args: &[&str]| sunrise_client::screen_narrator::translate(key, args);
        if let Some(search) = &ui.search {
            widgets::narratable(|| {
                Narratable::edit_box(
                    tr("itemGroup.search", &[]),
                    search.value.clone(),
                    [xo + 25.0, yo + 13.0, 81.0, 14.0],
                )
                .focused(search.focused)
                .key(key_of(&(group, "search")))
                .in_group(group)
            });
        }
        widgets::narratable(|| {
            // A CycleButton of no name that hides its label: ": <value>",
            // the value's tooltip.
            let label = |filtering: bool| {
                tr(
                    if !filtering {
                        "gui.recipebook.toggleRecipes.all"
                    } else {
                        match book_type {
                            BookType::Crafting => "gui.recipebook.toggleRecipes.craftable",
                            BookType::Furnace => "gui.recipebook.toggleRecipes.smeltable",
                            BookType::BlastFurnace => "gui.recipebook.toggleRecipes.blastable",
                            BookType::Smoker => "gui.recipebook.toggleRecipes.smokable",
                        }
                    },
                    &[],
                )
            };
            let filtering = self.book_filtering(book_type);
            let full = |filtering| tr("options.generic_value", &["", &label(filtering)]);
            Narratable::cycle(
                full(filtering),
                full(!filtering),
                [xo + 110.0, yo + 12.0, 26.0, 16.0],
                true,
            )
            .hint(label(filtering))
            .key(key_of(&(group, "filter")))
            .in_group(group)
        });
        for n in 0..ui.view.tabs.len() {
            let (x, y) = self.tab_pos(xo, yo, n);
            widgets::narratable(|| {
                Narratable::button("", [x, y, 35.0, 27.0], true)
                    .key(key_of(&(group, "tab", n)))
                    .in_group(group)
            });
        }
    }
    pub(in crate::game) fn shift_down_or_ctrl(&self) -> bool {
        self.has_control_down()
    }
    /// `GhostSlots.extractRenderState`, among the container's slots.
    pub(in crate::game) fn draw_ghost(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        book_type: BookType,
    ) {
        if self.client.recipe_ui.0.ghost.is_empty() {
            return;
        }
        let (ox, oy) = self.inventory_origin(lp, batch);
        let big_result = book_type != BookType::Crafting || lp.common.pl.craft_size == 3;
        let ghosts: Vec<GhostView> = self
            .client
            .recipe_ui
            .0
            .ghost
            .iter()
            .map(|g| {
                let (sx, sy) = self.slot_position(lp, g.slot);
                GhostView {
                    x: sx as i32,
                    y: sy as i32,
                    items: g.items.clone(),
                    result: g.result,
                }
            })
            .collect();
        let calls = screen::ghost(self.swap_index(), ox as i32, oy as i32, big_result, &ghosts);
        self.paint_book(lp, batch, &calls);
    }
    /// `GhostSlots.extractTooltip`: the stack a ghost shows on menu slot
    /// `slot` now, cycling like its draw; only while the open book is visible
    /// (`RecipeBookComponent.extractTooltip`).
    pub(in crate::game::client_side) fn ghost_stack(
        &self,
        lp: &crate::game::ClientTurn,
        slot: usize,
    ) -> Option<ItemStack> {
        if self.native_screen_shown(lp) {
            if !self.mod_book_open(lp) {
                return None;
            }
            self.native_screen_slot(
                lp,
                sunrise_gameplay_common::game::inventory_slots::container_slot_index(slot)?,
            )?;
        } else if !self.book_open(self.active_book(lp)?) {
            return None;
        }
        let ghost = self
            .client
            .recipe_ui
            .0
            .ghost
            .iter()
            .find(|g| g.slot == slot && !g.items.is_empty())?;
        Some(ghost.items[self.swap_index() % ghost.items.len()].clone())
    }
    /// `RecipeBookComponent.extractRenderState` and `extractTooltip`, laid
    /// out by `sunrise_client::recipe_book_screen`.
    pub(in crate::game) fn draw_book_panel(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        book_type: BookType,
    ) -> Option<Vec<(Text, u32)>> {
        let (xo, yo) = self.book_origin(lp, batch);
        let cursor = self.client.cursor;
        let atlas = &self.client.gui.atlas;
        let search = match self.client.recipe_ui.0.search.as_mut() {
            Some(edit) => {
                // The box's place, for clicks and typing.
                edit.x = xo + 25.0;
                edit.y = yo + 13.0;
                let (display, blink_ms) = edit.view_state(atlas);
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
        let ui = &self.client.recipe_ui.0;
        let current = ui
            .tab
            .filter(|t| ui.view.tabs.contains(t))
            .unwrap_or(Tab::Search);
        let tabs: Vec<TabView> = ui
            .view
            .tabs
            .iter()
            .map(|tab| {
                let (a, b) = tab.icons();
                TabView {
                    icons: (a.to_owned(), b.map(str::to_owned)),
                    selected: *tab == current,
                    anim: ui
                        .tab_anim
                        .iter()
                        .find(|e| e.0 == *tab)
                        .map_or(0.0, |e| e.1),
                }
            })
            .collect();
        let pages = ui.view.buttons.len().div_ceil(20);
        let first = ui.page * 20;
        let (buttons, overlay) = match ui.book.as_ref() {
            Some(book) => {
                let buttons: Vec<ButtonView> = ui
                    .view
                    .buttons
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(20)
                    .map(|(n, b)| ButtonView {
                        has_craftable: b.craftable(),
                        entries: b
                            .entries
                            .iter()
                            .map(|e| vec![book.entries[e.0].result.clone()])
                            .collect(),
                        anim: ui
                            .button_anim
                            .iter()
                            .find(|e| e.0 == n)
                            .map_or(0.0, |e| e.1),
                    })
                    .collect();
                let overlay = ui.overlay.as_ref().map(|o| OverlayView {
                    x: o.x as i32,
                    y: o.y as i32,
                    recipes: o
                        .entries
                        .iter()
                        .map(|&(i, craftable)| OverlayRecipe {
                            craftable,
                            cells: screen::overlay_cells(book, &book.entries[i]),
                        })
                        .collect(),
                });
                (buttons, overlay)
            }
            None => (Vec::new(), None),
        };
        let translate = |key: &str| self.translate_with_fallback(key, key);
        let text_width = |s: &str| HudBatch::text_width(atlas, s) as i32;
        let layout = Layout {
            book: book_type,
            origin: (xo as i32, yo as i32),
            mouse: (cursor.0.floor() as i32, cursor.1.floor() as i32),
            index: self.swap_index(),
            filtering: self.book_filtering(book_type),
            filter_look: None,
            search: &search,
            tabs: &tabs,
            buttons: &buttons,
            page: ui.page,
            pages,
            overlay: overlay.as_ref(),
            ghost: None,
            translate: &translate,
            text_width: &text_width,
        };
        let drawn = screen::draw_grouped(&layout);
        // Record the last-drawn hovered recipe entry from `extractRenderState` (`draw_grouped`).
        let swap = self.swap_index();
        self.client.recipe_ui.0.drawn_hovered_entry = drawn.hovered_entry.and_then(|entry| {
            let ui = &self.client.recipe_ui.0;
            match entry {
                screen::HoveredRecipeEntry::Overlay(idx) => ui
                    .overlay
                    .as_ref()?
                    .entries
                    .get(idx)
                    .map(|&(entry_idx, craftable)| (entry_idx, craftable, 1)),
                screen::HoveredRecipeEntry::Button(idx) => {
                    let button = ui.view.buttons.get(first + idx)?;
                    let &(entry_idx, craftable) =
                        button.entries.get(swap % button.entries.len())?;
                    Some((entry_idx, craftable, button.entries.len()))
                }
            }
        });
        // The tabs as painted are the region `ScreenView::regions` reports (with a subscriber).
        if self.screen_view_listened() {
            self.client
                .screen_state
                .0
                .drawn_book_tabs
                .set(screen::sprite_bounds(&drawn.calls, |_, id| {
                    screen::is_tab_sprite(id)
                }));
        }
        let tooltip = self.paint_book_grouped(lp, batch, &drawn);
        // The squeeze animations run down with the frames.
        let frame = self.client.frame_ticks;
        for e in &mut self.client.recipe_ui.0.tab_anim {
            e.1 -= frame;
        }
        for e in &mut self.client.recipe_ui.0.button_anim {
            e.1 -= frame;
        }
        self.client.recipe_ui.0.tab_anim.retain(|e| e.1 > 0.0);
        self.client.recipe_ui.0.button_anim.retain(|e| e.1 > 0.0);
        tooltip
    }
    /// Paints recipe book calls with `ScreenWidgets` collection and override resolution on every
    /// `RecipeBookComponent` widget (`EditBox`, category tabs, craftable filter, recipe buttons,
    /// page arrows, and overlay buttons).
    pub(in crate::game) fn paint_book_grouped(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        drawn: &screen::DrawnBook,
    ) -> Option<Vec<(sunrise_game_data::text::Text, u32)>> {
        let collecting = sunrise_client::widgets::is_collecting_widgets();
        let mut tooltip: Option<Vec<(sunrise_game_data::text::Text, u32)>> = None;
        let mut cursor_call = 0usize;
        let mut suppress_item_tooltip = false;
        use crate::game::client_side::screen_widgets::{InventoryNativeAction, RecipeBookAction};
        let mut tab_idx: usize = 0;
        let mut slot_idx: usize = 0;
        let mut overlay_idx: usize = 0;
        for (widget_idx, widget) in drawn.widgets.iter().enumerate() {
            if !collecting {
                for call_idx in cursor_call..widget.range.start {
                    if Some(call_idx) == drawn.item_tooltip_call && suppress_item_tooltip {
                        continue;
                    }
                    self.paint_book_call(lp, batch, &drawn.calls[call_idx], &mut tooltip);
                }
            }
            cursor_call = widget.range.end;
            let label = match &widget.message {
                screen::BookWidgetMessage::None => None,
                screen::BookWidgetMessage::Translate(key) => {
                    Some(sunrise_game_data::text::Text::translate(key, &[]))
                }
                screen::BookWidgetMessage::OptionValue(key) => {
                    Some(sunrise_game_data::text::Text::translate(
                        "options.generic_value",
                        &[
                            sunrise_game_data::text::Text::literal(""),
                            sunrise_game_data::text::Text::translate(key, &[]),
                        ],
                    ))
                }
            };
            let native_action = match widget.explicit_key.as_str() {
                "itemGroup.search" => Some(RecipeBookAction::Search),
                "recipe_book/filter" => Some(RecipeBookAction::Filter),
                "recipe_book/page_forward" => Some(RecipeBookAction::PageForward),
                "recipe_book/page_backward" => Some(RecipeBookAction::PageBackward),
                "recipe_book/category_page_forward" => Some(RecipeBookAction::CategoryPageForward),
                "recipe_book/category_page_backward" => {
                    Some(RecipeBookAction::CategoryPageBackward)
                }
                "recipe_book/slot" => {
                    let action = RecipeBookAction::Slot(slot_idx);
                    slot_idx += 1;
                    Some(action)
                }
                "recipe_book/overlay_recipe" => {
                    let action = RecipeBookAction::OverlayRecipe(overlay_idx);
                    overlay_idx += 1;
                    Some(action)
                }
                key if key.starts_with("recipe_book/tab:") => {
                    let action = RecipeBookAction::Tab(tab_idx);
                    tab_idx += 1;
                    Some(action)
                }
                _ => None,
            };
            let native_tag =
                native_action.and_then(|a| InventoryNativeAction::RecipeBook(a).encode());
            let resolve = || {
                sunrise_client::widgets::resolve_engine_widget(
                    sunrise_client::widgets::EngineWidgetInput {
                        bucket: widget.bucket,
                        rect: widget.rect,
                        label: label.as_ref(),
                        explicit_key: Some(widget.explicit_key.as_str()),
                        active: widget.active,
                        hovered: widget.hovered,
                        focused: widget.focused,
                        tab_order_group: 0,
                    },
                )
            };
            let resolved = match native_tag {
                Some(tag) => sunrise_client::widgets::with_native_action(tag, resolve),
                None => resolve(),
            };
            match resolved {
                sunrise_client::widgets::ResolvedEngineWidget::Skip => {
                    if drawn.hovered_recipe_widget == Some(widget_idx) {
                        suppress_item_tooltip = true;
                    }
                }
                sunrise_client::widgets::ResolvedEngineWidget::Unchanged => {
                    for d in &drawn.calls[widget.range.clone()] {
                        self.paint_book_call(lp, batch, d, &mut tooltip);
                    }
                }
                sunrise_client::widgets::ResolvedEngineWidget::Draw(props) => {
                    if drawn.hovered_recipe_widget == Some(widget_idx) && !props.hovered {
                        suppress_item_tooltip = true;
                    }
                    let [ox, oy, ow, oh] = widget.rect;
                    let [rx, ry, rw, rh] = props.rect;
                    let (dx, dy) = (rx - ox, ry - oy);
                    let resized = (rw - ow).abs() > 0.5 || (rh - oh).abs() > 0.5;
                    let lit = props.override_render_highlighted_sprite.unwrap_or(
                        if widget.bucket == sunrise_client::widgets::WidgetBucket::Field {
                            widget.focused && props.active
                        } else {
                            props.active && props.hovered
                        },
                    );
                    let v_start = batch.vertices.len();
                    let mut saw_primary_sprite = false;
                    let mut emitted_tooltip = false;
                    for d in &drawn.calls[widget.range.clone()] {
                        match &d.call {
                            Call::Tooltip(_) => {
                                if props.hovered {
                                    self.paint_book_call(lp, batch, d, &mut tooltip);
                                    emitted_tooltip = true;
                                }
                            }
                            Call::Sprite { id, x, y, w, h } if !saw_primary_sprite => {
                                saw_primary_sprite = true;
                                let eff_id = if widget.highlightable {
                                    let base = id.strip_suffix("_highlighted").unwrap_or(id);
                                    if lit {
                                        format!("{base}_highlighted")
                                    } else {
                                        base.to_owned()
                                    }
                                } else {
                                    id.clone()
                                };
                                let modified = Drawn {
                                    call: Call::Sprite {
                                        id: eff_id,
                                        x: *x,
                                        y: *y,
                                        w: if resized { rw.round() as i32 } else { *w },
                                        h: if resized { rh.round() as i32 } else { *h },
                                    },
                                    pose: d.pose,
                                };
                                self.paint_book_call(lp, batch, &modified, &mut tooltip);
                            }
                            _ => self.paint_book_call(lp, batch, d, &mut tooltip),
                        }
                    }
                    if props.hovered
                        && !emitted_tooltip
                        && tooltip.is_none()
                        && let Some(key) = widget.tooltip_key.as_deref()
                    {
                        tooltip = Some(vec![(
                            sunrise_game_data::text::Text::literal(
                                self.translate_with_fallback(key, key),
                            ),
                            u32::MAX,
                        )]);
                    }
                    if dx != 0.0 || dy != 0.0 {
                        for v in &mut batch.vertices[v_start..] {
                            v.pos[0] += dx;
                            v.pos[1] += dy;
                        }
                    }
                    if (props.alpha - 1.0).abs() > f32::EPSILON {
                        for v in &mut batch.vertices[v_start..] {
                            v.color =
                                sunrise_client::widgets::scale_abgr_alpha(v.color, props.alpha);
                        }
                    }
                }
            }
        }
        if !collecting {
            for call_idx in cursor_call..drawn.calls.len() {
                if Some(call_idx) == drawn.item_tooltip_call && suppress_item_tooltip {
                    continue;
                }
                self.paint_book_call(lp, batch, &drawn.calls[call_idx], &mut tooltip);
            }
        }
        tooltip
    }
    /// Paints recipe book calls; returns the first tooltip set (vanilla keeps
    /// the first one a frame asks for).
    pub(in crate::game) fn paint_book(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        calls: &[Drawn],
    ) -> Option<Vec<(sunrise_game_data::text::Text, u32)>> {
        let mut tooltip: Option<Vec<(sunrise_game_data::text::Text, u32)>> = None;
        for d in calls {
            self.paint_book_call(lp, batch, d, &mut tooltip);
        }
        tooltip
    }
    fn paint_book_call(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
        d: &Drawn,
        tooltip: &mut Option<Vec<(sunrise_game_data::text::Text, u32)>>,
    ) {
        let start = batch.vertices.len();
        let atlas = &self.client.gui.atlas;
        match &d.call {
            Call::Blit {
                x,
                y,
                w,
                h,
                u,
                v,
                tw,
                th,
                ..
            } => {
                batch.sprite_region_uv(
                    atlas,
                    "gui/recipe_book",
                    [*x as f32, *y as f32, *w as f32, *h as f32],
                    [*u, *v],
                    *tw as f32,
                    *th as f32,
                );
            }
            Call::Sprite { id, x, y, w, h } => {
                sunrise_client::ui::nine_slice(
                    batch,
                    atlas,
                    id.as_str(),
                    *x as f32,
                    *y as f32,
                    *w as f32,
                    *h as f32,
                    u32::MAX,
                );
            }
            Call::Fill {
                x0,
                y0,
                x1,
                y1,
                color,
            } => batch.fill(
                atlas,
                *x0 as f32,
                *y0 as f32,
                (x1 - x0) as f32,
                (y1 - y0) as f32,
                argb(*color),
            ),
            Call::Highlight { x0, y0, x1, y1 } => {
                let (a, b) = (*x0.min(x1), *x0.max(x1));
                batch.text_highlight(
                    atlas,
                    (a as f32, *y0 as f32, (b - a) as f32, (y1 - y0) as f32),
                    true,
                );
            }
            Call::Text {
                runs,
                x,
                y,
                color,
                shadow,
            } => {
                let mut x = *x as f32;
                for r in runs {
                    let style = Style {
                        color: (r.color >= 0).then_some(r.color as u32),
                        italic: r.italic.then_some(true),
                        ..Style::default()
                    };
                    let t = Text::styled(r.text.clone(), style);
                    batch.text_styled(atlas, &t, x, *y as f32, argb(*color), *shadow);
                    x += atlas.font.width_text(&t);
                }
            }
            Call::Item { call, stack, x, y } => match call {
                ItemCall::Item | ItemCall::Fake => {
                    self.draw_item_model(lp, batch, stack, *x as f32, *y as f32, 0)
                }
                ItemCall::Decorations => {
                    self.draw_item_decorations(lp, batch, stack, *x as f32, *y as f32, None)
                }
            },
            Call::Tooltip(lines) => {
                if tooltip.is_none() {
                    *tooltip = Some(
                        lines
                            .iter()
                            .map(|l| {
                                (
                                    sunrise_game_data::text::Text::literal(
                                        l.iter().map(|r| r.text.as_str()).collect::<String>(),
                                    ),
                                    u32::MAX,
                                )
                            })
                            .collect(),
                    );
                }
            }
            Call::ItemTooltip { stack, more } => {
                if tooltip.is_none() {
                    let mut lines = self.stack_tooltip(lp, stack);
                    if *more {
                        lines.push((
                            sunrise_game_data::text::Text::literal(self.translate_with_fallback(
                                "gui.recipebook.moreRecipes",
                                "Right Click for More",
                            )),
                            u32::MAX,
                        ));
                    }
                    *tooltip = Some(lines);
                }
            }
            Call::Stratum => {}
        }
        if d.pose != screen::IDENTITY {
            let m = d.pose;
            for v in &mut batch.vertices[start..] {
                let [x, y] = v.pos;
                v.pos = [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
            }
        }
    }
}

/// An ARGB colour as a HUD vertex colour.
pub(in crate::game) fn argb(c: i32) -> u32 {
    let c = c as u32;
    rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, (c >> 24) as u8)
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod request_generation_tests {
    use super::*;
    #[test]
    fn delayed_answers_cannot_match_inventory_changes_or_retries() {
        let mut checks = TransferChecks::default();
        let first = checks.ask("minecraft:stick", Instant::now()).unwrap();
        checks = TransferChecks::default(); // Inventory change clears the cache.
        let second = checks.ask("minecraft:stick", Instant::now()).unwrap();
        assert_ne!(first, second);
        let retry = checks.ask("minecraft:stick", Instant::now()).unwrap();
        assert_ne!(second, retry);
        assert_eq!(
            (checks.asked.as_ref()).map(|(tag, id, _)| (*tag, id.as_str())),
            Some((retry, "minecraft:stick"))
        );
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
pub(in crate::game) mod tests {
    /// `RecipeBookComponent.keyPressed`: Escape closes a narrow window's open
    /// book (`!isOffsetNextToMainGUI`), not the container; a wide window's
    /// book leaves Escape to the container.
    #[test]
    fn escape_closes_only_a_narrow_books_menu() {
        assert!(super::escape_closes_book(super::NARROW - 1.0, true));
        assert!(!super::escape_closes_book(super::NARROW, true));
        assert!(!super::escape_closes_book(super::NARROW - 1.0, false));
    }

    #[test]
    #[ignore = "daily"]
    fn screen_room_keeps_a_mod_menus_book_toggle_painted_and_reachable() {
        use crate::game::native_hooks::book_screen::lifecycle_tests_shared::{
            BookMod, KEY, STONE, receive,
        };
        use crate::game::native_hooks::{OpenNativeMenu, OpenNativeScreen, seed_native_menu};
        use std::sync::Arc;
        use sunrise_gameplay_common::game::Screen;
        use sunrise_gameplay_common::game::tables::GameItems as _;
        use sunrise_sim::recipe_book::{
            BookFlags, placement_sync::ResourceId, settings_sync::Message,
        };

        sunrise_gameplay_common::game::in_own_process(
            "game::client_side::recipe_book::tests::screen_room_keeps_a_mod_menus_book_toggle_painted_and_reachable",
            || {
                use std::sync::atomic::{AtomicU32, Ordering};
                struct Room([Arc<AtomicU32>; 2]);
                #[mod_api::__subscriptions]
                impl mod_api::Hooks for Room {
                    fn screen_room(
                        &self,
                        _: &dyn mod_api::ClientHost,
                        event: &mut mod_api::ScreenRoomEvent<'_>,
                    ) {
                        event.left = f32::from_bits(self.0[0].load(Ordering::Relaxed));
                        event.right = f32::from_bits(self.0[1].load(Ordering::Relaxed));
                    }
                }
                let rooms = [Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0))];
                let mods: mod_api::Mods = vec![
                    mod_api::ModEntry::new("geometry", Box::new(BookMod)),
                    mod_api::ModEntry::new("room", Box::new(Room(rooms.clone()))),
                ]
                .into();
                mod_platform::testing::with_mods(mods, || {
                    crate::game::native_entity_refs::tests::with_client_game(|game| {
                        game.with_here(|game, lp| {
                            let key = KEY.get().unwrap().clone();
                            mod_api::__private::resolve_menus(["geometry:menu"]).unwrap();
                            let (pipe, _server) = sunrise_protocol::connection::Pipe::pair();
                            game.connect_local(lp, pipe, "Geometry").unwrap();
                            game.client.remote.as_mut().unwrap().joined = true;
                            let generation = seed_native_menu(game, lp, 1, "geometry:menu");
                            game.client.remote.as_mut().unwrap().custom_books = true;
                            game.client.settings.gui_scale = 1;
                            game.client.screen = Screen::Inventory;
                            game.client.title.0 = None;
                            lp.common.pl.container = Some((i32::MIN, 0, 0));
                            let recipes = sunrise_sim::crafting::Recipes::from_sources(
                                &game.options.resources,
                                game.items(),
                                &sunrise_world::loot::PackOverlay::NONE,
                                vec![(
                                    "geometry:recipe".into(),
                                    serde_json::json!({"type": "geometry:crafting"}),
                                )],
                                game.res.core.item_data.context(),
                            )
                            .unwrap();
                            game.recipe_tables.install_test_recipes(recipes);
                            game.recipe_tables.books = None;
                            // (screen, menu width, [left, right]) -> the window's left edge, and the
                            // toggle's top-left corner, painted, clicked and focused there.
                            let cases = [
                                // The closed book's toggle in the right gutter, 4 right of the window.
                                ([427, 240], 176.0, [0.0, 0.0], 125.0, (305.0, 42.0)),
                                // 50 right: the toggle at 355..375 stays on the screen.
                                ([427, 240], 176.0, [100.0, 0.0], 175.0, (355.0, 42.0)),
                                // The window would fit at 249..425, the toggle not at 429..449: no move.
                                ([427, 240], 176.0, [248.0, 0.0], 125.0, (305.0, 42.0)),
                                // Right room still moves the toggle left with the window.
                                ([427, 240], 176.0, [0.0, 149.0], 51.0, (231.0, 42.0)),
                                // #6198: on a narrow screen the toggle is in the left gutter at 57; 154
                                // right would fit the window at 4..142 but put the toggle at -20..0.
                                ([301, 240], 138.0, [0.0, 0.0], 81.0, (57.0, 42.0)),
                                ([301, 240], 138.0, [0.0, 154.0], 81.0, (57.0, 42.0)),
                                // 40 right keeps it at 37..57.
                                ([301, 240], 138.0, [0.0, 40.0], 61.0, (37.0, 42.0)),
                            ];
                            for (epoch, (size, width, [left, right], x, toggle)) in (1..).zip(cases)
                            {
                                game.client.recipe_ui.0.test_viewport = Some(size);
                                game.client.mod_screen.0 = Some(OpenNativeScreen {
                                    menu: OpenNativeMenu {
                                        key: (i32::MIN, 0, 0),
                                        window: 1,
                                        generation,
                                        name: "geometry:menu".into(),
                                        title: None,
                                        block: Some(STONE.into()),
                                        pos: None,
                                        mod_type: None,
                                        data: Vec::new(),
                                    },
                                    slot_moves: Default::default(),
                                    layout_revision: 0,
                                    shown: true,
                                    detached: false,
                                    screen: mod_api::__private::OwnedMenuScreen::new(
                                        "geometry",
                                        0,
                                        mod_api::MenuScreen::new(mod_api::MenuScreenLayout {
                                            width,
                                            height: 166.0,
                                            slots: vec![Some(mod_api::ScreenSlot {
                                                position: [8.0, 18.0],
                                                ..Default::default()
                                            })],
                                            inventory_y: 84.0,
                                            inventory_x: 8.0,
                                            recipe_book: Some(key.clone()),
                                            ..Default::default()
                                        }),
                                    ),
                                });
                                receive(game, lp, Message::Ready);
                                receive(
                                    game,
                                    lp,
                                    Message::Snapshot {
                                        epoch,
                                        revision: 0,
                                        entries: vec![(
                                            ResourceId::from_registered_book(&key),
                                            BookFlags {
                                                open: false,
                                                filtering: false,
                                            },
                                        )],
                                    },
                                );
                                rooms[0].store(f32::to_bits(left), Ordering::Relaxed);
                                rooms[1].store(f32::to_bits(right), Ordering::Relaxed);
                                game.client.frames += 1;
                                game.build_screen(lp);
                                let case = format!("{size:?} {width} [{left}, {right}]");
                                let batch = sunrise_client::hud::HudBatch::new(
                                    size,
                                    game.client.settings.gui_scale_inputs(),
                                );
                                assert_eq!(game.inventory_origin(lp, &batch), (x, 37.0), "{case}");
                                let mut painted = sunrise_client::hud::HudBatch::new(
                                    size,
                                    game.client.settings.gui_scale_inputs(),
                                );
                                game.draw_recipe_book(lp, &mut painted);
                                let button = &painted.vertices[..6];
                                let corner = |pick: fn(f32, f32) -> f32, i: usize| {
                                    button.iter().map(|v| v.pos[i]).reduce(pick).unwrap()
                                };
                                assert_eq!(
                                    [corner(f32::min, 0), corner(f32::min, 1)],
                                    [toggle.0, toggle.1],
                                    "painted {case}"
                                );
                                assert_eq!(
                                    [corner(f32::max, 0), corner(f32::max, 1)],
                                    [toggle.0 + 20.0, toggle.1 + 18.0],
                                    "painted {case}"
                                );
                                assert_eq!(
                                    game.recipe_book_targets(lp)[0].rect,
                                    [toggle.0, toggle.1, 20.0, 18.0],
                                    "focused {case}"
                                );
                                game.client.cursor = (toggle.0 + 1.0, toggle.1 + 1.0);
                                assert!(game.recipe_book_click(lp, false), "clicked {case}");
                            }
                        });
                    });
                });
            },
        );
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;
