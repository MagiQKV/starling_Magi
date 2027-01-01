//! Which chunks tick, from the chunk tickets of `DistanceManager`.
//!
//! Every player holds two kinds of ticket:
//! - `PLAYER_LOADING` at level 31 (`ENTITY_TICKING`) on every chunk within
//!   the server's view distance (Chebyshev), from `PlayerTicketTracker`;
//! - `PLAYER_SIMULATION` at level `31 - simulationDistance` on its own chunk.
//!
//! A `/forceload`ed chunk holds a `FORCED` ticket at level 31 of both kinds.
//! An entity that came through a portal leaves a `PORTAL` ticket of radius 3
//! (`Entity.placePortalTicket`: level 30 of both kinds, for 300 ticks) on the
//! chunk it arrived in; it keeps that level running with no player in it.
//! A saved one comes back with the level and the ticks it had left.
//! The dragon fight holds a `DRAGON` ticket of radius 9 for as long as a player
//! watches it (`EnderDragonFight.tick`: level 24 of both kinds on the arena,
//! so its island ticks out to 7 chunks whatever the watcher's simulation
//! distance), and drops it when the last watcher goes.
//! A viewed area (#3716, `lan::viewed_levels`) is a ticket of its own, never a
//! player's: a `Loaded` one is `PLAYER_LOADING` alone, `FULL` (33) over its
//! square and no simulation; a `Ticking` one is `PLAYER_SIMULATION` too,
//! entity ticking (31) over its square, rising by one a ring outward.
//! Levels rise by one per chunk away from a ticket (`ChunkTracker`) and each
//! chunk takes the lowest. The loading level gives the chunk's
//! `FullChunkStatus` (`ChunkLevel.fullStatus`: 31 entity ticking, 32 block
//! ticking, 33 full) and the simulation level gives what
//! `inEntityTickingRange` (31 or less) and `inBlockTickingRange` (32 or less)
//! answer. Vanilla needs both:
//! - entities tick where both levels are entity ticking (`ServerLevel.tick`,
//!   and `EntityTickList` holds only the entities of entity-ticking chunks);
//! - random ticks run in the simulation tracker's entity-ticking chunks that
//!   have a ticking chunk (`ChunkMap.forEachBlockTickingChunk`);
//! - scheduled ticks, block events and block entities run where both are
//!   block ticking (`isPositionTickingWithEntitiesLoaded`,
//!   `shouldTickBlocksAt`, `LevelChunk.isTicking`).
//!
//! Whoever the players are (the local player, LAN guests, a dedicated
//! server's players), they count the same.
use crate::fast_hash::FxHashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_core::long_byte_open_map::Long2ByteOpenHashMap;
use sunrise_core::position::{ChunkPos, SectionPos};

/// `ChunkLevel`'s levels.
pub const ENTITY_TICKING: u8 = 31;
pub const BLOCK_TICKING: u8 = 32;
/// `ChunkLevel.FULL_CHUNK_LEVEL`: loaded, and no longer ticking.
pub const FULL: u8 = BLOCK_TICKING + 1;
/// The hook's existing not-FULL value, and lack of a simulation ticket.
pub const UNLOADED: u8 = FULL + 1;
/// `ChunkLevel.RADIUS_AROUND_FULL_CHUNK`: `ChunkPyramid.GENERATION_PYRAMID`'s
/// FULL accumulated dependencies, including the extra rings for terrain,
/// features and light past the eight `STRUCTURE_STARTS` dependencies.
const GENERATION_HALO: i32 = 11;
/// `ChunkLevel.MAX_LEVEL + 1` means no loading holder at all.
const NO_HOLDER: u8 = FULL + GENERATION_HALO as u8 + 1;
const NONE: (u8, u8) = (NO_HOLDER, UNLOADED);

/// `TicketType.PORTAL`'s timeout, in ticks.
const PORTAL_TIMEOUT: i64 = 300;
/// `Entity.placePortalTicket`'s radius: the ticket's level is `FULL` (33)
/// minus it.
const PORTAL_RADIUS: i32 = 3;
const PORTAL_LEVEL: i32 = FULL as i32 - PORTAL_RADIUS;
/// `PrepareSpawnTask.Preparing.tick`: FULL out to three chunks from the spawn.
pub const PLAYER_SPAWN_RADIUS: i32 = 3;

/// Loading-only tickets used by `PlayerSpawnFinder` and `PrepareSpawnTask`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnTicketKind {
    Search,
    Player,
}
impl SpawnTicketKind {
    fn radius(self) -> i32 {
        match self {
            Self::Search => 0,
            Self::Player => PLAYER_SPAWN_RADIUS,
        }
    }

    /// `TicketType.SPAWN_SEARCH` and `TicketType.PLAYER_SPAWN`.
    fn timeout(self) -> i64 {
        match self {
            Self::Search => 1,
            Self::Player => 20,
        }
    }
}

/// One `(chunk, kind)` row, live while a preparation lease or the regular placement timeout still contributes to it.
#[derive(Clone, Debug)]
struct SpawnTicket {
    chunk: (i32, i32),
    kind: SpawnTicketKind,
    /// The prepared joins holding the row, in the order they took it.
    leases: Vec<u64>,
    /// Ticks the leases' last refresh has left; the leases lapse together when it runs out.
    lease_ticks_left: i64,
    /// `TicketStorage.addTicketWithRadius`'s own timeout: the placement contributor, `None` while none holds the row.
    regular_ticks_left: Option<i64>,
}

impl SpawnTicket {
    fn contributes(&self) -> bool {
        !self.leases.is_empty() || self.regular_ticks_left.is_some()
    }
}

/// `EnderDragonFight.tick`'s radius on the arena it holds a ticket on:
/// `addTicketWithRadius(TicketType.DRAGON, new ChunkPos(0, 0), 9)`, whose level
/// is `FULL` (33) minus the radius.
const ARENA_RADIUS: i32 = 9;
const ARENA_LEVEL: i32 = FULL as i32 - ARENA_RADIUS;

/// The tickets of one level: where its players are, its forced chunks, its
/// portal tickets, the dragon fight's arena while a player watches it, and the
/// server's view and simulation distances.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    /// The players' chunks: [`ChunkTickets::update_occupied`] fills it from its seats.
    pub players: Vec<(i32, i32)>,
    pub forced: Vec<(i32, i32)>,
    /// Each `PORTAL` ticket's chunk and level.
    pub portal: Vec<((i32, i32), i32)>,
    /// Loading-only spawn tickets, as `(center, radius)`.
    pub spawn: Vec<((i32, i32), i32)>,
    /// The arena the dragon fight holds a `TicketType.DRAGON` ticket on while
    /// its boss bar has a watcher (`EnderDragonFight.tick`), `None` once none
    /// has (its `removeTicketWithRadius`).
    pub dragon: Option<(i32, i32)>,
    /// The viewed areas' tickets (#3716): never in `players` or `forced`.
    pub viewed: Vec<ViewedTicket>,
    pub view_distance: i32,
    pub simulation_distance: i32,
}

/// A viewed area's ticket: the chunks within `radius` of `center`, loaded only, or ticking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewedTicket {
    pub center: (i32, i32),
    pub radius: i32,
    pub ticking: bool,
}

impl ViewedTicket {
    /// How far from its centre it lowers a level: a `Ticking` area's block-ticking ring, and its
    /// `FULL` ring while the changes are recorded, past its square.
    fn reach(&self, recording: bool) -> i32 {
        if self.ticking {
            self.radius + 1 + i32::from(recording)
        } else {
            self.radius
        }
    }
    /// The (loading, simulation) level it gives a chunk `d` chunks (Chebyshev) from its centre.
    fn level(&self, d: i32) -> (i32, i32) {
        if self.ticking {
            let level = i32::from(ENTITY_TICKING) + (d - self.radius).max(0);
            (level, level)
        } else {
            (i32::from(FULL), i32::from(UNLOADED))
        }
    }
}

/// Each chunk's (loading, simulation) level, for the chunks where either is
/// block ticking or lower; `None` ticks everywhere (a game with no server and
/// no player: the headless fixtures). With them sits the box
/// `(min_x, min_z, max_x, max_z)` that holds every chunk that can random tick,
/// so a scan of the residents need not ask each one of them.
#[derive(Clone, Default)]
pub struct Levels(
    Option<Arc<Map>>,
    Option<(i32, i32, i32, i32)>,
    Option<Arc<[(i32, i32)]>>,
    u64,
);

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// A revision no other map of levels in this process has taken (`Levels::revision`).
fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

/// The levels by chunk: a grid over the tickets' bounding box while it is
/// small (players near each other, the usual case), sparse 16×16 tiles otherwise.
/// Every block entity, mob and ticking chunk asks each tick. Tiling also avoids
/// hashing every chunk when a player crossing a chunk boundary rebuilds the map.
enum Map {
    Grid {
        x0: i32,
        z0: i32,
        width: u32,
        depth: u32,
        cells: Box<[(u8, u8)]>,
    },
    #[cfg(test)]
    Sparse(FxHashMap<(i32, i32), (u8, u8)>),
    Tiled(Tiled),
}

/// The largest grid, in chunks: 1 MiB of levels, a box 724 chunks wide.
const GRID_CELLS: u64 = 1 << 19;

impl Map {
    fn get(&self, x: i32, z: i32) -> (u8, u8) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                depth,
                cells,
            } => {
                let (dx, dz) = (x.wrapping_sub(*x0) as u32, z.wrapping_sub(*z0) as u32);
                if dx < *width && dz < *depth {
                    cells[(dz * width + dx) as usize]
                } else {
                    NONE
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => map.get(&(x, z)).copied().unwrap_or(NONE),
            Self::Tiled(map) => map.get(x, z),
        }
    }
    #[cfg(test)]
    fn random_tick_keys(&self) -> Arc<[(i32, i32)]> {
        let mut raw = Vec::new();
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                depth,
                cells,
            } => {
                let (w, d) = (*width as usize, *depth as usize);
                for dx in 0..w {
                    let x = x0.wrapping_add(dx as i32);
                    for dz in 0..d {
                        let (loading, sim) = cells[dz * w + dx];
                        if loading <= BLOCK_TICKING && sim <= ENTITY_TICKING {
                            raw.push((x, z0.wrapping_add(dz as i32)));
                        }
                    }
                }
            }
            Self::Sparse(map) => {
                // ORDER-FREE: sorted into canonical input order before fastutil insertion.
                for (&(x, z), &(loading, sim)) in map {
                    if loading <= BLOCK_TICKING && sim <= ENTITY_TICKING {
                        raw.push((x, z));
                    }
                }
                raw.sort_unstable();
            }
            Self::Tiled(Tiled(tiles)) => {
                for (&(tx, tz), tile) in tiles {
                    for (i, &(loading, sim)) in tile.iter().enumerate() {
                        if loading <= BLOCK_TICKING && sim <= ENTITY_TICKING {
                            raw.push((tx * 16 + (i as i32 & 15), tz * 16 + (i as i32 >> 4)));
                        }
                    }
                }
                raw.sort_unstable();
            }
        }
        // ORDER: SimulationChunkTracker.chunks
        let mut ordered = sunrise_core::long_open_set::LongOpenHashSet::default();
        for (x, z) in raw {
            ordered.add(ChunkPos::new(x, z).pack());
        }
        Arc::from(
            ordered
                .iter()
                .map(|packed| {
                    let pos = ChunkPos::unpack(packed);
                    (pos.x, pos.z)
                })
                .collect::<Vec<_>>(),
        )
    }
    /// Each chunk whose loading level is `FULL` or better, with that level.
    fn for_each_loaded(&self, mut visit: impl FnMut(i32, i32, u8)) {
        match self {
            Self::Grid {
                x0,
                z0,
                width,
                cells,
                ..
            } => {
                for (i, &(loading, _)) in cells.iter().enumerate() {
                    if loading < UNLOADED {
                        let (dx, dz) = (i as u32 % width, i as u32 / width);
                        visit(
                            x0.wrapping_add(dx as i32),
                            z0.wrapping_add(dz as i32),
                            loading,
                        );
                    }
                }
            }
            #[cfg(test)]
            Self::Sparse(map) => {
                for (&(x, z), &(loading, _)) in map {
                    if loading < UNLOADED {
                        visit(x, z, loading);
                    }
                }
            }
            Self::Tiled(Tiled(tiles)) => {
                for (&(tx, tz), tile) in tiles {
                    for (i, &(loading, _)) in tile.iter().enumerate() {
                        if loading < UNLOADED {
                            visit(
                                tx * 16 + (i as i32 & 15),
                                tz * 16 + (i as i32 >> 4),
                                loading,
                            );
                        }
                    }
                }
            }
        }
    }
}

/// A chunk's ticket level changing (`ChunkTicketLevelUpdatedEvent`), on
/// `ChunkLevel`'s scale: `ENTITY_TICKING` and lower tick, `BLOCK_TICKING`
/// runs blocks only, `FULL` is loaded and still, and `UNLOADED` is where no
/// ticket reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelChange {
    /// Chunk coordinates.
    pub chunk: (i32, i32),
    pub old: u8,
    pub new: u8,
}

/// The chunks whose loading level differs between two maps (`None`: no
/// tickets, every chunk unloaded), by chunk.
fn level_changes(old: Option<&Map>, new: Option<&Map>) -> Vec<LevelChange> {
    let level = |map: Option<&Map>, x, z| map.map_or(UNLOADED, |m| m.get(x, z).0.min(UNLOADED));
    let mut changes = Vec::new();
    if let Some(old) = old {
        old.for_each_loaded(|x, z, was| {
            let now = level(new, x, z);
            if now != was {
                changes.push(LevelChange {
                    chunk: (x, z),
                    old: was,
                    new: now,
                });
            }
        });
    }
    if let Some(new) = new {
        new.for_each_loaded(|x, z, now| {
            // A chunk the old map held was compared above.
            if level(old, x, z) == UNLOADED {
                changes.push(LevelChange {
                    chunk: (x, z),
                    old: UNLOADED,
                    new: now,
                });
            }
        });
    }
    changes.sort_unstable_by_key(|change| change.chunk);
    changes
}

