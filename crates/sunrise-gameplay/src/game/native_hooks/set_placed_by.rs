use mod_api::{EntityRef, LevelRef};
use sunrise_items::items::ItemStack;
use sunrise_world::registry::BlockStateId;

impl crate::game::ServerGame<'_> {
    /// The block's own `Block.setPlacedBy`, before the separate item notice.
    pub(in crate::game) fn native_set_placed_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockStateId,
        placer: Option<EntityRef>,
        stack: Option<&ItemStack>,
    ) {
        self.fire_set_placed_by(lp, level, pos, state, placer, stack);
    }
}
