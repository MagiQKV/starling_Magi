use crate::game::ServerGame;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `ItemEntity.setItem` on a validated item entity, as a hopper's `addItem` leaves what it couldn't take; an empty stack discards it.
    pub(in crate::game) fn native_set_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: ItemStack,
    ) -> bool {
        if self.server.serving.is_none() && self.common.options.dedicated.is_none() {
            return false;
        }
        if stack.count == 0 {
            self.remove_dropped(lp, key);
        } else {
            lp.common
                .lv
                .bodies
                .items
                .get_mut(key)
                .expect("live item entity key")
                .stack = stack;
            self.sync_item_slots(lp, key, true);
        }
        true
    }
}
