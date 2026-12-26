//! Registration builders handed to [`super::JeiPlugin`] methods during JEI startup.
//!
//! Mirrors `mezz.jei.api.registration.*`.

use super::gui::{ClickableArea, GuiContainerHandler};
use super::ingredient::{
    CustomIngredient, IngredientTypeHandler, IngredientTypeId, SubtypeInterpreter, SubtypeManager,
    TypedIngredient,
};
use super::recipe::{RecipeCategory, RecipeTypeId, RegisteredRecipe};
use super::transfer::RecipeTransferHandler;
use mod_api::ItemStack;
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

/// Collects custom ingredient types and their initial lists (`IModIngredientRegistration`).
#[derive(Default)]
pub struct IngredientRegistration {
    pub(crate) handlers: HashMap<IngredientTypeId, Arc<dyn IngredientTypeHandler>>,
    pub(crate) ingredients: Vec<TypedIngredient>,
}

impl IngredientRegistration {
    /// Register a custom ingredient type handler together with its initial ingredients.
    pub fn register(
        &mut self,
        handler: Arc<dyn IngredientTypeHandler>,
        initial: Vec<CustomIngredient>,
    ) {
        let type_id = handler.ingredient_type_id();
        self.handlers.insert(type_id, handler);
        for item in initial {
            self.ingredients.push(TypedIngredient::Custom(item));
        }
    }
}

/// Collects item and fluid subtype interpreters (`ISubtypeRegistration`).
pub struct SubtypeRegistration<'a> {
    pub(crate) manager: &'a mut SubtypeManager,
}

impl<'a> SubtypeRegistration<'a> {
    /// Register an item subtype interpreter for `item_id`.
    pub fn register_item_subtype(
        &mut self,
        item_id: impl Into<String>,
        interpreter: Arc<dyn SubtypeInterpreter>,
    ) {
        self.manager.register_item_subtype(item_id, interpreter);
    }

    /// Register a fluid subtype interpreter for `fluid_id`.
    pub fn register_fluid_subtype(
        &mut self,
        fluid_id: impl Into<String>,
        interpreter: Arc<dyn SubtypeInterpreter>,
    ) {
        self.manager.register_fluid_subtype(fluid_id, interpreter);
    }
}

/// Collects extra ingredients not present in creative tabs (`IExtraIngredientRegistration`).
#[derive(Default)]
pub struct ExtraIngredientRegistration {
    pub(crate) extras: Vec<TypedIngredient>,
}

impl ExtraIngredientRegistration {
    /// Add extra typed ingredients to JEI's ingredient list.
    pub fn add_extra_ingredients(
        &mut self,
        ingredients: impl IntoIterator<Item = TypedIngredient>,
    ) {
        self.extras.extend(ingredients);
    }

    /// Convenience: add extra item stacks.
    pub fn add_extra_item_stacks(&mut self, stacks: impl IntoIterator<Item = ItemStack>) {
        for stack in stacks {
            self.extras.push(TypedIngredient::Item(stack));
        }
    }
}

/// Collects search aliases for ingredients (`IIngredientAliasRegistration`).
#[derive(Default)]
pub struct AliasRegistration {
    pub(crate) aliases: Vec<(TypedIngredient, Vec<String>)>,
}

impl AliasRegistration {
    /// Associate search alias strings (or translation keys) with `ingredient`.
    pub fn add_alias(&mut self, ingredient: TypedIngredient, alias: impl Into<String>) {
        self.aliases.push((ingredient, vec![alias.into()]));
    }

    /// Associate multiple search aliases with `ingredient`.
    pub fn add_aliases(
        &mut self,
        ingredient: TypedIngredient,
        aliases: impl IntoIterator<Item = String>,
    ) {
        self.aliases
            .push((ingredient, aliases.into_iter().collect()));
    }
}

/// Collects recipe categories (`IRecipeCategoryRegistration`).
#[derive(Default)]
pub struct CategoryRegistration {
    pub(crate) categories: Vec<Arc<dyn RecipeCategory>>,
}

impl CategoryRegistration {
    /// Register one recipe category.
    pub fn add_category(&mut self, category: Arc<dyn RecipeCategory>) {
        self.categories.push(category);
    }

    /// Register multiple recipe categories.
    pub fn add_categories(
        &mut self,
        categories: impl IntoIterator<Item = Arc<dyn RecipeCategory>>,
    ) {
        self.categories.extend(categories);
    }
}

