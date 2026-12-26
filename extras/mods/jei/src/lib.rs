//! Built-in Just Enough Items (JEI) 26.3 recipe viewer and plugin library mod for Sunrise.
//!
//! Ported from Just Enough Items 26.3 (MIT License, Copyright (c) 2014-2015 mezz) onto Sunrise's
//! typed mod API, reusing Sunrise's recipe tables, item rendering, screen widgets, tags,
//! components, and `Wire` payloads.

pub mod api;
pub mod bookmarks;
pub mod gui;
pub mod layout;
pub mod network;
pub mod registry;
pub mod search;
pub mod vanilla;

pub use api::{
    AliasRegistration, CatalystRegistration, CategoryIcon, CategoryRegistration, ClickableArea,
    CustomIngredient, ErasedRecipe, ExtraIngredientRegistration, Focus, FocusGroup,
    GuiContainerHandler, GuiHandlerRegistration, IngredientRegistration, IngredientTypeHandler,
    IngredientTypeId, JeiPlugin, RecipeCategory, RecipeIngredientRole, RecipeLayoutBuilder,
    RecipeRegistration, RecipeSlot, RecipeTransferError, RecipeTransferHandler, RecipeTypeId,
    Rect2i, RegisteredRecipe, SubtypeInterpreter, SubtypeManager, SubtypeRegistration,
    TransferRegistration, TypedIngredient, UidContext, recipe_types,
};
pub use bookmarks::{BookmarkEntry, BookmarkList};
pub use layout::{OverlayLayout, RecipeGuiLayout};
pub use registry::{IndexedRecipe, JeiRegistry};
pub use search::{SearchEntry, SearchPrefix, SearchQuery, SearchTerm};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

/// Mod ID matching `extras/mods/jei/sunrise-mod.toml`.
pub const MOD_ID: &str = "jei";
/// Mod version matching `builtin/jei/sunrise-mod.toml`.
pub const MOD_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Mod side matching `builtin/jei/sunrise-mod.toml`.
pub const MOD_SIDE: mod_api::Side = mod_api::Side::Both;

/// Client-side mod event posted by JEI (`host.post(&mut event)`) to discover [`JeiPlugin`]s.
///
/// This is the single plugin discovery mechanism for JEI on Sunrise:
/// - Add-on mods declare `jei` (required or `optional = true`) in `sunrise-mod.toml`
///   `[dependencies]` and subscribe with `#[subscribe]` on their `impl Hooks`:
///   ```ignore
///   #[subscribe]
///   fn on_jei_plugins(
///       &self,
///       _host: &mut dyn mod_api::ClientHost,
///       event: &mut jei::RegisterJeiPluginsEvent,
///   ) {
///       event.register(Arc::new(MyJeiPlugin));
///   }
///   ```
/// - Ordering (priority then mod load order), skipping disabled add-on mods, and per-listener
///   panic isolation are provided by Sunrise's mod-event bus (`sunrise-mod-api/src/parts/mod_events.rs`).
/// - When JEI itself is toggled off, JEI's hooks do not run, so this event is never posted and
///   optional add-on listeners never fire.
#[derive(mod_api::Event)]
#[event(id = "jei:register_plugins", side = client)]
#[non_exhaustive]
pub struct RegisterJeiPluginsEvent {
    plugins: Vec<Arc<dyn JeiPlugin>>,
}

impl RegisterJeiPluginsEvent {
    /// Create an empty plugin collection event.
    pub fn new() -> Self {
        Self {
            plugins: Vec::new(),
        }
    }

    /// Register a [`JeiPlugin`]. Duplicate plugin UIDs replace the earlier registration.
    pub fn register(&mut self, plugin: Arc<dyn JeiPlugin>) {
        let uid = plugin.plugin_uid();
        self.plugins.retain(|p| p.plugin_uid() != uid);
        self.plugins.push(plugin);
    }

    /// Collected plugins in dispatch order.
    pub fn plugins(&self) -> &[Arc<dyn JeiPlugin>] {
        &self.plugins
    }

    /// Consume the event and return the collected plugins.
    pub fn into_plugins(self) -> Vec<Arc<dyn JeiPlugin>> {
        self.plugins
    }
}

impl Default for RegisterJeiPluginsEvent {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide JEI runtime shared by the built-in mod and any dependent native mod.
pub struct JeiRuntime {
    registrations: AtomicU64,
}

impl JeiRuntime {
    fn new() -> Self {
        Self {
            registrations: AtomicU64::new(0),
        }
    }

    /// Number of times `JeiMod::register` has executed on this runtime instance.
    pub fn registration_count(&self) -> u64 {
        self.registrations.load(Ordering::Acquire)
    }

    /// Memory address of this runtime singleton, useful for verifying cross-dylib identity.
    pub fn instance_addr(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

static RUNTIME: OnceLock<JeiRuntime> = OnceLock::new();

/// Access the process-wide [`JeiRuntime`] singleton.
pub fn runtime() -> &'static JeiRuntime {
    RUNTIME.get_or_init(JeiRuntime::new)
}

/// Built-in JEI mod entry point.
#[derive(Default)]
pub struct JeiMod;

#[mod_api::sunrise_mod]
impl mod_api::Hooks for JeiMod {
    fn register(&self, registrar: &mut dyn mod_api::Registrar, ctx: &mod_api::RegistrationContext) {
        runtime().registrations.fetch_add(1, Ordering::AcqRel);
        gui::register_controls_and_payloads(registrar, ctx);
    }

