//! Public JEI plugin API for Sunrise mods (`IModPlugin` and its registration categories).

pub mod gui;
pub mod ingredient;
pub mod recipe;
pub mod registration;
pub mod transfer;

pub use gui::{ClickableArea, GuiContainerHandler, Rect2i};
pub use ingredient::{
    CustomIngredient, IngredientTypeHandler, IngredientTypeId, SubtypeInterpreter, SubtypeManager,
    TypedIngredient, UidContext,
};
pub use recipe::{
    CategoryIcon, ErasedRecipe, Focus, FocusGroup, RecipeCategory, RecipeIngredientRole,
    RecipeLayoutBuilder, RecipeSlot, RecipeTypeId, RegisteredRecipe, recipe_types,
};
pub use registration::{
    AliasRegistration, CatalystRegistration, CategoryRegistration, ExtraIngredientRegistration,
    GuiHandlerRegistration, IngredientRegistration, RecipeRegistration, SubtypeRegistration,
    TransferRegistration,
};
pub use transfer::{RecipeTransferError, RecipeTransferHandler};

use mod_api::ClientHost;

/// The main trait mods implement to integrate with JEI (`mezz.jei.api.IModPlugin`).
///
/// Register your plugin from `Hooks::client_setup` or `Hooks::register` via
/// [`crate::register_plugin`]. When a world loads or recipes reload, JEI invokes each
/// registration phase in order across all registered plugins.
pub trait JeiPlugin: Send + Sync {
    /// Unique identifier for this plugin (e.g. `mymod:jei_plugin`).
    fn plugin_uid(&self) -> String;

    /// Register custom ingredient types beyond `ItemStack` and `FluidStack`.
    fn register_ingredients(&self, _registration: &mut IngredientRegistration) {}

    /// Register item subtype interpreters (`registerItemSubtypes`).
    fn register_item_subtypes(&self, _registration: &mut SubtypeRegistration<'_>) {}

    /// Register fluid subtype interpreters (`registerFluidSubtypes`).
    fn register_fluid_subtypes(&self, _registration: &mut SubtypeRegistration<'_>) {}

    /// Register extra ingredients not present in creative tabs.
    fn register_extra_ingredients(&self, _registration: &mut ExtraIngredientRegistration) {}

    /// Register search aliases for ingredients.
    fn register_ingredient_aliases(&self, _registration: &mut AliasRegistration) {}

    /// Register custom recipe categories.
    fn register_categories(&self, _registration: &mut CategoryRegistration) {}

    /// Register recipes for registered categories.
    fn register_recipes(&self, _host: &dyn ClientHost, _registration: &mut RecipeRegistration) {}

    /// Register recipe catalysts (workstations) for categories.
    fn register_recipe_catalysts(&self, _registration: &mut CatalystRegistration) {}

    /// Register recipe transfer handlers (`+` button).
    fn register_recipe_transfer_handlers(&self, _registration: &mut TransferRegistration) {}

    /// Register GUI container handlers (exclusion areas, clickable areas, custom hovered ingredients).
    fn register_gui_handlers(&self, _registration: &mut GuiHandlerRegistration) {}

    /// Called after JEI finishes starting with all plugins loaded.
    fn on_runtime_available(&self) {}

    /// Called when JEI stops (e.g. disconnecting from a world).
    fn on_runtime_unavailable(&self) {}
}
