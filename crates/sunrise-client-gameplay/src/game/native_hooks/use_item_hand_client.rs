use super::*;
use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

impl crate::game::ClientGame<'_> {
    /// `Player.interactOn`: Fail skips this interaction, not the hand loop.
    pub(in crate::game) fn entity_interaction(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        hand: Hand,
        id: i32,
    ) -> Option<bool> {
        if self.common.spectator(&lp.common)
            || !mod_api::__private::listened(mod_api::HookId::EntityInteract)
        {
            return None;
        }
        let kind = self.client_entity_interaction_kind(lp, id)?;
        let stack = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned());
        let mut result = None;
        self.native_entity_interact(lp, hand, id, &kind, stack.as_ref(), &mut result);
        match result? {
            mod_api::InteractionResult::Pass | mod_api::InteractionResult::TryWithEmptyHand => None,
            answer => Some(self.with_hand(lp, hand, |g, lp| g.interaction_consumed(lp, answer))),
        }
    }

    pub(in crate::game) fn client_item_interaction(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        hand: Hand,
        stack: &ItemStack,
    ) -> Option<bool> {
        if let Some(answer) = self.right_click_item(lp, hand, stack) {
            if answer == mod_api::InteractionResult::Success {
                self.with_hand(lp, hand, |game, lp| game.swing_arm(lp));
            }
            return Some(answer.consumes_action());
        }
        self.with_hand(lp, hand, |g, lp| g.use_item_in_hand(lp, stack))
    }
}

use sunrise_gameplay_common::game::native_hooks::base::GameHooks as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::item_fallthrough::ItemFallthroughGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::use_item_hand::UseItemHandGameExt1 as _;