    fn client_player_logging_in(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientPlayerLoggingInEvent,
    ) {
        gui::rebuild_registry(host);
        gui::request_cheat_permission(host);
    }

    fn recipes_received(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::RecipesReceivedEvent<'_>,
    ) {
        gui::rebuild_registry(host);
    }

    fn client_resources_reloaded(
        &self,
        _host: &dyn mod_api::ClientReloadHost,
        _event: &mut mod_api::ClientResourcesReloadedEvent,
    ) {
        gui::mark_needs_rebuild();
    }

    fn client_tick_post(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientTickPostEvent,
    ) {
        if gui::take_needs_rebuild() {
            gui::rebuild_registry(host);
        }
    }

    fn client_player_logging_out(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientPlayerLoggingOutEvent,
    ) {
        gui::clear_runtime_state(host);
    }

    fn client_stopping(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientStoppingEvent,
    ) {
        gui::clear_runtime_state(host);
    }

    fn screen_init_post(
        &self,
        host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenInitPostEvent<'_>,
    ) {
        gui::on_screen_init_post(host, event.screen, event.widgets);
    }

    fn screen_closing(
        &self,
        _host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenClosingEvent<'_>,
    ) {
        gui::on_screen_closing(event.screen);
    }

    fn screen_exclusion_areas(
        &self,
        host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenExclusionAreasEvent<'_>,
    ) {
        gui::on_screen_exclusion_areas(host, event.screen, event.areas);
    }

    fn screen_render_inventory_mob_effects(
        &self,
        _host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenRenderInventoryMobEffectsEvent<'_>,
    ) -> mod_api::Flow {
        gui::on_render_inventory_mob_effects(
            event.screen,
            event.available_space,
            &mut event.compact,
        );
        mod_api::Flow::Continue
    }

    fn screen_render_foreground(
        &self,
        host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenRenderForegroundEvent<'_>,
    ) {
        gui::on_screen_render_foreground(host, event.draw, event.screen);
    }

    fn screen_render_post(
        &self,
        host: &dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenRenderPostEvent<'_>,
    ) {
        gui::on_screen_render_post(host, event.draw, event.screen);
    }

    fn screen_key_pressed_pre(
        &self,
        host: &mut dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenKeyPressedPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut canceled = false;
        gui::on_screen_key_pressed_pre(
            host,
            event.screen,
            event.key,
            event.modifiers,
            &mut canceled,
        );
        if canceled {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &mut dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenMouseButtonPressedPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut canceled = false;
        gui::on_screen_mouse_button_pressed_pre(
            host,
            event.screen,
            event.button,
            event.modifiers,
            &mut canceled,
        );
        if canceled {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn screen_mouse_scrolled_pre(
        &self,
        _host: &mut dyn mod_api::ClientHost,
        event: &mut mod_api::ScreenMouseScrolledPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut canceled = false;
        gui::on_screen_mouse_scrolled_pre(event.screen, event.scroll, &mut canceled);
        if canceled {
            mod_api::Flow::Cancel
        } else {
            mod_api::Flow::Continue
        }
    }

    fn datapack_sync(
        &self,
        _host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DatapackSyncEvent,
    ) {
        // Request vanilla recipe types from the server (matching JEI NeoForge OnDatapackSyncEvent).
        for kind in [
            recipe_types::CRAFTING,
            recipe_types::STONECUTTING,
            recipe_types::SMELTING,
            recipe_types::SMOKING,
            recipe_types::BLASTING,
            recipe_types::CAMPFIRE_COOKING,
            recipe_types::SMITHING,
            recipe_types::BREWING,
        ] {
            event.recipe_types.push(kind.to_owned());
        }
    }
}

/// Embedded `sunrise-mod.toml` manifest for static built-in registration.
pub const MANIFEST_TOML: &str = include_str!("../sunrise-mod.toml");

/// Hook entry point registered in `sunrise_official::BUILTINS`.
pub fn mod_hooks() -> Box<dyn mod_api::Hooks> {
    Box::new(JeiMod)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyPlugin(&'static str);

    impl JeiPlugin for DummyPlugin {
        fn plugin_uid(&self) -> String {
            self.0.to_owned()
        }
    }

    #[test]
    fn register_plugins_event_preserves_order_and_deduplicates_uid() {
        let mut event = RegisterJeiPluginsEvent::new();
        event.register(Arc::new(DummyPlugin("example:first")));
        event.register(Arc::new(DummyPlugin("example:second")));
        event.register(Arc::new(DummyPlugin("example:first")));
        let uids: Vec<String> = event.plugins().iter().map(|p| p.plugin_uid()).collect();
        assert_eq!(uids, vec!["example:second", "example:first"]);
    }

    #[test]
    fn runtime_singleton_has_stable_address() {
        let a = runtime().instance_addr();
        let b = runtime().instance_addr();
        assert_ne!(a, 0);
        assert_eq!(a, b);
    }
}
