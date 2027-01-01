//! Resident client world: streamed chunk columns plus the bookkeeping the game
//! loop needs to relight and remesh after edits.
use crate::{
    biome::Biomes,
    chunk::{CellEdit, Chunk, ColumnLayout, ConnectionCell, LevelShape},
    fast_hash::{FxHashMap, FxHashSet},
    section_mask::SectionMask,
};
use std::sync::{Arc, OnceLock};
use sunrise_core::{
    identifier::Identifier,
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, LevelRandom},
    short_open_set::ShortOpenHashSet,
};
use sunrise_world::registry::BlockStateId;

mod extra_models;
pub mod loan;
mod path_type_cache;
mod pending_entity;
pub use pending_entity::{EntityLoadReason, EntityReadGen, LoadedEntityChunk, PendingEntity};

mod modified;
pub use modified::{ChunkMark, ModifiedChunks};

mod time;
pub use time::{DayClock, WorldTime};

/// Sections (x, section index, z) waiting to be remeshed, kept by column
/// (a bit per section index), so the mesh scheduler looks at each column once
/// rather than at every section of it.
#[derive(Clone, Debug, Default)]
pub struct DirtySections {
    columns: FxHashMap<(i32, i32), SectionMask>, // LOOKUP
    // Raw input changes since the streamer last invalidated cached decisions. An answer changing
    // the mesh of a neighbour does not change that neighbour's raw input.
    visibility_edits: Option<FxHashMap<(i32, i32), SectionMask>>, // LOOKUP
}
impl DirtySections {
    pub fn insert(&mut self, key @ (x, sy, z): (i32, i32, i32)) {
        self.insert_mesh(key);
        if let Some(edits) = &mut self.visibility_edits {
            edits.entry((x, z)).or_default().insert(sy as usize);
        }
    }
    /// Mark all sections in `mask` dirty for column `(x, z)`.
    pub fn insert_column_mask(&mut self, key: (i32, i32), mask: SectionMask) {
        self.insert_mesh_column_mask(key, mask);
        if let Some(edits) = &mut self.visibility_edits {
            *edits.entry(key).or_default() |= mask;
        }
    }
    pub fn insert_mesh(&mut self, (x, sy, z): (i32, i32, i32)) {
        debug_assert!((0..SectionMask::CAPACITY as i32).contains(&sy));
        self.columns.entry((x, z)).or_default().insert(sy as usize);
    }
    pub fn insert_mesh_column_mask(&mut self, key: (i32, i32), mask: SectionMask) {
        *self.columns.entry(key).or_default() |= mask;
    }
    pub fn track_visibility_edits(&mut self, listening: bool) {
        self.visibility_edits = listening.then(FxHashMap::default);
    }
    pub fn visibility_edits(&mut self) -> impl Iterator<Item = ((i32, i32), SectionMask)> + '_ {
        self.visibility_edits
            .iter_mut()
            .flat_map(|edits| edits.drain())
    }
    pub fn visibility_edited(&self, (x, sy, z): (i32, i32, i32)) -> bool {
        self.visibility_edits
            .as_ref()
            .and_then(|edits| edits.get(&(x, z)))
            .is_some_and(|mask| mask.contains(sy as usize))
    }
    pub fn contains(&self, &(x, sy, z): &(i32, i32, i32)) -> bool {
        (0..SectionMask::CAPACITY as i32).contains(&sy)
            && self
                .columns
                .get(&(x, z))
                .is_some_and(|m| m.contains(sy as usize))
    }
    /// The dirty section indexes of column (x, z), removed.
    pub fn take_column(&mut self, x: i32, z: i32) -> SectionMask {
        self.columns.remove(&(x, z)).unwrap_or_default()
    }
    /// Keep the columns `keep` accepts.
    pub fn retain_columns(&mut self, mut keep: impl FnMut(i32, i32) -> bool) {
        self.columns.retain(|&(x, z), _| keep(x, z)); // ORDER-FREE: filter by key, kept order unobservable
    }
    /// The columns holding dirty sections, with their section indexes.
    pub fn columns(&self) -> impl Iterator<Item = ((i32, i32), SectionMask)> + '_ {
        self.columns.iter().map(|(&c, &m)| (c, m)) // ORDER-FREE: render mesh scheduling only, no wire, RNG or save order
    }
    pub fn clear(&mut self) {
        self.columns.clear();
        if let Some(edits) = &mut self.visibility_edits {
            edits.clear();
        }
    }
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }
    /// How many sections are dirty.
    pub fn len(&self) -> usize {
        self.columns.values().map(SectionMask::len).sum() // ORDER-FREE: sum
    }
}

/// Per-holder pending block-change sets matching `ChunkHolder.changedBlocksPerSection`.
#[derive(Clone, Debug)]
pub struct HolderChanges {
    // ORDER: ChunkHolder.changedBlocksPerSection
    sections: Box<[Option<ShortOpenHashSet>]>,
    has_changed_sections: bool,
    min_section: i32,
}

impl HolderChanges {
    pub fn new(min_section: i32, section_count: usize) -> Self {
        Self {
            sections: vec![None; section_count].into_boxed_slice(),
            has_changed_sections: false,
            min_section,
        }
    }

    pub fn for_shape(shape: LevelShape) -> Self {
        Self::new(shape.min_section(), shape.section_count())
    }

    pub fn has_changed_sections(&self) -> bool {
        self.has_changed_sections
    }

    /// Record a block change and return true when this holder had no changed section yet.
    pub fn blocks_changed(&mut self, pos: BlockPos) -> bool {
        let Some(index) = (pos.y >> 4)
            .checked_sub(self.min_section)
            .and_then(|offset| usize::try_from(offset).ok())
            .filter(|&index| index < self.sections.len())
        else {
            return false;
        };
        let had = self.has_changed_sections;
        let set = self.sections[index].get_or_insert_with(|| {
            self.has_changed_sections = true;
            ShortOpenHashSet::default()
        });
        set.add(pos.section_relative() as i16);
        !had
    }

    /// Drain changed sections in ascending section-index order, nulling each slot on rollover.
    pub fn take_sections(&mut self) -> DrainSections<'_> {
        self.has_changed_sections = false;
        DrainSections {
            sections: &mut self.sections,
            next_index: 0,
            min_section: self.min_section,
        }
    }
}

/// Ascending section-index drain over a [`HolderChanges`] that nulls every slot on rollover.
pub struct DrainSections<'a> {
    // ORDER: ChunkHolder.changedBlocksPerSection
    sections: &'a mut [Option<ShortOpenHashSet>],
    next_index: usize,
    min_section: i32,
}

impl Iterator for DrainSections<'_> {
    type Item = (i32, ShortOpenHashSet);

    fn next(&mut self) -> Option<Self::Item> {
        while self.next_index < self.sections.len() {
            let index = self.next_index;
            self.next_index += 1;
            if let Some(set) = self.sections[index].take() {
                return Some((self.min_section + index as i32, set));
            }
        }
        None
    }
}

impl Drop for DrainSections<'_> {
    fn drop(&mut self) {
        for slot in &mut self.sections[self.next_index..] {
            *slot = None;
        }
    }
}

/// Chunk holders queued for broadcast in first-change order (`ChunkMap.chunksToBroadcast` arrival).
#[derive(Clone, Debug, Default)]
pub struct BroadcastQueue {
    holders: Vec<ChunkPos>,
}

impl BroadcastQueue {
    pub fn holders(&self) -> &[ChunkPos] {
        &self.holders
    }

    pub fn is_empty(&self) -> bool {
        self.holders.is_empty()
    }
}

/// The level's per-holder section change sets and their first-change broadcast queue, kept between sends.
#[derive(Clone, Debug, Default)]
pub struct PendingBlockChanges {
    // LOOKUP
    by_chunk: FxHashMap<ChunkPos, HolderChanges>,
    queue: BroadcastQueue,
}

impl PendingBlockChanges {
    /// `ChunkHolder.blockChanged` on a holder of `section_count` sections from `min_section`.
    pub fn blocks_changed(
        &mut self,
        pos: BlockPos,
        min_section: i32,
        section_count: usize,
    ) -> bool {
        let chunk = pos.chunk();
        let holder = self
            .by_chunk
            .entry(chunk)
            .or_insert_with(|| HolderChanges::new(min_section, section_count));
        if holder.blocks_changed(pos) {
            self.queue.holders.push(chunk);
            true
        } else {
            false
        }
    }

