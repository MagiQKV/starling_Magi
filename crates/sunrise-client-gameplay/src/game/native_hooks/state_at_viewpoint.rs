use sunrise_core::position::BlockPos;
use sunrise_world::registry::BlockStateId;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `IBlockExtension.getStateAtViewpoint`: the state the camera at `viewpoint` sees of
    /// `state` at `pos`. `seen` starts at `state`; the block's parts may change it.
    pub(in crate::game) fn native_state_at_viewpoint(
        &self,
        lp: &crate::game::ClientTurn,
        state: BlockStateId,
        pos: BlockPos,
        viewpoint: [f64; 3],
        seen: &mut BlockStateId,
    ) {
        self.fire_state_at_viewpoint(lp, state, pos, viewpoint, seen);
    }
}