type Tile = Box<[(u8, u8); 256]>;

/// Sparse tiles keep each nearby run of levels contiguous. Construction hashes
/// once per intersecting tile rather than once per chunk of every ticket.
struct Tiled(FxHashMap<(i32, i32), Tile>);
impl Tiled {
    /// The same levels as the grid, for tickets too far apart for one.
    fn new(s: &Sources, recording: bool) -> Self {
        // LOOKUP
        let mut map = Self(FxHashMap::default());
        let (view, sim, reach) = reach(s, recording);
        for &p in &s.players {
            map.add(p, reach, i32::from(ENTITY_TICKING), view, sim);
        }
        for &p in &s.forced {
            map.add(
                p,
                1 + i32::from(recording),
                i32::from(ENTITY_TICKING),
                0,
                i32::from(ENTITY_TICKING),
            );
        }
        for &(p, level) in &s.portal {
            map.add(p, ticket_radius(level, recording), level, 0, level);
        }
        for &(center, radius) in &s.spawn {
            map.add(
                center,
                radius + GENERATION_HALO,
                i32::from(FULL) - radius,
                0,
                i32::from(UNLOADED),
            );
        }
        if let Some(arena) = s.dragon {
            map.add(
                arena,
                ARENA_RADIUS - i32::from(!recording),
                ARENA_LEVEL,
                0,
                ARENA_LEVEL,
            );
        }
        for t in &s.viewed {
            map.add_with(t.center, t.reach(recording), |d| t.level(d));
        }
        map
    }
    fn get(&self, x: i32, z: i32) -> (u8, u8) {
        self.0
            .get(&(x >> 4, z >> 4))
            .map_or(NONE, |tile| tile[((z & 15) * 16 + (x & 15)) as usize])
    }
    /// Lower each cell to the minimum of its level and the source plus distance;
    /// loading stays flat within the view distance.
    fn add(&mut self, p: (i32, i32), r: i32, loading: i32, flat: i32, sim: i32) {
        self.add_with(p, r, |d| (loading + (d - flat).max(0), sim + d));
    }
    /// Lower each cell within `r` of `(px, pz)` to the minimum of its levels and `level` at its
    /// distance.
    fn add_with(&mut self, (px, pz): (i32, i32), r: i32, level: impl Fn(i32) -> (i32, i32)) {
        let (x0, z0, x1, z1) = (px - r, pz - r, px + r, pz + r);
        for tz in z0 >> 4..=z1 >> 4 {
            for tx in x0 >> 4..=x1 >> 4 {
                let tile = self
                    .0
                    .entry((tx, tz))
                    .or_insert_with(|| Box::new([NONE; 256]));
                let (bx, bz) = (tx * 16, tz * 16);
                for z in z0.max(bz)..=z1.min(bz + 15) {
                    for x in x0.max(bx)..=x1.min(bx + 15) {
                        let (loading, sim) = level((x - px).abs().max((z - pz).abs()));
                        let e = &mut tile[((z - bz) * 16 + (x - bx)) as usize];
                        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
                        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
                    }
                }
            }
        }
    }
}

impl Levels {
    /// Chunk coordinates.
    fn get(&self, x: i32, z: i32) -> Option<(u8, u8)> {
        Some(self.0.as_ref()?.get(x, z))
    }
    /// `DistanceManager.inEntityTickingRange`, in an entity-ticking chunk:
    /// where entities tick.
    pub fn entity_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= ENTITY_TICKING && s <= ENTITY_TICKING)
    }
    /// `DistanceManager.inEntityTickingRange` alone: the simulation level,
    /// whatever the chunk's own status. `ChunkMap.tick` sends an entity's
    /// changes there only (or when it changed section or needs sync).
    pub fn in_entity_ticking_range(&self, x: i32, z: i32) -> bool {
        self.get(x, z).is_none_or(|(_, s)| s <= ENTITY_TICKING)
    }
    /// `inBlockTickingRange` in a block-ticking chunk: where scheduled ticks,
    /// block events and block entities run.
    pub fn block_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= BLOCK_TICKING && s <= BLOCK_TICKING)
    }
    /// `inEntityTickingRange` in a block-ticking chunk: where random ticks run.
    pub fn random_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(l, s)| l <= BLOCK_TICKING && s <= ENTITY_TICKING)
    }
    /// The box that holds every chunk `random_ticking` can answer for, or
    /// `None` with no tickets at all, where it ticks everywhere. A box whose
    /// minimum is past its maximum holds nothing: the tickets hold no player,
    /// no forced chunk and no `PORTAL` one, so nothing random ticks.
    pub fn random_tick_bounds(&self) -> Option<(i32, i32, i32, i32)> {
        self.1
    }
    /// Random-ticking chunk coordinates in `SimulationChunkTracker` fastutil order, or `None` without tickets.
    pub fn random_tick_keys(&self) -> Option<&[(i32, i32)]> {
        self.2.as_deref()
    }
    /// The loading track has `FullChunkStatus.ENTITY_TICKING`, independently
    /// of whether the simulation tracker also permits entities to tick.
    pub fn loaded_entity_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z)
            .is_none_or(|(loading, _)| loading <= ENTITY_TICKING)
    }
    /// `ChunkHolder.getFullStatus` is at least `FULL` (loading level `<= 33`).
    #[inline]
    pub fn loaded_full(&self, x: i32, z: i32) -> bool {
        self.get(x, z).is_none_or(|(l, _)| l <= FULL)
    }
    /// `ChunkHolder.getFullStatus` is block ticking or more: the chunk's
    /// ticking future can complete (its saved ticks unpack then).
    #[inline]
    pub fn loaded_ticking(&self, x: i32, z: i32) -> bool {
        self.get(x, z).is_none_or(|(l, _)| l <= BLOCK_TICKING)
    }
    /// The same as [`Self::entity_ticking`] at a block position.
    pub fn entity_ticking_at(&self, x: i32, z: i32) -> bool {
        self.entity_ticking(x >> 4, z >> 4)
    }
    /// The same as [`Self::block_ticking`] at a block position.
    pub fn block_ticking_at(&self, x: i32, z: i32) -> bool {
        self.block_ticking(x >> 4, z >> 4)
    }
    /// Equal for two values only if every answer above is (0: no tickets, ticking everywhere).
    pub fn revision(&self) -> u64 {
        self.3
    }
}

const INVALID_CHUNK_POS: i64 = ChunkPos::new(1_875_066, 1_875_066).pack();
const NO_COMPUTED_LEVEL: i32 = 255;
const FIFO_NONE: usize = usize::MAX;

#[derive(Clone, Copy, Debug)]
struct FifoNode {
    value: i64,
    prev: usize,
    next: usize,
}

#[derive(Clone, Debug)]
struct LongFifoSet {
    nodes: Vec<FifoNode>,
    free: Vec<usize>,
    head: usize,
    tail: usize,
    // LOOKUP
    by_key: FxHashMap<i64, usize>,
}

impl Default for LongFifoSet {
    fn default() -> Self {
        Self::new()
    }
}

impl LongFifoSet {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            head: FIFO_NONE,
            tail: FIFO_NONE,
            by_key: FxHashMap::default(),
        }
    }

    fn is_empty(&self) -> bool {
        self.head == FIFO_NONE
    }

    fn insert(&mut self, key: i64) -> bool {
        if self.by_key.contains_key(&key) {
            return false;
        }
        let node = FifoNode {
            value: key,
            prev: self.tail,
            next: FIFO_NONE,
        };
        let slot = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = node;
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(node);
            slot
        };
        if self.tail != FIFO_NONE {
            self.nodes[self.tail].next = slot;
        } else {
            self.head = slot;
        }
        self.tail = slot;
        self.by_key.insert(key, slot);
        true
    }

    fn unlink(&mut self, slot: usize) {
        let prev = self.nodes[slot].prev;
        let next = self.nodes[slot].next;
        if prev != FIFO_NONE {
            self.nodes[prev].next = next;
        } else {
            self.head = next;
        }
        if next != FIFO_NONE {
            self.nodes[next].prev = prev;
        } else {
            self.tail = prev;
        }
    }

    fn remove(&mut self, key: i64) -> bool {
        let Some(slot) = self.by_key.remove(&key) else {
            return false;
        };
        self.unlink(slot);
        self.free.push(slot);
        true
    }

    fn pop_front(&mut self) -> Option<i64> {
        let slot = self.head;
        if slot == FIFO_NONE {
            return None;
        }
        let key = self.nodes[slot].value;
        self.unlink(slot);
        self.by_key.remove(&key);
        self.free.push(slot);
        Some(key)
    }
}

#[derive(Clone, Debug)]
struct LeveledPriorityQueue {
    level_count: usize,
    queues: Vec<LongFifoSet>,
    first_queued_level: usize,
}

impl LeveledPriorityQueue {
    fn new(level_count: usize) -> Self {
        Self {
            level_count,
            queues: (0..level_count).map(|_| LongFifoSet::new()).collect(),
            first_queued_level: level_count,
        }
    }

    fn is_empty(&self) -> bool {
        self.first_queued_level >= self.level_count
    }

    fn remove_first(&mut self) -> i64 {
        let queue = &mut self.queues[self.first_queued_level];
        let result = queue.pop_front().expect("non-empty leveled priority queue");
        if queue.is_empty() {
            self.check_first_queued_level(self.level_count);
        }
        result
    }

    fn dequeue(&mut self, node: i64, key: usize, upper_bound: usize) {
        let queue = &mut self.queues[key];
        queue.remove(node);
        if queue.is_empty() && self.first_queued_level == key {
            self.check_first_queued_level(upper_bound);
        }
    }

    fn enqueue(&mut self, node: i64, key: usize) {
        self.queues[key].insert(node);
        if self.first_queued_level > key {
            self.first_queued_level = key;
        }
    }

    fn check_first_queued_level(&mut self, upper_bound: usize) {
        let old = self.first_queued_level;
        self.first_queued_level = upper_bound;
        if let Some((i, _)) = self
            .queues
            .iter()
            .enumerate()
            .take(upper_bound)
            .skip(old + 1)
            .find(|(_, queue)| !queue.is_empty())
        {
            self.first_queued_level = i;
        }
    }
}

struct EdgeCheck {
    from: i64,
    to: i64,
    new_level_from: i32,
    level_to: i32,
    old_computed: i32,
    only_decreased: bool,
}

struct GraphRead<'a, F> {
    // ORDER: DistanceManager.FixedPlayerDistanceChunkTracker.chunks
    chunks: &'a Long2ByteOpenHashMap,
    source_level: &'a F,
}

#[derive(Clone, Debug)]
struct ChunkGraph {
    level_count: i32,
    priority_queue: LeveledPriorityQueue,
    // LOOKUP
    computed_levels: FxHashMap<i64, u8>,
}

fn set_chunk_level(chunks: &mut Long2ByteOpenHashMap, node: i64, level: i32, max_level: i32) {
    if level >= max_level {
        chunks.remove(node);
    } else {
        chunks.put(node, level as i8);
    }
}

impl ChunkGraph {
    fn new(level_count: i32) -> Self {
        Self {
            level_count,
            priority_queue: LeveledPriorityQueue::new(level_count as usize),
            computed_levels: FxHashMap::default(),
        }
    }

    fn calculate_priority(&self, level: i32, computed: i32) -> usize {
        level.min(computed).min(self.level_count - 1) as usize
    }

    fn update<F: Fn(i64) -> i32>(
        &mut self,
        read: &GraphRead<'_, F>,
        node: i64,
        new_level_from: i32,
        only_decreased: bool,
    ) {
        self.check_edge(
            read,
            INVALID_CHUNK_POS,
            node,
            new_level_from,
            only_decreased,
        );
    }

    fn check_edge<F: Fn(i64) -> i32>(
        &mut self,
        read: &GraphRead<'_, F>,
        from: i64,
        to: i64,
        new_level_from: i32,
        only_decreased: bool,
    ) {
        let level_to = i32::from(read.chunks.get(to));
        let old_computed = self
            .computed_levels
            .get(&to)
            .copied()
            .map_or(NO_COMPUTED_LEVEL, i32::from);
        self.check_edge_inner(
            read,
            EdgeCheck {
                from,
                to,
                new_level_from,
                level_to,
                old_computed,
                only_decreased,
            },
        );
    }

    fn check_edge_inner<F: Fn(i64) -> i32>(&mut self, read: &GraphRead<'_, F>, edge: EdgeCheck) {
        if edge.to == INVALID_CHUNK_POS {
            return;
        }
        let max_level = self.level_count - 1;
        let new_level_from = edge.new_level_from.clamp(0, max_level);
        let level_to = edge.level_to.clamp(0, max_level);
        let was_consistent = edge.old_computed == NO_COMPUTED_LEVEL;
        let old_computed = if was_consistent {
            level_to
        } else {
            edge.old_computed
        };
        let new_computed = if edge.only_decreased {
            old_computed.min(new_level_from)
        } else {
            self.get_computed_level(read, edge.to, edge.from, new_level_from)
                .clamp(0, max_level)
        };
        let old_priority = self.calculate_priority(level_to, old_computed);
        if level_to != new_computed {
            let new_priority = self.calculate_priority(level_to, new_computed);
            if old_priority != new_priority && !was_consistent {
                self.priority_queue
                    .dequeue(edge.to, old_priority, new_priority);
            }
            self.priority_queue.enqueue(edge.to, new_priority);
            self.computed_levels.insert(edge.to, new_computed as u8);
        } else if !was_consistent {
            self.priority_queue
                .dequeue(edge.to, old_priority, self.level_count as usize);
            self.computed_levels.remove(&edge.to);
        }
    }

    fn get_computed_level<F: Fn(i64) -> i32>(
        &self,
        read: &GraphRead<'_, F>,
        node: i64,
        known_parent: i64,
        known_level_from_parent: i32,
    ) -> i32 {
        let mut computed = known_level_from_parent;
        let pos = ChunkPos::unpack(node);
        for offset_x in -1..=1 {
            for offset_z in -1..=1 {
                let mut neighbor =
                    ChunkPos::new(pos.x.wrapping_add(offset_x), pos.z.wrapping_add(offset_z))
                        .pack();
                if neighbor == node {
                    neighbor = INVALID_CHUNK_POS;
                }
                if neighbor != known_parent {
                    let cost = if neighbor == INVALID_CHUNK_POS {
                        (read.source_level)(node)
                    } else {
                        i32::from(read.chunks.get(neighbor)) + 1
                    };
                    if computed > cost {
                        computed = cost;
                    }
                    if computed == 0 {
                        return 0;
                    }
                }
            }
        }
        computed
    }

