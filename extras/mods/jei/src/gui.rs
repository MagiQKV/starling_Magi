//! Live JEI client UI, screen hooks, key bindings, recipe viewer screen, and cheat-mode packets.

use crate::api::ingredient::fluid_identity_id;
use crate::api::{
    CatalystRegistration, CategoryIcon, Focus, JeiPlugin, RecipeIngredientRole, RecipeSlot,
    RecipeTypeId, Rect2i, TypedIngredient,
};
use crate::bookmarks::{BookmarkEntry, BookmarkList};
use crate::layout::{DEFAULT_MAX_COLUMNS, OverlayLayout, RecipeGuiLayout};
use crate::network::{
    CHEAT_PERMISSION_ID, CheatPermission, GIVE_ITEM_STACK_ID, GiveItemStack,
    REQUEST_CHEAT_PERMISSION_ID, RequestCheatPermission, payload_id,
};
use crate::registry::{JeiRegistry, call_plugin};
use crate::search::SearchQuery;
use crate::vanilla::{VanillaPlugin, collect_base_ingredients, register_vanilla_catalysts};
use crate::{MOD_ID, RegisterJeiPluginsEvent};
use mod_api::{
    ClientHost, ClientModifiers, DrawContext, KeyConflictContext, KeyRegistration,
    ModKeyMappingRef, Registrar, RegistrationContext, ScreenView, ScreenWidgetId, ScreenWidgets,
    ServerHost, Text, TextField, ToClient, ToServer,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// Key mapping IDs (registered under mod id "jei").
pub const KEY_SHOW_RECIPE: &str = "show_recipe";
pub const KEY_SHOW_USES: &str = "show_uses";
pub const KEY_BOOKMARK: &str = "bookmark";
pub const KEY_TOGGLE_OVERLAY: &str = "toggle_overlay";
pub const KEY_FOCUS_SEARCH: &str = "focus_search";
pub const KEY_RECIPE_BACK: &str = "recipe_back";

// Palette constants matching JEI 26.3's dark-slate recipe viewer aesthetic.
const COLOR_PANEL_BG: u32 = 0xE6222226;
const COLOR_PANEL_BORDER: u32 = 0xFF55555E;
const COLOR_HEADER_BG: u32 = 0xCC18181C;
const COLOR_SLOT_BG: u32 = 0x803B3B42;
const COLOR_SLOT_OUTPUT_BG: u32 = 0x994A422B;
const COLOR_SLOT_HOVER: u32 = 0x80FFFFFF;
const COLOR_TAB_ACTIVE: u32 = 0xFF3E3E48;
const COLOR_TAB_INACTIVE: u32 = 0xCC24242A;
const COLOR_BUTTON_BG: u32 = 0xCC35353E;
const COLOR_BUTTON_HOVER: u32 = 0xEE4D4D5A;
const COLOR_BUTTON_CHEAT: u32 = 0xCC7A2828;
const COLOR_TEXT_WHITE: u32 = 0xFFFFFFFF;
const COLOR_TEXT_MUTED: u32 = 0xFFAAAAAA;
const COLOR_TEXT_MOD: u32 = 0xFF5555FF;

/// Typed payload tokens stored once during `Hooks::register`.
#[derive(Default)]
pub struct PayloadTokens {
    pub request_cheat: Option<ToServer<RequestCheatPermission>>,
    pub cheat_permission: Option<ToClient<CheatPermission>>,
    pub give_item: Option<ToServer<GiveItemStack>>,
}

/// Resolved client key mapping handles (populated in `client_setup`).
#[derive(Default)]
pub struct KeyHandles {
    pub show_recipe: Option<ModKeyMappingRef>,
    pub show_uses: Option<ModKeyMappingRef>,
    pub bookmark: Option<ModKeyMappingRef>,
    pub toggle_overlay: Option<ModKeyMappingRef>,
    pub focus_search: Option<ModKeyMappingRef>,
    pub recipe_back: Option<ModKeyMappingRef>,
}

/// One navigation entry in the Recipe View history stack.
pub struct RecipeViewPage {
    pub focus: Option<Focus>,
    /// `(category_index, Vec<recipe_index>)` into `JeiRegistry::categories` / `recipes_by_type`.
    pub tabs: Vec<(usize, Vec<usize>)>,
    pub active_tab: usize,
    pub page: usize,
}

/// Live state for JEI's `RecipesGui` (`mod_screen == Some("jei")`).
pub struct RecipeViewState {
    pub history: Vec<RecipeViewPage>,
    pub return_screen: Option<&'static str>,
    pub return_menu: Option<String>,
}

impl RecipeViewState {
    pub fn current(&self) -> Option<&RecipeViewPage> {
        self.history.last()
    }

    pub fn current_mut(&mut self) -> Option<&mut RecipeViewPage> {
        self.history.last_mut()
    }
}

/// A rendered slot hit-box on screen (used for hover tooltips and click/key lookup).
#[derive(Clone)]
struct SlotHit {
    rect: Rect2i,
    ingredient: TypedIngredient,
    source: SlotSource,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotSource {
    IngredientList,
    BookmarkList,
    RecipeSlot,
}

/// Mutable client-side JEI state.
pub struct JeiClientState {
    pub registry: JeiRegistry,
    pub search_text: String,
    pub search_query: SearchQuery,
    pub filtered_indices: Vec<usize>,
    pub overlay_enabled: bool,
    pub cheat_mode: bool,
    pub cheat_permitted: bool,
    pub item_page: usize,
    pub bookmark_page: usize,
    pub bookmarks: BookmarkList,
    pub bookmarks_path: Option<PathBuf>,
    pub search_widget: Option<ScreenWidgetId>,
    pub recipe_view: Option<RecipeViewState>,
    pub keys: KeyHandles,
    last_ingredient_layout: OverlayLayout,
    last_bookmark_layout: OverlayLayout,
    last_layout_key: Option<([i32; 2], Rect2i, Vec<Rect2i>)>,
    last_screen_size: [f32; 2],
    last_recipe_cards_per_page: usize,
    slot_hits: Vec<SlotHit>,
    hovered_slot: Option<SlotHit>,
    transfer_buttons: Vec<(Rect2i, RecipeTypeId, usize)>,
    plugins: Vec<Arc<dyn JeiPlugin>>,
}

impl Default for JeiClientState {
    fn default() -> Self {
        Self {
            registry: JeiRegistry::default(),
            search_text: String::new(),
            search_query: SearchQuery::parse(""),
            filtered_indices: Vec::new(),
            overlay_enabled: true,
            cheat_mode: false,
            cheat_permitted: false,
            item_page: 0,
            bookmark_page: 0,
            bookmarks: BookmarkList::default(),
            bookmarks_path: None,
            search_widget: None,
            recipe_view: None,
            keys: KeyHandles::default(),
            last_ingredient_layout: OverlayLayout::default(),
            last_bookmark_layout: OverlayLayout::default(),
            last_layout_key: None,
            last_screen_size: [640.0, 360.0],
            last_recipe_cards_per_page: 1,
            slot_hits: Vec::new(),
            hovered_slot: None,
            transfer_buttons: Vec::new(),
            plugins: Vec::new(),
        }
    }
}

static CLIENT_STATE: OnceLock<Mutex<JeiClientState>> = OnceLock::new();
static PAYLOAD_TOKENS: OnceLock<Mutex<PayloadTokens>> = OnceLock::new();
static COMPUTING_LAYOUT: AtomicBool = AtomicBool::new(false);
static NEEDS_REBUILD: AtomicBool = AtomicBool::new(false);

pub fn client_state() -> &'static Mutex<JeiClientState> {
    CLIENT_STATE.get_or_init(|| Mutex::new(JeiClientState::default()))
}

pub fn payload_tokens() -> &'static Mutex<PayloadTokens> {
    PAYLOAD_TOKENS.get_or_init(|| Mutex::new(PayloadTokens::default()))
}

