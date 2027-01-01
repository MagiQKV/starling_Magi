//! The creaking heart block entity in the game: `mobs::creaking_heart`
//! ticks each heart (spawning, letting go of and bleeding for its creaking)
//! and this applies what it reports to the world, the mobs and the speakers.
use crate::game::server_side::lan_entities::commit_next_entity_id;
use crate::game::server_side::{
    creatures_server::borrowed_tick::LentMobs, natural_spawning::NewMob,
};
use std::sync::Arc;
use sunrise_core::{
    geometry::Vec3,
    random::{LevelRandom, RandomSource},
};
use sunrise_sim::mobs::{MobRows as _, MobSyncedWork, MobTurn};
use sunrise_sim::store::base::EntityBase;
use sunrise_world::registry::BlockStateId;
use {
    sunrise_game_data::Result, sunrise_level::chunk_map::ChunkMap,
    sunrise_level::chunk_map::ChunkMembershipDelta, sunrise_level::containers::BlockEntity,
    sunrise_level::containers::CreakingHeart, sunrise_level::particle_options::ParticleType,
    sunrise_sim::mobs::Mob, sunrise_sim::mobs::MobType, sunrise_sim::mobs::creaking_heart,
    sunrise_sim::mobs::creaking_heart::HeartEvent, sunrise_sim::mobs::creaking_heart::HeartHost,
};

pub(in crate::game) type Pos = (i32, i32, i32);

/// The game's mobs as a heart sees them, taken out of the level for the tick.
pub struct Host<'a> {
    pub(in crate::game) rows: &'a mut LentMobs<'static>,
    pub(in crate::game) added: Vec<NewMob>,
    pub(in crate::game) creaking: Option<Arc<MobType>>,
    pub(in crate::game) next_entity: &'a mut u32,
    pub(in crate::game) spawning: bool,
}
impl HeartHost for Host<'_> {
    fn mob(&self, id: u32) -> Option<(&Mob, &EntityBase)> {
        self.rows
            .key_of(id)
            .and_then(|key| self.rows.row(key))
            .filter(|r| !r.base.is_removed())
            .map(|r| (r.mob, r.base))
            .or_else(|| {
                self.added
                    .iter()
                    .find(|n| n.base.id.get() == id && !n.base.is_removed())
                    .map(|n| (&n.mob, &n.base))
            })
    }
    fn mob_mut(&mut self, id: u32) -> Option<MobTurn<'_>> {
        let live = self
            .rows
            .key_of(id)
            .filter(|&key| self.rows.row(key).is_some_and(|r| !r.base.is_removed()));
        match live {
            Some(key) => self.rows.row_mut(key),
            None => self
                .added
                .iter_mut()
                .find(|n| n.base.id.get() == id && !n.base.is_removed())
                .map(|n| MobTurn {
                    mob: &mut n.mob,
                    base: &mut n.base,
                    synced: &mut n.synced,
                }),
        }
    }
    fn mob_for_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        let mut found = None;
        self.rows.for_each(&mut |r| {
            if found.is_none() && !r.base.is_removed() && r.base.uuid == uuid {
                found = Some(r.base.id.get());
            }
        });
        found.or_else(|| {
            self.added
                .iter()
                .find(|n| n.base.uuid == uuid && !n.base.is_removed())
                .map(|n| n.base.id.get())
        })
    }
    fn creaking_type(&self) -> Option<Arc<MobType>> {
        self.creaking.clone()
    }
    fn create_mob(&mut self, kind: Arc<MobType>, _: Vec3) -> (u32, [i32; 4], Mob) {
        let id = commit_next_entity_id(self.next_entity);
        // `LivingEntity.<init>`: the mob's own random draws its UUID first.
        let (own, uuid) = sunrise_sim::mobs::living_random();
        (id, uuid, Mob::with_random(kind, 0.0, own))
    }
    fn add_mob(&mut self, id: u32, uuid: [i32; 4], at: Vec3, m: Mob, synced: MobSyncedWork) {
        if let Some(mut new_mob) = crate::game::ServerGame::unadmitted_mob(id, uuid, at, m) {
            new_mob.synced = synced;
            self.added.push(new_mob);
        }
    }
    fn spawning_monsters(&self) -> bool {
        self.spawning
    }
}

