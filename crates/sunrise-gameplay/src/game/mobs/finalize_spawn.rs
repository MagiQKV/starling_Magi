//! The game's own half of `Mob.finalizeSpawn`: `Game` as a
//! [`finalize::FinalizeLevel`], so the live level finalizes mobs through the
//! same [`finalize::Ctx`] world generation does (`mobs::finalize`).
//!
//! `Ctx.random` is the level's own random (`world.random`): vanilla draws
//! finalizeSpawn's rolls from `level.getRandom()` (`Mob.finalizeSpawn` the
//! follow-range triangle and the left-handed roll, `NaturalSpawner` the yaw
//! just before the call), never from the mob's own random. The game used to
//! draw them from each mob's own random in `mobs::spawning::finalize`; this
//! is that divergence removed.

use super::natural_spawning::NewMob;
use crate::game::ServerGame;
use crate::game::server_side::creatures_server::borrowed_tick::mob_read;
use crate::game::server_side::lan_entities::commit_next_entity_id;
use mod_api::EntityId;
use smallvec::SmallVec;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_sim::mobs::{Mob, MobSyncedWork, Species, finalize, spawn_rules::Reason, spawning};
use sunrise_sim::store::{base::EntityBase, cold::ColdBase, occupant::ServerOccupant};
use sunrise_world::food::Difficulty;

/// Whether finalizeSpawn left body `id` riding `primary`, directly or on another of its riders: `addFreshEntityWithPassengers` adds it with the primary, where finalizeSpawn added any other body it made (a mount) itself, before.
pub(in crate::game) fn rides_primary(
    rides: &[finalize::PendingRide],
    primary: u32,
    id: u32,
) -> bool {
    let mut at = id;
    for _ in 0..rides.len() {
        let Some(ride) = rides.iter().find(|r| r.rider == at) else {
            return false;
        };
        if ride.vehicle == primary {
            return true;
        }
        at = ride.vehicle;
    }
    false
}

/// Seats, in place, the `rides` (in finalizeSpawn's `startRiding` order) ready now through `seat`, keeping the rest: a ride waits until both its bodies are `placed` and every earlier ride onto its vehicle is seated, so a vehicle's passengers keep finalizeSpawn's order (`Camel.positionRider` places them by it).
pub(in crate::game) fn seat_in_order<C, T: Copy, V: PartialEq>(
    cx: &mut C,
    rides: &mut Vec<T>,
    vehicle: impl Fn(&T) -> V,
    placed: impl Fn(&C, &T) -> bool,
    mut seat: impl FnMut(&mut C, T),
) {
    let mut blocked: SmallVec<[V; 2]> = SmallVec::new();
    let mut ready: SmallVec<[bool; 4]> = SmallVec::with_capacity(rides.len());
    for ride in rides.iter() {
        let v = vehicle(ride);
        let now = !blocked.contains(&v) && placed(cx, ride);
        if !now {
            blocked.push(v);
        }
        ready.push(now);
    }
    for (&ride, _) in rides.iter().zip(&ready).filter(|(_, now)| **now) {
        seat(cx, ride);
    }
    let mut at = 0;
    rides.retain(|_| {
        at += 1;
        !ready[at - 1]
    });
}

/// `Game` seen by a finalizeSpawn `Ctx`.
pub(in crate::game) struct FinalizeGame<'a, 'g> {
    pub(in crate::game) game: &'a mut crate::game::ServerGame<'g>,
    pub lp: &'a mut crate::game::server_side::ServerTurn,
}

/// A finalizeSpawn biome lookup with its chunk not loaded: the plains' id,
/// the same default the biome facts fall back to.
pub(in crate::game::server_side) fn biome_or_plains(name: Option<String>) -> String {
    name.unwrap_or_else(|| "minecraft:plains".to_owned())
}

impl FinalizeGame<'_, '_> {
    /// The biome id at a block, when its chunk is loaded.
    fn biome_name(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        pos: [i32; 3],
    ) -> Option<String> {
        // `LevelReader.getBiome`: the noise cell the biome zoom picks, perhaps in a neighbouring chunk.
        let game: &crate::game::ServerGame<'_> = &*self.game;
        let biome =
            lp.common
                .lv
                .world
                .biome_at(lp.lv.streaming.biome_zoom, pos[0], pos[1], pos[2])?;
        Some(world_biomes!(game).get(biome).name.clone())
    }
}

