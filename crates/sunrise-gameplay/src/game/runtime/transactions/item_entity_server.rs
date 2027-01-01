//! Server-side item entity transaction journal writers.
use crate::game::ServerGame;
use sunrise_gameplay_common::game::transactions::{After, KeptItemEntity, LevelKey};
use sunrise_items::items::ItemStack;
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// Sets an item place's stack. A drained place discards the item on commit.
    pub(in crate::game) fn journal_set_item_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        stack: ItemStack,
    ) -> bool {
        let Some(key) = mod_api::EntityId::new(id)
            .and_then(|eid| lp.common.lv.store.by_id(eid))
            .and_then(|occ| occ.entity_key())
            .filter(|key| lp.common.lv.bodies.items.contains(*key))
        else {
            return false;
        };
        let level = LevelKey::of(&lp.common.lv);
        let Some(frame) = self.common.transactions.last_mut() else {
            return self.native_set_item_entity(lp, key, stack);
        };
        if stack.count == 0 {
            frame.queue(level, After::Emptied(id));
        }
        self.journal_replace_item_stack(lp, key, stack);
        true
    }

    /// `ItemEntity.setItem`: set the validated resident slot without the item-place removal action; `ItemEntity.tick` discards an empty stack.
    pub(in crate::game) fn journal_set_item_entity_at(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: Option<ItemStack>,
    ) {
        let stack = stack
            .filter(|stack| &*stack.item != "minecraft:air")
            .unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
        self.journal_replace_item_stack(lp, key, stack);
    }

    fn journal_replace_item_stack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        stack: ItemStack,
    ) {
        {
            let (item, kept) = self.journal_item_fields(lp, key);
            if let Some(kept) = kept {
                kept.stack
                    .get_or_insert_with(|| (item.stack.clone(), item.stack_revision));
            }
            item.stack = stack;
            item.stack_revision = item.stack_revision.wrapping_add(1);
        }
        self.sync_item_slots(lp, key, true);
    }

    /// Lend an item in the active level and the first-write journal of its innermost open frame.
    pub(in crate::game) fn journal_item_fields<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) -> (
        &'a mut sunrise_sim::entities::ItemEntity,
        Option<&'a mut KeptItemEntity>,
    ) {
        let level = LevelKey::of(&lp.common.lv);
        let item = lp
            .common
            .lv
            .bodies
            .items
            .get_mut(key)
            .expect("live item entity key");
        let kept = self
            .common
            .transactions
            .level_mut(level)
            .map(|journal| journal.item_entities.entry(key).or_default());
        (item, kept)
    }

    pub(in crate::game) fn journal_set_item_pickup_delay(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        ticks: i32,
    ) {
        let (item, kept) = self.journal_item_fields(lp, key);
        if let Some(kept) = kept {
            kept.pickup_delay.get_or_insert(item.pickup_delay);
        }
        item.pickup_delay = ticks;
    }

    pub(in crate::game) fn journal_set_item_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        target: Option<[i32; 4]>,
    ) {
        let (item, kept) = self.journal_item_fields(lp, key);
        if let Some(kept) = kept {
            kept.target.get_or_insert(item.target);
        }
        item.target = target;
    }
}
