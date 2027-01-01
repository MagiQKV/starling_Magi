use crate::game::ClientGame;

impl ClientGame<'_> {
    /// Retires the local player body and associated residency/client state.
    pub fn remove_local_player_body(&mut self, lp: &mut crate::game::ClientTurn) {
        self.side_remove_local_player_body(lp);
        self.client.player_model = None;
        self.client.player_model_synced = None;
        self.client.player_model_old = None;
    }
}

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;
