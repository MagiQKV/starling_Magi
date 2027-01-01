use mod_api::EntityRef;
use sunrise_core::position::BlockPos;
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    /// `IBlockExtension.canEntityDestroy`: the parts of `state` at `pos` may answer whether
    /// `entity` may destroy it. The host is read-only.
    #[inline(always)]
    pub(in crate::game) fn native_can_entity_destroy(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
        entity: EntityRef,
        may_destroy: &mut Option<bool>,
    ) {
        self.fire_can_entity_destroy(lp, pos, state, entity, may_destroy);
    }
}