/// Register JEI's key mappings, instance directory, and optional typed `Wire` payloads during `Hooks::register`.
pub fn register_controls_and_payloads(registrar: &mut dyn Registrar, ctx: &RegistrationContext) {
    if let Some(dir) = ctx.instance_dir().and_then(|d| d.to_path_buf())
        && let Ok(mut st) = client_state().lock()
    {
        st.bookmarks_path = Some(dir.join("config").join("jei").join("bookmarks.json"));
    }

    let cat_overlay = "key.category.jei.overlays";
    let cat_hover = "key.category.jei.mouse.hover";
    let cat_recipe = "key.category.jei.recipe.gui";

    registrar.register_key_mapping(
        KeyRegistration::new(KEY_SHOW_RECIPE, "key.keyboard.r")
            .label("key.jei.showRecipe")
            .category(cat_hover)
            .context(KeyConflictContext::Gui),
    );
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_SHOW_USES, "key.keyboard.u")
            .label("key.jei.showUses")
            .category(cat_hover)
            .context(KeyConflictContext::Gui),
    );
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_BOOKMARK, "key.keyboard.a")
            .label("key.jei.bookmark")
            .category(cat_hover)
            .context(KeyConflictContext::Gui),
    );
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_TOGGLE_OVERLAY, "key.keyboard.o")
            .label("key.jei.toggleOverlay")
            .modifiers(ClientModifiers::new(2))
            .category(cat_overlay)
            .context(KeyConflictContext::Gui),
    );
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_FOCUS_SEARCH, "key.keyboard.f")
            .label("key.jei.focusSearch")
            .modifiers(ClientModifiers::new(2))
            .category(cat_overlay)
            .context(KeyConflictContext::Gui),
    );
    registrar.register_key_mapping(
        KeyRegistration::new(KEY_RECIPE_BACK, "key.keyboard.backspace")
            .label("key.jei.recipeBack")
            .category(cat_recipe)
            .context(KeyConflictContext::Gui),
    );

    let mut handlers = registrar.payload_handlers();
    let mut payloads = handlers.registrar("1").optional();

    let cheat_perm_token = payloads.play_to_client_typed::<CheatPermission>(
        payload_id(CHEAT_PERMISSION_ID),
        |msg, _ctx| {
            if let Ok(mut st) = client_state().lock() {
                st.cheat_permitted = msg.has_permission;
                if !msg.has_permission {
                    st.cheat_mode = false;
                }
            }
            Ok(())
        },
    );
    let cheat_perm_for_req = cheat_perm_token.clone();

    let req_cheat_token = payloads.play_to_server_typed::<RequestCheatPermission>(
        payload_id(REQUEST_CHEAT_PERMISSION_ID),
        move |_msg, ctx| {
            let Ok(player) = ctx.player() else {
                return Ok(());
            };
            let Ok(host) = ctx.server_host() else {
                return Ok(());
            };
            let has_permission = player_can_cheat(host, player);
            let _ = cheat_perm_for_req.send(host, player, &CheatPermission { has_permission });
            Ok(())
        },
    );

    let give_token = payloads.play_to_server_typed::<GiveItemStack>(
        payload_id(GIVE_ITEM_STACK_ID),
        |msg, ctx| {
            let Ok(player) = ctx.player() else {
                return Ok(());
            };
            let Ok(host) = ctx.server_host() else {
                return Ok(());
            };
            let has_permission = player_can_cheat(host, player);
            let item_id = msg.stack.item().id(host);
            let max_stack = host.max_stack_size(msg.stack.item()).unwrap_or(64);
            let Some(validated) =
                validate_cheat_give(has_permission, &msg.stack, item_id, max_stack)
            else {
                return Ok(());
            };
            let _ = player.give_stack(host, validated);
            Ok(())
        },
    );

    if let Ok(mut tokens) = payload_tokens().lock() {
        tokens.request_cheat = Some(req_cheat_token);
        tokens.cheat_permission = Some(cheat_perm_token);
        tokens.give_item = Some(give_token);
    }
}

/// Vanilla cheat-mode permission check: operator level >= 2 (vanilla `/give`) or creative mode.
fn player_can_cheat(host: &dyn ServerHost, player: mod_api::PlayerRef) -> bool {
    player.permission_level(host).is_some_and(|lvl| lvl >= 2)
        || player.is_creative(host).unwrap_or(false)
}

/// Server-side cheat-mode give validator (`mezz.jei.common.util.ServerCommandUtil.executeGive`).
/// Refuses non-op survival clients, unregistered/air items, and zero-count stacks, and clamps
/// the stack count to `1..=max_stack_size`.
pub fn validate_cheat_give(
    has_permission: bool,
    stack: &mod_api::ItemStack,
    item_id: Option<&str>,
    max_stack_size: u32,
) -> Option<mod_api::ItemStack> {
    if !has_permission {
        return None;
    }
    let id = item_id?;
    if id.is_empty() || id == "minecraft:air" || stack.count() == 0 {
        return None;
    }
    let clamped_count = stack.count().min(max_stack_size.clamp(1, 99));
    let mut out = stack.clone();
    out.set_count(clamped_count).ok()?;
    Some(out)
}

/// Rebuild the JEI registry by posting [`RegisterJeiPluginsEvent`] through Sunrise's mod-event bus.
pub fn rebuild_registry(host: &mut dyn ClientHost) {
    let mut event = RegisterJeiPluginsEvent::new();
    // Prepend JEI's built-in vanilla plugin before dispatching to external add-on plugins.
    event.register(Arc::new(VanillaPlugin) as Arc<dyn JeiPlugin>);
    host.post(&mut event);

    let mut plugins = event.into_plugins();
    if let Some(pos) = plugins.iter().position(|p| p.plugin_uid() == "jei:vanilla")
        && pos != 0
    {
        let vanilla = plugins.remove(pos);
        plugins.insert(0, vanilla);
    }

    // Notify previously active plugins that the old runtime is going away (JEI `PluginCaller`).
    let old_plugins: Vec<Arc<dyn JeiPlugin>> = client_state()
        .lock()
        .ok()
        .map(|mut st| std::mem::take(&mut st.plugins))
        .unwrap_or_default();
    for plugin in &old_plugins {
        let uid = plugin.plugin_uid().to_owned();
        call_plugin(&uid, "on_runtime_unavailable", || {
            plugin.on_runtime_unavailable();
        });
    }

    let base_ingredients = collect_base_ingredients(host);
    let mut registry = JeiRegistry::build(host, base_ingredients, &plugins);

    // Populate vanilla workstation catalysts (needs host for ItemKey lookup).
    let mut vanilla_cats = CatalystRegistration::default();
    register_vanilla_catalysts(host, &mut vanilla_cats);
    for (rtype, cats) in vanilla_cats.catalysts {
        registry
            .catalysts_by_type
            .entry(rtype)
            .or_default()
            .extend(cats);
    }

    if let Ok(mut st) = client_state().lock() {
        st.registry = registry;
        st.plugins = plugins.clone();
        st.last_layout_key = None;
        if st.bookmarks.is_empty()
            && let Some(path) = st.bookmarks_path.clone()
        {
            st.bookmarks = BookmarkList::load_from_file(host, &path);
        }
        st.refilter();
    }

    for plugin in &plugins {
        let uid = plugin.plugin_uid().to_owned();
        call_plugin(&uid, "on_runtime_available", || {
            plugin.on_runtime_available();
        });
    }
}

/// Request cheat permission from the server on login.
pub fn request_cheat_permission(host: &mut dyn ClientHost) {
    let token = payload_tokens()
        .lock()
        .ok()
        .and_then(|t| t.request_cheat.clone());
    if let Some(tok) = token
        && host.has_channel(&payload_id(REQUEST_CHEAT_PERMISSION_ID))
    {
        let _ = tok.send(host, &RequestCheatPermission);
    }
}

/// Clear live world/session state on logout or client stop.
pub fn clear_runtime_state(host: &dyn ClientHost) {
    let active_plugins: Vec<Arc<dyn JeiPlugin>> = if let Ok(mut st) = client_state().lock() {
        if let Some(path) = &st.bookmarks_path {
            let _ = st.bookmarks.save_to_file(host, path);
        }
        st.registry = JeiRegistry::default();
        st.filtered_indices.clear();
        st.recipe_view = None;
        st.search_widget = None;
        st.cheat_permitted = false;
        st.cheat_mode = false;
        st.slot_hits.clear();
        st.hovered_slot = None;
        st.transfer_buttons.clear();
        st.last_layout_key = None;
        std::mem::take(&mut st.plugins)
    } else {
        Vec::new()
    };
    for plugin in &active_plugins {
        let uid = plugin.plugin_uid().to_owned();
        call_plugin(&uid, "on_runtime_unavailable", || {
            plugin.on_runtime_unavailable();
        });
    }
}

impl JeiClientState {
    pub fn refilter(&mut self) {
        self.search_query = SearchQuery::parse(&self.search_text);
        self.filtered_indices = self.registry.filter_ingredients(&self.search_query);
        self.item_page = 0;
    }

    pub fn set_search_text(&mut self, text: &str) {
        if self.search_text != text {
            self.search_text = text.to_owned();
            self.refilter();
        }
    }
}