    pub fn queue(&self) -> &BroadcastQueue {
        &self.queue
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Visit each queued holder in first-change order and roll over its section sets.
    pub fn for_each_holder(&mut self, visit: impl FnMut(ChunkPos, DrainSections<'_>)) {
        self.drain_except(|_| false, visit);
    }

    /// [`Self::for_each_holder`] that leaves the holders `defer` names queued with their sets.
    pub fn drain_except(
        &mut self,
        defer: impl Fn(ChunkPos) -> bool,
        mut visit: impl FnMut(ChunkPos, DrainSections<'_>),
    ) {
        let mut kept = Vec::new();
        for chunk in std::mem::take(&mut self.queue.holders) {
            if defer(chunk) {
                kept.push(chunk);
                continue;
            }
            if let Some(mut holder) = self.by_chunk.remove(&chunk)
                && holder.has_changed_sections()
            {
                visit(chunk, holder.take_sections());
            }
        }
        self.queue.holders = kept;
    }
}

/// What a reader caching column data compares: column revisions, level shape and air state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldDomainRevisions {
    pub chunks: crate::chunk_map::ChunkDomainRevisions,
    pub shape: LevelShape,
    pub air: BlockStateId,
}

/// One write to a sculk-watched block state with the retiring sculk row's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchedWrite {
    pub pos: (i32, i32, i32),
    pub old: u32,
    pub new: u32,
    pub retired_generation: Option<u64>,
}

impl WatchedWrite {
    /// Captures retiring sculk identity from a known pre-write row.
    pub fn from_retiring(
        pos: (i32, i32, i32),
        old: u32,
        new: u32,
        old_watched: bool,
        row: Option<&crate::containers::BlockEntity>,
        generation: Option<u64>,
    ) -> Self {
        let retired_generation =
            if old_watched && matches!(row, Some(crate::containers::BlockEntity::Sculk(_))) {
                generation
            } else {
                None
            };
        Self {
            pos,
            old,
            new,
            retired_generation,
        }
    }
}

pub struct World {
    // Initialized only for a logical server level, then borrowed by every AI worker.
    path_type_cache: OnceLock<path_type_cache::PathTypeCache>,
    /// The dimension type's fire-source tag, resolved at entry and data reload.
    pub infiniburn: Option<Arc<sunrise_world::level::data::BlockSet>>,
    /// `sunrise:golem_heads`, resolved with the mods' and data packs' members at entry and on every tag install.
    pub golem_heads: Option<Arc<sunrise_world::level::data::BlockSet>>,
    /// Server-owned mod data attached to this dimension.
    pub attachments: sunrise_mod_runtime::attachments::Attachments,
    /// Mod-owned watered areas; never serialized with the world.
    pub water_tickets: sunrise_mod_runtime::water_tickets::WaterTickets,
    /// The holders with accepted sync updates since the last flush, whose changes
    /// `flush_attachment_sync` sends.
    pub attachment_syncs: FxHashSet<sunrise_mod_runtime::attachments::Holder>, // LOOKUP
    /// Block entities a moving piston landed since the last flush, whose
    /// synced attachments `flush_attachment_sync` sends whole (#3184).
    pub attachment_landings: FxHashSet<sunrise_mod_runtime::attachments::Holder>, // LOOKUP
    /// The capability generations mods' providers advanced here
    /// (`level_invalidate_capabilities`), which kept capabilities compare.
    pub capability_generations: sunrise_mod_runtime::capability_generations::CapabilityGenerations,
    /// The level's build range and skylight (its dimension type); its
    /// chunks hold `shape.column()`.
    pub shape: LevelShape,
    pub fast_lava: bool,
    /// The id of the chunk generator the server built this level with, as
    /// `BuiltInRegistries.CHUNK_GENERATOR` names its codec; None on a client.
    pub generator_type: Option<Identifier>,
    pub chunks: crate::chunk_map::ChunkMap,
    /// The light the columns that left the level keep (`light_border.rs`).
    pub(crate) border: crate::fast_hash::FxHashMap<(i32, i32), crate::light_border::Border>, // LOOKUP
    /// Published section support of proto neighbours of saved columns.
    pub(crate) proto_light_support: crate::fast_hash::FxHashMap<(i32, i32), SectionMask>, // LOOKUP
    /// `Level.random`, read through `get`/`get_mut` and lent whole to one loan at a time.
    pub random: loan::Lendable<LevelRandom, loan::RandomField>,
    pub revision: u64,
    pub air: BlockStateId,
    /// Sections whose geometry changed and need remeshing.
    pub dirty_sections: DirtySections,
    /// Chunks whose light must be recomputed.
    pub dirty_light: crate::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
    /// Edits on lit chunks (position, old state, new state), relit
    /// incrementally by streaming.
    pub light_edits: Vec<((i32, i32, i32), u32, u32)>,
    /// Where each light check queued since the last ask sits in `light_edits`, so a repeated
    /// check at the same position queues nothing, as `LevelLightEngine.checkBlock` queues into a
    /// set. An index that no longer holds its position (drained, rolled back) is ignored.
    pub light_checks: crate::fast_hash::FxHashMap<(i32, i32, i32), usize>, // LOOKUP
    /// Saved entities of chunks that just loaded, spawned by the game.
    pub loaded_entities: Vec<LoadedEntityChunk>,
    /// Chunks loaded since the level's last pass, their entity sections not
    /// ready yet (`PersistentEntitySectionManager`'s PENDING), empty ones too:
    /// the pass ends by readying them (`processPendingLoads`).
    pub entities_pending: FxHashSet<(i32, i32)>, // LOOKUP
    /// Chunks that just came into this level from a worker, and whether each
    /// was generated rather than read from the save: the game tells native mods.
    pub loaded_chunks: Vec<(i32, i32, bool)>,
    /// Chunks changed since the last save.
    pub modified: ModifiedChunks,
    /// Block entities, and the order they tick in.
    pub block_entities: crate::block_entities::BlockEntities,
    /// Carrier transfer fences: the world cells and carriers locked
    /// while a carrier operation runs between prepared and committed
    /// (the game's carrier transfers). Empty, one load, when no
    /// operation is in flight.
    pub carrier_fences: crate::carrier_fences::Fences,
    /// Each chest's `ContainerOpenersCounter`: opener count and largest
    /// interaction range.
    pub chest_openers: FxHashMap<(i32, i32, i32), (i32, f64)>, // LOOKUP
    /// `BaseContainerBlockEntity.name`: custom names of container block entities.
    pub block_names: FxHashMap<(i32, i32, i32), sunrise_core::nbt::Tag>, // LOOKUP
    /// Writes of watched states (`set_watching`): position, previous/new state and retiring sculk identity.
    pub watched_writes: Vec<WatchedWrite>,
    /// `ChunkAccess.inhabitedTime` of resident chunks: ticks a player spent
    /// within spawning range (local difficulty).
    pub inhabited: FxHashMap<(i32, i32), i64>, // LOOKUP
    pub weather: Weather,
    /// Every block position written since the log was last drained, kept
    /// only while the world is open to the network (see `lan`).
    pub block_log: Option<Vec<(i32, i32, i32)>>,
    /// Writes of this tick's block events and block entities, held out of
    /// the log while it is sent: they go out with the next tick's.
    pub block_log_held: Vec<(i32, i32, i32)>,
    /// The holders' pending block changes: the owner of what the block broadcast sends, `block_log` being the position view derived beside it.
    pub pending_blocks: PendingBlockChanges,
    /// Positions whose connection cell changed or was cleared since publication. Kept only while
    /// the world is open to the network, alongside the vanilla block log.
    pub connection_group_log: Option<FxHashSet<(i32, i32, i32)>>, // LOOKUP
    /// Only an authoritative world expires connection cells on storage replacement. Client cells
    /// come with the verified block from the server.
    group_lifetime: Option<Arc<sunrise_world::level::Behaviours>>,
    /// Every write since the mobs last ticked (position, old and new state),
    /// for `ServerLevel.sendBlockUpdated`'s path recomputing; kept only while
    /// the mobs of this world tick (`game/mobs/creatures/mod.rs`).
    pub path_writes: Option<Vec<((i32, i32, i32), u32, u32)>>,
    /// The chunks changed in bulk (`edit_runs`) since the log was last
    /// drained, kept while `block_log` is: sent to the players whole.
    pub bulk_log: FxHashSet<(i32, i32)>, // LOOKUP
    /// Explicit resends with their light-completion markers (`ChunkResend`). Unlike bulk edits,

    /// these do not refresh far terrain for a client that hasn't received the chunk.
    pub chunk_resends: FxHashMap<(i32, i32), ChunkResend>,

    // LOOKUP
    /// The sections whose light changed since the log was last drained, as
    /// a bit per section of each column, kept while `block_log` is
    /// (`ChunkHolder.sectionLightChanged`).
    /// Pending network light updates, indexed from the column's lower light pad.
    pub light_log: Option<crate::fast_hash::FxHashMap<(i32, i32), SectionMask>>, // LOOKUP
    /// The villager POIs of each section (`PoiManager`'s sections).
    pub pois: crate::poi_sections::PoiSections<sunrise_world::poi::PoiIdentity>,
    /// Moving-piston states removed during the last tick; retained until the
    /// final block mesh is visible.
    pub moving_piston_fallback: Vec<([i32; 3], sunrise_world::piston_shape::MovingPistonState)>,
    /// The moving-piston block entities of the level, by position, copied
    /// from the block ticks after each tick: collision and rendering read them.
    pub moving_pistons: Vec<([i32; 3], sunrise_world::piston_shape::MovingPistonState)>,
    /// The `ShulkerBoxBlockEntity` lid state of the level, by position, copied
    /// from the block entities after each tick: the collision queries read it
    /// (`ShulkerBoxBlockEntity.getBoundingBox`), as `moving_pistons` for pistons.
    pub shulkers: FxHashMap<[i32; 3], crate::shulker_box::Shulker>, // LOOKUP
}
/// `Level.isRaining` and `isThundering` compare interpolated float strengths to doubles.
/// Use zero strengths for a level that cannot have weather.
pub fn weather_flags((rain, thunder): (f32, f32)) -> (bool, bool) {
    (f64::from(rain) > 0.2, f64::from(thunder) > 0.9)
}

/// The server-global weather timers and flags (`ServerLevelData`'s `WeatherData`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeatherParams {
    pub clear_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
}
impl WeatherParams {
    /// The timers of `advanceWeatherCycle`, which run only while
    /// `advance_weather` is on.
    pub fn tick_timers(&mut self, random: &mut impl sunrise_core::random::RandomSource) {
        let mut uniform =
            |min: i32, max: i32| min + random.next_int_bound(max - min + 1).unwrap_or(0);
        if self.clear_time > 0 {
            self.clear_time -= 1;
            self.thunder_time = if self.thundering { 0 } else { 1 };
            self.rain_time = if self.raining { 0 } else { 1 };
            self.thundering = false;
            self.raining = false;
        } else {
            if self.thunder_time > 0 {
                self.thunder_time -= 1;
                if self.thunder_time == 0 {
                    self.thundering = !self.thundering;
                }
            } else if self.thundering {
                self.thunder_time = uniform(3600, 15600);
            } else {
                self.thunder_time = uniform(12000, 180000);
            }
            if self.rain_time > 0 {
                self.rain_time -= 1;
                if self.rain_time == 0 {
                    self.raining = !self.raining;
                }
            } else if self.raining {
                self.rain_time = uniform(12000, 24000);
            } else {
                self.rain_time = uniform(12000, 180000);
            }
        }
    }
}

/// One level's rain and thunder interpolants; the timers and flags are the server's `WeatherParams`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Weather {
    pub rain_level: (f32, f32),
    pub thunder_level: (f32, f32),
}
impl Weather {
    /// The rain and thunder level fade at the end of `advanceWeatherCycle`,
    /// which runs whatever `advance_weather` says, so `/weather` still shows.
    pub fn tick_levels(&mut self, params: &WeatherParams) {
        self.thunder_level.0 = self.thunder_level.1;
        self.thunder_level.1 =
            (self.thunder_level.1 + if params.thundering { 0.01 } else { -0.01 }).clamp(0.0, 1.0);
        self.rain_level.0 = self.rain_level.1;
        self.rain_level.1 =
            (self.rain_level.1 + if params.raining { 0.01 } else { -0.01 }).clamp(0.0, 1.0);
    }
    /// `Level.setRainLevel` and `Level.setThunderLevel`: clamp both strengths to
    /// `[0, 1]` and set both the previous and current interpolants.
    pub fn set_levels(&mut self, rain: f32, thunder: f32) {
        let rain = rain.clamp(0.0, 1.0);
        let thunder = thunder.clamp(0.0, 1.0);
        self.rain_level = (rain, rain);
        self.thunder_level = (thunder, thunder);
    }

