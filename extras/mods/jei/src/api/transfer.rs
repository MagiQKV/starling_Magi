//! JEI recipe transfer handler traits (`IRecipeTransferHandler`, `IRecipeTransferError`).

use super::recipe::{RecipeSlot, RecipeTypeId, RegisteredRecipe};
use mod_api::{ClientHost, Text};

/// Why a recipe cannot be transferred into the currently open container (`IRecipeTransferError`).
#[derive(Clone, Debug, PartialEq)]
pub enum RecipeTransferError {
    /// The transfer button should be hidden/disabled without a user-facing tooltip.
    Internal,
    /// Show a user-facing message on the `+` button tooltip.
    UserFacing(Box<Text>),
    /// Highlight the listed recipe slot indices in red as missing from the player's inventory.
    MissingSlots {
        message: Box<Text>,
        missing_slot_indices: Vec<usize>,
    },
}

/// Moves ingredients for a recipe into an open container (`IRecipeTransferHandler`).
pub trait RecipeTransferHandler: Send + Sync {
    /// Menu type ID this handler applies to (e.g. `minecraft:crafting`, `mymod:crusher`),
    /// or `None` to match the player's own inventory screen.
    fn menu_type(&self) -> Option<&str>;

    /// Recipe category this handler transfers.
    fn recipe_type(&self) -> RecipeTypeId;

    /// Check whether `recipe` can be transferred right now without moving items.
    /// Returns `Ok(())` if transferable, or `Err(RecipeTransferError)` otherwise.
    fn check_transfer(
        &self,
        host: &mut dyn ClientHost,
        recipe: &RegisteredRecipe,
        slots: &[RecipeSlot],
    ) -> Result<(), RecipeTransferError>;

    /// Perform the recipe transfer (`max_transfer = true` when Shift-clicked).
    fn transfer(
        &self,
        host: &mut dyn ClientHost,
        recipe: &RegisteredRecipe,
        slots: &[RecipeSlot],
        max_transfer: bool,
    ) -> Result<(), RecipeTransferError>;
}
