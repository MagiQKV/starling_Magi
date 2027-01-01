use super::*;
use mod_api::SwimmingCheck;

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn server_ask_swim_eligibility(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        check: SwimmingCheck,
    ) -> Option<bool> {
        let uuid = self.server.players.actor_uuid().or_else(|| {
            self.common
                .level
                .player_uuid
                .map(sunrise_sim::lan::playerdata::ints_uuid)
        })?;
        let player = self.player(lp, uuid)?;
        let body = self.server_player_body(lp, player)?;
        if Some(body.id().get()) != lp.common.pl.player.as_ref().map(|p| p.entity_id as u32) {
            return None;
        }
        let mut answer = None;
        self.native_can_start_swimming(lp, player, LogicalSide::Server, check, &mut answer);
        answer
    }
}

use sunrise_gameplay_common::game::native_hooks::can_start_swimming::GameHooks as _;

use sunrise_gameplay_common::game::native_server::NativeServerGameExt1 as _;
