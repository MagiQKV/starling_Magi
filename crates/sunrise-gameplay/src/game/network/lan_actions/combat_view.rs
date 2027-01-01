//! Combat's view of players: an entity id resolved to the actor or a resting or suspended record, and the level's players in turn.
use super::*;
use crate::game::server_side::players::{Member, ServerPlayersRef, Suspension};
use sunrise_sim::lan::{GuestRead, PlayerBodies as _};

impl crate::game::ServerGame<'_> {
    /// Resolves a player entity id even when a nested turn suspended that player in its slot.
    pub fn combat_player(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<CombatPlayer<'_>> {
        if lp
            .common
            .pl
            .player
            .as_ref()
            .is_some_and(|p| p.entity_id as u32 == id)
        {
            return Some(CombatPlayer::Actor);
        }
        let host = self.server.lan.as_ref()?;
        let players = &self.server.players;
        if let Some(record) = players.console().filter(|record| {
            record
                .common
                .player
                .as_ref()
                .is_some_and(|p| p.entity_id as u32 == id)
        }) {
            return Some(CombatPlayer::Home {
                member: Member::Console,
                record,
                row: None,
            });
        }
        let g = host.hub.guests.iter().find(|g| g.entity_id as u32 == id)?;
        Some(CombatPlayer::Home {
            member: Member::Player(g.player),
            record: players.get(g.player)?,
            row: Some(GuestRead::of(g, players)?),
        })
    }

    /// Suspension metadata for a player resolved by [`Self::combat_player`], if suspended.
    pub(in crate::game) fn suspension_of(&self, player: &CombatPlayer<'_>) -> Option<Suspension> {
        match player {
            CombatPlayer::Actor => None,
            CombatPlayer::Home { member, .. } => self.server.players.suspension(*member),
        }
    }

    /// `ServerLevel.players()` in turn: the host's own player, then each guest in the level.
    pub fn for_each_player(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut f: impl FnMut(&mut Self, &mut crate::game::server_side::ServerTurn),
    ) {
        if lp.common.pl.player.is_some() && !self.server.players.actor_fake() {
            f(self, lp);
        }
        let Some(host) = self.server.lan.as_ref() else {
            return;
        };
        let players = ServerPlayersRef::new(&self.server.players, &lp.common.pl, &lp.pl);
        let level = lp.lv.hub_level();
        let conns: smallvec::SmallVec<[u32; 16]> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                host.hub.here(level, g)
                    && g.loaded
                    && players.body_view(g.player).is_some_and(|b| !b.death.dead)
            })
            .map(|g| g.conn)
            .collect();
        for conn in conns {
            self.as_player(lp, conn, &mut f);
        }
    }
}
