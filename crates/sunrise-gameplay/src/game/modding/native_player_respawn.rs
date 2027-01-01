//! A server mod's respawn of a dead player (`PlayerRef::respawn`): the Respawn button, pressed
//! for them; and where a player would respawn (`PlayerRef::respawn_target`), without it.
use super::{Dim, respawn_anchor::RespawnConfig};
use mod_api::{PlayerRef, RespawnRefusal, RespawnTarget, RespawnTargetUnavailable};
use sunrise_core::geometry::Vec3;

impl crate::game::ServerGame<'_> {
    /// The Respawn button for a dead player (`handleClientCommand`'s `PERFORM_RESPAWN`), outside
    /// every player's hook. Each refusal is a variant of [`RespawnRefusal`], checked in its order.
    pub(in crate::game) fn player_respawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<(), RespawnRefusal> {
        if !self.common.is_logical_server() {
            return Err(RespawnRefusal::Client);
        }
        if self.server.players.actor_conn().is_some()
            || !self.common.player_state.cloning_players.is_empty()
        {
            return Err(RespawnRefusal::InPlayerHook);
        }
        let view = self.player_handle_view(lp, player);
        // The world's own player has no connection: it respawns through its own screen.
        if view
            .as_ref()
            .is_some_and(|view| self.player_in_turn(view.key()))
        {
            return Err(RespawnRefusal::NoConnection);
        }
        let row = view
            .as_ref()
            .and_then(|view| Some((view, self.player_key_row(view.key())?)));
        let (conn, has_health, won_game) = match row {
            None => {
                let guest = self
                    .online_player_read(lp, player)
                    .filter(|g| g.respawning)
                    .ok_or(RespawnRefusal::Stale)?;
                (
                    guest.conn,
                    guest.body.body.health() > 0.0,
                    guest.progress.data.won_game,
                )
            }
            Some((_, guest)) if guest.is_fake() => return Err(RespawnRefusal::NoConnection),
            Some((view, guest)) => (
                guest.conn,
                view.body().body.health() > 0.0,
                view.server().data.won_game,
            ),
        };
        // `handleClientCommand`: the credits button respawns even a living player.
        if has_health && !won_game {
            return Err(RespawnRefusal::Alive);
        }
        self.guest_respawn(lp, conn);
        Ok(())
    }

    /// `ServerPlayer.findRespawnPositionAndUseSpawnBlock(false, DO_NOTHING)`, as `EndPortalBlock`
    /// asks it: the bed or charged anchor of the player's point, in that level, with no charge
    /// used up; else the world spawn's column, `missing_respawn_block` when the point gave
    /// nothing (`TeleportTransition.missingRespawnBlock`), not when there was no point or its
    /// level is gone (`TeleportTransition.createDefault`). Each level it reads is put in place
    /// for the read, and the caller's back before it returns.
    pub(in crate::game) fn player_respawn_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<RespawnTarget, RespawnTargetUnavailable> {
        let view = self
            .player_handle_view(lp, player)
            .ok_or(RespawnTargetUnavailable::Stale)?;
        let saved = if self.player_in_turn(view.key()) {
            view.server().respawn.live().map(|c| c.saved())
        } else {
            view.mode().respawn_saved.cloned()
        };
        let config = saved.as_ref().and_then(RespawnConfig::from_saved);
        let back = lp.common.lv.dim();
        let found = self.in_level_for_read(lp, back, config.map(|c| c.dim), |game, lp| {
            let c = config.expect("a level only with a point");
            Ok(game.respawn_point_target(lp, c))
        });
        let missing = match found {
            Some(Ok(Some(target))) => return Ok(target),
            Some(Err(refusal)) => return Err(refusal),
            Some(Ok(None)) => true,
            None => false,
        };
        let spawn = self.world_spawn_level();
        self.in_level_for_read(lp, back, Some(spawn), |game, lp| {
            game.world_spawn_target(lp, spawn, missing)
        })
        .expect("a level is named")
    }

    /// `read` with `dim` in place, then the level `back` again; None for no level. Refused with
    /// `InPlayerHook` when `dim` is not in place and a player's state is swapped in, and with
    /// `Stale` when it is not loaded or cannot be entered.
    fn in_level_for_read<T>(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        back: Dim,
        dim: Option<Dim>,
        read: impl FnOnce(
            &mut Self,
            &mut crate::game::server_side::ServerTurn,
        ) -> Result<T, RespawnTargetUnavailable>,
    ) -> Option<Result<T, RespawnTargetUnavailable>> {
        let dim = dim?;
        if dim != lp.common.lv.dim()
            && (self.server.players.actor_conn().is_some()
                || !self.common.player_state.cloning_players.is_empty())
        {
            return Some(Err(RespawnTargetUnavailable::InPlayerHook));
        }
        debug_assert_eq!(
            lp.common.lv.dim(),
            back,
            "the caller's `back` is the level in place"
        );
        let Some(id) = crate::game::server_side::levels::LevelId::loaded(lp, self, dim) else {
            log::warn!("{} is not loaded for a respawn target", dim.id());
            return Some(Err(RespawnTargetUnavailable::Stale));
        };
        match self.run_in_level(lp, id, read) {
            Err(e) => {
                log::error!("could not enter {} for a respawn target: {e:?}", dim.id());
                Some(Err(RespawnTargetUnavailable::Stale))
            }
            Ok(answer) => Some(answer),
        }
    }

    /// `ServerPlayer.findRespawnAndUseSpawnBlock(level, config, false)` with the point's level in
    /// place: `Level.getBlockState` loads its column to FULL first (not outside the level's
    /// height, where it reads air without loading).
    fn respawn_point_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        c: RespawnConfig,
    ) -> Option<RespawnTarget> {
        let [x, y, z] = c.pos;
        if lp.common.lv.world.shape.contains_y(y)
            && let Err(e) = self.load_full_chunk(lp, None, (x >> 4, z >> 4))
        {
            log::warn!(
                "the respawn point's chunk at {:?} did not load: {e:?}",
                c.pos
            );
        }
        let found = self.find_respawn_and_use(lp, c, false).unwrap_or_else(|e| {
            log::error!("reading the respawn point at {:?} failed: {e}", c.pos);
            None
        });
        let (at, yaw, pitch) = found?;
        Some(self.respawn_target(lp, c.dim, at, [yaw, pitch], false))
    }

    /// `TeleportTransition.missingRespawnBlock` or `createDefault` with the world spawn's level
    /// in place: `findAdjustedSharedSpawnPos` (the spawn search around the world spawn, which
    /// holds a `SPAWN_SEARCH` ticket on the chunk it waits for) and the world spawn's angle.
    fn world_spawn_target(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawn: Dim,
        missing: bool,
    ) -> Result<RespawnTarget, RespawnTargetUnavailable> {
        let [x, y, z] = self.world_spawn_position();
        let at = if self.common.level.world_spawn.is_some() {
            match self.search_spawn(lp, [x, y, z].map(|v| v.floor() as i32), &mut None) {
                Ok(at) => at,
                Err(chunk) => {
                    lp.lv
                        .chunk_ticking
                        .tickets
                        .add_spawn(chunk, sunrise_sim::ticket_levels::SpawnTicketKind::Search);
                    return Err(RespawnTargetUnavailable::Loading);
                }
            }
        } else {
            Vec3::new(x, y, z)
        };
        let angle = self.common.level.world_spawn_angle;
        Ok(self.respawn_target(lp, spawn, at, angle, missing))
    }

    fn respawn_target(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        dim: Dim,
        at: Vec3,
        [yaw, pitch]: [f32; 2],
        missing_respawn_block: bool,
    ) -> RespawnTarget {
        RespawnTarget::from(mod_api::__private::built::RespawnTarget {
            level: self
                .level(lp, dim.id())
                .expect("the level was in place for the read"),
            position: [at.x, at.y, at.z],
            yaw,
            pitch,
            missing_respawn_block,
        })
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
