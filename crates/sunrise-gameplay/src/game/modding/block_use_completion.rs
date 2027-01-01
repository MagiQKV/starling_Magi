use super::*;

impl crate::game::ServerGame<'_> {
    /// The game mode's item-phase trigger is separate from item-internal triggers.
    pub(in crate::game::server_side) fn finish_item_block_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: Option<&Hit>,
        original: &ItemStack,
    ) -> sunrise_game_data::Result<bool> {
        if let Some(hit) = hit {
            self.trigger_block(lp, "minecraft:item_used_on_block", hit.pos, original);
        }
        Ok(true)
    }

    /// Run one block use with an isolated original stack, restoring the outer
    /// operation even when a listener unwinds. Replacements never edit this value.
    pub fn with_block_use_original<R>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hand: Hand,
        action: impl FnOnce(&mut Self, &mut crate::game::server_side::ServerTurn) -> R,
    ) -> R {
        let original = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned());
        let depth = self.server.block_use_original.len();
        self.server.block_use_original.push((hand, original));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| action(self, lp)));
        self.server.block_use_original.truncate(depth);
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// Apply an engine in-place edit to the acting hand and its operation original.
    pub(in crate::game) fn edit_block_use_stack(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        edit: impl Fn(&mut Option<ItemStack>),
    ) {
        edit(self.common.held_mut(&mut lp.common));
        if let Some((hand, original)) = self.server.block_use_original.last_mut()
            && *hand == self.common.hand
        {
            edit(original);
        }
    }

    /// Complete a consuming use with the stack held when block use started,
    /// including the action's own in-place consumption, damage, component edits,
    /// and creative-mode count restore. An exhausted stack is reported empty.
    /// Listener hand replacements and whole replacements by the action (such as
    /// a bucket becoming a water bucket) do not change the reported original.
    /// This matches vanilla passing the same stack object it read before the action.
    pub fn finish_block_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        _hand: Hand,
    ) {
        let stack = self
            .server
            .block_use_original
            .last_mut()
            .and_then(|(_, stack)| stack.take())
            .unwrap_or_else(|| ItemStack::new("minecraft:air", 0));
        sunrise_level::spans::time("use_advancements", || {
            self.trigger_any_block_use(lp, pos, &stack);
        });
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
