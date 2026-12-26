//! JEI recipe types, focuses, layout builder, and recipe category trait.
//!
//! Mirrors `mezz.jei.api.recipe.{RecipeType, RecipeIngredientRole, IFocus, IFocusGroup}`,
//! `mezz.jei.api.gui.builder.{IRecipeLayoutBuilder, IRecipeSlotBuilder}`, and
//! `mezz.jei.api.recipe.category.IRecipeCategory`.

use super::ingredient::TypedIngredient;
use mod_api::{DrawContext, FluidStack, ItemStack, Text};
use std::any::Any;
use std::fmt;
use std::sync::Arc;

/// Stable identifier for a JEI recipe category (`IRecipeType<T>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecipeTypeId(pub String);

impl RecipeTypeId {
    /// Create a recipe type identifier (`namespace:path`).
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Borrow the underlying string identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RecipeTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Built-in JEI recipe type identifiers (`mezz.jei.api.constants.RecipeTypes`).
pub mod recipe_types {
    use super::RecipeTypeId;

    pub const CRAFTING: &str = "minecraft:crafting";
    pub const SMELTING: &str = "minecraft:smelting";
    pub const BLASTING: &str = "minecraft:blasting";
    pub const SMOKING: &str = "minecraft:smoking";
    pub const CAMPFIRE_COOKING: &str = "minecraft:campfire_cooking";
    pub const STONECUTTING: &str = "minecraft:stonecutting";
    pub const SMITHING: &str = "minecraft:smithing";
    pub const BREWING: &str = "minecraft:brewing";
    pub const SMELTING_FUEL: &str = "minecraft:smelting_fuel";
    pub const BLASTING_FUEL: &str = "minecraft:blasting_fuel";
    pub const SMOKING_FUEL: &str = "minecraft:smoking_fuel";
    pub const COMPOSTING: &str = "minecraft:compostable";
    pub const ANVIL: &str = "minecraft:anvil";
    pub const GRINDSTONE: &str = "minecraft:grindstone";
    pub const INFORMATION: &str = "jei:information";

    /// Helper to construct a [`RecipeTypeId`] from any constant above.
    pub fn id(raw: &str) -> RecipeTypeId {
        RecipeTypeId::new(raw)
    }
}

/// Role of an ingredient in a recipe (`RecipeIngredientRole`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RecipeIngredientRole {
    /// Consumed or required input slot.
    Input,
    /// Produced output slot.
    Output,
    /// Workstation / catalyst required to craft recipes of this category.
    Catalyst,
    /// Drawn in the layout for visual context only; excluded from lookups.
    RenderOnly,
}

/// A single lookup focus (`IFocus<V>`): "find recipes where `ingredient` has `role`".
#[derive(Clone, Debug, PartialEq)]
pub struct Focus {
    pub role: RecipeIngredientRole,
    pub ingredient: TypedIngredient,
}

impl Focus {
    /// Create a focus for recipes producing `ingredient` (`R` key).
    pub fn output(ingredient: TypedIngredient) -> Self {
        Self {
            role: RecipeIngredientRole::Output,
            ingredient,
        }
    }

    /// Create a focus for recipes consuming `ingredient` (`U` key).
    pub fn input(ingredient: TypedIngredient) -> Self {
        Self {
            role: RecipeIngredientRole::Input,
            ingredient,
        }
    }

    /// Create a focus for categories catalyzed by `ingredient` (`U` key).
    pub fn catalyst(ingredient: TypedIngredient) -> Self {
        Self {
            role: RecipeIngredientRole::Catalyst,
            ingredient,
        }
    }
}

/// Group of active lookup focuses (`IFocusGroup`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FocusGroup {
    pub focuses: Vec<Focus>,
}

impl FocusGroup {
    /// An empty focus group (shows all recipes).
    pub fn empty() -> Self {
        Self {
            focuses: Vec::new(),
        }
    }

    /// A focus group with a single focus.
    pub fn single(focus: Focus) -> Self {
        Self {
            focuses: vec![focus],
        }
    }

    /// Focuses matching `role`.
    pub fn by_role(&self, role: RecipeIngredientRole) -> impl Iterator<Item = &Focus> {
        self.focuses.iter().filter(move |f| f.role == role)
    }

    /// True when no focus is set.
    pub fn is_empty(&self) -> bool {
        self.focuses.is_empty()
    }
}