    fn check_neighbor<F: Fn(i64) -> i32>(
        &mut self,
        read: &GraphRead<'_, F>,
        from: i64,
        to: i64,
        level: i32,
        only_decreased: bool,
    ) {
        let max_level = self.level_count - 1;
        let stored_old = self
            .computed_levels
            .get(&to)
            .copied()
            .map_or(NO_COMPUTED_LEVEL, i32::from);
        let cost = if from == INVALID_CHUNK_POS {
            (read.source_level)(to)
        } else {
            level + 1
        };
        let level_from = cost.clamp(0, max_level);
        if only_decreased {
            self.check_edge_inner(
                read,
                EdgeCheck {
                    from,
                    to,
                    new_level_from: level_from,
                    level_to: i32::from(read.chunks.get(to)),
                    old_computed: stored_old,
                    only_decreased,
                },
            );
        } else {
            let was_consistent = stored_old == NO_COMPUTED_LEVEL;
            let old_computed = if was_consistent {
                i32::from(read.chunks.get(to)).clamp(0, max_level)
            } else {
                stored_old
            };
            if level_from == old_computed {
                let level_to = if was_consistent {
                    old_computed
                } else {
                    i32::from(read.chunks.get(to))
                };
                self.check_edge_inner(
                    read,
                    EdgeCheck {
                        from,
                        to,
                        new_level_from: max_level,
                        level_to,
                        old_computed: stored_old,
                        only_decreased,
                    },
                );
            }
        }
    }

    fn check_neighbors_after_update<F: Fn(i64) -> i32>(
        &mut self,
        read: &GraphRead<'_, F>,
        node: i64,
        level: i32,
        only_decrease: bool,
    ) {
        if !only_decrease || level < self.level_count - 2 {
            let pos = ChunkPos::unpack(node);
            for offset_x in -1..=1 {
                for offset_z in -1..=1 {
                    let neighbor =
                        ChunkPos::new(pos.x.wrapping_add(offset_x), pos.z.wrapping_add(offset_z))
                            .pack();
                    if neighbor != node {
                        self.check_neighbor(read, node, neighbor, level, only_decrease);
                    }
                }
            }
        }
    }

    fn run_all_updates<F: Fn(i64) -> i32>(
        &mut self,
        // ORDER: DistanceManager.FixedPlayerDistanceChunkTracker.chunks
        chunks: &mut Long2ByteOpenHashMap,
        source_level: &F,
    ) {
        let max_level = self.level_count - 1;
        while !self.priority_queue.is_empty() {
            let node = self.priority_queue.remove_first();
            let level = i32::from(chunks.get(node)).clamp(0, max_level);
            let computed = self
                .computed_levels
                .remove(&node)
                .map_or(NO_COMPUTED_LEVEL, i32::from);
            if computed < level {
                set_chunk_level(chunks, node, computed, max_level);
                let read = GraphRead {
                    chunks,
                    source_level,
                };
                self.check_neighbors_after_update(&read, node, computed, true);
            } else if computed > level {
                set_chunk_level(chunks, node, max_level, max_level);
                if computed != max_level {
                    let prio = self.calculate_priority(max_level, computed);
                    self.priority_queue.enqueue(node, prio);
                    self.computed_levels.insert(node, computed as u8);
                }
                let read = GraphRead {
                    chunks,
                    source_level,
                };
                self.check_neighbors_after_update(&read, node, level, false);
            }
        }
    }
}

#[derive(Clone, Debug)]
struct PlayerDistanceTracker {
    graph: ChunkGraph,
    // LOOKUP
    players_per_chunk: FxHashMap<i64, u32>,
}

impl PlayerDistanceTracker {
    fn new(max_distance: i32) -> Self {
        Self {
            graph: ChunkGraph::new(max_distance + 2),
            players_per_chunk: FxHashMap::default(),
        }
    }

    fn add_player(&mut self, chunks: &Long2ByteOpenHashMap, section: SectionPos) {
        let key = ChunkPos::new(section.x, section.z).pack();
        *self.players_per_chunk.entry(key).or_insert(0) += 1;
        let players = &self.players_per_chunk;
        let source = |node: i64| {
            if players.contains_key(&node) {
                0
            } else {
                i32::MAX
            }
        };
        let read = GraphRead {
            chunks,
            source_level: &source,
        };
        self.graph.update(&read, key, 0, true);
    }

    fn remove_player(&mut self, chunks: &Long2ByteOpenHashMap, section: SectionPos) {
        let key = ChunkPos::new(section.x, section.z).pack();
        let Some(count) = self.players_per_chunk.get_mut(&key) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            self.players_per_chunk.remove(&key);
            let players = &self.players_per_chunk;
            let source = |node: i64| {
                if players.contains_key(&node) {
                    0
                } else {
                    i32::MAX
                }
            };
            let read = GraphRead {
                chunks,
                source_level: &source,
            };
            self.graph.update(&read, key, i32::MAX, false);
        }
    }

    fn players_at(&self, key: i64) -> u32 {
        self.players_per_chunk.get(&key).copied().unwrap_or(0)
    }

    fn run_all_updates(&mut self, chunks: &mut Long2ByteOpenHashMap) {
        let players = &self.players_per_chunk;
        let source = |node: i64| {
            if players.contains_key(&node) {
                0
            } else {
                i32::MAX
            }
        };
        self.graph.run_all_updates(chunks, &source);
    }
}

/// Natural-spawn candidate chunk set matching vanilla's fixed player-distance tracker.
#[derive(Clone, Debug)]
pub struct NaturalSpawnChunks {
    tracker: PlayerDistanceTracker,
    // ORDER: DistanceManager.FixedPlayerDistanceChunkTracker.chunks
    chunks: Long2ByteOpenHashMap,
}

impl Default for NaturalSpawnChunks {
    fn default() -> Self {
        Self::new()
    }
}

impl NaturalSpawnChunks {
    pub const MAX_DISTANCE: i32 = 8;

    pub fn new() -> Self {
        // ORDER: DistanceManager.FixedPlayerDistanceChunkTracker.chunks
        let mut chunks = Long2ByteOpenHashMap::default();
        chunks.set_default_return_value((Self::MAX_DISTANCE + 2) as i8);
        Self {
            tracker: PlayerDistanceTracker::new(Self::MAX_DISTANCE),
            chunks,
        }
    }

    pub fn add_player(&mut self, section: SectionPos) {
        self.tracker.add_player(&self.chunks, section);
    }

    pub fn remove_player(&mut self, section: SectionPos) {
        self.tracker.remove_player(&self.chunks, section);
    }

    pub fn run_all_updates(&mut self) {
        self.tracker.run_all_updates(&mut self.chunks);
    }

    /// `DistanceManager.playersPerChunk`'s count at a packed chunk.
    pub fn players_at(&self, key: i64) -> u32 {
        self.tracker.players_at(key)
    }

    pub fn candidates(&mut self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.run_all_updates();
        self.chunks.keys().map(ChunkPos::unpack)
    }

    pub fn count(&mut self) -> usize {
        self.run_all_updates();
        self.chunks.len()
    }

    pub fn distance(&mut self, chunk: ChunkPos) -> u8 {
        self.run_all_updates();
        self.chunks.get(chunk.pack()) as u8
    }
}

/// The ticket types that simulate (`TicketType.doesSimulate`); a viewed area (#3716) is Sunrise's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SimKind {
    PlayerSimulation,
    Forced,
    Portal,
    Dragon,
    Viewed,
}

/// One simulating ticket of a chunk; only a viewed ticket counts the areas that share it.
#[derive(Clone, Copy, Debug)]
struct SimTicket {
    kind: SimKind,
    level: u8,
    holders: u32,
}

/// `TicketStorage.getTicketLevelAt(_, true)`: the lowest simulating ticket, else none (`FULL` after the clamp).
fn lowest_sim_level(tickets: Option<&Vec<SimTicket>>) -> i32 {
    tickets
        .into_iter()
        .flatten()
        .map(|ticket| i32::from(ticket.level))
        .min()
        .unwrap_or(i32::from(FULL))
}

/// `SimulationChunkTracker` over the simulating half of `TicketStorage`, updated by each ticket's add and remove.
struct SimulationChunkTracker {
    graph: ChunkGraph,
    // LOOKUP
    tickets: FxHashMap<i64, Vec<SimTicket>>,
    // ORDER: SimulationChunkTracker.chunks
    chunks: Long2ByteOpenHashMap,
}

impl Default for SimulationChunkTracker {
    fn default() -> Self {
        // ORDER: SimulationChunkTracker.chunks
        let mut chunks = Long2ByteOpenHashMap::default();
        chunks.set_default_return_value(FULL as i8);
        Self {
            graph: ChunkGraph::new(i32::from(FULL) + 1),
            tickets: FxHashMap::default(),
            chunks,
        }
    }
}

impl SimulationChunkTracker {
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// `ChunkTracker.update`, the listener `TicketStorage` calls; applied at the next `run_all_updates`.
    fn update(&mut self, key: i64, level: i32, decreasing: bool) {
        let tickets = &self.tickets;
        let source = |node: i64| lowest_sim_level(tickets.get(&node));
        let read = GraphRead {
            chunks: &self.chunks,
            source_level: &source,
        };
        self.graph.update(&read, key, level, decreasing);
    }

    /// `TicketStorage.addTicket`: the same type and level already there only stays; a lower one updates.
    fn add_ticket(&mut self, key: i64, kind: SimKind, level: u8) {
        let tickets = self.tickets.entry(key).or_default();
        if let Some(held) = tickets
            .iter_mut()
            .find(|t| t.kind == kind && t.level == level)
        {
            if kind == SimKind::Viewed {
                held.holders += 1;
            }
            return;
        }
        let old = lowest_sim_level(Some(tickets));
        tickets.push(SimTicket {
            kind,
            level,
            holders: 1,
        });
        if i32::from(level) < old {
            self.update(key, i32::from(level), true);
        }
    }

    /// `TicketStorage.removeTicket`: the chunk's level is recomputed from the tickets left.
    fn remove_ticket(&mut self, key: i64, kind: SimKind, level: u8) {
        let Some(tickets) = self.tickets.get_mut(&key) else {
            return;
        };
        let Some(at) = tickets
            .iter()
            .position(|t| t.kind == kind && t.level == level)
        else {
            return;
        };
        if tickets[at].holders > 1 {
            tickets[at].holders -= 1;
            return;
        }
        tickets.remove(at);
        let level = lowest_sim_level(Some(tickets));
        if tickets.is_empty() {
            self.tickets.remove(&key);
        }
        self.update(key, level, false);
    }

    fn run_all_updates(&mut self) {
        let tickets = &self.tickets;
        let source = |node: i64| lowest_sim_level(tickets.get(&node));
        self.graph.run_all_updates(&mut self.chunks, &source);
    }

    fn random_tick_keys(&self, map: &Map) -> Arc<[(i32, i32)]> {
        let mut keys = Vec::new();
        for (packed, level) in self.chunks.iter() {
            if level <= ENTITY_TICKING as i8 {
                let pos = ChunkPos::unpack(packed);
                if map.get(pos.x, pos.z).0 <= BLOCK_TICKING {
                    keys.push((pos.x, pos.z));
                }
            }
        }
        Arc::from(keys)
    }
}

/// Who stands in a chunk: the identity a player's membership follows from one section to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Occupant {
    Local,
    Guest(u128),
    /// A caller with no identities: the `nth` of the players it lists in `chunk`.
    Anonymous {
        chunk: (i32, i32),
        nth: u32,
    },
}

/// One player's membership: who, and the chunk of their ticket section.
pub type Seat = (Occupant, (i32, i32));

/// One accepted change of a player's ticket section: `to` is the chunk they now stand in, `None` when they left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayerSectionEvent {
    pub occupant: Occupant,
    pub to: Option<(i32, i32)>,
}

/// The seats of players a caller lists with no identities, equal chunks told apart by their order.
fn anonymous_seats(players: &[(i32, i32)]) -> Vec<Seat> {
    // LOOKUP
    let mut seen: FxHashMap<(i32, i32), u32> = FxHashMap::default();
    players
        .iter()
        .map(|&chunk| {
            let nth = seen.entry(chunk).or_insert(0);
            let seat = (Occupant::Anonymous { chunk, nth: *nth }, chunk);
            *nth += 1;
            seat
        })
        .collect()
}

/// The simulating inputs `ChunkTickets::update` last turned into ticket events, in the caller's order.
#[derive(Clone, Debug, Default)]
struct SimInputs {
    players: Vec<Seat>,
    forced: Vec<(i32, i32)>,
    dragon: Option<(i32, i32)>,
    viewed: Vec<ViewedTicket>,
    player_level: u8,
}

/// `DistanceManager.getPlayerTicketLevel`.
fn player_ticket_level(simulation_distance: i32) -> u8 {
    (i32::from(ENTITY_TICKING) - simulation_distance.clamp(0, 32)).max(0) as u8
}

/// The entries of `from` that `against` lacks, counted as multisets, in `from`'s order.
fn multiset_minus(from: &[(i32, i32)], against: &[(i32, i32)]) -> Vec<(i32, i32)> {
    // LOOKUP
    let mut left: FxHashMap<(i32, i32), u32> = FxHashMap::default();
    for chunk in against {
        *left.entry(*chunk).or_insert(0) += 1;
    }
    from.iter()
        .copied()
        .filter(|chunk| match left.get_mut(chunk) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        })
        .collect()
}