/// Collects recipes for registered categories (`IRecipeRegistration`).
#[derive(Default)]
pub struct RecipeRegistration {
    pub(crate) recipes: HashMap<RecipeTypeId, Vec<RegisteredRecipe>>,
}

impl RecipeRegistration {
    /// Add already-wrapped recipes for `recipe_type`.
    pub fn add_registered_recipes(
        &mut self,
        recipe_type: RecipeTypeId,
        recipes: impl IntoIterator<Item = RegisteredRecipe>,
    ) {
        self.recipes.entry(recipe_type).or_default().extend(recipes);
    }

    /// Add typed recipes for `recipe_type`.
    pub fn add_recipes<T: Any + Send + Sync + 'static>(
        &mut self,
        recipe_type: RecipeTypeId,
        recipes: impl IntoIterator<Item = T>,
    ) {
        let entry = self.recipes.entry(recipe_type).or_default();
        for recipe in recipes {
            entry.push(RegisteredRecipe::new(None, recipe));
        }
    }

    /// Add one typed recipe with a stable identifier for `recipe_type`.
    pub fn add_recipe_with_id<T: Any + Send + Sync + 'static>(
        &mut self,
        recipe_type: RecipeTypeId,
        id: impl Into<String>,
        recipe: T,
    ) {
        self.recipes
            .entry(recipe_type)
            .or_default()
            .push(RegisteredRecipe::new(Some(id.into()), recipe));
    }
}

/// Collects recipe catalysts (workstations) for categories (`IRecipeCatalystRegistration`).
#[derive(Default)]
pub struct CatalystRegistration {
    pub(crate) catalysts: HashMap<RecipeTypeId, Vec<TypedIngredient>>,
}

impl CatalystRegistration {
    /// Register `catalyst` as a workstation for `recipe_type`.
    pub fn add_catalyst(&mut self, recipe_type: RecipeTypeId, catalyst: TypedIngredient) {
        self.catalysts
            .entry(recipe_type)
            .or_default()
            .push(catalyst);
    }

    /// Convenience: register an [`ItemStack`] catalyst for `recipe_type`.
    pub fn add_item_catalyst(&mut self, recipe_type: RecipeTypeId, stack: ItemStack) {
        self.add_catalyst(recipe_type, TypedIngredient::Item(stack));
    }
}

/// Collects recipe transfer handlers (`IRecipeTransferRegistration`).
#[derive(Default)]
pub struct TransferRegistration {
    pub(crate) handlers: Vec<Arc<dyn RecipeTransferHandler>>,
}

impl TransferRegistration {
    /// Register a recipe transfer handler.
    pub fn add_transfer_handler(&mut self, handler: Arc<dyn RecipeTransferHandler>) {
        self.handlers.push(handler);
    }
}

/// Collects GUI container handlers and clickable areas (`IGuiHandlerRegistration`).
#[derive(Default)]
pub struct GuiHandlerRegistration {
    /// Handlers keyed by `ScreenView.menu` (or `ScreenView.id` when `menu` is `None`).
    pub(crate) container_handlers: HashMap<String, Vec<Arc<dyn GuiContainerHandler>>>,
    /// Static clickable areas keyed by `ScreenView.menu` (or `ScreenView.id`).
    pub(crate) clickable_areas: HashMap<String, Vec<ClickableArea>>,
}

impl GuiHandlerRegistration {
    /// Register a [`GuiContainerHandler`] for screens with menu/screen id `screen_or_menu_id`.
    pub fn add_gui_container_handler(
        &mut self,
        screen_or_menu_id: impl Into<String>,
        handler: Arc<dyn GuiContainerHandler>,
    ) {
        self.container_handlers
            .entry(screen_or_menu_id.into())
            .or_default()
            .push(handler);
    }

    /// Convenience: register a static clickable area on `screen_or_menu_id` opening `recipe_types`.
    pub fn add_recipe_click_area(
        &mut self,
        screen_or_menu_id: impl Into<String>,
        area: super::gui::Rect2i,
        recipe_types: Vec<RecipeTypeId>,
    ) {
        self.clickable_areas
            .entry(screen_or_menu_id.into())
            .or_default()
            .push(ClickableArea::new(area, recipe_types));
    }
}