    /// The levels at their targets at once (rain 1 while it rains, else 0, and thunder the
    /// same), both halves, so the frame shows them at any partial tick: a frozen world under
    /// `SUNRISE_STILL`, which would otherwise have to run about a hundred ticks to fade them.
    pub fn settle_levels(&mut self, params: &WeatherParams) {
        let target = |on: bool| if on { 1.0 } else { 0.0 };
        self.set_levels(target(params.raining), target(params.thundering));
    }
    /// Level.getRainLevel / getThunderLevel (thunder scales with rain).
    pub fn levels(&self, partial: f32) -> (f32, f32) {
        let rain = self.rain_level.0 + (self.rain_level.1 - self.rain_level.0) * partial;
        let thunder =
            self.thunder_level.0 + (self.thunder_level.1 - self.thunder_level.0) * partial;
        (rain, thunder * rain)
    }
    /// `ClientPacketListener.handleGameEvent`'s weather events, the player's level's or a viewed
    /// level's: START_RAINING (1), STOP_RAINING (2), RAIN_LEVEL_CHANGE (7) and
    /// THUNDER_LEVEL_CHANGE (8), with the event's `param`. Any other event is not the weather's.
    pub fn game_event(&mut self, params: &mut WeatherParams, event: u8, param: f32) {
        match event {
            1 => {
                params.raining = true;
                self.rain_level = (0.0, 0.0);
            }
            2 => {
                params.raining = false;
                self.rain_level = (1.0, 1.0);
            }
            7 => {
                self.rain_level = (param, param);
                params.raining = param > 0.0;
            }
            8 => {
                self.thunder_level = (param, param);
                params.thundering = param > 0.0;
            }
            _ => {}
        }
    }
}
impl World {
    /// Install loaded instances, retiring an existing column's block entities even
    /// when the new payload omits their positions. Initial loads need no world scan.
    pub fn load_chunk_block_entities(
        &mut self,
        chunk: (i32, i32),
        entities: Vec<(
            crate::block_entities::Pos,
            crate::chunk::block_entity::BlockEntity,
        )>,
    ) {
        if self.chunks.contains_key(&chunk) {
            let incoming: FxHashSet<_> = entities.iter().map(|(pos, _)| *pos).collect(); // LOOKUP
            crate::spans::time("unload_block_entities", || {
                self.block_entities
                    .unload_column_where(chunk, |p| !incoming.contains(p));
            });
        }
        self.block_entities.load_chunk(entities);
    }
    /// A loaded column's block entities, as fresh instances, with the attachment maps its save
    /// kept for them.
    pub fn install_chunk_block_entities(&mut self, chunk: &mut crate::chunk::Chunk) {
        let key = (chunk.x, chunk.z);
        self.load_chunk_block_entities(key, std::mem::take(&mut chunk.block_entities));
        if let Some(extras) = &chunk.saved {
            for (pos, attachments) in &extras.block_entity_attachments {
                self.block_entities
                    .restore_attachments(*pos, attachments.clone());
            }
        }
    }
    /// Queue ordinary NBT; transient transfer state is never decoded from it.
    pub fn queue_entity_nbt(&mut self, key: (i32, i32), tags: Vec<sunrise_core::nbt::Tag>) {
        self.loaded_entities.push(LoadedEntityChunk {
            key,
            read_gen: EntityReadGen::NonDisk,
            entities: tags.into_iter().map(PendingEntity::from).collect(),
        });
    }