impl crate::game::ServerGame<'_> {
    pub(in crate::game::server_side) fn heart_state_name(&self, state: BlockStateId) -> String {
        self.common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("creaking_heart_state").cloned())
            .unwrap_or_default()
    }
    /// Runs `f` on the heart at `key` with the game's mobs and level random,
    /// then applies what the heart reported. `others`: whether `f` reads the
    /// mob world, which is then built with the other mobs (`f` gets None
    /// otherwise: the world reads every player, the teams and the weather, and
    /// most heart ticks need none of it).
    pub fn with_heart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        heart: &mut CreakingHeart,
        others: bool,
        f: impl FnOnce(
            &mut CreakingHeart,
            Option<&sunrise_sim::mobs::MobWorld>,
            &mut LevelRandom,
            &mut Host,
            &mut Vec<HeartEvent>,
        ),
    ) -> Result<()> {
        let mut next_entity = self.server.next_entity;
        let mut random = lp.common.lv.world.random.get().clone();
        let spawning = self.spawning_monsters();
        let creaking = self
            .common
            .res
            .mob_types()
            .get("minecraft:creaking")
            .cloned();
        let player_uuid = self.common.level.player_uuid;
        let mut events = Vec::new();
        let added = self.with_lent_mobs(lp, |game, lp, rows| {
            let mut snapshot = Vec::new();
            if others {
                let rides = game.mob_rides(lp);
                rows.for_each(&mut |r| {
                    snapshot.push(r.mob.seen(
                        r.base,
                        r.synced,
                        &rides,
                        player_uuid,
                        world_items!(game),
                    ));
                });
            }
            let view = crate::game::server_side::ServerAtRef {
                g: &*game,
                lp: &*lp,
            };
            let w = others.then(|| view.mob_world_base(&snapshot));
            let mut host = Host {
                rows,
                added: Vec::new(),
                creaking,
                next_entity: &mut next_entity,
                spawning,
            };
            f(heart, w.as_ref(), &mut random, &mut host, &mut events);
            host.added
        });
        self.server.next_entity = next_entity;
        *lp.common.lv.world.random.get_mut() = random;
        for new_mob in added {
            let key = self.admit_new_mob_with_synced(
                lp,
                new_mob.base,
                new_mob.cold,
                new_mob.mob,
                &new_mob.synced,
            );
            self.lan_add_joined(lp, key);
        }
        let mut mob_events = Vec::new();
        for e in events {
            match e {
                HeartEvent::SetBlock(at, state) => self.level_set(lp, at, state)?,
                HeartEvent::Sound(name, at, volume, pitch) => {
                    self.server_play_sound(&format!("minecraft:{name}"), at, volume, pitch)
                }
                HeartEvent::Trail {
                    at,
                    target,
                    color,
                    duration,
                } => self.server_particle_at(
                    lp,
                    sunrise_sim::lan::server_effects::ServerParticle::trail(
                        target, color, duration,
                    ),
                    at,
                    [0.0; 3],
                ),
                HeartEvent::OutputChanged(at) => self.container_changed(lp, (at[0], at[1], at[2])),
                HeartEvent::BlockGameEvent(event, at, state) => {
                    self.post_block_game_event(lp, event, at, None, Some(state))
                }
                HeartEvent::Mob(event) => mob_events.push(event),
            }
        }
        self.handle_mob_events(lp, mob_events)?;
        let _ = key;
        Ok(())
    }
    /// After `Creaking.hurtServer` posts ENTITY_ACTION, check the live protector, let
    /// a player-credited hit reach the heart, then play the mob's hurt sound.
    pub fn creaking_hurt(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        home: [i32; 3],
        id: u32,
        by_player: bool,
    ) {
        let Some(mob_key) = self.mob_key_by_id(lp, id) else {
            return;
        };
        let [x, y, z] = home;
        let key = (x, y, z);
        // Hearts can keep a row for their removal tick. The replaced block
        // no longer supplies a protector to Creaking.hurtServer.
        let live_heart = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
            &*game.res.facts().get(lp.common.lv.world.block(x, y, z)).name
                == "minecraft:creaking_heart"
        };
        if !live_heart(self, lp) {
            return;
        }
        let Some((lease, entity)) = lp.common.lv.world.block_entities.take(&key) else {
            return;
        };
        let BlockEntity::CreakingHeart(mut heart) = entity else {
            // ENTITY_ACTION may have replaced the heart with a different block entity.
            lp.common.lv.world.block_entities.put(lease, entity);
            return;
        };
        let mut protects = false;
        let _ = self.with_heart(lp, key, &mut heart, by_player, |h, w, lr, host, out| {
            protects = creaking_heart::protector(h, host) == Some(id);
            if protects && let Some(w) = w {
                creaking_heart::creaking_hurt(h, home, w, lr, host, out);
            }
        });
        let restored = lp
            .common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::CreakingHeart(heart));
        if protects
            && restored
            && live_heart(self, lp)
            && let Some(base) = lp.common.lv.store.base(mob_key)
            && !base.is_removed()
            && let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, mob_key)
            && let Some(mob) = lp.common.lv.bodies.mobs.get_mut(mob_key)
        {
            let mut events = Vec::new();
            sunrise_sim::mobs::creaking::sway(mob, base, synced, &mut events);
            let _ = self.handle_mob_events(lp, events);
        }
    }
    /// `CreakingHeartBlock.playerWillDestroy`: the heart's creaking twitches to
    /// death and a natural heart drops experience. `onExplosionHit` does the
    /// same for the creaking, and awards the experience only when its
    /// blast's indirect source is a player (`creaking_heart_broken_by`).
    pub(in crate::game::server_side) fn creaking_heart_broken(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        by_player: bool,
    ) {
        let award = by_player && !lp.common.pl.creative && !self.common.spectator(&lp.common);
        self.creaking_heart_broken_by(lp, pos, award);
    }
    /// `creaking_heart_broken` once the breaker is known: `award` is
    /// `tryAwardExperience`'s player check (a player who neither builds
    /// instantly, `preventsBlockDrops`, nor spectates).
    pub(in crate::game::server_side) fn creaking_heart_broken_by(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        pos: [i32; 3],
        award: bool,
    ) {
        let key = (pos[0], pos[1], pos[2]);
        if !matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::CreakingHeart(_))
        ) {
            return;
        }
        let Some((lease, BlockEntity::CreakingHeart(mut heart))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return;
        };
        let _ = self.with_heart(lp, key, &mut heart, false, |h, _, _, host, out| {
            creaking_heart::remove_protector(h, host, true, out);
        });
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        let natural = self
            .common
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("natural").cloned())
            .is_some_and(|v| v == "true");
        if award && natural {
            let xp = 20
                + lp.common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(5)
                    .unwrap_or(0) as u32;
            // Block.popExperience: the amount is drawn, then nothing pops
            // with `block_drops` off.
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::BLOCK_DROPS)
            {
                self.spawn_orbs(
                    lp,
                    [
                        f64::from(pos[0]) + 0.5,
                        f64::from(pos[1]) + 0.5,
                        f64::from(pos[2]) + 0.5,
                    ],
                    xp,
                );
            }
        }
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::CreakingHeart(heart));
    }
    /// `CreakingHeartBlockEntity.preRemoveSideEffects`: tear down a retiring heart's protector.
    pub(in crate::game::server_side) fn creaking_heart_remove_protector(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
        creaking: (Option<u32>, [i32; 4]),
    ) {
        let mut heart = CreakingHeart {
            creaking: Some(creaking),
            ..Default::default()
        };
        let _ = self.with_heart(lp, key, &mut heart, false, |h, _, _, host, out| {
            creaking_heart::remove_protector(h, host, false, out);
        });
    }
    /// `CreakingHeartBlockEntity.serverTick` of the heart at `key`. Its slot
    /// stays while uprooted, so that a heart whose block went away is still
    /// found here and lets go of its protector.
    pub fn tick_creaking_heart(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: Pos,
    ) -> Result<()> {
        if !matches!(
            lp.common.lv.world.block_entities.get(&key),
            Some(BlockEntity::CreakingHeart(_))
        ) {
            return Ok(());
        }
        let Some((lease, BlockEntity::CreakingHeart(mut heart))) =
            lp.common.lv.world.block_entities.take(&key)
        else {
            return Ok(());
        };
        let state = lp.common.lv.world.block(key.0, key.1, key.2);
        if sunrise_game_data::block_entity_types::factory_block(
            &self.common.res.facts().get(state).name,
        ) != "minecraft:creaking_heart"
        {
            // The block is gone: preRemoveSideEffects.
            lp.common.lv.world.block_entities.forget(&key);
            self.with_heart(lp, key, &mut heart, false, |h, _, _, host, out| {
                creaking_heart::remove_protector(h, host, false, out);
            })?;
            return Ok(());
        }
        // getTicker: none once uprooted.
        if self.heart_state_name(state) != "uprooted" {
            let pos = [key.0, key.1, key.2];
            let others = creaking_heart::tick_updates(&heart);
            self.with_heart(lp, key, &mut heart, others, |h, w, lr, host, out| {
                if creaking_heart::server_tick_start(h, pos, lr, host, out) {
                    debug_assert!(w.is_some(), "tick_updates said no update");
                    if let Some(w) = w {
                        creaking_heart::server_tick_update(h, pos, w, lr, host, out);
                    }
                }
            })?;
        }
        lp.common
            .lv
            .world
            .block_entities
            .put(lease, BlockEntity::CreakingHeart(heart));
        Ok(())
    }
    /// `ServerLevel.isSpawningMonsters`.
    pub(in crate::game::server_side) fn spawning_monsters(&self) -> bool {
        self.common.ui.difficulty != 0
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
            && self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MONSTERS)
    }
    /// Hearts that came with generated or loaded chunks get their block
    /// entity (`newBlockEntity`) the first time their chunk is seen lit.
    /// Only the chunks that arrived since are looked at: a server holds tens
    /// of thousands, and reading each one every tick cost milliseconds.
    pub(in crate::game) fn scan_for_hearts(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self
            .common
            .pack
            .assets
            .registry
            .default_state("minecraft:creaking_heart")
            .is_none()
        {
            return;
        }
        lp.lv.creaking.follow_chunks(&lp.common.lv.world.chunks);
        let mut keys: Vec<(i32, i32)> = lp
            .lv
            .creaking
            .unscanned
            .iter()
            .copied()
            .filter(|k| lp.common.lv.world.chunks.get(k).is_some_and(|c| c.lit))
            .collect();
        keys.sort_unstable();
        for key in keys {
            lp.lv.creaking.unscanned.remove(&key);
            lp.lv.creaking.scanned.insert(key);
            let Some(chunk) = lp.common.lv.world.chunks.get(&key).cloned() else {
                continue;
            };
            if self.server.creaking.hearts.is_empty() {
                self.server.creaking.hearts = self
                    .common
                    .res
                    .facts()
                    .states
                    .iter()
                    .map(|f| &*f.name == "minecraft:creaking_heart")
                    .collect();
            }
            let hearts = &self.server.creaking.hearts;
            let is_heart = |id: u32| hearts.get(id as usize).copied().unwrap_or(false);
            for (si, section) in chunk.sections.iter().enumerate() {
                // Only a section whose palette holds a heart state can have
                // one: the others are skipped without reading their 4,096 blocks.
                if !section.blocks.maybe_has(is_heart) {
                    continue;
                }
                for i in 0..4096 {
                    let id = section.get(i);
                    if !is_heart(id) {
                        continue;
                    }
                    let (lx, lz, ly) = ((i & 15) as i32, ((i >> 4) & 15) as i32, (i >> 8) as i32);
                    let pos = (
                        key.0 * 16 + lx,
                        lp.common.lv.world.bottom_y() + si as i32 * 16 + ly,
                        key.1 * 16 + lz,
                    );
                    lp.common
                        .lv
                        .world
                        .block_entities
                        .get_or_insert_with(pos, || BlockEntity::CreakingHeart(Box::default()));
                }
            }
        }
    }
}

