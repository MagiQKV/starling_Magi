//! `Game` as the `CustomSpawnerLevel` the custom spawners run on: each service forwards to the game's own method.
use std::collections::HashSet;
use sunrise_game_data::gamerules::RuleIndex;
use sunrise_gameplay::custom_spawner::{
    CreatedMob, CustomSpawnerLevel, SpawnerParts, SpawnerPlayer,
};
use sunrise_gameplay_common::game::creatures::SpawnSite;
use sunrise_sim::mobs::{Species, raider, spawn_rules};

impl CustomSpawnerLevel for crate::game::server_side::ServerAt<'_, '_> {
    fn parts(&mut self) -> SpawnerParts<'_> {
        SpawnerParts {
            world: &mut self.lp.common.lv.world,
            store: &self.lp.common.lv.store,
            mobs: &mut self.lp.common.lv.bodies.mobs,
            facts: self.g.common.res.facts(),
        }
    }
    fn overworld(&self) -> bool {
        self.lp.common.lv.dim() == super::Dim::Overworld
    }
    fn rule(&self, rule: RuleIndex) -> bool {
        self.g.common.ui.rules.bool_at(rule)
    }
    fn players(&self) -> Vec<SpawnerPlayer> {
        self.g
            .level_players_iter(&*self.lp)
            .map(|p| SpawnerPlayer {
                uuid: p.uuid,
                position: p.position,
                alive: p.alive,
                spectator: p.spectator,
            })
            .collect()
    }
    fn village_centers(&self) -> HashSet<(i32, i32, i32)> {
        crate::game::ServerGame::village_centers(self.g, &*self.lp)
    }
    fn is_spawn_position_ok(&self, kind: &str, species: Species, pos: [i32; 3]) -> bool {
        spawn_rules::is_spawn_position_ok(
            kind,
            species,
            &crate::game::server_side::ServerAtRef {
                g: &*self.g,
                lp: &*self.lp,
            }
            .mob_world_base(&[]),
            pos[0],
            pos[1],
            pos[2],
        )
    }
    fn create_mob(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        reason: spawn_rules::Reason,
        yaw: Option<f32>,
    ) -> Option<CreatedMob> {
        let site = SpawnSite::Finalizing(reason);
        let mob = self
            .g
            .create_mob_reason(&mut *self.lp, kind, at, persistent, site, yaw)?;
        let joined = self.g.insert_spawned_mob(&mut *self.lp, mob)?;
        Some(CreatedMob {
            id: joined.id,
            keys: joined.keys,
        })
    }
    fn add_fresh_entity_with_passengers(&mut self, mob: CreatedMob) {
        self.g.lan_add_joined_batch(&mut *self.lp, &mob.keys);
    }
    fn spawn_event_mob(
        &mut self,
        kind: &str,
        at: [f64; 3],
        leader: bool,
        reason: raider::Reason,
    ) -> Option<u32> {
        crate::game::ServerGame::spawn_event_mob(self.g, &mut *self.lp, kind, at, leader, reason)
    }
    fn set_event_mob_yaw(&mut self, id: u32, yaw: f32) {
        let Some(key) = self.g.mob_key_by_id(&*self.lp, id) else {
            return;
        };
        let Some(pitch) = self.lp.common.lv.store.base(key).map(|base| base.pitch) else {
            return;
        };
        if let Some((mut actor, _)) = self.g.edit_server(&mut *self.lp).turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
    }
    fn structure_tag(&self, tag: &str) -> Vec<String> {
        crate::game::ServerGame::structure_tag(self.g, tag)
    }
    fn structures_at(&self, pos: [i32; 3]) -> Vec<String> {
        sunrise_gameplay_common::game::CommonGame::structures_at(self.g, &self.lp.common, pos)
    }
}
