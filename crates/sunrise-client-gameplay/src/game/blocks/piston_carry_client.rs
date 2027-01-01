use crate::game::ClientGame;
use sunrise_core::position::BlockPos;

impl ClientGame<'_> {
    /// A client's moving piston at `at` once the server's block took its
    /// place (`LevelChunk.setBlockState`), with the block entity its copy
    /// carried: the server sends its own (`BlockEntityData`).
    pub(in crate::game::client_side) fn forget_moving_piston(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        at: BlockPos,
    ) {
        lp.common
            .lv
            .block_ticks
            .moving_pistons
            .retain(|(p, _)| *p != at);
        lp.common
            .lv
            .world
            .block_entities
            .discard_carried(&(at.x, at.y, at.z));
    }
}
