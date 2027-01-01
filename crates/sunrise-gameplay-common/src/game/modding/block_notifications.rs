//! A client block notification is not a save mutation.
use sunrise_core::position::BlockPos;
use sunrise_level::world::World;

impl crate::game::CommonGame<'_> {
    pub fn notify_block_clients(&mut self, lp: &mut crate::game::CommonTurn, pos: (i32, i32, i32)) {
        notify_block_clients(&mut lp.lv.world, pos);
    }
}

/// `ServerLevel.sendBlockUpdated`: mark the chunk for client updates and invalidate the path type.
pub fn notify_block_clients(world: &mut World, pos: (i32, i32, i32)) {
    world.path_type_block_updated(BlockPos::new(pos.0, pos.1, pos.2));
    world.log_block_change(pos);
}