/// One positioned slot inside a recipe layout (`IRecipeSlotView` / `IRecipeSlotBuilder`).
#[derive(Clone, Debug)]
pub struct RecipeSlot {
    /// Slot role for lookups and tooltips.
    pub role: RecipeIngredientRole,
    /// X coordinate relative to the recipe card's top-left corner, in GUI pixels.
    pub x: i32,
    /// Y coordinate relative to the recipe card's top-left corner, in GUI pixels.
    pub y: i32,
    /// Slot width in GUI pixels (default 16).
    pub width: i32,
    /// Slot height in GUI pixels (default 16).
    pub height: i32,
    /// Ingredients this slot cycles through.
    pub ingredients: Vec<TypedIngredient>,
    /// Optional slot name for transfer handlers and tooltips.
    pub slot_name: Option<String>,
    /// Optional extra tooltip lines for this slot.
    pub tooltip_lines: Vec<Text>,
    /// Whether to draw the standard 18x18 recessed slot background behind the ingredient.
    pub draw_background: bool,
}

impl RecipeSlot {
    /// Create a new 16x16 slot at `(x, y)` with `role`.
    pub fn new(role: RecipeIngredientRole, x: i32, y: i32) -> Self {
        Self {
            role,
            x,
            y,
            width: 16,
            height: 16,
            ingredients: Vec::new(),
            slot_name: None,
            tooltip_lines: Vec::new(),
            draw_background: true,
        }
    }

    /// Add an item stack to this slot.
    pub fn add_item_stack(&mut self, stack: ItemStack) -> &mut Self {
        self.ingredients.push(TypedIngredient::Item(stack));
        self
    }

    /// Add multiple item stacks to this slot (the slot cycles through them).
    pub fn add_item_stacks(&mut self, stacks: impl IntoIterator<Item = ItemStack>) -> &mut Self {
        for stack in stacks {
            self.ingredients.push(TypedIngredient::Item(stack));
        }
        self
    }

    /// Add a fluid stack to this slot.
    pub fn add_fluid_stack(&mut self, stack: FluidStack) -> &mut Self {
        self.ingredients.push(TypedIngredient::Fluid(stack));
        self
    }

    /// Add any typed ingredient to this slot.
    pub fn add_ingredient(&mut self, ingredient: TypedIngredient) -> &mut Self {
        self.ingredients.push(ingredient);
        self
    }

    /// Add multiple typed ingredients to this slot.
    pub fn add_ingredients(
        &mut self,
        ingredients: impl IntoIterator<Item = TypedIngredient>,
    ) -> &mut Self {
        self.ingredients.extend(ingredients);
        self
    }

    /// Set the slot's logical name.
    pub fn set_slot_name(&mut self, name: impl Into<String>) -> &mut Self {
        self.slot_name = Some(name.into());
        self
    }

    /// Append a tooltip line to this slot.
    pub fn add_tooltip_line(&mut self, line: Text) -> &mut Self {
        self.tooltip_lines.push(line);
        self
    }

    /// Control whether JEI draws the default slot background.
    pub fn set_background(&mut self, draw: bool) -> &mut Self {
        self.draw_background = draw;
        self
    }

    /// Displayed ingredient at `cycle_tick` (cycles once per second = 20 ticks).
    pub fn displayed_at(&self, cycle_index: usize) -> Option<&TypedIngredient> {
        if self.ingredients.is_empty() {
            return None;
        }
        Some(&self.ingredients[cycle_index % self.ingredients.len()])
    }
}

/// Builder handed to [`RecipeCategory::set_recipe`] (`IRecipeLayoutBuilder`).
#[derive(Clone, Debug, Default)]
pub struct RecipeLayoutBuilder {
    /// Visible slots in registration order.
    pub slots: Vec<RecipeSlot>,
    /// Invisible ingredients used only for recipe/usage lookup indexing.
    pub invisible: Vec<(RecipeIngredientRole, Vec<TypedIngredient>)>,
    /// Whether to draw the shapeless recipe icon, and optional `(x, y)` override.
    pub shapeless: Option<Option<(i32, i32)>>,
    /// Optional override for the `+` recipe transfer button `(x, y)` relative to the recipe card.
    pub transfer_button_pos: Option<(i32, i32)>,
}

impl RecipeLayoutBuilder {
    /// Add a visible slot with `role` at `(x, y)` and return a mutable reference to configure it.
    pub fn add_slot(&mut self, role: RecipeIngredientRole, x: i32, y: i32) -> &mut RecipeSlot {
        self.slots.push(RecipeSlot::new(role, x, y));
        self.slots.last_mut().expect("slot just pushed")
    }

    /// Convenience: add an [`RecipeIngredientRole::Input`] slot at `(x, y)`.
    pub fn add_input_slot(&mut self, x: i32, y: i32) -> &mut RecipeSlot {
        self.add_slot(RecipeIngredientRole::Input, x, y)
    }

    /// Convenience: add an [`RecipeIngredientRole::Output`] slot at `(x, y)`.
    pub fn add_output_slot(&mut self, x: i32, y: i32) -> &mut RecipeSlot {
        self.add_slot(RecipeIngredientRole::Output, x, y)
    }