/// The chunks a ticking viewed area holds an entity-ticking simulation ticket on.
fn viewed_chunks(viewed: &[ViewedTicket]) -> Vec<(i32, i32)> {
    let mut chunks = Vec::new();
    for t in viewed.iter().filter(|t| t.ticking) {
        for dx in -t.radius..=t.radius {
            for dz in -t.radius..=t.radius {
                chunks.push((t.center.0.wrapping_add(dx), t.center.1.wrapping_add(dz)));
            }
        }
    }
    chunks
}

/// One prepared join's claim on a spawn ticket row (`SpawnTicketHold`): releasing it never removes a row the regular placement timeout still holds.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnLease {
    chunk: (i32, i32),
    kind: SpawnTicketKind,
    id: u64,
}

impl SpawnLease {
    pub fn chunk(&self) -> (i32, i32) {
        self.chunk
    }

    pub fn kind(&self) -> SpawnTicketKind {
        self.kind
    }
}

/// A `TicketType.PORTAL` ticket, as `chunk_tickets.dat` saves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortalTicket {
    pub chunk: (i32, i32),
    pub level: i32,
    pub ticks_left: i64,
}

/// The levels, rebuilt only when their sources change (a player crossing
/// into another chunk, a distance or a forced chunk changing).
#[derive(Default)]
pub struct ChunkTickets {
    sources: Option<Sources>,
    levels: Levels,
    sim_tracker: SimulationChunkTracker,
    /// `DistanceManager.naturalSpawnChunkCounter`, fed by the same player membership as the simulation tickets.
    natural_spawn: NaturalSpawnChunks,
    /// Whether the simulating tickets are live (`update(Some(..))`); `None` ticks everywhere and holds none.
    sim_live: bool,
    sim_inputs: SimInputs,
    /// The section changes accepted since the last update, in arrival order; each replays before the seats reconcile.
    section_queue: Vec<PlayerSectionEvent>,
    portal: Vec<PortalTicket>,
    spawn: Vec<SpawnTicket>,
    next_lease: u64,
    /// Whether [`Self::update`] keeps the level changes it makes.
    recording: bool,
    /// The level changes since the game last took them, in the order the
    /// updates made them.
    changes: Vec<LevelChange>,
}

impl ChunkTickets {
    /// [`Self::update_occupied`] for a caller that knows its players' chunks but not who they are; `None`: tick everywhere.
    pub fn update(&mut self, sources: Option<Sources>) {
        let seats = sources
            .as_ref()
            .map_or_else(Vec::new, |s| anonymous_seats(&s.players));
        self.update_occupied(&seats, sources);
    }

    /// A seated player's accepted section change, queued in arrival order for the next update; one who is not seated is left to the seat reconcile.
    pub fn record_player_section_change(&mut self, occupant: Occupant, to: Option<(i32, i32)>) {
        self.section_queue.push(PlayerSectionEvent { occupant, to });
    }

    /// `seats` sets `sources.players`; queued section changes replay in arrival order, then unqueued joins, moves and leaves in seat order; `None`: tick everywhere.
    pub fn update_occupied(&mut self, seats: &[Seat], mut sources: Option<Sources>) {
        let seats = if sources.is_some() { seats } else { &[] };
        if sources.is_none() {
            self.section_queue.clear();
        }
        if let Some(s) = sources.as_mut() {
            s.players.clear();
            s.players.extend(seats.iter().map(|&(_, chunk)| chunk));
        }
        // The game submits a fresh `Sources` value every tick even when no
        // player or ticket moved.  The normalized vectors are already held
        // in `self.sources`; when the caller preserves their order, avoid
        // sorting/deduplicating them and rebuilding the portal list just to
        // discover that the levels are unchanged.  If a caller supplies the
        // same set in another order, the existing normalization path below
        // remains authoritative.
        if let (Some(next), Some(old)) = (&sources, &self.sources)
            && seats == self.sim_inputs.players
            && self.section_queue.is_empty()
            && next.view_distance == old.view_distance
            && next.simulation_distance == old.simulation_distance
            && next.forced == old.forced
            && next.dragon == old.dragon
            && next.viewed == old.viewed
            && self.portal_matches(old)
            && self.spawn_areas().eq(old.spawn.iter().copied())
        {
            return;
        }
        let arrived = sources.clone();
        if let Some(s) = sources.as_mut() {
            s.players.sort_unstable();
            s.players.dedup();
            s.forced.sort_unstable();
            s.viewed.sort_unstable();
            s.viewed.dedup();
            s.portal = self.portal.iter().map(|t| (t.chunk, t.level)).collect();
            s.portal.sort_unstable();
            s.spawn = self.spawn_areas().collect();
        }
        let levels_unchanged = sources == self.sources;
        if levels_unchanged && seats == self.sim_inputs.players && self.section_queue.is_empty() {
            return;
        }
        let levels = match (sources.as_ref(), arrived) {
            (Some(s), Some(arrived)) => {
                let (map, revision) = match &self.levels.0 {
                    Some(map) if levels_unchanged => (map.clone(), self.levels.3),
                    _ => (Arc::new(compute(s, self.recording)), next_revision()),
                };
                self.apply_sim_inputs(&arrived, seats);
                self.sim_tracker.run_all_updates();
                let keys = self.sim_tracker.random_tick_keys(&map);
                // Tickets with no random tick of their own still get an empty box, not `None`.
                Levels(
                    Some(map),
                    Some(random_bounds(s).unwrap_or((1, 1, 0, 0))),
                    Some(keys),
                    revision,
                )
            }
            _ => {
                self.sim_tracker.reset();
                self.natural_spawn = NaturalSpawnChunks::new();
                self.sim_inputs = SimInputs::default();
                self.sim_live = false;
                Levels(None, None, None, 0)
            }
        };
        if self.recording && !levels_unchanged {
            self.changes
                .extend(level_changes(self.levels.0.as_deref(), levels.0.as_deref()));
        }
        self.levels = levels;
        self.sources = sources;
    }

    /// Turns what changed since the last update into ticket events in the caller's order (distance, players, forced, arena, viewed).
    fn apply_sim_inputs(&mut self, arrived: &Sources, seats: &[Seat]) {
        if !self.sim_live {
            self.sim_live = true;
            for ticket in self.portal.clone() {
                self.portal_sim_ticket(&ticket, true);
            }
        }
        let mut old = std::mem::take(&mut self.sim_inputs);
        let level = player_ticket_level(arrived.simulation_distance);
        let mut held = Vec::new();
        for &(_, chunk) in &old.players {
            if old.player_level != level && !held.contains(&chunk) {
                held.push(chunk);
                let key = ChunkPos::new(chunk.0, chunk.1).pack();
                let kind = SimKind::PlayerSimulation;
                self.sim_tracker.remove_ticket(key, kind, old.player_level);
                self.sim_tracker.add_ticket(key, kind, level);
            }
        }
        self.sim_inputs.player_level = level;
        let mut was = std::mem::take(&mut old.players);
        self.replay_section_events(&mut was);
        self.move_players(&was, seats);
        self.sim_inputs.players = seats.to_vec();
        let forced = SimKind::Forced;
        for (x, z) in multiset_minus(&old.forced, &arrived.forced) {
            let key = ChunkPos::new(x, z).pack();
            self.sim_tracker.remove_ticket(key, forced, ENTITY_TICKING);
        }
        for (x, z) in multiset_minus(&arrived.forced, &old.forced) {
            let key = ChunkPos::new(x, z).pack();
            self.sim_tracker.add_ticket(key, forced, ENTITY_TICKING);
        }
        self.sim_inputs.forced.clone_from(&arrived.forced);
        if old.dragon != arrived.dragon {
            if let Some((x, z)) = old.dragon {
                let key = ChunkPos::new(x, z).pack();
                self.sim_tracker
                    .remove_ticket(key, SimKind::Dragon, ARENA_LEVEL as u8);
            }
            if let Some((x, z)) = arrived.dragon {
                let key = ChunkPos::new(x, z).pack();
                self.sim_tracker
                    .add_ticket(key, SimKind::Dragon, ARENA_LEVEL as u8);
            }
        }
        self.sim_inputs.dragon = arrived.dragon;
        let (was, now) = (viewed_chunks(&old.viewed), viewed_chunks(&arrived.viewed));
        for (x, z) in multiset_minus(&was, &now) {
            let key = ChunkPos::new(x, z).pack();
            self.sim_tracker
                .remove_ticket(key, SimKind::Viewed, ENTITY_TICKING);
        }
        for (x, z) in multiset_minus(&now, &was) {
            let key = ChunkPos::new(x, z).pack();
            self.sim_tracker
                .add_ticket(key, SimKind::Viewed, ENTITY_TICKING);
        }
        self.sim_inputs.viewed.clone_from(&arrived.viewed);
    }

    /// Replays the queued section changes one by one in arrival order against `was`, which ends as the seats they leave.
    fn replay_section_events(&mut self, was: &mut Vec<Seat>) {
        for PlayerSectionEvent { occupant, to } in std::mem::take(&mut self.section_queue) {
            match (was.iter().position(|&(who, _)| who == occupant), to) {
                (Some(at), Some(to)) if was[at].1 == to => {}
                (Some(at), Some(to)) => {
                    let from = was[at].1;
                    self.remove_player(SectionPos::new(from.0, 0, from.1));
                    self.add_player(SectionPos::new(to.0, 0, to.1));
                    was[at].1 = to;
                }
                (Some(at), None) => {
                    let from = was[at].1;
                    self.remove_player(SectionPos::new(from.0, 0, from.1));
                    was.remove(at);
                }
                (None, Some(to)) => {
                    self.add_player(SectionPos::new(to.0, 0, to.1));
                    was.push((occupant, to));
                }
                (None, None) => {}
            }
        }
    }

    /// `ChunkMap.move` and `updatePlayerStatus`: a player who changed section is removed from the old one and added to the new at once,
    /// in the order they stood; departures go as they come in that order, arrivals follow in theirs.
    fn move_players(&mut self, was: &[Seat], now: &[Seat]) {
        // LOOKUP
        let now_at: FxHashMap<Occupant, (i32, i32)> = now.iter().copied().collect();
        // LOOKUP
        let was_at: FxHashMap<Occupant, (i32, i32)> = was.iter().copied().collect();
        for &(who, from) in was {
            match now_at.get(&who) {
                Some(&to) if to == from => {}
                Some(&to) => {
                    self.remove_player(SectionPos::new(from.0, 0, from.1));
                    self.add_player(SectionPos::new(to.0, 0, to.1));
                }
                None => self.remove_player(SectionPos::new(from.0, 0, from.1)),
            }
        }
        for &(who, (x, z)) in now {
            if !was_at.contains_key(&who) {
                self.add_player(SectionPos::new(x, 0, z));
            }
        }
    }

    /// `DistanceManager.addPlayer`: the natural-spawn counter, then the chunk's `PLAYER_SIMULATION` ticket.
    fn add_player(&mut self, section: SectionPos) {
        self.natural_spawn.add_player(section);
        let key = ChunkPos::new(section.x, section.z).pack();
        let level = self.sim_inputs.player_level;
        self.sim_tracker
            .add_ticket(key, SimKind::PlayerSimulation, level);
    }

    /// `DistanceManager.removePlayer`: the chunk's last player takes its counter entry and its ticket.
    fn remove_player(&mut self, section: SectionPos) {
        self.natural_spawn.remove_player(section);
        let key = ChunkPos::new(section.x, section.z).pack();
        if self.natural_spawn.players_at(key) == 0 {
            let level = self.sim_inputs.player_level;
            self.sim_tracker
                .remove_ticket(key, SimKind::PlayerSimulation, level);
        }
    }

    /// `DistanceManager.getSpawnCandidateChunks`: the counter's keys in its fastutil order, after its pending updates.
    pub fn spawn_candidates(&mut self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.natural_spawn.candidates()
    }

    /// `DistanceManager.getNaturalSpawnChunkCount`.
    pub fn natural_spawn_chunk_count(&mut self) -> usize {
        self.natural_spawn.count()
    }

    /// The counter's distance at `chunk` (`hasPlayersNearby` reads it).
    pub fn natural_spawn_distance(&mut self, chunk: ChunkPos) -> u8 {
        self.natural_spawn.distance(chunk)
    }

    /// `DistanceManager.forEachEntityTickingChunk`: the simulation tracker's entity-ticking chunks in its fastutil order.
    pub fn entity_ticking_chunks(&self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.sim_tracker
            .chunks
            .iter()
            .filter(|&(_, level)| level <= ENTITY_TICKING as i8)
            .map(|(packed, _)| ChunkPos::unpack(packed))
    }

    /// A `PORTAL` ticket's simulating half, added or removed with the ticket while the tickets are live.
    fn portal_sim_ticket(&mut self, ticket: &PortalTicket, added: bool) {
        let Ok(level) = u8::try_from(ticket.level.max(0)) else {
            return;
        };
        let key = ChunkPos::new(ticket.chunk.0, ticket.chunk.1).pack();
        if added {
            self.sim_tracker.add_ticket(key, SimKind::Portal, level);
        } else {
            self.sim_tracker.remove_ticket(key, SimKind::Portal, level);
        }
    }

