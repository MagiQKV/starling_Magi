//! Server-side `PlayerRef` post-effect access (`ServerPlayer.getPostEffects`,
//! `addPostEffect`, `removePostEffect`, `clearPostEffects`), sharing state and
//! `ClientboundPostEffectsPacket` dirty tracking with `/posteffect`.

use crate::game::ServerGame;
use mod_api::{Identifier, PlayerRef, PlayerWorldRefusal};

enum PostEffectsTarget {
    Guest(u32),
    Local,
}

fn matches_effect(stored: &str, effect: &Identifier) -> bool {
    match stored.split_once(':') {
        Some((ns, path)) => {
            (if ns.is_empty() { "minecraft" } else { ns }) == effect.namespace()
                && path == effect.path()
        }
        None => effect.namespace() == "minecraft" && stored == effect.path(),
    }
}

impl ServerGame<'_> {
    fn post_effects_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<PostEffectsTarget, PlayerWorldRefusal> {
        if !self.is_logical_server() {
            return Err(PlayerWorldRefusal::Client);
        }
        let key = self
            .server_player_key(lp, player)
            .ok_or(PlayerWorldRefusal::Stale)?;
        if self.server.lan.is_some() {
            if let Some(guest) = self.player_key_row(key)
                && ((guest.joined() && guest.participates_online())
                    || (guest.placed && guest.is_fake()))
            {
                return Ok(PostEffectsTarget::Guest(guest.conn));
            }
            return Err(PlayerWorldRefusal::Stale);
        }
        if self.server.serving.is_some()
            && self
                .common
                .level
                .player_uuid
                .map(sunrise_sim::lan::playerdata::ints_uuid)
                == Some(player.uuid())
            && lp.common.pl.player.as_ref().is_some_and(|body| {
                self.server_player_body(lp, player)
                    .is_some_and(|handle| body.entity_id as u32 == handle.id().get())
            })
        {
            return Ok(PostEffectsTarget::Local);
        }
        Err(PlayerWorldRefusal::Stale)
    }

    fn edit_player_post_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        edit: impl FnOnce(&mut Vec<String>) -> bool,
    ) -> Result<bool, PlayerWorldRefusal> {
        match self.post_effects_target(lp, player)? {
            PostEffectsTarget::Guest(conn) => {
                use sunrise_sim::lan::PlayerProgress as _;
                let host = self.server.lan.as_mut().ok_or(PlayerWorldRefusal::Stale)?;
                let key = host
                    .hub
                    .guest(conn)
                    .ok_or(PlayerWorldRefusal::Stale)?
                    .player;
                let mut players = crate::game::server_side::players::ServerPlayers::new(
                    &mut self.server.players,
                    &mut lp.common.pl,
                    &mut lp.pl,
                );
                let progress = players
                    .progress_parts(key)
                    .ok_or(PlayerWorldRefusal::Stale)?;
                let changed = edit(&mut progress.data.post_effects);
                host.hub
                    .update_guest(conn, |guest| guest.post_effects_dirty |= changed)
                    .ok_or(PlayerWorldRefusal::Stale)?;
                Ok(changed)
            }
            PostEffectsTarget::Local => Ok(edit(&mut self.server.cmds.0.post_effects)),
        }
    }

    /// `ServerPlayer.getPostEffects`: ordered active post effects on this server player.
    pub(in crate::game) fn player_post_effects(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<Vec<Identifier>, PlayerWorldRefusal> {
        let list = match self.post_effects_target(lp, player)? {
            PostEffectsTarget::Guest(conn) => {
                use sunrise_sim::lan::PlayerProgress as _;
                let key = self
                    .server
                    .lan
                    .as_ref()
                    .and_then(|host| host.hub.guest(conn))
                    .ok_or(PlayerWorldRefusal::Stale)?
                    .player;
                let players = crate::game::server_side::players::ServerPlayersRef::new(
                    &self.server.players,
                    &lp.common.pl,
                    &lp.pl,
                );
                players
                    .progress_view(key)
                    .ok_or(PlayerWorldRefusal::Stale)?
                    .data
                    .post_effects
                    .clone()
            }
            PostEffectsTarget::Local => self.server.cmds.0.post_effects.clone(),
        };
        Ok(list
            .iter()
            .filter_map(|entry| Identifier::parse(entry).ok())
            .collect())
    }

    /// `ServerPlayer.addPostEffect`: appends `effect` if absent and marks dirty for sync.
    pub(in crate::game) fn player_add_post_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        effect: &Identifier,
    ) -> Result<bool, PlayerWorldRefusal> {
        self.edit_player_post_effects(lp, player, |list| {
            if list.iter().any(|entry| matches_effect(entry, effect)) {
                false
            } else {
                list.push(effect.to_string());
                true
            }
        })
    }

    /// `ServerPlayer.removePostEffect`: removes `effect` if present and marks dirty for sync.
    pub(in crate::game) fn player_remove_post_effect(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        effect: &Identifier,
    ) -> Result<bool, PlayerWorldRefusal> {
        self.edit_player_post_effects(lp, player, |list| {
            let Some(pos) = list.iter().position(|entry| matches_effect(entry, effect)) else {
                return false;
            };
            list.remove(pos);
            true
        })
    }

    /// `ServerPlayer.clearPostEffects`: clears all active post effects and marks dirty for sync.
    pub(in crate::game) fn player_clear_post_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<bool, PlayerWorldRefusal> {
        self.edit_player_post_effects(lp, player, |list| {
            if list.is_empty() {
                false
            } else {
                list.clear();
                true
            }
        })
    }
}