/// Whether the given screen should display the JEI ingredient & bookmark overlays.
/// Matches every container screen (JEI `AbstractContainerScreen`), inventory, creative,
/// and JEI's own Recipe View screen.
pub fn is_jei_overlay_screen(screen: &ScreenView<'_>) -> bool {
    screen.menu.is_some()
        || screen.slots > 0
        || matches!(screen.id, "inventory" | "creative")
        || screen.mod_screen == Some(MOD_ID)
}

fn collect_exclusions(host: &dyn ClientHost, screen: &ScreenView<'_>) -> Vec<Rect2i> {
    COMPUTING_LAYOUT.store(true, Ordering::Release);
    let mut exclusions: Vec<Rect2i> = host
        .screen_exclusion()
        .into_iter()
        .map(Rect2i::from_f32)
        .collect();
    COMPUTING_LAYOUT.store(false, Ordering::Release);
    // Include extra areas from registered `GuiContainerHandler` plugins (isolated via `PluginCaller`).
    let handlers: Vec<Arc<dyn crate::api::GuiContainerHandler>> = client_state()
        .lock()
        .ok()
        .map(|st| matching_gui_handlers(&st.registry, screen))
        .unwrap_or_default();
    for handler in handlers {
        if let Some(areas) =
            call_plugin("gui_handler", "extra_areas", || handler.extra_areas(screen))
        {
            exclusions.extend(areas);
        }
    }
    exclusions
}

fn matching_gui_handlers(
    registry: &JeiRegistry,
    screen: &ScreenView<'_>,
) -> Vec<Arc<dyn crate::api::GuiContainerHandler>> {
    let mut out = Vec::new();
    if let Some(menu) = screen.menu
        && let Some(list) = registry.gui_handlers.get(menu)
    {
        out.extend(list.iter().cloned());
    }
    if let Some(list) = registry.gui_handlers.get(screen.id) {
        out.extend(list.iter().cloned());
    }
    out
}

fn compute_layouts(
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    screen_size: [f32; 2],
) -> (OverlayLayout, OverlayLayout) {
    let size_i32 = [screen_size[0] as i32, screen_size[1] as i32];
    let window_rect = if screen.mod_screen == Some(MOD_ID) {
        let gui = RecipeGuiLayout::compute(size_i32, 1, 0, 140, 64);
        gui.full_window_rect()
    } else {
        Rect2i::from_f32(screen.rect)
    };
    let exclusions = collect_exclusions(host, screen);
    if let Ok(st) = client_state().lock()
        && let Some((k_size, k_win, k_excl)) = &st.last_layout_key
        && *k_size == size_i32
        && *k_win == window_rect
        && *k_excl == exclusions
    {
        return (
            st.last_ingredient_layout.clone(),
            st.last_bookmark_layout.clone(),
        );
    }
    let right = OverlayLayout::compute_ingredient_list(
        window_rect,
        size_i32,
        &exclusions,
        DEFAULT_MAX_COLUMNS,
        false,
    );
    let left = OverlayLayout::compute_bookmark_list(
        window_rect,
        size_i32,
        &exclusions,
        DEFAULT_MAX_COLUMNS,
    );
    if let Ok(mut st) = client_state().lock() {
        st.last_layout_key = Some((size_i32, window_rect, exclusions));
        st.last_ingredient_layout = right.clone();
        st.last_bookmark_layout = left.clone();
    }
    (right, left)
}

/// Mark the registry for rebuild on the next mutable client tick (e.g. after resource reload).
pub fn mark_needs_rebuild() {
    NEEDS_REBUILD.store(true, Ordering::Release);
}

/// Consume the pending rebuild flag on `client_tick_post`.
pub fn take_needs_rebuild() -> bool {
    NEEDS_REBUILD.swap(false, Ordering::AcqRel)
}

/// Mount the JEI search box in `screen_init_post`.
pub fn on_screen_init_post(
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    widgets: &mut dyn ScreenWidgets,
) {
    if !is_jei_overlay_screen(screen) {
        if let Ok(mut st) = client_state().lock() {
            st.search_widget = None;
        }
        return;
    }
    let (overlay_enabled, search_text, last_size) = match client_state().lock() {
        Ok(st) => (
            st.overlay_enabled,
            st.search_text.clone(),
            st.last_screen_size,
        ),
        Err(_) => return,
    };
    // Infer the true GUI viewport size from a centered container panel before the first frame draws.
    let gui_size = if matches!(screen.id, "inventory" | "creative")
        && screen.rect[0] > 0.0
        && screen.rect[1] > 0.0
    {
        [
            screen.rect[0] * 2.0 + screen.rect[2],
            screen.rect[1] * 2.0 + screen.rect[3],
        ]
    } else {
        last_size
    };
    let (right, left) = compute_layouts(host, screen, gui_size);
    let sr = right.search_box;
    if sr.width <= 0 || sr.height <= 0 {
        return;
    }
    let field = TextField::new(
        [sr.x as f32, sr.y as f32, sr.width as f32, sr.height as f32],
        256,
    )
    .value(search_text)
    .hint(Text::translate("gui.jei.search", Vec::new()))
    .visible(overlay_enabled)
    .on_change(|value, _host| {
        if let Ok(mut st) = client_state().lock() {
            st.set_search_text(value);
        }
    });
    let id = widgets.add_text_field(field);
    if let Ok(mut st) = client_state().lock() {
        st.search_widget = Some(id);
        st.last_ingredient_layout = right;
        st.last_bookmark_layout = left;
    }
}

pub fn on_screen_closing(screen: &ScreenView<'_>) {
    if let Ok(mut st) = client_state().lock() {
        st.search_widget = None;
        st.slot_hits.clear();
        st.hovered_slot = None;
        if screen.mod_screen == Some(MOD_ID) {
            st.recipe_view = None;
        }
    }
}

pub fn on_screen_exclusion_areas(
    _host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    areas: &mut Vec<[f32; 4]>,
) {
    if COMPUTING_LAYOUT.load(Ordering::Acquire) || !is_jei_overlay_screen(screen) {
        return;
    }
    let Ok(st) = client_state().lock() else {
        return;
    };
    if !st.overlay_enabled {
        return;
    }
    if st.last_ingredient_layout.has_room && !st.last_ingredient_layout.overlay_area.is_empty() {
        areas.push(st.last_ingredient_layout.overlay_area.to_f32());
    }
    if !st.bookmarks.is_empty()
        && st.last_bookmark_layout.has_room
        && !st.last_bookmark_layout.overlay_area.is_empty()
    {
        areas.push(st.last_bookmark_layout.overlay_area.to_f32());
    }
}

pub fn on_render_inventory_mob_effects(
    screen: &ScreenView<'_>,
    available_space: i32,
    compact: &mut bool,
) {
    if !is_jei_overlay_screen(screen) {
        return;
    }
    if let Ok(st) = client_state().lock()
        && st.overlay_enabled
        && available_space < 240
    {
        *compact = true;
    }
}

/// Draw the JEI overlay in `screen_render_foreground` (before carried stack & tooltips).
pub fn on_screen_render_foreground(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
) {
    if !is_jei_overlay_screen(screen) || screen.mod_screen == Some(MOD_ID) {
        return;
    }
    draw_jei_overlay(host, draw, screen, true);
}

/// Draw the Recipe View screen (`mod_screen == Some("jei")`) and hover tooltips in `screen_render_post`.
pub fn on_screen_render_post(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
) {
    if screen.mod_screen == Some(MOD_ID) {
        draw_recipe_view_screen(host, draw, screen);
        draw_jei_overlay(host, draw, screen, false);
    }
    if is_jei_overlay_screen(screen) {
        draw_hovered_tooltip(host, draw, screen);
    }
}

