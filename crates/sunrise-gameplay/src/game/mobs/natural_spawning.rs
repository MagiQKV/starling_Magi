//! The game's side of `NaturalSpawner` (`mobs::spawn_selection`): the level
//! it reads, the spawning chunks and caps of `ServerChunkCache.tickChunks`,
//! and the mobs it adds (finalized with the game's `finalizeSpawn`).
use super::Dim;
use super::actors::ActorRef;
use super::level_loan::{LevelLoanScope, LoanFault};
use super::levels::LevelId;
use super::ride_transitions::RideCause;
use crate::game::server_side::lan_entities::{advance_entity_id_counter, commit_next_entity_id};
use mod_api::{EntityId, SpawnCheck, SpawnFlags, SpawnLimits};
use std::sync::Arc;
use sunrise_core::{
    fast_hash::{FxHashMap, FxHashSet},
    geometry::{Aabb, COLLISION_EPSILON, Vec3, VoxelShape},
    position::BlockPos,
    random::{
        EntityRandom, LegacyRandom, LevelRandom, RandomSource, WorldgenRandom, XoroshiroRandom,
    },
};
use sunrise_gameplay_common::game::{
    GameGameExt1 as _, commands_common::Target, transactions::SaveGateLease,
};
use sunrise_items::blocks::BlockFacts;
use sunrise_level::{
    biome::{BiomeInfo, SpawnEntry},
    chunk_cursor::ChunkCursor,
    collisions::{CursorSceneCollisions, no_collision_empty},
    world::loan::RandomLoan,
};
#[cfg(debug_assertions)]
use sunrise_sim::mobs::spawn_cap::{CapIndex, CapRecord};
use sunrise_sim::mobs::{
    Mob, MobSyncedWork, MobType, MobWorld, Species,
    data::{self, MobData},
    finalize::PendingRide,
    mob_synced_ref,
    seen_grid::SeenGrid,
    spawn_rules::{Reason, SpawnLevel},
    spawn_selection::{
        self, Category, Counted, Heightmap, NaturalLevel, PlayerSquares, SpawnBuffers,
        SpawnCluster, SpawnCost, SpawnPlayer, SpawnRequest, SpawnState, StructureAt,
        StructureSpawns,
    },
};
use sunrise_sim::save::ownership::Uuid;
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
    cold::ColdBase,
    entity_store::{FamilyBody, RuntimeBits, SyncBits},
    key::EntityKey,
    occupant::ServerOccupant,
    owner::ServerClash,
};
use sunrise_sim::vanillagen::{GeneratedMob, VanillaTerrain};
use sunrise_world::dimension_type::DimensionFacts;
use sunrise_world::registry::BlockStateId;

/// What became of a natural candidate's insertion: admitted (maybe moved to another level) or detached.
pub(in crate::game) enum NaturalAdmission {
    Placed {
        level: Dim,
        id: EntityId,
        key: EntityKey,
    },
    Detached(DetachedNaturalCandidate),
}

/// The admitted body `id` holds at `key` in `lv`, while it is not removed.
pub(in crate::game) fn natural_spawn_mob_in(
    lv: &sunrise_gameplay_common::game::CommonLevel,
    id: EntityId,
    key: EntityKey,
) -> Option<(&EntityBase, &Mob)> {
    let base = lv
        .store
        .base(key)
        .filter(|b| b.id == id && !b.is_removed())?;
    Some((base, lv.bodies.mobs.get(key)?))
}

/// A mob the server built and has not admitted: its base (with a provisional or real id), cold state and body.
pub struct NewMob {
    pub base: EntityBase,
    pub cold: ColdBase,
    pub mob: Mob,
    pub synced: MobSyncedWork,
    /// finalizeSpawn's `startRiding`s that wait for this mob's admission; the admitting site seats them.
    pub rides: Vec<PendingRide>,
    /// The riders finalizeSpawn put in the store on this mob (a spider's skeleton); its add point adds them with it.
    pub created: Vec<EntityKey>,
}

/// A body finalizeSpawn made beside its primary, its role fixed when finalizeSpawn returned: a rider of the primary is added with it, any other body before it.
pub struct MadeBody {
    pub body: NewMob,
    pub rides_primary: bool,
}

impl MadeBody {
    /// The `addFreshEntity` order of one finalizeSpawn's bodies, each in creation order: what it added itself, then `primary` (marked true), then the primary's riders.
    pub(in crate::game) fn add_order(
        primary: NewMob,
        mut made: Vec<Self>,
    ) -> impl Iterator<Item = (bool, NewMob)> {
        made.sort_by_key(|m| m.rides_primary);
        let split = made.iter().take_while(|m| !m.rides_primary).count();
        let mut primary = Some(primary);
        let mut made = made.into_iter().map(|m| m.body);
        let mut at = 0;
        std::iter::from_fn(move || {
            if at == split
                && let Some(primary) = primary.take()
            {
                return Some((true, primary));
            }
            at += 1;
            made.next().map(|body| (false, body))
        })
    }
    /// The bodies one finalizeSpawn of `primary` made, in creation order, their roles read from its `rides` before any is seated.
    pub(in crate::game) fn of(
        primary: EntityId,
        created: Vec<(EntityBase, ColdBase, Mob, MobSyncedWork)>,
        rides: &[PendingRide],
    ) -> Vec<Self> {
        created
            .into_iter()
            .map(|(base, cold, mob, synced)| Self {
                rides_primary: super::finalize_spawn::rides_primary(
                    rides,
                    primary.get(),
                    base.id.get(),
                ),
                body: NewMob {
                    base,
                    cold,
                    mob,
                    synced,
                    rides: Vec::new(),
                    created: Vec::new(),
                },
            })
            .collect()
    }
}

/// finalizeSpawn's rides between the bodies one call made (`primary` and `created`); one onto a mob already in the level (a free chicken jockey) goes through [`GameLevel::rides`].
pub(in crate::game) fn rides_among_made(
    primary: EntityId,
    created: &[(EntityBase, ColdBase, Mob, MobSyncedWork)],
    rides: Vec<PendingRide>,
) -> Vec<PendingRide> {
    let made =
        |id: u32| id == primary.get() || created.iter().any(|(base, ..)| base.id.get() == id);
    rides
        .into_iter()
        .filter(|ride| made(ride.rider) && made(ride.vehicle))
        .collect()
}

/// `ride` with its provisional ids replaced by the real ones `links` gives.
pub(in crate::game) fn relink_ride(
    links: &FxHashMap<EntityId, EntityId>, // LOOKUP
    ride: PendingRide,
) -> PendingRide {
    let real = |id: u32| {
        EntityId::new(id)
            .and_then(|id| links.get(&id))
            .map_or(id, |id| id.get())
    };
    PendingRide {
        rider: real(ride.rider),
        vehicle: real(ride.vehicle),
    }
}

impl NewMob {
    /// A living mob as `LivingEntity.<init>` makes it: its own random already drew its UUID.
    pub(in crate::game) fn living(
        id: EntityId,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
    ) -> Option<Self> {
        let (random, uuid) = sunrise_sim::mobs::living_random();
        Self::build(id, kind, position, yaw, random, uuid)
    }

    /// A mob with no constructor identity: its random seeded from its id and position.
    fn fresh(id: EntityId, kind: Arc<MobType>, position: Vec3, yaw: f32) -> Option<Self> {
        let random = sunrise_sim::mobs::entity_random(id.get(), position);
        Self::build(
            id,
            kind,
            position,
            yaw,
            random,
            sunrise_sim::save::random_uuid(),
        )
    }

    /// The mob a spawner's fresh spawn creates before its checks, drawing exactly what `spawner::fresh_new_mob` draws, in its order.
    fn spawner_fresh(id: EntityId, kind: &Arc<MobType>, position: Vec3, yaw: f32) -> Self {
        let mut base = EntityBase::new(
            id,
            kind.type_key,
            sunrise_sim::save::random_uuid(),
            position,
            DEFAULT_MAX_AIR,
        );
        base.yaw = yaw;
        let mob = Mob::new(Arc::clone(kind), yaw);
        Self {
            base,
            cold: ColdBase::new(),
            synced: MobSyncedWork::for_mob(&mob, None),
            mob,
            rides: Vec::new(),
            created: Vec::new(),
        }
    }

    fn build(
        id: EntityId,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
        random: LegacyRandom,
        uuid: Uuid,
    ) -> Option<Self> {
        let entity_type = mod_api::__private::resolved_entity_type_key(&kind.id)?;
        let mut base = EntityBase::new(id, entity_type, uuid, position, DEFAULT_MAX_AIR);
        base.yaw = yaw;
        let mob = Mob::with_random(kind, yaw, random);
        Some(Self {
            base,
            cold: ColdBase::with_random(EntityRandom::own(mob.random.clone())),
            synced: MobSyncedWork::for_mob(&mob, None),
            mob,
            rides: Vec::new(),
            created: Vec::new(),
        })
    }

    pub(in crate::game) fn bounds(&self) -> Aabb {
        self.mob.bounds_at(self.base.position())
    }
}

/// A natural candidate taken out of its level by a veto or a transfer, or refused for a UUID the server holds, kept whole for the pass.
#[allow(dead_code)]
pub(in crate::game) struct DetachedNaturalCandidate {
    base: EntityBase,
    cold: ColdBase,
    mob: Box<Mob>,
    synced: MobSyncedWork,
    raw: Option<sunrise_core::nbt::Tag>,
    level: Dim,
}

impl DetachedNaturalCandidate {
    pub(in crate::game) fn id(&self) -> EntityId {
        self.base.id
    }

    pub(in crate::game) fn base(&self) -> &EntityBase {
        &self.base
    }

    pub(in crate::game) fn mob(&self) -> &Mob {
        &self.mob
    }

    #[allow(dead_code)]
    pub(in crate::game) fn raw(&self) -> Option<&sunrise_core::nbt::Tag> {
        self.raw.as_ref()
    }

    #[allow(dead_code)]
    pub(in crate::game) fn level(&self) -> Dim {
        self.level
    }

    #[allow(dead_code)]
    pub(in crate::game) fn into_parts(
        self,
    ) -> (
        EntityBase,
        ColdBase,
        Mob,
        MobSyncedWork,
        Option<sunrise_core::nbt::Tag>,
    ) {
        (self.base, self.cold, *self.mob, self.synced, self.raw)
    }
}

/// A copy of a candidate's cold state taken before its removal; raw-backed rows keep their raw image apart from filtered `unknown_nbt`.
fn candidate_cold(cold: &ColdBase, raw_present: bool) -> ColdBase {
    debug_assert!(cold.retained.is_empty());
    let mut copy =
        ColdBase::with_optional_random_and_tags(cold.random.clone(), cold.tags().clone());
    copy.custom_name.clone_from(&cold.custom_name);
    if !raw_present {
        copy.unknown_nbt.clone_from(&cold.unknown_nbt);
    }
    copy
}

/// A level's natural spawning policy, as mods set it through its `LevelRef`
/// (`Game::spawn_policies`): the categories' caps and which may spawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct SpawnPolicy {
    pub(in crate::game) limits: SpawnLimits,
    pub(in crate::game) flags: SpawnFlags,
}

/// `ServerLevel.canSpawnEntitiesInChunk` of `world`: the chunk is loaded.
pub(in crate::game::server_side) fn can_spawn_entities_in_chunk(
    world: &sunrise_level::world::World,
    cx: i32,
    cz: i32,
) -> bool {
    world.chunks.contains_key(&(cx, cz))
}

/// A committed live mob's `NaturalSpawner.createState` contribution, `rank` being its place in `iter_live_bases`.
#[cfg(debug_assertions)]
pub(in crate::game) fn cap_record(
    entity_types: &mut FxHashSet<Arc<str>>, // LOOKUP
    rank: u64,
    base: &EntityBase,
    m: &Mob,
    synced: sunrise_sim::mobs::MobSyncedRef<'_>,
    rides: &dyn sunrise_sim::mobs::MobRides,
) -> CapRecord {
    let entity = match entity_types.get(m.kind.id.as_str()) {
        Some(id) => Arc::clone(id),
        None => {
            let id: Arc<str> = Arc::from(m.kind.id.as_str());
            entity_types.insert(Arc::clone(&id));
            id
        }
    };
    let at = base.position();
    CapRecord {
        entity,
        category: Category::from_name(&m.kind.category),
        is_mob: true,
        persistent: m.persistent
            || sunrise_sim::mobs::ai::requires_custom_persistence(base.id.get(), m, synced, rides),
        block: [
            at.x.floor() as i32,
            at.y.floor() as i32,
            at.z.floor() as i32,
        ],
        rank,
    }
}

/// One pass's `ChunkMap.collectSpawningChunks` list, which spawning shuffles and drains, and its reused allocations.
#[derive(Default)]
pub struct SpawnScratch {
    pub candidates: Vec<(i32, i32)>,
    /// The non-spectators by the 128-block square they stand in, rebuilt every pass.
    near: FxHashMap<(i64, i64), Vec<usize>>, // LOOKUP
    /// The spawn state's allocations, reused across passes.
    spawn_buffers: SpawnBuffers,
    /// The cap index each pass rebuilds until the level keeps its own current.
    #[cfg(debug_assertions)]
    cap_index_fallback: CapIndex,
    /// Each entity type's id, shared by every [`CapRecord`] of that type.
    #[cfg(debug_assertions)]
    entity_types: FxHashSet<Arc<str>>, // LOOKUP
    /// The chunks holding counted records in the last rebuild.
    #[cfg(debug_assertions)]
    occupied: Vec<(i32, i32)>,
    pass: NaturalPassScratch,
}

#[derive(Default)]
struct NaturalPassScratch {
    players: SearchPlayers,
    costed: Vec<String>,
    ids: FxHashMap<EntityId, EntityId>, // LOOKUP
}

impl SpawnScratch {
    /// The 128-block square holding `x`, `z`: a chunk centre closer than 128 blocks lies in it or a neighbour.
    fn near_cell(x: f64, z: f64) -> (i64, i64) {
        ((x / 128.0).floor() as i64, (z / 128.0).floor() as i64)
    }
    /// `ChunkMap.anyPlayerCloseEnoughForSpawning` over `players`, through `near` when it was built.
    fn any_close(&self, players: &[LevelPlayer], c: (i32, i32), indexed: bool) -> bool {
        if !indexed {
            return players.iter().any(|p| close_enough_for_spawning(p, c));
        }
        let (qx, qz) = Self::near_cell(f64::from(c.0 * 16 + 8), f64::from(c.1 * 16 + 8));
        (-1..=1).any(|dx| {
            (-1..=1).any(|dz| {
                let cell = (qx.saturating_add(dx), qz.saturating_add(dz));
                self.near.get(&cell).is_some_and(|ps| {
                    ps.iter()
                        .any(|&i| close_enough_for_spawning(&players[i], c))
                })
            })
        })
    }
    /// The tracker's `chunks`, in order, that `keep` accepts and a non-spectator is near or `forced` holds.
    fn collect(
        &mut self,
        chunks: impl Iterator<Item = (i32, i32)>,
        players: &[LevelPlayer],
        mut forced: impl FnMut((i32, i32)) -> bool,
        mut keep: impl FnMut((i32, i32)) -> bool,
    ) {
        self.candidates.clear();
        self.near.clear();
        let indexed = players.iter().filter(|p| !p.spectator).count() > PLAYERS_SCANNED;
        if indexed {
            for (i, p) in players.iter().enumerate().filter(|(_, p)| !p.spectator) {
                let cell = Self::near_cell(p.position.x, p.position.z);
                self.near.entry(cell).or_default().push(i);
            }
        }
        for c in chunks {
            if keep(c) && (self.any_close(players, c, indexed) || forced(c)) {
                self.candidates.push(c);
            }
        }
    }
}

/// A player in the level in place, as spawning and despawning see it.
pub struct LevelPlayer {
    pub(in crate::game) uuid: u128,
    pub position: Vec3,
    pub(in crate::game) bounds: Aabb,
    pub(in crate::game) alive: bool,
    pub(in crate::game) creative: bool,
    pub spectator: bool,
}
impl LevelPlayer {
    fn distance_sqr(&self, x: f64, y: f64, z: f64) -> f64 {
        (self.position.x - x).powi(2)
            + (self.position.y - y).powi(2)
            + (self.position.z - z).powi(2)
    }
    /// `Level.hasNearbyAlivePlayer`'s test of one player (any distance for a
    /// negative range).
    pub fn alive_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        self.alive && !self.spectator && (range < 0.0 || self.distance_sqr(x, y, z) < range * range)
    }
}
/// `ChunkMap.euclideanDistanceSquared` below 128 blocks
/// (`playerIsCloseEnoughForSpawning`).
fn close_enough_for_spawning(p: &LevelPlayer, (cx, cz): (i32, i32)) -> bool {
    let (x, z) = (
        f64::from(cx * 16 + 8) - p.position.x,
        f64::from(cz * 16 + 8) - p.position.z,
    );
    !p.spectator && x * x + z * z < 16384.0
}
/// `EntityGetter.getNearestPlayer(x, y, z, -1, false)`: the nearest
/// non-spectator, alive or not.
#[allow(dead_code)]
pub(in crate::game::server_side) fn nearest_player(
    players: &[LevelPlayer],
    x: f64,
    y: f64,
    z: f64,
) -> Option<&LevelPlayer> {
    let mut best: Option<(&LevelPlayer, f64)> = None;
    for p in players.iter().filter(|p| !p.spectator) {
        let d = p.distance_sqr(x, y, z);
        if best.is_none_or(|(_, b)| d < b) {
            best = Some((p, d));
        }
    }
    best.map(|(p, _)| p)
}

/// [`nearest_player`] for many positions: the non-spectators by the 64-block
/// square they stand in, searched ring by ring outwards from the position.
/// Every mob asks each tick, and with players spread over the map that was a
/// look at every player for every mob.
#[allow(dead_code)]
pub(in crate::game) struct NearestPlayers<'p> {
    players: &'p [LevelPlayer],
    cells: FxHashMap<(i64, i64), Vec<usize>>, // LOOKUP
    /// The cells' bounding box: (x0, z0, x1, z1).
    bounds: (i64, i64, i64, i64),
    /// Few players, or one too far out for cells: every question scans.
    scan: bool,
}
#[allow(dead_code)]
impl<'p> NearestPlayers<'p> {
    const CELL: f64 = 64.0;
    /// Further out than any world border: such positions are answered by a scan.
    const FAR: f64 = 1.0e9;
    pub(in crate::game::server_side) fn new(players: &'p [LevelPlayer]) -> Self {
        let mut cells = FxHashMap::<(i64, i64), Vec<usize>>::default(); // LOOKUP
        let mut bounds = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
        let mut scan = players.len() <= 8;
        for (i, p) in players.iter().enumerate().filter(|(_, p)| !p.spectator) {
            if !(p.position.x.abs() < Self::FAR && p.position.z.abs() < Self::FAR) {
                // Past any world border (or not a number): scans answer.
                scan = true;
                break;
            }
            let key = Self::cell(p.position.x, p.position.z);
            cells.entry(key).or_default().push(i);
            bounds = (
                bounds.0.min(key.0),
                bounds.1.min(key.1),
                bounds.2.max(key.0),
                bounds.3.max(key.1),
            );
        }
        Self {
            players,
            cells,
            bounds,
            scan,
        }
    }
    fn cell(x: f64, z: f64) -> (i64, i64) {
        (
            (x / Self::CELL).floor() as i64,
            (z / Self::CELL).floor() as i64,
        )
    }
    /// The same player [`nearest_player`] finds: the nearest, the first in
    /// the list among equals.
    pub(in crate::game::server_side) fn nearest(
        &self,
        x: f64,
        y: f64,
        z: f64,
    ) -> Option<&'p LevelPlayer> {
        if self.scan || !(x.abs() < Self::FAR && z.abs() < Self::FAR) {
            return nearest_player(self.players, x, y, z);
        }
        if self.cells.is_empty() {
            return None;
        }
        let (qx, qz) = Self::cell(x, z);
        let (x0, z0, x1, z1) = self.bounds;
        let last = (qx - x0)
            .abs()
            .max((qx - x1).abs())
            .max((qz - z0).abs())
            .max((qz - z1).abs());
        let mut best: Option<(usize, f64)> = None;
        let mut looked = 0usize;
        for ring in 0..=last {
            let mut look = |kx: i64, kz: i64| {
                looked += 1;
                // ORDER-FREE: min by (distance, player index), a total key.
                for &i in self.cells.get(&(kx, kz)).into_iter().flatten() {
                    let d = self.players[i].distance_sqr(x, y, z);
                    if best.is_none_or(|(b, bd)| d < bd || d == bd && i < b) {
                        best = Some((i, d));
                    }
                }
            };
            if ring == 0 {
                look(qx, qz);
            } else {
                for k in -ring..=ring {
                    look(qx + k, qz - ring);
                    look(qx + k, qz + ring);
                }
                for k in 1 - ring..ring {
                    look(qx - ring, qz + k);
                    look(qx + ring, qz + k);
                }
            }
            // Everyone in a further ring is more than `ring` cells away on one
            // axis, so further than the one found.
            let bound = ring as f64 * Self::CELL;
            if best.is_some_and(|(_, d)| d <= bound * bound) {
                break;
            }
            if looked > self.players.len() * 4 {
                return nearest_player(self.players, x, y, z);
            }
        }
        best.map(|(i, _)| &self.players[i])
    }
}

/// Up to this many players, a spawn start measures to every one.
const PLAYERS_SCANNED: usize = 8;
/// Owned search data that survives the world's immutable borrow being released
/// for each admission. A mod may move players during admission.
#[derive(Default)]
pub(in crate::game) struct SearchPlayers {
    players: Vec<LevelPlayer>,
    nearest: Vec<[f64; 3]>,
    squares: std::cell::OnceCell<PlayerSquares>,
}

impl SearchPlayers {
    fn refresh(
        &mut self,
        lp: &crate::game::server_side::ServerTurn,
        game: &crate::game::ServerGame<'_>,
    ) {
        self.players.clear();
        self.players.extend(game.level_players_iter(lp));
        let positions = self
            .players
            .iter()
            .filter(|p| !p.spectator)
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let same_bits = |a: [f64; 3], b: [f64; 3]| {
            a[0].to_bits() == b[0].to_bits()
                && a[1].to_bits() == b[1].to_bits()
                && a[2].to_bits() == b[2].to_bits()
        };
        if self.nearest.len() != positions.clone().count()
            || !self
                .nearest
                .iter()
                .copied()
                .zip(positions.clone())
                .all(|(a, b)| same_bits(a, b))
        {
            self.nearest.clear();
            self.nearest.extend(positions);
            self.squares.take();
        }
    }
}

impl<'x, 'a> crate::game::server_side::ServerAtRef<'x, 'a> {
    pub fn with_natural_level<R>(&self, f: impl FnOnce(&mut GameLevel<'_, 'a>) -> R) -> R {
        let mut search = self.g.server.search_players.take();
        search.refresh(self.lp, self.g);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut level = self.natural_search_level(&search, None);
            f(&mut level)
        }));
        self.g.server.search_players.set(search);
        match out {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    fn natural_search_level<'g>(
        &'g self,
        search: &'g SearchPlayers,
        costed: Option<&'g [String]>,
    ) -> GameLevel<'g, 'a>
    where
        'x: 'g,
    {
        GameLevel {
            game: self.g,
            w: self.mob_world_base(&[]),
            search,
            pending: Default::default(),
            pending_uuids: Default::default(),
            rides: Default::default(),
            provisional: Default::default(),
            boxes: PooledMobBoxes::new(&self.g.server.mob_boxes),
            box_queries: Default::default(),
            costed,
            spawner: None,
            spawner_active: None,
            checked: Default::default(),
            spawner_loaded: Default::default(),
            spawner_accepted: Default::default(),
            cursor: Default::default(),
            lp: self.lp,
        }
    }
}