impl finalize::FinalizeLevel for FinalizeGame<'_, '_> {
    fn mob_maps(&self) -> &sunrise_sim::neoforge_mob_maps::NeoForgeMobMaps {
        self.game.mob_maps()
    }
    fn biome(&self, pos: [i32; 3]) -> String {
        // A spawn site without its chunk (a loaded marker mob) is neutral.
        biome_or_plains(self.biome_name(self.lp, pos))
    }
    fn biome_tag(&self, tag: &str, pos: [i32; 3]) -> bool {
        self.biome_name(self.lp, pos).is_some_and(|b| {
            if let Some(tags) = self
                .game
                .server
                .world_tables
                .0
                .as_ref()
                .and_then(|t| t.pack_tags.get("worldgen/biome"))
            {
                return tags.get(tag).is_some_and(|members| members.contains(&b));
            }
            self.game.res.mob_data().biome_has(tag, &b)
        })
    }
    fn structures_with_piece_at(&self, pos: [i32; 3]) -> Vec<String> {
        self.game.structures_at(&self.lp.common, pos)
    }
    fn structure_tag(&self, tag: &str, structure: &str) -> bool {
        if let Some(tags) = self
            .game
            .server
            .world_tables
            .0
            .as_ref()
            .and_then(|t| t.pack_tags.get("worldgen/structure"))
        {
            return tags
                .get(tag)
                .is_some_and(|members| members.contains(structure));
        }
        self.game.structure_tag(tag).iter().any(|m| m == structure)
    }
    fn moon_phase(&self, _: [i32; 3]) -> usize {
        self.game.finalize_moon_phase(self.lp)
    }
    fn spawning_monsters(&self) -> bool {
        self.game.spawning_monsters()
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        self.game.no_spawn_collision(self.lp, bounds, |query| {
            self.game.live_spawn_mob_collision(self.lp, query)
        })
    }
    fn free_chicken(&self, bounds: Aabb) -> Option<EntityId> {
        self.game.finalize_free_chicken(self.lp, bounds)
    }
    fn ride_chicken(&mut self, chicken: EntityId, _: EntityId) {
        // The rider's `startRiding` is the `Ctx.rides` entry, seated once the rider is admitted.
        if let Some(c) = self.game.mob_object_mut(self.lp, chicken.get()) {
            c.extra.jockey = true;
        }
    }
    fn game_time(&self) -> i64 {
        self.game.finalize_game_time(self.lp)
    }
    fn halloween(&self) -> bool {
        self.game.finalize_halloween()
    }
    /// `EntityType.create(level, reason)` over the live level: a new id and
    /// the type's own table entry, or None where the type cannot exist.
    fn spawn_event(
        &mut self,
        base: &mut EntityBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        reason: Reason,
    ) -> finalize::SpawnEvent {
        self.game
            .finalize_spawn_event_result(&*self.lp, base, mob, synced, reason)
    }
    fn create(
        &mut self,
        kind: &str,
        _: Reason,
    ) -> Option<(EntityBase, ColdBase, Mob, MobSyncedWork)> {
        let t = self.game.res.mob_types().get(kind)?;
        if self.game.level_data.health_rules.difficulty == Difficulty::Peaceful
            && !t.allowed_in_peaceful()
        {
            return None;
        }
        let t = t.clone();
        let id = commit_next_entity_id(&mut self.game.server.next_entity);
        // `LivingEntity.<init>`: the mob's own random draws its UUID first.
        let (own, uuid) = sunrise_sim::mobs::living_random();
        let created =
            ServerGame::unadmitted_mob(id, uuid, Vec3::ZERO, Mob::with_random(t, 0.0, own))?;
        Some((created.base, created.cold, created.mob, created.synced))
    }
    fn spawn_data(&self) -> finalize::SpawnData<'_> {
        self.game.finalize_spawn_data()
    }
}