fn draw_jei_overlay(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
    clear_hits: bool,
) {
    let size = draw.size();
    let overlay_enabled = match client_state().lock() {
        Ok(mut st) => {
            st.last_screen_size = size;
            if clear_hits {
                st.slot_hits.clear();
                st.hovered_slot = None;
            }
            st.overlay_enabled
        }
        Err(_) => return,
    };
    if !overlay_enabled {
        return;
    }
    // Compute/refresh layouts BEFORE locking `client_state` because `host.screen_exclusion()`
    // dispatches `Hooks::screen_exclusion_areas` (which locks `client_state`).
    let (right, left) = compute_layouts(host, screen, size);
    let Ok(mut st) = client_state().lock() else {
        return;
    };

    let mouse_x = screen.mouse[0];
    let mouse_y = screen.mouse[1];

    // 1. Ingredient list panel (right side).
    if right.has_room {
        let total_pages = right.page_count(st.filtered_indices.len());
        if st.item_page >= total_pages {
            st.item_page = total_pages - 1;
        }
        let start = st.item_page * right.slots.len().max(1);

        draw_panel(draw, right.overlay_area);
        draw_header_bar(
            draw,
            HeaderBar {
                rect: right.nav_bar,
                prev: right.prev_button,
                next: right.next_button,
                page: st.item_page + 1,
                total_pages,
                mouse: [mouse_x, mouse_y],
            },
        );
        let mut hovered_hit = None;
        for (slot_idx, slot_rect) in right.slots.iter().enumerate() {
            let Some(&ing_idx) = st.filtered_indices.get(start + slot_idx) else {
                break;
            };
            let Some((ing, _)) = st.registry.ingredients.get(ing_idx) else {
                continue;
            };
            let hovered = slot_rect.contains(mouse_x, mouse_y);
            draw_ingredient_slot(
                host,
                draw,
                *slot_rect,
                ing,
                &st.registry.ingredient_handlers,
                hovered,
                SlotBg::None,
            );
            if hovered {
                hovered_hit = Some(SlotHit {
                    rect: *slot_rect,
                    ingredient: ing.clone(),
                    source: SlotSource::IngredientList,
                });
            }
        }
        if hovered_hit.is_some() {
            st.hovered_slot = hovered_hit;
        }
    }

    // Config / cheat-mode toggle button (bottom-right).
    if !right.config_button.is_empty() {
        let cb = right.config_button;
        let hovered = cb.contains(mouse_x, mouse_y);
        let bg = if st.cheat_mode {
            COLOR_BUTTON_CHEAT
        } else if hovered {
            COLOR_BUTTON_HOVER
        } else {
            COLOR_BUTTON_BG
        };
        draw.fill(cb.to_f32(), bg);
        draw_border(draw, cb, COLOR_PANEL_BORDER);
        let glyph = if st.cheat_mode { "!" } else { "*" };
        draw.text(
            glyph,
            [(cb.x + 6) as f32, (cb.y + 6) as f32],
            COLOR_TEXT_WHITE,
            true,
        );
    }

    // 2. Bookmarks panel (left side).
    if !st.bookmarks.is_empty() && left.has_room {
        let bm_pages = left.page_count(st.bookmarks.entries().len());
        if st.bookmark_page >= bm_pages {
            st.bookmark_page = bm_pages - 1;
        }
        let bm_start = st.bookmark_page * left.slots.len().max(1);
        draw_panel(draw, left.overlay_area);
        draw_header_bar(
            draw,
            HeaderBar {
                rect: left.nav_bar,
                prev: left.prev_button,
                next: left.next_button,
                page: st.bookmark_page + 1,
                total_pages: bm_pages,
                mouse: [mouse_x, mouse_y],
            },
        );
        let mut hovered_hit = None;
        for (slot_idx, slot_rect) in left.slots.iter().enumerate() {
            let Some(entry) = st.bookmarks.entries().get(bm_start + slot_idx) else {
                break;
            };
            let ing = entry.display_ingredient();
            let hovered = slot_rect.contains(mouse_x, mouse_y);
            draw_ingredient_slot(
                host,
                draw,
                *slot_rect,
                ing,
                &st.registry.ingredient_handlers,
                hovered,
                SlotBg::None,
            );
            if hovered {
                hovered_hit = Some(SlotHit {
                    rect: *slot_rect,
                    ingredient: ing.clone(),
                    source: SlotSource::BookmarkList,
                });
            }
        }
        if hovered_hit.is_some() {
            st.hovered_slot = hovered_hit;
        }
    }
}

fn draw_recipe_view_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
) {
    let size = draw.size();
    let size_i32 = [size[0] as i32, size[1] as i32];
    let mouse_x = screen.mouse[0];
    let mouse_y = screen.mouse[1];

    // Dim backdrop.
    draw.fill([0.0, 0.0, size[0], size[1]], 0x99000000);

    let Ok(mut st) = client_state().lock() else {
        return;
    };
    st.slot_hits.clear();
    st.hovered_slot = None;
    st.transfer_buttons.clear();

    let Some((cat_idx, recipe_indices, tab_count, active_tab_idx, page, tab_cat_indices)) = st
        .recipe_view
        .as_ref()
        .and_then(|v| v.current())
        .and_then(|cur| {
            let (cat_idx, recipes) = cur.tabs.get(cur.active_tab)?;
            let tab_cats: Vec<usize> = cur.tabs.iter().map(|(c, _)| *c).collect();
            Some((
                *cat_idx,
                recipes.clone(),
                cur.tabs.len(),
                cur.active_tab,
                cur.page,
                tab_cats,
            ))
        })
    else {
        let gui = RecipeGuiLayout::compute(size_i32, 0, 0, 140, 64);
        draw_panel(draw, gui.panel);
        let empty_msg = host.text_string(&Text::translate(
            "jei.message.missing.recipes.from.server",
            Vec::new(),
        ));
        draw.text(
            &empty_msg,
            [(gui.panel.x + 12) as f32, (gui.panel.y + 16) as f32],
            COLOR_TEXT_MUTED,
            true,
        );
        return;
    };

    let Some(active_category) = st.registry.categories.get(cat_idx).cloned() else {
        return;
    };
    let rtype = active_category.recipe_type();
    let catalysts = st
        .registry
        .catalysts_by_type
        .get(&rtype)
        .cloned()
        .unwrap_or_default();
    let gui = RecipeGuiLayout::compute(
        size_i32,
        tab_count,
        catalysts.len(),
        active_category.width(),
        active_category.height(),
    );

    // 1. Category tabs along the top.
    for (idx, (tab_cat_idx, rect)) in tab_cat_indices.iter().zip(gui.tabs.iter()).enumerate() {
        let active = idx == active_tab_idx;
        let bg = if active {
            COLOR_TAB_ACTIVE
        } else if rect.contains(mouse_x, mouse_y) {
            COLOR_BUTTON_HOVER
        } else {
            COLOR_TAB_INACTIVE
        };
        draw.fill(rect.to_f32(), bg);
        draw_border(draw, *rect, COLOR_PANEL_BORDER);
        if let Some(cat) = st.registry.categories.get(*tab_cat_idx)
            && let Some(icon) = cat.icon()
        {
            match icon {
                CategoryIcon::Ingredient(ing) => {
                    let icon_rect = Rect2i::new(rect.x + 3, rect.y + 3, 18, 18);
                    draw_ingredient_slot(
                        host,
                        draw,
                        icon_rect,
                        &ing,
                        &st.registry.ingredient_handlers,
                        false,
                        SlotBg::None,
                    );
                }
                CategoryIcon::Sprite(sprite) => {
                    draw.sprite(
                        &sprite,
                        [0.0, 0.0, 16.0, 16.0],
                        [(rect.x + 4) as f32, (rect.y + 4) as f32, 16.0, 16.0],
                        None,
                    );
                }
            }
        }
    }

    // 2. Left catalyst column.
    let mut recipe_hits = Vec::new();
    if !gui.catalyst_panel.is_empty() {
        draw_panel(draw, gui.catalyst_panel);
        for (cat_ing, slot_rect) in catalysts.iter().zip(gui.catalyst_slots.iter()) {
            let hovered = slot_rect.contains(mouse_x, mouse_y);
            draw_ingredient_slot(
                host,
                draw,
                *slot_rect,
                cat_ing,
                &st.registry.ingredient_handlers,
                hovered,
                SlotBg::Normal,
            );
            let hit = SlotHit {
                rect: *slot_rect,
                ingredient: cat_ing.clone(),
                source: SlotSource::RecipeSlot,
            };
            if hovered {
                st.hovered_slot = Some(hit.clone());
            }
            recipe_hits.push(hit);
        }
    }

    // 3. Main recipe panel.
    draw_panel(draw, gui.panel);

    // Category title header.
    let title = host.text_string(&active_category.title());
    let title_w = draw.text_width(&title);
    draw.text(
        &title,
        [
            gui.panel.x as f32 + (gui.panel.width as f32 - title_w) * 0.5,
            (gui.panel.y + 8) as f32,
        ],
        COLOR_TEXT_WHITE,
        true,
    );

    // Back button.
    let back_hover = gui.back_button.contains(mouse_x, mouse_y);
    draw.fill(
        gui.back_button.to_f32(),
        if back_hover {
            COLOR_BUTTON_HOVER
        } else {
            COLOR_BUTTON_BG
        },
    );
    draw.text(
        "<",
        [
            (gui.back_button.x + 5) as f32,
            (gui.back_button.y + 4) as f32,
        ],
        COLOR_TEXT_WHITE,
        true,
    );

    // Footer pagination.
    let cards_per_page = gui.recipe_cards.len().max(1);
    st.last_recipe_cards_per_page = cards_per_page;
    let total_pages = recipe_indices.len().div_ceil(cards_per_page).max(1);
    let page = page.min(total_pages - 1);
    let footer_bar = Rect2i::new(
        gui.panel.x + 6,
        gui.panel.bottom() - 20,
        gui.panel.width - 12,
        16,
    );
    draw_header_bar(
        draw,
        HeaderBar {
            rect: footer_bar,
            prev: gui.prev_page_button,
            next: gui.next_page_button,
            page: page + 1,
            total_pages,
            mouse: [mouse_x, mouse_y],
        },
    );

    // 4. Recipe cards.
    let return_menu = st.recipe_view.as_ref().and_then(|v| v.return_menu.clone());
    let has_transfer = st
        .registry
        .transfer_handlers
        .iter()
        .any(|h| h.recipe_type() == rtype && h.menu_type() == return_menu.as_deref());
    let mut new_hovered = None;
    let mut new_transfer_buttons = Vec::new();
    if let Some(all_recipes) = st.registry.recipes_by_type.get(&rtype) {
        for (card_i, card_rect) in gui.recipe_cards.iter().enumerate() {
            let Some(&rec_idx) = recipe_indices.get(page * cards_per_page + card_i) else {
                break;
            };
            let Some(indexed) = all_recipes.get(rec_idx) else {
                continue;
            };
            draw.fill(card_rect.to_f32(), 0x44101014);
            draw_border(draw, *card_rect, 0x6644444E);

            let rx = card_rect.x;
            let ry = card_rect.y;
            for slot in &indexed.layout.slots {
                let slot_rect = Rect2i::new(rx + slot.x, ry + slot.y, 18, 18);
                let hovered = slot_rect.contains(mouse_x, mouse_y);
                let is_output = slot.role == RecipeIngredientRole::Output;
                if let Some(ing) = slot_display_ingredient(slot, host) {
                    draw_ingredient_slot(
                        host,
                        draw,
                        slot_rect,
                        &ing,
                        &st.registry.ingredient_handlers,
                        hovered,
                        if is_output {
                            SlotBg::Output
                        } else {
                            SlotBg::Normal
                        },
                    );
                    let hit = SlotHit {
                        rect: slot_rect,
                        ingredient: ing,
                        source: SlotSource::RecipeSlot,
                    };
                    if hovered {
                        new_hovered = Some(hit.clone());
                    }
                    recipe_hits.push(hit);
                } else {
                    draw.fill(
                        slot_rect.to_f32(),
                        if is_output {
                            COLOR_SLOT_OUTPUT_BG
                        } else {
                            COLOR_SLOT_BG
                        },
                    );
                }
            }
            let gui_ticks = (host.millis() / 50) as i32;
            call_plugin(&rtype.0, "category_draw", || {
                active_category.draw(
                    &indexed.recipe,
                    &indexed.layout.slots,
                    draw,
                    [rx as f32, ry as f32],
                    [mouse_x - rx as f32, mouse_y - ry as f32],
                    gui_ticks,
                );
            });
            if has_transfer {
                let btn = Rect2i::new(card_rect.right() - 15, card_rect.bottom() - 15, 13, 13);
                let btn_hover = btn.contains(mouse_x, mouse_y);
                draw.fill(
                    btn.to_f32(),
                    if btn_hover {
                        COLOR_BUTTON_HOVER
                    } else {
                        COLOR_BUTTON_BG
                    },
                );
                draw_border(draw, btn, COLOR_PANEL_BORDER);
                draw.text(
                    "+",
                    [(btn.x + 4) as f32, (btn.y + 3) as f32],
                    COLOR_TEXT_WHITE,
                    true,
                );
                new_transfer_buttons.push((btn, rtype.clone(), rec_idx));
            }
        }
    }
    if new_hovered.is_some() {
        st.hovered_slot = new_hovered;
    }
    st.transfer_buttons = new_transfer_buttons;
    st.slot_hits.extend(recipe_hits);
}