    fn portal_matches(&self, sources: &Sources) -> bool {
        self.portal.len() == sources.portal.len()
            && sources.portal.iter().all(|chunk| {
                self.portal
                    .iter()
                    .any(|ticket| (ticket.chunk, ticket.level) == *chunk)
            })
    }
    /// Keep (or stop keeping) each chunk's level changes, for a
    /// `chunk_ticket_level_updated` listener. With `false`, updates omit the
    /// extra FULL ring and the change scan. Switching modes rebuilds the
    /// baseline without emitting changes; unchanged modes do no work.
    pub fn record_changes(&mut self, on: bool) {
        if self.recording != on {
            if let Some(s) = &self.sources {
                self.levels.0 = Some(Arc::new(compute(s, on)));
                self.levels.3 = next_revision();
            }
            self.recording = on;
        }
        if !on {
            self.changes.clear();
        }
    }
    /// The level changes kept since the last call, in order: each update's by
    /// chunk, one entry for each update that changed the chunk, so that one
    /// chunk's entries chain from the old level of the first to the new of
    /// the last. A game with no tickets (`update(None)`) holds every chunk
    /// unloaded.
    pub fn take_changes(&mut self) -> Vec<LevelChange> {
        std::mem::take(&mut self.changes)
    }
    pub fn levels(&self) -> Levels {
        self.levels.clone()
    }
    /// A level's tickets as `TicketStorage.activateAllDeactivatedTickets`
    /// leaves its saved `PORTAL` ones: each keeps its level and the ticks it
    /// had left, as `addTicket` adds them in turn.
    pub fn with_saved_portal(saved: Vec<PortalTicket>) -> Self {
        let mut tickets = Self::default();
        tickets.restore_portal(saved);
        tickets
    }
    /// Activate saved portal tickets without replacing the level's live tickets.
    pub fn restore_portal(&mut self, saved: Vec<PortalTicket>) {
        for ticket in saved {
            self.add(ticket);
        }
    }
    /// `TicketStorage.addTicket`: one of the same level already on the chunk
    /// only starts its timeout again.
    fn add(&mut self, ticket: PortalTicket) {
        match self
            .portal
            .iter_mut()
            .find(|t| t.chunk == ticket.chunk && t.level == ticket.level)
        {
            Some(t) => t.ticks_left = PORTAL_TIMEOUT,
            None => {
                if self.sim_live {
                    self.portal_sim_ticket(&ticket, true);
                }
                self.portal.push(ticket);
            }
        }
    }
    /// `Entity.placePortalTicket`: a `PORTAL` ticket of radius 3.
    pub fn add_portal(&mut self, chunk: (i32, i32)) {
        self.add(PortalTicket {
            chunk,
            level: PORTAL_LEVEL,
            ticks_left: PORTAL_TIMEOUT,
        });
    }
    /// `TicketStorage.purgeStaleTickets` for the `PORTAL` tickets, once a
    /// tick: a ticket counts down only where `can_expire` (`canTicketExpire`:
    /// `PORTAL` waits for its chunk to finish loading) and goes below zero,
    /// `PORTAL_TIMEOUT + 1` counted ticks after it was placed.
    pub fn tick_portal(&mut self, mut can_expire: impl FnMut(&PortalTicket) -> bool) {
        let mut expired = Vec::new();
        self.portal.retain_mut(|t| {
            if !can_expire(t) {
                return true;
            }
            // `Ticket.decreaseTicksLeft`: a long, which wraps.
            t.ticks_left = t.ticks_left.wrapping_sub(1);
            let kept = t.ticks_left >= 0;
            if !kept {
                expired.push(t.clone());
            }
            kept
        });
        if self.sim_live {
            for ticket in &expired {
                self.portal_sim_ticket(ticket, false);
            }
        }
    }
    /// `TicketStorage.addTicketWithRadius`: re-adding the same ticket refreshes its timeout.
    pub fn add_spawn(&mut self, chunk: (i32, i32), kind: SpawnTicketKind) {
        self.spawn_row(chunk, kind).regular_ticks_left = Some(kind.timeout());
    }

    /// The `(chunk, kind)` row, created with no contributor: the caller gives it one at once.
    fn spawn_row(&mut self, chunk: (i32, i32), kind: SpawnTicketKind) -> &mut SpawnTicket {
        let at = self
            .spawn
            .iter()
            .position(|t| t.chunk == chunk && t.kind == kind)
            .unwrap_or_else(|| {
                self.spawn.push(SpawnTicket {
                    chunk,
                    kind,
                    leases: Vec::new(),
                    lease_ticks_left: 0,
                    regular_ticks_left: None,
                });
                self.spawn.len() - 1
            });
        &mut self.spawn[at]
    }

    /// Adds or refreshes the `(chunk, kind)` row for one holder; a lease on another row is handed off there and left to expire.
    pub fn hold_spawn(
        &mut self,
        held: Option<SpawnLease>,
        chunk: (i32, i32),
        kind: SpawnTicketKind,
    ) -> SpawnLease {
        let id = match held {
            Some(lease) if lease.chunk == chunk && lease.kind == kind => lease.id,
            Some(lease) => {
                self.hand_off_spawn(lease);
                self.mint_lease()
            }
            None => self.mint_lease(),
        };
        let row = self.spawn_row(chunk, kind);
        if !row.leases.contains(&id) {
            row.leases.push(id);
        }
        row.lease_ticks_left = kind.timeout();
        SpawnLease { chunk, kind, id }
    }

    fn mint_lease(&mut self) -> u64 {
        self.next_lease += 1;
        self.next_lease
    }

    /// Converts `lease` into the row's regular placement contributor, keeping the longer of its timeouts (a placed join's hand-off). A lapsed or stale lease does nothing.
    pub fn hand_off_spawn(&mut self, lease: SpawnLease) {
        let Some(row) = self
            .spawn
            .iter_mut()
            .find(|t| t.chunk == lease.chunk && t.kind == lease.kind)
        else {
            return;
        };
        let Some(held) = row.leases.iter().position(|&id| id == lease.id) else {
            return;
        };
        row.leases.remove(held);
        let left = row.lease_ticks_left;
        row.regular_ticks_left = Some(row.regular_ticks_left.map_or(left, |r| r.max(left)));
    }

    /// Releases exactly `lease`; its row goes only when no other lease and no regular placement contributor remains. A lapsed or stale lease does nothing.
    pub fn release_spawn(&mut self, lease: SpawnLease) {
        let Some(at) = self
            .spawn
            .iter()
            .position(|t| t.chunk == lease.chunk && t.kind == lease.kind)
        else {
            return;
        };
        let row = &mut self.spawn[at];
        let Some(held) = row.leases.iter().position(|&id| id == lease.id) else {
            return;
        };
        row.leases.remove(held);
        if !row.contributes() {
            self.spawn.remove(at);
        }
    }

    /// Whether `lease` still holds its row.
    pub fn holds_spawn_lease(&self, lease: SpawnLease) -> bool {
        self.spawn
            .iter()
            .any(|t| t.chunk == lease.chunk && t.kind == lease.kind && t.leases.contains(&lease.id))
    }

    /// `TicketStorage.canTicketExpire`: these types cannot expire before the holder is ready. Each contributor lapses on its own timeout; the row goes with the last one.
    pub fn tick_spawn(&mut self, mut can_expire: impl FnMut((i32, i32)) -> bool) {
        self.spawn.retain_mut(|ticket| {
            if can_expire(ticket.chunk) {
                ticket.lease_ticks_left -= 1;
                ticket.regular_ticks_left = ticket.regular_ticks_left.map(|left| left - 1);
            }
            if ticket.lease_ticks_left < 0 {
                ticket.leases.clear();
            }
            if ticket.regular_ticks_left.is_some_and(|left| left < 0) {
                ticket.regular_ticks_left = None;
            }
            ticket.contributes()
        });
    }

    pub fn holds_player_spawn(&self, center: (i32, i32)) -> bool {
        self.spawn
            .iter()
            .any(|ticket| ticket.kind == SpawnTicketKind::Player && ticket.chunk == center)
    }

    pub fn spawn_areas(&self) -> impl Iterator<Item = ((i32, i32), i32)> + '_ {
        self.spawn.iter().map(|t| (t.chunk, t.kind.radius()))
    }

    /// While one is held, it keeps its level active (`shouldKeepDimensionActive`).
    pub fn portal_tickets(&self) -> &[PortalTicket] {
        &self.portal
    }
}

/// How far a ticket of `level` reaches with levels of `FULL` or
/// lower: one more a chunk away; levels above `FULL` count as unloaded.
fn ticket_radius(level: i32, recording: bool) -> i32 {
    (i32::from(BLOCK_TICKING) + i32::from(recording) - level).max(0)
}

/// The box that holds every chunk `random_ticking` can answer for: a player's
/// simulation ticket reaches its simulation distance, a forced chunk only ever
/// random ticks in the chunk itself, and a `PORTAL` ticket inside its whole
/// area. Each is a superset of that ticket's random-ticking chunks, so the box
/// never rejects a chunk that random ticks.
fn random_bounds(s: &Sources) -> Option<(i32, i32, i32, i32)> {
    let sim = s.simulation_distance.clamp(0, 32);
    let boxes = s
        .players
        .iter()
        .map(|&p| (p, sim))
        .chain(s.forced.iter().map(|&f| (f, 0)))
        .chain(
            s.portal
                .iter()
                .filter(|&&(_, level)| level <= i32::from(ENTITY_TICKING))
                .map(|&(p, level)| (p, i32::from(ENTITY_TICKING) - level)),
        )
        .chain(s.dragon.map(|arena| (arena, ARENA_RADIUS)))
        .chain(
            s.viewed
                .iter()
                .filter(|t| t.ticking)
                .map(|t| (t.center, t.radius)),
        );
    boxes.fold(None, |b, ((x, z), r)| {
        let (lo_x, lo_z, hi_x, hi_z) = (x - r, z - r, x + r, z + r);
        Some(match b {
            None => (lo_x, lo_z, hi_x, hi_z),
            Some((a, b, c, d)) => (lo_x.min(a), lo_z.min(b), hi_x.max(c), hi_z.max(d)),
        })
    })
}

/// How far a player's tickets reach, and the simulation ticket's level.
fn reach(s: &Sources, recording: bool) -> (i32, i32, i32) {
    let view = s.view_distance.clamp(0, 32);
    let simulation = s.simulation_distance.clamp(0, 32);
    // PLAYER_LOADING within the view distance, PLAYER_SIMULATION at the
    // player's chunk (`getPlayerTicketLevel`: never below 0).
    let player_sim = (i32::from(ENTITY_TICKING) - simulation).max(0);
    let reach = (view + 1 + i32::from(recording))
        .max(i32::from(BLOCK_TICKING) + i32::from(recording) - player_sim);
    (view, player_sim, reach)
}

fn compute(s: &Sources, recording: bool) -> Map {
    let (view, player_sim, reach) = reach(s, recording);
    let boxes = s
        .players
        .iter()
        .map(|&p| (p, reach))
        .chain(s.forced.iter().map(|&f| (f, 1 + i32::from(recording))))
        .chain(
            s.portal
                .iter()
                .map(|&(p, level)| (p, ticket_radius(level, recording))),
        )
        .chain(
            s.spawn
                .iter()
                .map(|&(center, radius)| (center, radius + GENERATION_HALO)),
        )
        .chain(s.dragon.map(|arena| (arena, ARENA_RADIUS)))
        .chain(s.viewed.iter().map(|t| (t.center, t.reach(recording))));
    let Some((x0, z0, x1, z1)) = boxes.fold(None, |b, ((x, z), r)| {
        let (lo_x, lo_z, hi_x, hi_z) = (
            i64::from(x) - i64::from(r),
            i64::from(z) - i64::from(r),
            i64::from(x) + i64::from(r),
            i64::from(z) + i64::from(r),
        );
        Some(match b {
            None => (lo_x, lo_z, hi_x, hi_z),
            Some((a, b, c, d)) => (lo_x.min(a), lo_z.min(b), hi_x.max(c), hi_z.max(d)),
        })
    }) else {
        return Map::Tiled(Tiled(FxHashMap::default()));
    };
    let (width, depth) = ((x1 - x0 + 1) as u64, (z1 - z0 + 1) as u64);
    if width * depth > GRID_CELLS {
        return Map::Tiled(Tiled::new(s, recording));
    }
    let (x0, z0, width, depth) = (x0 as i32, z0 as i32, width as u32, depth as u32);
    let mut cells = vec![NONE; (width * depth) as usize].into_boxed_slice();
    let mut lower = |x: i32, z: i32, loading: i32, sim: i32| {
        let i = ((z - z0) as u32 * width + (x - x0) as u32) as usize;
        let e = &mut cells[i];
        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
    };
    for &(px, pz) in &s.players {
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let d = dx.abs().max(dz.abs());
                lower(
                    px + dx,
                    pz + dz,
                    i32::from(ENTITY_TICKING) + (d - view).max(0),
                    player_sim + d,
                );
            }
        }
    }
    for &(fx, fz) in &s.forced {
        for dz in -(1 + i32::from(recording))..=1 + i32::from(recording) {
            for dx in -(1 + i32::from(recording))..=1 + i32::from(recording) {
                let level = i32::from(ENTITY_TICKING) + dx.abs().max(dz.abs());
                lower(fx + dx, fz + dz, level, level);
            }
        }
    }
    for &((cx, cz), base) in &s.portal {
        let r = ticket_radius(base, recording);
        for dz in -r..=r {
            for dx in -r..=r {
                let level = base + dx.abs().max(dz.abs());
                lower(cx + dx, cz + dz, level, level);
            }
        }
    }
    for &((cx, cz), radius) in &s.spawn {
        let reach = radius + GENERATION_HALO;
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let level = i32::from(FULL) - radius + dx.abs().max(dz.abs());
                lower(cx + dx, cz + dz, level, i32::from(UNLOADED));
            }
        }
    }
    if let Some((ax, az)) = s.dragon {
        for dz in -ARENA_RADIUS..=ARENA_RADIUS {
            for dx in -ARENA_RADIUS..=ARENA_RADIUS {
                let level = ARENA_LEVEL + dx.abs().max(dz.abs());
                lower(ax + dx, az + dz, level, level);
            }
        }
    }
    for t in &s.viewed {
        let ((cx, cz), r) = (t.center, t.reach(recording));
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower(cx + dx, cz + dz, loading, sim);
            }
        }
    }
    Map::Grid {
        x0,
        z0,
        width,
        depth,
        cells,
    }
}