impl ServerGame<'_> {
    /// `DimensionType.moonPhase` at the level's day time.
    pub(in crate::game::server_side) fn finalize_moon_phase(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> usize {
        (self.day_time(&lp.common.lv).div_euclid(24000).rem_euclid(8)) as usize
    }
    /// The level's game time (`Level.getDayTime`).
    pub(in crate::game::server_side) fn finalize_game_time(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> i64 {
        self.day_time(&lp.common.lv)
    }
    /// The first free chicken a jockey can take: alive, unhindered, inside
    /// the bounds.
    pub(in crate::game::server_side) fn finalize_free_chicken(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        bounds: Aabb,
    ) -> Option<EntityId> {
        let lv = &lp.common.lv;
        let riding = lv.store.riding();
        lv.bodies.mobs.iter().find_map(|(key, _)| {
            let r = mob_read(&lv.bodies.mobs, &lv.store, key)?;
            let at = ServerOccupant::Entity(key);
            (r.mob.species() == Species::Chicken
                && r.synced.alive()
                && !r.base.is_removed()
                && !riding.has_passengers(at)
                && !riding.is_passenger(at)
                && r.mob.bounds(r.base).intersects(bounds))
            .then_some(r.base.id)
        })
    }
    /// `Fallable.isHalloween` at the level's clock.
    pub(in crate::game::server_side) fn finalize_halloween(&self) -> bool {
        finalize::is_halloween()
    }

    /// The active variant tables: the server's frozen world tables (or prepared defaults).
    pub fn world_variants(&self) -> &sunrise_sim::mobs::variants::VariantTables {
        self.server
            .world_tables
            .0
            .as_ref()
            .map_or_else(|| self.common.res.variants(), |t| &t.variants)
    }
    /// The tables a finalizeSpawn `Ctx` borrows: the variant registries, the
    /// enchantments and items its gear rolls need, and `EntityTypes.CAMEL_HUSK`'s
    /// dimensions if the table has the type.
    pub(in crate::game::server_side) fn finalize_spawn_data(&self) -> finalize::SpawnData<'_> {
        let game = self;
        finalize::SpawnData {
            variants: game.world_variants(),
            enchantments: &world_stations!(game).enchantments,
            items: world_items!(game),
            camel_husk_size: game
                .res
                .mob_types()
                .get("minecraft:camel_husk")
                .map(|t| (t.width as f32, t.height as f32))
                .unwrap_or((1.7, 2.375)),
        }
    }
    /// The mod event half of a finalizeSpawn, mapped to the `Ctx`'s outcome:
    /// the level decides, and the game carries it out.
    pub(in crate::game::server_side) fn finalize_spawn_event_result(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        base: &mut EntityBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        reason: Reason,
    ) -> finalize::SpawnEvent {
        // A finalization this makes starts without group data.
        let mut cold = ColdBase::new();
        self.finalize_spawn_event(lp, base, &mut cold, mob, synced, reason, None, &mut None)
            .0
    }
    /// The game's own finalizeSpawn, with no event, over the live level and its random; the mobs it made join the store, each it adds itself (`addFreshEntity` of a mount) through [`Game::add_fresh`] in creation order, the riders of `new_mob` (keys in `new_mob.created`) at its add point, and the rides waiting for `new_mob` stay in its `rides`.
    pub fn finalize_plain(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        new_mob: &mut NewMob,
        difficulty: &spawning::LocalDifficulty,
        reason: Reason,
    ) {
        self.finalize_grouped(lp, new_mob, difficulty, reason, None);
    }
    /// [`Game::finalize_plain`] with the pack's group data, as a listener of
    /// `finalize_spawn` left it.
    pub(in crate::game) fn finalize_grouped(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        new_mob: &mut NewMob,
        difficulty: &spawning::LocalDifficulty,
        reason: Reason,
        group: Option<finalize::Group>,
    ) {
        let mut random = lp.common.lv.world.random.get().clone();
        let mut level = FinalizeGame {
            game: self,
            lp: &mut *lp,
        };
        let mut cx = finalize::Ctx {
            level: &mut level,
            random: &mut random,
            difficulty: *difficulty,
            created: Vec::new(),
            rides: Vec::new(),
            jockey_rider: None,
        };
        finalize::finalize(
            &mut cx,
            &mut new_mob.base,
            &mut new_mob.cold,
            &mut new_mob.mob,
            &mut new_mob.synced,
            reason,
            group,
        );
        let created = std::mem::take(&mut cx.created);
        let mut rides = std::mem::take(&mut cx.rides);
        *lp.common.lv.world.random.get_mut() = random;
        let primary = new_mob.base.id.get();
        let riders: SmallVec<[bool; 2]> = created
            .iter()
            .map(|(base, ..)| rides_primary(&rides, primary, base.id.get()))
            .collect();
        for ((base, cold, mob, synced), rider) in created.into_iter().zip(riders) {
            let id = base.id.get();
            let key = self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
            self.sync_and_drain_mob(lp, key);
            if rider {
                new_mob.created.push(key);
                continue;
            }
            self.seat_admitted_rides(lp, &mut rides);
            if !self.add_fresh(lp, key, id) {
                rides.retain(|r| r.rider != id && r.vehicle != id);
            }
        }
        new_mob.rides.extend(rides);
    }
    /// Seats, in order, the finalizeSpawn rides whose rider and vehicle are both in the level now, each after every earlier ride onto its vehicle ([`seat_in_order`]); the others stay in `rides`.
    pub(in crate::game) fn seat_admitted_rides(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rides: &mut Vec<finalize::PendingRide>,
    ) {
        let admitted = |lp: &crate::game::server_side::ServerTurn, id: u32| {
            EntityId::new(id).is_some_and(|id| lp.common.lv.store.by_id(id).is_some())
        };
        seat_in_order(
            &mut (&mut *self, &mut *lp),
            rides,
            |ride| ride.vehicle,
            |(_, lp), ride| admitted(lp, ride.rider) && admitted(lp, ride.vehicle),
            |(game, lp), ride| game.seat_pending_rides(lp, std::slice::from_ref(&ride)),
        );
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;