/// The game level as natural spawning reads it.
pub struct GameLevel<'g, 'a> {
    pub game: &'g crate::game::ServerGame<'a>,
    pub(in crate::game) w: MobWorld<'g>,
    search: &'g SearchPlayers,
    /// Mobs accepted during this pass, not yet inserted in the game's lists.
    pending: std::cell::RefCell<Vec<PendingMob>>,
    /// UUIDs reserved by configured spawner trees in this pass (both families).
    pending_uuids: std::cell::RefCell<FxHashSet<[i32; 4]>>, // LOOKUP
    /// The (vehicle, rider) pairs finalizeSpawn seated, by provisional or real id.
    pub rides: std::cell::RefCell<Vec<(EntityId, EntityId)>>,
    /// How many provisional ids the pass has handed out (`u32::MAX - n`),
    /// mapped to real ones by [`Game::add_spawned`].
    pub(in crate::game) provisional: std::cell::Cell<u32>,
    /// The game's mobs by box, built once a pass has asked more than
    /// [`SCANNED_QUERIES`] box queries (the mobs do not change while it
    /// holds the game); the first ones scan, as the build costs a few scans.
    pub(in crate::game) boxes: PooledMobBoxes<'g>,
    pub(in crate::game) box_queries: std::cell::Cell<u32>,
    /// The entity types some biome of the level gives a spawn cost (the
    /// nether's few): for any other the cost is none wherever it stands, and
    /// spawning asks for one for every loaded mob each tick.
    costed: Option<&'g [String]>,
    /// The spawner block whose tick this pass is, told to the spawn checks;
    /// None for natural spawning and the other passes.
    pub(in crate::game) spawner: Option<mod_api::Spawner>,
    /// What the spawner tick decided `isNearPlayer` is, a mod's `spawner_active` included: the
    /// spawner's own `serverTick` reads it rather than asking again. None outside a spawner tick.
    pub(in crate::game) spawner_active: Option<bool>,
    /// The mob a listened position check created and lent, which the spawn
    /// that follows takes rather than creating it again ([`Checked`]).
    checked: std::cell::RefCell<Option<Checked>>,
    /// The tree of a type outside the mob table a spawner attempt loaded
    /// (`SpawnerLevel::load_spawner_entity`), until its spawn takes it.
    spawner_loaded: std::cell::RefCell<Option<super::persist::StagedEntityTree>>,
    /// That tree once `tryAddFreshEntityWithPassengers` accepted it, for the spawner to add
    /// before its next attempt.
    spawner_accepted: std::cell::RefCell<Option<super::persist::StagedEntityTree>>,
    /// The column reader of the level's block, light, biome and heightmap reads, centred at the first read or [`Self::pin_chunk`].
    cursor: std::cell::OnceCell<ChunkCursor<'g>>,
    pub lp: &'g crate::game::server_side::ServerTurn,
}
/// The mob a listened `mob_spawn_position_check` created for its lend, held
/// until the spawn takes it, and the provisional count before it was
/// created: a refused check drops the mob and gives the id back, so a refused
/// attempt leaves the pass as an unlistened one would.
struct Checked {
    body: CheckedBody,
    provisional: u32,
}
enum CheckedBody {
    Fresh(NewMob),
    Identified(NewMob),
    Configured(super::persist::SpawnTree),
}
pub(in crate::game) struct NaturalSpawn {
    pub(in crate::game) primary: NewMob,
    pub(in crate::game) made: Vec<MadeBody>,
    pub(in crate::game) veto_admission: bool,
}
pub const SCANNED_QUERIES: u32 = 8;
struct PendingMob {
    kind: std::sync::Arc<MobType>,
    bounds: Aabb,
    collidable: bool,
}
/// A mob not removed: its store key, box, and whether `EntitySelector.CAN_BE_COLLIDED_WITH` counts it.
type MobBox = (EntityKey, Aabb, bool);
/// The level's admitted mobs not removed, as boxes, in the store's mob column order.
fn live_mob_boxes(
    lv: &sunrise_gameplay_common::game::CommonLevel,
) -> impl Iterator<Item = MobBox> + '_ {
    lv.bodies.mobs.iter().filter_map(|(key, mob)| {
        lv.store.base(key).filter(|b| !b.is_removed())?;
        let synced = mob_synced_ref(&lv.store, key)?;
        Some((
            key,
            lv.store.bounds(key)?,
            mob_collidable_for_spawn(mob, synced),
        ))
    })
}
/// `canBeCollidedWith(null)` is distinct from pushing and from blocksBuilding.
fn mob_collidable_for_spawn(mob: &Mob, synced: sunrise_sim::mobs::MobSyncedRef<'_>) -> bool {
    synced.alive()
        && match mob.species() {
            Species::Shulker => true,
            Species::HappyGhast => sunrise_sim::mobs::happy_ghast::on_still_timeout(mob),
            _ => false,
        }
}
/// The boxes of the game's mobs not removed, and a grid over them.
#[derive(Default)]
pub(in crate::game) struct MobBoxes {
    entries: Vec<MobBox>,
    grid: SeenGrid,
}
impl MobBoxes {
    fn rebuild(&mut self, lv: &sunrise_gameplay_common::game::CommonLevel) {
        self.entries.clear();
        self.entries.extend(live_mob_boxes(lv));
        self.grid.rebuild(self.entries.iter().map(|e| e.1));
    }
    fn candidates(&self, area: Aabb, out: &mut Vec<u32>) -> bool {
        self.grid.candidates(area, out)
    }
}
/// Lazily initialized [`MobBoxes`] loaned from [`ServerState::mob_boxes`] and returned on drop.
pub(in crate::game) struct PooledMobBoxes<'g> {
    pool: &'g std::cell::Cell<MobBoxes>,
    boxes: std::cell::OnceCell<MobBoxes>,
}
impl<'g> PooledMobBoxes<'g> {
    fn new(pool: &'g std::cell::Cell<MobBoxes>) -> Self {
        Self {
            pool,
            boxes: std::cell::OnceCell::new(),
        }
    }
    fn get(&self) -> Option<&MobBoxes> {
        self.boxes.get()
    }
    fn get_or_init(&self, lv: &sunrise_gameplay_common::game::CommonLevel) -> &MobBoxes {
        self.boxes.get_or_init(|| {
            let mut boxes = self.pool.take();
            boxes.rebuild(lv);
            boxes
        })
    }
    /// Scan linearly through `SCANNED_QUERIES` queries, then lazily build and loan grid candidates.
    fn mobs_near<'s>(
        &'s self,
        box_queries: &std::cell::Cell<u32>,
        near_pool: &'s std::cell::Cell<Vec<u32>>,
        lv: &'s sunrise_gameplay_common::game::CommonLevel,
        area: Aabb,
    ) -> impl Iterator<Item = MobBox> + 's {
        let asked = box_queries.get() + 1;
        box_queries.set(asked);
        let scan = (asked <= SCANNED_QUERIES && self.get().is_none()).then(|| live_mob_boxes(lv));
        let indexed = scan
            .is_none()
            .then(|| self.indexed_near(near_pool, lv, area));
        scan.into_iter()
            .flatten()
            .chain(indexed.into_iter().flatten())
    }
    fn indexed_near<'s>(
        &'s self,
        near_pool: &'s std::cell::Cell<Vec<u32>>,
        lv: &'s sunrise_gameplay_common::game::CommonLevel,
        area: Aabb,
    ) -> MobNearIter<'s> {
        let boxes = self.get_or_init(lv);
        let mut buf = near_pool.take();
        if boxes.candidates(area, &mut buf) {
            MobNearIter::Indexed {
                entries: &boxes.entries,
                loan: MobNearLoan {
                    pool: near_pool,
                    buf,
                },
                pos: 0,
            }
        } else {
            buf.clear();
            near_pool.set(buf);
            MobNearIter::AllEntries {
                entries: &boxes.entries,
                pos: 0,
            }
        }
    }
}
impl Drop for PooledMobBoxes<'_> {
    fn drop(&mut self) {
        if let Some(boxes) = self.boxes.take() {
            self.pool.set(boxes);
        }
    }
}
struct MobNearLoan<'g> {
    pool: &'g std::cell::Cell<Vec<u32>>,
    buf: Vec<u32>,
}
impl Drop for MobNearLoan<'_> {
    fn drop(&mut self) {
        self.buf.clear();
        self.pool.set(std::mem::take(&mut self.buf));
    }
}
enum MobNearIter<'a> {
    Indexed {
        entries: &'a [MobBox],
        loan: MobNearLoan<'a>,
        pos: usize,
    },
    AllEntries {
        entries: &'a [MobBox],
        pos: usize,
    },
}
impl Iterator for MobNearIter<'_> {
    type Item = MobBox;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Indexed { entries, loan, pos } => {
                let &idx = loan.buf.get(*pos)?;
                *pos += 1;
                Some(entries[idx as usize])
            }
            Self::AllEntries { entries, pos } => {
                let &entry = entries.get(*pos)?;
                *pos += 1;
                Some(entry)
            }
        }
    }
}
impl<'g> GameLevel<'g, '_> {
    /// Every player in the level ([`Game::level_players_iter`]).
    pub(in crate::game) fn players(&self) -> &[LevelPlayer] {
        &self.search.players
    }
    /// The column reader, centred on `(cx, cz)` when this is the level's first read.
    #[inline]
    fn cursor(&self, cx: i32, cz: i32) -> &ChunkCursor<'g> {
        self.cursor
            .get_or_init(|| ChunkCursor::new(self.w.world, cx, cz))
    }
    /// Centres the column reader on the chunk the pass now spawns in.
    fn pin_chunk(&mut self, cx: i32, cz: i32) {
        if let Some(cursor) = self.cursor.get_mut() {
            cursor.recenter(cx, cz);
        } else {
            self.cursor = ChunkCursor::new(self.w.world, cx, cz).into();
        }
    }
    /// Drops any pinned reader before checking eligibility of the next candidate chunk.
    fn unpin_chunk(&mut self) {
        self.cursor.take();
    }
    #[inline]
    fn chunk_at(&self, cx: i32, cz: i32) -> Option<&sunrise_level::chunk::Chunk> {
        self.cursor(cx, cz).chunk(cx, cz)
    }
    /// The mobs not removed whose boxes may meet `area` (callers test them).
    fn mobs_near<'s>(
        &'s self,
        lp: &'s crate::game::server_side::ServerTurn,
        area: Aabb,
    ) -> impl Iterator<Item = MobBox> + 's {
        self.boxes.mobs_near(
            &self.box_queries,
            &self.game.server.mob_boxes_near,
            &lp.common.lv,
            area,
        )
    }
    /// Vanilla adds the mob before checking another position, even when our
    /// pass defers insertion. Keep its current box and collision predicate.
    pub(in crate::game::server_side) fn record_pending(&self, mob: &NewMob) {
        self.record_pending_parts(&mob.base, &mob.mob, &mob.synced);
    }
    fn record_pending_parts(&self, base: &EntityBase, mob: &Mob, synced: &MobSyncedWork) {
        if !base.is_removed() {
            self.pending.borrow_mut().push(PendingMob {
                kind: mob.kind.clone(),
                bounds: mob.bounds_at(base.position()),
                collidable: mob_collidable_for_spawn(mob, synced.read()),
            });
        }
    }
    /// The tree the attempt's `load_spawner_entity` loaded, taken by its spawn.
    pub(in crate::game::server_side) fn take_spawner_entity(
        &self,
    ) -> Option<super::persist::StagedEntityTree> {
        self.spawner_loaded.borrow_mut().take()
    }
    /// Keep the tree a spawner's `tryAddFreshEntityWithPassengers` accepted.
    pub(in crate::game::server_side) fn accept_spawner_entity(
        &self,
        tree: super::persist::StagedEntityTree,
    ) {
        *self.spawner_accepted.borrow_mut() = Some(tree);
    }
    /// The tree this attempt accepted, for the spawner to add.
    pub(in crate::game::server_side) fn take_accepted_spawner_entity(
        &self,
    ) -> Option<super::persist::StagedEntityTree> {
        self.spawner_accepted.borrow_mut().take()
    }
    pub(in crate::game::server_side) fn admit_pending_tree(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        tree: &mut super::persist::SpawnTree,
    ) -> bool {
        if !tree.admit(&mut self.pending_uuids.borrow_mut(), |uuid| {
            lp.common
                .lv
                .store
                .by_uuid(sunrise_sim::store::base::uuid_to_u128(uuid))
                .is_some()
        }) {
            return false;
        }
        for (base, mob, synced) in tree.resident_mobs() {
            self.record_pending_parts(base, mob, synced);
        }
        true
    }
    fn biome(&self, x: i32, y: i32, z: i32) -> Option<&BiomeInfo> {
        Some(self.w.biomes.get(self.noise_biome(x, y, z)?))
    }
    #[inline]
    fn noise_biome(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        self.cursor(x >> 4, z >> 4).noise_biome(x, y, z)
    }
    #[inline]
    fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.cursor(x >> 4, z >> 4).light(x, y, z)
    }
    fn zoomed_biome(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&BiomeInfo> {
        let [x, y, z] = self.game.zoomed_spawn_cell(lp, [x, y, z]);
        self.biome(x, y, z)
    }
    /// A provisional id, distinct within the pass and mapped to a real one
    /// by [`Game::add_spawned`].
    pub(in crate::game::server_side) fn provisional_id(&self) -> EntityId {
        let n = self.provisional.get();
        self.provisional.set(n + 1);
        EntityId::new(u32::MAX - n).expect("a pass hands out fewer than u32::MAX ids")
    }
    /// The handle of this pass's level, which the spawn checks are told.
    fn level_ref(&self, lp: &crate::game::server_side::ServerTurn) -> mod_api::LevelRef {
        self.game
            .level_ref(self.game.lend_epoch(), lp.common.lv.dim().key())
    }
    /// The mob the position check of this spawn created, when one did and it
    /// is the one asked for (`entity` at `position`, facing `yaw`): the spawn
    /// goes on with it rather than creating it again.
    pub(in crate::game::server_side) fn take_checked(
        &self,
        entity: &str,
        position: [f64; 3],
        yaw: f32,
    ) -> Option<NewMob> {
        let CheckedBody::Fresh(mob) = self.checked.take()?.body else {
            return None;
        };
        let at = mob.base.position();
        (mob.mob.kind.id == entity && [at.x, at.y, at.z] == position && mob.base.yaw == yaw)
            .then_some(mob)
    }

    pub(in crate::game) fn take_checked_tree(&self) -> Option<super::persist::SpawnTree> {
        match self.checked.take()?.body {
            CheckedBody::Configured(tree) => Some(tree),
            _ => None,
        }
    }

    fn identified_candidate(&self, entity: &str, [x, y, z]: [f64; 3], yaw: f32) -> Option<NewMob> {
        let kind = self.game.res.mob_types().get(entity)?.clone();
        NewMob::living(self.provisional_id(), kind, Vec3::new(x, y, z), yaw)
    }
    /// Finalize the actual natural candidate and keep every admitted body's
    /// constructor identity with it until the level accepts that body.
    fn finalize_spawned<R: RandomSource>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        r: &SpawnRequest,
        random: &mut R,
    ) -> Option<NaturalSpawn> {
        let mut mob = match self.checked.take().map(|checked| checked.body) {
            Some(CheckedBody::Identified(mob)) => mob,
            _ => self.identified_candidate(r.entity, r.position, r.yaw)?,
        };
        // Live packs do not yet thread group data through their members.
        let mut group = None;
        let (outcome, difficulty) = self.game.finalize_spawn_event(
            lp,
            &mut mob.base,
            &mut mob.cold,
            &mut mob.mob,
            &mut mob.synced,
            r.reason,
            None,
            &mut group,
        );
        let mut made = Vec::new();
        if !outcome.skip_initialization {
            let mut level = PassLevel::new(self.lp, self);
            level.identified = true;
            let mut cx = sunrise_sim::mobs::finalize::Ctx {
                level: &mut level,
                random,
                difficulty,
                created: Vec::new(),
                rides: Vec::new(),
                jockey_rider: None,
            };
            sunrise_sim::mobs::finalize::finalize(
                &mut cx,
                &mut mob.base,
                &mut mob.cold,
                &mut mob.mob,
                &mut mob.synced,
                r.reason,
                group,
            );
            mob.rides = rides_among_made(mob.base.id, &cx.created, std::mem::take(&mut cx.rides));
            made = MadeBody::of(mob.base.id, std::mem::take(&mut cx.created), &mob.rides);
        }
        Some(NaturalSpawn {
            primary: mob,
            made,
            veto_admission: outcome.veto_admission,
        })
    }
}

