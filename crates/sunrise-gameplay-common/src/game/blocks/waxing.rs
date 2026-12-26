//! `HoneycombItem.getWaxed` for the player's and the dispenser's honeycomb.
use super::native_block_tables::BlockTables;
use sunrise_world::registry::BlockStateId;

impl crate::game::CommonGame<'_> {
    /// The waxed twin of `state`; see [`BlockTables::honeycomb_waxed`].
    pub fn honeycomb_waxed(&self, state: BlockStateId) -> Option<BlockStateId> {
        BlockTables::new(&self.res, &self.pack).honeycomb_waxed(state)
    }
}
