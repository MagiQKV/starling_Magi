use mod_api::{BlockEntityRef, ExplosionStart};
use sunrise_core::position::BlockPos;
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn native_on_block_exploded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: BlockPos,
        state: BlockStateId,
        block_entity: Option<BlockEntityRef>,
        explosion: &ExplosionStart<'_>,
    ) {
        self.fire_on_block_exploded(lp, pos, state, block_entity, explosion);
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn notify_block_exploded(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        state: BlockStateId,
        explosion: &mod_api::ExplosionStart<'_>,
    ) {
        if !self.common.is_logical_server()
            || !sunrise_gameplay_common::game::api_values::block_state::block_listens(
                mod_api::HookId::OnBlockExploded,
                state,
            )
        {
            return;
        }
        let block_entity = self
            .level(lp, lp.common.lv.dim().id())
            .and_then(|level| self.block_entity(lp, level, pos));
        self.contained_block_exploded(
            lp,
            BlockPos::new(pos[0], pos[1], pos[2]),
            state,
            block_entity,
            explosion,
        );
    }
}
use sunrise_gameplay_common::game::native_block_entity_read::NativeBlockEntityReadGameExt1 as _;

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
