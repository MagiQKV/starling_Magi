//! OptiFine random entity textures: each mob's variants, chosen when this window first sees it
//! and checked again once a second, counted in this window's ticks so a frozen world still
//! checks (`sunrise_client::mobs::random_textures`).

use crate::game::ClientGame;
use sunrise_client::mobs::random_textures::{Seen, choose, seed};
use sunrise_core::geometry::Vec3;
use sunrise_optifine::random::Weather;

impl ClientGame<'_> {
    pub(in crate::game::client_side) fn tick_random_textures(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let client_res = self.client.client_res.clone();
        let textures = crate::game::client_side::ClientState::expect_client_res(&client_res)
            .client_mob_data()
            .random_textures
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if textures.is_empty() {
            return;
        }
        for key in self.client.replica_store.iter_live_keys() {
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let Some(id) = self.client.replicas.wire_of_key(key).map(|wire| wire.get()) else {
                continue;
            };
            if !m.random_textures.due_generation(textures.generation(), id) {
                continue;
            }
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let Some(base) = self.client.replica_store.base(key) else {
                continue;
            };
            let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
            else {
                continue;
            };
            let at = base.position();
            let seed = seed(base, self.client_entity_uuid(id));
            let seen = (!m.random_textures.has_seen()).then(|| self.seen_at(lp, at));
            let names = sunrise_client::mobs::render::drawn_textures(
                m,
                base,
                synced,
                &crate::game::client_side::ClientAtRef { g: self, lp: &*lp },
            );
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            choose(m, synced, &textures, names, seen, seed);
        }
    }

    /// What OptiFine reads of a mob's surroundings when it first appears.
    fn seen_at(&self, lp: &crate::game::ClientTurn, at: Vec3) -> Seen {
        let (x, y, z) = (
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        );
        let block = |y| {
            let state = self
                .common
                .pack
                .assets
                .registry
                .state(lp.common.lv.world.block(x, y, z))?;
            let properties = state
                .properties
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            Some((state.name.clone(), properties))
        };
        let weather = &self.common.level_data.weather;
        Seen {
            biome: self.biome_name_at(lp, at),
            y,
            blocks: [block(y - 1), block(y)].into_iter().flatten().collect(),
            moon_phase: self
                .common
                .day_time(&lp.common.lv)
                .div_euclid(24_000)
                .rem_euclid(8) as i32,
            day_time: self.common.day_time(&lp.common.lv).rem_euclid(24_000) as i32,
            weather: if weather.thundering {
                Weather::Thunder
            } else if weather.raining {
                Weather::Rain
            } else {
                Weather::Clear
            },
        }
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;
