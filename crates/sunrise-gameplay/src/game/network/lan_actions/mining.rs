use super::*;
use crate::game::server_side::lan_crafting::NO_RECORD;
use crate::game::server_side::players::ServerPlayersRef;
use sunrise_sim::lan::PlayerBodies as _;

impl crate::game::ServerGame<'_> {
    /// Guest `conn` (at `gi`) breaks the block at `pos` at once, as a fake player's `BreakBlock`
    /// does: `handleBlockBreakAction`'s reach, build height, spawn protection and border, then
    /// `ServerPlayerGameMode.destroyBlock`, with its game-mode and tool rules, the native mods'
    /// `break_block`, the tool's wear and the drops, and no digging time. Outside creative, a
    /// block no digging breaks (destroy time -1) stays. True when the block broke.
    pub(in crate::game) fn guest_break_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        conn: u32,
        gi: usize,
        pos: [i32; 3],
    ) -> Result<bool, ActionRefused> {
        let Some(host) = self.server.lan.as_ref() else {
            return Err(ActionRefused::Stale);
        };
        let context = &host.hub.loop_context;
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let guest = &host.hub.guests[gi];
        let body = players.body_view(guest.player).expect(NO_RECORD);
        let mode =
            sunrise_sim::lan::PlayerRecords::mode_view(&players, guest.player).expect(NO_RECORD);
        if !guest.within_interaction_range(context, body, mode, pos, 1.0) {
            return Err(ActionRefused::OutOfReach);
        }
        let (min_y, max_y) = (
            lp.common.lv.world.shape.min_y,
            lp.common.lv.world.shape.max_y() - 1,
        );
        if !(min_y..=max_y).contains(&pos[1])
            || self.under_spawn_protection(gi, pos)
            || !lp
                .common
                .lv
                .border
                .contains(f64::from(pos[0]), f64::from(pos[2]))
        {
            return Err(ActionRefused::Protected);
        }
        let before = lp.common.lv.world.block(pos[0], pos[1], pos[2]);
        if self.common.res.facts().is_air(before) {
            return Ok(false);
        }
        // A survival player reaches `destroyBlock` only through its digging, which makes no
        // progress on a block of destroy time -1 (bedrock, barriers, command blocks): only a
        // creative one breaks those.
        if !mode.creative() && self.common.res.facts().get(before).hardness < 0.0 {
            return Ok(false);
        }
        self.guest_destroy_at(lp, gi, conn, pos)
            .map_err(|_| ActionRefused::Stale)?;
        Ok(lp.common.lv.world.block(pos[0], pos[1], pos[2]) != before)
    }

    /// `level.destroyBlockProgress(id, pos, -1)` for a guest: its crack on `pos` is gone, for the
    /// host and the other guests.
    /// A player who dies digs and uses nothing any more: the block it was
    /// breaking, or had left to break (`hasDelayedDestroy`), stays, and its
    /// crack goes. Respawning gives it a new ServerPlayerGameMode (#1315).
    pub(in crate::game) fn guest_forget_digging(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
    ) {
        let Some(play) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| self.server.players.by_conn_mut(host, conn))
        else {
            return;
        };
        let cracked = play
            .server
            .digging
            .take()
            .filter(|_| play.server.last_progress >= 0);
        play.common.mining = None;
        play.server.delayed = None;
        // Respawning gives it a new ServerPlayerGameMode: the clock goes with the body.
        play.server.destroy_pos = None;
        play.server.destroy_delay = 0;
        play.common.using = None;
        play.server.last_progress = -1;
        if let Some((pos, _)) = cracked {
            self.guest_crack_gone(lp, conn, pos);
        }
    }
    pub(in crate::game) fn guest_crack_gone(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        pos: [i32; 3],
    ) {
        self.guest_crack_progress(lp, conn, pos, -1);
    }
    /// Only other players strictly within 32 blocks receive crack updates.
    pub(in crate::game) fn guest_crack_progress(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        conn: u32,
        pos: [i32; 3],
        progress: i32,
    ) {
        let Some(id) = self
            .server
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.entity_id)
        else {
            return;
        };
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        host.hub.broadcast_near(
            lp.lv.hub_level(),
            [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])],
            32.0,
            &C::BlockDestruction(play::BlockDestruction {
                id,
                pos,
                progress: progress as u8,
            }),
            Some(conn),
            &crate::game::server_side::players::ServerPlayersRef::new(
                &self.server.players,
                &lp.common.pl,
                &lp.pl,
            ),
        );
    }
}
