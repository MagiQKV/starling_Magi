use super::*;

impl crate::game::ServerGame<'_> {
    /// Sets a block in the current authoritative level through `Level.setBlock`.
    /// Returns false for another dimension, an invalid state, or no change.
    /// `flags` selects vanilla's neighbour, shape and client updates. A block
    /// entity block gets its block entity.
    pub fn native_set_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        dimension: &str,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        if !self.common.is_logical_server()
            || dimension != lp.common.lv.dim().id()
            || self.common.pack.assets.registry.state(state).is_none()
        {
            return false;
        }
        let changed = self.set_block_live(lp, pos, state, flags, true);
        let _ = self.server_process_level_events(lp);
        changed
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;