/// Per-level creaking heart chunk scan state.
#[derive(Default)]
pub(in crate::game) struct CreakingLevelState {
    /// Chunks already scanned for heart blocks.
    pub(in crate::game) scanned: sunrise_level::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
    /// Resident chunks not scanned yet (not lit yet, or just arrived).
    pub(in crate::game) unscanned: sunrise_level::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
    /// The chunk map's membership revision the two sets follow.
    pub(in crate::game) revision: Option<u64>,
}

/// What the creaking code remembers between ticks.
#[derive(Default)]
pub(in crate::game) struct CreakingState {
    /// Which block states are creaking hearts, by state id.
    pub(in crate::game) hearts: Vec<bool>,
}

impl CreakingLevelState {
    /// Bring `scanned` and `unscanned` up to the chunks resident now: a
    /// chunk that left is forgotten (it is scanned again if it comes back
    /// later), one that arrived waits to be scanned. From the map's
    /// membership changes, or from all its keys when they can't be replayed.
    pub(in crate::game::server_side) fn follow_chunks(&mut self, chunks: &ChunkMap) {
        let revision = chunks.membership_revision();
        if self.revision == Some(revision) {
            return;
        }
        let deltas = self.revision.and_then(|r| chunks.deltas_since(r));
        match deltas {
            Some(deltas) => {
                for (_, delta) in deltas {
                    match delta {
                        ChunkMembershipDelta::Added(key) => {
                            if chunks.contains_key(&key) && !self.scanned.contains(&key) {
                                self.unscanned.insert(key);
                            }
                        }
                        ChunkMembershipDelta::Removed(key) => {
                            if !chunks.contains_key(&key) {
                                self.scanned.remove(&key);
                                self.unscanned.remove(&key);
                            }
                        }
                        ChunkMembershipDelta::Reset => {}
                    }
                }
            }
            None => {
                // ORDER-FREE: the predicate is a pure membership test.
                self.scanned.retain(|k| chunks.contains_key(k));
                self.unscanned = chunks
                    .keys()
                    .filter(|k| !self.scanned.contains(k))
                    .copied()
                    .collect();
            }
        }
        self.revision = Some(revision);
    }
}