fn slot_display_ingredient(slot: &RecipeSlot, host: &dyn ClientHost) -> Option<TypedIngredient> {
    if slot.ingredients.is_empty() {
        return None;
    }
    let idx = if slot.ingredients.len() == 1 {
        0
    } else {
        ((host.millis() / 1000) as usize) % slot.ingredients.len()
    };
    slot.ingredients.get(idx).cloned()
}

fn draw_hovered_tooltip(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
) {
    let hovered = client_state()
        .lock()
        .ok()
        .and_then(|st| st.hovered_slot.clone().map(|h| (h, st.cheat_mode)));
    let Some((hit, cheat_mode)) = hovered else {
        return;
    };
    let mut lines: Vec<Text> = Vec::new();
    match &hit.ingredient {
        TypedIngredient::Item(stack) => {
            let name = host
                .hover_name(stack)
                .unwrap_or_else(|_| Text::literal(hit.ingredient.resource_id(host)));
            let mod_id = hit.ingredient.mod_id(host);
            let loaded_mods = host.mods();
            let mod_name = loaded_mods
                .display_name(&mod_id)
                .unwrap_or(&mod_id)
                .to_owned();
            lines.push(name);
            lines.push(Text::literal(mod_name));
        }
        TypedIngredient::Fluid(fluid) => {
            let fid = fluid_identity_id(host, &fluid.fluid);
            let mod_id = crate::api::ingredient::namespace_of(&fid);
            let loaded_mods = host.mods();
            lines.push(Text::literal(host.fluid_name(&fid)));
            lines.push(Text::literal(format!("{} mB", fluid.amount)));
            lines.push(Text::literal(
                loaded_mods
                    .display_name(mod_id)
                    .unwrap_or(mod_id)
                    .to_owned(),
            ));
        }
        TypedIngredient::Custom(c) => {
            let custom_lines = client_state().lock().ok().and_then(|st| {
                let handler = st.registry.ingredient_handlers.get(&c.type_id)?.clone();
                drop(st);
                call_plugin(&c.type_id.0, "tooltip_lines", || handler.tooltip_lines(c))
            });
            if let Some(custom_lines) = custom_lines
                && !custom_lines.is_empty()
            {
                lines.extend(custom_lines);
            } else {
                lines.push(c.display_name.clone());
            }
            let loaded_mods = host.mods();
            lines.push(Text::literal(
                loaded_mods
                    .display_name(&c.mod_id)
                    .unwrap_or(&c.mod_id)
                    .to_owned(),
            ));
        }
    }
    if cheat_mode && hit.source != SlotSource::RecipeSlot {
        lines.push(Text::translate(
            "jei.tooltip.cheat.mode.button.enabled",
            Vec::new(),
        ));
    }
    let _ = draw.gui_tooltip(&lines, screen.mouse);
}

fn draw_panel(draw: &mut dyn DrawContext, rect: Rect2i) {
    draw.fill(rect.to_f32(), COLOR_PANEL_BG);
    draw_border(draw, rect, COLOR_PANEL_BORDER);
}

fn draw_border(draw: &mut dyn DrawContext, rect: Rect2i, color: u32) {
    let [x, y, w, h] = rect.to_f32();
    draw.fill([x, y, w, 1.0], color);
    draw.fill([x, y + h - 1.0, w, 1.0], color);
    draw.fill([x, y, 1.0, h], color);
    draw.fill([x + w - 1.0, y, 1.0, h], color);
}

struct HeaderBar {
    rect: Rect2i,
    prev: Rect2i,
    next: Rect2i,
    page: usize,
    total_pages: usize,
    mouse: [f32; 2],
}

fn draw_header_bar(draw: &mut dyn DrawContext, bar: HeaderBar) {
    let [mouse_x, mouse_y] = bar.mouse;
    draw.fill(bar.rect.to_f32(), COLOR_HEADER_BG);
    draw.fill(
        bar.prev.to_f32(),
        if bar.prev.contains(mouse_x, mouse_y) {
            COLOR_BUTTON_HOVER
        } else {
            COLOR_BUTTON_BG
        },
    );
    draw.fill(
        bar.next.to_f32(),
        if bar.next.contains(mouse_x, mouse_y) {
            COLOR_BUTTON_HOVER
        } else {
            COLOR_BUTTON_BG
        },
    );
    draw.text(
        "<",
        [(bar.prev.x + 5) as f32, (bar.prev.y + 4) as f32],
        COLOR_TEXT_WHITE,
        true,
    );
    draw.text(
        ">",
        [(bar.next.x + 5) as f32, (bar.next.y + 4) as f32],
        COLOR_TEXT_WHITE,
        true,
    );
    let label = format!("{}/{}", bar.page, bar.total_pages);
    let lw = draw.text_width(&label);
    draw.text(
        &label,
        [
            bar.rect.x as f32 + (bar.rect.width as f32 - lw) * 0.5,
            (bar.rect.y + 5) as f32,
        ],
        COLOR_TEXT_WHITE,
        true,
    );
}