    /// Add invisible ingredients for lookup indexing without displaying a slot.
    pub fn add_invisible_ingredients(
        &mut self,
        role: RecipeIngredientRole,
        ingredients: Vec<TypedIngredient>,
    ) {
        self.invisible.push((role, ingredients));
    }

    /// Mark this recipe as shapeless (draws the shapeless icon in the top-right corner).
    pub fn set_shapeless(&mut self) {
        self.shapeless = Some(None);
    }

    /// Mark this recipe as shapeless with an explicit icon position.
    pub fn set_shapeless_at(&mut self, x: i32, y: i32) {
        self.shapeless = Some(Some((x, y)));
    }

    /// Move the recipe transfer (`+`) button to `(x, y)` relative to the recipe card.
    pub fn move_recipe_transfer_button(&mut self, x: i32, y: i32) {
        self.transfer_button_pos = Some((x, y));
    }

    /// Collect all ingredients in this layout matching `role` (visible + invisible).
    pub fn ingredients_for_role(&self, role: RecipeIngredientRole) -> Vec<&TypedIngredient> {
        let mut out = Vec::new();
        for slot in &self.slots {
            if slot.role == role {
                out.extend(slot.ingredients.iter());
            }
        }
        for (inv_role, list) in &self.invisible {
            if *inv_role == role {
                out.extend(list.iter());
            }
        }
        out
    }
}

/// Type-erased recipe payload stored by JEI (`Arc<dyn Any + Send + Sync>`).
pub type ErasedRecipe = Arc<dyn Any + Send + Sync>;

/// A registered recipe entry with its optional stable recipe identifier (e.g. `minecraft:oak_planks`).
#[derive(Clone)]
pub struct RegisteredRecipe {
    /// Optional stable identifier for bookmarking, recipe transfer, and advanced tooltips.
    pub id: Option<String>,
    /// Type-erased recipe value passed to its [`RecipeCategory`].
    pub data: ErasedRecipe,
}

impl RegisteredRecipe {
    /// Wrap a typed recipe value with an optional identifier.
    pub fn new<T: Any + Send + Sync + 'static>(id: Option<String>, value: T) -> Self {
        Self {
            id,
            data: Arc::new(value),
        }
    }

    /// Downcast the recipe payload to `&T`.
    pub fn downcast_ref<T: Any + Send + Sync + 'static>(&self) -> Option<&T> {
        self.data.downcast_ref::<T>()
    }
}

impl fmt::Debug for RegisteredRecipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegisteredRecipe")
            .field("id", &self.id)
            .finish()
    }
}

/// Category icon drawn on the recipe GUI's top tab bar.
#[derive(Clone, Debug)]
pub enum CategoryIcon {
    /// Draw an ingredient (typically the workstation item, e.g. Crafting Table).
    Ingredient(TypedIngredient),
    /// Draw a GUI atlas sprite by name.
    Sprite(String),
}

/// Defines a JEI recipe category (`IRecipeCategory<T>`).
///
/// Outside mods implement this trait and register it from [`super::JeiPlugin::register_categories`].
pub trait RecipeCategory: Send + Sync {
    /// Unique identifier for this category's recipes.
    fn recipe_type(&self) -> RecipeTypeId;

    /// Display title shown at the top of the recipe GUI (use `Text::tr` / translation keys).
    fn title(&self) -> Text;

    /// Width of each recipe card in GUI pixels.
    fn width(&self) -> i32;

    /// Height of each recipe card in GUI pixels.
    fn height(&self) -> i32;

    /// Tab icon (if `None`, JEI uses the first registered catalyst for this category).
    fn icon(&self) -> Option<CategoryIcon> {
        None
    }

    /// Populate slots and invisible lookup ingredients for `recipe`.
    fn set_recipe(
        &self,
        builder: &mut RecipeLayoutBuilder,
        recipe: &RegisteredRecipe,
        focuses: &FocusGroup,
    );

    /// Draw custom category background, arrows, progress bars, or labels at `(origin_x, origin_y)`.
    fn draw(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        _draw: &mut dyn DrawContext,
        _origin: [f32; 2],
        _mouse: [f32; 2],
        _gui_ticks: i32,
    ) {
    }

    /// Extra tooltip lines when hovering non-slot regions of the recipe card (`mouse` relative to card).
    fn tooltip(
        &self,
        _recipe: &RegisteredRecipe,
        _slots: &[RecipeSlot],
        _mouse: [f32; 2],
    ) -> Vec<Text> {
        Vec::new()
    }

    /// Whether JEI draws a separator border around each recipe card.
    fn needs_recipe_border(&self) -> bool {
        true
    }
}