impl crate::game::ServerGame<'_> {
    /// `Creaking.tearDown`: the crumble particles.
    pub(in crate::game) fn creaking_tear_down(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        center: [f64; 3],
        spread: [f64; 3],
    ) {
        let registry = self.common.pack.assets.registry;
        let mut crumble = |this: &mut Self, name: &str, props: &[(&str, &str)], count: i32| {
            let Some(mut state) = registry
                .default_state(name)
                .and_then(|s| registry.state(s).cloned())
            else {
                return;
            };
            for (k, v) in props {
                state.properties.insert((*k).to_owned(), (*v).to_owned());
            }
            let Ok(id) = registry.resolve(&state) else {
                return;
            };
            for _ in 0..count {
                let r = lp.common.lv.world.random.get_mut();
                let p = [
                    center[0] + r.next_gaussian() * spread[0],
                    center[1] + r.next_gaussian() * spread[1],
                    center[2] + r.next_gaussian() * spread[2],
                ];
                this.server_particle_at(
                    lp,
                    sunrise_sim::lan::server_effects::ServerParticle::block(
                        ParticleType::BlockCrumble,
                        id,
                    ),
                    p,
                    [0.0; 3],
                );
            }
        };
        crumble(self, "minecraft:pale_oak_wood", &[], 100);
        crumble(
            self,
            "minecraft:creaking_heart",
            &[("creaking_heart_state", "awake")],
            10,
        );
    }
}

