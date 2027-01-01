//! Whether one player's client is shown another, by the rules the entity tracker follows, and a
//! block-change acknowledgement and a block shown to one player.
use mod_api::{PlayerRef, PlayerWorldRefusal as Refusal};
use sunrise_protocol::packets::play::{self, Clientbound as C};
use sunrise_sim::lan::{
    PlayerBodies as _, PlayerRecords as _, guest::Guest, player_shown::player_shown,
};
use sunrise_world::registry::BlockStateId;

/// `BlockPos.asLong` packs x and z in 26 signed bits and y in 12: a value outside wraps.
const HORIZONTAL: std::ops::Range<i32> = -(1 << 25)..(1 << 25);
const VERTICAL: std::ops::Range<i32> = -(1 << 11)..(1 << 11);

impl crate::game::ServerGame<'_> {
    /// The server's record of a player in its list, by handle.
    fn listed_guest(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<&Guest, Refusal> {
        let key = self.server_player_key(lp, player).ok_or(Refusal::Stale)?;
        let guest = self.player_key_row(key).ok_or(Refusal::Stale)?;
        if guest.is_fake() {
            Err(Refusal::NoConnection)
        } else if guest.placed {
            Ok(guest)
        } else {
            Err(Refusal::Stale)
        }
    }
    /// The connection of a player a client stands behind, in their turn or out of it.
    pub(in crate::game::server_side) fn player_connection(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<u32, Refusal> {
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        let view = self.player_handle_view(lp, player).ok_or(Refusal::Stale)?;
        let conn = if self.player_in_turn(view.key()) {
            self.server
                .players
                .actor_conn()
                .ok_or(Refusal::NoConnection)?
        } else {
            let guest = self.player_key_row(view.key()).ok_or(Refusal::Stale)?;
            if guest.is_fake() {
                return Err(Refusal::NoConnection);
            }
            guest.conn
        };
        let guest = self.server.lan.as_ref().and_then(|lan| lan.hub.guest(conn));
        match guest {
            Some(guest) if !guest.is_fake() => Ok(conn),
            Some(_) => Err(Refusal::NoConnection),
            None => Err(Refusal::Stale),
        }
    }
    /// `ackBlockChangesUpTo` for a connected player: the hub's pending ack, sent after the
    /// next tick's block changes.
    pub(in crate::game) fn player_ack_block_changes(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        sequence: i32,
    ) -> Result<(), Refusal> {
        let conn = self.player_connection(lp, player)?;
        if sequence < 0 {
            return Err(Refusal::NegativeSequence { sequence });
        }
        let host = self.server.lan.as_ref().ok_or(Refusal::Stale)?;
        host.hub.ack(conn, sequence);
        Ok(())
    }
    /// `Player.sendBlockChange`: one `BlockUpdate` to that player's client, now.
    pub fn player_show_block(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        pos: [i32; 3],
        state: BlockStateId,
    ) -> Result<(), Refusal> {
        let conn = self.player_connection(lp, player)?;
        let [x, y, z] = pos;
        if !(HORIZONTAL.contains(&x) && VERTICAL.contains(&y) && HORIZONTAL.contains(&z)) {
            return Err(Refusal::PositionNotSendable { pos });
        }
        if self.common.pack.assets.registry.state(state).is_none() {
            return Err(Refusal::UnknownState);
        }
        let guest = self
            .server
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.guest(conn))
            .ok_or(Refusal::Stale)?;
        guest.send(&C::BlockUpdate(play::BlockUpdate {
            pos,
            state: state.0 as i32,
        }));
        Ok(())
    }
    /// `ServerPlayer.broadcastToPlayer` of `target` for `viewer` (`lan::player_shown`).
    pub(in crate::game) fn player_sees(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        viewer: PlayerRef,
        target: PlayerRef,
    ) -> Result<bool, Refusal> {
        if !self.common.is_logical_server() {
            return Err(Refusal::Client);
        }
        let (v, t) = (
            self.listed_guest(lp, viewer)?,
            self.listed_guest(lp, target)?,
        );
        if v.uuid == t.uuid {
            return Ok(true);
        }
        let hidden = self
            .server
            .lan
            .as_ref()
            .and_then(|lan| lan.hub.hidden.get(&t.uuid).copied());
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        let watching = players
            .body_view(t.player)
            .expect(crate::game::lan_crafting::NO_RECORD)
            .presence
            .watching;
        let v_mode = players
            .mode_view(v.player)
            .expect(crate::game::lan_crafting::NO_RECORD);
        let t_mode = players
            .mode_view(t.player)
            .expect(crate::game::lan_crafting::NO_RECORD);
        Ok(player_shown(
            v_mode.spectator(),
            v_mode.permission,
            t_mode.spectator(),
            watching,
            hidden,
        ))
    }
}