/// The old per-chunk map: the reference the grid and tiles are tested against.
#[cfg(test)]
fn compute_sparse(s: &Sources) -> FxHashMap<(i32, i32), (u8, u8)> {
    let recording = true;
    let (view, player_sim, reach) = reach(s, recording);
    let mut levels: FxHashMap<(i32, i32), (u8, u8)> = FxHashMap::default();
    let mut lower = |key, loading: i32, sim: i32| {
        let e = levels.entry(key).or_insert(NONE);
        e.0 = e.0.min(loading.min(i32::from(NONE.0)) as u8);
        e.1 = e.1.min(sim.min(i32::from(NONE.1)) as u8);
    };
    for &(px, pz) in &s.players {
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let d = dx.abs().max(dz.abs());
                lower(
                    (px + dx, pz + dz),
                    i32::from(ENTITY_TICKING) + (d - view).max(0),
                    player_sim + d,
                );
            }
        }
    }
    for &(fx, fz) in &s.forced {
        for dz in -(1 + i32::from(recording))..=1 + i32::from(recording) {
            for dx in -(1 + i32::from(recording))..=1 + i32::from(recording) {
                let level = i32::from(ENTITY_TICKING) + dx.abs().max(dz.abs());
                lower((fx + dx, fz + dz), level, level);
            }
        }
    }
    for &((cx, cz), base) in &s.portal {
        let r = ticket_radius(base, recording);
        for dz in -r..=r {
            for dx in -r..=r {
                let level = base + dx.abs().max(dz.abs());
                lower((cx + dx, cz + dz), level, level);
            }
        }
    }
    for &((cx, cz), radius) in &s.spawn {
        let reach = radius + GENERATION_HALO;
        for dz in -reach..=reach {
            for dx in -reach..=reach {
                let level = i32::from(FULL) - radius + dx.abs().max(dz.abs());
                lower((cx + dx, cz + dz), level, i32::from(UNLOADED));
            }
        }
    }
    if let Some((ax, az)) = s.dragon {
        for dz in -ARENA_RADIUS..=ARENA_RADIUS {
            for dx in -ARENA_RADIUS..=ARENA_RADIUS {
                let level = ARENA_LEVEL + dx.abs().max(dz.abs());
                lower((ax + dx, az + dz), level, level);
            }
        }
    }
    for t in &s.viewed {
        let ((cx, cz), r) = (t.center, t.reach(recording));
        for dz in -r..=r {
            for dx in -r..=r {
                let (loading, sim) = t.level(dx.abs().max(dz.abs()));
                lower((cx + dx, cz + dz), loading, sim);
            }
        }
    }
    levels.retain(|_, l| *l != NONE);
    levels
}

