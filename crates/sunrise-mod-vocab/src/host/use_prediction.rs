//! The `use_prediction` area: a client mod's writes inside a block use's prediction.
#![allow(unused_variables)]
use crate::*;
/// The client host's methods of the `use_prediction` area, implemented by the game and reached through [`crate::ClientHost`].
#[sunrise_mod_api_macros::host_area]
pub trait UsePredictionClientHost {
    /// Side: client.
    /// `ClientLevel.setBlock` in a block use's prediction (`right_click_block`, the use Parts and item `use_on`), kept or undone by the server's ack; false elsewhere or when nothing changes.
    fn predict_set_block(
        &mut self,
        pos: [i32; 3],
        state: BlockState,
        flags: BlockUpdateFlags,
    ) -> bool;
    /// Side: client.
    /// Replaces a loaded mod block entity's payload during a predicted block use; false outside that scope, if the write is rejected, or when nothing changes.
    /// Applies immediately on a staying mod entity and survives its block ack; if predicted block writes displace and restore the block in one use, the ack restores the retained entity. Server block entity data merges immediately, including during an open prediction.
    fn predict_set_block_entity_data(&mut self, pos: [i32; 3], data: &Compound) -> bool;
    /// Side: client.
    /// `Inventory.setItem` in a block use's prediction, numbered as `PlayerRef::with_inventory`; as in vanilla only the server's slot sync corrects it. False elsewhere, past slot 42 or for a bad stack.
    fn predict_set_inventory_slot(&mut self, slot: u32, stack: Option<ItemStack>) -> bool;
    /// Side: client.
    /// `FoodData.eat(nutrition, saturationModifier)` on this client's player inside a block use's prediction (`right_click_block`, the use Parts and item `use_on`), visible immediately to client reads (`needs_food`, `has_enough_food`, `can_eat`, `food`) and the HUD with Java's clamps and float arithmetic. No block ack undoes it; only the server's health packet corrects it. False outside a predicted use or when no local player body is present.
    fn predict_feed(&mut self, nutrition: i32, saturation_modifier: f32) -> bool;
}