use sunrise_gameplay_common::game::GameGameExt1 as _;

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

#[cfg(test)]
pub(in crate::game) mod tests {
    use super::CreakingLevelState;
    use std::sync::Arc;
    use sunrise_level::{chunk::Chunk, chunk_map::ChunkMap};

    fn add(chunks: &mut ChunkMap, key: (i32, i32)) {
        chunks.insert(key, Arc::new(Chunk::empty(key.0, key.1)));
    }
    fn sorted(set: &sunrise_level::fast_hash::FxHashSet<(i32, i32)>) -> Vec<(i32, i32)> {
        let mut keys: Vec<_> = set.iter().copied().collect();
        keys.sort_unstable();
        keys
    }

    /// The heart scan follows the chunks that come and go, as the scan of
    /// every resident chunk each tick did: an arrival waits, a scanned chunk
    /// that stayed is not scanned again, and one that left is forgotten.
    #[test]
    fn the_heart_scan_follows_arrivals_and_departures() {
        let mut chunks = ChunkMap::default();
        let mut state = CreakingLevelState::default();
        add(&mut chunks, (0, 0));
        add(&mut chunks, (1, 0));
        state.follow_chunks(&chunks);
        assert_eq!(sorted(&state.unscanned), [(0, 0), (1, 0)]);
        // Scanned, as scan_for_hearts does once a chunk is lit.
        state.unscanned.remove(&(0, 0));
        state.scanned.insert((0, 0));
        add(&mut chunks, (2, 0));
        chunks.remove(&(1, 0));
        // Gone and back between two ticks: still scanned, as before.
        chunks.remove(&(0, 0));
        add(&mut chunks, (0, 0));
        state.follow_chunks(&chunks);
        assert_eq!(sorted(&state.scanned), [(0, 0)]);
        assert_eq!(sorted(&state.unscanned), [(2, 0)]);
        // Gone over a tick: forgotten, and scanned again when it returns.
        chunks.remove(&(0, 0));
        state.follow_chunks(&chunks);
        assert!(state.scanned.is_empty());
        add(&mut chunks, (0, 0));
        state.follow_chunks(&chunks);
        assert_eq!(sorted(&state.unscanned), [(0, 0), (2, 0)]);
        // A cleared map can't be replayed: rebuilt from its keys.
        chunks.clear();
        add(&mut chunks, (5, 5));
        state.follow_chunks(&chunks);
        assert_eq!(sorted(&state.unscanned), [(5, 5)]);
        assert!(state.scanned.is_empty());
    }
}