#[derive(Clone, Copy)]
enum SlotBg {
    None,
    Normal,
    Output,
}

/// Draw a single ingredient slot.
///
/// Mirrors Java JEI's `IngredientGrid`: under its default `IngredientGridBackgroundStyle.NONE`
/// (only `GRID` draws a background per slot) the ingredient list and bookmark list draw only the
/// ingredient and hover highlight (`SlotBg::None`), while recipe slots and catalysts draw a slot
/// background (`SlotBg::Normal` / `SlotBg::Output`). A stack with no damage and no components
/// takes the plain item path, which draws what `item_stack` draws for it.
fn draw_ingredient_slot(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    rect: Rect2i,
    ingredient: &TypedIngredient,
    handlers: &HashMap<crate::api::IngredientTypeId, Arc<dyn crate::api::IngredientTypeHandler>>,
    hovered: bool,
    bg: SlotBg,
) {
    match bg {
        SlotBg::None => {}
        SlotBg::Normal => draw.fill(rect.to_f32(), COLOR_SLOT_BG),
        SlotBg::Output => draw.fill(rect.to_f32(), COLOR_SLOT_OUTPUT_BG),
    }
    let at = [(rect.x + 1) as f32, (rect.y + 1) as f32];
    match ingredient {
        TypedIngredient::Item(stack) => {
            if stack.count() > 1 {
                let text = stack.count().to_string();
                draw.gui_draw_item_with(stack, at, Some(&text));
            } else if stack.damage() == 0 && stack.components().is_none() {
                draw.item(stack.item(), at, 16.0);
            } else {
                draw.item_stack(stack, at, 16.0);
            }
        }
        TypedIngredient::Fluid(fluid) => {
            let fid = fluid_identity_id(host, &fluid.fluid);
            draw.fluid(&fid, at, 16.0);
        }
        TypedIngredient::Custom(custom) => {
            if let Some(handler) = handlers.get(&custom.type_id) {
                call_plugin(&custom.type_id.0, "ingredient_draw", || {
                    handler.draw(draw, custom, at, 16.0);
                });
            } else {
                draw.fill([at[0] + 2.0, at[1] + 2.0, 12.0, 12.0], COLOR_TEXT_MOD);
            }
        }
    }
    if hovered {
        draw.fill(rect.to_f32(), COLOR_SLOT_HOVER);
    }
}

/// Open the JEI Recipe View screen for a given focus (Recipe or Uses).
pub fn open_focus(
    host: &mut dyn ClientHost,
    focus: Focus,
    current_screen: &'static str,
    current_menu: Option<&str>,
) -> bool {
    let tabs = {
        let Ok(st) = client_state().lock() else {
            return false;
        };
        st.registry.lookup(host, Some(&focus))
    };
    open_recipe_tabs(host, Some(focus), tabs, current_screen, current_menu)
}

/// Open the JEI Recipe View screen for a specific list of recipe categories (e.g. from a
/// [`crate::api::ClickableArea`]).
pub fn open_categories(
    host: &mut dyn ClientHost,
    recipe_types: &[RecipeTypeId],
    current_screen: &'static str,
    current_menu: Option<&str>,
) -> bool {
    let tabs = {
        let Ok(st) = client_state().lock() else {
            return false;
        };
        st.registry.lookup_categories(recipe_types)
    };
    open_recipe_tabs(host, None, tabs, current_screen, current_menu)
}

fn open_recipe_tabs(
    host: &mut dyn ClientHost,
    focus: Option<Focus>,
    tabs: Vec<(usize, Vec<usize>)>,
    current_screen: &'static str,
    current_menu: Option<&str>,
) -> bool {
    if tabs.is_empty() {
        return false;
    }
    let page = RecipeViewPage {
        focus,
        tabs,
        active_tab: 0,
        page: 0,
    };
    if let Ok(mut st) = client_state().lock() {
        match &mut st.recipe_view {
            Some(view) => view.history.push(page),
            None => {
                st.recipe_view = Some(RecipeViewState {
                    history: vec![page],
                    return_screen: Some(current_screen),
                    return_menu: current_menu.map(str::to_owned),
                });
            }
        }
    }
    if host.mod_screen() != Some(MOD_ID) {
        host.mod_screen_open(MOD_ID)
    } else {
        true
    }
}

/// Handle `screen_key_pressed_pre`.
pub fn on_screen_key_pressed_pre(
    host: &mut dyn ClientHost,
    screen: &ScreenView<'_>,
    key: &str,
    modifiers: u32,
    canceled: &mut bool,
) {
    if !is_jei_overlay_screen(screen) {
        return;
    }

    let mods = ClientModifiers::new(modifiers);

    // Ctrl+O toggles the overlay even while typing.
    if matches_key(
        host,
        KEY_TOGGLE_OVERLAY,
        key,
        mods,
        ("key.keyboard.o", true),
    ) {
        if let Ok(mut st) = client_state().lock() {
            st.overlay_enabled = !st.overlay_enabled;
            let visible = st.overlay_enabled;
            let widget = st.search_widget;
            drop(st);
            if let Some(id) = widget
                && let Some(widgets) = host.screen_widgets()
            {
                widgets.set_visible(id, visible);
            }
        }
        *canceled = true;
        return;
    }

    // Ctrl+F focuses the search box.
    if matches_key(host, KEY_FOCUS_SEARCH, key, mods, ("key.keyboard.f", true)) {
        let widget = client_state().lock().ok().and_then(|st| st.search_widget);
        if let Some(id) = widget
            && let Some(widgets) = host.screen_widgets()
        {
            widgets.set_initial_focus(id);
            *canceled = true;
        }
        return;
    }

    // Do not hijack letter keys while typing in the search field or another EditBox.
    if host.is_input_captured() {
        if key == "key.keyboard.escape" && screen.mod_screen == Some(MOD_ID) {
            host.mod_screen_close(MOD_ID);
            *canceled = true;
        }
        return;
    }

    // Backspace goes back in recipe view history.
    if screen.mod_screen == Some(MOD_ID)
        && matches_key(
            host,
            KEY_RECIPE_BACK,
            key,
            mods,
            ("key.keyboard.backspace", false),
        )
    {
        let should_close = if let Ok(mut st) = client_state().lock() {
            if let Some(view) = &mut st.recipe_view {
                if view.history.len() > 1 {
                    view.history.pop();
                    false
                } else {
                    true
                }
            } else {
                true
            }
        } else {
            false
        };
        if should_close {
            host.mod_screen_close(MOD_ID);
        }
        *canceled = true;
        return;
    }

    // Resolve the ingredient under the mouse (JEI slot, plugin handler, or vanilla container slot).
    let hovered_ing = hovered_ingredient_at(host, screen, screen.mouse);

    if !mods.control() && matches_key(host, KEY_SHOW_RECIPE, key, mods, ("key.keyboard.r", false)) {
        if let Some(ing) = hovered_ing
            && open_focus(host, Focus::output(ing), screen.id, screen.menu)
        {
            *canceled = true;
        }
        return;
    }

    if !mods.control() && matches_key(host, KEY_SHOW_USES, key, mods, ("key.keyboard.u", false)) {
        if let Some(ing) = hovered_ing
            && open_focus(host, Focus::input(ing), screen.id, screen.menu)
        {
            *canceled = true;
        }
        return;
    }

    if !mods.control()
        && matches_key(host, KEY_BOOKMARK, key, mods, ("key.keyboard.a", false))
        && let Some(ing) = hovered_ing
        && let Ok(mut st) = client_state().lock()
    {
        let st = &mut *st;
        st.bookmarks
            .toggle(host, BookmarkEntry::Ingredient(ing), &st.registry.subtypes);
        if let Some(path) = &st.bookmarks_path {
            let _ = st.bookmarks.save_to_file(host, path);
        }
        *canceled = true;
    }
}

fn matches_key(
    host: &dyn ClientHost,
    id: &str,
    pressed_key: &str,
    pressed_mods: ClientModifiers,
    fallback: (&str, bool),
) -> bool {
    if let Ok(handle) = host.mod_key_mapping(MOD_ID, id)
        && let Ok((bound_key, bound_mods)) = handle.binding(host)
    {
        return bound_key == pressed_key
            && (pressed_mods.bits & bound_mods.bits) == bound_mods.bits
            && (bound_mods.bits != 0 || !pressed_mods.control());
    }
    pressed_key == fallback.0 && pressed_mods.control() == fallback.1
}