/// A spawning pass's [`finalize::FinalizeLevel`]: the game's mobs and
/// conditions read-only, what finalizeSpawn makes (jockeys, mounts) recorded
/// for [`Game::add_spawned`], as the pass holds the game immutably.
pub struct PassLevel<'a, 'g, 'h> {
    l: &'a GameLevel<'g, 'h>,
    /// The mobs it creates draw their UUIDs from their own randoms, as `LivingEntity.<init>` does.
    identified: bool,
    pub lp: &'a crate::game::server_side::ServerTurn,
}
impl<'a, 'g, 'h> PassLevel<'a, 'g, 'h> {
    pub fn new(lp: &'a crate::game::server_side::ServerTurn, l: &'a GameLevel<'g, 'h>) -> Self {
        Self {
            l,
            identified: false,
            lp,
        }
    }
}
impl sunrise_sim::mobs::finalize::FinalizeLevel for PassLevel<'_, '_, '_> {
    fn mob_maps(&self) -> &sunrise_sim::neoforge_mob_maps::NeoForgeMobMaps {
        self.l.game.mob_maps()
    }
    fn spawn_event(
        &mut self,
        base: &mut EntityBase,
        mob: &mut Mob,
        synced: &mut MobSyncedWork,
        reason: sunrise_sim::mobs::spawn_rules::Reason,
    ) -> sunrise_sim::mobs::finalize::SpawnEvent {
        self.l
            .game
            .finalize_spawn_event_result(self.lp, base, mob, synced, reason)
    }
    fn biome(&self, pos: [i32; 3]) -> String {
        // A spawn site without its chunk (a loaded marker mob) is neutral.
        super::finalize_spawn::biome_or_plains(
            self.l.biome(pos[0], pos[1], pos[2]).map(|b| b.name.clone()),
        )
    }
    fn biome_tag(&self, tag: &str, pos: [i32; 3]) -> bool {
        let Some(b) = self.l.biome(pos[0], pos[1], pos[2]) else {
            return false;
        };
        if let Some(tags) = self
            .l
            .game
            .server
            .world_tables
            .0
            .as_ref()
            .and_then(|t| t.pack_tags.get("worldgen/biome"))
        {
            return tags
                .get(tag)
                .is_some_and(|members| members.contains(&b.name));
        }
        self.l.game.res.mob_data().biome_has(tag, &b.name)
    }
    fn structures_with_piece_at(&self, pos: [i32; 3]) -> Vec<String> {
        self.l.game.structures_at(&self.lp.common, pos)
    }
    fn structure_tag(&self, tag: &str, structure: &str) -> bool {
        if let Some(tags) = self
            .l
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
        self.l
            .game
            .structure_tag(tag)
            .iter()
            .any(|m| m == structure)
    }
    fn moon_phase(&self, _: [i32; 3]) -> usize {
        self.l.game.finalize_moon_phase(self.lp)
    }
    fn spawning_monsters(&self) -> bool {
        self.l.game.spawning_monsters()
    }
    fn no_collision(&self, bounds: Aabb) -> bool {
        self.l.no_collision(bounds)
    }
    fn free_chicken(&self, bounds: Aabb) -> Option<EntityId> {
        self.l.game.finalize_free_chicken(self.lp, bounds)
    }
    fn ride_chicken(&mut self, chicken: EntityId, rider: EntityId) {
        self.l.rides.borrow_mut().push((chicken, rider));
    }
    fn game_time(&self) -> i64 {
        self.l.game.finalize_game_time(self.lp)
    }
    fn halloween(&self) -> bool {
        self.l.game.finalize_halloween()
    }
    fn create(
        &mut self,
        kind: &str,
        _: sunrise_sim::mobs::spawn_rules::Reason,
    ) -> Option<(EntityBase, ColdBase, Mob, MobSyncedWork)> {
        use sunrise_world::food::Difficulty;
        let t = self.l.game.res.mob_types().get(kind)?;
        if self.l.game.level_data.health_rules.difficulty == Difficulty::Peaceful
            && !t.allowed_in_peaceful()
        {
            return None;
        }
        let t = t.clone();
        let id = self.l.provisional_id();
        let created = if self.identified {
            NewMob::living(id, t, Vec3::ZERO, 0.0)
        } else {
            NewMob::fresh(id, t, Vec3::ZERO, 0.0)
        }?;
        Some((created.base, created.cold, created.mob, created.synced))
    }
    fn spawn_data(&self) -> sunrise_sim::mobs::finalize::SpawnData<'_> {
        self.l.game.finalize_spawn_data()
    }
}
impl SpawnLevel for GameLevel<'_, '_> {
    #[inline]
    fn placement_check(
        &self,
        entity: &str,
        reason: Reason,
        at: [i32; 3],
        default_result: bool,
        random: &mut dyn mod_api::RandomSource,
    ) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::MobSpawnPlacementCheck) {
            return default_result;
        }
        let mut result = SpawnCheck::Default;
        self.game.native_mob_spawn_placement_check(
            self.lp,
            mod_api::__private::MobSpawnPlacementCheckCall {
                dimension: self.lp.common.lv.dim().id(),
                kind: entity,
                reason,
                pos: BlockPos::new(at[0], at[1], at[2]),
                default_result,
                level: self.level_ref(self.lp),
                random,
                result: &mut result,
            },
        );
        match result {
            SpawnCheck::Succeed => true,
            SpawnCheck::Fail => false,
            _ => default_result,
        }
    }
    #[inline]
    fn within_world_border(&self, x: i32, z: i32) -> bool {
        self.lp
            .common
            .lv
            .border
            .geometry()
            .is_within_bounds(f64::from(x), f64::from(z), 0.0)
    }
    #[inline]
    fn state(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.cursor(x >> 4, z >> 4).block(x, y, z)
    }
    #[inline]
    fn facts(&self) -> &BlockFacts {
        self.w.facts
    }
    #[inline]
    fn mob_data(&self) -> &MobData {
        self.w.data
    }
    #[inline]
    fn block_tag(&self, tag: &str, block: &str) -> bool {
        self.w.block_tag(tag, block)
    }
    // Level.getBiome: the zoomed biome.
    #[inline]
    fn biome_tag(&self, tag: &str, x: i32, y: i32, z: i32) -> bool {
        let [x, y, z] = self.game.zoomed_spawn_cell(self.lp, [x, y, z]);
        self.w.spawn_biome_tag(tag, self.noise_biome(x, y, z))
    }
    #[inline]
    fn sky_light(&self, x: i32, y: i32, z: i32) -> i32 {
        self.w.spawn_sky_light(|| self.light(x, y, z))
    }
    #[inline]
    fn block_light(&self, x: i32, y: i32, z: i32) -> i32 {
        sunrise_sim::mobs::spawn_rules::spawn_block_light(self.light(x, y, z))
    }
    #[inline]
    fn sky_darken(&self) -> i32 {
        SpawnLevel::sky_darken(&self.w)
    }
    #[inline]
    fn thundering(&self) -> bool {
        self.w.thundering
    }
    #[inline]
    fn sea_level(&self) -> i32 {
        self.w.sea_level()
    }
    #[inline]
    fn world_surface(&self, x: i32, z: i32) -> i32 {
        self.cursor(x >> 4, z >> 4)
            .world_surface(x, z, |id| self.w.facts.is_air(id))
    }
    #[inline]
    fn peaceful(&self) -> bool {
        self.w.peaceful()
    }
    #[inline]
    fn dimension_type(&self) -> &DimensionFacts {
        self.game.dimension_type(self.lp)
    }
    #[inline]
    fn surface_slime_chance(&self, x: i32, y: i32, z: i32) -> f32 {
        self.w.surface_slime_chance(x, y, z)
    }
    #[inline]
    fn world_seed(&self) -> i64 {
        self.w.world_seed
    }
    /// `getNearestPlayer(x, y, z, distance, true)`, over every player.
    #[inline]
    fn player_near(&self, x: f64, y: f64, z: f64, distance: f64) -> bool {
        self.search.players.iter().any(|p| {
            p.alive && !p.creative && !p.spectator && p.distance_sqr(x, y, z) < distance * distance
        })
    }
}
impl NaturalLevel for GameLevel<'_, '_> {
    #[inline]
    fn spawn_hooks(&self) -> bool {
        !mod_api::__private::mods().is_empty()
    }
    /// Vanilla creates the mob before its position checks, so with a listener
    /// the mob a fresh spawn is about to create is created here, the way the
    /// spawn creates it, lent to the listeners, and handed on to the spawn
    /// ([`GameLevel::take_checked`]); a refused check drops it
    /// ([`NaturalLevel::position_refused`]). Creating it draws nothing from
    /// the level's random. A site that does not create the mob fresh (a
    /// spawner's entity data, chunk generation's packs) lends its kind and
    /// position only. With no listener nothing is created.
    #[inline]
    fn position_check(
        &self,
        entity: &str,
        reason: Reason,
        at: [f64; 3],
        pending: spawn_selection::Pending<'_>,
    ) -> SpawnCheck {
        let mut result = SpawnCheck::Default;
        let listened = mod_api::__private::listened(mod_api::HookId::MobSpawnPositionCheck);
        let identified = matches!(reason, Reason::Natural | Reason::ChunkGeneration);
        if !listened && !identified {
            return result;
        }
        // An earlier check's mob that no spawn took is not this one.
        self.checked.take();
        let provisional = self.provisional.get();
        let body = if let Some(tag) = pending.configured {
            self.game
                .decode_spawner_tree(tag, at, pending.yaw)
                .map(CheckedBody::Configured)
        } else if identified {
            self.identified_candidate(entity, at, pending.yaw)
                .map(CheckedBody::Identified)
        } else {
            self.game.res.mob_types().get(entity).map(|kind| {
                let [x, y, z] = at;
                CheckedBody::Fresh(NewMob::spawner_fresh(
                    self.provisional_id(),
                    kind,
                    Vec3::new(x, y, z),
                    pending.yaw,
                ))
            })
        };
        let Some(body) = body else {
            return SpawnCheck::Fail;
        };
        if !listened {
            *self.checked.borrow_mut() = Some(Checked { body, provisional });
            return result;
        }
        let (base, mob, synced) = match &body {
            CheckedBody::Fresh(mob) | CheckedBody::Identified(mob) => {
                (&mob.base, &mob.mob, &mob.synced)
            }
            CheckedBody::Configured(tree) => match tree.root_mob() {
                Some(root) => root,
                None => return SpawnCheck::Fail,
            },
        };
        let level = self.level_ref(self.lp);
        let position = base.position();
        let at = [position.x, position.y, position.z];
        let borrowed = self
            .game
            .borrowed_unspawned_mob(entity, at, Some((mob, synced.read())));
        self.game.native_mob_spawn_position_check(
            self.lp,
            mod_api::__private::MobSpawnPositionCheckCall {
                dimension: self.lp.common.lv.dim().id(),
                kind: entity,
                reason,
                pos: at,
                level,
                spawner: self.spawner,
                mob: mod_api::UnspawnedMobView::new(&borrowed),
                result: &mut result,
            },
        );
        *self.checked.borrow_mut() = Some(Checked { body, provisional });
        result
    }
    #[inline]
    fn position_refused(&self) {
        if let Some(refused) = self.checked.take() {
            self.provisional.set(refused.provisional);
        }
    }
    #[inline]
    fn potential_spawns(&self, category: Category, pos: [i32; 3], entries: &mut Vec<SpawnEntry>) {
        let mut canceled = false;
        self.game.native_potential_spawns(
            self.lp,
            self.lp.common.lv.dim().id(),
            category.name(),
            pos,
            entries,
            &mut canceled,
        );
        if canceled {
            entries.clear();
        }
    }
    // `Level.getMinY` and `getMaxY`: the level's own range (0..255 in vanilla's
    // Nether and End), not the widened column its chunks hold.
    #[inline]
    fn min_y(&self) -> i32 {
        self.w.world.shape.min_y
    }
    #[inline]
    fn max_y(&self) -> i32 {
        self.w.world.shape.max_y() - 1
    }
    #[inline]
    fn ambient_light(&self) -> f32 {
        self.game.dimension_type(self.lp).ambient_light
    }
    #[inline]
    fn has_ceiling(&self) -> bool {
        self.w.world.shape.has_ceiling
    }
    #[inline]
    fn mob_type(&self, entity: &str) -> Option<&MobType> {
        self.game.res.mob_types().get(entity).map(|t| t.as_ref())
    }
    // The `natural_mob_spawns` attribute reads the zoomed biome
    // (fullResolutionBiomes), the spawn probability the noise cell.
    #[inline]
    fn biome_spawns(
        &self,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&sunrise_core::fast_hash::FxHashMap<String, Vec<SpawnEntry>>> {
        self.zoomed_biome(self.lp, x, y, z).map(|b| &b.spawns)
    }
    #[inline]
    fn spawn_cost(&self, entity: &str, x: i32, y: i32, z: i32) -> Option<SpawnCost> {
        self.game
            .spawn_cost_at(self.lp, self.costed, entity, [x, y, z])
    }
    #[inline]
    fn creature_probability(&self, x: i32, y: i32, z: i32) -> f32 {
        self.biome(x, y, z).map_or(0.1, |b| b.creature_probability)
    }
    #[inline]
    fn structures_at(
        &self,
        x: i32,
        y: i32,
        z: i32,
        wanted: &dyn Fn(&str) -> bool,
    ) -> Vec<StructureAt> {
        if self
            .chunk_at(x >> 4, z >> 4)
            .is_none_or(|c| c.structure_refs.is_empty())
        {
            return Vec::new();
        }
        self.game
            .structures_reaching_where(&self.lp.common, [x, y, z], wanted)
            .into_iter()
            .map(|(id, in_piece)| StructureAt {
                id,
                in_piece,
                in_bounds: true,
            })
            .collect()
    }
    #[inline]
    fn structure_spawns(&self) -> &StructureSpawns {
        &self.game.server.structure_spawns
    }
    #[inline]
    fn nearest_player_positions(&self) -> &[[f64; 3]] {
        &self.search.nearest
    }
    #[inline]
    fn player_positions_near(&self, x: f64, z: f64, extent: f64, out: &mut Vec<[f64; 3]>) {
        let search = self.search;
        if search.nearest.len() <= PLAYERS_SCANNED {
            out.extend_from_slice(&search.nearest);
            return;
        }
        let squares = search
            .squares
            .get_or_init(|| PlayerSquares::new(&search.nearest));
        squares.near(x, z, extent, out);
    }
    #[inline]
    fn respawn(&self) -> Option<[i32; 3]> {
        // The world spawn point lives in the overworld.
        if self.lp.common.lv.dim() != Dim::Overworld {
            return None;
        }
        self.game.level.world_spawn
    }
    /// `ServerLevel.canSpawnEntitiesInChunk`: the whole chunk is inside the border.
    #[inline]
    fn can_spawn_in_chunk(&self, cx: i32, cz: i32) -> bool {
        let loaded = self
            .cursor
            .get()
            .map_or_else(|| self.w.world.chunk_at(cx, cz), |c| c.chunk(cx, cz))
            .is_some();
        loaded
            && self.within_world_border(cx << 4, cz << 4)
            && self.within_world_border((cx << 4).wrapping_add(15), (cz << 4).wrapping_add(15))
    }
    #[inline]
    fn no_collision(&self, bounds: Aabb) -> bool {
        self.game
            .no_spawn_collision_with_cursor(self.lp, self.cursor.get(), bounds, |query| {
                self.mobs_near(self.lp, query)
                    .any(|(_, b, collidable)| collidable && b.intersects(query))
                    || self
                        .pending
                        .borrow()
                        .iter()
                        .any(|mob| mob.collidable && mob.bounds.intersects(query))
            })
    }
    /// `EntityGetter.isUnobstructed`: the fresh mob cannot already have a
    /// shared root vehicle or be a candidate in the level's entity query.
    #[inline]
    fn unobstructed(&self, bounds: Aabb) -> bool {
        let Ok(shape) = VoxelShape::from_box(bounds) else {
            return false;
        };
        let Some(query) = shape.bounds() else {
            return true;
        };
        let obstructs = |bounds| spawn_selection::blocks_spawn_shape(&shape, query, bounds);
        !self
            .search
            .players
            .iter()
            .any(|p| !p.spectator && obstructs(p.bounds))
            && !self
                .pending
                .borrow()
                .iter()
                .any(|mob| obstructs(mob.bounds))
            && !self.mobs_near(self.lp, query).any(|(_, b, _)| obstructs(b))
            // The parent is a LivingEntity; its separate parts do not block building.
            && !sunrise_gameplay_common::game::native_datapack_values::obstruction_tail(
                &self.lp.common.lv.store,
                &self.lp.common.lv.bodies,
                obstructs,
            )
    }
    #[inline]
    fn spawn_mobs(&self) -> bool {
        self.game
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
    }
    /// WORLD_SURFACE (every spawn attempt's) is the chunk's kept heightmap.
    /// The others are scanned down the column: sections of air alone are
    /// skipped (air counts for no heightmap). An unloaded column reads as air.
    #[inline]
    fn heightmap(&self, kind: Heightmap, x: i32, z: i32) -> i32 {
        let world = self.w.world;
        // A heightmap reads at least the level's minimum Y (an empty column of a level
        // narrower than its chunks' column would read the column's bottom).
        let min_y = world.shape.min_y;
        if kind == Heightmap::WorldSurface {
            return self.world_surface(x, z).max(min_y);
        }
        self.chunk_at(x >> 4, z >> 4)
            .and_then(|chunk| {
                chunk.highest(world.air.0, |y| {
                    spawn_selection::heightmap_blocks(self, kind, x, y, z)
                })
            })
            .map_or(min_y, |y| (y + 1).max(min_y))
    }
    #[inline]
    fn pathfindable_land(&self, x: i32, y: i32, z: i32) -> bool {
        self.w
            .data
            .pathfindable(self.state(x, y, z), data::PathComputationType::Land)
    }
}
impl sunrise_sim::mobs::spawner::SpawnerLevel for GameLevel<'_, '_> {
    /// `Level.hasNearbyAlivePlayer`, over every player.
    #[inline]
    fn alive_player_near(&self, x: f64, y: f64, z: f64, range: f64) -> bool {
        self.search
            .players
            .iter()
            .any(|p| p.alive_near(x, y, z, range))
    }
    #[inline]
    fn spawner_active(&self, near: bool) -> bool {
        self.spawner_active.unwrap_or(near)
    }
    #[inline]
    fn spawner_blocks_work(&self) -> bool {
        self.game
            .ui
            .rules
            .bool_at(sunrise_game_data::gamerules::vanilla::SPAWNER_BLOCKS_WORK)
    }
    #[inline]
    fn spawner_type(&self, id: &str) -> Option<sunrise_sim::mobs::spawner::SpawnerTypeFacts> {
        self.game.res.rest().spawner_types.get(id).copied()
    }
    #[inline]
    fn count_entities(&self, id: &str, bounds: Aabb) -> usize {
        let mobs = self
            .mobs_near(self.lp, bounds)
            .filter(|&(key, b, ..)| {
                b.intersects(bounds)
                    && self
                        .lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .get(key)
                        .is_some_and(|m| m.kind.id == id)
            })
            .count();
        let pending = self
            .pending
            .borrow()
            .iter()
            .filter(|mob| mob.kind.id == id && mob.bounds.intersects(bounds))
            .count();
        mobs + pending
    }
    /// `EntityType.loadEntityRecursive` of a type outside the mob table: the tree as `/summon`
    /// stages it, kept for the attempt's spawn.
    fn load_spawner_entity(
        &self,
        entity: &sunrise_core::nbt::Compound,
        id: &str,
        at: [f64; 3],
    ) -> bool {
        let tree = self.game.load_spawner_entity_tree(self.lp, entity, id, at);
        let loaded = tree.is_some();
        *self.spawner_loaded.borrow_mut() = tree;
        loaded
    }
    /// `getEntities(EntityTypeTest.forExactClass(..), box, EntitySelector.NO_SPECTATORS)`: the
    /// level's entities as `level_candidates` lists them, of `id`'s class
    /// ([`spawner_class`](sunrise_sim::mobs::spawner::spawner_class)), whose `getBoundingBox`
    /// meets `bounds` ([`ServerGame::spawner_count_box`](crate::game::ServerGame)). Mobs and
    /// players are skipped first: no type outside the mob table shares their classes.
    fn count_spawner_entities(&self, id: &str, bounds: Aabb) -> usize {
        use sunrise_gameplay_common::game::commands_common::Target;
        use sunrise_sim::mobs::spawner::spawner_class;
        let class = spawner_class(id);
        let game = self.game;
        game.level_candidates(self.lp, false)
            .into_iter()
            .filter(|t| !matches!(t, Target::Mob(_) | Target::Player | Target::Guest(_)))
            .filter(|&t| {
                let kind = game.target_type(self.lp, t);
                spawner_class(&kind) == class
                    && game
                        .spawner_count_box(self.lp, t, &kind)
                        .is_some_and(|b| b.intersects(bounds))
            })
            .count()
    }
}
impl crate::game::ServerGame<'_> {
    /// `Entity.getBoundingBox` of `target`, of type `kind`, for a spawner's nearby count: the box
    /// selectors use, else for the kinds they keep none for, the box vanilla gives them: an
    /// area-effect cloud's `radius * 2` by 0.5, an interaction's own width and height, and every
    /// other kind its type's dimensions (evoker fangs 0.5 by 0.8, an ominous item spawner 0.25,
    /// a marker or a display none) at its position.
    pub(in crate::game::server_side) fn spawner_count_box(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        target: sunrise_gameplay_common::game::commands_common::Target,
        kind: &str,
    ) -> Option<Aabb> {
        use sunrise_gameplay_common::game::commands_common::Target;
        if let Some(bounds) = self.selector_target_bounds(lp, target) {
            return Some(bounds);
        }
        let at = self.target_position(lp, target)?;
        let declared = || {
            self.common
                .res
                .rest()
                .spawner_types
                .get(kind)
                .map_or((0.0, 0.0), |facts| facts.entity_dimensions())
        };
        let level = &lp.common.lv;
        let key_of = |id: u32| match level.store.by_id(EntityId::new(id)?)? {
            ServerOccupant::Entity(key) => Some(key),
            ServerOccupant::Player(_) => None,
        };
        let (width, height) = match target {
            Target::Cloud(id) => {
                let cloud = level.bodies.clouds.get(key_of(id)?)?;
                (f64::from(cloud.radius) * 2.0, 0.5)
            }
            Target::Other(id) => {
                let other = level.bodies.others.get(key_of(id)?)?;
                match other.interaction.as_ref() {
                    Some(i) => (f64::from(i.width), f64::from(i.height)),
                    None => declared(),
                }
            }
            _ => declared(),
        };
        Some(spawn_selection::spawn_box(
            at[0],
            at[1],
            at[2],
            width as f32,
            height as f32,
        ))
    }
}
impl<'a> crate::game::ServerGame<'a> {
    /// `CollisionGetter.noCollision(AABB)`: with no source there is no border
    /// shape. `EntityGetter.getEntityCollisions` queries the inflated area.
    pub(in crate::game::server_side) fn no_spawn_collision(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        bounds: Aabb,
        mob_collision: impl FnOnce(Aabb) -> bool,
    ) -> bool {
        self.no_spawn_collision_with_cursor(lp, None, bounds, mob_collision)
    }
    /// [`Self::no_spawn_collision`], reading blocks through the caller's column reader when it has one.
    fn no_spawn_collision_with_cursor(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        cursor: Option<&ChunkCursor<'_>>,
        bounds: Aabb,
        mob_collision: impl FnOnce(Aabb) -> bool,
    ) -> bool {
        let mut scene = CursorSceneCollisions::with_optional_cursor(
            &lp.common.lv.world,
            cursor,
            self.common.res.collision(),
            None,
        );
        if !no_collision_empty(&mut scene, bounds) {
            return false;
        }
        if bounds.average_size() < COLLISION_EPSILON {
            return true;
        }
        let query = bounds.inflate(Vec3::new(
            COLLISION_EPSILON,
            COLLISION_EPSILON,
            COLLISION_EPSILON,
        ));
        let level = &lp.common.lv;
        !level.bodies.boats.iter().any(|(key, _)| {
            level
                .store
                .bounds(key)
                .is_some_and(|bounds| bounds.intersects(query))
        }) && !mob_collision(query)
    }

    pub(in crate::game::server_side) fn live_spawn_mob_collision(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        query: Aabb,
    ) -> bool {
        live_mob_boxes(&lp.common.lv)
            .any(|(_, bounds, collidable)| collidable && bounds.intersects(query))
    }

    /// The natural spawning policy of the level `dimension`: vanilla's until a
    /// mod sets one.
    pub(in crate::game::server_side) fn spawn_policy(
        &self,
        dimension: mod_api::DimensionKey,
    ) -> SpawnPolicy {
        self.server
            .spawn_policies
            .get(&dimension)
            .copied()
            .unwrap_or_default()
    }

    fn spawn_biome(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        [x, y, z]: [i32; 3],
    ) -> Option<&BiomeInfo> {
        Some(world_biomes!(self).get(lp.common.lv.world.noise_biome(x, y, z)?))
    }

    /// The block whose noise cell `BiomeManager.getBiome` reads.
    fn zoomed_spawn_cell(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        [x, y, z]: [i32; 3],
    ) -> [i32; 3] {
        let [qx, qy, qz] = lp
            .lv
            .streaming
            .biome_zoom
            .quart_at_block(BlockPos::new(x, y, z));
        [qx << 2, qy << 2, qz << 2]
    }

    fn zoomed_spawn_biome(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        block: [i32; 3],
    ) -> Option<&BiomeInfo> {
        self.spawn_biome(lp, self.zoomed_spawn_cell(lp, block))
    }

