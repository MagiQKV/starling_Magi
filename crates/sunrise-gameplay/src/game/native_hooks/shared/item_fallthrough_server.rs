use super::*;

impl crate::game::ServerGame<'_> {
    pub(crate) fn use_item_fallthrough(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        on_block: bool,
    ) -> Option<bool> {
        if on_block {
            return None;
        }
        if let Some(answer) = self.right_click_item(lp, self.common.hand, stack) {
            self.swing_for_result(lp, answer);
            return Some(answer.consumes_action());
        }
        self.use_item_in_hand(lp, stack)
    }
    /// Finish all useOn handlers, including placement, before entering Item.use.
    pub(crate) fn use_target_then_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hit: &sunrise_gameplay_common::game::Hit,
    ) -> sunrise_game_data::Result<bool> {
        self.server.guest_use = Some(sunrise_gameplay_common::game::GuestUse::on_block(
            self.common.hand,
        ));
        let result = self.with_block_use_original(lp, self.common.hand, |g, lp| {
            let result = g.use_hand(lp, Some(hit));
            if matches!(result, Ok(true)) && !g.server.use_failed {
                g.finish_block_use(lp, hit.pos, g.hand);
            }
            result
        });
        self.server.guest_use = None;
        if result? {
            return Ok(true);
        }
        self.use_hand(lp, None)
    }
}

use sunrise_gameplay_common::game::native_hooks::item_fallthrough::ItemFallthroughGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::use_item_hand::UseItemHandGameExt1 as _;