fn slot_hit_in_state(st: &JeiClientState, mx: f32, my: f32) -> Option<SlotHit> {
    if let Some(hit) = st.slot_hits.iter().find(|h| h.rect.contains(mx, my)) {
        return Some(hit.clone());
    }
    if st.overlay_enabled && st.last_ingredient_layout.has_room {
        let start = st.item_page * st.last_ingredient_layout.slots.len().max(1);
        for (slot_idx, slot_rect) in st.last_ingredient_layout.slots.iter().enumerate() {
            if slot_rect.contains(mx, my)
                && let Some(&ing_idx) = st.filtered_indices.get(start + slot_idx)
                && let Some((ing, _)) = st.registry.ingredients.get(ing_idx)
            {
                return Some(SlotHit {
                    rect: *slot_rect,
                    ingredient: ing.clone(),
                    source: SlotSource::IngredientList,
                });
            }
        }
    }
    if st.overlay_enabled && !st.bookmarks.is_empty() && st.last_bookmark_layout.has_room {
        let start = st.bookmark_page * st.last_bookmark_layout.slots.len().max(1);
        for (slot_idx, slot_rect) in st.last_bookmark_layout.slots.iter().enumerate() {
            if slot_rect.contains(mx, my)
                && let Some(entry) = st.bookmarks.entries().get(start + slot_idx)
            {
                return Some(SlotHit {
                    rect: *slot_rect,
                    ingredient: entry.display_ingredient().clone(),
                    source: SlotSource::BookmarkList,
                });
            }
        }
    }
    None
}

fn hovered_ingredient_at(
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    mouse: [f32; 2],
) -> Option<TypedIngredient> {
    let mx = mouse[0];
    let my = mouse[1];
    let handlers = if let Ok(st) = client_state().lock() {
        if let Some(hit) = slot_hit_in_state(&st, mx, my) {
            return Some(hit.ingredient);
        }
        matching_gui_handlers(&st.registry, screen)
    } else {
        Vec::new()
    };
    for handler in handlers {
        if let Some(Some(ing)) = call_plugin("gui_handler", "ingredient_under_mouse", || {
            handler.ingredient_under_mouse(screen, mouse)
        }) {
            return Some(ing);
        }
    }
    host.screen_hovered_stack().map(TypedIngredient::Item)
}

/// Handle `screen_mouse_button_pressed_pre`.
pub fn on_screen_mouse_button_pressed_pre(
    host: &mut dyn ClientHost,
    screen: &ScreenView<'_>,
    button: i32,
    modifiers: u32,
    canceled: &mut bool,
) {
    if !is_jei_overlay_screen(screen) {
        return;
    }
    let mx = screen.mouse[0];
    let my = screen.mouse[1];
    let ctrl = ClientModifiers::new(modifiers).control();

    // 1. Recipe View tab, back, transfer (+), and pagination clicks.
    if screen.mod_screen == Some(MOD_ID) {
        let shift = ClientModifiers::new(modifiers).shift();
        let mut transfer_action = None;
        let mut close_screen = false;
        if let Ok(mut st) = client_state().lock() {
            if let Some((_, rtype, rec_idx)) = st
                .transfer_buttons
                .iter()
                .find(|(rect, _, _)| rect.contains(mx, my))
                .cloned()
            {
                let return_menu = st.recipe_view.as_ref().and_then(|v| v.return_menu.clone());
                if let Some(handler) = st
                    .registry
                    .transfer_handlers
                    .iter()
                    .find(|h| h.recipe_type() == rtype && h.menu_type() == return_menu.as_deref())
                    .cloned()
                    && let Some(indexed) = st
                        .registry
                        .recipes_by_type
                        .get(&rtype)
                        .and_then(|v| v.get(rec_idx))
                        .cloned()
                {
                    transfer_action = Some((handler, indexed));
                    *canceled = true;
                }
            }
            if transfer_action.is_none() {
                let size_i32 = [st.last_screen_size[0] as i32, st.last_screen_size[1] as i32];
                let cat_info = st
                    .recipe_view
                    .as_ref()
                    .and_then(|v| v.current())
                    .and_then(|c| {
                        let (cat_idx, recs) = c.tabs.get(c.active_tab)?;
                        let cat = st.registry.categories.get(*cat_idx)?;
                        let cat_count = st
                            .registry
                            .catalysts_by_type
                            .get(&cat.recipe_type())
                            .map_or(0, Vec::len);
                        Some((
                            c.tabs.len(),
                            cat_count,
                            cat.width(),
                            cat.height(),
                            recs.len(),
                        ))
                    });
                if let Some((tab_count, cat_count, cw, ch, rec_count)) = cat_info {
                    let gui = RecipeGuiLayout::compute(size_i32, tab_count, cat_count, cw, ch);
                    if let Some(view) = st.recipe_view.as_mut() {
                        if gui.back_button.contains(mx, my) {
                            if view.history.len() > 1 {
                                view.history.pop();
                            } else {
                                close_screen = true;
                            }
                            *canceled = true;
                        } else if let Some(cur) = view.current_mut() {
                            for (idx, rect) in gui.tabs.iter().enumerate() {
                                if idx < cur.tabs.len() && rect.contains(mx, my) {
                                    cur.active_tab = idx;
                                    cur.page = 0;
                                    *canceled = true;
                                    return;
                                }
                            }
                            let total_pages =
                                rec_count.div_ceil(gui.recipe_cards.len().max(1)).max(1);
                            if gui.prev_page_button.contains(mx, my) {
                                cur.page = if cur.page == 0 {
                                    total_pages - 1
                                } else {
                                    cur.page - 1
                                };
                                *canceled = true;
                                return;
                            }
                            if gui.next_page_button.contains(mx, my) {
                                cur.page = (cur.page + 1) % total_pages;
                                *canceled = true;
                                return;
                            }
                        }
                    }
                }
            }
        }
        if let Some((handler, indexed)) = transfer_action {
            let rtype_id = indexed.recipe_type.0.clone();
            let transferred = call_plugin(&rtype_id, "recipe_transfer", || {
                handler.transfer(host, &indexed.recipe, &indexed.layout.slots, shift)
            })
            .is_some_and(|res| res.is_ok());
            if transferred {
                host.mod_screen_close(MOD_ID);
            }
            return;
        }
        if close_screen {
            host.mod_screen_close(MOD_ID);
            return;
        }
        if *canceled {
            return;
        }
    }

    // 2. Overlay pagination & config/cheat toggle button.
    let mut clicked_slot: Option<(SlotHit, bool)> = None;
    if let Ok(mut st) = client_state().lock()
        && st.overlay_enabled
    {
        let right = st.last_ingredient_layout.clone();
        if right.has_room {
            let total_pages = right.page_count(st.filtered_indices.len());
            if right.prev_button.contains(mx, my) {
                st.item_page = if st.item_page == 0 {
                    total_pages - 1
                } else {
                    st.item_page - 1
                };
                *canceled = true;
                return;
            }
            if right.next_button.contains(mx, my) {
                st.item_page = (st.item_page + 1) % total_pages;
                *canceled = true;
                return;
            }
        }
        if right.config_button.contains(mx, my) {
            if ctrl && st.cheat_permitted {
                st.cheat_mode = !st.cheat_mode;
            }
            *canceled = true;
            return;
        }
        let left = st.last_bookmark_layout.clone();
        if !st.bookmarks.is_empty() && left.has_room {
            let bm_pages = left.page_count(st.bookmarks.entries().len());
            if left.prev_button.contains(mx, my) {
                st.bookmark_page = if st.bookmark_page == 0 {
                    bm_pages - 1
                } else {
                    st.bookmark_page - 1
                };
                *canceled = true;
                return;
            }
            if left.next_button.contains(mx, my) {
                st.bookmark_page = (st.bookmark_page + 1) % bm_pages;
                *canceled = true;
                return;
            }
        }
        if let Some(hit) = slot_hit_in_state(&st, mx, my) {
            clicked_slot = Some((hit, st.cheat_mode));
        }
    }

    // 3. Slot interaction (cheat give or recipe/use lookup).
    if let Some((hit, cheat_mode)) = clicked_slot {
        if cheat_mode && hit.source != SlotSource::RecipeSlot {
            if let TypedIngredient::Item(stack) = &hit.ingredient {
                let count = if button == 1 { 1 } else { 64 };
                if let Some(give_stack) = mod_api::ItemStack::new(stack.item(), count)
                    && let Some(tok) = payload_tokens()
                        .lock()
                        .ok()
                        .and_then(|t| t.give_item.clone())
                {
                    let _ = tok.send(host, &GiveItemStack { stack: give_stack });
                }
            }
            *canceled = true;
            return;
        }
        let focus = if button == 1 {
            Focus::input(hit.ingredient)
        } else {
            Focus::output(hit.ingredient)
        };
        if open_focus(host, focus, screen.id, screen.menu) {
            *canceled = true;
        }
        return;
    }

    // 4. Container screen clickable areas (`IGuiClickableArea`, relative to `screen.rect[0..2]`).
    if button == 0 && screen.mod_screen != Some(MOD_ID) {
        let rel_x = mx - screen.rect[0];
        let rel_y = my - screen.rect[1];
        let (static_areas, handlers) = client_state()
            .lock()
            .ok()
            .map(|st| {
                let mut areas = Vec::new();
                if let Some(menu) = screen.menu
                    && let Some(list) = st.registry.clickable_areas.get(menu)
                {
                    areas.extend(list.iter().cloned());
                }
                if let Some(list) = st.registry.clickable_areas.get(screen.id) {
                    areas.extend(list.iter().cloned());
                }
                (areas, matching_gui_handlers(&st.registry, screen))
            })
            .unwrap_or_default();
        let mut all_areas = static_areas;
        for handler in handlers {
            if let Some(dyn_areas) = call_plugin("gui_handler", "clickable_areas", || {
                handler.clickable_areas(screen, [rel_x, rel_y])
            }) {
                all_areas.extend(dyn_areas);
            }
        }
        if let Some(area) = all_areas.iter().find(|a| a.area.contains(rel_x, rel_y))
            && open_categories(host, &area.recipe_types, screen.id, screen.menu)
        {
            *canceled = true;
        }
    }
}

