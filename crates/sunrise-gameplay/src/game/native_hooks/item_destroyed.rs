use mod_api::ItemEntityRef;
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;

impl crate::game::ServerGame<'_> {
    /// `IItemExtension.onDestroyed` (vanilla `ItemStack.onDestroyed`): a dropped item entity
    /// holding `stack` has reached zero health from `damage_type` and is about to be discarded.
    /// `drops` starts with any vanilla container spills and returns the validated stacks to spawn.
    #[inline(never)]
    pub(in crate::game) fn native_item_destroyed(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        item: ItemEntityRef,
        damage_type: &str,
        drops: &mut Vec<ItemStack>,
    ) {
        self.fire_item_destroyed(lp, stack, item, damage_type, drops);
        drops.retain(|stack| stack.count > 0);
    }

    /// Runs `ItemPart::item_destroyed` for the dropped item `key` names inside a transaction while
    /// the entity is still live with its original intact stack (`ItemEntity.hurtServer` ->
    /// `ItemStack.onDestroyed` -> `discard()`), returning the validated drops to spawn. With no
    /// listening part on this item, spills built-in contents in place with no transaction or
    /// extra clone.
    pub(in crate::game) fn destroy_item_entity_drops(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        damage_type: &str,
    ) -> Vec<ItemStack> {
        let Some(entry) = lp.common.lv.bodies.items.get_mut(key) else {
            return Vec::new();
        };
        let items = self.common.res.clone();
        if !mod_api::__private::item_listens(mod_api::HookId::ItemDestroyed, &entry.stack.item) {
            return entry.spill_destroyed_contents(items.items());
        }
        let vanilla_spilled = entry.peek_destroyed_contents(items.items());
        let stack = entry.stack.clone();
        let Some(handle) = self
            .server_entity_ref(lp, key)
            .and_then(|entity| self.server_item_entity(lp, entity))
        else {
            if let Some(entry) = lp.common.lv.bodies.items.get_mut(key) {
                return entry.spill_destroyed_contents(items.items());
            }
            return vanilla_spilled;
        };
        let mut drops = vanilla_spilled.clone();
        // One storage transaction around the dispatch. The hook runtime contains a listener's
        // panic itself (and disposes of its payload), so a failed listener shows here only as
        // a new isolated failure: the transaction then aborts, as it does on a refused commit.
        // Whenever the writes roll back, the listeners' drops are discarded with them and
        // vanilla's container spill is dropped instead.
        let failures = mod_api::runtime::isolated_failures();
        let settled = self.storage_transaction_settled(lp, |game, lp, _| {
            game.native_item_destroyed(lp, &stack, handle, damage_type, &mut drops);
            if mod_api::runtime::isolated_failures() == failures {
                Ok(())
            } else {
                Err(())
            }
        });
        let result = match settled {
            Ok(()) => drops,
            Err(_) => {
                log::warn!(
                    "item_destroyed for {}: a listener failed or the commit was refused; its writes were rolled back",
                    stack.item
                );
                vanilla_spilled
            }
        };
        if let Some(entry) = lp.common.lv.bodies.items.get_mut(key) {
            let _ = entry.spill_destroyed_contents(items.items());
        }
        result
    }
}
use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
