use sunrise_core::geometry::Direction;
use sunrise_items::items::ItemStack;
use sunrise_world::registry::BlockStateId;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// `DispenserBlock.getDispenseMethod`, before the item's `dispense_item`:
    /// the block the dispenser faces chooses what the dispense does, for any
    /// item, including vanilla items, on the authoritative server (not
    /// droppers). `state` is the block at `pos` moved by `facing` (air
    /// included), and the part is asked only for that block. An answer wins:
    /// no item part is asked and vanilla's behaviour
    /// doesn't run. The answer is `dispense_item`'s: a remainder of None
    /// empties the slot, `Some(stack)` replaces it (the hook owns
    /// consumption: no extra item is removed afterwards), and `event` is the
    /// level event played with the smoke: 1000 the click, 1001 the fail sound,
    /// or 0 for nothing at all. Leave answer None and `dispense_item` decides,
    /// as it did before.
    pub(in crate::game) fn native_dispense_method(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dimension: &str,
        pos: [i32; 3],
        facing: Direction,
        state: BlockStateId,
        stack: &ItemStack,
        answer: &mut Option<mod_api::Dispensed>,
        inert: &mut bool,
    ) {
        self.fire_dispense_method(lp, dimension, pos, facing, state, stack, answer, inert);
    }
}