#[cfg(test)]
mod tests {
    #[test]
    fn recording_controls_reach_and_baseline() {
        for (sources, off_cells, on_cells, edge) in [
            (
                Sources {
                    players: vec![(0, 0)],
                    view_distance: 32,
                    ..Sources::default()
                },
                4489,
                4761,
                34,
            ),
            (
                Sources {
                    forced: vec![(0, 0)],
                    ..Sources::default()
                },
                9,
                25,
                2,
            ),
            (
                Sources {
                    portal: vec![((0, 0), 30)],
                    ..Sources::default()
                },
                25,
                49,
                3,
            ),
        ] {
            for recording in [false, true] {
                let map = compute(&sources, recording);
                let Map::Grid { ref cells, .. } = map else {
                    panic!("expected grid")
                };
                assert_eq!(cells.len(), if recording { on_cells } else { off_cells });
                assert_eq!(map.get(edge, 0).0, if recording { FULL } else { NO_HOLDER });
                if !recording {
                    assert!(cells.iter().all(|&(loading, _)| loading <= BLOCK_TICKING));
                }
                let tiled = Tiled::new(&sources, recording);
                for z in -36..=36 {
                    for x in -36..=36 {
                        assert_eq!(map.get(x, z), tiled.get(x, z));
                    }
                }
            }
        }
        let boundary = Sources {
            forced: vec![(14, 14)],
            ..Sources::default()
        };
        assert_eq!(Tiled::new(&boundary, false).0.len(), 1);
        assert_eq!(Tiled::new(&boundary, true).0.len(), 4);
        let mut tickets = ChunkTickets::default();
        let sources = Some(Sources {
            forced: vec![(15, 15)],
            ..Sources::default()
        });
        tickets.update(sources.clone());
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, NO_HOLDER);
        tickets.record_changes(true);
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, FULL);
        tickets.update(sources.clone());
        assert!(tickets.take_changes().is_empty());
        tickets.record_changes(false);
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(17, 15).0, NO_HOLDER);
        tickets.update(sources);
        assert!(tickets.take_changes().is_empty());
        tickets.record_changes(true);
        tickets.update(Some(Sources {
            forced: vec![(16, 15)],
            ..Sources::default()
        }));
        assert_eq!(tickets.levels.0.as_ref().unwrap().get(18, 15).0, FULL);
        assert!(
            tickets
                .take_changes()
                .iter()
                .any(|c| c.chunk == (18, 15) && c.new == FULL)
        );
    }

    #[test]
    fn recording_preserves_ticking_predicates() {
        for view in [2, 4, 8, 16, 32] {
            for sim in [2, 4, 8, 16, 32] {
                for combo in 0..5 {
                    let s = Sources {
                        players: vec![(0, 0)],
                        forced: if combo >= 1 { vec![(50, 0)] } else { vec![] },
                        portal: if combo >= 2 {
                            vec![((0, 50), 30)]
                        } else {
                            vec![]
                        },
                        spawn: vec![((30, -30), 3)],
                        dragon: (combo >= 3).then_some((50, 50)),
                        viewed: Vec::new(),
                        view_distance: view,
                        simulation_distance: sim,
                    };
                    let map_a = Arc::new(compute(&s, false));
                    let map_b = Arc::new(compute(&s, true));
                    let a = Levels(
                        Some(Arc::clone(&map_a)),
                        random_bounds(&s),
                        Some(map_a.random_tick_keys()),
                        next_revision(),
                    );
                    let b = Levels(
                        Some(Arc::clone(&map_b)),
                        random_bounds(&s),
                        Some(map_b.random_tick_keys()),
                        next_revision(),
                    );
                    assert_eq!(a.random_tick_bounds(), b.random_tick_bounds());
                    assert_eq!(a.random_tick_keys(), b.random_tick_keys());
                    for z in -36..=60 {
                        for x in -36..=60 {
                            for predicate in [
                                Levels::entity_ticking,
                                Levels::in_entity_ticking_range,
                                Levels::block_ticking,
                                Levels::random_ticking,
                                Levels::loaded_entity_ticking,
                                Levels::loaded_ticking,
                            ] {
                                assert_eq!(predicate(&a, x, z), predicate(&b, x, z));
                            }
                        }
                    }
                    assert!(a.entity_ticking(0, 0));
                    assert!(!a.entity_ticking(100, 100));
                }
            }
        }
    }

    use super::*;

    fn levels(players: &[(i32, i32)], forced: &[(i32, i32)], view: i32, sim: i32) -> Levels {
        let mut t = ChunkTickets::default();
        t.update(Some(Sources {
            players: players.to_vec(),
            forced: forced.to_vec(),
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: view,
            simulation_distance: sim,
        }));
        t.levels()
    }

    /// A viewed `Ticking` area entity-ticks its square and block-ticks the ring past it; a
    /// `Loaded` one is loaded and ticks nothing. Neither is a player's or a forced chunk's
    /// ticket, and the grid and the tiles agree.
    #[test]
    fn viewed_areas_tick_by_their_mode_only() {
        let s = Sources {
            viewed: vec![
                ViewedTicket {
                    center: (0, 0),
                    radius: 2,
                    ticking: true,
                },
                ViewedTicket {
                    center: (100, 0),
                    radius: 2,
                    ticking: false,
                },
            ],
            ..Sources::default()
        };
        let mut t = ChunkTickets::default();
        t.update(Some(s.clone()));
        let l = t.levels();
        assert!(l.entity_ticking(2, -2) && l.random_ticking(-2, 2));
        assert!(!l.entity_ticking(3, 0) && l.block_ticking(3, 3) && !l.random_ticking(3, 0));
        assert!(!l.block_ticking(4, 0));
        assert!(l.loaded_ticking(3, 3) && !l.loaded_ticking(4, 4));
        for (x, z) in [(100, 0), (102, 2), (98, -2)] {
            assert!(!l.block_ticking(x, z) && !l.entity_ticking(x, z), "{x} {z}");
            assert_eq!(l.get(x, z), Some((FULL, UNLOADED)));
        }
        assert_eq!(l.get(103, 0), Some(NONE));
        assert!(s.players.is_empty() && s.forced.is_empty());
        for recording in [false, true] {
            let tiled = Map::Tiled(Tiled::new(&s, recording));
            let grid = compute(&s, recording);
            for z in -6..=6 {
                for x in -6..=106 {
                    assert_eq!(tiled.get(x, z), grid.get(x, z), "{x} {z} {recording}");
                }
            }
        }
    }

    #[test]
    fn simulation_distance_inside_the_view() {
        // view 8, simulation 4: entities and random ticks out to 4 chunks,
        // scheduled ticks out to 5.
        let l = levels(&[(0, 0)], &[], 8, 4);
        assert!(l.entity_ticking(4, -4) && !l.entity_ticking(5, 0));
        assert!(l.random_ticking(-4, 4) && !l.random_ticking(0, 5));
        assert!(l.block_ticking(5, 5) && !l.block_ticking(6, 0));
        assert!(l.loaded_ticking(9, 9) && !l.loaded_ticking(10, 0));
        // A command asks the loading status, not the smaller simulation area.
        assert!(l.loaded_entity_ticking(8, 8));
        assert!(!l.loaded_entity_ticking(9, 0));
    }

    #[test]
    fn view_distance_inside_the_simulation() {
        // view 4, simulation 10: what isn't loaded at entity ticking (beyond
        // the view distance) runs no entities, and block ticks stop where the
        // chunk is only full (beyond the view distance + 1).
        let l = levels(&[(0, 0)], &[], 4, 10);
        assert!(l.entity_ticking(4, 0) && !l.entity_ticking(5, 0));
        assert!(l.random_ticking(5, 0) && !l.random_ticking(6, 0));
        assert!(l.block_ticking(5, 5) && !l.block_ticking(6, 0));
        assert!(l.loaded_entity_ticking(4, 0));
        assert!(!l.loaded_entity_ticking(5, 0));
        // ChunkMap.tick's sendChanges reads the simulation level alone.
        assert!(l.in_entity_ticking_range(10, 0) && !l.in_entity_ticking_range(11, 0));
    }

    #[test]
    fn every_player_and_forced_chunk() {
        let l = levels(&[(0, 0), (40, 0)], &[(-100, 7)], 4, 4);
        assert!(l.entity_ticking(44, 0) && l.entity_ticking(0, -4));
        assert!(!l.entity_ticking(20, 0));
        // A forced chunk entity ticks, its neighbours only block tick.
        assert!(l.entity_ticking(-100, 7) && !l.entity_ticking(-101, 7));
        assert!(l.block_ticking(-101, 8) && !l.block_ticking(-102, 7));
        assert!(!l.random_ticking(-101, 7));
        assert!(l.entity_ticking_at(-1600, 112) && !l.block_ticking_at(-1617, 112));
    }

    #[test]
    fn no_tickets_tick_nothing_and_no_sources_everything() {
        let none = levels(&[], &[], 10, 10);
        assert!(!none.block_ticking(0, 0) && !none.entity_ticking(0, 0));
        let everywhere = ChunkTickets::default().levels();
        assert!(everywhere.random_ticking(1000, -1000));
    }

    #[test]
    fn player_spawn_loads_a_square_without_simulation_and_expires_after_loading() {
        let mut tickets = ChunkTickets::default();
        tickets.add_spawn((32, -17), SpawnTicketKind::Player);
        for _ in 0..40 {
            tickets.tick_spawn(|_| false);
        }
        tickets.update(Some(Sources::default()));
        let levels = tickets.levels();
        let (x, z) = (32, -17);
        let map = levels.0.as_ref().unwrap();
        assert_eq!(map.get(x, z), (30, UNLOADED));
        assert_eq!(map.get(x + 3, z - 3), (FULL, UNLOADED));
        assert_eq!(map.get(x + 4, z - 3), (34, UNLOADED));
        assert_eq!(map.get(x + 14, z - 14), (44, UNLOADED));
        assert_eq!(map.get(x + 15, z - 14), (45, UNLOADED));
        assert!(!levels.block_ticking(x, z));
        for _ in 0..20 {
            tickets.tick_spawn(|_| true);
        }
        assert_eq!(tickets.spawn_areas().count(), 1);
        tickets.add_spawn((32, -17), SpawnTicketKind::Player);
        for _ in 0..20 {
            tickets.tick_spawn(|_| true);
        }
        assert_eq!(tickets.spawn_areas().count(), 1);
        tickets.tick_spawn(|_| true);
        tickets.update(Some(Sources::default()));
        assert_eq!(tickets.levels().0.as_ref().unwrap().get(x, z), NONE);
    }

    /// `EnderDragonFight.tick` holds the arena's `TicketType.DRAGON` ticket
    /// (radius 9, level 24) for as long as a player watches the fight, so the
    /// island ticks with its watcher far outside their simulation distance,
    /// and drops it when the last watcher goes.
    #[test]
    fn a_watched_dragon_arena_ticks_beyond_the_watchers_simulation_distance() {
        let mut t = ChunkTickets::default();
        // A watcher 12 chunks out whose simulation distance is 2: nothing
        // around (0, 0) ticks for it.
        let sources = |dragon| {
            Some(Sources {
                players: vec![(12, 0)],
                forced: Vec::new(),
                portal: Vec::new(),
                spawn: Vec::new(),
                dragon,
                viewed: Vec::new(),
                view_distance: 12,
                simulation_distance: 2,
            })
        };
        t.update(sources(None));
        let lonely = t.levels();
        assert!(!lonely.entity_ticking(0, 0) && !lonely.block_ticking(0, 0));
        assert!(!lonely.random_ticking(3, 3));
        t.update(sources(Some((0, 0))));
        let watched = t.levels();
        // Level 24 on the arena rising one a chunk away: entities out to 7
        // chunks, block ticks and scheduled ticks out to 8.
        assert!(watched.entity_ticking(0, 0) && watched.entity_ticking(-7, 7));
        assert!(!watched.entity_ticking(8, 0) && watched.block_ticking(8, -8));
        assert!(watched.random_ticking(-7, 7) && !watched.random_ticking(8, 0));
        assert!(watched.loaded_ticking(8, 0) && !watched.block_ticking(9, 9));
        // The watcher's own tickets are what they were.
        assert!(watched.entity_ticking(12, 0) && !watched.entity_ticking(15, 0));
        // No watcher: the arena goes back to nobody's ticket.
        t.update(sources(None));
        assert!(!t.levels().block_ticking(0, 0));
    }

    #[test]
    fn rebuilt_only_when_sources_change() {
        let mut t = ChunkTickets::default();
        let s = |players: Vec<(i32, i32)>| {
            Some(Sources {
                players,
                forced: Vec::new(),
                portal: Vec::new(),
                spawn: Vec::new(),
                dragon: None,
                viewed: Vec::new(),
                view_distance: 2,
                simulation_distance: 2,
            })
        };
        t.update(s(vec![(0, 0), (5, 5)]));
        let first = t.levels();
        t.update(s(vec![(5, 5), (0, 0)]));
        assert!(Arc::ptr_eq(
            first.0.as_ref().unwrap(),
            t.levels().0.as_ref().unwrap()
        ));
        t.update(s(vec![(1, 0), (5, 5)]));
        assert!(t.levels().entity_ticking(3, 0) && !first.entity_ticking(3, 0));
        t.update(None);
        assert!(t.levels().0.is_none());
    }

    /// The grid answers as the map does, everywhere around the tickets.
    #[test]
    #[ignore = "daily"]
    fn grid_matches_the_map() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..200 {
            let spread = [3, 20, 80][case % 3];
            let players: Vec<_> = (0..1 + case % 12)
                .map(|_| (next(spread), next(spread)))
                .collect();
            let forced: Vec<_> = (0..case % 4)
                .map(|_| (next(spread), next(spread)))
                .collect();
            let s = Sources {
                players,
                forced,
                portal: Vec::new(),
                spawn: vec![((15, -16), 3)],
                // Tiled maps hold the arena too.
                dragon: (case % 3 == 0).then(|| (next(spread), next(spread))),
                viewed: Vec::new(),
                view_distance: 2 + next(12).abs(),
                simulation_distance: 2 + next(12).abs(),
            };
            let Map::Grid { .. } = compute(&s, true) else {
                panic!("case {case} fell back to the map");
            };
            let (grid, map) = (compute(&s, true), Map::Sparse(compute_sparse(&s)));
            let r = spread + 50;
            for z in -r..=r {
                for x in -r..=r {
                    assert_eq!(grid.get(x, z), map.get(x, z), "case {case} at ({x}, {z})");
                }
            }
        }
    }

    #[test]
    fn far_apart_tickets_tick_only_their_neighbourhoods() {
        let l = levels(
            &[(0, 0), (100_000, -100_000)],
            &[(i32::MAX - 2, i32::MIN + 2)],
            10,
            10,
        );
        assert!(matches!(**l.0.as_ref().unwrap(), Map::Tiled(_)));
        assert!(l.entity_ticking(100_010, -100_010) && !l.block_ticking(50_000, 0));
        assert!(l.entity_ticking(i32::MAX - 2, i32::MIN + 2));
    }

    /// `tick_blocks` filters its candidates with the bounds box before it asks
    /// `random_ticking`: whatever random ticks is inside it, every ticket's
    /// own area, a `PORTAL` ticket's with no player near it included.
    #[test]
    fn random_tick_bounds_cover_every_random_ticking_chunk() {
        // A saved ticket of a lower level random ticks further out.
        let mut t = ChunkTickets::with_saved_portal(vec![PortalTicket {
            chunk: (-60, 200),
            level: 20,
            ticks_left: 1,
        }]);
        // A view distance shorter than the simulation one, two players far
        // apart, a forced chunk, `PORTAL` tickets that outlive them, and the
        // dragon fight's arena, which random ticks with nobody near it.
        let sources = || {
            Some(Sources {
                players: vec![(60, 40), (80, 80)],
                forced: vec![(-30, 17)],
                portal: Vec::new(),
                spawn: Vec::new(),
                dragon: Some((0, 0)),
                viewed: Vec::new(),
                view_distance: 4,
                simulation_distance: 12,
            })
        };
        t.update(sources());
        for portal in [(0, 0), (25, -25), (300, 300), (-80, 95)] {
            t.add_portal(portal);
            t.update(sources());
            let levels = t.levels();
            let (min_x, min_z, max_x, max_z) = levels.random_tick_bounds().unwrap();
            for z in -100..=310 {
                for x in -100..=310 {
                    if levels.random_ticking(x, z) {
                        assert!(
                            x >= min_x && x <= max_x && z >= min_z && z <= max_z,
                            "({x}, {z}) random ticks outside the box"
                        );
                    }
                }
            }
        }
    }

    /// A saved `PORTAL` ticket keeps its own level, one more a chunk away
    /// (`ChunkTracker`): 28 entity ticks out to three chunks (31) and block
    /// ticks at four (32); 32 block ticks its own chunk only.
    #[test]
    fn saved_portal_tickets_keep_their_level() {
        let ticket = |chunk, level| PortalTicket {
            chunk,
            level,
            ticks_left: 5,
        };
        let mut t = ChunkTickets::with_saved_portal(vec![ticket((0, 0), 28), ticket((40, 0), 32)]);
        t.update(Some(Sources::default()));
        let l = t.levels();
        assert!(l.entity_ticking(3, -3) && !l.entity_ticking(4, 0));
        assert!(l.block_ticking(4, 4) && !l.block_ticking(5, 0));
        assert!(l.block_ticking(40, 0) && !l.entity_ticking(40, 0));
        assert!(!l.block_ticking(41, 0));
    }

    fn one_player(chunk: (i32, i32), view: i32, simulation: i32) -> Option<Sources> {
        Some(Sources {
            players: vec![chunk],
            forced: Vec::new(),
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: view,
            simulation_distance: simulation,
        })
    }

    fn change(chunk: (i32, i32), old: u8, new: u8) -> LevelChange {
        LevelChange { chunk, old, new }
    }

    /// A player's loading level is 31 (entity ticking) out to the view
    /// distance, then one more a chunk: 32 block ticking, 33 full, and
    /// nothing past it. Chunk (5, 0) of a player with view 4 changes level
    /// four times as the player moves in one tick (several updates of the
    /// tickets): the entries chain, each `old` the last `new`, and a level the
    /// chunk keeps through an update has no entry.
    #[test]
    fn several_changes_to_one_chunk_chain_old_to_new() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        let chunk = (5, 0);
        t.update(one_player((0, 0), 4, 4));
        assert!(t.take_changes().contains(&change(chunk, UNLOADED, 32)));
        // 2 away, 4 away (still 31), 6 away, 5 away, 10 away.
        for at in [(3, 0), (9, 0), (-1, 0), (0, 0), (-5, 0)] {
            t.update(one_player(at, 4, 4));
        }
        let chain: Vec<_> = t
            .take_changes()
            .into_iter()
            .filter(|c| c.chunk == chunk)
            .collect();
        assert_eq!(
            chain,
            [
                change(chunk, 32, 31),
                change(chunk, 31, 33),
                change(chunk, 33, 32),
                change(chunk, 32, UNLOADED),
            ]
        );
    }

    #[test]
    fn full_and_unloaded_stay_apart_from_the_ticking_levels() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        let _ = t.take_changes();
        // View 4: 6 away is level 33 (full: loaded, not ticking), 7 away is
        // past it. A player a chunk nearer turns 7 into 33 and 6 into 32.
        t.update(one_player((1, 0), 4, 4));
        let nearer = t.take_changes();
        assert!(nearer.contains(&change((7, 0), UNLOADED, 33)));
        assert!(nearer.contains(&change((6, 0), 33, 32)));
        // Two chunks away from there, a full chunk is unloaded in one step
        // from 33, and a block-ticking one from 32: nothing is clamped to
        // the ticking range.
        t.update(one_player((-1, 0), 4, 4));
        let away = t.take_changes();
        assert!(away.contains(&change((7, 0), 33, UNLOADED)));
        assert!(away.contains(&change((6, 0), 32, UNLOADED)));
        assert!(away.contains(&change((5, 0), 31, 33)));
    }

    #[test]
    fn unchanged_levels_report_nothing() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        let _ = t.take_changes();
        t.update(one_player((0, 0), 4, 4));
        assert!(t.take_changes().is_empty());
        // A simulation distance changes the simulation track, not a loading
        // level.
        t.update(one_player((0, 0), 4, 2));
        assert!(t.take_changes().is_empty());
        // One chunk over: the chunks both positions keep at 31 are not told.
        t.update(one_player((1, 0), 4, 2));
        let moved = t.take_changes();
        assert!(moved.iter().all(|c| c.old != c.new));
        assert!(
            !moved
                .iter()
                .any(|c| (-3..=4).contains(&c.chunk.0) && (-4..=4).contains(&c.chunk.1))
        );
        assert!(moved.contains(&change((-5, 0), 32, 33)));
        assert!(moved.contains(&change((-6, 0), 33, UNLOADED)));
    }

    #[test]
    fn nothing_is_kept_unless_asked() {
        let mut t = ChunkTickets::default();
        t.update(one_player((0, 0), 4, 4));
        t.update(one_player((40, 0), 4, 4));
        assert!(t.take_changes().is_empty());
        assert_eq!(
            t.changes.capacity(),
            0,
            "an update with no listener allocated"
        );
        t.record_changes(true);
        t.update(one_player((0, 0), 4, 4));
        t.record_changes(false);
        assert!(t.take_changes().is_empty());
    }

    /// An update tells its chunks by position; tickets that were not there
    /// load every chunk they keep, from unloaded, and no tickets (`None`)
    /// unload them all.
    #[test]
    fn a_first_update_loads_every_chunk_and_none_unloads_them() {
        let mut t = ChunkTickets::default();
        t.record_changes(true);
        t.update(Some(Sources {
            players: Vec::new(),
            forced: vec![(10, 10)],
            portal: Vec::new(),
            spawn: Vec::new(),
            dragon: None,
            viewed: Vec::new(),
            view_distance: 2,
            simulation_distance: 2,
        }));
        let loaded = t.take_changes();
        // A forced chunk is 31, 32 a ring out and 33 two rings out: 5x5.
        assert_eq!(loaded.len(), 25);
        assert_eq!(loaded[0], change((8, 8), UNLOADED, 33));
        assert_eq!(loaded[12], change((10, 10), UNLOADED, 31));
        assert_eq!(loaded[24], change((12, 12), UNLOADED, 33));
        assert!(loaded.windows(2).all(|w| w[0].chunk < w[1].chunk));
        t.update(None);
        let unloaded = t.take_changes();
        assert_eq!(unloaded.len(), 25);
        assert!(unloaded.iter().all(|c| c.new == UNLOADED));
        assert_eq!(unloaded[12], change((10, 10), 31, UNLOADED));
    }

    /// The changes between two sets of tickets are the chunks whose loading
    /// level differs in the per-chunk reference map, however the levels are
    /// stored (grid, map, tiles) and wherever the tickets are.
    #[test]
    fn changes_are_the_chunks_whose_reference_level_differs() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..80 {
            let spread = [4, 25, 3000][case % 3];
            let mut sources = || Sources {
                players: (0..1 + case % 6)
                    .map(|_| (next(spread), next(spread)))
                    .collect(),
                forced: (0..case % 3)
                    .map(|_| (next(spread), next(spread)))
                    .collect(),
                portal: (0..case % 2)
                    .map(|_| ((next(spread), next(spread)), PORTAL_LEVEL))
                    .collect(),
                spawn: vec![((15, -16), 3)],
                dragon: (case % 4 == 0).then(|| (next(spread), next(spread))),
                viewed: Vec::new(),
                view_distance: 2 + next(8).abs(),
                simulation_distance: 2 + next(8).abs(),
            };
            let (a, b) = (sources(), sources());
            let (old, new) = (compute_sparse(&a), compute_sparse(&b));
            let mut expected = Vec::new();
            for &key in old.keys().chain(new.keys()) {
                let was = old.get(&key).map_or(UNLOADED, |l| l.0.min(UNLOADED));
                let now = new.get(&key).map_or(UNLOADED, |l| l.0.min(UNLOADED));
                if was != now {
                    expected.push(change(key, was, now));
                }
            }
            expected.sort_unstable_by_key(|c| c.chunk);
            expected.dedup();
            let stored: [(Map, Map); 3] = [
                (compute(&a, true), compute(&b, true)),
                (Map::Sparse(old), Map::Sparse(new)),
                (
                    Map::Tiled(Tiled::new(&a, true)),
                    Map::Tiled(Tiled::new(&b, true)),
                ),
            ];
            for (old, new) in &stored {
                assert_eq!(level_changes(Some(old), Some(new)), expected, "case {case}");
            }
        }
    }

    /// cargo test --release -p sunrise-client-lib --lib ticket_levels::tests::levels_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn levels_cost() {
        for (players, spacing, distance) in [
            (1usize, 0, 10),
            (10, 0, 10),
            (25, 0, 10),
            (50, 0, 10),
            (100, 150, 10),
            (100, 150, 32),
        ] {
            // The benchmark's bots: most near spawn, a fifth flying outwards.
            let at: Vec<_> = (0..players)
                .map(|i| {
                    if spacing != 0 {
                        return ((i % 10) as i32 * spacing, (i / 10) as i32 * spacing);
                    }
                    let a = i as f64 * 2.399;
                    let d = if i % 5 == 0 { 30.0 } else { 3.0 };
                    ((a.cos() * d) as i32, (a.sin() * d) as i32)
                })
                .collect();
            let s = Sources {
                players: at.clone(),
                forced: Vec::new(),
                portal: Vec::new(),
                spawn: Vec::new(),
                dragon: None,
                viewed: Vec::new(),
                view_distance: distance,
                simulation_distance: distance,
            };
            let rounds = 20;
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(compute_sparse(std::hint::black_box(&s)));
            }
            let map_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(compute(std::hint::black_box(&s), true));
            }
            let selected_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            let mut tickets = ChunkTickets::default();
            tickets.update(Some(s.clone()));
            let mut moved = s.clone();
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                moved.players[0].0 += 1;
                tickets.update(Some(moved.clone()));
                std::hint::black_box(tickets.levels());
            }
            let moving = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            println!("one player moving: {moving:.3} ms/update");
            // A tick's questions: every chunk within 12 of every player.
            let (map, selected) = (Map::Sparse(compute_sparse(&s)), compute(&s, true));
            let tiled = Map::Tiled(Tiled::new(&s, true));
            let t = std::time::Instant::now();
            for _ in 0..rounds {
                std::hint::black_box(Tiled::new(std::hint::black_box(&s), true));
            }
            let tiled_build = t.elapsed().as_secs_f64() * 1e3 / rounds as f64;
            let ask = |m: &Map| {
                let t = std::time::Instant::now();
                let mut n = 0u32;
                for _ in 0..rounds {
                    for &(px, pz) in &at {
                        for z in pz - 12..=pz + 12 {
                            for x in px - 12..=px + 12 {
                                n +=
                                    u32::from(std::hint::black_box(m.get(x, z)).0 <= BLOCK_TICKING);
                            }
                        }
                    }
                }
                std::hint::black_box(n);
                t.elapsed().as_secs_f64() * 1e3 / rounds as f64
            };
            println!(
                "{players} players: spacing={spacing} distance={distance}: scalar/selected/tiled build {map_build:.3}/{selected_build:.3}/{tiled_build:.3} ms, {} lookups {:.3}/{:.3}/{:.3} ms",
                players * 625,
                ask(&map),
                ask(&selected),
                ask(&tiled)
            );
        }
    }
}