    fn spawn_cost_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        costed: Option<&[String]>,
        entity: &str,
        block: [i32; 3],
    ) -> Option<SpawnCost> {
        if costed.is_some_and(|types| !types.iter().any(|kind| kind == entity)) {
            return None;
        }
        self.zoomed_spawn_biome(lp, block)?
            .spawn_costs
            .get(entity)
            .copied()
    }

    /// `checkSpawnRules` then the placement hook per `lights` entry, drawing from an unwritten level-random copy; callers refuse while `world.random.is_lent()`.
    #[inline(always)]
    pub(in crate::game) fn check_spawn_rules_with_light(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        kind: &str,
        reason: Reason,
        at: [i32; 3],
        lights: &[Option<i32>],
    ) -> Option<bool> {
        use sunrise_sim::mobs::spawn_rules::{FixedLight, check_spawn_rules};
        let facts = self.res.rest().spawner_types.get(kind).copied()?;
        let view = crate::game::server_side::ServerAtRef { g: self, lp };
        let mut random: LevelRandom = lp.common.lv.world.random.get().clone();
        view.with_natural_level(|level| {
            Some(lights.iter().any(|&light| match light {
                None => {
                    check_spawn_rules(facts.placement_type(kind), level, reason, &mut random, at)
                }
                Some(light) => check_spawn_rules(
                    facts.placement_type(kind),
                    &FixedLight(&*level, light),
                    reason,
                    &mut random,
                    at,
                ),
            }))
        })
    }

    /// Real ids for a pass's provisional mobs in order, jockey chickens marked; returns the old→new map.
    pub(in crate::game::server_side) fn resolve_spawn_ids(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut groups: [&mut [NewMob]; 2],
        rides: &[(EntityId, EntityId)],
    ) -> FxHashMap<EntityId, EntityId> {
        let mut links = FxHashMap::default(); // LOOKUP
        self.assign_spawn_ids(
            groups.iter_mut().flat_map(|group| group.iter_mut()),
            &mut links,
        );
        for &(chicken, _) in rides {
            Self::mark_jockey_chicken(lp, chicken);
        }
        links
    }

    /// `Chicken.setChickenJockey(true)` on the level's chicken `chicken`.
    fn mark_jockey_chicken(lp: &mut crate::game::server_side::ServerTurn, chicken: EntityId) {
        if let Some(ServerOccupant::Entity(key)) = lp.common.lv.store.by_id(chicken)
            && let Some(c) = lp.common.lv.bodies.mobs.get_mut(key)
            && c.species() == Species::Chicken
        {
            c.extra.jockey = true;
        }
    }

    pub(in crate::game::server_side) fn assign_spawn_ids<'m>(
        &mut self,
        bodies: impl Iterator<Item = &'m mut NewMob>,
        links: &mut FxHashMap<EntityId, EntityId>, // LOOKUP
    ) {
        for body in bodies {
            advance_entity_id_counter(&mut self.server.next_entity);
            let id = EntityId::new(self.server.next_entity).expect("entity ids start at 1");
            links.insert(body.base.id, id);
            body.base.id = id;
        }
    }

    /// Forced `Entity.startRiding` for each finalizeSpawn (vehicle, rider) pair, ids mapped through `links`.
    pub(in crate::game::server_side) fn seat_spawn_rides(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        rides: &[(EntityId, EntityId)],
        links: &FxHashMap<EntityId, EntityId>, // LOOKUP
    ) {
        for &(vehicle, rider) in rides {
            let vehicle = links.get(&vehicle).copied().unwrap_or(vehicle);
            let rider = links.get(&rider).copied().unwrap_or(rider);
            let _ = self.start_riding_actor(
                lp,
                ActorRef::Entity(rider),
                ActorRef::Entity(vehicle),
                true,
                RideCause::Trap,
            );
        }
    }

    /// Admits a spawn pass's mobs with real ids in spawn order, then seats finalizeSpawn's rides.
    #[cfg(any(test, feature = "test-support"))]
    pub fn add_spawned(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut pending: Vec<NewMob>,
        mut created: Vec<NewMob>,
        rides: Vec<(EntityId, EntityId)>,
        persistent: bool,
    ) -> Vec<EntityId> {
        let _save_lease = SaveGateLease::enter();
        for m in pending.iter_mut() {
            m.mob.persistent = persistent;
        }
        let links = self.resolve_spawn_ids(lp, [&mut pending, &mut created], &rides);
        let ids = pending.iter().map(|m| m.base.id).collect();
        let mut made_rides = Vec::new();
        for NewMob {
            base,
            cold,
            mob,
            synced,
            rides: made,
            ..
        } in pending.into_iter().chain(created)
        {
            self.admit_new_mob_with_synced(lp, base, cold, mob, &synced);
            made_rides.extend(made.into_iter().map(|ride| relink_ride(&links, ride)));
        }
        self.seat_spawn_rides(lp, &rides, &links);
        self.seat_pending_rides(lp, &made_rides);
        ids
    }
    /// Refill `out` with every player in the level in place.
    pub(in crate::game::server_side) fn fill_level_players(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        out: &mut Vec<LevelPlayer>,
    ) {
        out.clear();
        out.extend(self.level_players_iter(lp));
    }
    /// Borrow a reusable player list for the level in place, restoring it on exit or unwind.
    pub(in crate::game::server_side) fn with_level_players<R>(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        f: impl FnOnce(&mut Vec<LevelPlayer>) -> R,
    ) -> R {
        let mut players = self.server.level_players_scratch.take();
        self.fill_level_players(lp, &mut players);
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut players)));
        players.clear();
        self.server.level_players_scratch.set(players);
        match out {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    /// Every player in the level in place, one at a time: the local player, then the LAN guests or server players in it.
    pub fn level_players_iter<'b>(
        &'b self,
        lp: &'b crate::game::server_side::ServerTurn,
    ) -> impl Iterator<Item = LevelPlayer> + 'b {
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        self.local_level_player(lp)
            .into_iter()
            .chain(self.level_guests(lp).filter_map(move |g| {
                let g = sunrise_sim::lan::GuestRead::of(g, &players)?;
                let [x, y, z] = g.position();
                Some(LevelPlayer {
                    uuid: g.uuid,
                    position: Vec3::new(x, y, z),
                    bounds: g.bounds(),
                    alive: !g.body.death.dead,
                    creative: g.creative(),
                    spectator: g.spectator(),
                })
            }))
    }
    fn local_level_player(&self, lp: &crate::game::server_side::ServerTurn) -> Option<LevelPlayer> {
        if !self.local_player_in_level(lp) || self.server.players.actor_fake() {
            return None;
        }
        let p = lp.common.pl.player.as_ref()?;
        let w = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        let spectator = self.common.spectator(&lp.common);
        Some(LevelPlayer {
            uuid: sunrise_sim::lan::playerdata::ints_uuid(self.acting_uuid(lp)),
            position: p.position,
            bounds,
            alive: !p.health.dead_or_dying(),
            creative: lp.common.pl.creative || spectator,
            spectator,
        })
    }
    /// The UUIDs of the players in level `dimension`, for a query that only
    /// names them: no `PlayerView`, so nothing is allocated per player. For the
    /// level in place they are `level_players_iter`'s, in its order; a parked level
    /// has only its guests.
    pub(in crate::game::server_side) fn level_player_uuids<'s>(
        &'s self,
        lp: &'s crate::game::server_side::ServerTurn,
        dimension: &'s str,
    ) -> impl Iterator<Item = u128> + 's {
        let local = (dimension == lp.common.lv.dim().id() && self.local_player_in_level(lp))
            .then(|| sunrise_sim::lan::playerdata::ints_uuid(self.acting_uuid(lp)));
        local
            .into_iter()
            .chain(self.guests_placed_in(lp, dimension).map(|g| g.uuid))
    }
    fn local_player_in_level(&self, lp: &crate::game::server_side::ServerTurn) -> bool {
        lp.common.pl.player.is_some()
            && !self.server.players.actor_fake()
            && self
                .server
                .players
                .actor_conn()
                .is_none_or(|conn| self.command_guest(conn).is_some_and(|g| g.placed))
    }
    /// The guests in the level in place, past the acting one: `player_view`
    /// already reads that guest's live body, and its record lags behind it.
    fn level_guests<'b>(
        &'b self,
        lp: &'b crate::game::server_side::ServerTurn,
    ) -> impl Iterator<Item = &'b sunrise_sim::lan::guest::Guest> + 'b {
        self.guests_placed_in(lp, lp.common.lv.dim().id())
    }
    /// The guests placed in level `dimension`, past the acting one.
    fn guests_placed_in<'s>(
        &'s self,
        _lp: &'s crate::game::server_side::ServerTurn,
        dimension: &'s str,
    ) -> impl Iterator<Item = &'s sunrise_sim::lan::guest::Guest> + 's {
        self.server.lan.iter().flat_map(move |h| {
            h.hub.guests.iter().filter(move |g| {
                g.placed_in(dimension) && self.server.players.actor_conn() != Some(g.conn)
            })
        })
    }
    /// `Level.hasNearbyAlivePlayer` before a level is built for the spawn
    /// code: what a spawner asks first, every tick.
    pub fn alive_player_near(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        x: f64,
        y: f64,
        z: f64,
        range: f64,
    ) -> bool {
        if self
            .local_level_player(lp)
            .is_some_and(|p| p.alive_near(x, y, z, range))
        {
            return true;
        }
        let players = crate::game::server_side::players::ServerPlayersRef::new(
            &self.server.players,
            &lp.common.pl,
            &lp.pl,
        );
        self.level_guests(lp).any(|g| {
            let Some(g) = sunrise_sim::lan::GuestRead::of(g, &players) else {
                return false;
            };
            let [px, py, pz] = g.position();
            !g.body.death.dead
                && !g.spectator()
                && (range < 0.0
                    || (px - x).powi(2) + (py - y).powi(2) + (pz - z).powi(2) < range * range)
        })
    }
    /// `ChunkMap.collectSpawningChunks`: the natural spawn chunk tracker's
    /// chunks (within 8 chunks of a player, `getSpawnCandidateChunks`) that
    /// are ticking and within 128 blocks of a non-spectator, or held by a mod
    /// ticket that forces natural spawning (NeoForge's
    /// `shouldForceNaturalSpawning`). Also returns how many chunks the tracker
    /// holds (`getNaturalSpawnChunkCount`).
    pub fn spawning_chunks(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        players: &[LevelPlayer],
        scratch: &mut SpawnScratch,
    ) -> i32 {
        let level = &mut *lp.lv;
        let world = &lp.common.lv.world;
        let tickets = &mut level.chunk_ticking.tickets;
        let spawnable = tickets.natural_spawn_chunk_count() as i32;
        let levels = tickets.levels();
        let mod_tickets = level.streaming.mod_tickets();
        scratch.collect(
            tickets.spawn_candidates().map(|c| (c.x, c.z)),
            players,
            |chunk| mod_tickets.forces_natural_spawning(chunk),
            |(cx, cz)| levels.loaded_ticking(cx, cz) && super::ticking_chunk(world, cx, cz),
        );
        spawnable
    }
    /// `NaturalSpawner.createState` for a pass over the level in place, under
    /// its spawn limits (`SpawnPolicy`).
    pub fn natural_spawn_state(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: &GameLevel<'_, '_>,
        spawnable: i32,
        players: Vec<SpawnPlayer>,
        buffers: SpawnBuffers,
        counted: &[Counted],
    ) -> SpawnState {
        SpawnState::new_in(level, spawnable, players, buffers, counted, |cx, cz| {
            lp.common.lv.world.chunks.contains_key(&(cx, cz))
        })
        .with_limits(self.spawn_policy(lp.common.lv.dim().key()).limits)
    }
    /// [`Self::natural_spawn_state`] from the level's spawn-cap index instead of a census.
    #[cfg(debug_assertions)]
    pub fn natural_spawn_state_indexed(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: &GameLevel<'_, '_>,
        spawnable: i32,
        players: Vec<SpawnPlayer>,
        buffers: SpawnBuffers,
        index: &CapIndex,
    ) -> SpawnState {
        SpawnState::from_cap_index_in(level, spawnable, players, buffers, index)
            .with_limits(self.spawn_policy(lp.common.lv.dim().key()).limits)
    }
    /// Replaces `index`'s records with the level's live mobs in `iter_live_bases` order, then loads or unloads their chunks.
    #[cfg(debug_assertions)]
    pub(in crate::game) fn rebuild_cap_index(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        index: &mut CapIndex,
        entity_types: &mut FxHashSet<Arc<str>>, // LOOKUP
        occupied: &mut Vec<(i32, i32)>,
    ) {
        let lv = &lp.common.lv;
        let rides = self.mob_rides(lp);
        occupied.clear();
        // ORDER: ServerLevel.getAllEntities, the store's live order.
        index.rebuild(
            lv.store
                .iter_live_bases()
                .enumerate()
                .filter_map(|(rank, (key, base))| {
                    let m = lv.bodies.mobs.get(key)?;
                    let synced = mob_synced_ref(&lv.store, key)?;
                    let record = cap_record(entity_types, rank as u64, base, m, synced, &rides);
                    if record.counted() {
                        occupied.push(record.chunk());
                    }
                    Some((key, record))
                }),
        );
        for &(cx, cz) in occupied.iter() {
            index.set_visible(cx, cz, can_spawn_entities_in_chunk(&lv.world, cx, cz));
        }
    }
    /// `createState`'s census of the level's live mobs, in `iter_live_bases` order.
    fn natural_census<'l>(&self, lp: &'l crate::game::server_side::ServerTurn) -> Vec<Counted<'l>> {
        let lv = &lp.common.lv;
        let rides = self.mob_rides(lp);
        // ORDER: ServerLevel.getAllEntities, the store's live order.
        lv.store
            .iter_live_bases()
            .filter_map(|(key, base)| {
                let m = lv.bodies.mobs.get(key)?;
                let synced = mob_synced_ref(&lv.store, key)?;
                let at = base.position();
                Some(Counted {
                    entity: &m.kind.id,
                    category: Category::from_name(&m.kind.category),
                    block: [
                        at.x.floor() as i32,
                        at.y.floor() as i32,
                        at.z.floor() as i32,
                    ],
                    is_mob: true,
                    persistent: m.persistent
                        || sunrise_sim::mobs::ai::requires_custom_persistence(
                            base.id.get(),
                            m,
                            synced,
                            &rides,
                        ),
                })
            })
            .collect()
    }
    /// The categories a pass over the level in place tries: none with the
    /// `spawn_mobs` rule off, else `getFilteredSpawningCategories` with the
    /// `spawn_monsters` rule, the persistent ones every 400 ticks, and the
    /// level's spawn flags (`SpawnPolicy`) taking away.
    pub fn natural_categories(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &SpawnState,
    ) -> Vec<Category> {
        let rules = &self.common.ui.rules;
        if !rules.bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS) {
            return Vec::new();
        }
        state.policy_categories(
            self.spawn_policy(lp.common.lv.dim().key()).flags,
            rules.bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MONSTERS),
            self.level_data.game_time % 400 == 0,
        )
    }
    /// The tick's spawning phases in `ServerLevel.tick`'s order: the raids
    /// tick first (`this.raids.tick`), then the chunk source's
    /// (`getChunkSource().tick`): natural spawning, then the custom spawners
    /// of `ServerChunkCache.tickChunks`. A wave that lands this tick therefore
    /// joins before that tick's spawns, with the lower entity ids. Nothing spawns once the
    /// entity ids are exhausted (`entity_ids_exhausted`).
    pub fn tick_spawners(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if self.entity_ids_exhausted() {
            return;
        }
        sunrise_level::spans::time("spawn_raids", || {
            crate::rng_count::in_consumer(crate::rng_count::Consumer::Raids, || self.tick_raids(lp))
        });
        // `ServerChunkCache.tickChunks` skips the entire chunk-spawning phase
        // (natural spawning and custom spawners) in debug worlds.
        if !self.server.world_debug {
            sunrise_level::spans::time("spawn_natural", || {
                crate::rng_count::in_consumer(crate::rng_count::Consumer::NaturalSpawning, || {
                    self.spawn_natural(lp)
                })
            });
            // ServerChunkCache.tickChunks: the custom spawners tick only with spawn_mobs.
            if self
                .common
                .ui
                .rules
                .bool_at(sunrise_game_data::gamerules::vanilla::SPAWN_MOBS)
            {
                sunrise_level::spans::time("spawn_custom", || {
                    crate::rng_count::in_consumer(
                        crate::rng_count::Consumer::CustomSpawners,
                        || self.tick_custom_spawners(lp),
                    )
                });
            }
        }
    }
    /// `ServerChunkCache.tickChunks`: the spawn state over the loaded mobs,
    /// the categories under their global caps (creatures every 400 ticks),
    /// then `tickSpawningChunk` in the shuffled spawning chunks of every
    /// player: inhabited time, then `spawnForChunk`.
    pub fn spawn_natural(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        // `tickChunks` does nothing in a Debug world.
        if self.server.world_debug {
            return;
        }
        let mut laps = sunrise_level::spans::laps();
        let mut players = self.server.level_players_scratch.take();
        self.fill_level_players(lp, &mut players);
        // Fake players (mods' bots) do not anchor natural spawning.
        if let Some(h) = self.server.lan.as_ref()
            && h.hub.guests.iter().any(|g| g.is_fake())
        {
            players.retain(|p| !h.hub.guests.iter().any(|g| g.is_fake() && g.uuid == p.uuid));
        }
        if players.is_empty() {
            self.server.level_players_scratch.set(players);
            return;
        }
        let mut scratch = std::mem::take(&mut lp.lv.spawn_scratch);
        let spawnable = self.spawning_chunks(lp, &players, &mut scratch);
        laps.lap("sn_candidates");
        for &key in &scratch.candidates {
            *lp.common.lv.world.inhabited.entry(key).or_insert(0) += 1;
        }
        laps.lap("sn_inhabited");
        scratch.pass.players.refresh(lp, self);
        scratch.pass.costed.clear();
        for kind in world_biomes!(self)
            .list
            .iter()
            .flat_map(|b| b.spawn_costs.keys())
        {
            if !scratch.pass.costed.contains(kind) {
                scratch.pass.costed.push(kind.clone());
            }
        }
        let (mut state, categories) = {
            let view = crate::game::server_side::ServerAtRef {
                g: &*self,
                lp: &*lp,
            };
            let level =
                view.natural_search_level(&scratch.pass.players, Some(&scratch.pass.costed));
            laps.lap("sn_level");
            // The level keeps no cap index yet: the census stays live and the index is checked against it.
            let counted = self.natural_census(lp);
            let spawn_players: Vec<SpawnPlayer> = players
                .iter()
                .map(|p| SpawnPlayer {
                    position: [p.position.x, p.position.y, p.position.z],
                    spectator: p.spectator,
                })
                .collect();
            laps.lap("sn_materialize");
            let buffers = std::mem::take(&mut scratch.spawn_buffers);
            #[cfg(debug_assertions)]
            let index_players = spawn_players.clone();
            let state =
                self.natural_spawn_state(lp, &level, spawnable, spawn_players, buffers, &counted);
            #[cfg(debug_assertions)]
            {
                scratch.cap_index_fallback = CapIndex::default();
                self.rebuild_cap_index(
                    lp,
                    &mut scratch.cap_index_fallback,
                    &mut scratch.entity_types,
                    &mut scratch.occupied,
                );
                let indexed = self.natural_spawn_state_indexed(
                    lp,
                    &level,
                    spawnable,
                    index_players,
                    SpawnBuffers::default(),
                    &scratch.cap_index_fallback,
                );
                assert!(
                    indexed.census_bits_eq(&state),
                    "the spawn cap index disagrees with the census of {}",
                    lp.common.lv.dim().id()
                );
            }
            laps.lap("sn_state");
            let categories = self.natural_categories(lp, &state);
            laps.lap("sn_categories");
            (state, categories)
        };
        players.clear();
        self.server.level_players_scratch.set(players);
        // ServerChunkCache.lastSpawnState, for the debug overlay.
        let last_state = state.counts();
        let dim = lp.common.lv.dim();
        spawn_selection::attempt_counters(false);
        let pass = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(id) = LevelId::loaded(lp, self, dim) else {
                return Err(format!("{} is not loaded", dim.id()));
            };
            let mut scope = LevelLoanScope::<RandomLoan>::open(self, lp, id)
                .map_err(|error| format!("{error:?}"))?;
            // Util.shuffle.
            let shuffled = scope.run(|_, _, loan| {
                for i in (1..scratch.candidates.len()).rev() {
                    let j = loan.random.next_int_bound(i as i32 + 1).unwrap_or(0) as usize;
                    scratch.candidates.swap(i, j);
                }
            });
            let ran = match shuffled {
                Ok(()) if !categories.is_empty() => Self::run_natural_spawn_pass(
                    &mut scope,
                    &categories,
                    scratch.candidates.drain(..),
                    &mut state,
                    &mut scratch.pass,
                ),
                other => other,
            };
            let settled = scope.finish();
            ran.and(settled).map_err(|fault| format!("{fault:?}"))
        }));
        sunrise_threads::work::clear_work();
        spawn_selection::attempt_counters(true);
        laps.lap("sn_attempts");
        lp.lv.spawn_counts = Some(last_state);
        scratch.candidates.clear();
        scratch.spawn_buffers = state.into_parts().1;
        lp.lv.spawn_scratch = scratch;
        match pass {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!(
                    "natural spawning in {} did not lend the level random cleanly: {error}",
                    dim.id()
                );
            }
            Err(payload) => std::panic::resume_unwind(payload),
        }
        laps.lap("sn_finalize");
    }

    /// Resume the same chunk/category search after each admission, borrowing a single view for
    /// all attempts that fail before insertion. A join can change the world's rows and blocks.
    fn run_natural_spawn_pass(
        scope: &mut LevelLoanScope<'_, 'a, RandomLoan>,
        categories: &[Category],
        mut chunks: impl Iterator<Item = (i32, i32)>,
        state: &mut SpawnState,
        scratch: &mut NaturalPassScratch,
    ) -> Result<(), LoanFault> {
        let mut chunk = (0, 0);
        let mut category_index = categories.len();
        let mut cluster: Option<SpawnCluster> = None;
        let mut provisional = 0;
        let may_edit_players = mod_api::__private::listened(mod_api::HookId::EntityJoinLevel)
            || mod_api::__private::listened(mod_api::HookId::EntityConstructing)
            || mod_api::__private::listened(mod_api::HookId::FinalizeSpawn)
            || mod_api::__private::listened(mod_api::HookId::MobSpawnPlacementCheck)
            || mod_api::__private::listened(mod_api::HookId::MobSpawnPositionCheck);
        let mut trace = |_: spawn_selection::Event<'_>| {};
        let _save_lease = SaveGateLease::enter();
        loop {
            let next = scope.run(|game, lp, loan| {
                let random = &mut loan.random;
                let view = crate::game::server_side::ServerAtRef {
                    g: &*game,
                    lp: &*lp,
                };
                let mut level = view.natural_search_level(&scratch.players, Some(&scratch.costed));
                level.provisional.set(provisional);
                if cluster.is_some() || category_index < categories.len() {
                    level.pin_chunk(chunk.0, chunk.1);
                }
                let next = loop {
                    if let Some(search) = cluster.as_mut() {
                        if let Some(candidate) =
                            search.next_candidate(&level, random, state, &mut trace)
                        {
                            if let Some(spawn) =
                                level.finalize_spawned(lp, &search.request(candidate), random)
                            {
                                provisional = level.provisional.get();
                                break Some((candidate, spawn));
                            }
                            continue;
                        }
                        cluster.take().unwrap().finish(state);
                    }
                    if let Some(&category) = categories.get(category_index) {
                        category_index += 1;
                        if state.can_spawn_local(category, chunk.0, chunk.1) {
                            let start = spawn_selection::spawn_start(&level, random, chunk);
                            if start[1] > level.min_y() {
                                cluster = SpawnCluster::new(&level, state, category, chunk, start);
                            }
                        }
                    } else {
                        level.unpin_chunk();
                        let Some(next) = chunks.find(|&(x, z)| level.can_spawn_in_chunk(x, z))
                        else {
                            break None;
                        };
                        chunk = next;
                        category_index = 0;
                        level.pin_chunk(chunk.0, chunk.1);
                        sunrise_threads::work::set_chunk(chunk.0, chunk.1);
                    }
                };
                let rides = level.rides.into_inner();
                next.map(|(candidate, spawn)| (candidate, spawn, rides))
            })?;
            let Some((candidate, spawn, rides)) = next else {
                return Ok(());
            };
            Self::complete_natural_spawn(
                scope,
                cluster.as_mut().unwrap(),
                candidate,
                spawn,
                &rides,
                &mut scratch.ids,
                state,
                &scratch.costed,
            )?;
            if may_edit_players {
                scope.run(|game, lp, _| scratch.players.refresh(lp, game))?;
            }
        }
    }

    /// Takes the armed natural candidate out of the level after a veto or transfer, keeping its body.
    pub(in crate::game) fn detach_natural_candidate(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: EntityId,
        key: EntityKey,
    ) -> bool {
        if !matches!(
            self.server.natural_admission.as_ref(),
            Some(NaturalAdmission::Placed { id: candidate, key: placed, .. })
                if *candidate == id && *placed == key
        ) {
            return false;
        }
        let Some(base) = lp.common.lv.store.base(key).copied() else {
            return false;
        };
        let raw_present = lp
            .common
            .lv
            .store
            .runtime(key)
            .is_some_and(|bits| bits.has_life(RuntimeBits::RAW_PRESENT));
        let raw = if raw_present {
            lp.common.lv.store.raw(key).cloned()
        } else {
            None
        };
        let Some(cold) = lp
            .common
            .lv
            .store
            .cold(key)
            .map(|cold| candidate_cold(cold, raw_present))
        else {
            return false;
        };
        let Some(mut synced) = lp
            .common
            .lv
            .store
            .cold(key)
            .zip(lp.common.lv.store.body(key))
            .and_then(|(cold, body)| MobSyncedWork::lend(&base, cold, body))
        else {
            return false;
        };
        let sync_bits = lp.common.lv.store.sync(key).unwrap_or(SyncBits::EMPTY);
        if !sync_bits.is_empty() {
            synced.request_sync(sync_bits);
        }
        let spawn_tags = self.tags_of(lp, Target::Mob(id.get()));
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .expect("installed level lifetime is open");
        let removed = lp
            .common
            .lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin)
            .remove(key, RemovalReason::Discarded);
        let Some(mut mob) = removed.and_then(|_| lp.common.lv.bodies.mobs.remove(key)) else {
            return false;
        };
        mob.extra.spawn_tags = spawn_tags;
        self.server.natural_admission =
            Some(NaturalAdmission::Detached(DetachedNaturalCandidate {
                base,
                cold,
                mob: Box::new(mob),
                synced,
                raw,
                level: lp.common.lv.dim(),
            }));
        true
    }

    /// `NaturalSpawner.spawnCategoryForPosition`'s admission, with the level random parked for its hooks.
    #[allow(clippy::too_many_arguments)]
    fn complete_natural_spawn(
        scope: &mut LevelLoanScope<'_, 'a, RandomLoan>,
        cluster: &mut SpawnCluster,
        candidate: spawn_selection::SpawnCandidate,
        spawn: NaturalSpawn,
        rides: &[(EntityId, EntityId)],
        ids: &mut FxHashMap<EntityId, EntityId>, // LOOKUP
        state: &mut SpawnState,
        costed: &[String],
    ) -> Result<(), LoanFault> {
        scope.park()?;
        scope.run_parked(|game, lp| {
            game.admit_natural_spawn(lp, cluster, candidate, spawn, rides, ids, state, costed);
        })?;
        scope.resume()
    }

    /// `NaturalSpawner`'s adds of one spawn in vanilla's order, each body its own `addFreshEntity` ([`Game::add_fresh`]): what finalizeSpawn added itself, then the primary and its riders (`addFreshEntityWithPassengers`), with ids in creation order; the primary's admission is left in `natural_admission`.
    pub(in crate::game) fn admit_natural_bodies(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        spawn: NaturalSpawn,
        rides: &[(EntityId, EntityId)],
        ids: &mut FxHashMap<EntityId, EntityId>, // LOOKUP
    ) -> EntityId {
        let NaturalSpawn {
            primary: mut mob,
            mut made,
            veto_admission,
        } = spawn;
        mob.mob.persistent = false;
        ids.clear();
        for base in std::iter::once(&mut mob.base).chain(made.iter_mut().map(|m| &mut m.body.base))
        {
            let id = EntityId::new(commit_next_entity_id(&mut self.server.next_entity))
                .expect("entity ids start at 1");
            ids.insert(base.id, id);
            base.id = id;
        }
        let primary_id = mob.base.id;
        let mut made_rides: Vec<PendingRide> = std::mem::take(&mut mob.rides)
            .into_iter()
            .map(|ride| relink_ride(&*ids, ride))
            .collect();
        let adds = MadeBody::add_order(mob, made);
        for (
            primary,
            NewMob {
                base,
                cold,
                mob,
                mut synced,
                ..
            },
        ) in adds
        {
            let body_id = base.id;
            let unseat = |rides: &mut Vec<PendingRide>| {
                rides.retain(|r| r.rider != body_id.get() && r.vehicle != body_id.get());
            };
            if primary && veto_admission {
                unseat(&mut made_rides);
                self.server.natural_admission =
                    Some(NaturalAdmission::Detached(DetachedNaturalCandidate {
                        base,
                        cold,
                        mob: Box::new(mob),
                        synced,
                        raw: None,
                        level: lp.common.lv.dim(),
                    }));
                continue;
            }
            let spare = primary.then(|| (base, candidate_cold(&cold, false)));
            let key = match self.spawn_natural_body(lp, base, cold, mob, &mut synced, None) {
                Ok(key) => key,
                Err((clash, refused)) => {
                    // PersistentEntitySectionManager.addEntityUuid: a body whose UUID the server already holds is not added, and the pass goes on.
                    if matches!(clash, ServerClash::Uuid(_)) {
                        log::warn!("UUID of added entity already exists: {}", body_id.get());
                    } else {
                        log::error!("natural spawn of {} clashed: {clash:?}", body_id.get());
                    }
                    if let Some((base, cold)) = spare {
                        self.server.natural_admission =
                            Some(NaturalAdmission::Detached(DetachedNaturalCandidate {
                                base,
                                cold,
                                mob: refused,
                                synced,
                                raw: None,
                                level: lp.common.lv.dim(),
                            }));
                    }
                    unseat(&mut made_rides);
                    continue;
                }
            };
            if primary {
                self.server.natural_admission = Some(NaturalAdmission::Placed {
                    level: lp.common.lv.dim(),
                    id: body_id,
                    key,
                });
            }
            for &(chicken, rider) in rides {
                if ids.get(&rider).copied().unwrap_or(rider) == body_id {
                    Self::mark_jockey_chicken(lp, chicken);
                    self.seat_spawn_rides(lp, &[(chicken, rider)], ids);
                }
            }
            self.seat_admitted_rides(lp, &mut made_rides);
            self.join_spawn_tags(lp, key);
            if !self.add_fresh(lp, key, body_id.get()) {
                unseat(&mut made_rides);
            }
            self.native_joins_flush(lp, false, 0);
        }
        self.seat_admitted_rides(lp, &mut made_rides);
        primary_id
    }

    /// `addFreshEntityWithPassengers`, the state callback, then the cluster limit for the real candidate.
    #[allow(clippy::too_many_arguments)]
    fn admit_natural_spawn(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cluster: &mut SpawnCluster,
        candidate: spawn_selection::SpawnCandidate,
        spawn: NaturalSpawn,
        rides: &[(EntityId, EntityId)],
        ids: &mut FxHashMap<EntityId, EntityId>, // LOOKUP
        state: &mut SpawnState,
        costed: &[String],
    ) {
        let saved = self.server.natural_admission.take();
        let admitted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let primary_id = self.admit_natural_bodies(lp, spawn, rides, ids);
            let outcome = self
                .server
                .natural_admission
                .take()
                .expect("primary was offered");
            let view = match &outcome {
                NaturalAdmission::Placed { level, id, key } if *level == lp.common.lv.dim() => {
                    natural_spawn_mob_in(&lp.common.lv, *id, *key).map(|v| (v, *id))
                }
                NaturalAdmission::Placed { level, id, key } => self
                    .server
                    .levels
                    .0
                    .home(*level)
                    .and_then(|owner| natural_spawn_mob_in(&owner.common, *id, *key))
                    .map(|v| (v, *id)),
                NaturalAdmission::Detached(candidate) => {
                    Some(((candidate.base(), candidate.mob()), candidate.id()))
                }
            };
            if let Some(((base, mob), mob_id)) = view {
                let at = base.position();
                let kind = mob.kind.id.clone();
                let vanilla = spawn_selection::max_cluster_size(mob.species());
                cluster.after_spawn(
                    |entity, block| self.spawn_cost_at(lp, Some(costed), entity, block),
                    state,
                    candidate,
                    [at.x, at.y, at.z].map(|x| x.floor() as i32),
                    &mut |_| {},
                );
                let mob_ref = mod_api::MobRef::new(mod_api::EntityRef::new(
                    self.lend_epoch(),
                    mob_id,
                    mod_api::Incarnation::ENTITY,
                ));
                let limit = self.spawn_cluster_size(lp, mob_ref, &kind, vanilla);
                cluster.check_limit(candidate, limit, true);
            } else {
                log::error!(
                    "natural spawn admission lost candidate {}",
                    primary_id.get()
                );
            }
        }));
        self.server.natural_admission = saved;
        if let Err(payload) = admitted {
            std::panic::resume_unwind(payload);
        }
    }

    /// Puts one natural body into the level's store and mob column, with no join hook yet.
    fn spawn_natural_body(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mut base: EntityBase,
        mut cold: ColdBase,
        mob: Mob,
        synced: &mut MobSyncedWork,
        raw: Option<sunrise_core::nbt::Tag>,
    ) -> Result<EntityKey, (ServerClash, Box<Mob>)> {
        let bounds = mob.bounds_at(base.position());
        let mut body = FamilyBody::for_entity(base.kind, true, false);
        synced.install(&mob, &mut base, &mut cold, &mut body);
        self.ensure_host_store_scope(lp);
        let pin = self
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .expect("installed level lifetime is open");
        let mut edit = lp
            .common
            .lv
            .store
            .edit_server_direct(self.server.levels.0.directory_mut(), pin);
        let spawned = edit.spawn_with_body(base, cold, bounds, body, true);
        match spawned {
            Ok(key) => {
                let sync_delta = synced.take_sync_requests();
                if !sync_delta.is_empty() {
                    edit.request_sync(key, sync_delta);
                }
                if let Some(tag) = raw {
                    edit.replace_raw(key, Some(tag));
                }
                drop(edit);
                lp.common.lv.bodies.mobs.insert(key, mob);
                Ok(key)
            }
            Err(clash) => Err((clash, Box::new(mob))),
        }
    }
    /// `NoiseBasedChunkGenerator.spawnOriginalMobs`: creature packs for a
    /// freshly generated chunk, from the biome at its corner column's top,
    /// with the chunk's decoration-seeded random, finalized with the
    /// region's random as generation adds them. The settings' own
    /// `disable_mob_generation` skips the pass, which is how the End's preset
    /// keeps its chunks empty (the dimension is also checked, as before, so a
    /// preset that fails to load cannot start filling the End).
    pub(in crate::game) fn spawn_generation_creatures(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cx: i32,
        cz: i32,
    ) {
        if !lp.common.lv.world.chunks.contains_key(&(cx, cz)) || lp.common.lv.dim() == Dim::End {
            return;
        }
        let Some(terrain) = lp.common.lv.end.locator() else {
            return;
        };
        // `FlatLevelSource.spawnOriginalMobs` is empty: a superflat world places no packs, and
        // neither does a mod's chunk generator, whose own `spawnOriginalMobs` the API has none of.
        if !terrain.noise_ground() {
            return;
        }
        // `NoiseGeneratorSettings.disableMobGeneration`: the shipped End preset
        // asks for no packs at generation, and so would any dimension using it.
        if terrain.disable_mob_generation() {
            return;
        }
        let mut region = terrain.region_random(cx, cz);
        let any = region.as_any();
        let added = if let Some(r) = any.downcast_mut::<LegacyRandom>() {
            self.generation_creatures(lp, cx, cz, &terrain, r)
        } else if let Some(r) = any.downcast_mut::<XoroshiroRandom>() {
            self.generation_creatures(lp, cx, cz, &terrain, r)
        } else {
            return;
        };
        for pack in added {
            self.install_generated_mobs(lp, pack);
        }
    }
    fn generation_creatures<Q: RandomSource + Clone + 'static>(
        &self,
        lp: &mut crate::game::server_side::ServerTurn,
        cx: i32,
        cz: i32,
        terrain: &VanillaTerrain,
        region: &mut Q,
    ) -> Vec<Vec<GeneratedMob>> {
        let mut random = WorldgenRandom::new(sunrise_level::random_source::create());
        random.set_decoration_seed(self.common.level.seed, cx * 16, cz * 16);
        let mut added = Vec::new();
        let mut group = None;
        let view = crate::game::server_side::ServerAtRef { g: self, lp: &*lp };
        view.with_natural_level(|level| {
            let source = [cx * 16, level.max_y(), cz * 16];
            let mut spawn = |l: &GameLevel, r: &SpawnRequest, region: &mut Q| {
                // Each pack starts without group data.
                if r.group_index == 0 {
                    group = None;
                }
                let [x, y, z] = r.position;
                let (bx, by, bz) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
                let biome = l
                    .zoomed_biome(lp, bx, by, bz)
                    .map_or("", |b| b.name.as_str());
                let Some(NewMob {
                    base,
                    cold,
                    mob,
                    synced,
                    ..
                }) = (match l.checked.take().map(|c| c.body) {
                    Some(CheckedBody::Identified(mob)) => Some(mob),
                    _ => l.identified_candidate(r.entity, r.position, r.yaw),
                })
                else {
                    return false;
                };
                match terrain.spawn_generated(
                    (base, cold, mob, synced),
                    biome,
                    region,
                    &mut group,
                    |base, cold, mob, synced, difficulty, group| {
                        l.game.finalize_spawn_with_difficulty(
                            lp,
                            base,
                            cold,
                            mob,
                            synced,
                            Reason::ChunkGeneration,
                            None,
                            difficulty,
                            group,
                        )
                    },
                ) {
                    Some(pack) => {
                        added.push(pack);
                        true
                    }
                    None => false,
                }
            };
            spawn_selection::spawn_mobs_for_chunk_generation(
                level,
                source,
                (cx, cz),
                &mut random,
                region,
                &mut spawn,
                &mut |_| {},
            );
        });
        added
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

use sunrise_gameplay_common::game::commands_common::CommandsCommonGameExt2 as _;

#[cfg(test)]
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    #[cfg(test)]
    /// Answers both spawn checks with one fixed result.
    struct ChecksMod(SpawnCheck);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ChecksMod {
        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
            *event.result = self.0;
        }
        fn mob_spawn_position_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            *event.result = self.0;
        }
    }
    type CartReads = (Option<String>, Option<[f64; 3]>);
    fn cart_reads(
        host: &dyn mod_api::Host,
        spawner: Option<mod_api::Spawner>,
    ) -> Option<CartReads> {
        let mod_api::Spawner::Minecart { entity } = spawner? else {
            return None;
        };
        Some((
            entity
                .kind(host)
                .and_then(|key| key.id(host))
                .map(|id| id.as_str().to_owned()),
            entity.position(host),
        ))
    }
    #[cfg(test)]
    type MobReads = (
        Result<mod_api::Identifier, mod_api::UnspawnedMobError>,
        Result<[f64; 3], mod_api::UnspawnedMobError>,
        Result<bool, mod_api::UnspawnedMobError>,
    );
    #[cfg(test)]
    type Log = std::sync::Arc<std::sync::Mutex<Vec<Heard>>>;
    #[cfg(test)]
    /// Gives every natural monster position one entry: the sulfur cube, whose spawn predicate
    /// has no conditions, in packs of four.
    struct SulfurCubesOnly;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SulfurCubesOnly {
        fn potential_spawns(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::PotentialSpawnsEvent<'_>,
        ) -> mod_api::Flow {
            if event.category == "monster" {
                *event.entries = vec![SpawnEntry {
                    entity: SULFUR_CUBE.into(),
                    weight: 1,
                    min: 4,
                    max: 4,
                    constant: true,
                }];
            }
            mod_api::Flow::Continue
        }
    }
    pub const SULFUR_CUBE: &str = "minecraft:sulfur_cube";
    #[cfg(test)]
    /// A spawned mob as the draw comparisons see it: id, kind, position, yaw, persistence and
    /// the next draw of its own random (seeded from its id).
    type Snap = (u32, String, [f64; 3], f32, bool, i32);
    #[cfg(test)]
    fn snap(base: &EntityBase, m: &Mob) -> Snap {
        let at = base.position();
        let mut random = m.random.clone();
        (
            base.id.get(),
            m.kind.id.clone(),
            [at.x, at.y, at.z],
            base.yaw,
            m.persistent,
            random.next_int(),
        )
    }
    fn mob_keys(lp: &crate::game::server_side::ServerTurn) -> Vec<EntityKey> {
        lp.common
            .lv
            .bodies
            .mobs
            .iter()
            .map(|(key, _)| key)
            .collect()
    }
    fn entity_key(lp: &crate::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
        lp.common
            .lv
            .store
            .by_id(EntityId::new(id)?)
            .and_then(|occupant| occupant.entity_key())
    }
    fn mob_resident(lp: &crate::game::server_side::ServerTurn, id: u32) -> bool {
        entity_key(lp, id).is_some_and(|key| lp.common.lv.bodies.mobs.contains(key))
    }
    /// The snaps of the mobs that joined after `before`, by id.
    fn added_snaps(lp: &crate::game::server_side::ServerTurn, before: &[EntityKey]) -> Vec<Snap> {
        let lv = &lp.common.lv;
        let mut added: Vec<Snap> = lv
            .bodies
            .mobs
            .iter()
            .filter(|(key, _)| !before.contains(key))
            .filter_map(|(key, mob)| Some(snap(lv.store.base(key)?, mob)))
            .collect();
        added.sort_by_key(|added| added.0);
        added
    }
    fn discard_mob(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
    ) {
        game.ensure_host_store_scope(lp);
        let pin = game
            .server
            .levels
            .0
            .pin_lifetime(lp.common.lv.store.lifetime())
            .expect("installed level lifetime is open");
        lp.common
            .lv
            .store
            .edit_server_direct(game.server.levels.0.directory_mut(), pin)
            .remove(key, RemovalReason::Discarded)
            .expect("the mob is resident");
        lp.common.lv.bodies.mobs.remove(key);
    }
    fn discard_added(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        before: &[EntityKey],
    ) {
        let added: Vec<EntityKey> = mob_keys(lp)
            .into_iter()
            .filter(|key| !before.contains(key))
            .collect();
        for key in added {
            discard_mob(game, lp, key);
        }
    }
    fn complete_spawn(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        cluster: &mut SpawnCluster,
        candidate: spawn_selection::SpawnCandidate,
        spawn: NaturalSpawn,
        state: &mut SpawnState,
    ) {
        let dim = lp.common.lv.dim();
        let id = LevelId::loaded(lp, game, dim).expect("the level is loaded");
        let mut scope =
            LevelLoanScope::<RandomLoan>::open(game, lp, id).expect("the level random lends");
        crate::game::ServerGame::complete_natural_spawn(
            &mut scope,
            cluster,
            candidate,
            spawn,
            &[],
            &mut FxHashMap::default(),
            state,
            &[],
        )
        .expect("the admission settles");
        scope.finish().expect("the level random settles");
        game.drain_transfers(lp);
    }
    /// Runs `go` with no mod (`None`), or with a position-check listener answering `answer`
    /// beside `extra` mods, and what that listener heard.
    fn with_checks<R>(
        answer: Option<SpawnCheck>,
        extra: impl Fn() -> Vec<mod_api::ModEntry>,
        go: impl FnOnce() -> R,
    ) -> (R, Vec<Heard>) {
        let log = Log::default();
        let mut mods = extra();
        if let Some(answer) = answer {
            mods.push(mod_api::ModEntry::new(
                "spawn-context",
                Box::new(ContextMod {
                    answer,
                    log: log.clone(),
                }),
            ));
        }
        let out = if mods.is_empty() {
            go()
        } else {
            mod_platform::testing::with_mods(mods.into(), go)
        };
        let heard = log.lock().unwrap().clone();
        (out, heard)
    }
    #[cfg(test)]
    /// Answers `finalize_spawn` the way a test asks.
    #[derive(Clone, Copy)]
    enum FinalizeAnswer {
        Pass,
        SkipFinalize,
        StopSpawn,
        StopAgeableSpawn,
        SkipAndStop,
    }
    #[cfg(test)]
    struct FinalizeMod(FinalizeAnswer);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for FinalizeMod {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            match self.0 {
                FinalizeAnswer::Pass => {}
                FinalizeAnswer::SkipFinalize => return mod_api::Flow::Cancel,
                FinalizeAnswer::StopSpawn => event.spawn_cancelled = true,
                FinalizeAnswer::StopAgeableSpawn => {
                    let mut group = mod_api::AgeableGroup::new(false, 0.0);
                    group.size = i32::MAX;
                    *event.group = Some(mod_api::SpawnGroup::Ageable(group));
                    event.spawn_cancelled = true;
                }
                FinalizeAnswer::SkipAndStop => {
                    event.spawn_cancelled = true;
                    return mod_api::Flow::Cancel;
                }
            }
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    /// Counts the `finalize_spawn` events it hears.
    struct CountFinalize(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for CountFinalize {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            _: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    /// Records the kind and reason of every `finalize_spawn` event.
    struct RecordFinalize(std::sync::Arc<std::sync::Mutex<Vec<(String, mod_api::SpawnReason)>>>);
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for RecordFinalize {
        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.kind.to_owned(), event.reason));
            mod_api::Flow::Continue
        }
    }
    #[cfg(test)]
    /// Answers every `mob_despawn` event with the value in its cell and counts them.
    struct Despawns(
        std::sync::Arc<std::sync::Mutex<mod_api::Despawn>>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    );
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Despawns {
        fn mob_despawn(&self, _: &dyn mod_api::Host, event: &mut mod_api::MobDespawnEvent<'_>) {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            *event.result = *self.0.lock().unwrap();
        }
    }
    #[cfg(test)]
    /// Answers the group size limit of a type, reading the mob it is lent.
    struct ZombieClusters;
    #[cfg(test)]
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for ZombieClusters {
        fn spawn_cluster_size(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::SpawnClusterSizeEvent,
        ) {
            assert!(
                event.mob.entity().kind(host).is_some(),
                "the mob is resident"
            );
            event.size = event.vanilla * 2;
        }
    }
    #[cfg(test)]
    /// A second part on the same type: asked only when the first does not answer.
    struct LaterClusters;
    #[cfg(test)]
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for LaterClusters {
        fn spawn_cluster_size(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::SpawnClusterSizeEvent,
        ) {
            event.size += 1;
        }
    }
    #[cfg(test)]
    /// A part that leaves the size alone.
    struct SilentClusters;
    #[cfg(test)]
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for SilentClusters {}
    const JOINED_POSITION: [f64; 3] = [42.5, 65.0, 42.5];
    const SPAWN_CLUSTER_CASE: &str = "SUNRISE_SPAWN_CLUSTER_CHILD";
    static JOINED_CANDIDATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    static CLUSTER_QUERIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct JoinedClusters;
    #[mod_api::sunrise_part]
    impl mod_api::EntityPart for JoinedClusters {
        fn spawn_cluster_size(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::SpawnClusterSizeEvent,
        ) {
            let id = JOINED_CANDIDATE.load(std::sync::atomic::Ordering::Relaxed);
            if std::env::var(SPAWN_CLUSTER_CASE).as_deref() == Ok("valid") {
                assert_eq!(event.mob.entity().id().get(), id);
                assert_eq!(event.mob.entity().position(host), Some(JOINED_POSITION));
                let tags = event.mob.entity().tags(host).unwrap();
                assert!(tags.contains("after-admission"));
                assert_eq!(tags.iter_utf16().count(), 1);
            }
            CLUSTER_QUERIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            event.size = 1;
        }
    }
    #[cfg(test)]
    struct ClusterMod;
    #[cfg(test)]
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ClusterMod {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.entity_part("minecraft:zombie", ZombieClusters);
            r.entity_part("minecraft:zombie", LaterClusters);
            r.entity_part("minecraft:skeleton", SilentClusters);
            r.entity_part(SULFUR_CUBE, JoinedClusters);
        }
        fn entity_join_level(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            if event.kind != SULFUR_CUBE || event.dimension != "minecraft:overworld" {
                return mod_api::Flow::Continue;
            }
            let id = event.subject.id().get();
            let entity = host.entity(id).unwrap();
            assert!(entity.add_tag(host, "after-admission"));
            JOINED_CANDIDATE.store(id, std::sync::atomic::Ordering::Relaxed);
            match std::env::var(SPAWN_CLUSTER_CASE).unwrap().as_str() {
                "unwind" => {} // The engine checkpoint fires after this callback returns.
                "move" => {
                    assert!(entity.teleport_to_level(
                        host,
                        "minecraft:the_nether",
                        JOINED_POSITION,
                        None
                    ));
                }
                case => {
                    assert!(entity.teleport_to(host, JOINED_POSITION, None));
                    if case == "reject" {
                        return mod_api::Flow::Cancel;
                    }
                }
            }
            mod_api::Flow::Continue
        }
    }

    use super::*;
    use sunrise_core::nbt::{Compound, Tag};
    use sunrise_gameplay_common::game::SideGame as _;

    fn player(x: f64, y: f64, z: f64, spectator: bool) -> LevelPlayer {
        LevelPlayer {
            uuid: 0,
            position: Vec3::new(x, y, z),
            bounds: Aabb::new(Vec3::new(x, y, z), Vec3::new(x, y, z)),
            alive: true,
            creative: false,
            spectator,
        }
    }

    /// A chunk in a player's spawning area but past 128 blocks is a spawning
    /// chunk only while a ticket forces it; a chunk outside the area never is.
    #[test]
    fn a_forcing_ticket_makes_a_far_chunk_in_the_area_a_spawning_chunk() {
        let players = [player(8.0, 64.0, 8.0, false)];
        let mut scratch = SpawnScratch::default();
        let corner = (8, 8);
        let count = collect_squares(&mut scratch, &players, |_| false, |_| true);
        assert_eq!(count, 289);
        assert!(
            !scratch.candidates.contains(&corner),
            "no player within 128 blocks"
        );
        assert!(scratch.candidates.contains(&(1, 1)));
        collect_squares(
            &mut scratch,
            &players,
            |c| c == corner || c == (30, 30),
            |_| true,
        );
        assert!(scratch.candidates.contains(&corner));
        assert!(
            !scratch.candidates.contains(&(-8, -8)),
            "only the held chunk"
        );
        assert!(!scratch.candidates.contains(&(30, 30)), "outside the area");
    }

    /// The candidates as the uncached port collected them every tick: each
    /// player's square in dx/dz order into one ordered set, close to any
    /// player that holds the chunk. Returns the whole set too.
    fn uncached_candidates(players: &[LevelPlayer]) -> (Vec<(i32, i32)>, Vec<(i32, i32)>) {
        let mut order = Vec::new();
        let mut close = Vec::new();
        let mut seen = FxHashMap::default();
        for p in players {
            let pcx = (p.position.x.floor() as i32).div_euclid(16);
            let pcz = (p.position.z.floor() as i32).div_euclid(16);
            for dx in -8..=8 {
                for dz in -8..=8 {
                    let key = (pcx + dx, pcz + dz);
                    let i = *seen.entry(key).or_insert_with(|| {
                        order.push(key);
                        close.push(false);
                        order.len() - 1
                    });
                    close[i] |= close_enough_for_spawning(p, key);
                }
            }
        }
        let kept = order.iter().zip(&close).filter(|c| *c.1).map(|c| *c.0);
        let kept = kept.collect();
        (order, kept)
    }

    /// Feeds `collect` the players' squares as the tracker lists them; returns how many chunks that was.
    fn collect_squares(
        scratch: &mut SpawnScratch,
        players: &[LevelPlayer],
        forced: impl FnMut((i32, i32)) -> bool,
        keep: impl FnMut((i32, i32)) -> bool,
    ) -> usize {
        let squares = uncached_candidates(players).0;
        scratch.collect(squares.iter().copied(), players, forced, keep);
        squares.len()
    }

    #[test]
    fn spawn_candidates_keep_order_and_live_proximity_across_cache_hits() {
        let mut players = vec![
            player(0.0, 64.0, 0.0, false),
            player(16.0, 64.0, 0.0, false),
        ];
        let mut scratch = SpawnScratch::default();
        // Two adjacent 17x17 squares: the first square, then the new east edge.
        assert_eq!(
            collect_squares(&mut scratch, &players, |_| false, |_| true),
            306
        );
        assert!(scratch.candidates.contains(&(-8, 0)));
        // Spawning consumes the working list; the next pass must not care.
        scratch.candidates.reverse();
        scratch.candidates.truncate(3);
        // Moving inside its chunk takes player 0 out of range of the west edge.
        players[0].position.x = 15.5;
        assert_eq!(
            collect_squares(&mut scratch, &players, |_| false, |_| true),
            306
        );
        assert!(!scratch.candidates.contains(&(-8, 0)));
        assert_eq!(scratch.candidates, uncached_candidates(&players).1);
        // Nothing is close to spectators, though the squares still count.
        for p in &mut players {
            p.spectator = true;
        }
        assert_eq!(
            collect_squares(&mut scratch, &players, |_| false, |_| true),
            306
        );
        assert!(scratch.candidates.is_empty());
        for p in &mut players {
            p.spectator = false;
        }
        // Player 1 near its chunk's east side reaches the middle of chunk 9.
        players[1].position.x = 31.9;
        assert_eq!(
            collect_squares(&mut scratch, &players, |_| false, |_| true),
            306
        );
        assert!(scratch.candidates.contains(&(9, 0)));
        assert_eq!(scratch.candidates, uncached_candidates(&players).1);
        // `keep` filters without reordering.
        collect_squares(&mut scratch, &players, |_| false, |(x, z)| x == z);
        let diagonal: Vec<_> = uncached_candidates(&players)
            .1
            .into_iter()
            .filter(|&(x, z)| x == z)
            .collect();
        assert!(diagonal.len() > 1);
        assert_eq!(scratch.candidates, diagonal);
    }

    /// Players walking, crossing borders, meeting, splitting, joining, leaving
    /// and swapping order: every pass matches the uncached collection.
    #[test]
    #[ignore = "daily"]
    fn spawn_candidates_match_the_uncached_union_while_players_move() {
        let mut seed = 0x5DEECE66Du64;
        let mut next = move |bound: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % bound
        };
        let mut players: Vec<LevelPlayer> = [0.0, 40.0, 300.0, 1200.0, -500.0]
            .iter()
            .map(|&x| player(x, 64.0, x / 2.0, false))
            .collect();
        let mut scratch = SpawnScratch::default();
        for step in 0..3000 {
            match next(40) {
                0 if players.len() < 8 => {
                    let x = next(1200) as f64 - 600.0;
                    let at = next(players.len() as u64 + 1) as usize;
                    players.insert(at, player(x, 64.0, -x, false));
                }
                1 if players.len() > 1 => {
                    players.remove(next(players.len() as u64) as usize);
                }
                2 if players.len() > 1 => {
                    let i = next(players.len() as u64 - 1) as usize;
                    players.swap(i, i + 1);
                }
                3 => {
                    let i = next(players.len() as u64) as usize;
                    players[i].spectator = !players[i].spectator;
                }
                4 => {
                    // Teleport onto another player: identical squares.
                    let (i, j) = (next(players.len() as u64), next(players.len() as u64));
                    players[i as usize].position = players[j as usize].position;
                }
                _ => {
                    for p in &mut players {
                        p.position.x += next(13) as f64 - 6.0 + 0.37;
                        p.position.z += next(13) as f64 - 6.0 - 0.21;
                    }
                }
            }
            let expected = uncached_candidates(&players).1;
            collect_squares(&mut scratch, &players, |_| false, |_| true);
            assert_eq!(scratch.candidates, expected, "step {step}");
        }
    }

    /// The grid finds the same player a look at every one finds, the first of
    /// two at the same distance included, and never a spectator.
    #[test]
    fn nearest_players_find_what_a_scan_finds() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |m: f64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 1_000_000) as f64 / 1_000_000.0 * 2.0 * m - m
        };
        let mut players: Vec<LevelPlayer> = (0..150)
            .map(|i| player(next(3_000.0), 64.0 + next(60.0), next(3_000.0), i % 11 == 0))
            .collect();
        // Two at the same distance from the origin, the second one first in no cell order.
        players.push(player(300.0, 64.0, 0.0, false));
        players.push(player(-300.0, 64.0, 0.0, false));
        players.push(player(0.0, 64.0, 300.0, false));
        let grid = NearestPlayers::new(&players);
        let index = |p: Option<&LevelPlayer>| p.map(|p| std::ptr::from_ref(p) as usize);
        let mut probes: Vec<(f64, f64, f64)> = (0..400)
            .map(|_| (next(3_000.0), next(100.0), next(3_000.0)))
            .collect();
        probes.extend([(0.0, 64.0, 0.0), (1.0e12, 0.0, 0.0), (f64::NAN, 0.0, 0.0)]);
        for (x, y, z) in probes {
            assert_eq!(
                index(grid.nearest(x, y, z)),
                index(nearest_player(&players, x, y, z)),
                "({x}, {y}, {z})"
            );
        }
        players.push(player(NearestPlayers::FAR * 2.0, 64.0, 0.0, false));
        let grid = NearestPlayers::new(&players);
        assert!(grid.scan);
        for x in [0.0, NearestPlayers::FAR * 2.0] {
            assert_eq!(
                index(grid.nearest(x, 64.0, 0.0)),
                index(nearest_player(&players, x, 64.0, 0.0))
            );
        }
        let spectators: Vec<LevelPlayer> = (0..20)
            .map(|i| player(f64::from(i) * 100.0, 0.0, 0.0, true))
            .collect();
        assert!(
            NearestPlayers::new(&spectators)
                .nearest(0.0, 0.0, 0.0)
                .is_none()
        );
    }

    /// The placement check runs after vanilla's predicate (`default_result` is its answer), so
    /// its draws are vanilla's whatever a mod answers. The position check replaces vanilla's two
    /// checks: no listener and `Default` draw exactly as vanilla, `Succeed` and `Fail` draw nothing.
    #[test]
    #[ignore = "daily"]
    fn spawn_checks_pin_the_random_draws_of_both_halves() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let at = game.at_ref(lp);
                at.with_natural_level(|level| {
                    let placement = |random: &mut LevelRandom| {
                        let ok = sunrise_sim::mobs::spawn_rules::check_spawn_rules(
                            level.mob_type("minecraft:sulfur_cube").unwrap().into(),
                            level,
                            Reason::Natural,
                            random,
                            [8, 64, 8],
                        );
                        (ok, random.next_int())
                    };
                    let position = |random: &mut LevelRandom| {
                        let ok = spawn_selection::position_ok(
                            level,
                            "minecraft:sulfur_cube",
                            Reason::Natural,
                            [8.5, 64.0, 8.5],
                            spawn_selection::Pending {
                                yaw: 0.0,
                                configured: None,
                            },
                            || {
                                random.next_int();
                                false
                            },
                        );
                        (ok, random.next_int())
                    };
                    let run = |answer: Option<SpawnCheck>| {
                        let go = || {
                            (
                                placement(&mut LevelRandom::for_level(LegacyRandom::new(11))),
                                position(&mut LevelRandom::for_level(LegacyRandom::new(11))),
                            )
                        };
                        match answer {
                            None => go(),
                            Some(a) => mod_platform::testing::with_mods(
                                vec![mod_api::ModEntry::new(
                                    "spawn-checks",
                                    Box::new(ChecksMod(a)),
                                )]
                                .into(),
                                go,
                            ),
                        }
                    };
                    let mut seed = LegacyRandom::new(11);
                    let first = seed.next_int();
                    let second = seed.next_int();
                    let none = run(None);
                    assert!(none.0.0, "the sulfur cube's predicate has no conditions");
                    assert_eq!(none.1, (false, second), "vanilla's closure drew once");
                    assert_eq!(run(Some(SpawnCheck::Default)), none);
                    let succeed = run(Some(SpawnCheck::Succeed));
                    assert_eq!(
                        succeed.0,
                        (true, none.0.1),
                        "placement draws stay vanilla's"
                    );
                    assert_eq!(
                        succeed.1,
                        (true, first),
                        "Succeed skips the checks and their draws"
                    );
                    let fail = run(Some(SpawnCheck::Fail));
                    assert_eq!(fail.0, (false, none.0.1));
                    assert_eq!(fail.1, (false, first));
                });
            });
        });
    }

    /// `check_spawn_rules_with_light` (#6042): the rule reads the light it is given, the
    /// level's random stays where it was, a non-mob type passes as `SpawnPlacements` passes a
    /// type with no entry, and `mob_spawn_placement_check` still answers after it, whatever
    /// light was asked.
    #[test]
    #[ignore = "daily"]
    fn a_light_override_runs_the_rule_then_the_placement_hook() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                lp.common.lv.world.chunks.insert(
                    (0, 0),
                    std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
                );
                let dirt = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:dirt")
                    .unwrap();
                lp.common.lv.world.set(8, 63, 8, dirt).unwrap();
                game.level_data.health_rules.difficulty = sunrise_world::food::Difficulty::Normal;
                let draws = |lp: &crate::game::server_side::ServerTurn| {
                    let mut copy = lp.common.lv.world.random.get().clone();
                    (copy.next_long(), copy.next_long())
                };
                let before = draws(lp);
                let ask = |game: &crate::game::ServerGame<'_>,
                           lp: &crate::game::server_side::ServerTurn,
                           light: i32| {
                    game.check_spawn_rules_with_light(
                        lp,
                        "minecraft:zombie",
                        Reason::Natural,
                        [8, 64, 8],
                        &[Some(light)],
                    )
                };
                assert_eq!(ask(game, lp, 0), Some(true), "a zombie spawns in the dark");
                assert_eq!(ask(game, lp, 15), Some(false), "and not in full light");
                assert_eq!(draws(lp), before, "the level random is not moved");
                assert_eq!(
                    game.check_spawn_rules_with_light(
                        lp,
                        "minecraft:no_such_mob",
                        Reason::Natural,
                        [8, 64, 8],
                        &[None]
                    ),
                    None
                );
                assert!(
                    game.at_ref(lp)
                        .with_natural_level(|level| level.mob_type("minecraft:arrow").is_none())
                );
                assert_eq!(
                    game.check_spawn_rules_with_light(
                        lp,
                        "minecraft:arrow",
                        Reason::Natural,
                        [8, 64, 8],
                        &[Some(15)]
                    ),
                    Some(true),
                    "a type with no placement entry passes"
                );
                assert_eq!(
                    game.check_spawn_rules_with_light(
                        lp,
                        "minecraft:zombie",
                        Reason::Natural,
                        [8, 64, 8],
                        &[Some(15), Some(0)]
                    ),
                    Some(true),
                    "one level built, tried at each light in turn"
                );
                let with = |game: &crate::game::ServerGame<'_>,
                            lp: &crate::game::server_side::ServerTurn,
                            answer: SpawnCheck,
                            light: i32| {
                    mod_platform::testing::with_mods(
                        vec![mod_api::ModEntry::new(
                            "spawn-checks",
                            Box::new(ChecksMod(answer)),
                        )]
                        .into(),
                        || ask(game, lp, light),
                    )
                };
                assert_eq!(with(game, lp, SpawnCheck::Fail, 0), Some(false));
                assert_eq!(with(game, lp, SpawnCheck::Succeed, 15), Some(true));
                assert_eq!(with(game, lp, SpawnCheck::Default, 15), Some(false));
                assert_eq!(
                    mod_platform::testing::with_mods(
                        vec![mod_api::ModEntry::new(
                            "spawn-checks",
                            Box::new(ChecksMod(SpawnCheck::Fail)),
                        )]
                        .into(),
                        || game.check_spawn_rules_with_light(
                            lp,
                            "minecraft:arrow",
                            Reason::Natural,
                            [8, 64, 8],
                            &[None]
                        ),
                    ),
                    Some(false),
                    "the hook answers for a non-mob too"
                );
            });
        });
    }

    /// What a spawn-check listener heard: the hook, the kind, the level and the spawner, and on
    /// the position check what the lent mob read (kind, position, whether its head slot is
    /// empty).
    #[derive(Clone, Debug, PartialEq)]
    struct Heard {
        hook: &'static str,
        kind: String,
        level: mod_api::LevelRef,
        spawner: Option<mod_api::Spawner>,
        cart: Option<CartReads>,
        mob: Option<MobReads>,
    }

    /// Records both spawn checks and answers the position check with `answer`, reading the lent
    /// mob and changing nothing else.
    struct ContextMod {
        answer: SpawnCheck,
        log: Log,
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ContextMod {
        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
            self.log.lock().unwrap().push(Heard {
                hook: "placement",
                kind: event.kind.to_owned(),
                level: event.level,
                spawner: None,
                cart: None,
                mob: None,
            });
        }
        fn mob_spawn_position_check(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            let mob = event.mob;
            let reads = (
                mob.kind(),
                mob.position(),
                mob.equipment(mod_api::EquipmentSlot::Head)
                    .map(|e| e.is_none()),
            );
            self.log.lock().unwrap().push(Heard {
                hook: "position",
                kind: event.kind.to_owned(),
                level: event.level,
                spawner: event.spawner,
                cart: cart_reads(host, event.spawner),
                mob: Some(reads),
            });
            *event.result = self.answer;
        }
        fn finalize_spawn(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            let level = host.level(event.dimension).unwrap();
            let reads = (
                event.mob.kind(),
                event.mob.position(),
                event
                    .mob
                    .equipment(mod_api::EquipmentSlot::Head)
                    .map(|e| e.is_none()),
            );
            self.log.lock().unwrap().push(Heard {
                hook: "finalize",
                kind: event.kind.to_owned(),
                level,
                spawner: event.spawner,
                cart: cart_reads(host, event.spawner),
                mob: Some(reads),
            });
            mod_api::Flow::Continue
        }
    }

    /// A survival player standing at `at`, and empty lit chunks around the origin.
    fn spawn_check_world(
        game: &mut crate::game::ServerGame<'_>,
        lp: &mut crate::game::server_side::ServerTurn,
        at: Vec3,
    ) {
        use std::sync::Arc;
        use sunrise_level::chunk::Chunk;
        game.hold_console_body(
            lp,
            Box::new(sunrise_sim::motion::PlayerMotion::new(game.motion, at)),
        );
        for cx in -2..=4 {
            for cz in -2..=4 {
                let mut chunk = Chunk::empty(cx, cz);
                chunk.lit = true;
                lp.common.lv.world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
    }
    fn level_of(
        game: &crate::game::ServerGame<'_>,
        lp: &crate::game::server_side::ServerTurn,
    ) -> mod_api::LevelRef {
        game.level(lp, lp.common.lv.dim().id()).unwrap()
    }

    /// Natural spawning (`spawnCategoryForPosition`): a listener hears both checks with the
    /// level and no spawner, and reads the pending mob; answering `Default` it leaves every draw,
    /// id and spawned mob as with no listener, so the mob it read is the one that spawned, not
    /// created twice. A `Fail` drops each mob: none is added and no provisional id is used.
    #[test]
    #[ignore = "daily"]
    fn natural_spawn_checks_lend_the_mob_and_keep_the_draws() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_level::random_source::set_thread_uniquifier;
        if run_fresh_cases(
            &format!(
                "{}::natural_spawn_checks_lend_the_mob_and_keep_the_draws",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_TEST_SEEDS",
            &["1"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 64.0, 0.5));
                let stone = game.pack.assets.registry.default_state("minecraft:stone");
                for x in 32..48 {
                    for z in 32..48 {
                        lp.common.lv.world.set(x, 63, z, stone.unwrap()).unwrap();
                    }
                }
                let level = level_of(game, lp);
                let attempt =
                    |game: &mut crate::game::ServerGame<'_>,
                     lp: &mut crate::game::server_side::ServerTurn| {
                        set_thread_uniquifier(12345).unwrap();
                        let mut random = LevelRandom::for_level(LegacyRandom::new(42));
                        let at = game.at_ref(lp);
                        let (pending, used) = at.with_natural_level(|natural| {
                            let players = natural
                                .search
                                .players
                                .iter()
                                .map(|p| SpawnPlayer {
                                    position: [p.position.x, p.position.y, p.position.z],
                                    spectator: p.spectator,
                                })
                                .collect();
                            let mut state =
                                SpawnState::new(natural, 289, players, &[], |_, _| true);
                            let mut pending = Vec::new();
                            let mut spawn =
                                |l: &GameLevel, r: &SpawnRequest, rng: &mut LevelRandom| {
                                    let mob = l.finalize_spawned(&*lp, r, rng)?.primary;
                                    l.record_pending(&mob);
                                    pending.push(mob);
                                    Some(spawn_selection::Spawned { school: true })
                                };
                            spawn_selection::spawn_category_for_position(
                                natural,
                                &mut random,
                                &mut state,
                                Category::Monster,
                                (2, 2),
                                [40, 64, 40],
                                &mut spawn,
                                &mut |_, _, vanilla| vanilla,
                                &mut |_| {},
                            );
                            assert!(natural.checked.borrow().is_none(), "no created mob is left");
                            let used = natural.provisional.get();
                            (pending, used)
                        });
                        (
                            pending
                                .iter()
                                .map(|m| snap(&m.base, &m.mob))
                                .collect::<Vec<_>>(),
                            used,
                            random.next_int(),
                        )
                    };
                let spawns = || {
                    vec![mod_api::ModEntry::new(
                        "sulfur-cubes",
                        Box::new(SulfurCubesOnly),
                    )]
                };
                let (unlistened, heard) = with_checks(None, spawns, || attempt(game, lp));
                assert!(heard.is_empty());
                assert!(!unlistened.0.is_empty(), "the attempt spawns");
                assert_eq!(
                    unlistened.1 as usize,
                    unlistened.0.len(),
                    "one provisional id per spawned mob"
                );
                let (listened, heard) =
                    with_checks(Some(SpawnCheck::Default), spawns, || attempt(game, lp));
                assert_eq!(listened, unlistened, "same draws, ids and mobs");
                let positions: Vec<_> = heard.iter().filter(|h| h.hook == "position").collect();
                assert!(positions.len() >= unlistened.0.len());
                for h in &heard {
                    assert_eq!(
                        (h.kind.as_str(), h.level, h.spawner),
                        (SULFUR_CUBE, level, None)
                    );
                }
                assert!(heard.iter().any(|h| h.hook == "placement"));
                // Each spawned mob was read at its own position, a full mob (its head slot answers).
                for m in &unlistened.0 {
                    let reads = (
                        Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()),
                        Ok(m.2),
                        Ok(true),
                    );
                    assert!(positions.iter().any(|h| h.mob.as_ref() == Some(&reads)));
                }
                let (refused, heard) =
                    with_checks(Some(SpawnCheck::Fail), spawns, || attempt(game, lp));
                assert!(refused.0.is_empty(), "a failed check adds nothing");
                assert_eq!(refused.1, 0, "and gives each provisional id back");
                assert!(heard.iter().any(|h| h.hook == "position"));
            });
        });
    }

    /// A spawner block and a spawner minecart: placement checks carry no spawner (NeoForge's
    /// `SpawnPlacementCheck`), while position checks (`PositionCheck.getSpawner`) and
    /// `finalize_spawn` (`FinalizeSpawnEvent.getSpawner`) carry `Spawner::Block` for a block
    /// spawner and `Spawner::Minecart` for a spawner minecart; a `Default` listener on the
    /// position check leaves the draws, the real ids and the mobs that join as with none (the lent
    /// mob is the one that joins); a `Fail` adds no mob, uses no entity id and leaves no tracking
    /// entry. Configured spawn data lends a fully loaded mob.
    #[test]
    #[ignore = "daily"]
    fn spawner_checks_tell_the_block_and_keep_the_draws() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_level::chunk::block_entity::Next;
        use sunrise_sim::mobs::spawner::{SpawnData, SpawnDataExt};
        if run_fresh_cases(
            &format!(
                "{}::spawner_checks_tell_the_block_and_keep_the_draws",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_BLOCK_SPAWNER_CHECKS",
            &["checks"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 70.0, 0.5));
                let level = level_of(game, lp);
                let key = (2, 70, 2);
                let block = mod_api::Spawner::Block {
                    pos: mod_api::BlockPos::new(2, 70, 2),
                };
                let tick = |game: &mut crate::game::ServerGame<'_>,
                            lp: &mut crate::game::server_side::ServerTurn,
                            extra: Option<(&str, Tag)>| {
                    let (before, entities, tracked) = (
                        mob_keys(lp),
                        game.server.next_entity,
                        lp.common.lv.store.len(),
                    );
                    lp.common.lv.world.random.get_mut().set_seed(7);
                    let mut entity = Compound::default();
                    entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                    if let Some((name, value)) = extra {
                        entity.insert(name.into(), value);
                    }
                    let mut spawner = sunrise_sim::mobs::spawner::Spawner {
                        spawn_delay: 0,
                        next: Some(Next::Own(SpawnData::new(entity, None, None))),
                        ..Default::default()
                    };
                    game.server_tick_spawner_of(lp, key, &mut spawner, None)
                        .unwrap();
                    let out = (
                        added_snaps(lp, &before),
                        game.server.next_entity - entities,
                        lp.common.lv.store.len() - tracked,
                        lp.common.lv.world.random.get_mut().next_int(),
                    );
                    discard_added(game, lp, &before);
                    game.server.next_entity = entities;
                    out
                };
                let ((unlistened, tape), _) = with_checks(None, Vec::new, || {
                    sunrise_level::random_source::record_seeds(|| tick(game, lp, None))
                });
                assert!(!unlistened.0.is_empty(), "the spawner spawns");
                let (listened, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || {
                    sunrise_level::random_source::replay_seeds(tape.clone(), || {
                        tick(game, lp, None)
                    })
                });
                assert!(tape.complete(), "the listened run takes the same seeds");
                assert_eq!(listened, unlistened, "same draws, ids and mobs");
                assert!(heard.iter().any(|h| h.hook == "placement"));
                assert!(heard.iter().any(|h| h.hook == "position"));
                assert!(heard.iter().any(|h| h.hook == "finalize"));
                for h in &heard {
                    let expected = if h.hook == "placement" {
                        None
                    } else {
                        Some(block)
                    };
                    assert_eq!(
                        (h.kind.as_str(), h.level, h.spawner),
                        (SULFUR_CUBE, level, expected)
                    );
                    if let Some(reads) = &h.mob {
                        assert_eq!(reads.2, Ok(true), "a fresh spawn lends the whole mob");
                    }
                }
                for m in &unlistened.0 {
                    assert!(
                        heard
                            .iter()
                            .any(|h| h.mob.as_ref().is_some_and(|r| r.1 == Ok(m.2)))
                    );
                }
                let (refused, heard) =
                    with_checks(Some(SpawnCheck::Fail), Vec::new, || tick(game, lp, None));
                assert!(heard.iter().any(|h| h.hook == "position"));
                assert_eq!(
                    (refused.0.len(), refused.1, refused.2),
                    (0, 0, 0),
                    "no mob, no entity id, no tracking entry"
                );
                let helmet = || {
                    Some((
                        "equipment",
                        Tag::compound([(
                            "head",
                            Tag::compound([
                                ("id", Tag::String("minecraft:iron_helmet".into())),
                                ("count", Tag::Int(1)),
                            ]),
                        )]),
                    ))
                };
                let (configured, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || {
                    tick(game, lp, helmet())
                });
                assert!(!configured.0.is_empty());
                // The configured entity is loaded before the position check, so the check reads the
                // equipment its data gave, as the finalization does.
                for (hook, expected) in [("position", Ok(false)), ("finalize", Ok(false))] {
                    let event = heard.iter().find(|h| h.hook == hook).unwrap();
                    let (kind, position, head) = event.mob.as_ref().unwrap();
                    assert_eq!(*kind, Ok(mod_api::Identifier::parse(SULFUR_CUBE).unwrap()));
                    assert!(position.is_ok());
                    assert_eq!(*head, expected);
                    assert_eq!(event.spawner, Some(block));
                }
                let cancel = || {
                    vec![mod_api::ModEntry::new(
                        "cancel-configured",
                        Box::new(FinalizeMod(FinalizeAnswer::StopSpawn)),
                    )]
                };
                let (cancelled, heard) = with_checks(Some(SpawnCheck::Default), cancel, || {
                    tick(game, lp, helmet())
                });
                assert!(heard.iter().any(|h| h.hook == "finalize"));
                assert_eq!((cancelled.0.len(), cancelled.1, cancelled.2), (0, 0, 0));
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn spawner_minecart_hooks_read_the_joined_cart_during_its_tick() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_level::chunk::block_entity::Next;
        use sunrise_sim::mobs::spawner::{SpawnData, SpawnDataExt, Spawner};
        use sunrise_sim::ticket_levels::{Sources, ViewedTicket};
        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 70.0, 0.5));
                lp.lv.chunk_ticking.tickets.update(Some(Sources {
                    viewed: vec![ViewedTicket {
                        center: (0, 0),
                        radius: 0,
                        ticking: true,
                    }],
                    ..Default::default()
                }));
                let start = [2.5, 70.0, 2.5];
                let cart_kind = "minecraft:spawner_minecart";
                let Some(Target::Cart(id)) =
                    game.summon_with_nbt(lp, cart_kind, start, "{}").unwrap()
                else {
                    panic!("spawner minecart joined");
                };
                let owner = game.entity(lp, id).unwrap();
                let entity = [
                    ("id".into(), Tag::String(SULFUR_CUBE.into())),
                    (
                        "Pos".into(),
                        Tag::List(
                            [4.5f64, 70.0, 4.5]
                                .map(|n| Tag::Double(n.to_bits()))
                                .to_vec(),
                        ),
                    ),
                    (
                        "equipment".into(),
                        Tag::compound([(
                            "head",
                            Tag::compound([
                                ("id", Tag::String("minecraft:iron_helmet".into())),
                                ("count", Tag::Int(1)),
                            ]),
                        )]),
                    ),
                ]
                .into();
                let cart_key = lp
                    .common
                    .lv
                    .bodies
                    .carts
                    .iter()
                    .next()
                    .map(|(key, _)| key)
                    .expect("the spawner minecart joined");
                lp.common
                    .lv
                    .bodies
                    .carts
                    .get_mut(cart_key)
                    .expect("the cart body is resident")
                    .spawner = Some(Box::new(Spawner {
                    spawn_delay: 0,
                    spawn_count: 1,
                    next: Some(Next::Own(SpawnData::new(entity, None, None))),
                    ..Default::default()
                }));
                lp.common.lv.world.random.get_mut().set_seed(7);
                let (_, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || {
                    game.tick_cart_body(lp, cart_key).expect("the cart ticks")
                });
                let position = lp
                    .common
                    .lv
                    .store
                    .base(cart_key)
                    .expect("the cart is resident")
                    .position()
                    .components();
                assert_ne!(position, start, "the cart moved before its spawner ticked");
                for hook in ["position", "finalize"] {
                    let event = heard.iter().find(|h| h.hook == hook).unwrap();
                    assert_eq!(
                        event.spawner,
                        Some(mod_api::Spawner::Minecart { entity: owner })
                    );
                    assert_eq!(event.cart, Some((Some(cart_kind.into()), Some(position))));
                }
                // The configured entity's equipment is readable in the position check, on the
                // minecart path too: the tree the spawner loaded is the one lent.
                let event = heard.iter().find(|h| h.hook == "position").unwrap();
                assert_eq!(event.mob.as_ref().unwrap().2, Ok(false), "a helmet is worn");
            });
        });
    }

    /// A trial spawner: `mob_spawn_placement_check` runs with no spawner (NeoForge's
    /// `SpawnPlacementCheck`), `mob_spawn_position_check` does not run (NeoForge's `TrialSpawner`
    /// is not a `BaseSpawner`), and `finalize_spawn` hears `Spawner::Trial` at the block; a
    /// `Default` listener leaves the draws, ids and mob as with none; a `Fail` placement check
    /// adds no mob and no tracking entry.
    #[test]
    #[ignore = "daily"]
    fn trial_spawner_checks_tell_the_block_and_keep_the_draws() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_sim::mobs::spawner::{SpawnData, SpawnDataExt};
        use sunrise_sim::mobs::trial_spawner::{TrialSpawner, TrialState};
        if run_fresh_cases(
            &format!(
                "{}::trial_spawner_checks_tell_the_block_and_keep_the_draws",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_TRIAL_SPAWNER_CHECKS",
            &["checks"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 70.0, 0.5));
                let level = level_of(game, lp);
                let key = (2, 70, 2);
                let trial = mod_api::Spawner::Trial {
                    pos: mod_api::BlockPos::new(2, 70, 2),
                };
                let tick = |game: &mut crate::game::ServerGame<'_>,
                            lp: &mut crate::game::server_side::ServerTurn,
                            configured: bool| {
                    let (before, entities, tracked) = (
                        mob_keys(lp),
                        game.server.next_entity,
                        lp.common.lv.store.len(),
                    );
                    lp.common.lv.world.random.get_mut().set_seed(9);
                    let mut entity = Compound::default();
                    entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                    if configured {
                        entity.insert("Health".into(), Tag::Float(5.0f32.to_bits()));
                    }
                    let mut spawner = TrialSpawner {
                        next_spawn_data: Some(SpawnData::new(entity, None, None)),
                        ..Default::default()
                    };
                    game.server_tick_trial_spawner(
                        lp,
                        key,
                        &mut spawner,
                        TrialState::Active,
                        false,
                    )
                    .unwrap();
                    let out = (
                        added_snaps(lp, &before),
                        game.server.next_entity - entities,
                        lp.common.lv.store.len() - tracked,
                        lp.common.lv.world.random.get_mut().next_int(),
                    );
                    discard_added(game, lp, &before);
                    game.server.next_entity = entities;
                    out
                };
                let ((unlistened, tape), _) = with_checks(None, Vec::new, || {
                    sunrise_level::random_source::record_seeds(|| tick(game, lp, false))
                });
                assert_eq!(unlistened.0.len(), 1, "the trial spawner spawns one mob");
                assert!(unlistened.0[0].4, "a trial spawner's mob is persistent");
                let (listened, heard) = with_checks(Some(SpawnCheck::Default), Vec::new, || {
                    sunrise_level::random_source::replay_seeds(tape.clone(), || {
                        tick(game, lp, false)
                    })
                });
                assert!(tape.complete(), "the listened run takes the same seeds");
                assert_eq!(listened, unlistened, "same draws, ids and mob");
                assert!(heard.iter().all(|h| h.hook != "position"));
                assert!(heard.iter().any(|h| h.hook == "placement"));
                assert!(
                    !heard.iter().any(|h| h.hook == "position"),
                    "trial spawners do not fire PositionCheck"
                );
                assert!(heard.iter().any(|h| h.hook == "finalize"));
                for h in &heard {
                    let expected = if h.hook == "finalize" {
                        Some(trial)
                    } else {
                        None
                    };
                    assert_eq!(
                        (h.kind.as_str(), h.level, h.spawner),
                        (SULFUR_CUBE, level, expected)
                    );
                }
                // A trial spawner has no position event, so only a placement refusal stops it.
                let refuse = || {
                    vec![mod_api::ModEntry::new(
                        "refuse-placement",
                        Box::new(ChecksMod(SpawnCheck::Fail)),
                    )]
                };
                let (refused, heard) =
                    with_checks(Some(SpawnCheck::Default), refuse, || tick(game, lp, false));
                assert!(!heard.is_empty());
                assert!(heard.iter().all(|h| h.hook == "placement"));
                assert_eq!(
                    (refused.0.len(), refused.1, refused.2),
                    (0, 0, 0),
                    "no mob, no entity id, no tracking entry"
                );
                let (configured, heard) =
                    with_checks(Some(SpawnCheck::Default), Vec::new, || tick(game, lp, true));
                assert_eq!(configured.0.len(), 1);
                assert!(
                    configured.0[0].4,
                    "a configured trial mob is persistent too"
                );
                let event = heard.iter().find(|h| h.hook == "finalize").unwrap();
                assert_eq!(event.spawner, Some(trial));
                assert_eq!(event.mob.as_ref().unwrap().2, Ok(true));
            });
        });
    }

    type NameLog = std::sync::Arc<std::sync::Mutex<Vec<(&'static str, Option<mod_api::Text>)>>>;

    struct ConfiguredMobListener {
        veto: bool,
        heard: NameLog,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ConfiguredMobListener {
        fn mob_spawn_position_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            self.heard
                .lock()
                .unwrap()
                .push(("position", event.mob.custom_name().unwrap()));
        }

        fn finalize_spawn(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::FinalizeSpawnEvent<'_>,
        ) -> mod_api::Flow {
            self.heard
                .lock()
                .unwrap()
                .push(("finalize", event.mob.custom_name().unwrap()));
            event
                .mob
                .set_custom_name(Some(mod_api::Text::literal("edited")))
                .unwrap();
            event.spawn_cancelled = self.veto;
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn configured_spawner_lends_and_finalizes_its_loaded_body() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_level::chunk::block_entity::Next;
        use sunrise_sim::mobs::spawner::{SpawnData, SpawnDataExt};
        const FLAG: &str = "SUNRISE_CONFIGURED_SPAWNER_LEND";
        if run_fresh_cases(
            &format!(
                "{}::configured_spawner_lends_and_finalizes_its_loaded_body",
                module_path!().split_once("::").unwrap().1
            ),
            FLAG,
            &["keep", "veto"],
        ) {
            return;
        }
        let veto = std::env::var(FLAG).unwrap() == "veto";
        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 70.0, 0.5));
                lp.common.lv.world.random.get_mut().set_seed(7);
                let before = mob_keys(lp);
                let uuid_count = lp.common.lv.store.len();
                let mut entity = Compound::default();
                entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                entity.insert("CustomName".into(), Tag::String("configured".into()));
                entity.insert("Health".into(), Tag::Float(5.0_f32.to_bits()));
                let mut spawner = sunrise_sim::mobs::spawner::Spawner {
                    spawn_delay: 0,
                    spawn_count: 1,
                    next: Some(Next::Own(SpawnData::new(entity, None, None))),
                    ..Default::default()
                };
                let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                mod_platform::testing::with_mods(
                    vec![mod_api::ModEntry::new(
                        "configured-spawner",
                        Box::new(ConfiguredMobListener {
                            veto,
                            heard: heard.clone(),
                        }),
                    )]
                    .into(),
                    || {
                        game.server_tick_spawner_of(lp, (2, 70, 2), &mut spawner, None)
                            .unwrap()
                    },
                );
                let name = || Some(mod_api::Text::literal("configured"));
                assert_eq!(
                    *heard.lock().unwrap(),
                    [("position", name()), ("finalize", name())]
                );
                if veto {
                    assert_eq!(mob_keys(lp), before);
                    assert_eq!(lp.common.lv.store.len(), uuid_count);
                } else {
                    assert_eq!(lp.common.lv.bodies.mobs.iter().len(), before.len() + 1);
                    let key = lp
                        .common
                        .lv
                        .bodies
                        .mobs
                        .iter()
                        .find(|(key, _)| !before.contains(key))
                        .map(|(key, _)| key)
                        .expect("the configured mob joined");
                    let synced = mob_synced_ref(&lp.common.lv.store, key).unwrap();
                    assert_eq!(
                        synced.custom_name(),
                        Some(&sunrise_core::nbt::Tag::String("edited".into()))
                    );
                    // No `Size`: AbstractCubeMob.readAdditionalSaveData sets size 1, whose maximum
                    // health of 4 clamps the saved 5 (LivingEntity.setHealth).
                    assert_eq!(synced.health().to_bits(), 4.0_f32.to_bits());
                }
            });
        });
    }

    /// On spawners, `spawn_cancelled` vetoes admission after vanilla finalization
    /// (when unconfigured and not cancelled with `Flow::Cancel`), trial persistence,
    /// and any configured equipment table roll (NeoForge's
    /// `EventHooks.finalizeMobSpawnSpawner`, `BaseSpawner.serverTick`,
    /// `TrialSpawner.spawnMob`, and `NeoForgeEventHandler.builtinMobSpawnBlocker`).
    #[test]
    #[ignore = "daily"]
    fn configured_spawner_veto_rolls_equipment_without_joining() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_items::random_sequences::RandomSequences;
        use sunrise_level::chunk::block_entity::{CustomSpawnRules, Next};
        use sunrise_sim::mobs::spawner::{SpawnData, SpawnDataExt, Spawner};
        use sunrise_sim::mobs::trial_spawner::{TrialSpawner, TrialState};

        with_game(|game| {
            game.with_turn(|game, lp| {
                spawn_check_world(game, lp, Vec3::new(0.5, 70.0, 0.5));
                game.load_server_loot();
                game.level.seed = 42;
                let key = (2, 70, 2);
                let equipment = Tag::compound([
                    (
                        "loot_table",
                        Tag::String("minecraft:equipment/trial_chamber_melee".into()),
                    ),
                    ("slot_drop_chances", Tag::Float(0.0f32.to_bits())),
                ]);
                let empty_sequences = RandomSequences::default().to_nbt();

                let run_block = |game: &mut crate::game::ServerGame<'_>,
                                 lp: &mut crate::game::server_side::ServerTurn,
                                 kind: &str,
                                 configured: bool,
                                 with_equipment: bool,
                                 answer: Option<FinalizeAnswer>| {
                    let (before, entities, tracked) = (
                        mob_keys(lp),
                        game.server.next_entity,
                        lp.common.lv.store.len(),
                    );
                    game.server.rand_sequences = RandomSequences::default();
                    lp.common.lv.world.random.get_mut().set_seed(7);
                    let mut entity = Compound::default();
                    entity.insert("id".into(), Tag::String(kind.into()));
                    if configured {
                        entity.insert("Health".into(), Tag::Float(5.0f32.to_bits()));
                    }
                    // BaseSpawner.serverTick uses custom light rules in place of regular spawn rules.
                    // Use the full SpawnData.CustomSpawnRules.LIGHT_RANGE for the cow fixture.
                    let rules = (kind == "minecraft:cow").then_some(CustomSpawnRules {
                        block: (0, 15),
                        sky: (0, 15),
                    });
                    let mut spawner = Spawner {
                        spawn_delay: 0,
                        spawn_count: 1,
                        next: Some(Next::Own(SpawnData::new(
                            entity,
                            rules,
                            with_equipment.then(|| equipment.clone()),
                        ))),
                        ..Default::default()
                    };
                    let mut go =
                        |game: &mut crate::game::ServerGame<'_>,
                         lp: &mut crate::game::server_side::ServerTurn| {
                            game.server_tick_spawner_of(lp, key, &mut spawner, None)
                                .unwrap();
                        };
                    match answer {
                        None => go(game, lp),
                        Some(a) => mod_platform::testing::with_mods(
                            vec![mod_api::ModEntry::new("finalize", Box::new(FinalizeMod(a)))]
                                .into(),
                            || go(game, lp),
                        ),
                    }
                    let out = (
                        lp.common.lv.bodies.mobs.iter().len() - before.len(),
                        game.server.next_entity - entities,
                        lp.common.lv.store.len() - tracked,
                        game.server.rand_sequences.to_nbt(),
                        lp.common.lv.world.random.get_mut().next_int(),
                    );
                    discard_added(game, lp, &before);
                    game.server.next_entity = entities;
                    out
                };

                let joined = run_block(game, lp, SULFUR_CUBE, true, true, None);
                assert_eq!(joined.0, 1, "configured block spawner spawns one mob");
                assert_ne!(
                    joined.3, empty_sequences,
                    "configured equipment table rolled its random sequence"
                );
                let vetoed = run_block(
                    game,
                    lp,
                    SULFUR_CUBE,
                    true,
                    true,
                    Some(FinalizeAnswer::StopSpawn),
                );
                assert_eq!(
                    (vetoed.0, vetoed.1, vetoed.2),
                    (0, 0, 0),
                    "spawn_cancelled vetoes admission"
                );
                assert_eq!(
                    vetoed.3, joined.3,
                    "spawn_cancelled preserves the configured equipment table roll"
                );

                // Unconfigured block spawner: `spawn_cancelled` alone still runs vanilla
                // finalization before admission veto; `Flow::Cancel` skips finalization.
                let plain_joined = run_block(game, lp, SULFUR_CUBE, false, false, None);
                assert_eq!(plain_joined.0, 1);
                let plain_vetoed = run_block(
                    game,
                    lp,
                    SULFUR_CUBE,
                    false,
                    false,
                    Some(FinalizeAnswer::StopSpawn),
                );
                assert_eq!((plain_vetoed.0, plain_vetoed.1, plain_vetoed.2), (0, 0, 0));
                assert_eq!(
                    plain_vetoed.4, plain_joined.4,
                    "spawn_cancelled without Flow::Cancel preserves vanilla finalization draws"
                );
                let plain_skipped = run_block(
                    game,
                    lp,
                    SULFUR_CUBE,
                    false,
                    false,
                    Some(FinalizeAnswer::SkipAndStop),
                );
                assert_eq!(
                    (plain_skipped.0, plain_skipped.1, plain_skipped.2),
                    (0, 0, 0)
                );
                assert_ne!(
                    plain_skipped.4, plain_joined.4,
                    "Flow::Cancel skips vanilla finalization draws"
                );

                let cow_joined = run_block(game, lp, "minecraft:cow", false, false, None);
                assert_eq!(cow_joined.0, 1);
                let cow_vetoed = run_block(
                    game,
                    lp,
                    "minecraft:cow",
                    false,
                    false,
                    Some(FinalizeAnswer::StopAgeableSpawn),
                );
                assert_eq!((cow_vetoed.0, cow_vetoed.1, cow_vetoed.2), (0, 0, 0));
                assert_eq!(
                    cow_vetoed.4, cow_joined.4,
                    "an ageable group at the Java int limit still finalizes before the veto"
                );

                let run_trial = |game: &mut crate::game::ServerGame<'_>,
                                 lp: &mut crate::game::server_side::ServerTurn,
                                 answer: Option<FinalizeAnswer>| {
                    let (before, entities, tracked) = (
                        mob_keys(lp),
                        game.server.next_entity,
                        lp.common.lv.store.len(),
                    );
                    game.server.rand_sequences = RandomSequences::default();
                    lp.common.lv.world.random.get_mut().set_seed(9);
                    let mut entity = Compound::default();
                    entity.insert("id".into(), Tag::String(SULFUR_CUBE.into()));
                    entity.insert("Health".into(), Tag::Float(5.0f32.to_bits()));
                    let mut spawner = TrialSpawner {
                        next_spawn_data: Some(SpawnData::new(
                            entity,
                            None,
                            Some(equipment.clone()),
                        )),
                        ..Default::default()
                    };
                    let mut go =
                        |game: &mut crate::game::ServerGame<'_>,
                         lp: &mut crate::game::server_side::ServerTurn| {
                            game.server_tick_trial_spawner(
                                lp,
                                key,
                                &mut spawner,
                                TrialState::Active,
                                false,
                            )
                            .unwrap();
                        };
                    match answer {
                        None => go(game, lp),
                        Some(a) => mod_platform::testing::with_mods(
                            vec![mod_api::ModEntry::new("finalize", Box::new(FinalizeMod(a)))]
                                .into(),
                            || go(game, lp),
                        ),
                    }
                    let out = (
                        lp.common.lv.bodies.mobs.iter().len() - before.len(),
                        game.server.next_entity - entities,
                        lp.common.lv.store.len() - tracked,
                        spawner.total_mobs_spawned,
                        spawner.current_mobs.len(),
                        game.server.rand_sequences.to_nbt(),
                    );
                    discard_added(game, lp, &before);
                    game.server.next_entity = entities;
                    out
                };

                let trial_joined = run_trial(game, lp, None);
                assert_eq!((trial_joined.0, trial_joined.3, trial_joined.4), (1, 1, 1));
                assert_ne!(
                    trial_joined.5, empty_sequences,
                    "trial spawner equipment table rolled its random sequence"
                );
                let trial_vetoed = run_trial(game, lp, Some(FinalizeAnswer::StopSpawn));
                assert_eq!(
                    (
                        trial_vetoed.0,
                        trial_vetoed.1,
                        trial_vetoed.2,
                        trial_vetoed.3,
                        trial_vetoed.4,
                    ),
                    (0, 0, 0, 0, 0),
                    "trial spawner spawn_cancelled vetoes admission"
                );
                assert_eq!(
                    trial_vetoed.5, trial_joined.5,
                    "trial spawner spawn_cancelled preserves the configured equipment table roll"
                );
            });
        });
    }

    /// No listener and a listener that changes nothing finalize and draw as vanilla; a cancel
    /// skips finalization and its draws, the mob still spawning; `spawn_cancelled` adds no mob.
    /// The veto is an admission decision, independent of the three draws and the
    /// follow-range bonus from `Mob.finalizeSpawn` (the silverfish has no override).
    #[test]
    #[ignore = "daily"]
    fn finalize_spawn_cancels_pin_the_draws_and_the_outcome() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        if run_fresh_cases(
            &format!(
                "{}::finalize_spawn_cancels_pin_the_draws_and_the_outcome",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_FINALIZE_CANCEL_CASE",
            &["independent"],
        ) {
            return;
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                for (skip, veto) in [(false, true), (true, false), (true, true)] {
                    *lp.common.lv.world.random.get_mut() =
                        LevelRandom::for_level(LegacyRandom::new(5));
                    let answer = match (skip, veto) {
                        (false, false) => FinalizeAnswer::Pass,
                        (true, false) => FinalizeAnswer::SkipFinalize,
                        (false, true) => FinalizeAnswer::StopSpawn,
                        (true, true) => FinalizeAnswer::SkipAndStop,
                    };
                    let mods = vec![mod_api::ModEntry::new(
                        "finalize",
                        Box::new(FinalizeMod(answer)),
                    )];
                    let spawned = mod_platform::testing::with_mods(mods.into(), || {
                        game.spawn_mob(
                            lp,
                            "minecraft:silverfish",
                            [8.5, 64.0, 8.5],
                            false,
                            SpawnSite::Finalizing(Reason::Command),
                        )
                    });
                    assert_eq!(spawned.is_none(), veto);
                    let mut expected = LegacyRandom::new(5);
                    if !skip {
                        let _ = (
                            expected.next_double(),
                            expected.next_double(),
                            expected.next_float(),
                        );
                    }
                    assert_eq!(
                        lp.common.lv.world.random.get_mut().next_int(),
                        expected.next_int(),
                        "skip={skip}, veto={veto}"
                    );
                    if let Some(id) = spawned {
                        let key = entity_key(lp, id).unwrap();
                        let mob = lp.common.lv.bodies.mobs.get(key).unwrap();
                        assert!(!mob.extra.attributes.as_ref().is_some_and(|a| {
                            a.modifiers
                                .iter()
                                .any(|m| m.id == "minecraft:random_spawn_bonus")
                        }));
                    }
                }
            });
        });
    }

    /// A site vanilla makes without `finalizeSpawn` (an infested block's silverfish) is not
    /// told; one it finalizes is.
    #[test]
    #[ignore = "daily"]
    fn finalize_spawn_is_told_only_where_vanilla_finalizes() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        let heard = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "count-finalize",
            Box::new(CountFinalize(heard.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let at = [8.5, 64.0, 8.5];
                    let count = || heard.load(std::sync::atomic::Ordering::Relaxed);
                    assert!(
                        game.spawn_mob(lp, "minecraft:silverfish", at, false, SpawnSite::Plain)
                            .is_some()
                    );
                    assert_eq!(count(), 0, "a plain site is not told");
                    assert!(
                        game.spawn_mob(
                            lp,
                            "minecraft:silverfish",
                            at,
                            false,
                            SpawnSite::Finalizing(Reason::Spawner)
                        )
                        .is_some()
                    );
                    assert_eq!(count(), 1, "a finalizing site is told once");
                });
            });
        });
    }

    /// `ZombieHorse.finalizeSpawn` finalizes its rider with the horse's own
    /// `spawnReason`, a baby zombie's chicken with `JOCKEY`.
    #[test]
    #[ignore = "daily"]
    fn jockeys_finalize_with_the_parents_reason() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_gameplay_common::game::creatures::SpawnSite;
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "record-finalize",
            Box::new(RecordFinalize(heard.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.ui.difficulty = 2;
                    let at = [8.5, 64.0, 8.5];
                    game.spawn_mob(
                        lp,
                        "minecraft:zombie_horse",
                        at,
                        false,
                        SpawnSite::Finalizing(Reason::Natural),
                    )
                    .unwrap();
                    let heard = heard.lock().unwrap();
                    let natural = Reason::Natural;
                    assert_eq!(
                        *heard,
                        [
                            ("minecraft:zombie_horse".to_owned(), natural),
                            ("minecraft:zombie".to_owned(), natural)
                        ]
                    );
                });
            });
        });
    }

    /// `MobDespawnEvent` wraps the whole of `Mob.checkDespawn`: `Default` and no
    /// listener leave vanilla's checks and their `nextInt(800)` draw as they
    /// are, `Deny` keeps a peaceful-mode zombie and draws nothing, `Allow`
    /// discards it in normal and draws nothing. The mob's own random is the
    /// real draw source (a `LegacyRandom`), compared with an untouched copy.
    /// A mob in an unloaded chunk is never asked.
    #[test]
    #[ignore = "daily"]
    fn mob_despawn_answers_override_vanilla_and_default_passes_through() {
        use crate::game::native_entity_refs::tests::with_game;
        use mod_api::Despawn::{Allow, Default as Vanilla, Deny};
        use std::sync::atomic::Ordering::Relaxed;
        let answer = std::sync::Arc::new(std::sync::Mutex::new(Vanilla));
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mods = vec![mod_api::ModEntry::new(
            "despawns",
            Box::new(Despawns(answer.clone(), asked.clone())),
        )];
        mod_platform::testing::with_mods(mods.into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    let id = game
                        .spawn_mob(
                            lp,
                            "minecraft:zombie",
                            [8.5, 64.0, 8.5],
                            false,
                            sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                        )
                        .unwrap();
                    // Asks the hook, then runs `despawn_check` for an idle zombie 40
                    // blocks from the player. Returns whether it stayed and whether
                    // its random is where an untouched copy of it is.
                    let ask = |game: &mut crate::game::ServerGame<'_>,
                               lp: &mut crate::game::server_side::ServerTurn,
                               said,
                               peaceful: bool| {
                        *answer.lock().unwrap() = said;
                        let key = entity_key(lp, id).unwrap();
                        let base = *lp.common.lv.store.base(key).unwrap();
                        let mut mob = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
                        mob.ai.no_action_time = 601;
                        let mut untouched = mob.random.clone();
                        let handle = mod_api::MobRef::new(mod_api::EntityRef::new(
                            game.lend_epoch(),
                            EntityId::new(id).unwrap(),
                            mod_api::Incarnation::ENTITY,
                        ));
                        let mob_at = base.position();
                        let pos = [mob_at.x, mob_at.y, mob_at.z];
                        sunrise_gameplay_common::game::native_hooks::NativeHookHost {
                            host: &game.at_ref(lp),
                        }
                        .native_mob_despawn(
                            "minecraft:overworld",
                            handle,
                            &mob.kind.id,
                            pos,
                            &mut mob.despawn,
                        );
                        let at = game.at_ref(lp);
                        let mut world = at.mob_world_base(&[]);
                        world.difficulty.effective = if peaceful { 0.0 } else { 2.0 };
                        let mut player = mob_at;
                        player.x += 40.0;
                        world.nearest_player = Some(player);
                        let synced = mob_synced_ref(&lp.common.lv.store, key).unwrap();
                        let kept =
                            sunrise_sim::mobs::ai::despawn_check(&mut mob, &base, synced, &world);
                        let untouched_random =
                            mob.random.next_int_bound(1 << 30) == untouched.next_int_bound(1 << 30);
                        (kept, untouched_random)
                    };
                    assert!(
                        !ask(game, lp, Vanilla, true).0,
                        "Default: peaceful discards it"
                    );
                    assert_eq!(
                        ask(game, lp, Deny, true),
                        (true, true),
                        "Deny keeps it, no draw"
                    );
                    assert_eq!(
                        ask(game, lp, Allow, false),
                        (false, true),
                        "Allow discards it, no draw"
                    );
                    assert!(
                        !ask(game, lp, Vanilla, false).1,
                        "Default rolls vanilla's nextInt(800)"
                    );
                    assert_eq!(asked.load(Relaxed), 4);
                    // Without tickets every chunk is listed; only a far forced chunk takes the mob's off the entity tick list.
                    lp.lv
                        .chunk_ticking
                        .tickets
                        .update(Some(sunrise_sim::ticket_levels::Sources {
                            forced: vec![(10, 10)],
                            ..Default::default()
                        }));
                    assert!(!game.entity_tick_listed_area(lp)(8, 8));
                    *answer.lock().unwrap() = Deny;
                    game.tick_creatures(lp).unwrap();
                    assert_eq!(asked.load(Relaxed), 4, "an unlisted mob is not asked");
                });
            });
        });
    }

    /// With no mod listening, `Mob.despawn` stays `Default` and vanilla's checks
    /// and draws run as before.
    #[test]
    #[ignore = "daily"]
    fn mob_despawn_with_no_listener_draws_as_vanilla() {
        use crate::game::native_entity_refs::tests::with_game;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let id = game
                    .spawn_mob(
                        lp,
                        "minecraft:zombie",
                        [8.5, 64.0, 8.5],
                        false,
                        sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                    )
                    .unwrap();
                let key = entity_key(lp, id).unwrap();
                let base = *lp.common.lv.store.base(key).unwrap();
                let mut mob = lp.common.lv.bodies.mobs.get(key).unwrap().clone();
                mob.ai.no_action_time = 601;
                let mut untouched = mob.random.clone();
                let at = game.at_ref(lp);
                let mut world = at.mob_world_base(&[]);
                world.difficulty.effective = 2.0;
                let mut player = base.position();
                player.x += 40.0;
                world.nearest_player = Some(player);
                let synced = mob_synced_ref(&lp.common.lv.store, key).unwrap();
                sunrise_sim::mobs::ai::despawn_check(&mut mob, &base, synced, &world);
                assert_eq!(mob.despawn, mod_api::Despawn::Default);
                assert_ne!(
                    mob.random.next_int_bound(1 << 30),
                    untouched.next_int_bound(1 << 30),
                    "vanilla's nextInt(800) is drawn"
                );
            });
        });
    }

    const NATURAL_HORSE: &str = "minecraft:zombie_horse";
    const NATURAL_RIDER: &str = "minecraft:zombie";
    // Independent Java LCG calculation: successive wrapping seed-uniquifier steps
    // from 12345, followed by Entity.<init>'s two nextLongs and UUID masks.
    const HORSE_UUID: u128 = 0x5725645a0d694163_8ea9477e028e0fc3;
    const RIDER_UUID: u128 = 0xd5f0a5e475f54728_8649f20043164fd8;

    struct HorseIdentityMod {
        veto: bool,
        joined: std::sync::Arc<std::sync::Mutex<Vec<(u32, Option<u32>)>>>,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for HorseIdentityMod {
        fn potential_spawns(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::PotentialSpawnsEvent<'_>,
        ) -> mod_api::Flow {
            if event.category == "monster" {
                *event.entries = vec![SpawnEntry {
                    entity: NATURAL_HORSE.into(),
                    weight: 1,
                    min: 1,
                    max: 1,
                    constant: true,
                }];
            }
            mod_api::Flow::Continue
        }

        fn mob_spawn_placement_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPlacementCheckEvent<'_>,
        ) {
            *event.result = SpawnCheck::Succeed;
        }

        fn mob_spawn_position_check(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::MobSpawnPositionCheckEvent<'_>,
        ) {
            *event.result = SpawnCheck::Succeed;
        }

        fn entity_join_level(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            let expected = match event.kind {
                NATURAL_HORSE => HORSE_UUID,
                NATURAL_RIDER => RIDER_UUID,
                _ => return mod_api::Flow::Continue,
            };
            let resolved = host
                .level(event.dimension)
                .and_then(|level| level.entity_by_uuid(host, mod_api::EntityUuid(expected)))
                .map(|entity| entity.id().get());
            self.joined
                .lock()
                .unwrap()
                .push((event.subject.id().get(), resolved));
            if self.veto && event.kind == NATURAL_RIDER {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn natural_admission_publishes_primary_and_passenger_constructor_uuids() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        if run_fresh_cases(
            &format!(
                "{}::natural_admission_publishes_primary_and_passenger_constructor_uuids",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_TEST_SEEDS",
            &["1"],
        ) {
            return;
        }
        for veto in [false, true] {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    spawn_check_world(game, lp, Vec3::new(0.5, 64.0, 0.5));
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    for x in 32..48 {
                        for z in 32..48 {
                            lp.common.lv.world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    let joined = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                    let mods = vec![mod_api::ModEntry::new(
                        "natural-uuids",
                        Box::new(HorseIdentityMod {
                            veto,
                            joined: joined.clone(),
                        }),
                    )];
                    mod_platform::testing::with_mods(mods.into(), || {
                        sunrise_level::random_source::set_thread_uniquifier(12345).unwrap();
                        let mut random = LevelRandom::for_level(LegacyRandom::new(42));
                        let (mut cluster, mut state, candidate, spawn) = {
                            let at = game.at_ref(lp);
                            at.with_natural_level(|level| {
                                let players = vec![SpawnPlayer {
                                    position: [0.5, 64.0, 0.5],
                                    spectator: false,
                                }];
                                let mut state =
                                    SpawnState::new(level, 289, players, &[], |_, _| true);
                                let mut cluster = SpawnCluster::new(
                                    level,
                                    &mut state,
                                    Category::Monster,
                                    (2, 2),
                                    [40, 64, 40],
                                )
                                .unwrap();
                                let candidate = cluster
                                    .next_candidate(level, &mut random, &mut state, &mut |_| {})
                                    .unwrap();
                                let spawn = level
                                    .finalize_spawned(
                                        &*lp,
                                        &cluster.request(candidate),
                                        &mut random,
                                    )
                                    .unwrap();
                                (cluster, state, candidate, spawn)
                            })
                        };
                        complete_spawn(game, lp, &mut cluster, candidate, spawn, &mut state);
                        let seen = joined.lock().unwrap();
                        let [(horse, visible_horse), (rider, visible_rider)] = seen.as_slice()
                        else {
                            panic!("expected one horse and its rider, saw {seen:?}");
                        };
                        assert_eq!(*visible_horse, Some(*horse));
                        assert_eq!(*visible_rider, Some(*rider));
                        let level = game.level_ref(game.lend_epoch(), lp.common.lv.dim().key());
                        assert_eq!(
                            level
                                .entity_by_uuid(&game.at(lp), mod_api::EntityUuid(RIDER_UUID))
                                .map(|r| r.id().get()),
                            (!veto).then_some(*rider)
                        );
                        let store = &lp.common.lv.store;
                        let horse_row = store.by_id(EntityId::new(*horse).unwrap());
                        assert!(horse_row.is_some());
                        assert_eq!(store.by_uuid(HORSE_UUID), horse_row);
                        let rider_row = store.by_id(EntityId::new(*rider).unwrap());
                        assert_eq!(rider_row.is_some(), !veto);
                        assert_eq!(store.by_uuid(RIDER_UUID), rider_row);
                        if !veto {
                            assert_eq!(store.riding().vehicle_of(rider_row.unwrap()), horse_row);
                        }
                    });
                });
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn natural_admission_refuses_a_uuid_a_player_holds_without_a_panic() {
        use crate::game::native_entity_refs::tests::{
            bind_local_player, run_fresh_cases, with_game,
        };
        if run_fresh_cases(
            &format!(
                "{}::natural_admission_refuses_a_uuid_a_player_holds_without_a_panic",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_TEST_SEEDS",
            &["1"],
        ) {
            return;
        }
        for (held, refused_primary) in [(HORSE_UUID, true), (RIDER_UUID, false)] {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    spawn_check_world(game, lp, Vec3::new(0.5, 64.0, 0.5));
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    for x in 32..48 {
                        for z in 32..48 {
                            lp.common.lv.world.set(x, 63, z, stone).unwrap();
                        }
                    }
                    bind_local_player(game, lp, 900, held);
                    let player_id = EntityId::new(900).unwrap();
                    let level = lp.common.lv.store.instance();
                    assert!(
                        matches!(
                            lp.common.lv.store.by_uuid(held),
                            Some(ServerOccupant::Player(_))
                        ),
                        "the level store holds the player's UUID"
                    );
                    assert_eq!(
                        game.server.levels.0.directory().route(player_id),
                        Some(level)
                    );
                    let joined = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
                    let mods = vec![mod_api::ModEntry::new(
                        "natural-player-uuid",
                        Box::new(HorseIdentityMod {
                            veto: false,
                            joined: joined.clone(),
                        }),
                    )];
                    mod_platform::testing::with_mods(mods.into(), || {
                        sunrise_level::random_source::set_thread_uniquifier(12345).unwrap();
                        let mut random = LevelRandom::for_level(LegacyRandom::new(42));
                        let (mut cluster, mut state, candidate, spawn) = {
                            let at = game.at_ref(lp);
                            at.with_natural_level(|level| {
                                let players = vec![SpawnPlayer {
                                    position: [0.5, 64.0, 0.5],
                                    spectator: false,
                                }];
                                let mut state =
                                    SpawnState::new(level, 289, players, &[], |_, _| true);
                                let mut cluster = SpawnCluster::new(
                                    level,
                                    &mut state,
                                    Category::Monster,
                                    (2, 2),
                                    [40, 64, 40],
                                )
                                .unwrap();
                                let candidate = cluster
                                    .next_candidate(level, &mut random, &mut state, &mut |_| {})
                                    .unwrap();
                                let spawn = level
                                    .finalize_spawned(
                                        &*lp,
                                        &cluster.request(candidate),
                                        &mut random,
                                    )
                                    .unwrap();
                                (cluster, state, candidate, spawn)
                            })
                        };
                        complete_spawn(game, lp, &mut cluster, candidate, spawn, &mut state);
                        let store = &lp.common.lv.store;
                        assert_eq!(
                            matches!(store.by_uuid(HORSE_UUID), Some(ServerOccupant::Entity(_))),
                            !refused_primary
                        );
                        assert_eq!(
                            matches!(store.by_uuid(RIDER_UUID), Some(ServerOccupant::Entity(_))),
                            refused_primary
                        );
                        assert!(matches!(
                            store.by_uuid(held),
                            Some(ServerOccupant::Player(_))
                        ));
                        assert_eq!(
                            game.server.levels.0.directory().route(player_id),
                            Some(level)
                        );
                        assert!(game.server.natural_admission.is_none());
                    });
                });
            });
        }
    }

    /// The parts of the new mob's type edit one signed size in turn: the second sees the first's
    /// answer (4 doubled, then one more), a part that leaves it alone and a type with no part
    /// keep vanilla's. The mob they are told of is resident, so the first part reads it.
    #[test]
    #[ignore = "daily"]
    fn entity_parts_compose_on_the_spawn_cluster_size() {
        use crate::game::native_entity_refs::tests::with_game;
        let entries = vec![mod_api::ModEntry::new("clusters", Box::new(ClusterMod))];
        mod_platform::testing::with_mods(entries.into(), || {
            with_game(|game| {
                game.with_turn(|game, lp| {
                    game.resolve_parts(lp).unwrap();
                    let ids: Vec<(&str, u32)> =
                        ["minecraft:zombie", "minecraft:skeleton", "minecraft:cow"]
                            .into_iter()
                            .map(|kind| {
                                let id = game
                                    .spawn_mob(
                                        lp,
                                        kind,
                                        [8.5, 64.0, 8.5],
                                        false,
                                        sunrise_gameplay_common::game::creatures::SpawnSite::Plain,
                                    )
                                    .unwrap();
                                (kind, id)
                            })
                            .collect();
                    let game: &crate::game::ServerGame<'_> = game;
                    let ask = |kind: &str| {
                        let (_, id) = ids.iter().find(|(k, _)| *k == kind).unwrap();
                        let mob = mod_api::MobRef::new(mod_api::EntityRef::new(
                            game.lend_epoch(),
                            EntityId::new(*id).unwrap(),
                            mod_api::Incarnation::ENTITY,
                        ));
                        game.spawn_cluster_size(lp, mob, kind, 4)
                    };
                    assert_eq!(ask("minecraft:zombie"), 9);
                    assert_eq!(ask("minecraft:skeleton"), 4);
                    assert_eq!(ask("minecraft:cow"), 4);
                });
            })
        });
    }

    #[test]
    #[ignore = "daily"]
    fn entity_parts_answer_the_spawn_cluster_size() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game};
        if run_fresh_cases(
            "game::server_side::natural_spawning::tests::entity_parts_answer_the_spawn_cluster_size",
            SPAWN_CLUSTER_CASE,
            &["valid", "reject", "move", "unwind"],
        ) {
            return;
        }
        let entries = vec![
            mod_api::ModEntry::new("clusters", Box::new(ClusterMod)),
            mod_api::ModEntry::new("sulfur-cubes", Box::new(SulfurCubesOnly)),
        ];
        mod_platform::__private::install(entries.into());
        sunrise_gameplay_common::game::api_values::install_parts(&[mod_api::ModEntry::new(
            "clusters",
            Box::new(ClusterMod),
        )])
        .unwrap();
        with_game(|game| {
            game.with_turn(|game, lp| {
                game.resolve_parts(lp).unwrap();
                spawn_check_world(game, lp, Vec3::new(0.5, 64.0, 0.5));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                for x in 32..48 {
                    for z in 32..48 {
                        lp.common.lv.world.set(x, 63, z, stone).unwrap();
                    }
                }
                let mut random = LevelRandom::for_level(LegacyRandom::new(42));
                let (mut cluster, mut state, candidate, spawn) = {
                    let at = game.at_ref(lp);
                    at.with_natural_level(|level| {
                        let players = vec![SpawnPlayer {
                            position: [0.5, 64.0, 0.5],
                            spectator: false,
                        }];
                        let mut state = SpawnState::new(level, 289, players, &[], |_, _| true);
                        let mut cluster = SpawnCluster::new(
                            level,
                            &mut state,
                            Category::Monster,
                            (2, 2),
                            [40, 64, 40],
                        )
                        .unwrap();
                        let candidate = cluster
                            .next_candidate(level, &mut random, &mut state, &mut |_| {})
                            .unwrap();
                        let mob = level
                            .finalize_spawned(&*lp, &cluster.request(candidate), &mut random)
                            .unwrap();
                        (cluster, state, candidate, mob)
                    })
                };
                let case = std::env::var(SPAWN_CLUSTER_CASE).unwrap();
                if case == "unwind" {
                    let first = game.server.next_entity + 1;
                    let mut spawn = spawn;
                    spawn.made = ["minecraft:cow", "minecraft:pig"]
                        .into_iter()
                        .enumerate()
                        .map(|(index, name)| {
                            let kind = game.res.mob_types().get(name).unwrap().clone();
                            let id = EntityId::new(u32::MAX - 1 - index as u32).unwrap();
                            MadeBody {
                                body: NewMob::living(id, kind, Vec3::ZERO, 0.0).unwrap(),
                                rides_primary: true,
                            }
                        })
                        .collect();
                    use crate::game::pending_births::escaping_fault::{self, At};
                    escaping_fault::expect(At::Admission, first, || {
                        complete_spawn(game, lp, &mut cluster, candidate, spawn, &mut state);
                    });
                    assert_eq!(
                        JOINED_CANDIDATE.load(std::sync::atomic::Ordering::Relaxed),
                        first,
                        "primary reached its join listener before the engine fault"
                    );
                    game.native_joins_flush(lp, false, 0);
                    assert!(
                        lp.common
                            .lv
                            .bodies
                            .mobs
                            .iter()
                            .filter_map(|(key, _)| lp.common.lv.store.base(key))
                            .all(|base| !(first..=first + 2).contains(&base.id.get()))
                    );
                    assert!(game.server.natural_admission.is_none());
                    return;
                }
                complete_spawn(game, lp, &mut cluster, candidate, spawn, &mut state);
                let id = JOINED_CANDIDATE.load(std::sync::atomic::Ordering::Relaxed);
                assert_ne!(id, 0);
                assert_eq!(mob_resident(lp, id), case == "valid");
                if case == "move" {
                    let moved = game
                        .server
                        .levels
                        .0
                        .home(Dim::Nether)
                        .map(|l| &*l.common)
                        .unwrap();
                    assert!(moved.bodies.mobs.iter().any(|(key, m)| {
                        let Some(base) = moved.store.base(key) else {
                            return false;
                        };
                        let at = base.position();
                        m.species() == Species::SulfurCube
                            && base.id.get() != id
                            && [at.x, at.y, at.z] == JOINED_POSITION
                    }));
                }
                assert_eq!(
                    CLUSTER_QUERIES.load(std::sync::atomic::Ordering::Relaxed),
                    1
                );
                assert_eq!(state.counts().1.into_iter().sum::<i32>(), 1);
                assert!(
                    game.at_ref(lp).with_natural_level(|level| {
                        cluster
                            .next_candidate(level, &mut random, &mut state, &mut |_| {})
                            .is_none()
                    }),
                    "the live candidate's part limits the cluster to one"
                );
            });
        });
    }

    const SILVERFISH: &str = "minecraft:silverfish";
    const MOVED_PLAYER: [f64; 3] = [42.5, 64.0, 38.5];
    const RESUMPTION_PLAYER: u32 = 10;
    struct SilverfishPack {
        move_player: bool,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for SilverfishPack {
        fn potential_spawns(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::PotentialSpawnsEvent<'_>,
        ) -> mod_api::Flow {
            if event.category == "monster" {
                *event.entries = vec![SpawnEntry {
                    entity: SILVERFISH.into(),
                    weight: 1,
                    min: 4,
                    max: 4,
                    constant: true,
                }];
            }
            mod_api::Flow::Continue
        }

        fn entity_join_level(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::EntityJoinLevelEvent<'_>,
        ) -> mod_api::Flow {
            if self.move_player && event.kind == SILVERFISH {
                let player = host.entity(RESUMPTION_PLAYER).unwrap();
                assert!(player.teleport_to(host, MOVED_PLAYER, None));
            }
            mod_api::Flow::Continue
        }
    }

    #[test]
    #[ignore = "daily"]
    fn resuming_the_natural_spawn_pass_keeps_the_constructor_streams() {
        use crate::game::native_entity_refs::tests::{
            bind_local_player, run_fresh_cases, with_game,
        };
        if run_fresh_cases(
            &format!(
                "{}::resuming_the_natural_spawn_pass_keeps_the_constructor_streams",
                module_path!().split_once("::").unwrap().1
            ),
            "SUNRISE_TEST_SEEDS",
            &["1"],
        ) {
            return;
        }
        // Independent Java LCG calculation from NaturalSpawner.getRandomPosWithin and
        // spawnCategoryForPosition: seed 1099 starts at (42, 64, 38). This pack picks
        // one weighted entry and its constant count. Every silverfish passes the
        // stone-floor predicate without drawing, then consumes one level yaw and
        // Mob.finalizeSpawn's two doubles and one float. The per-mob states after
        // construction are the wrapping uniquifier steps from 12345 (nextLong
        // twice for Entity.<init>'s UUID and nextFloat for LivingEntity.<init>'s yaw).
        const EXPECTED: [([f64; 3], u32, u64); 4] = [
            ([44.5, 64.0, 37.5], 0x42bb_ed1c, 0xb901_cbf7_095f),
            ([48.5, 64.0, 39.5], 0x4397_91e0, 0x1965_53db_d76b),
            ([45.5, 64.0, 40.5], 0x430f_0a9a, 0xca79_aeb8_d527),
            ([45.5, 64.0, 38.5], 0x42cd_912f, 0x287f_9289_3a33),
        ];
        for move_player in [false, true] {
            let mods = vec![mod_api::ModEntry::new(
                "silverfish-pack",
                Box::new(SilverfishPack { move_player }),
            )];
            mod_platform::testing::with_mods(mods.into(), || {
                with_game(|game| {
                    game.with_turn(|game, lp| {
                        let player = [0.5, 64.0, 0.5];
                        spawn_check_world(game, lp, Vec3::new(player[0], player[1], player[2]));
                        bind_local_player(game, lp, RESUMPTION_PLAYER, 10);
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        for x in 24..64 {
                            for z in 24..64 {
                                lp.common.lv.world.set(x, 63, z, stone).unwrap();
                            }
                        }
                        let players = vec![SpawnPlayer {
                            position: player,
                            spectator: false,
                        }];
                        let mut state = game.at_ref(lp).with_natural_level(|level| {
                            SpawnState::new(level, 289, players, &[], |_, _| true)
                        });
                        let mut scratch = NaturalPassScratch::default();
                        scratch.players.refresh(lp, game);
                        *lp.common.lv.world.random.get_mut() =
                            LevelRandom::for_level(LegacyRandom::new(1099));
                        sunrise_level::random_source::set_thread_uniquifier(12345).unwrap();
                        let dim = lp.common.lv.dim();
                        let id = LevelId::loaded(lp, game, dim).expect("the level is loaded");
                        let mut scope =
                            LevelLoanScope::<RandomLoan>::open(&mut *game, &mut *lp, id)
                                .expect("the level random lends");
                        let ran = crate::game::ServerGame::run_natural_spawn_pass(
                            &mut scope,
                            &[Category::Monster],
                            std::iter::once((2, 2)),
                            &mut state,
                            &mut scratch,
                        );
                        let settled = scope.finish();
                        ran.and(settled).expect("the pass settles the level random");
                        let lv = &lp.common.lv;
                        let mut spawned: Vec<_> = lv
                            .bodies
                            .mobs
                            .iter()
                            .filter(|(_, mob)| mob.kind.id == SILVERFISH)
                            .filter_map(|(key, mob)| {
                                let base = lv.store.base(key)?;
                                let at = base.position();
                                let state = mob.random.state();
                                Some((base.id.get(), [at.x, at.y, at.z], base.yaw.to_bits(), state))
                            })
                            .collect();
                        spawned.sort_by_key(|spawned| spawned.0);
                        let actual: Vec<_> = spawned
                            .into_iter()
                            .map(|(_, at, yaw, state)| (at, yaw, state))
                            .collect();
                        if move_player {
                            let pos = lp.common.pl.player.as_ref().unwrap().position;
                            assert_eq!([pos.x, pos.y, pos.z], MOVED_PLAYER);
                            // The join moved the player before the next search: every remaining
                            // attempt is within 24 blocks and only consumes the offsets.
                            assert_eq!(actual, EXPECTED[..1]);
                            assert_eq!(lp.common.lv.world.random.get_mut().next_int(), 260_227_472);
                        } else {
                            assert_eq!(actual, EXPECTED);
                            assert_eq!(lp.common.lv.world.random.get_mut().next_int(), 273_362_771);
                        }
                    });
                })
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn with_natural_level_restores_scratch_on_unwind_and_refreshes_metadata() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_sim::mobs::spawner::SpawnerLevel as _;
        with_game(|game| {
            game.with_turn(|game, lp| {
                let pos = Vec3::new(4.5, 64.0, 6.5);
                spawn_check_world(game, lp, pos);

                let before = game.at_ref(lp).with_natural_level(|level| {
                    let players: Vec<_> = level
                        .players()
                        .iter()
                        .map(|p| (p.position, p.creative, p.spectator))
                        .collect();
                    let near = level.alive_player_near(4.5, 64.0, 6.5, 8.0);
                    (players, near)
                });
                assert_eq!(before.0, vec![(pos, false, false)]);
                assert!(before.1);

                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    game.at_ref(lp).with_natural_level(|_| {
                        panic!("intentional natural-level unwind");
                    });
                }));
                assert!(panicked.is_err());

                // Retained SearchPlayers backing survives unwind and refreshes with zero allocations.
                let mut search = game.server.search_players.take();
                assert!(search.players.capacity() > 0);
                assert!(search.nearest.capacity() > 0);
                let ((), refresh_allocs) =
                    sunrise_threads::allocation_count::measure(|| search.refresh(lp, game));
                game.server.search_players.set(search);
                assert_eq!(refresh_allocs, 0);

                let after = game.at_ref(lp).with_natural_level(|level| {
                    let first = &level.players()[0];
                    let near = level.alive_player_near(4.5, 64.0, 6.5, 8.0);
                    ((first.position, first.creative, first.spectator), near)
                });
                assert_eq!((vec![after.0], after.1), before);

                // Signed-zero coordinate transitions must refresh cached nearest_player_positions bits.
                lp.common.pl.player.as_mut().unwrap().position = Vec3::new(0.0, 64.0, 0.0);
                let pos_zero_bits = game
                    .at_ref(lp)
                    .with_natural_level(|level| level.nearest_player_positions()[0][0].to_bits());
                assert_eq!(pos_zero_bits, 0.0_f64.to_bits());
                lp.common.pl.player.as_mut().unwrap().position = Vec3::new(-0.0, 64.0, 0.0);
                let neg_zero_bits = game
                    .at_ref(lp)
                    .with_natural_level(|level| level.nearest_player_positions()[0][0].to_bits());
                assert_eq!(neg_zero_bits, (-0.0_f64).to_bits());
                lp.common.pl.player.as_mut().unwrap().position = pos;

                // Non-position metadata edits must be visible on the next refresh.
                lp.common.pl.mode = sunrise_command::args::GameMode::Creative;
                lp.common.pl.creative = true;
                let creative = game.at_ref(lp).with_natural_level(|level| {
                    level
                        .players()
                        .iter()
                        .map(|p| (p.position, p.creative, p.spectator))
                        .collect::<Vec<_>>()
                });
                assert_eq!(creative, vec![(pos, true, false)]);

                // `with_level_players` restores scratch on unwind and allocates nothing once warm.
                game.with_level_players(lp, |players| assert_eq!(players.len(), 1));
                let panicked_players =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        game.with_level_players(lp, |_| panic!("intentional players unwind"));
                    }));
                assert!(panicked_players.is_err());
                let (count, allocs) = sunrise_threads::allocation_count::measure(|| {
                    game.with_level_players(lp, |players| players.len())
                });
                assert_eq!(count, 1);
                assert_eq!(allocs, 0);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn mob_boxes_pool_matches_fresh_grid_and_supports_concurrent_loans() {
        use crate::game::native_entity_refs::tests::with_game;
        use sunrise_gameplay_common::game::CommonLevel;
        fn id_of(lv: &CommonLevel, key: EntityKey) -> u32 {
            lv.store.base(key).expect("the mob is resident").id.get()
        }
        fn sorted_ids(lv: &CommonLevel, keys: impl Iterator<Item = EntityKey>) -> Vec<u32> {
            let mut ids: Vec<u32> = keys.map(|key| id_of(lv, key)).collect();
            ids.sort_unstable();
            ids
        }
        fn live_oracle(lv: &CommonLevel, live: &[EntityKey], area: Aabb) -> Vec<u32> {
            let near = live
                .iter()
                .copied()
                .filter(|&key| lv.store.bounds(key).is_some_and(|b| b.intersects(area)));
            sorted_ids(lv, near)
        }
        fn near_ids(lv: &CommonLevel, near: impl Iterator<Item = MobBox>, area: Aabb) -> Vec<u32> {
            sorted_ids(
                lv,
                near.filter(|(_, b, _)| b.intersects(area))
                    .map(|(key, _, _)| key),
            )
        }
        fn fresh_grid(lv: &CommonLevel, live: &[EntityKey]) -> SeenGrid {
            let boxes = lv
                .bodies
                .mobs
                .iter()
                .filter(|(key, _)| live.contains(key))
                .filter_map(|(key, _)| lv.store.bounds(key));
            SeenGrid::new(boxes)
        }
        with_game(|game| {
            game.with_turn(|game, lp| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                let mut keys = Vec::new();
                for i in 0..40u32 {
                    let at = Vec3::new(f64::from(i % 8) * 3.0, 64.0, f64::from(i / 8) * 3.0);
                    let id = EntityId::new(1_000_000 + i).unwrap();
                    let NewMob {
                        base,
                        cold,
                        mob,
                        mut synced,
                        ..
                    } = NewMob::fresh(id, kind.clone(), at, 0.0).unwrap();
                    keys.push(
                        game.spawn_natural_body(lp, base, cold, mob, &mut synced, None)
                            .unwrap(),
                    );
                }
                for &key in keys.iter().step_by(7) {
                    discard_mob(game, lp, key);
                }
                let mut live: Vec<EntityKey> = keys
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| i % 7 != 0)
                    .map(|(_, &key)| key)
                    .collect();
                let pool = std::cell::Cell::new(MobBoxes::default());
                let near_pool = std::cell::Cell::new(Vec::<u32>::new());
                let area_a = Aabb::new(Vec3::new(0.0, 63.0, 0.0), Vec3::new(7.0, 66.0, 7.0));
                let area_b = Aabb::new(Vec3::new(9.0, 63.0, 6.0), Vec3::new(16.0, 66.0, 14.0));
                let huge = Aabb::new(
                    Vec3::new(f64::NEG_INFINITY, 0.0, 0.0),
                    Vec3::new(f64::INFINITY, 100.0, 100.0),
                );

                // Pass 1: linear scan through SCANNED_QUERIES, then pooled SeenGrid, concurrent loans, and fallback.
                {
                    let lv = &lp.common.lv;
                    let pooled = PooledMobBoxes::new(&pool);
                    let box_queries = std::cell::Cell::new(0);
                    for _ in 0..SCANNED_QUERIES {
                        let near = pooled.mobs_near(&box_queries, &near_pool, lv, area_a);
                        assert_eq!(near_ids(lv, near, area_a), live_oracle(lv, &live, area_a));
                        assert!(pooled.get().is_none());
                    }

                    // Crossing SCANNED_QUERIES lazily builds the grid and supports two concurrent loans.
                    let iter_a = pooled.mobs_near(&box_queries, &near_pool, lv, area_a);
                    let iter_b = pooled.mobs_near(&box_queries, &near_pool, lv, area_b);
                    let boxes = pooled.get().unwrap();
                    assert!(boxes.candidates(area_a, &mut Vec::new()));
                    boxes.grid.assert_same_projection(&fresh_grid(lv, &live));
                    assert_eq!(near_ids(lv, iter_a, area_a), live_oracle(lv, &live, area_a));
                    assert_eq!(near_ids(lv, iter_b, area_b), live_oracle(lv, &live, area_b));

                    // Unbounded areas fall back to every entry.
                    let iter_all = pooled.mobs_near(&box_queries, &near_pool, lv, huge);
                    assert!(!boxes.candidates(huge, &mut Vec::new()));
                    assert_eq!(
                        sorted_ids(lv, iter_all.map(|(key, _, _)| key)),
                        sorted_ids(lv, live.iter().copied())
                    );
                }

                // A short pass staying within SCANNED_QUERIES must not overwrite the returned warm pool.
                {
                    let lv = &lp.common.lv;
                    let short_pass = PooledMobBoxes::new(&pool);
                    let box_queries = std::cell::Cell::new(0);
                    let near = short_pass.mobs_near(&box_queries, &near_pool, lv, area_a);
                    assert_eq!(near_ids(lv, near, area_a), live_oracle(lv, &live, area_a));
                    assert!(short_pass.get().is_none());
                }

                // Pass 2 after a move, a removal and an arrival reuses pooled storage and matches the live oracle.
                game.ensure_host_store_scope(lp);
                let pin = game
                    .server
                    .levels
                    .0
                    .pin_lifetime(lp.common.lv.store.lifetime())
                    .expect("installed level lifetime is open");
                let _ = lp
                    .common
                    .lv
                    .store
                    .edit_server_direct(game.server.levels.0.directory_mut(), pin)
                    .set_position(ServerOccupant::Entity(keys[3]), Vec3::new(12.0, 64.0, 9.0));
                discard_mob(game, lp, keys[5]);
                live.retain(|&key| key != keys[5]);
                let id = EntityId::new(1_000_100).unwrap();
                let at = Vec3::new(6.0, 64.0, 6.0);
                let NewMob {
                    base,
                    cold,
                    mob,
                    mut synced,
                    ..
                } = NewMob::fresh(id, kind, at, 0.0).unwrap();
                live.push(
                    game.spawn_natural_body(lp, base, cold, mob, &mut synced, None)
                        .unwrap(),
                );
                let lv = &lp.common.lv;
                let pooled = PooledMobBoxes::new(&pool);
                let box_queries = std::cell::Cell::new(0);
                for _ in 0..SCANNED_QUERIES {
                    let near = pooled.mobs_near(&box_queries, &near_pool, lv, area_a);
                    assert_eq!(near_ids(lv, near, area_a), live_oracle(lv, &live, area_a));
                }
                let iter_a = pooled.mobs_near(&box_queries, &near_pool, lv, area_a);
                let iter_b = pooled.mobs_near(&box_queries, &near_pool, lv, area_b);
                assert_eq!(near_ids(lv, iter_a, area_a), live_oracle(lv, &live, area_a));
                assert_eq!(near_ids(lv, iter_b, area_b), live_oracle(lv, &live, area_b));
                pooled
                    .get()
                    .unwrap()
                    .grid
                    .assert_same_projection(&fresh_grid(lv, &live));
            });
        });
    }

    #[test]
    fn natural_spawn_pre_shuffle_transcript_matches_vanilla_distance_manager() {
        use std::collections::VecDeque;
        use sunrise_core::long_byte_open_map::Long2ByteOpenHashMap;
        use sunrise_core::position::{ChunkPos, SectionPos};
        use sunrise_sim::ticket_levels::{ChunkTickets, NaturalSpawnChunks, Sources};

        let mut spawn = NaturalSpawnChunks::new();
        spawn.add_player(SectionPos::new(0, 4, 0));
        let single: Vec<ChunkPos> = spawn.candidates().collect();
        assert_eq!(single.len(), 17 * 17);

        let mut reference = Long2ByteOpenHashMap::default();
        reference.set_default_return_value(10);
        let mut queue = VecDeque::new();
        reference.put(ChunkPos::new(0, 0).pack(), 0);
        queue.push_back((0i32, 0i32, 0i8));
        while let Some((cx, cz, level)) = queue.pop_front() {
            if level >= 8 {
                continue;
            }
            for ox in -1..=1 {
                for oz in -1..=1 {
                    if ox == 0 && oz == 0 {
                        continue;
                    }
                    let (nx, nz) = (cx + ox, cz + oz);
                    let key = ChunkPos::new(nx, nz).pack();
                    if reference.get(key) > level + 1 {
                        reference.put(key, level + 1);
                        queue.push_back((nx, nz, level + 1));
                    }
                }
            }
        }
        let expected_single: Vec<ChunkPos> = reference.keys().map(ChunkPos::unpack).collect();
        assert_eq!(single, expected_single);

        let mut single_sorted: Vec<(i32, i32)> = single.iter().map(|c| (c.x, c.z)).collect();
        single_sorted.sort_unstable();
        assert_ne!(
            single.iter().map(|c| (c.x, c.z)).collect::<Vec<_>>(),
            single_sorted
        );

        let mut tickets = ChunkTickets::default();
        let make_sources = |players: Vec<(i32, i32)>| {
            Some(Sources {
                players,
                view_distance: 8,
                simulation_distance: 6,
                ..Sources::default()
            })
        };
        tickets.update(make_sources(vec![(0, 0)]));
        assert_eq!(tickets.natural_spawn_chunk_count(), 17 * 17);
        tickets.update(make_sources(vec![(0, 0), (12, 0)]));
        assert_eq!(tickets.natural_spawn_chunk_count(), 493);
        spawn.add_player(SectionPos::new(12, 4, 0));
        assert_eq!(spawn.count(), 493);

        tickets.update(make_sources(vec![(1, 0)]));
        spawn.remove_player(SectionPos::new(0, 4, 0));
        spawn.add_player(SectionPos::new(1, 4, 0));
        spawn.remove_player(SectionPos::new(12, 4, 0));
        let moved: Vec<ChunkPos> = spawn.candidates().collect();
        let ticket_moved: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(moved.len(), 17 * 17);
        assert_eq!(moved, ticket_moved);

        let mut fresh = NaturalSpawnChunks::new();
        fresh.add_player(SectionPos::new(1, 4, 0));
        let fresh_order: Vec<ChunkPos> = fresh.candidates().collect();
        assert_eq!(fresh_order.len(), moved.len());
        assert_ne!(moved, fresh_order);

        let mut moved_sorted: Vec<(i32, i32)> = moved.iter().map(|c| (c.x, c.z)).collect();
        moved_sorted.sort_unstable();
        assert_ne!(
            moved.iter().map(|c| (c.x, c.z)).collect::<Vec<_>>(),
            moved_sorted
        );

        let pos = super::Vec3::new(24.0, 64.0, 8.0);
        let players = [super::LevelPlayer {
            uuid: 1,
            position: pos,
            bounds: super::Aabb::new(pos, pos),
            alive: true,
            creative: false,
            spectator: false,
        }];
        let mut scratch = super::SpawnScratch::default();
        scratch.collect(
            moved.iter().map(|c| (c.x, c.z)),
            &players,
            |_| false,
            |_| true,
        );
        let expected_filtered: Vec<(i32, i32)> = moved
            .iter()
            .map(|c| (c.x, c.z))
            .filter(|&c| super::close_enough_for_spawning(&players[0], c))
            .collect();
        assert!(!scratch.candidates.is_empty());
        assert!(scratch.candidates.len() < moved.len());
        assert_eq!(scratch.candidates, expected_filtered);
    }
}
