use sunrise_core::position::BlockPos;
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    /// Positional `IBlockExtension.getAdjacentBlockPathType`: the neighbour's
    /// own classified `path_type` and position. `None` keeps fluid/vanilla fallback.
    pub(in crate::game) fn native_adjacent_block_path_type(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
        path_type: mod_api::PathType,
        adjacent: &mut Option<mod_api::PathType>,
    ) {
        self.fire_adjacent_block_path_type(lp, pos, state, path_type, adjacent);
    }
}
