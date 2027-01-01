use super::*;
use mod_api::SwimmingCheck;

impl crate::game::ClientGame<'_> {
    pub(in crate::game) fn client_ask_swim_eligibility(
        &self,
        lp: &crate::game::ClientTurn,
        check: SwimmingCheck,
    ) -> Option<bool> {
        let player = self.local_player()?;
        let body = self.client_player_body(player)?;
        if Some(body.id().get()) != lp.common.pl.player.as_ref().map(|p| p.entity_id as u32) {
            return None;
        }
        let mut answer = None;
        self.native_can_start_swimming(lp, player, LogicalSide::Client, check, &mut answer);
        answer
    }
}

use sunrise_gameplay_common::game::native_hooks::can_start_swimming::GameHooks as _;

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
