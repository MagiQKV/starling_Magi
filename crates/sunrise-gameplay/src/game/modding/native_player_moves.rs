//! `player_move`: the game's half of a movement report the hub holds for the mods.
use crate::game::ServerGame;
use crate::game::server_side::players::ServerPlayers;
use sunrise_sim::lan::hub::Hub;

impl ServerGame<'_> {
    /// What the hub needs to know of the loaded mods each tick.
    pub(in crate::game) fn sync_hub_mod_flags(hub: &mut Hub) {
        hub.mods_loaded = !mod_api::__private::mods().is_empty();
        hub.moves_listened = mod_api::__private::listened(mod_api::HookId::PlayerMove);
    }

    /// The hub holds guest `conn`'s movement report: the mods hear it with the player's state
    /// swapped in and nothing of the hub borrowed, then the hub commits it or drops it and
    /// corrects the client. A report the hub no longer holds (the player left or was teleported
    /// first) is not heard.
    pub fn lan_player_move(&mut self, lp: &mut crate::game::server_side::ServerTurn, conn: u32) {
        let Some(report) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.pending_move_report(conn))
        else {
            return;
        };
        let mut cancel = false;
        self.as_player(lp, conn, |game, lp| {
            game.native_player_move(
                lp,
                report.player,
                report.from,
                report.from_rotation,
                report.to,
                report.to_rotation,
                &mut cancel,
            );
        });
        let mut players =
            ServerPlayers::new(&mut self.server.players, &mut lp.common.pl, &mut lp.pl);
        if let Some(movement) = self
            .server
            .lan
            .as_mut()
            .and_then(|host| host.hub.resolve_move(conn, !cancel, &mut players))
        {
            self.guest_accepted_move(lp, conn, movement);
        }
    }
}