/// Handle `screen_mouse_scrolled_pre`.
pub fn on_screen_mouse_scrolled_pre(
    screen: &ScreenView<'_>,
    scroll: [f64; 2],
    canceled: &mut bool,
) {
    if !is_jei_overlay_screen(screen) || scroll[1] == 0.0 {
        return;
    }
    let mx = screen.mouse[0];
    let my = screen.mouse[1];
    let delta_prev = scroll[1] > 0.0;

    let Ok(mut st) = client_state().lock() else {
        return;
    };
    if !st.overlay_enabled {
        return;
    }
    if st.last_ingredient_layout.has_room && st.last_ingredient_layout.overlay_area.contains(mx, my)
    {
        let total_pages = st
            .last_ingredient_layout
            .page_count(st.filtered_indices.len());
        st.item_page = if delta_prev {
            if st.item_page == 0 {
                total_pages - 1
            } else {
                st.item_page - 1
            }
        } else {
            (st.item_page + 1) % total_pages
        };
        *canceled = true;
        return;
    }
    if !st.bookmarks.is_empty()
        && st.last_bookmark_layout.has_room
        && st.last_bookmark_layout.overlay_area.contains(mx, my)
    {
        let bm_pages = st
            .last_bookmark_layout
            .page_count(st.bookmarks.entries().len());
        st.bookmark_page = if delta_prev {
            if st.bookmark_page == 0 {
                bm_pages - 1
            } else {
                st.bookmark_page - 1
            }
        } else {
            (st.bookmark_page + 1) % bm_pages
        };
        *canceled = true;
        return;
    }
    if screen.mod_screen == Some(MOD_ID) {
        let cards_per_page = st.last_recipe_cards_per_page.max(1);
        if let Some(view) = st.recipe_view.as_mut().and_then(|v| v.current_mut()) {
            let total_pages = view
                .tabs
                .get(view.active_tab)
                .map(|(_, recs)| recs.len().div_ceil(cards_per_page).max(1))
                .unwrap_or(1);
            view.page = if delta_prev {
                if view.page == 0 {
                    total_pages - 1
                } else {
                    view.page - 1
                }
            } else {
                (view.page + 1) % total_pages
            };
            *canceled = true;
        }
    }
}

/// Snapshot of registered ingredients, categories, and per-category recipe counts.
pub fn registry_stats() -> (usize, usize, HashMap<String, usize>) {
    let Ok(st) = client_state().lock() else {
        return (0, 0, HashMap::new());
    };
    let mut by_cat = HashMap::new();
    for cat in &st.registry.categories {
        let rtype = cat.recipe_type();
        let count = st.registry.recipes_by_type.get(&rtype).map_or(0, Vec::len);
        by_cat.insert(rtype.0, count);
    }
    (
        st.registry.ingredients.len(),
        st.registry.categories.len(),
        by_cat,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    use mod_api::__private::game::BackendRefOf as _;

    struct MockServerHost {
        op_level: u8,
        creative: bool,
    }
    impl mod_api::Backend for MockServerHost {}
    impl mod_api::Host for MockServerHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            Some(mod_api::BackendRef::of(self))
        }
    }
    mod_api::impl_host_areas!(MockServerHost);
    mod_api::impl_backend_areas!(MockServerHost, except(player_modes, player_session));
    impl mod_api::ServerHost for MockServerHost {}
    mod_api::impl_server_host_areas!(MockServerHost);
    impl mod_api::prelude::PlayerModesBackend for MockServerHost {
        fn player_is_creative(&self, _player: mod_api::PlayerRef) -> Option<bool> {
            Some(self.creative)
        }
    }
    impl mod_api::prelude::PlayerSessionBackend for MockServerHost {
        fn player_permission_level(&self, _player: mod_api::PlayerRef) -> Option<u8> {
            Some(self.op_level)
        }
    }

    #[test]
    fn cheat_give_refuses_non_op_survival_and_clamps_for_op_or_creative() {
        let player = mod_api::__private::game::player_ref(
            mod_api::WorldEpoch::new(1),
            mod_api::PlayerRecord::new(1).unwrap(),
            1,
        );
        let key = mod_api::__private::parts_installation::item_key(1);
        let stack = mod_api::ItemStack::new(key, 64).unwrap();

        // Non-op survival (level 0 or 1, not creative) must be refused via `player_can_cheat`.
        for lvl in [0, 1] {
            let host = MockServerHost {
                op_level: lvl,
                creative: false,
            };
            let permitted = player_can_cheat(&host, player);
            assert!(!permitted, "op level {lvl} survival must not cheat");
            assert!(
                validate_cheat_give(permitted, &stack, Some("minecraft:diamond"), 64).is_none()
            );
        }

        // Creative non-op (level 0, creative) is permitted and clamped to max_stack_size.
        let creative_host = MockServerHost {
            op_level: 0,
            creative: true,
        };
        let creative_ok = player_can_cheat(&creative_host, player);
        assert!(creative_ok);
        let clamped = validate_cheat_give(creative_ok, &stack, Some("minecraft:ender_pearl"), 16)
            .expect("creative give must succeed");
        assert_eq!(clamped.count(), 16);

        // Survival op (level >= 2) is permitted, but air/unknown items are still refused.
        let op_host = MockServerHost {
            op_level: 2,
            creative: false,
        };
        let op_ok = player_can_cheat(&op_host, player);
        assert!(op_ok);
        assert!(validate_cheat_give(op_ok, &stack, Some("minecraft:air"), 64).is_none());
        assert!(validate_cheat_give(op_ok, &stack, None, 64).is_none());
        let given = validate_cheat_give(op_ok, &stack, Some("minecraft:diamond"), 64)
            .expect("op level 2 give must succeed");
        assert_eq!(given.count(), 64);
    }

    #[test]
    fn overlay_screen_matches_any_container_screen() {
        let furnace: ScreenView<'_> = mod_api::__private::built::ScreenView {
            id: "inventory",
            mod_screen: None,
            menu: Some("minecraft:furnace"),
            title: None,
            rect: [0.0, 0.0, 176.0, 166.0],
            slots: 39,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
            regions: &[],
        }
        .into();
        assert!(is_jei_overlay_screen(&furnace));

        let custom_container: ScreenView<'_> = mod_api::__private::built::ScreenView {
            id: "mod",
            mod_screen: Some("ae2"),
            menu: Some("ae2:crafting_terminal"),
            title: None,
            rect: [0.0, 0.0, 195.0, 222.0],
            slots: 50,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
            regions: &[],
        }
        .into();
        assert!(is_jei_overlay_screen(&custom_container));

        let pause: ScreenView<'_> = mod_api::__private::built::ScreenView {
            id: "paused",
            mod_screen: None,
            menu: None,
            title: None,
            rect: [0.0; 4],
            slots: 0,
            mouse: [0.0, 0.0],
            partial_tick: 0.0,
            regions: &[],
        }
        .into();
        assert!(!is_jei_overlay_screen(&pause));
    }
}
