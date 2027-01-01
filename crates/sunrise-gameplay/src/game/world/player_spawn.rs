//! Placing the local player in a world it opened: at its saved position once the chunks around it
//! are lit, or at the world spawn, then capturing the mouse.
use super::*;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

impl crate::game::ServerGame<'_> {
    /// The player's body once its spawn area is lit; `None` while it is not.
    pub(in crate::game) fn prepare_spawn_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) -> Result<Option<Box<PlayerMotion>>> {
        if lp.common.pl.player.is_some() || !self.common.is_logical_server() {
            return Ok(None);
        }
        let saved = self
            .common
            .level
            .position
            .map(|p| Vec3::new(p[0], p[1], p[2]));
        if lp.common.pl.spawn.is_none() {
            lp.common.pl.spawn = self
                .common
                .level
                .spawn
                .map(|s| Vec3::new(s[0] + 0.5, s[1], s[2] + 0.5));
        }
        let feet = if let Some(p) = saved {
            let (cx, cz) = ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4);
            lp.lv.streaming.center = (cx, cz);
            if !(-1..=1).all(|dz| (-1..=1).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz))) {
                return Ok(None);
            }
            self.common.level.position = None;
            p
        } else if lp.common.pl.spawn.is_none() || self.server.player_spawn.is_some() {
            // A new world: its spawn, then the first player around it.
            if lp.common.pl.spawn.is_none() && !self.try_initialize_world_spawn(lp, false)? {
                return Ok(None);
            }
            let s = self
                .common
                .level
                .spawn
                .unwrap_or_default()
                .map(|v| v.floor() as i32);
            let Some(feet) = self.find_player_spawn(lp, s)? else {
                return Ok(None);
            };
            feet
        } else {
            let s = lp.common.pl.spawn.unwrap_or_default();
            let (cx, cz) = ((s.x.floor() as i32) >> 4, (s.z.floor() as i32) >> 4);
            lp.lv.streaming.center = (cx, cz);
            if !(-1..=1).all(|dz| (-1..=1).all(|dx| lp.lv.streaming.is_lit(cx + dx, cz + dz))) {
                return Ok(None);
            }
            let column = [s.x.floor() as i32, s.y.floor() as i32, s.z.floor() as i32];
            if self.common.level.world_spawn == Some(column) {
                // TeleportTransition.missingRespawnBlock: PlayerSpawnFinder
                // around the world spawn, not its exact column; its candidates'
                // chunks load first.
                let Some(feet) = self.find_player_spawn(lp, column)? else {
                    return Ok(None);
                };
                feet
            } else {
                // A spawnpoint: the stored column, lifted onto its current surface.
                let y = self
                    .common
                    .land_column(&lp.common, column[0], column[2])
                    .map_or(s.y, f64::from);
                Vec3::new(s.x, y.max(s.y), s.z)
            }
        };
        let mut player = PlayerMotion::new(self.common.motion, feet);
        player.yaw = lp.common.pl.yaw;
        let loading = self.server.restore_player_state;
        player.load_saved_state_once(&mut self.server.restore_player_state, &self.common.level)?;
        // Player.readAdditionalSaveData: a saved player whose XpSeed is missing or 0 draws one
        // from its own random as it loads; a new player (no saved data) keeps 0 (#6705).
        if loading && lp.pl.data.persistent.is_some() && lp.pl.data.xp_seed == 0 {
            lp.pl.data.xp_seed = player.random.next_int();
        }
        let spectator = lp.common.pl.mode == sunrise_command::args::GameMode::Spectator;
        player.may_fly = lp.common.pl.creative || spectator;
        player.invulnerable = lp.common.pl.creative || spectator;
        player.spectator = spectator;
        player.local_spectator = spectator;
        if spectator {
            player.flying = true;
        } else if !player.may_fly {
            player.flying = false;
        }
        player.respiration = lp.common.pl.armor[0]
            .as_ref()
            .map_or(0, |s| s.enchantment_level("minecraft:respiration") as i32);
        player.pitch = lp.common.pl.pitch;
        player.glider = self.common.glider_worn(&lp.common);
        self.common.previous_position = feet;
        let own_hook = self
            .own_profile_uuid(lp)
            .and_then(|owner| self.common.own_hook(&lp.common, owner))
            .and_then(|(key, _)| lp.common.lv.store.base(key).map(|base| base.id.get()));
        if let Some(id) = own_hook {
            self.remove_fishing_hook(lp, id);
        }
        if let Some(header) = self.server.players.installed_header_mut() {
            header.attachments.retire();
        }
        Ok(Some(Box::new(player)))
    }

    /// What follows the body's lease: its equipment, eye height and the clock.
    pub(in crate::game) fn finish_spawn_settle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        self.apply_equipment(lp);
        lp.common.pl.eye = 1.62;
        self.common.clock.reset();
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
