//! `CommonPlayerSpawnInfo` for a guest: the login, respawn and travel packets share it.

use super::{Hub, levels::HubLevelId};
use crate::lan::{PlayerProgress, player_parts::NO_RECORD};
use sunrise_core::game_mode::GameMode;
use sunrise_protocol::packets::play;

impl Hub {
    /// The levels open on the server, in MinecraftServer.levelKeys order: the Login packet's
    /// `levels`. A runtime level is among them while it is open.
    pub fn level_keys(&self) -> Vec<String> {
        ["overworld", "the_end", "the_nether"]
            .map(|l| format!("minecraft:{l}"))
            .into_iter()
            .chain(
                self.config
                    .levels
                    .extra
                    .iter()
                    .map(|level| level.id.to_owned()),
            )
            .collect()
    }

    /// `CommonPlayerSpawnInfo`, with the player's `portalCooldown`.
    pub(in crate::lan) fn spawn_info(
        &self,
        level: HubLevelId,
        i: usize,
        portal_cooldown: i32,
        sea_level: i32,
        players: &impl PlayerProgress,
    ) -> play::SpawnInfo {
        let g = &self.guests[i];
        let row = self.row(level);
        let mode = players.mode_view(g.player).expect(NO_RECORD);
        let progress = self.progress_of(i, players);
        play::SpawnInfo {
            dimension_type: row.dimension_type(),
            dimension: row.key.id().to_owned(),
            seed: sunrise_core::biome::obfuscate_seed(
                self.config
                    .level_seeds
                    .get(row.key.id())
                    .copied()
                    .unwrap_or(self.config.seed),
            ),
            game_type: mode.game_mode(),
            previous_game_type: mode.previous_mode.map(GameMode::id),
            debug: self.debug_world,
            flat: self.flat_world,
            // Player.getLastDeathLocation.
            last_death: progress
                .data
                .last_death
                .as_ref()
                .map(|(dimension, pos)| play::GlobalPos {
                    dimension: dimension.clone(),
                    pos: *pos,
                }),
            portal_cooldown,
            sea_level,
        }
    }
}