#[cfg(test)]
mod tiled_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn tiles_match_scalar_levels_with_overlaps_and_portals() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: i32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % (2 * n as u64 + 1)) as i32 - n
        };
        for case in 0..60 {
            let s = Sources {
                players: (0..case % 13)
                    .map(|_| (next(4000), next(4000)))
                    .chain([(15, -16), (16, -15)])
                    .collect(),
                forced: (0..case % 4).map(|_| (next(100), next(100))).collect(),
                // Saved tickets keep any level: these reach from no chunk to
                // past a tile.
                portal: (0..case % 5)
                    .map(|i| ((next(100), next(100)), [30, 12, 31, 32, 40][i]))
                    .chain([((16, -16), PORTAL_LEVEL)])
                    .collect(),
                spawn: vec![((15, -16), 3)],
                dragon: (case % 4 == 0).then(|| (next(100), next(100))),
                viewed: Vec::new(),
                view_distance: [0, 2, 10, 32][case % 4],
                simulation_distance: [32, 10, 2, 0][(case / 4) % 4],
            };
            let expected = compute_sparse(&s);
            let tiled = Tiled::new(&s, true);
            for (&(x, z), &want) in &expected {
                assert_eq!(tiled.get(x, z), want, "case {case}, {x}, {z}");
            }
            // Query a fixed neighbourhood of every source, including holes
            // and negative coordinates, without depending on the tile layout.
            for &(cx, cz) in s
                .players
                .iter()
                .chain(&s.forced)
                .chain(s.portal.iter().map(|(p, _)| p))
            {
                for dz in -48..=48 {
                    for dx in -48..=48 {
                        let key = (cx + dx, cz + dz);
                        assert_eq!(
                            tiled.get(key.0, key.1),
                            expected.get(&key).copied().unwrap_or(NONE),
                            "case {case}, {key:?}"
                        );
                    }
                }
            }
            assert_eq!(tiled.get(50_000, -50_000), NONE);
        }
    }

    #[test]
    fn random_tick_keys_match_random_ticking_in_fastutil_order() {
        let mut tickets = ChunkTickets::default();
        assert!(tickets.levels().random_tick_keys().is_none());

        for players in [vec![(0, 0), (5, -3)], vec![(-1000, -1000), (1000, 1000)]] {
            tickets.update(Some(Sources {
                players,
                forced: vec![(20, 20)],
                portal: vec![],
                spawn: vec![],
                dragon: None,
                viewed: vec![],
                view_distance: 8,
                simulation_distance: 6,
            }));
            let levels = tickets.levels();
            let keys = levels
                .random_tick_keys()
                .expect("ticketed levels have keys");
            let set: std::collections::HashSet<(i32, i32)> = keys.iter().copied().collect();
            assert_eq!(set.len(), keys.len(), "keys must be unique");
            if set.contains(&(0, 0)) {
                assert_eq!(keys[0], (0, 0), "fastutil yields null key 0 first");
            }
            for &(x, z) in keys {
                assert!(
                    levels.random_ticking(x, z),
                    "key ({x},{z}) must random tick"
                );
            }
            for &(px, pz) in &[(-1000, -1000), (0, 0), (5, -3), (20, 20), (1000, 1000)] {
                for dz in -10..=10 {
                    for dx in -10..=10 {
                        let k = (px + dx, pz + dz);
                        assert_eq!(
                            levels.random_ticking(k.0, k.1),
                            set.contains(&k),
                            "mismatch at {k:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn natural_spawn_chunks_matches_vanilla_fixed_distance_tracker_order() {
        let mut spawn = NaturalSpawnChunks::new();
        assert_eq!(spawn.count(), 0);
        assert_eq!(spawn.distance(ChunkPos::new(0, 0)), 10);

        spawn.add_player(SectionPos::new(0, 4, 0));
        let first: Vec<ChunkPos> = spawn.candidates().collect();
        assert_eq!(first.len(), 17 * 17);
        assert_eq!(first[0], ChunkPos::new(0, 0));
        assert_eq!(spawn.distance(ChunkPos::new(0, 0)), 0);
        assert_eq!(spawn.distance(ChunkPos::new(8, -8)), 8);
        assert_eq!(spawn.distance(ChunkPos::new(9, 0)), 10);

        // Rebuild the exact BFS insertion sequence into a raw Long2ByteOpenHashMap to verify order parity.
        let mut reference = Long2ByteOpenHashMap::default();
        reference.set_default_return_value(10);
        let mut queue = std::collections::VecDeque::new();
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
        let expected: Vec<ChunkPos> = reference.keys().map(ChunkPos::unpack).collect();
        assert_eq!(first, expected);

        // Two players in one chunk: removing one keeps the chunk at distance 0 until the last leaves.
        spawn.add_player(SectionPos::new(0, 8, 0));
        spawn.remove_player(SectionPos::new(0, 4, 0));
        assert_eq!(spawn.count(), 17 * 17);
        assert_eq!(spawn.distance(ChunkPos::new(0, 0)), 0);

        // Moving the remaining player shifts the square via fastutil backward-shift removals and puts.
        spawn.remove_player(SectionPos::new(0, 8, 0));
        spawn.add_player(SectionPos::new(1, 4, 0));
        let moved: Vec<ChunkPos> = spawn.candidates().collect();
        assert_eq!(moved.len(), 17 * 17);
        assert_eq!(spawn.distance(ChunkPos::new(-8, 0)), 10);
        assert_eq!(spawn.distance(ChunkPos::new(9, 0)), 8);
        assert_eq!(spawn.distance(ChunkPos::new(1, 0)), 0);
        assert_eq!(moved[0], ChunkPos::new(0, 0));

        // Removing the last player empties the candidate set completely.
        spawn.remove_player(SectionPos::new(1, 4, 0));
        assert_eq!(spawn.count(), 0);
        assert!(spawn.candidates().next().is_none());
    }

    fn one(players: Vec<(i32, i32)>) -> Option<Sources> {
        Some(Sources {
            players,
            view_distance: 8,
            simulation_distance: 6,
            ..Sources::default()
        })
    }

    #[test]
    fn the_ticket_owner_yields_the_counters_candidates_from_player_moves() {
        let mut tickets = ChunkTickets::default();
        let mut counter = NaturalSpawnChunks::new();
        tickets.update(one(vec![(0, 0), (3, 1)]));
        counter.add_player(SectionPos::new(0, 0, 0));
        counter.add_player(SectionPos::new(3, 0, 1));
        tickets.update(one(vec![(1, 0), (3, 1)]));
        counter.remove_player(SectionPos::new(0, 0, 0));
        counter.add_player(SectionPos::new(1, 0, 0));
        let owned: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(owned, counter.candidates().collect::<Vec<_>>());
        tickets.update(None);
        assert_eq!(tickets.natural_spawn_chunk_count(), 0);
    }

    #[test]
    fn a_shared_spawn_row_goes_with_its_last_lease_only() {
        let mut tickets = ChunkTickets::default();
        let kind = SpawnTicketKind::Player;
        let first = tickets.hold_spawn(None, (4, 4), kind);
        let second = tickets.hold_spawn(None, (4, 4), kind);
        tickets.release_spawn(first);
        assert_eq!(tickets.spawn_areas().count(), 1);
        assert!(tickets.holds_spawn_lease(second));
        tickets.release_spawn(second);
        assert_eq!(tickets.spawn_areas().count(), 0);
    }

    #[test]
    fn a_stale_lease_never_erases_a_newer_row() {
        let mut tickets = ChunkTickets::default();
        let kind = SpawnTicketKind::Search;
        let stale = tickets.hold_spawn(None, (0, 0), kind);
        for _ in 0..=kind.timeout() {
            tickets.tick_spawn(|_| true);
        }
        assert_eq!(tickets.spawn_areas().count(), 0);
        let fresh = tickets.hold_spawn(None, (0, 0), kind);
        tickets.release_spawn(stale);
        assert!(tickets.holds_spawn_lease(fresh));
        assert_eq!(tickets.spawn_areas().count(), 1);
    }

    #[test]
    fn another_joins_release_keeps_a_placed_joins_row_until_its_timeout() {
        let mut tickets = ChunkTickets::default();
        let kind = SpawnTicketKind::Player;
        let placed = tickets.hold_spawn(None, (4, 4), kind);
        let leaving = tickets.hold_spawn(None, (4, 4), kind);
        tickets.add_spawn((4, 4), kind);
        tickets.hand_off_spawn(placed);
        tickets.release_spawn(leaving);
        assert_eq!(tickets.spawn_areas().count(), 1);
        for _ in 0..kind.timeout() {
            tickets.tick_spawn(|_| true);
        }
        assert_eq!(tickets.spawn_areas().count(), 1);
        tickets.tick_spawn(|_| true);
        assert_eq!(tickets.spawn_areas().count(), 0);
    }

    #[test]
    fn two_players_exchanging_chunks_still_move_in_the_counter_and_tracker() {
        let (a, b) = ((0, 0), (3, 0));
        let seat = |first: (i32, i32), second: (i32, i32)| {
            [(Occupant::Guest(1), first), (Occupant::Guest(2), second)]
        };
        let mut tickets = ChunkTickets::default();
        tickets.update_occupied(&seat(a, b), one(Vec::new()));
        tickets.update_occupied(&seat(b, a), one(Vec::new()));
        let mut counter = NaturalSpawnChunks::new();
        counter.add_player(SectionPos::new(a.0, 0, a.1));
        counter.add_player(SectionPos::new(b.0, 0, b.1));
        counter.remove_player(SectionPos::new(a.0, 0, a.1));
        counter.add_player(SectionPos::new(b.0, 0, b.1));
        counter.remove_player(SectionPos::new(b.0, 0, b.1));
        counter.add_player(SectionPos::new(a.0, 0, a.1));
        let owned: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(owned, counter.candidates().collect::<Vec<_>>());
    }

    fn counter_after(steps: &[(bool, (i32, i32))]) -> Vec<ChunkPos> {
        let mut counter = NaturalSpawnChunks::new();
        for &(add, (x, z)) in steps {
            let section = SectionPos::new(x, 0, z);
            if add {
                counter.add_player(section);
            } else {
                counter.remove_player(section);
            }
        }
        counter.candidates().collect()
    }

    #[test]
    fn moves_replay_in_the_order_they_were_accepted_not_in_seat_order() {
        let (a, b, c, d) = ((0, 0), (3, 0), (6, 4), (-5, 2));
        let (first, second) = (Occupant::Guest(1), Occupant::Guest(2));
        let mut tickets = ChunkTickets::default();
        tickets.update_occupied(&[(first, a), (second, b)], one(Vec::new()));
        tickets.record_player_section_change(second, Some(c));
        tickets.record_player_section_change(first, Some(d));
        tickets.update_occupied(&[(first, d), (second, c)], one(Vec::new()));
        let arrival = [
            (true, a),
            (true, b),
            (false, b),
            (true, c),
            (false, a),
            (true, d),
        ];
        let owned: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(owned, counter_after(&arrival));
        assert!(tickets.section_queue.is_empty());
    }

    #[test]
    fn a_move_out_and_back_before_the_update_applies_both_section_changes() {
        let (a, b, far) = ((0, 0), (3, 0), (40, 40));
        let (first, second) = (Occupant::Guest(1), Occupant::Guest(2));
        let mut tickets = ChunkTickets::default();
        tickets.update_occupied(&[(first, a), (second, b)], one(Vec::new()));
        tickets.record_player_section_change(first, Some(far));
        tickets.record_player_section_change(first, Some(a));
        tickets.update_occupied(&[(first, a), (second, b)], one(Vec::new()));
        let churn = [
            (true, a),
            (true, b),
            (false, a),
            (true, far),
            (false, far),
            (true, a),
        ];
        let owned: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(owned, counter_after(&churn));
        assert!(tickets.section_queue.is_empty());
    }

    #[test]
    fn join_move_and_leave_in_one_interval_replays_all_transitions_in_order() {
        let (anchor, join_at, move_to) = ((0, 0), (3, 0), (12, 6));
        let (first, transient) = (Occupant::Guest(1), Occupant::Guest(2));
        let mut tickets = ChunkTickets::default();
        tickets.update_occupied(&[(first, anchor)], one(Vec::new()));
        tickets.record_player_section_change(transient, Some(join_at));
        tickets.record_player_section_change(transient, Some(move_to));
        tickets.record_player_section_change(transient, None);
        tickets.update_occupied(&[(first, anchor)], one(Vec::new()));
        let expected = [
            (true, anchor),
            (true, join_at),
            (false, join_at),
            (true, move_to),
            (false, move_to),
        ];
        let owned: Vec<ChunkPos> = tickets.spawn_candidates().collect();
        assert_eq!(owned, counter_after(&expected));
        assert!(tickets.section_queue.is_empty());
    }
}