    pub fn new(air: BlockStateId, seed: i64) -> Self {
        Self {
            path_type_cache: OnceLock::new(),
            infiniburn: None,
            golem_heads: None,
            shape: LevelShape::OVERWORLD,
            chunks: Default::default(),
            border: Default::default(),
            proto_light_support: Default::default(),
            random: loan::Lendable::new(LevelRandom::for_level(LegacyRandom::new(seed))),
            revision: 0,
            air,
            fast_lava: false,
            generator_type: None,
            dirty_sections: Default::default(),
            dirty_light: Default::default(),
            light_edits: Vec::new(),
            light_checks: Default::default(),
            loaded_entities: Vec::new(),
            entities_pending: FxHashSet::default(),
            loaded_chunks: Vec::new(),
            modified: ModifiedChunks::default(),
            attachments: Default::default(),
            water_tickets: Default::default(),
            attachment_syncs: FxHashSet::default(),
            attachment_landings: FxHashSet::default(),
            capability_generations: Default::default(),
            block_entities: Default::default(),
            carrier_fences: Default::default(),
            chest_openers: FxHashMap::default(),
            block_names: FxHashMap::default(),
            watched_writes: Vec::new(),
            inhabited: FxHashMap::default(),
            weather: Weather::default(),
            block_log: None,
            block_log_held: Vec::new(),
            pending_blocks: PendingBlockChanges::default(),
            connection_group_log: None,
            group_lifetime: None,
            path_writes: None,
            bulk_log: Default::default(),
            chunk_resends: Default::default(),
            light_log: None,
            moving_piston_fallback: Vec::new(),
            moving_pistons: Vec::new(),
            shulkers: FxHashMap::default(),
            pois: Default::default(),
        }
    }
    /// A controlled blockstate scene for the native scene probes: material
    /// layers, a stepped pyramid and optional extra placements. Not generated terrain.
    pub fn test_scene_with_placements(
        assets: &crate::assets::Assets,
        placements: &[(sunrise_core::position::BlockPos, BlockStateId)],
        radius: i32,
    ) -> crate::Result<Self> {
        let air = assets
            .registry
            .default_state("minecraft:air")
            .ok_or("missing air state")?;
        let mut world = Self::new(air, 0);
        for cz in -radius..=radius {
            for cx in -radius..=radius {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
                for z in 0..16 {
                    for x in 0..16 {
                        for y in 0..4 {
                            let layer = match y {
                                0 => 0,
                                1 | 2 => 1,
                                _ if (cx + cz) & 1 == 0 => 2,
                                _ => 3,
                            };
                            world.set(
                                cx * 16 + x,
                                y,
                                cz * 16 + z,
                                assets.material_states[layer],
                            )?;
                        }
                    }
                }
            }
        }
        for y in 4..11 {
            for z in -10_i32..=10 {
                for x in -10_i32..=10 {
                    if x.abs().max(z.abs()) <= 10 - (y - 4) {
                        world.set(
                            x,
                            y,
                            z,
                            assets.material_states[if y & 1 == 0 { 4 } else { 5 }],
                        )?;
                    }
                }
            }
        }
        for &(position, state) in placements {
            world.set(position.x, position.y, position.z, state)?;
        }
        world.revision = 0;
        Ok(world)
    }
    /// A changed mesh input also affects its neighbouring sections.
    pub fn light_updated(&mut self, x: i32, z: i32, sections: &[usize]) {
        for &sy in sections {
            self.dirty_light_section(x, sy as i32, z);
        }
    }
    /// `ClientPacketListener.readSectionList` requests rebuilds even if a standalone
    /// light packet repeats the same data. Its coordinates include both padding sections.
    pub fn rebuild_packet_light(
        &mut self,
        x: i32,
        z: i32,
        layers: &[sunrise_protocol::chunk::SectionLight],
    ) {
        for (b, (sky, block)) in layers.iter().enumerate() {
            if sky.is_some() || block.is_some() {
                self.dirty_light_section(x, b as i32 - 1, z);
            }
        }
    }
    fn dirty_light_section(&mut self, x: i32, sy: i32, z: i32) {
        let sections = self.layout().sections() as i32;
        for s in (sy - 1).max(0)..=(sy + 1).min(sections - 1) {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.dirty_sections
                        .insert((x.wrapping_add(dx), s, z.wrapping_add(dz)));
                }
            }
        }
    }
    /// The column the level's chunks hold.
    pub fn layout(&self) -> ColumnLayout {
        self.shape.column()
    }
    /// The lowest block Y the level's chunks hold.
    pub fn bottom_y(&self) -> i32 {
        self.layout().min_y()
    }
    /// `Entity.checkBelowWorld`'s floor, `Level.getMinY() - 64`: the level's own
    /// lowest Y (0 in the Nether and the End), not the chunks' widened column.
    /// An entity below it is out of the world.
    pub fn below_world_y(&self) -> f64 {
        f64::from(self.shape.min_y - 64)
    }
    #[inline]
    pub fn chunk_at(&self, cx: i32, cz: i32) -> Option<&Chunk> {
        self.chunks.get(&(cx, cz)).map(Arc::as_ref)
    }
    /// The revision of what the level's columns hold (blocks, light, biomes, saved extras).
    #[inline]
    pub fn content_revision(&self) -> u64 {
        self.chunks.content_revision()
    }
    /// The revision of which of the level's columns are lit and surrounded.
    #[inline]
    pub fn readiness_revision(&self) -> u64 {
        self.chunks.readiness_revision()
    }
    /// The column revisions, level shape and air state a reader caching column data compares.
    #[inline]
    pub fn read_domain_revisions(&self) -> WorldDomainRevisions {
        WorldDomainRevisions {
            chunks: self.chunks.domain_revisions(),
            shape: self.shape,
            air: self.air,
        }
    }
    /// A borrowed reader that pins column `(cx, cz)` and looks its eight neighbours up once each.
    #[inline]
    pub fn chunk_cursor(&self, cx: i32, cz: i32) -> crate::chunk_cursor::ChunkCursor<'_> {
        crate::chunk_cursor::ChunkCursor::new(self, cx, cz)
    }

    /// The biome table index of the noise cell at a block (`ChunkAccess.getNoiseBiome`): a
    /// cell above or below the level reads its top or bottom cells, not the cells the chunks'
    /// widened column holds there (vanilla's Nether and End save none, and read back they
    /// hold the table's first biome). `None` where the chunk isn't loaded.
    pub fn noise_biome(&self, x: i32, y: i32, z: i32) -> Option<u16> {
        self.noise_biome_with_chunk(x, y, z, self.chunk_at(x >> 4, z >> 4))
    }

    /// Reads the noise biome with the caller's lookup result for this column.
    #[inline]
    pub fn noise_biome_with_chunk(
        &self,
        x: i32,
        y: i32,
        z: i32,
        chunk: Option<&Chunk>,
    ) -> Option<u16> {
        let y = y.clamp(self.shape.min_y, self.shape.max_y() - 1);
        Some(chunk?.biome(x, y, z))
    }
    /// `LevelReader.getBiome` (`BiomeManager.getBiome`): the biome table index of the noise cell
    /// `zoom` picks for the block, one of the eight quarts around it and perhaps in a
    /// neighbouring chunk, read as [`noise_biome`](Self::noise_biome) reads it. `None` where that
    /// cell's chunk isn't loaded.
    pub fn biome_at(
        &self,
        zoom: sunrise_core::biome::BiomeZoom,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<u16> {
        let [qx, qy, qz] = zoom.quart_at_block(sunrise_core::position::BlockPos::new(x, y, z));
        self.noise_biome(qx << 2, qy << 2, qz << 2)
    }
    /// `LevelReader.getBiome` name (`None` when the selected cell's chunk is unloaded).
    pub fn biome_name_at<'b>(
        &self,
        zoom: sunrise_core::biome::BiomeZoom,
        biomes: &'b Biomes,
        x: i32,
        y: i32,
        z: i32,
    ) -> Option<&'b str> {
        let biome = self.biome_at(zoom, x, y, z)?;
        Some(&biomes.get(biome).name)
    }
    /// Zoomed biome name when loaded, or side-specific fallback when only the queried column is loaded.
    pub fn biome_name_at_loaded_or<'b>(
        &self,
        zoom: sunrise_core::biome::BiomeZoom,
        biomes: &'b Biomes,
        x: i32,
        y: i32,
        z: i32,
        client_plains_fallback: bool,
    ) -> Option<&'b str> {
        if let Some(name) = self.biome_name_at(zoom, biomes, x, y, z) {
            return Some(name);
        }
        let queried = self.noise_biome(x, y, z)?;
        if client_plains_fallback {
            Some("minecraft:plains")
        } else {
            Some(&biomes.get(queried).name)
        }
    }
    /// One above the highest block Y the level's chunks hold.
    pub fn top_y(&self) -> i32 {
        self.layout().max_y()
    }
    /// Writes the stored state at a resident position and nothing else: no remesh, relight,
    /// block log, path or watched write, and no block entity change. A transaction's tentative
    /// write, which `set` makes real at the root commit or which this takes back on an abort,
    /// so nothing outside sees it. False outside the resident chunks or the world's height.
    pub fn set_stored(&mut self, x: i32, y: i32, z: i32, state: BlockStateId) -> bool {
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
            return false;
        };
        if chunk.section_index(y).is_none() {
            return false;
        }
        let previous = Arc::make_mut(chunk).set(x & 15, y, z & 15, state.0);
        if previous != state.0 {
            self.capability_generations.invalidate_pos((x, y, z));
        }
        true
    }
    /// Resident storage write; marks the touched sections (and neighbours on
    /// section borders) for remeshing and the surrounding chunks for relighting.
    /// Neighbour updates, drops and block entities belong to the gameplay layer.
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: BlockStateId) -> crate::Result<()> {
        self.set_with_notification(x, y, z, state, true)
    }
    /// Mark sections whose mesh depends on `(x, y, z)` dirty: the containing section, its
    /// vertical neighbours on section borders (`height_above`: also `local_y == 1` for
    /// `Connect::Height` two-above checks), and horizontal neighbours (including diagonals) on
    /// chunk borders.
    pub fn mark_remesh_at(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        min_y: i32,
        sections: i32,
        height_above: bool,
    ) {
        let sy = (y - min_y) >> 4;
        let local_y = y & 15;
        let below_reach = if height_above { 1 } else { 0 };
        let mark = |dirty: &mut DirtySections, bx: i32, bz: i32| {
            dirty.insert((bx >> 4, sy, bz >> 4));
            if local_y <= below_reach && sy > 0 {
                dirty.insert((bx >> 4, sy - 1, bz >> 4));
            }
            if local_y == 15 && sy + 1 < sections {
                dirty.insert((bx >> 4, sy + 1, bz >> 4));
            }
        };
        let (bx, bz) = (x & 15, z & 15);
        mark(&mut self.dirty_sections, x, z);
        if bx == 0 {
            mark(&mut self.dirty_sections, x - 1, z);
        } else if bx == 15 {
            mark(&mut self.dirty_sections, x + 1, z);
        }
        if bz == 0 {
            mark(&mut self.dirty_sections, x, z - 1);
        } else if bz == 15 {
            mark(&mut self.dirty_sections, x, z + 1);
        }
        if (bx == 0 || bx == 15) && (bz == 0 || bz == 15) {
            mark(
                &mut self.dirty_sections,
                if bx == 0 { x - 1 } else { x + 1 },
                if bz == 0 { z - 1 } else { z + 1 },
            );
        }
    }
    /// Read the mod-published connection cell at `(x, y, z)`: the empty cell if unset, unloaded
    /// or out of height.
    #[inline]
    pub fn connection_cell(&self, x: i32, y: i32, z: i32) -> ConnectionCell {
        self.chunks
            .get(&(x >> 4, z >> 4))
            .map(|chunk| chunk.connection_cell(x & 15, y, z & 15))
            .unwrap_or_default()
    }
    /// Read the mod-published connection group at `(x, y, z)`, or `None` if unset / unloaded /
    /// out of height.
    #[inline]
    pub fn connection_group(&self, x: i32, y: i32, z: i32) -> Option<u64> {
        self.connection_cell(x, y, z).group
    }
    /// Replace the whole connection cell in resident storage only, without logging or remeshing.
    pub fn set_connection_cell_stored(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        cell: ConnectionCell,
    ) -> bool {
        self.write_connection_cell((x, y, z), CellEdit::Cell(cell), false)
    }

    /// Apply one edit of the cell in resident storage only, with no log or remesh.
    pub fn edit_connection_cell_stored(&mut self, x: i32, y: i32, z: i32, edit: CellEdit) -> bool {
        self.write_connection_cell((x, y, z), edit, false)
    }

    /// Publish a server-side group without changing save or lighting state.
    pub fn set_connection_group(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        group: Option<u64>,
        notify: bool,
    ) -> bool {
        self.edit_connection_cell(x, y, z, CellEdit::Group(group), notify)
    }

    /// Publish one edit of the cell (its group or its appearance, the other kept): remeshes the
    /// cell's section and borders and, with `notify`, enters the cell in the sync log.
    pub fn edit_connection_cell(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        edit: CellEdit,
        notify: bool,
    ) -> bool {
        if !self.write_connection_cell((x, y, z), edit, true) {
            return false;
        }
        if notify && let Some(log) = &mut self.connection_group_log {
            log.insert((x, y, z));
        }
        true
    }

    fn write_connection_cell(
        &mut self,
        (x, y, z): (i32, i32, i32),
        edit: CellEdit,
        publish: bool,
    ) -> bool {
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
            return false;
        };
        let Some(cell) = chunk.dynamic_cell(x & 15, y, z & 15) else {
            return false;
        };
        let previous = chunk
            .connection_groups
            .get(&cell)
            .copied()
            .unwrap_or_default();
        let next = edit.apply(previous);
        if previous == next {
            return false;
        }
        let chunk = Arc::make_mut(chunk);
        chunk.write_connection_cell(cell, next);
        let (min_y, sections) = (chunk.min_y(), chunk.sections.len() as i32);
        if previous.is_empty() != next.is_empty() {
            self.chunks
                .connection_group_changed(!previous.is_empty(), !next.is_empty());
        }
        if publish {
            self.mark_remesh_at(x, y, z, min_y, sections, false);
        }
        true
    }

    pub fn authoritative_group_lifetime(
        &mut self,
        behaviours: Arc<sunrise_world::level::Behaviours>,
    ) {
        self.group_lifetime = Some(behaviours);
    }

    /// Whether this transition ends the lifetime of a connection cell.
    pub(crate) fn replaces_connection_group(&self, old: BlockStateId, new: BlockStateId) -> bool {
        self.group_lifetime
            .as_ref()
            .is_some_and(|b| !b.keeps_block_entity(old, new))
    }

    /// A committed replacement (including a fresh block entity of the same state)
    /// clears this cell, group and appearance, and publishes the clear with the current
    /// block state.
    pub fn invalidate_replaced_group(&mut self, (x, y, z): (i32, i32, i32)) -> bool {
        self.edit_connection_cell(x, y, z, CellEdit::Cell(ConnectionCell::default()), true)
    }

    /// Attach a fresh instance, even over a block of the same state. Payload updates to an
    /// existing instance use `BlockEntities::insert` instead.
    pub fn replace_block_entity(
        &mut self,
        pos: (i32, i32, i32),
        entity: crate::containers::BlockEntity,
    ) {
        if self.group_lifetime.is_some() && self.is_loaded_at(pos.0, pos.1, pos.2) {
            self.invalidate_replaced_group(pos);
        }
        self.block_entities.replace(pos, entity);
    }

    /// A replacement column carries its complete connection cell map. Compare by cell once,
    /// before adopting it, so a bundle never removes and re-adds an unchanged cell.
    pub fn dirty_connection_group_diff(&mut self, old: &Chunk, next: &Chunk) {
        let removed_or_changed = old.connection_groups.iter().filter_map(|(&cell, &value)| {
            (next.connection_groups.get(&cell) != Some(&value)).then_some(cell)
        });
        let new = next
            .connection_groups
            .keys()
            .copied()
            .filter(|cell| !old.connection_groups.contains_key(cell));
        for cell in removed_or_changed.chain(new) {
            let (x, y, z) = next.dynamic_cell_coords(cell);
            self.mark_remesh_at(
                next.x * 16 + i32::from(x),
                y,
                next.z * 16 + i32::from(z),
                next.min_y(),
                next.sections.len() as i32,
                false,
            );
        }
    }
    /// Store a state while controlling whether the change enters the client block log.
    pub fn set_with_notification(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
        notify: bool,
    ) -> crate::Result<()> {
        self.set_watching(x, y, z, state, notify, &[])
    }
    /// `set_with_notification` that also records a write to a state `sculk_watched` marks in `watched_writes`.
    pub fn set_watching(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
        notify: bool,
        sculk_watched: &[bool],
    ) -> crate::Result<()> {
        let Some(chunk) = self.chunks.get_mut(&(x >> 4, z >> 4)) else {
            return Err("write outside resident chunks".into());
        };
        if chunk.section_index(y).is_none() {
            return Err("write outside world height".into());
        }
        let previous = Arc::make_mut(chunk).set(x & 15, y, z & 15, state.0);
        if previous != state.0 {
            self.capability_generations.invalidate_pos((x, y, z));
            if !chunk.connection_groups.is_empty()
                && self.replaces_connection_group(BlockStateId(previous), state)
            {
                self.invalidate_replaced_group((x, y, z));
            }
            self.record_stored_write(
                (x, y, z),
                BlockStateId(previous),
                state,
                notify,
                sculk_watched,
            );
        }
        Ok(())
    }
    /// Start the network block log with nothing pending, as a level opens to players.
    pub fn open_block_log(&mut self) {
        self.block_log = Some(Vec::new());
        self.pending_blocks = PendingBlockChanges::default();
    }
    /// Stop the network block log and drop what was pending, as the last player leaves.
    pub fn close_block_log(&mut self) {
        self.block_log = None;
        self.pending_blocks = PendingBlockChanges::default();
    }
    /// A block change for the network that storage did not record (a notification): pending for its holder, the owner, and in the log once.
    pub fn log_block_change(&mut self, pos: (i32, i32, i32)) {
        if let Some(log) = &mut self.block_log {
            if !log.contains(&pos) {
                log.push(pos);
            }
            self.pend_block_change(pos);
        }
    }
    /// Queue `pos` on its holder's pending sets only, as a held change returns for the next send.
    pub fn pend_block_change(&mut self, (x, y, z): (i32, i32, i32)) {
        if let Some(chunk) = self.chunks.get(&(x >> 4, z >> 4)) {
            let (min_section, sections) = (chunk.min_y() >> 4, chunk.sections.len());
            self.pending_blocks
                .blocks_changed(BlockPos::new(x, y, z), min_section, sections);
        }
    }
    /// Captures the retiring sculk row's generation before replacement.
    pub fn capture_watched_write(
        &self,
        pos: (i32, i32, i32),
        old: u32,
        new: u32,
        old_watched: bool,
    ) -> WatchedWrite {
        WatchedWrite::from_retiring(
            pos,
            old,
            new,
            old_watched,
            self.block_entities.get(&pos),
            self.block_entities.generation(&pos),
        )
    }
    /// The bookkeeping of a write storage already holds, without storing it again: metadata, save mark, remesh, light and watched writes.
    pub fn record_stored_write(
        &mut self,
        pos: (i32, i32, i32),
        previous: BlockStateId,
        state: BlockStateId,
        notify: bool,
        sculk_watched: &[bool],
    ) {
        self.record_stored_write_with_entity_old(
            pos,
            previous,
            state,
            previous,
            notify,
            sculk_watched,
        );
    }
    /// Like [`Self::record_stored_write`], passing `entity_old` as the prior block state for `block_entities.state_changed`.
    pub fn record_stored_write_with_entity_old(
        &mut self,
        (x, y, z): (i32, i32, i32),
        previous: BlockStateId,
        state: BlockStateId,
        entity_old: BlockStateId,
        notify: bool,
        sculk_watched: &[bool],
    ) {
        let Some(chunk) = self.chunks.get(&(x >> 4, z >> 4)) else {
            return;
        };
        let (min_y, sections) = (chunk.min_y(), chunk.sections.len() as i32);
        let (previous, state) = (previous.0, state.0);
        self.block_entities
            .state_changed((x, y, z), entity_old.0, state);
        let watches = |id: u32| sculk_watched.get(id as usize).copied().unwrap_or(false);
        if watches(previous) || watches(state) {
            let watched = self.capture_watched_write((x, y, z), previous, state, watches(previous));
            self.watched_writes.push(watched);
        }
        self.revision = self.revision.wrapping_add(1);
        if notify && let Some(log) = &mut self.block_log {
            log.push((x, y, z));
            self.pending_blocks.blocks_changed(
                BlockPos::new(x, y, z),
                min_y >> 4,
                sections as usize,
            );
        }
        if let Some(writes) = &mut self.path_writes {
            writes.push(((x, y, z), previous, state));
        }
        self.modified.insert((x >> 4, z >> 4));
        // AO reads a 3x3x3 neighbourhood and connected textures two cells up, so every section the write reaches remeshes.
        self.mark_remesh_at(x, y, z, min_y, sections, true);
        if self.chunks.get(&(x >> 4, z >> 4)).is_some_and(|c| c.lit) {
            self.light_edits.push(((x, y, z), previous, state));
        } else {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.dirty_light.insert(((x >> 4) + dx, (z >> 4) + dz));
                }
            }
        }
    }
    /// `getHeight(Heightmap.Types.WORLD_SURFACE, x, z)`: one above the highest
    /// block that isn't `air`, or the column's minimum Y (also where the chunk
    /// isn't loaded).
    pub fn world_surface(&self, x: i32, z: i32, air: impl Fn(BlockStateId) -> bool) -> i32 {
        self.world_surface_with_chunk(x, z, self.chunk_at(x >> 4, z >> 4), air)
    }

    /// Reads WORLD_SURFACE with the caller's lookup result for this column.
    #[inline]
    pub fn world_surface_with_chunk(
        &self,
        x: i32,
        z: i32,
        chunk: Option<&Chunk>,
        air: impl Fn(BlockStateId) -> bool,
    ) -> i32 {
        chunk.map_or(self.bottom_y(), |chunk| {
            chunk.world_surface(x, z, |v| air(BlockStateId(v)))
        })
    }
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`: one above the
    /// highest block where `blocks` (motion blocking or holding a fluid),
    /// or the column's minimum Y (also where the chunk isn't loaded).
    pub fn motion_blocking(&self, x: i32, z: i32, blocks: impl Fn(BlockStateId) -> bool) -> i32 {
        self.motion_blocking_with_chunk(x, z, self.chunk_at(x >> 4, z >> 4), blocks)
    }
    /// Reads MOTION_BLOCKING with the caller's lookup result for this column.
    #[inline]
    pub fn motion_blocking_with_chunk(
        &self,
        x: i32,
        z: i32,
        chunk: Option<&Chunk>,
        blocks: impl Fn(BlockStateId) -> bool,
    ) -> i32 {
        chunk.map_or(self.layout().min_y(), |chunk| {
            chunk.motion_blocking(x & 15, z & 15, |v| blocks(BlockStateId(v)))
        })
    }
    #[inline]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.block_with_chunk(x, y, z, self.chunk_at(x >> 4, z >> 4))
    }

    /// Reads a block with the caller's lookup result for this column.
    #[inline]
    pub fn block_with_chunk(&self, x: i32, y: i32, z: i32, chunk: Option<&Chunk>) -> BlockStateId {
        chunk.map_or(self.air, |chunk| chunk.block(x & 15, y, z & 15))
    }
    /// Reads all six cardinal neighbours of `(x, y, z)` in `Direction::ALL`
    /// order (`Down`, `Up`, `North`, `South`, `West`, `East`) using a single
    /// chunk and section lookup whenever `(x, y, z)` is interior to its section.
    #[inline]
    pub fn cardinal_blocks(&self, x: i32, y: i32, z: i32) -> [BlockStateId; 6] {
        let (lx, lz) = (x & 15, z & 15);
        if (1..=14).contains(&lx) && (1..=14).contains(&lz) {
            let Some(chunk) = self.chunk_at(x >> 4, z >> 4) else {
                return [self.air; 6];
            };
            let rel_y = y - chunk.min_y();
            let ly = rel_y & 15;
            if rel_y >= 1
                && (1..=14).contains(&ly)
                && let Some(section) = chunk.sections.get((rel_y >> 4) as usize)
            {
                let blocks = &section.blocks;
                if blocks.palette_len() == 1 {
                    return [BlockStateId(blocks.get(0)); 6];
                }
                let idx = (ly as usize) << 8 | (lz as usize) << 4 | (lx as usize);
                return [
                    BlockStateId(blocks.get(idx - 256)),
                    BlockStateId(blocks.get(idx + 256)),
                    BlockStateId(blocks.get(idx - 16)),
                    BlockStateId(blocks.get(idx + 16)),
                    BlockStateId(blocks.get(idx - 1)),
                    BlockStateId(blocks.get(idx + 1)),
                ];
            }
            return [
                chunk.block(lx, y - 1, lz),
                chunk.block(lx, y + 1, lz),
                chunk.block(lx, y, lz - 1),
                chunk.block(lx, y, lz + 1),
                chunk.block(lx - 1, y, lz),
                chunk.block(lx + 1, y, lz),
            ];
        }
        [
            self.block(x, y - 1, z),
            self.block(x, y + 1, z),
            self.block(x, y, z - 1),
            self.block(x, y, z + 1),
            self.block(x - 1, y, z),
            self.block(x + 1, y, z),
        ]
    }
    /// Whether a block of the box `lo..=hi` may match, from the palettes of
    /// the sections it reaches (a palette of the whole registry may hold
    /// anything): `false` means [`Self::block`] matches in none of its cells,
    /// so a scan over them can stop before reading one.
    pub fn may_hold(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        matches: impl FnMut(BlockStateId) -> bool,
    ) -> bool {
        self.may_hold_with(lo, hi, |cx, cz| self.chunk_at(cx, cz), matches)
    }
    /// [`Self::may_hold`] with the caller's column lookup.
    pub fn may_hold_with<'c>(
        &self,
        lo: [i32; 3],
        hi: [i32; 3],
        mut chunk_at: impl FnMut(i32, i32) -> Option<&'c Chunk>,
        mut matches: impl FnMut(BlockStateId) -> bool,
    ) -> bool {
        let layout = self.layout();
        let (bottom, top) = (layout.min_y(), layout.max_y() - 1);
        // Heights outside the sections read as state 0.
        if (lo[1] < bottom || hi[1] > top) && matches(BlockStateId(0)) {
            return true;
        }
        let sections = (lo[1].max(bottom) - bottom) >> 4..=(hi[1].min(top) - bottom) >> 4;
        for cx in lo[0] >> 4..=hi[0] >> 4 {
            for cz in lo[2] >> 4..=hi[2] >> 4 {
                let Some(chunk) = chunk_at(cx, cz) else {
                    if matches(self.air) {
                        return true;
                    }
                    continue;
                };
                for s in sections.clone() {
                    let blocks = &chunk.sections[s as usize].blocks;
                    if blocks.is_global() || blocks.maybe_has(|v| matches(BlockStateId(v))) {
                        return true;
                    }
                }
            }
        }
        false
    }
    /// The block entities to tick this tick, in order (`BlockEntities::tickers`).
    pub fn block_entity_tickers(
        &mut self,
    ) -> std::sync::Arc<Vec<(crate::block_entities::Pos, u32)>> {
        let (chunks, air) = (&self.chunks, self.air);
        self.block_entities.tickers(|(x, y, z)| {
            chunks
                .get(&(x >> 4, z >> 4))
                .map_or(air, |chunk| chunk.block(x & 15, y, z & 15))
                .0
        })
    }
    /// The published light at a block, `sky << 4 | block`: its chunk's, or for a column with no
    /// chunk what the light storage keeps there (`light_border.rs`). A level without skylight has
    /// no sky layer (`LevelLightEngine.getRawBrightness`). Never loads a chunk.
    #[inline]
    pub fn light(&self, x: i32, y: i32, z: i32) -> u8 {
        self.light_with_chunk(x, y, z, self.chunk_at(x >> 4, z >> 4))
    }

    /// Reads published light with the caller's lookup result for this column.
    #[inline]
    pub fn light_with_chunk(&self, x: i32, y: i32, z: i32, chunk: Option<&Chunk>) -> u8 {
        match chunk.and_then(|chunk| {
            let s = chunk.section_index(y)?;
            Some(chunk.sections[s].light(crate::chunk::index(x, y, z)))
        }) {
            Some(light) => light,
            None => self.light_outside(x, y, z),
        }
    }
    /// The light of a position no section holds: past a loaded column's sections, or in a column that
    /// is not loaded ([`Self::border_light`]), without sky in a level without it. A read inside a
    /// section of a level without skylight already has sky set to 0. It looks the column up again,
    /// among the columns the client chunk cache hides too (light belongs to the level, not to the
    /// cache's current view), so the hot read keeps nothing live for it.
    #[cold]
    #[inline(never)]
    fn light_outside(&self, x: i32, y: i32, z: i32) -> u8 {
        let light = match self.chunks.resident_get(&(x >> 4, z >> 4)) {
            Some(chunk) => chunk.light(x & 15, y, z & 15),
            None => self.border_light((x >> 4, z >> 4), x, y, z),
        };
        light & (0x0F | (u8::from(self.shape.sky_light) * 0xF0))
    }
    pub fn is_air(&self, state: BlockStateId) -> bool {
        state == self.air
    }
    #[inline]
    pub fn loaded(&self, x: i32, z: i32) -> bool {
        self.chunks.contains_key(&(x >> 4, z >> 4))
    }
    /// Takes chunk `key` out of the level as it unloads, with the capability generations its
    /// positions held.
    pub fn unload_chunk(&mut self, key: (i32, i32)) -> Option<Arc<Chunk>> {
        self.capability_generations.unload_chunk(key);
        let chunk = self.chunks.remove(&key)?;
        self.chunk_resends.remove(&key);
        // A surviving quad may join across any side or corner of the dropped column.
        for &cell in chunk.connection_groups.keys() {
            let (x, y, z) = chunk.dynamic_cell_coords(cell);
            if x == 0 || x == 15 || z == 0 || z == 15 {
                self.mark_remesh_at(
                    key.0 * 16 + i32::from(x),
                    y,
                    key.1 * 16 + i32::from(z),
                    chunk.min_y(),
                    chunk.sections.len() as i32,
                    false,
                );
            }
        }
        self.retain_border(key, &chunk);
        Some(chunk)
    }
    /// `Level.isLoaded`: `y` is inside the build height and the chunk of `(x, z)` is loaded.
    /// Never loads a chunk.
    pub fn is_loaded_at(&self, x: i32, y: i32, z: i32) -> bool {
        self.shape.contains_y(y) && self.loaded(x, z)
    }
    /// The block entities of loaded chunks (taken-out ones included) in the box from `min`
    /// (inclusive) to `max` (exclusive) and the build height, in no order. Empty for a box of
    /// zero volume; None for reversed bounds. Walks the box's columns or the loaded chunks,
    /// whichever are fewer, so no corner overflows or makes it scan past what is loaded.
    pub fn block_entities_in_box(
        &self,
        min: [i32; 3],
        max: [i32; 3],
    ) -> Option<Vec<crate::block_entities::Pos>> {
        if (0..3).any(|axis| min[axis] > max[axis]) {
            return None;
        }
        if (0..3).any(|axis| min[axis] == max[axis]) {
            return Some(Vec::new());
        }
        // `max > min` on every axis, so `max - 1` cannot overflow.
        let (x0, x1) = (min[0] >> 4, (max[0] - 1) >> 4);
        let (z0, z1) = (min[2] >> 4, (max[2] - 1) >> 4);
        let span = (i64::from(x1 - x0) + 1) * (i64::from(z1 - z0) + 1);
        let columns: Vec<(i32, i32)> = if span <= self.chunks.len() as i64 {
            (x0..=x1)
                .flat_map(|x| (z0..=z1).map(move |z| (x, z)))
                .filter(|key| self.chunks.contains_key(key))
                .collect()
        } else {
            self.chunks
                .keys()
                .copied()
                .filter(|&(x, z)| (x0..=x1).contains(&x) && (z0..=z1).contains(&z))
                .collect()
        };
        Some(
            columns
                .into_iter()
                .flat_map(|chunk| self.block_entities.in_chunk(chunk))
                .copied()
                .filter(|&(x, y, z)| self.in_box(min, max, [x, y, z]))
                .collect(),
        )
    }
    /// Whether `pos` lies in the box from `min` (inclusive) to `max` (exclusive) and the build
    /// height.
    pub fn in_box(&self, min: [i32; 3], max: [i32; 3], pos: [i32; 3]) -> bool {
        (0..3).all(|axis| (min[axis]..max[axis]).contains(&pos[axis]))
            && self.shape.contains_y(pos[1])
    }
    /// Logical container capacity, including empty slots omitted by sparse mod storage.
    pub fn container_slot_count(&self, key: (i32, i32, i32)) -> Option<usize> {
        let entity = self.block_entities.get(&key)?;
        Some(match entity {
            crate::containers::BlockEntity::Mod(_) => self
                .block_entities
                .mod_container(self.block(key.0, key.1, key.2).0)
                .map_or(0, |container| container.slots),
            _ => entity.slots().len(),
        })
    }

    /// Persisted container capacity override; absence preserves vanilla capacity.
    pub fn container_stack_limit(&self, key: (i32, i32, i32)) -> Option<u32> {
        self.chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|c| c.container_stack_limits.get(&key).copied())
    }
    /// Store with the authoritative saved block entity fields.
    pub fn set_container_stack_limit(&mut self, key: (i32, i32, i32), limit: u32) {
        use sunrise_core::nbt::{Compound, Tag};
        self.with_chunk_extras(key, |extras| {
            if !extras.block_entity_sources.iter().any(|(p, _)| *p == key) {
                extras
                    .block_entity_sources
                    .push((key, Tag::Compound(Compound::new())));
            }
            if let Some((_, Tag::Compound(tag))) = extras
                .block_entity_sources
                .iter_mut()
                .find(|(p, _)| *p == key)
            {
                tag.insert("sunrise:stack_limit".into(), Tag::Int(limit as i32));
            }
        });
    }
    /// `LockCode`: the `lock` a container block entity refuses to open
    /// without, as the tag it was loaded or set with carries it (Sunrise's
    /// model holds no field for it).
    pub fn block_lock(&self, key: (i32, i32, i32)) -> Option<&sunrise_core::nbt::Tag> {
        self.chunks
            .get(&(key.0 >> 4, key.2 >> 4))?
            .saved
            .as_ref()?
            .block_entity_sources
            .iter()
            .find(|(p, _)| *p == key)?
            .1
            .get("lock")
    }
    /// `LockCode.addToTag` for a tag a command gives a container (`setblock`,
    /// `data merge`): the tag it was set with keeps the lock, so `data get`
    /// shows it, a player's open checks it and the save writes it.
    pub fn set_block_lock(&mut self, key: (i32, i32, i32), tag: &sunrise_core::nbt::Tag) {
        use sunrise_core::nbt::Tag;
        let lock = tag.get("lock").and_then(|lock| match lock {
            Tag::Compound(_) => Some(lock.clone()),
            _ => None,
        });
        let mut tag = tag.clone();
        if let Tag::Compound(map) = &mut tag {
            map.remove_str("LootTable");
            map.remove_str("LootTableSeed");
        }
        self.with_chunk_extras(key, |extras| {
            let at = extras
                .block_entity_sources
                .iter()
                .position(|(p, _)| *p == key);
            match at {
                Some(i) => {
                    if let Tag::Compound(source) = &mut extras.block_entity_sources[i].1 {
                        match lock {
                            Some(lock) => {
                                source.insert("lock".into(), lock);
                            }
                            None => {
                                source.remove_str("lock");
                            }
                        }
                    }
                }
                // A container set at runtime has no source yet: the tag the
                // command gave is the one it was set with, `id` and position
                // included (the save checks the id before merging).
                None if lock.is_some() => extras.block_entity_sources.push((key, tag.clone())),
                None => {}
            }
        });
    }
    /// The fields Sunrise keeps beside a block entity's model, for a journal: the tag it was
    /// loaded or set with (its `lock`) and its pending loot metadata.
    pub fn block_entity_extras(&self, key: (i32, i32, i32)) -> BlockEntityExtras {
        BlockEntityExtras::capture(&self.chunks, key)
    }
    /// Puts back what [`World::block_entity_extras`] kept.
    pub fn set_block_entity_extras(&mut self, key: (i32, i32, i32), kept: BlockEntityExtras) {
        self.with_chunk_extras(key, |extras| {
            extras.block_entity_sources.retain(|(p, _)| *p != key);
            extras
                .block_entity_sources
                .extend(kept.source.map(|tag| (key, tag)));
            extras.pending_loot.remove(&key);
            extras
                .pending_loot
                .extend(kept.pending_loot.map(|loot| (key, loot)));
        });
    }
    /// `LevelChunk.removeBlockEntity`: the tag a block entity was loaded or set
    /// with goes with it, so a container placed there later starts unlocked.
    pub fn forget_block_entity_source(&mut self, key: (i32, i32, i32)) {
        self.with_chunk_extras(key, |extras| {
            extras.block_entity_sources.retain(|(p, _)| *p != key);
            extras.pending_loot.remove(&key);
        });
    }
    /// Drops the live block entity's auxiliary fields (`block_entity_sources`, `pending_loot`,
    /// `container_stack_limits`) without marking the chunk unsaved and without touching
    /// unmodelled `saved.block_entities`.
    ///
    /// Vanilla's `LevelChunk.removeBlockEntity` does not call `markUnsaved()` and does not
    /// touch `pendingBlockEntities` (only `ProtoChunk.removeBlockEntity` clears those); in
    /// Sunrise, `block_entity_sources` and `pending_loot` hold fields of the already-loaded
    /// block entity (such as `lock` and `LootTable`) that live on the `BlockEntity` instance
    /// itself in vanilla, so they leave with it without dirtying the chunk.
    pub fn forget_block_entity_source_unmodified(&mut self, key: (i32, i32, i32)) {
        let chunk_key = (key.0 >> 4, key.2 >> 4);
        let Some(chunk) = self.chunks.get_mut(&chunk_key) else {
            return;
        };
        let has_extras = chunk.saved.as_ref().is_some_and(|extras| {
            extras.block_entity_sources.iter().any(|(p, _)| *p == key)
                || extras.pending_loot.contains_key(&key)
        });
        let has_limit = chunk.container_stack_limits.contains_key(&key);
        if !has_extras && !has_limit {
            return;
        }
        let chunk = Arc::make_mut(chunk);
        if has_extras && let Some(saved) = chunk.saved.as_mut() {
            let extras = Arc::make_mut(saved);
            extras.block_entity_sources.retain(|(p, _)| *p != key);
            extras.pending_loot.remove(&key);
        }
        chunk.container_stack_limits.remove(&key);
    }
    /// Run `f` on the keep-as-loaded data of the chunk holding `key`, put back
    /// for the next save (`block_entity_sources` is where Sunrise restores the
    /// block entity fields its model does not hold).
    pub fn with_chunk_extras(
        &mut self,
        key: (i32, i32, i32),
        f: impl FnOnce(&mut crate::chunk::ChunkExtras),
    ) {
        let chunk_key = (key.0 >> 4, key.2 >> 4);
        let Some(chunk) = self.chunks.get_mut(&chunk_key) else {
            return;
        };
        let chunk = Arc::make_mut(chunk);
        let mut extras = chunk
            .saved
            .take()
            .map(Arc::unwrap_or_clone)
            .unwrap_or_default();
        f(&mut extras);
        let limit = extras
            .block_entity_sources
            .iter()
            .find(|(p, _)| *p == key)
            .and_then(|(_, tag)| tag.get("sunrise:stack_limit"))
            .and_then(|tag| match tag {
                sunrise_core::nbt::Tag::Int(n) if (1..=99).contains(n) => Some(*n as u32),
                _ => None,
            });
        match limit {
            Some(limit) => {
                chunk.container_stack_limits.insert(key, limit);
            }
            None => {
                chunk.container_stack_limits.remove(&key);
            }
        }
        chunk.saved = Some(Arc::new(extras));
        self.modified.insert(chunk_key);
    }
}

/// Completion boundary for an explicit chunk resend (`ChunkMap.waitForLightBeforeSending` /
/// `ThreadedLevelLightEngine.waitForPendingTasks`): tracks only the light work that preceded
/// the resend request, so later light checks do not keep the resend queued indefinitely.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkResend {
    /// Preceding light work for this column is complete; ready to send on the next broadcast.
    Ready,
    /// Waiting for the prefix of `World::light_edits` already queued for the next light pass.
    WaitingEdits { through: usize },
    /// Waiting for the whole-column light job for this column that covers the request: the
    /// running job when nothing was queued after it, else the first job submitted after the
    /// request (`from_seq` and later). That job's light is published when it returns, even
    /// if a newer request has since queued another job; later requests never extend the wait.
    WaitingLight { from_seq: u64 },
}

/// The game rules and difficulty a player's health reads, carried by `LevelData`.
#[derive(Clone, Copy, Debug)]
pub struct HealthRules {
    pub difficulty: sunrise_world::food::Difficulty,
    pub natural_regeneration: bool,
    /// The `drowning_damage`, `fall_damage`, `fire_damage` and
    /// `freeze_damage` rules `Player.isInvulnerableTo` reads.
    pub drowning_damage: bool,
    pub fall_damage: bool,
    pub fire_damage: bool,
    pub freeze_damage: bool,
}
impl Default for HealthRules {
    fn default() -> Self {
        Self {
            difficulty: sunrise_world::food::Difficulty::Normal,
            natural_regeneration: true,
            drowning_damage: true,
            fall_damage: true,
            fire_damage: true,
            freeze_damage: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DirtySections, Weather, WeatherParams, World};
    use crate::chunk::{Chunk, MIN_Y, SECTIONS};
    use std::sync::Arc;
    use sunrise_world::registry::BlockStateId;

    #[test]
    fn block_entity_neighbor_far_read_keeps_chunk_unloaded() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let count = world.chunks.len();
        assert!(world.loaded(15, 0));
        assert!(!world.loaded(16, 0));
        assert_eq!(world.block(16, 64, 0), BlockStateId(0));
        assert_eq!(world.chunks.len(), count);
        assert!(!world.loaded(16, 0));
    }

    #[test]
    fn block_entities_in_box_reads_loaded_chunks_inside_the_build_height() {
        use crate::containers::BlockEntity;
        let mut world = World::new(BlockStateId(0), 0);
        for key in [(0, 0), (-1, 0)] {
            world
                .chunks
                .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        }
        let inside = [(1, 64, 1), (-16, -64, 15), (15, 319, 0)];
        for pos in inside.into_iter().chain([(0, 320, 0), (40, 64, 40)]) {
            world
                .block_entities
                .insert(pos, BlockEntity::Campfire(Box::default()));
        }
        // Above the build height, and in chunk (2, 2), which is not loaded: never listed.
        let sorted = |found: Option<Vec<_>>| {
            let mut found = found.unwrap();
            found.sort_unstable();
            found
        };
        let mut expected = inside.to_vec();
        expected.sort_unstable();
        let all = [i32::MIN; 3];
        let top = [i32::MAX; 3];
        assert_eq!(sorted(world.block_entities_in_box(all, top)), expected);
        assert_eq!(
            sorted(world.block_entities_in_box([-16, -64, 0], [16, 320, 16])),
            expected,
            "the box's own columns"
        );
        // A block entity taken out for its tick is still listed.
        let taken = world.block_entities.take(&(1, 64, 1)).unwrap();
        assert_eq!(
            world.block_entities_in_box([1, 64, 1], [2, 65, 2]),
            Some(vec![(1, 64, 1)])
        );
        assert_eq!(
            world.block_entities.taken_type(&(1, 64, 1)),
            Some(crate::block_entities::TakenType::Vanilla(
                "minecraft:campfire"
            ))
        );
        assert!(world.block_entities.put(taken.0, taken.1));
        assert_eq!(world.block_entities.taken_type(&(1, 64, 1)), None);
        // The maximum is exclusive on every axis; the build height clips the box.
        for max in [[1, 65, 2], [2, 64, 2], [2, 65, 1]] {
            assert_eq!(world.block_entities_in_box([0, 63, 0], max), Some(vec![]));
        }
        assert_eq!(
            world.block_entities_in_box([0, 320, 0], [16, top[1], 16]),
            Some(vec![])
        );
        assert_eq!(
            world.block_entities_in_box([32, 0, 32], [48, 100, 48]),
            Some(vec![])
        );
        assert_eq!(world.block_entities_in_box(top, top), Some(vec![]));
        assert_eq!(world.block_entities_in_box([2, 0, 0], [1, 10, 10]), None);
        assert_eq!(world.block_entities_in_box(top, all), None);
    }

    #[test]
    fn container_limit_index_tracks_load_rollback_removal_and_replacement() {
        use crate::chunk::ChunkExtras;
        use sunrise_core::nbt::{Compound, Tag};
        let key = (3, 70, 4);
        let mut extras = ChunkExtras::default();
        for (pos, n) in [(key, 10), ((4, 70, 4), 100), ((5, 70, 4), 0)] {
            let mut tag = Compound::new();
            tag.insert("sunrise:stack_limit".into(), Tag::Int(n));
            extras.block_entity_sources.push((pos, Tag::Compound(tag)));
        }
        let mut chunk = Chunk::empty(0, 0);
        chunk.saved = Some(Arc::new(extras));
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(chunk));
        assert_eq!(world.container_stack_limit(key), Some(10));
        assert_eq!(world.container_stack_limit((4, 70, 4)), None);
        assert_eq!(world.container_stack_limit((5, 70, 4)), None);
        let kept = world.block_entity_extras(key);
        world.set_container_stack_limit(key, 20);
        assert_eq!(world.container_stack_limit(key), Some(20));
        world.set_block_entity_extras(key, kept);
        assert_eq!(world.container_stack_limit(key), Some(10));
        world.forget_block_entity_source(key);
        assert_eq!(world.container_stack_limit(key), None);
        world.set_container_stack_limit(key, 30);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert_eq!(world.container_stack_limit(key), None);
    }

    /// `/weather thunder` then `/weather clear` in a frozen world: the levels sit at their
    /// targets at every partial tick, where a tick of fading would have moved them 0.01.
    #[test]
    fn settled_weather_shows_its_targets_at_any_partial_tick() {
        let mut params = WeatherParams {
            raining: true,
            thundering: true,
            ..WeatherParams::default()
        };
        let mut weather = Weather {
            rain_level: (0.25, 0.26),
            ..Weather::default()
        };
        weather.settle_levels(&params);
        for partial in [0.0, 0.37, 1.0] {
            assert_eq!(weather.levels(partial), (1.0, 1.0), "{partial}");
        }
        params.raining = false;
        params.thundering = false;
        weather.settle_levels(&params);
        assert_eq!(weather.levels(0.5), (0.0, 0.0));
    }

    /// Every block write marks the same section set the 27-cell loop did, but
    /// only the distinct keys: one in the interior, a neighbour section on a
    /// section face, a neighbour column on a chunk border and the diagonal at
    /// a corner (eight keys at a corner on a section face).
    #[test]
    fn writes_mark_exactly_the_reachable_sections() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        for (x, y, z) in [
            (3, 70, 3),
            (0, 70, 3),
            (15, 70, 3),
            (3, 70, 0),
            (0, 70, 0),
            (15, 70, 15),
            (0, MIN_Y, 0),
            (0, 80, 0),
            (15, MIN_Y + SECTIONS as i32 * 16 - 1, 15),
        ] {
            world.dirty_sections.clear();
            world.set(x, y, z, BlockStateId(1)).unwrap();
            let mut expected = DirtySections::default();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let (bx, by, bz) = (x + dx, y + dy, z + dz);
                        let s = (by - MIN_Y) >> 4;
                        if (0..SECTIONS as i32).contains(&s) {
                            expected.insert((bx >> 4, s, bz >> 4));
                        }
                    }
                }
            }
            let mut got: Vec<_> = world.dirty_sections.columns().collect();
            let mut want: Vec<_> = expected.columns().collect();
            got.sort_unstable_by_key(|&(column, _)| column);
            want.sort_unstable_by_key(|&(column, _)| column);
            assert_eq!(got, want, "write at {x} {y} {z}");
            if (x & 15, z & 15) == (3, 3) {
                assert_eq!(world.dirty_sections.len(), 1);
            }
            if (x & 15, z & 15, y & 15) == (0, 0, 0) && y > MIN_Y {
                // Four columns, each with the section below and this one.
                assert_eq!(world.dirty_sections.len(), 8);
            }
        }
    }

    /// A connected texture's `above` test reads two cells up, so a write on the second layer of a
    /// section re-meshes the section below too, and one on the third does not.
    #[test]
    fn a_write_on_a_sections_second_layer_marks_the_section_below() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let sy = (65 - MIN_Y) >> 4;
        assert_eq!(65 & 15, 1);
        world.set(3, 65, 3, BlockStateId(1)).unwrap();
        let got: Vec<_> = world.dirty_sections.columns().collect();
        assert_eq!(world.dirty_sections.len(), 2, "{got:?}");
        assert!(world.dirty_sections.contains(&(0, sy - 1, 0)));
        world.dirty_sections.clear();
        world.set(3, 66, 3, BlockStateId(1)).unwrap();
        assert_eq!(world.dirty_sections.len(), 1);
    }

    /// `ChunkAccess.getNoiseBiome` clamps the cell to the level. An End chunk read back from a
    /// save holds the table's first biome in the sections its widened column adds below Y 0
    /// and above 255, which a read there must not reach.
    #[test]
    fn noise_biome_reads_stay_inside_the_level() {
        use crate::chunk::LevelShape;
        let mut world = World::new(BlockStateId(0), 0);
        world.shape = LevelShape::END;
        // The column runs -64..320: quart rows 16..80 are the level's 0..256.
        let mut chunk = Chunk::with_layout(0, 0, LevelShape::END.column());
        for qy in 16..80 {
            let biome = match qy {
                16 => 5,
                79 => 6,
                _ => 7,
            };
            for qz in 0..4 {
                for qx in 0..4 {
                    chunk.set_biome_cell(qx, qy, qz, biome);
                }
            }
        }
        world.chunks.insert((0, 0), Arc::new(chunk));
        for (y, biome) in [
            (-64, 5),
            (-4, 5),
            (-1, 5),
            (0, 5),
            (3, 5),
            (4, 7),
            (251, 7),
            (252, 6),
            (255, 6),
            (256, 6),
            (319, 6),
        ] {
            assert_eq!(world.noise_biome(9, y, 9), Some(biome), "y {y}");
        }
        assert_eq!(world.noise_biome(16, 0, 0), None);
    }

    /// `BiomeManager.getBiome` reads the noise cell the zoom picks, not the block's own: at world
    /// seed 12345, block (16, 64, 8) lies in chunk 1 0's quart 4 16 2, but the zoom picks quart
    /// 3 15 1, which chunk 0 0 holds; block (17, 64, 8) keeps to chunk 1 0 (quart 4 15 1).
    #[test]
    fn biome_at_reads_the_quart_the_zoom_picks() {
        use sunrise_core::biome::{BiomeZoom, obfuscate_seed};
        let mut world = World::new(BlockStateId(0), 12345);
        for (cx, biome) in [(0, 1), (1, 2)] {
            let mut chunk = Chunk::empty(cx, 0);
            for qy in 0..SECTIONS as i32 * 4 {
                for qz in 0..4 {
                    for qx in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, biome);
                    }
                }
            }
            world.chunks.insert((cx, 0), Arc::new(chunk));
        }
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        assert_eq!(world.noise_biome(16, 64, 8), Some(2));
        assert_eq!(world.biome_at(zoom, 16, 64, 8), Some(1));
        assert_eq!(world.biome_at(zoom, 17, 64, 8), Some(2));
        assert_eq!(world.biome_at(zoom, 40, 64, 8), None);
    }

    /// `World::biome_name_at` reads the zoomed quart's biome and falls back cleanly when that column is absent.
    #[test]
    fn biome_name_at_names_the_biome_the_zoom_picks() {
        use crate::biome::Biomes;
        use serde_json::json;
        use sunrise_core::biome::{BiomeZoom, obfuscate_seed};
        let mut world = World::new(BlockStateId(0), 12345);
        for (cx, biome) in [(0, 0), (1, 1)] {
            let mut chunk = Chunk::empty(cx, 0);
            for qy in 0..SECTIONS as i32 * 4 {
                for qz in 0..4 {
                    for qx in 0..4 {
                        chunk.set_biome_cell(qx, qy, qz, biome);
                    }
                }
            }
            world.chunks.insert((cx, 0), Arc::new(chunk));
        }
        let biomes = Biomes::from_jsons(&[
            ("minecraft:plains", json!({})),
            ("minecraft:desert", json!({})),
        ]);
        let zoom = BiomeZoom::new(obfuscate_seed(12345));
        assert_eq!(
            world.biome_name_at(zoom, &biomes, 16, 64, 8),
            Some("minecraft:plains")
        );
        assert_eq!(
            world.biome_name_at(zoom, &biomes, 17, 64, 8),
            Some("minecraft:desert")
        );
        assert_eq!(world.biome_name_at(zoom, &biomes, 40, 64, 8), None);
        // With winning chunk (0, 0) absent and queried chunk (1, 0) present, side fallbacks apply.
        world.chunks.remove(&(0, 0));
        assert_eq!(world.biome_name_at(zoom, &biomes, 16, 64, 8), None);
        assert_eq!(
            world.biome_name_at_loaded_or(zoom, &biomes, 16, 64, 8, true),
            Some("minecraft:plains")
        );
        assert_eq!(
            world.biome_name_at_loaded_or(zoom, &biomes, 16, 64, 8, false),
            Some("minecraft:desert")
        );
        assert_eq!(
            world.biome_name_at_loaded_or(zoom, &biomes, 40, 64, 8, true),
            None
        );
    }

    /// A box misses a state only where no section it reaches lists it, and
    /// unloaded columns or heights past the world count as their air.
    #[test]
    fn may_hold_reads_the_palettes_of_the_reached_sections() {
        let mut world = World::new(BlockStateId(0), 0);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, 70, 3, 9);
        world.chunks.insert((0, 0), Arc::new(chunk));
        let nine = |s: BlockStateId| s.0 == 9;
        // The section of y 64..80 holds 9, the one below does not.
        assert!(world.may_hold([0, 64, 0], [1, 65, 1], nine));
        assert!(world.may_hold([10, 79, 10], [12, 80, 12], nine));
        assert!(!world.may_hold([0, 50, 0], [15, 63, 15], nine));
        // A box over the unloaded column next door sees only air.
        assert!(!world.may_hold([16, 70, 0], [17, 71, 1], nine));
        assert!(world.may_hold([16, 70, 0], [17, 71, 1], |s| s.0 == 0));
        // Past the top, and the palette of air below it.
        assert!(!world.may_hold([0, 400, 0], [0, 401, 0], nine));
        assert!(world.may_hold([0, 400, 0], [0, 401, 0], |s| s.0 == 0));
    }

    #[test]
    fn connection_groups_dirty_only_meshes_log_changes_and_invalidate_unload_edges() {
        let mut world = World::new(BlockStateId(0), 0);
        world.connection_group_log = Some(Default::default());
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        world.chunks.insert((0, 1), Arc::new(Chunk::empty(0, 1)));
        world.chunks.insert((1, 1), Arc::new(Chunk::empty(1, 1)));

        // Unloaded chunk and out-of-height return false without logging or dirtying.
        assert!(!world.set_connection_group(32, 64, 0, Some(1), true));
        assert!(!world.set_connection_group(15, 999, 15, Some(1), true));
        assert!(world.connection_group_log.as_ref().unwrap().is_empty());
        assert!(world.dirty_sections.is_empty());

        // Setting group 0 (valid u64 value) succeeds, logs, and marks
        // remesh across borders without touching dirty_light, light_edits, or modified.
        assert!(world.set_connection_group(15, 64, 15, Some(0), true));
        assert_eq!(world.connection_group(15, 64, 15), Some(0));
        assert!(!world.set_connection_group(15, 64, 15, Some(0), true));
        assert_eq!(
            world.connection_group_log.as_ref().unwrap(),
            &[(15, 64, 15)].into_iter().collect()
        );
        let sy = (64 - MIN_Y) >> 4;
        assert!(world.dirty_sections.contains(&(0, sy, 0)));
        assert!(world.dirty_sections.contains(&(1, sy, 0)));
        assert!(world.dirty_sections.contains(&(0, sy, 1)));
        assert!(world.dirty_sections.contains(&(1, sy, 1)));
        assert!(world.dirty_sections.contains(&(0, sy - 1, 0)));
        assert!(world.dirty_light.is_empty());
        assert!(world.light_edits.is_empty());
        assert!(world.modified.is_empty());

        // Automatic clear publishes the cell's final empty value; repeating it is a no-op.
        assert!(world.invalidate_replaced_group((15, 64, 15)));
        assert_eq!(world.connection_group(15, 64, 15), None);
        assert!(!world.invalidate_replaced_group((15, 64, 15)));
        assert!(
            world
                .connection_group_log
                .as_ref()
                .unwrap()
                .contains(&(15, 64, 15))
        );

        // Forget a grouped column with no visibility hooks. Its surviving neighbours
        // must retire their joins; groups farther from the edge do not affect them.
        assert!(world.set_connection_group(15, 64, 15, Some(42), true));
        assert!(world.set_connection_group(7, 128, 7, Some(99), true));
        world.dirty_sections.clear();
        world.unload_chunk((0, 0));
        assert_eq!(world.connection_group(15, 64, 15), None);
        assert!(world.dirty_sections.contains(&(1, sy, 0)));
        assert!(world.dirty_sections.contains(&(0, sy, 1)));
        assert!(world.dirty_sections.contains(&(1, sy, 1)));
        assert!(!world.dirty_sections.contains(&(1, sy + 4, 0)));
    }

    #[test]
    fn cardinal_blocks_matches_individual_reads_everywhere() {
        let mut world = World::new(BlockStateId(0), 0);
        for cx in -1..=1 {
            for cz in -1..=1 {
                if (cx, cz) == (1, 1) {
                    continue; // Leave one neighbour unloaded.
                }
                let mut chunk = Chunk::empty(cx, cz);
                Arc::make_mut(&mut chunk.sections[4]).blocks =
                    crate::chunk::Section::from_blocks(&[7; 4096]); // uniform section at y = 0..16
                for y in 15..=33 {
                    for z in 0..16 {
                        for x in 0..16 {
                            let v = ((cx + 2) * 1000 + (cz + 2) * 100 + y * 5 + x + z) as u32;
                            chunk.set(x, y, z, v);
                        }
                    }
                }
                world.chunks.insert((cx, cz), Arc::new(chunk));
            }
        }
        // Sample interior, uniform section, section boundary, chunk border, build limit, and unloaded.
        let samples = [
            (7, 8, 7),
            (7, 16, 7),
            (7, 15, 7),
            (7, 24, 7),
            (0, 24, 7),
            (15, 24, 15),
            (16, 24, 16),
            (7, -64, 7),
            (7, 319, 7),
            (7, 320, 7),
        ];
        for (x, y, z) in samples {
            let expected = [
                world.block(x, y - 1, z),
                world.block(x, y + 1, z),
                world.block(x, y, z - 1),
                world.block(x, y, z + 1),
                world.block(x - 1, y, z),
                world.block(x + 1, y, z),
            ];
            assert_eq!(
                world.cardinal_blocks(x, y, z),
                expected,
                "mismatch at ({x}, {y}, {z})"
            );
        }
    }
}

/// A block entity's fields kept beside its model ([`World::block_entity_extras`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockEntityExtras {
    pub source: Option<sunrise_core::nbt::Tag>,
    pub pending_loot: Option<crate::chunk::PendingContainerLoot>,
}

impl BlockEntityExtras {
    /// Capture the saved side fields without borrowing the block-entity map.
    pub fn capture(chunks: &crate::chunk_map::ChunkMap, key: (i32, i32, i32)) -> Self {
        let saved = chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|chunk| chunk.saved.as_ref());
        Self {
            source: saved.and_then(|s| {
                s.block_entity_sources
                    .iter()
                    .find(|(p, _)| *p == key)
                    .map(|(_, tag)| tag.clone())
            }),
            pending_loot: saved.and_then(|s| s.pending_loot.get(&key).cloned()),
        }
    }
}
