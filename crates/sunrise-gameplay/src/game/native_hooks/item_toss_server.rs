use super::*;
use crate::game::server_side::acting_state::entity_key_of;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// `Player.drop`'s item entity for `thrown`, at `at` with motion `v`
    /// and `thrower`: made, heard by `item_toss`, then added to the level
    /// (`ServerLevel.addFreshEntity`). Its id, or None when a mod canceled
    /// the toss or kept it out of the level.
    pub(crate) fn toss_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        thrown: ItemStack,
        at: [f64; 3],
        v: [f64; 3],
        thrower: Option<[i32; 4]>,
    ) -> Option<u32> {
        self.push_item_entity(lp, thrown, at, Some(v), 40, None);
        let id = self.server.next_entity;
        let key = entity_key_of(lp, id).filter(|&key| lp.common.lv.bodies.items.contains(key));
        if let Some(item) = key.and_then(|key| lp.common.lv.bodies.items.get_mut(key)) {
            item.thrower = thrower;
        }
        if mod_api::__private::listened(mod_api::HookId::ItemToss)
            && let Some(item) = self.native_item_handle(id)
        {
            let player = self.native_acting_id(lp);
            let mut canceled = false;
            self.common.native_lifecycle.held_joins.push(id);
            self.native_item_toss(lp, player, item, &mut canceled);
            self.common.native_lifecycle.held_joins.pop();
            if canceled {
                // A canceled toss never enters the world; what was thrown is gone.
                if let Some(key) =
                    entity_key_of(lp, id).filter(|&key| lp.common.lv.bodies.items.contains(key))
                {
                    self.remove_dropped(lp, key);
                }
                self.forget_entity(lp, id);
                // What the listeners spawned waited behind the toss.
                self.native_joins_flush(lp, false, 0);
                return None;
            }
        }
        let _ = self.join_item_entity(lp, id, at);
        entity_key_of(lp, id)
            .is_some_and(|key| lp.common.lv.bodies.items.contains(key))
            .then_some(id)
    }
}

use sunrise_gameplay_common::game::native_hooks::ModGameExt1 as _;
