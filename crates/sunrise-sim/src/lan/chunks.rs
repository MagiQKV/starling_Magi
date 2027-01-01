//! Encoding resident chunks for the wire: ClientboundLevelChunkWithLightPacket
//! (sections with their paletted containers, block entities and the sky and
//! block DataLayers) and the section block-change batches.
use crate::{
    chunk::{Chunk, ColumnLayout, LevelShape, Light, Section, StoredLight},
    containers::{BlockEntity, ModBlockEntity},
    fast_hash::FxHashMap,
    mobs::spawner::{SpawnDataExt, SpawnerExt},
    section_mask::SectionMask,
};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::vanilla_bytes::Writer;
use sunrise_protocol::{
    buf::{BitSet, Codec, List, TrustedCompound, set_bit},
    chunk::{
        BIOMES, BLOCKS, BlockEntityInfo, ChunkData, Heightmaps, LightData, Paletted, Strategy,
    },
    packets::play::{ChunkBiomeData, LevelChunkWithLight},
    registry::{Builtin, ceil_log2},
};

const NON_AIR: u8 = 1;
const FLUID: u8 = 2;
const ENTITY: u8 = 4;

/// A mod block entity's update tag (`BlockEntity.getUpdateTag`), what
/// clients get of it; none sends no tag.
pub type ModUpdateTag = fn([i32; 3], &ModBlockEntity) -> Option<Compound>;

/// The vanilla block entity type of a block (BlockEntityType.validBlocks).
pub fn block_entity_type(name: &str) -> Option<&'static str> {
    if crate::block_entity_types::factory_valid(name) == Some(false) {
        return None;
    }
    sunrise_world::block_entity_types::block_entity_type_of(
        crate::block_entity_types::factory_block(name),
    )
}

/// Per-state facts and registry ids for encoding chunks.
pub struct ChunkEncoder {
    pub(super) items: Arc<crate::items::Items>,
    /// What encoding a section needs, shared with the warm-up threads.
    coder: Arc<SectionCoder>,
    /// Block entity type id per state (-1 for none).
    entity_types: Vec<i32>,
    /// A native state's declared type, sent only for a matching instance.
    mod_entities: Vec<Option<Arc<str>>>,
    /// The mods' update tags (`native_block_entity_update_tag`).
    pub mod_update_tag: Option<ModUpdateTag>,
    /// The states with `trial_spawner_state=active`, whose trial spawner
    /// update tag holds `next_mob_spawns_at`.
    pub trial_active: Vec<u32>,
    /// The block registry id of each state's block, for BlockEvent.
    pub block_ids: Vec<i32>,
    /// The save's tables, for the heightmaps.
    pub tables: Option<Arc<crate::save::SaveTables>>,
    /// Sections already looked at, by address (see `Encoded`).
    cache: std::sync::Mutex<FxHashMap<usize, Encoded>>, // LOOKUP
    /// Each column's heightmaps, with the sections they were made from.
    heights: std::sync::Mutex<FxHashMap<(i32, i32), Heights>>, // LOOKUP
}

/// Section range, column geometry, and sky-light flag derived from a [`LevelShape`].
struct Layout {
    shape: LevelShape,
    sections: std::ops::Range<usize>,
    column: ColumnLayout,
    sky: bool,
}

impl Layout {
    fn of(shape: LevelShape) -> Self {
        let column = shape.column();
        let lo = usize::try_from((shape.min_y - column.min_y()) >> 4).unwrap_or(0);
        let n = usize::try_from(shape.height >> 4).unwrap_or(0);
        Self {
            shape,
            sections: lo.min(column.sections())..(lo + n).min(column.sections()),
            column,
            sky: shape.sky_light,
        }
    }

    /// The level's min_y and height (`DimensionType`), the heightmaps' range.
    fn level(&self) -> (i32, i32) {
        (
            self.column.section_y(self.sections.start),
            16 * self.sections.len() as i32,
        )
    }
}

/// Per-state flags and biome ids: all a section's encoding reads.
struct SectionCoder {
    flags: Vec<u8>,
    /// Network biome id per internal biome index.
    biome_ids: Vec<i32>,
    /// Plains' network id, sent for an index past `biome_ids`: a placeholder for a saved
    /// biome the world lacks, which plays as plains.
    biome_fallback: i32,
    biome_bits: u8,
}

/// A column's client heightmaps, valid while it holds the same sections and shape.
struct Heights {
    shape: LevelShape,
    sections: Vec<std::sync::Weak<Section>>,
    maps: ColumnHeightmaps,
}

/// Heightmap type ids with their packed long arrays.
type ColumnHeightmaps = Arc<Vec<(i32, Vec<i64>)>>;

/// A column's cached heightmaps, while it holds the sections and shape they were made
/// from.
fn cached_heights(
    heights: &FxHashMap<(i32, i32), Heights>, // LOOKUP
    shape: LevelShape,
    chunk: &Chunk,
) -> Option<ColumnHeightmaps> {
    let h = heights.get(&(chunk.x, chunk.z))?;
    let same = h.shape == shape
        && h.sections.len() == chunk.sections.len()
        && h.sections
            .iter()
            .zip(&chunk.sections)
            .all(|(w, s)| std::ptr::eq(w.as_ptr(), Arc::as_ptr(s)));
    same.then(|| h.maps.clone())
}

/// Cache a column's heightmaps with the sections and shape they were made from,
/// dropping the columns whose sections are gone once there are many.
fn keep_heights(
    heights: &mut FxHashMap<(i32, i32), Heights>, // LOOKUP
    key: (i32, i32),
    shape: LevelShape,
    sections: &[Arc<Section>],
    maps: &ColumnHeightmaps,
) {
    if heights.len() >= CACHE_SWEEP / 4 {
        heights.retain(|_, h| h.sections.iter().all(|w| w.strong_count() > 0)); // ORDER-FREE: sweep by liveness only
        if heights.len() >= CACHE_SWEEP / 8 {
            heights.clear();
        }
    }
    heights.insert(
        key,
        Heights {
            shape,
            sections: sections.iter().map(Arc::downgrade).collect(),
            maps: maps.clone(),
        },
    );
}

/// What a resident section gives the wire, kept while the section is
/// unchanged. Resident sections are immutable behind `Arc` (edits go through
/// `Arc::make_mut`, which moves an edited section to a new address while a
/// `Weak` points at the old one), and the `Weak` keeps the old address from
/// being reused: the same address is the same, unchanged section.
struct Encoded {
    section: std::sync::Weak<Section>,
    non_air: bool,
    /// LevelChunkSection.write, and its block entity blocks.
    wire: Option<(Arc<[u8]>, Entities)>,
}

/// A section's blocks that have a block entity type, as (index, state) in
/// index order (y, then z, then x).
type Entities = Arc<[(u16, u32)]>;

/// `Paletted::from_values`' palette (distinct values in first-seen order)
/// and each entry's index in it, from a list palette's stored ids (`raw`
/// indexes `list`), with how many entries use each stored id. A value the
/// stored palette holds twice still gets one network index.
fn network_palette(list: &[u32], raw: &[u16], ids: &mut [u32]) -> (Vec<i32>, Vec<i16>) {
    assert_eq!(ids.len(), raw.len());
    let mut map = vec![u32::MAX; list.len()];
    let mut uses = vec![0i16; list.len()];
    let mut palette: Vec<i32> = Vec::with_capacity(list.len());
    for (&r, id) in raw.iter().zip(ids.iter_mut()) {
        let r = usize::from(r);
        uses[r] += 1;
        if map[r] == u32::MAX {
            let v = list[r] as i32;
            map[r] = match palette.iter().position(|&p| p == v) {
                Some(i) => i as u32,
                None => {
                    palette.push(v);
                    palette.len() as u32 - 1
                }
            };
        }
        *id = map[r];
    }
    (palette, uses)
}

impl SectionCoder {
    /// LevelChunkSection.write, and its block entity blocks.
    fn wire(&self, section: &Section) -> (Arc<[u8]>, Entities) {
        let (encoded, entities) = self.section(section);
        let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
        encoded.write(&mut w);
        (w.data.into(), entities.into())
    }

    fn section(&self, section: &Section) -> (sunrise_protocol::chunk::Section, Vec<(u16, u32)>) {
        let (mut non_empty, mut fluids, mut entities) = (0i16, 0i16, Vec::new());
        let mut count = |state: u32, n: i16| {
            let f = self.flags.get(state as usize).copied().unwrap_or(0);
            if f & NON_AIR != 0 {
                non_empty += n;
                if f & FLUID != 0 {
                    fluids += n;
                }
            }
            f & ENTITY != 0
        };
        let global_bits = crate::chunk::block_strategy().global_bits;
        // One block everywhere (all air, mostly): what from_values would give.
        let uniform = section.blocks.uniform();
        let mut raw = [0u16; BLOCKS];
        let states = if let Some(v) = uniform {
            if count(v, BLOCKS as i16) {
                entities = (0..BLOCKS as u16).map(|i| (i, v)).collect();
            }
            Paletted {
                bits: 0,
                palette: vec![v as i32],
                data: Vec::new(),
            }
        } else if let Some(list) = section.blocks.unpack_ids(&mut raw) {
            // The stored palette's ids, renumbered in first-seen order: the
            // palette from_values would find in the values, without them.
            let mut ids = [0u32; BLOCKS];
            let (palette, uses) = network_palette(list, &raw, &mut ids);
            let mut any_entity = false;
            for (&v, &n) in list.iter().zip(&uses) {
                if n > 0 {
                    any_entity |= count(v, n);
                }
            }
            if any_entity {
                for (i, &r) in raw.iter().enumerate() {
                    let v = list[usize::from(r)];
                    if self.flags.get(v as usize).copied().unwrap_or(0) & ENTITY != 0 {
                        entities.push((i as u16, v));
                    }
                }
            }
            Paletted::from_palette(palette, &ids, Strategy::Blocks, global_bits)
        } else {
            let mut unpacked = [0u32; BLOCKS];
            section.unpack(&mut unpacked);
            let mut values = Vec::with_capacity(BLOCKS);
            for (i, &v) in unpacked.iter().enumerate() {
                if count(v, 1) {
                    entities.push((i as u16, v));
                }
                values.push(v as i32);
            }
            Paletted::from_values(&values, Strategy::Blocks, global_bits)
        };
        (
            sunrise_protocol::chunk::Section {
                non_empty,
                fluids,
                states,
                biomes: self.biomes(section),
            },
            entities,
        )
    }

    /// The section's biome container (`PalettedContainerRO.write`'s), in
    /// network biome ids.
    fn biomes(&self, section: &Section) -> Paletted {
        let net = |v: u32| {
            self.biome_ids
                .get(usize::from(v as u16))
                .copied()
                .unwrap_or(self.biome_fallback)
        };
        if let Some(v) = section.biomes.uniform() {
            return Paletted {
                bits: 0,
                palette: vec![net(v)],
                data: Vec::new(),
            };
        }
        let values: Vec<i32> = (0..BIOMES).map(|j| net(section.biomes.get(j))).collect();
        Paletted::from_values(&values, Strategy::Biomes, self.biome_bits)
    }
}

/// Sections kept before the ones no longer resident are dropped.
const CACHE_SWEEP: usize = 1 << 15;

/// Listed uncached section occurrences below which a batch is encoded on the tick's thread
/// alone: waking the warm-up threads costs more than a few sections.
const WARM_MIN: usize = 16;

/// The work a batch needs, each piece taken by whichever thread is free
/// first: the heightmaps of its columns not cached yet, then its sections
/// not cached yet, and what each gave (a section: its wire bytes and, with
/// varying light, its layers).
struct Warm {
    coder: Arc<SectionCoder>,
    shape: LevelShape,
    /// The heightmaps' tables, the column's min_y and the level's (min_y,
    /// height).
    heightmaps: Option<(Arc<crate::save::SaveTables>, i32, i32, i32)>,
    columns: Vec<((i32, i32), Vec<Arc<Section>>)>,
    column_heights: Vec<OnceLock<ColumnHeightmaps>>,
    sections: Vec<Arc<Section>>,
    next: AtomicUsize,
    done: Vec<OnceLock<Warmed>>,
}
type Warmed = (Arc<[u8]>, Entities);
impl Warm {
    /// Take work until none is left.
    fn run(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            if let Some((_, sections)) = self.columns.get(i) {
                if let Some((tables, column_min_y, min_y, height)) = &self.heightmaps {
                    let maps = crate::save::client_heightmaps_in(
                        sections,
                        *column_min_y,
                        tables,
                        *min_y,
                        *height,
                    );
                    let _ = self.column_heights[i].set(Arc::new(maps));
                }
                continue;
            }
            let i = i - self.columns.len();
            let Some(s) = self.sections.get(i) else {
                return;
            };
            let _ = self.done[i].set(self.coder.wire(s));
        }
    }
}

/// Columns below which their bodies are written on the tick's thread alone.
const BODIES_MIN: usize = 4;

/// A column's body with what reads the level done: its sections' bytes, its
/// heightmaps and its block entities. What is left, the light layers and the
/// writing, reads only its own sections, so any thread can finish it.
struct Prepared {
    x: i32,
    z: i32,
    heightmaps: ColumnHeightmaps,
    wires: Vec<Arc<[u8]>>,
    /// The block entities as `List<BlockEntityInfo>` writes them.
    tags: Vec<u8>,
    /// The level's sections of the column.
    sections: Vec<Arc<Section>>,
    /// The sections just below and above them that hold light: the column's own past the level's
    /// range, else its stored padding sections (`Chunk::pad_below`, `pad_above`).
    outside: [Option<Arc<Section>>; 2],
    stored: Option<StoredLight>,
    first_section: usize,
    around: SectionMask,
    sky: bool,
}
impl Prepared {
    /// The body as `Clientbound::encode` gives it for LevelChunkWithLight,
    /// written once into a buffer of its final size.
    fn write(&self) -> Vec<u8> {
        let lights = light_sections(
            &self.sections,
            &self.outside,
            self.around,
            self.stored,
            self.first_section,
            self.sky,
        );
        let buffer: usize = self.wires.iter().map(|w| w.len()).sum();
        let layers = lights.payloads[0].len() + lights.payloads[1].len();
        // Four bitsets with a word count each; the other packet headers fit in 32 bytes.
        let size = 32
            + 4 * (1 + SectionMask::CAPACITY / 8)
            + self
                .heightmaps
                .iter()
                .map(|(_, h)| 10 + 8 * h.len())
                .sum::<usize>()
            + buffer
            + self.tags.len()
            + layers * (2048 + 3);
        let mut w = Writer {
            data: Vec::with_capacity(size),
        };
        w.varint(sunrise_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT);
        w.i32(self.x);
        w.i32(self.z);
        Heightmaps::write(&*self.heightmaps, &mut w);
        w.varint(buffer as i32);
        for wire in &self.wires {
            w.bytes(wire);
        }
        w.bytes(&self.tags);
        lights.write(&mut w);
        w.data
    }
}

/// Bodies to finish, each taken by whichever thread is free first. A body
/// another thread is still writing is waited for (`OnceLock::get_or_init`).
struct Bodies {
    columns: Vec<Prepared>,
    next: AtomicUsize,
    done: Vec<OnceLock<std::sync::Mutex<Vec<u8>>>>,
}
impl Bodies {
    /// Take work until none is left.
    fn run(&self) {
        loop {
            let i = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(column) = self.columns.get(i) else {
                return;
            };
            self.done[i].get_or_init(|| std::sync::Mutex::new(column.write()));
        }
    }
}

/// What the warm-up threads take.
#[derive(Clone)]
enum Job {
    Warm(Arc<Warm>),
    Bodies(Arc<Bodies>),
}
impl Job {
    fn run(&self) {
        match self {
            Self::Warm(job) => job.run(),
            Self::Bodies(job) => job.run(),
        }
    }
    /// Whether this is the job behind `ptr`.
    fn is(&self, ptr: *const ()) -> bool {
        match self {
            Self::Warm(job) => Arc::as_ptr(job).cast::<()>() == ptr,
            Self::Bodies(job) => Arc::as_ptr(job).cast::<()>() == ptr,
        }
    }
}

/// The warm-up threads (one per core besides the tick's) and the job they
/// take: its number, and the job while it has work left to take.
struct WarmPool {
    job: std::sync::Mutex<(u64, Option<Job>)>,
    ready: std::sync::Condvar,
}
impl WarmPool {
    /// Hand `job` to the threads.
    fn post(&self, job: Job) {
        {
            let mut slot = self.job.lock().unwrap();
            slot.0 += 1;
            slot.1 = Some(job);
        }
        self.ready.notify_all();
    }
    /// Everything of the job behind `ptr` is claimed: it leaves the slot.
    fn clear(&self, ptr: *const ()) {
        let mut slot = self.job.lock().unwrap();
        if slot.1.as_ref().is_some_and(|j| j.is(ptr)) {
            slot.1 = None;
        }
    }
}

/// The warm-up threads, started the first time; none on a single core or
/// when no thread could start.
fn warm_pool() -> Option<&'static WarmPool> {
    static POOL: OnceLock<Option<Arc<WarmPool>>> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads = sunrise_threads::worker_count() - 1;
        let pool = Arc::new(WarmPool {
            job: Default::default(),
            ready: Default::default(),
        });
        let started = (0..threads)
            .filter(|i| {
                let pool = pool.clone();
                std::thread::Builder::new()
                    .name(format!("sunrise-chunk-encode-{i}"))
                    .spawn(move || {
                        let mut done = 0;
                        loop {
                            let job = {
                                let mut slot = pool.job.lock().unwrap();
                                while slot.0 == done {
                                    slot = pool.ready.wait(slot).unwrap();
                                }
                                done = slot.0;
                                slot.1.clone()
                            };
                            if let Some(job) = job {
                                job.run();
                            }
                        }
                    })
                    .is_ok()
            })
            .count();
        (started > 0).then_some(pool)
    })
    .as_deref()
}
impl ChunkEncoder {
    /// `biome_names`: the internal biome list in order; `biome_registry`:
    /// the synchronized biome entries in network order.
    pub fn new(
        states: impl IntoIterator<Item = (Arc<str>, bool)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
        items: Arc<crate::items::Items>,
    ) -> Self {
        Self::with_signs(
            states.into_iter().map(|(name, fluid)| (name, fluid, None)),
            builtin,
            biome_names,
            biome_registry,
            items,
        )
    }

    /// The encoder with each state's sign form from its template's class: mod
    /// signs reuse vanilla's sign block entity types.
    pub fn with_signs(
        states: impl IntoIterator<Item = (Arc<str>, bool, Option<crate::blocks::SignForm>)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
        items: Arc<crate::items::Items>,
    ) -> Self {
        Self::with_types(
            states,
            builtin,
            biome_names,
            biome_registry,
            crate::block_entity_types::current(),
            items,
        )
    }

    pub(super) fn with_types(
        states: impl IntoIterator<Item = (Arc<str>, bool, Option<crate::blocks::SignForm>)>,
        builtin: &Builtin,
        biome_names: &[String],
        biome_registry: &[String],
        declared: Option<&crate::block_entity_types::BlockEntityTypes>,
        items: Arc<crate::items::Items>,
    ) -> Self {
        let types = builtin.get("minecraft:block_entity_type");
        let blocks = builtin.get("minecraft:block");
        let mut flags = Vec::new();
        let mut entity_types = Vec::new();
        let mut mod_entities = Vec::new();
        let mut block_ids = Vec::new();
        for (name, has_fluid, sign) in states {
            let air = matches!(
                &*name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            );
            let mut f = 0u8;
            if !air {
                f |= NON_AIR;
                if has_fluid {
                    f |= FLUID;
                }
            }
            let modded = declared.and_then(|d| d.type_for(&name));
            let t = modded
                .or_else(|| sign.map(crate::blocks::SignForm::block_entity_type))
                .or_else(|| block_entity_type(&name))
                .and_then(|t| types.and_then(|ids| ids.id(t)))
                .unwrap_or(-1);
            if t >= 0 {
                f |= ENTITY;
            }
            flags.push(f);
            entity_types.push(t);
            mod_entities.push(modded.map(Arc::from));
            block_ids.push(blocks.and_then(|b| b.id(&name)).unwrap_or(0));
        }
        let biome_ids = biome_names
            .iter()
            .map(|n| {
                biome_registry
                    .iter()
                    .position(|b| b == n)
                    .map_or(0, |i| i as i32)
            })
            .collect();
        Self {
            items,
            coder: Arc::new(SectionCoder {
                flags,
                biome_ids,
                biome_fallback: biome_registry
                    .iter()
                    .position(|b| b == "minecraft:plains")
                    .map_or(0, |i| i as i32),
                biome_bits: ceil_log2(biome_registry.len()),
            }),
            entity_types,
            mod_entities,
            mod_update_tag: None,
            trial_active: Vec::new(),
            block_ids,
            tables: None,
            cache: Default::default(),
            heights: Default::default(),
        }
    }

    /// `ClientboundChunksBiomesPacket.ChunkBiomeData`: the column's biome
    /// containers, one per section of the level (`extractChunkData`).
    pub fn biome_data(&self, shape: LevelShape, chunk: &Chunk) -> ChunkBiomeData {
        let layout = Layout::of(shape);
        let biomes: Vec<Paletted> = chunk.sections[layout.sections]
            .iter()
            .map(|s| self.coder.biomes(s))
            .collect();
        ChunkBiomeData::from_biomes([chunk.x, chunk.z], &biomes)
    }

    /// The client heightmaps (Heightmap.prime over the column), from the
    /// cache while the column's sections and shape are unchanged.
    fn heightmaps(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        tables: &crate::save::SaveTables,
    ) -> ColumnHeightmaps {
        let mut heights = self.heights.lock().unwrap();
        if let Some(maps) = cached_heights(&heights, layout.shape, chunk) {
            return maps;
        }
        let (min_y, height) = layout.level();
        let maps = Arc::new(crate::save::client_heightmaps_in(
            &chunk.sections,
            chunk.min_y(),
            tables,
            min_y,
            height,
        ));
        keep_heights(
            &mut heights,
            (chunk.x, chunk.z),
            layout.shape,
            &chunk.sections,
            &maps,
        );
        maps
    }

    /// The section entries and the column heightmaps cached, each as (entries, bytes).
    pub fn cache_census(&self) -> [(usize, usize); 2] {
        use std::mem::size_of;
        let (entries, sections, wire) = {
            let cache = self.cache.lock().unwrap();
            let wire: usize = cache
                .values()
                .filter_map(|e| e.wire.as_ref())
                .map(|(bytes, entities)| bytes.len() + entities.len() * size_of::<(u16, u32)>())
                .sum();
            (
                cache.len(),
                cache.capacity() * (size_of::<(usize, Encoded)>() + 1),
                wire,
            )
        };
        let heights = self.heights.lock().unwrap();
        let maps: usize = heights
            .values()
            .map(|h| {
                h.sections.capacity() * size_of::<std::sync::Weak<Section>>()
                    + h.maps
                        .iter()
                        .map(|(_, v)| v.capacity() * 8 + 24)
                        .sum::<usize>()
            })
            .sum();
        [
            (entries, sections + wire),
            (
                heights.len(),
                maps + heights.capacity() * (size_of::<((i32, i32), Heights)>() + 1),
            ),
        ]
    }
    /// The cached entry for a section, made with `non_air` when missing.
    fn cached<T>(&self, section: &Arc<Section>, read: impl FnOnce(&mut Encoded) -> T) -> T {
        read(self.entry(&mut self.cache.lock().unwrap(), section))
    }

    /// A section's entry in the locked cache, made with `non_air` when missing.
    fn entry<'a>(
        &self,
        cache: &'a mut FxHashMap<usize, Encoded>, // LOOKUP
        section: &Arc<Section>,
    ) -> &'a mut Encoded {
        if cache.len() >= CACHE_SWEEP {
            cache.retain(|_, e| e.section.strong_count() > 0); // ORDER-FREE: sweep by liveness only
            if cache.len() >= CACHE_SWEEP / 2 {
                cache.clear();
            }
        }
        cache
            .entry(Arc::as_ptr(section) as usize)
            .or_insert_with(|| Encoded {
                section: Arc::downgrade(section),
                non_air: self.non_air(section),
                wire: None,
            })
    }

    /// LevelChunkSection.hasOnlyAir, negated.
    fn non_air(&self, section: &Section) -> bool {
        let non_air =
            |v: u32| self.coder.flags.get(v as usize).copied().unwrap_or(0) & NON_AIR != 0;
        // The palette first: most sections are all air, or one block.
        if !section.blocks.maybe_has(non_air) {
            false
        } else if let Some(v) = section.blocks.uniform() {
            non_air(v)
        } else {
            // Stops at the first block, usually near the bottom.
            (0..BLOCKS).any(|i| non_air(section.blocks.get(i)))
        }
    }

    /// A section on the wire, from the cache or encoded now.
    fn section_wire(&self, section: &Arc<Section>) -> (Arc<[u8]>, Entities) {
        if let Some(wire) = self.cached(section, |e| e.wire.clone()) {
            return wire;
        }
        let wire = self.coder.wire(section);
        self.cached(section, |e| e.wire = Some(wire.clone()));
        wire
    }
    pub fn entity_type(&self, state: u32) -> Option<i32> {
        self.entity_types
            .get(state as usize)
            .filter(|t| **t >= 0)
            .copied()
    }
    /// Native entities must match the state's declared type, for chunks and updates alike.
    pub fn entity_matches(&self, state: u32, entity: Option<&BlockEntity>) -> bool {
        match self
            .mod_entities
            .get(state as usize)
            .and_then(Option::as_deref)
        {
            Some(kind) => matches!(entity, Some(BlockEntity::Mod(m)) if m.id() == kind),
            None => !matches!(entity, Some(BlockEntity::Mod(_))),
        }
    }

    /// The update tag of the block entity at `pos` (`getUpdateTag`): a
    /// mod's from its hook, a vanilla one's from [`entity_tag`].
    pub fn update_tag(
        &self,
        pos: (i32, i32, i32),
        state: u32,
        entity: &BlockEntity,
    ) -> Option<Tag> {
        match entity {
            BlockEntity::Mod(m) => {
                let tag = self
                    .mod_update_tag
                    .and_then(|tag| tag([pos.0, pos.1, pos.2], m));
                // The published shapes go with the block entity, in chunks and updates alike.
                match m.shapes_update_tag() {
                    Some((key, shapes)) => {
                        let mut tag = tag.unwrap_or_default();
                        tag.insert(key.into(), shapes);
                        Some(Tag::Compound(tag))
                    }
                    None => tag.map(Tag::Compound),
                }
            }
            _ => entity_tag(entity, self.trial_active.contains(&state), &self.items),
        }
    }
    /// The tag of a block change at `pos`: [`Self::update_tag`] with a mod's
    /// queued one-shot fields taken and put over it. It takes them, so build it
    /// once, with viewers, and send it to them all; a chunk or a single player's
    /// resend uses `update_tag`, which leaves them for such a change. `BlockEntityData` uses
    /// vanilla's trusted compound codec, not the chunk tag's heap quota. If the merged compound
    /// cannot be encoded, drop the one-shot fields and use the plain `update_tag`.
    pub fn change_tag(
        &self,
        pos: (i32, i32, i32),
        state: u32,
        entity: &BlockEntity,
    ) -> Option<Tag> {
        let tag = self.update_tag(pos, state, entity);
        let BlockEntity::Mod(m) = entity else {
            return match tag {
                Some(tag) => Some(tag),
                None if matches!(entity, BlockEntity::TrialSpawner(_)) => {
                    Some(Tag::Compound(Compound::new()))
                }
                None => None,
            };
        };
        let Some(fields) = m.take_client_update_fields() else {
            return tag;
        };
        let mut merged = match &tag {
            Some(Tag::Compound(tag)) => tag.clone(),
            _ => Compound::new(),
        };
        merged.extend(fields);
        let merged = Tag::Compound(merged);
        match TrustedCompound::validate(&merged) {
            Ok(()) => Some(merged),
            Err(e) => {
                log::warn!(
                    "[lan] {} at {pos:?}: one-shot client update fields dropped: {e}",
                    m.id()
                );
                tag
            }
        }
    }
    pub fn is_air(&self, state: u32) -> bool {
        self.coder
            .flags
            .get(state as usize)
            .is_none_or(|f| f & NON_AIR == 0)
    }

    /// The chunk column with its light and block entities.
    /// The non-air sections of a column as bits (LevelChunkSection.hasOnlyAir).
    fn occupied(&self, layout: &Layout, chunk: &Chunk) -> SectionMask {
        let mut bits = SectionMask::EMPTY;
        // One lock for the column: body_in asks for nine columns' sections.
        let mut cache = self.cache.lock().unwrap();
        for (i, s) in chunk.sections[layout.sections.clone()].iter().enumerate() {
            let non_air = if s.blocks.bits() == 0 {
                !self.is_air(s.blocks.get(0))
            } else {
                self.entry(&mut cache, s).non_air
            };
            if non_air {
                bits.insert(i);
            }
        }
        bits
    }

    /// The non-air sections of the column and its neighbours, as bits. A
    /// neighbour still a proto chunk counts too, as vanilla's light storage
    /// counts a neighbour at INITIALIZE_LIGHT (#4294).
    fn around(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> SectionMask {
        if chunk.stored_light().is_some() {
            return SectionMask::EMPTY;
        }
        let mut around = SectionMask::EMPTY;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (x, z) = (chunk.x + dx, chunk.z + dz);
                if let Some(c) = world.chunks.get(&(x, z)) {
                    around |= self.occupied(layout, c);
                } else if let Some(sections) = protos(x, z) {
                    // Column sections: this level's range from 0.
                    for i in sections.iter() {
                        if layout.sections.contains(&i) {
                            around.insert(i - layout.sections.start);
                        }
                    }
                }
            }
        }
        around
    }

    /// The chunk column with its light and block entities, as the body
    /// `Clientbound::encode` gives for its LevelChunkWithLight. `world` gives
    /// the neighbouring columns, whose sections decide which light layers
    /// exist. It is written once into a buffer of its final size: the cached
    /// sections and light layers go straight to it, with no packet built and
    /// copied again first.
    pub fn body_in(
        &self,
        shape: LevelShape,
        chunk: &Chunk,
        world: &crate::world::World,
    ) -> sunrise_protocol::Result<Vec<u8>> {
        self.body_with(shape, chunk, world, &|_, _| None)
    }
    /// [`Self::body_in`], with `protos` giving the non-air sections of a
    /// neighbour that is still a proto chunk.
    pub fn body_with(
        &self,
        shape: LevelShape,
        chunk: &Chunk,
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> sunrise_protocol::Result<Vec<u8>> {
        let layout = Layout::of(shape);
        self.body(
            &layout,
            chunk,
            &world.block_entities,
            self.around(&layout, chunk, world, protos),
        )
    }

    /// An encoder with caches of its own.
    pub fn detached(&self) -> Self {
        Self {
            items: self.items.clone(),
            coder: self.coder.clone(),
            entity_types: self.entity_types.clone(),
            mod_entities: self.mod_entities.clone(),
            mod_update_tag: self.mod_update_tag,
            trial_active: self.trial_active.clone(),
            block_ids: self.block_ids.clone(),
            tables: self.tables.clone(),
            cache: Default::default(),
            heights: Default::default(),
        }
    }
    /// Make what these columns need and is not cached yet (their heightmaps
    /// and sections) before their bodies are made, shared out to the warm-up
    /// threads: a batch of new terrain costs mostly its sections' first
    /// encoding. This thread takes work too until none is left, then caches
    /// what is done; it never waits for the other threads (they keep their
    /// results to themselves until then), and what one of them is still on
    /// is made again by `body_in`, the same.
    pub fn warm(&self, shape: LevelShape, columns: &[&Chunk]) {
        let layout = Layout::of(shape);
        let Some(job) = self.job(&layout, columns) else {
            return;
        };
        let Some(pool) = warm_pool() else {
            return;
        };
        let job = Arc::new(job);
        pool.post(Job::Warm(job.clone()));
        job.run();
        pool.clear(Arc::as_ptr(&job).cast());
        self.keep(&job);
    }

    /// The work `warm` shares out: the heightmaps of the columns and the
    /// distinct sections not cached yet; none when there is too little to wake the
    /// warm-up threads for.
    fn job(&self, layout: &Layout, columns: &[&Chunk]) -> Option<Warm> {
        let stale: Vec<((i32, i32), Vec<Arc<Section>>)> = match &self.tables {
            Some(_) => {
                let heights = self.heights.lock().unwrap();
                let mut seen = crate::fast_hash::FxHashSet::default(); // LOOKUP
                columns
                    .iter()
                    .filter(|c| {
                        seen.insert((c.x, c.z))
                            && cached_heights(&heights, layout.shape, c).is_none()
                    })
                    .map(|c| ((c.x, c.z), c.sections.clone()))
                    .collect()
            }
            None => Vec::new(),
        };
        let mut sections: Vec<Arc<Section>> = {
            let cache = self.cache.lock().unwrap();
            columns
                .iter()
                .flat_map(|c| &c.sections[layout.sections.clone()])
                .filter(|s| {
                    cache
                        .get(&(Arc::as_ptr(s) as usize))
                        .is_none_or(|e| e.wire.is_none())
                })
                .cloned()
                .collect()
        };
        if sections.len() + stale.len() < WARM_MIN {
            return None;
        }
        let mut seen = crate::fast_hash::FxHashSet::default(); // LOOKUP
        sections.retain(|s| seen.insert(Arc::as_ptr(s)));
        let (min_y, height) = layout.level();
        Some(Warm {
            coder: self.coder.clone(),
            shape: layout.shape,
            heightmaps: self
                .tables
                .clone()
                .map(|t| (t, layout.column.min_y(), min_y, height)),
            column_heights: stale.iter().map(|_| OnceLock::new()).collect(),
            columns: stale,
            done: sections.iter().map(|_| OnceLock::new()).collect(),
            sections,
            next: AtomicUsize::new(0),
        })
    }

    /// Cache what a job's threads have finished.
    fn keep(&self, job: &Warm) {
        {
            let mut heights = self.heights.lock().unwrap();
            for ((key, sections), done) in job.columns.iter().zip(&job.column_heights) {
                if let Some(maps) = done.get() {
                    keep_heights(&mut heights, *key, job.shape, sections, maps);
                }
            }
        }
        let mut cache = self.cache.lock().unwrap();
        for (s, done) in job.sections.iter().zip(&job.done) {
            if let Some(wire) = done.get() {
                self.entry(&mut cache, s).wire = Some(wire.clone());
            }
        }
    }

    fn body(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        block_entities: &FxHashMap<(i32, i32, i32), BlockEntity>, // LOOKUP
        around: SectionMask,
    ) -> sunrise_protocol::Result<Vec<u8>> {
        Ok(self.prepare(layout, chunk, block_entities, around)?.write())
    }

    /// What of a column's body reads the level or the caches.
    fn prepare(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        block_entities: &FxHashMap<(i32, i32, i32), BlockEntity>, // LOOKUP
        around: SectionMask,
    ) -> sunrise_protocol::Result<Prepared> {
        let (wires, entities) = self.blocks(layout, chunk, block_entities);
        let heightmaps = self.heightmaps_of(layout, chunk);
        List::<BlockEntityInfo>::validate(&entities)?;
        // Before the light: their tags' size is only known once written.
        let mut tags = Writer::new();
        List::<BlockEntityInfo>::write(&entities, &mut tags);
        Ok(Prepared {
            x: chunk.x,
            z: chunk.z,
            heightmaps,
            wires,
            tags: tags.data,
            sections: chunk.sections[layout.sections.clone()].to_vec(),
            outside: self.outside(layout, chunk),
            stored: chunk.stored_light(),
            first_section: layout.sections.start,
            around,
            sky: layout.sky,
        })
    }

    /// [`Self::body_with`] for each of `chunks`, in their order. What reads
    /// the level is done here, column by column as `body_with` does; the
    /// light layers and the writing, most of a body's cost, go to the warm-up
    /// threads too when there are enough columns. This thread takes bodies
    /// as well and waits only for the ones still being written.
    pub fn bodies_with(
        &self,
        shape: LevelShape,
        chunks: &[&Chunk],
        world: &crate::world::World,
        protos: &dyn Fn(i32, i32) -> Option<SectionMask>,
    ) -> Vec<sunrise_protocol::Result<Vec<u8>>> {
        let layout = Layout::of(shape);
        let prepared: Vec<sunrise_protocol::Result<Prepared>> = chunks
            .iter()
            .map(|c| {
                self.prepare(
                    &layout,
                    c,
                    &world.block_entities,
                    self.around(&layout, c, world, protos),
                )
            })
            .collect();
        let mut valid_indices = Vec::new();
        let mut columns = Vec::new();
        let mut results: Vec<Option<sunrise_protocol::Result<Vec<u8>>>> =
            (0..prepared.len()).map(|_| None).collect();
        for (idx, item) in prepared.into_iter().enumerate() {
            match item {
                Ok(column) => {
                    valid_indices.push(idx);
                    columns.push(column);
                }
                Err(error) => results[idx] = Some(Err(error)),
            }
        }
        let pool = if columns.len() >= BODIES_MIN {
            warm_pool()
        } else {
            None
        };
        if let Some(pool) = pool {
            let job = Arc::new(Bodies {
                done: columns.iter().map(|_| OnceLock::new()).collect(),
                columns,
                next: AtomicUsize::new(0),
            });
            pool.post(Job::Bodies(job.clone()));
            job.run();
            pool.clear(Arc::as_ptr(&job).cast());
            for (slot, (c, done)) in valid_indices
                .into_iter()
                .zip(job.columns.iter().zip(&job.done))
            {
                let body = done.get_or_init(|| std::sync::Mutex::new(c.write()));
                results[slot] = Some(Ok(std::mem::take(&mut *body.lock().unwrap())));
            }
        } else {
            for (slot, column) in valid_indices.into_iter().zip(&columns) {
                results[slot] = Some(Ok(column.write()));
            }
        }
        results
            .into_iter()
            .map(|item| item.expect("every column has a result"))
            .collect()
    }

    /// ClientboundLightUpdatePacket for the light sections over `changed` (a
    /// bit per padded light section of the column, `sectionLightChanged`), as vanilla's
    /// `ClientboundLightUpdatePacketData` writes them. For sections with
    /// tracked layer presence, send each stored layer independently. A section
    /// whose last block was removed is sent too: a client not tracking the
    /// block would otherwise keep its old light.
    pub fn light_update(&self, shape: LevelShape, chunk: &Chunk, changed: SectionMask) -> Vec<u8> {
        let layout = Layout::of(shape);
        let first = layout.sections.start;
        let outside = self.outside(&layout, chunk);
        let stored = chunk.stored_light();
        let mut lights = PacketLight::default();
        let n = layout.sections.len();
        for b in (0..n + 2).filter(|&b| changed.contains(first + b)) {
            let section = match b {
                0 => outside[0].as_ref(),
                _ if b == n + 1 => outside[1].as_ref(),
                _ => Some(&chunk.sections[first + b - 1]),
            };
            let Some(section) = section else { continue };
            let present = stored.map_or([true; 2], |m| m.presence(first + b));
            let arrays = stored
                .and_then(|m| m.saved_arrays(first + b))
                .unwrap_or([false; 2]);
            lights.push(b, &section.light, present, arrays, layout.sky);
        }
        sunrise_protocol::packets::play::Clientbound::LightUpdate(
            sunrise_protocol::packets::play::LightUpdate {
                x: chunk.x,
                z: chunk.z,
                light: lights.into_data(),
            },
        )
        .encode()
    }

    pub fn encode(
        &self,
        shape: LevelShape,
        chunk: &Chunk,
        block_entities: &FxHashMap<(i32, i32, i32), BlockEntity>, // LOOKUP
    ) -> LevelChunkWithLight {
        let layout = Layout::of(shape);
        let mut packet = self.encode_blocks(&layout, chunk, block_entities);
        packet.light = self.light_data(&layout, chunk, SectionMask::ALL);
        packet
    }

    /// The packet without its light.
    fn encode_blocks(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        block_entities: &FxHashMap<(i32, i32, i32), BlockEntity>, // LOOKUP
    ) -> LevelChunkWithLight {
        let (wires, block_entities) = self.blocks(layout, chunk, block_entities);
        LevelChunkWithLight {
            x: chunk.x,
            z: chunk.z,
            chunk: ChunkData {
                heightmaps: self.heightmaps_of(layout, chunk).to_vec(),
                buffer: wires.concat(),
                block_entities,
            },
            light: LightData {
                sky_mask: Vec::new(),
                block_mask: Vec::new(),
                empty_sky_mask: Vec::new(),
                empty_block_mask: Vec::new(),
                sky: Vec::new(),
                block: Vec::new(),
            },
        }
    }

    fn heightmaps_of(&self, layout: &Layout, chunk: &Chunk) -> ColumnHeightmaps {
        self.tables
            .as_ref()
            .map(|t| self.heightmaps(layout, chunk, t))
            .unwrap_or_default()
    }

    /// The level's sections on the wire, and the column's block entities in
    /// the packet's order.
    fn blocks(
        &self,
        layout: &Layout,
        chunk: &Chunk,
        block_entities: &FxHashMap<(i32, i32, i32), BlockEntity>, // LOOKUP
    ) -> (Vec<Arc<[u8]>>, Vec<BlockEntityInfo>) {
        let mut wires = Vec::with_capacity(layout.sections.len());
        let mut entity_infos = Vec::new();
        for (i, s) in chunk
            .sections
            .iter()
            .enumerate()
            .skip(layout.sections.start)
            .take(layout.sections.len())
        {
            let (encoded, entities) = self.section_wire(s);
            // The section's block entity blocks, kept with its bytes, in the
            // order a scan of every block would find them.
            for &(index, state) in entities.iter() {
                let Some(kind) = self.entity_type(state) else {
                    continue;
                };
                let (x, y, z) = (
                    i32::from(index & 15),
                    i32::from(index >> 8),
                    i32::from(index >> 4 & 15),
                );
                let wy = chunk.min_y() + (i as i32) * 16 + y;
                let pos = (chunk.x * 16 + x, wy, chunk.z * 16 + z);
                let entity = block_entities.get(&pos);
                if !self.entity_matches(state, entity) {
                    continue;
                }
                entity_infos.push(BlockEntityInfo {
                    packed_xz: ((x << 4) | z) as i8,
                    y: wy as i16,
                    kind,
                    // BlockEntityInfo.create: an empty update tag is not sent.
                    tag: entity
                        .and_then(|e| self.update_tag(pos, state, e))
                        .or_else(|| pot_tag(chunk, pos))
                        .filter(|t| !matches!(t, Tag::Compound(c) if c.is_empty()))
                        .unwrap_or(Tag::End),
                });
            }
            wires.push(encoded);
        }
        // A loaded chunk's block entities enter its maps in the save's order
        // (ChunkAccess.pendingBlockEntities, then LevelChunk.blockEntities):
        // keys that share a bucket keep that order. Others follow in scan order.
        if let Some(order) = chunk.saved.as_ref().map(|s| &s.block_entity_order)
            && !order.is_empty()
        {
            let at = |e: &BlockEntityInfo| {
                let pos = (
                    chunk.x * 16 + i32::from(e.packed_xz as u8 >> 4),
                    i32::from(e.y),
                    chunk.z * 16 + i32::from(e.packed_xz as u8 & 15),
                );
                order.iter().position(|p| *p == pos).unwrap_or(usize::MAX)
            };
            entity_infos.sort_by_key(at);
        }
        java_hash_order(&mut entity_infos, |e| {
            (
                chunk.x * 16 + i32::from(e.packed_xz as u8 >> 4),
                i32::from(e.y),
                chunk.z * 16 + i32::from(e.packed_xz as u8 & 15),
            )
        });
        (wires, entity_infos)
    }

    /// ClientboundLightUpdatePacketData: the light layers of the sections
    /// that exist around the column (`around`: the non-air sections of it
    /// and its neighbours), written from the sections' own light.
    fn light_data(&self, layout: &Layout, chunk: &Chunk, around: SectionMask) -> LightData {
        light_sections(
            &chunk.sections[layout.sections.clone()],
            &self.outside(layout, chunk),
            around,
            chunk.stored_light(),
            layout.sections.start,
            layout.sky,
        )
        .into_data()
    }

    /// The sections that light layers just past the level's range come from.
    fn outside(&self, layout: &Layout, chunk: &Chunk) -> [Option<Arc<Section>>; 2] {
        [
            match layout.sections.start {
                0 => chunk.pad_below.clone(),
                start => Some(chunk.sections[start - 1].clone()),
            },
            match chunk.sections.get(layout.sections.end) {
                None => chunk.pad_above.clone(),
                section => section.cloned(),
            },
        ]
    }
}

/// The order LevelChunk.getBlockEntities() iterates in: a fastutil
/// Object2ObjectOpenHashMap keyed by BlockPos (linear probing from
/// HashCommon.mix(hashCode), grown at 3/4 by reinserting from the top of
/// the table, iterated from the top down), filled in the order of the
/// java.util.HashMap of pending block entities that the loaded chunk's list
/// (`items` in section order) went through.
fn java_hash_order<T>(items: &mut Vec<T>, pos: impl Fn(&T) -> (i32, i32, i32)) {
    // Vec3i.hashCode.
    let hash = |&(x, y, z): &(i32, i32, i32)| {
        y.wrapping_add(z.wrapping_mul(31))
            .wrapping_mul(31)
            .wrapping_add(x)
    };
    let keys: Vec<i32> = items.iter().map(|i| hash(&pos(i))).collect();
    // java.util.HashMap: buckets in index order, insertion order within one.
    let mut capacity = 16usize;
    while keys.len() * 4 > capacity * 3 {
        capacity *= 2;
    }
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by_key(|&i| {
        ((keys[i] ^ ((keys[i] as u32) >> 16) as i32) as u32 as usize) & (capacity - 1)
    });
    // Object2ObjectOpenHashMap.
    let mix = |h: i32| {
        let h = h.wrapping_mul(0x9E37_79B9_u32 as i32) as u32;
        (h ^ (h >> 16)) as usize
    };
    let put = |table: &mut Vec<Option<usize>>, i: usize| {
        let mask = table.len() - 1;
        let mut at = mix(keys[i]) & mask;
        while table[at].is_some() {
            at = (at + 1) & mask;
        }
        table[at] = Some(i);
    };
    // Default expected size 16: HashCommon.arraySize(16, 0.75) = 32 slots.
    let mut table: Vec<Option<usize>> = vec![None; 32];
    for (size, &i) in order.iter().enumerate() {
        put(&mut table, i);
        // insert: `if (size++ >= maxFill) rehash(arraySize(size + 1, f))`.
        let max_fill = (table.len() * 3).div_ceil(4).min(table.len() - 1);
        if size >= max_fill {
            let grown = ((size + 2) * 4).div_ceil(3).next_power_of_two().max(2);
            let old = std::mem::replace(&mut table, vec![None; grown]);
            for &j in old.iter().rev().flatten() {
                put(&mut table, j);
            }
        }
    }
    let iteration: Vec<usize> = table.iter().rev().flatten().copied().collect();
    let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
    items.extend(iteration.into_iter().filter_map(|i| slots[i].take()));
}

/// The update tag of a block entity (getUpdateTag) for what the client shows.
/// `trial_active`: its block state is `trial_spawner_state=active`, which a
/// trial spawner's tag depends on.
pub fn entity_tag(
    entity: &BlockEntity,
    trial_active: bool,
    items: &crate::items::Items,
) -> Option<Tag> {
    match entity {
        BlockEntity::Sign(sign) => Some(Tag::compound(sign.encode())),
        BlockEntity::Spawner(s) => Some(s.update_tag()),
        BlockEntity::Brushable(b) => {
            let mut entries = Vec::new();
            if let Some(face) = b.hit_direction {
                entries.push(("hit_direction", Tag::Byte(face as i8)));
            }
            if let Some(item) = &b.item {
                entries.push(("item", crate::save::item_to_nbt(item, items)));
            }
            Some(Tag::compound(entries))
        }
        // StructureBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::StructureBlock(b) => Some(Tag::compound(b.save())),
        // JigsawBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::JigsawBlock(b) => Some(Tag::compound(b.save())),
        // TestBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::TestBlock(b) => Some(Tag::compound(b.save())),
        // TestInstanceBlockEntity.getUpdateTag: saveCustomOnly.
        BlockEntity::TestInstanceBlock(b) => Some(Tag::compound(b.save())),
        BlockEntity::Shelf(s) => Some(Tag::compound([
            ("Items", crate::save::encode_items(&s.items, items)),
            (
                "align_items_to_bottom",
                Tag::Byte(i8::from(s.align_to_bottom)),
            ),
        ])),
        // BannerBlockEntity.getUpdateTag: saveWithoutMetadata, so the patterns,
        // the custom name and the components.
        BlockEntity::Banner(b) => {
            let mut entries = Vec::new();
            if !b.layers.is_empty() {
                entries.push(("patterns", crate::banner::layers_to_nbt(&b.layers)));
            }
            if let Some(name) = &b.name {
                entries.push(("CustomName", Tag::String(name.as_str().into())));
            }
            entries.push(("components", Tag::Compound(b.components.clone())));
            Some(Tag::compound(entries))
        }
        // VaultBlockEntity.getUpdateTag: the shared data, which holds the display item.
        BlockEntity::Vault(v) => Some(v.update_tag(items)),
        // TrialSpawnerStateData.getUpdateTag: next_mob_spawns_at (ACTIVE only,
        // 0 included) and the spawn data the mob is drawn from.
        BlockEntity::TrialSpawner(t) => {
            let mut entries = Vec::with_capacity(2);
            if trial_active {
                entries.push(("next_mob_spawns_at", Tag::Long(t.next_mob_spawns_at)));
            }
            if let Some(d) = &t.next_spawn_data {
                entries.push(("spawn_data", d.encode()));
            }
            (!entries.is_empty()).then(|| Tag::compound(entries))
        }
        // SkullBlockEntity: the profile is the whole reason a head differs.
        BlockEntity::Skull(s) => {
            let mut entries = Vec::new();
            if let Some(profile) = &s.profile {
                entries.push(("profile", profile.clone()));
            }
            if let Some(sound) = &s.note_block_sound {
                entries.push(("note_block_sound", Tag::String(sound.as_str().into())));
            }
            if let Some(name) = &s.custom_name {
                entries.push(("custom_name", name.clone()));
            }
            Some(Tag::compound(entries))
        }
        // BeaconBlockEntity.getUpdateTag: saveCustomOnly, the effects and the
        // levels (no name or lock is kept here).
        BlockEntity::Beacon(b) => {
            let mut entries = Vec::new();
            if let Some(effect) = &b.primary {
                entries.push(("primary_effect", Tag::String(effect.as_str().into())));
            }
            if let Some(effect) = &b.secondary {
                entries.push(("secondary_effect", Tag::String(effect.as_str().into())));
            }
            entries.push(("Levels", Tag::Int(b.levels)));
            Some(Tag::compound(entries))
        }
        // TheEndGatewayBlockEntity.getUpdateTag: saveCustomOnly, so the age the
        // client's beam counts from, the exit and ExactTeleport when set.
        BlockEntity::EndGateway(g) => {
            let mut entries = vec![("Age", Tag::Long(g.age))];
            if let Some(exit) = g.exit_portal {
                entries.push(("exit_portal", Tag::IntArray(exit.to_vec())));
            }
            if g.exact_teleport {
                entries.push(("ExactTeleport", Tag::Byte(1)));
            }
            Some(Tag::compound(entries))
        }
        // CreakingHeartBlockEntity.getUpdateTag: saveCustomOnly, the protector.
        BlockEntity::CreakingHeart(h) => Some(Tag::compound(
            h.creaking
                .map(|(_, uuid)| ("creaking", crate::save::uuid_tag(uuid))),
        )),
        // ConduitBlockEntity.getUpdateTag: saveCustomOnly, which for a conduit
        // is its `Target` alone. The empty tag of a conduit that stopped
        // hunting still goes out (remote.rs loads it): it clears the target.
        BlockEntity::Conduit(target) => Some(Tag::compound(
            target.map(|uuid| ("Target", Tag::IntArray(uuid.to_vec()))),
        )),
        // No getUpdatePacket: these, chests, hives, command blocks and the rest.
        BlockEntity::Jukebox(_) | BlockEntity::Lectern(_) => None,
        // CampfireBlockEntity.getUpdateTag: the items alone.
        BlockEntity::Campfire(c) => Some(Tag::compound([(
            "Items",
            crate::save::encode_items(&c.items, items),
        )])),
        _ => None,
    }
}

/// The update tag of the decorated pot at `pos` (DecoratedPotBlockEntity.getUpdateTag,
/// saveCustomOnly). A pot is not a block entity here: its tag is the chunk's saved one.
pub fn pot_tag(chunk: &Chunk, pos: (i32, i32, i32)) -> Option<Tag> {
    let at = chunk.saved.as_ref()?.block_entities.iter().find(|t| {
        t.get("id") == Some(&Tag::String("minecraft:decorated_pot".into()))
            && t.get("x") == Some(&Tag::Int(pos.0))
            && t.get("y") == Some(&Tag::Int(pos.1))
            && t.get("z") == Some(&Tag::Int(pos.2))
    })?;
    let entries: Vec<_> = ["sherds", "LootTable", "LootTableSeed", "item"]
        .into_iter()
        .filter_map(|k| Some((k, at.get(k)?.clone())))
        .collect();
    (!entries.is_empty()).then(|| Tag::compound(entries))
}

/// Light sections run from one below the world to one above it. A layer
/// exists where vanilla's light storage keeps one: within one section of a
/// non-air section of this column or a neighbouring one (`around`, index i
/// for section i; LayerLightSectionStorage.updateSectionStatus). An existing
/// layer is sent, or marked empty when all dark; the others are left out.
#[cfg(test)]
fn light_data(sections: &[Arc<Section>], around: SectionMask) -> LightData {
    light_sections(sections, &[None, None], around, None, 0, true).into_data()
}

/// The four independent masks (sky, block, empty sky, empty block) and the
/// data layers in mask order. Empty layers don't need a payload row.
#[derive(Default)]
struct PacketLight<'a> {
    masks: [Vec<u8>; 4],
    payloads: [Vec<&'a Light>; 2],
}

impl<'a> PacketLight<'a> {
    fn push(
        &mut self,
        section: usize,
        light: &'a Light,
        present: [bool; 2],
        arrays: [bool; 2],
        sky: bool,
    ) {
        for (kind, nibble) in [0xF0, 0x0F].into_iter().enumerate() {
            if !present[kind] || (kind == 0 && !sky) {
                continue;
            }
            if arrays[kind] || light.any(nibble) {
                set_bit(&mut self.masks[kind], section);
                self.payloads[kind].push(light);
            } else {
                set_bit(&mut self.masks[kind + 2], section);
            }
        }
    }

    fn into_data(self) -> LightData {
        let [sky_mask, block_mask, empty_sky_mask, empty_block_mask] = self.masks;
        let [sky, block] = std::array::from_fn(|kind| {
            self.payloads[kind]
                .iter()
                .map(|light| {
                    let mut bytes = Vec::with_capacity(2048);
                    put_light(light, kind == 0, &mut bytes);
                    bytes
                })
                .collect()
        });
        LightData {
            sky_mask,
            block_mask,
            empty_sky_mask,
            empty_block_mask,
            sky,
            block,
        }
    }

    fn write(self, w: &mut Writer) {
        for mask in self.masks {
            BitSet::write(&mask, w);
        }
        for (kind, layers) in self.payloads.into_iter().enumerate() {
            w.varint(layers.len() as i32);
            for layer in layers {
                w.varint(2048);
                put_light(layer, kind == 0, &mut w.data);
            }
        }
    }
}

/// Append the sky or the block layer's 2048 bytes.
fn put_light(light: &Light, sky: bool, out: &mut Vec<u8>) {
    let fill = |out: &mut Vec<u8>, n: u8| out.resize(out.len() + 2048, n | n << 4);
    match light {
        Light::Uniform(v) => fill(out, if sky { v >> 4 } else { v & 15 }),
        Light::Sky(layer, _) if sky => out.extend_from_slice(&layer[..]),
        Light::Sky(_, block) => fill(out, *block),
        Light::Block(layer, _) if !sky => out.extend_from_slice(&layer[..]),
        Light::Block(_, sky_light) => fill(out, *sky_light),
        Light::Full(a) => out.extend(a.as_chunks::<2>().0.iter().map(|&[even, odd]| {
            if sky {
                even >> 4 | (odd & 0xF0)
            } else {
                (even & 15) | odd << 4
            }
        })),
    }
}

/// `ClientboundLightUpdatePacketData.prepareSectionData`: sparse columns use
/// the published light store. A computed column still has dense interior light;
/// intersect it with section status until the engine computes its padding.
fn light_sections<'a>(
    sections: &'a [Arc<Section>],
    outside: &'a [Option<Arc<Section>>; 2],
    around: SectionMask,
    stored: Option<StoredLight>,
    first_section: usize,
    sky: bool,
) -> PacketLight<'a> {
    let n = sections.len();
    let mut lights = PacketLight::default();
    for b in 0..n + 2 {
        let section = match b {
            0 => outside[0].as_ref(),
            _ if b == n + 1 => outside[1].as_ref(),
            _ => Some(&sections[b - 1]),
        };
        let Some(section) = section else { continue };
        let i = first_section + b;
        let (present, arrays) = stored.as_ref().map_or_else(
            || {
                (
                    [(b.saturating_sub(2)..=b.min(n - 1)).any(|s| around.contains(s)); 2],
                    [false; 2],
                )
            },
            |m| (m.presence(i), m.saved_arrays(i).unwrap_or([false; 2])),
        );
        lights.push(b, &section.light, present, arrays, sky);
    }
    lights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{MIN_Y, SECTIONS};
    use sunrise_core::nbt::JavaString;
    use sunrise_protocol::packets::play;

    #[test]
    fn block_entity_blocks_are_recognised() {
        assert_eq!(
            block_entity_type("minecraft:oak_sign"),
            Some("minecraft:sign")
        );
        assert_eq!(
            block_entity_type("minecraft:oak_wall_hanging_sign"),
            Some("minecraft:hanging_sign")
        );
        assert_eq!(
            block_entity_type("minecraft:red_shulker_box"),
            Some("minecraft:shulker_box")
        );
        assert_eq!(
            block_entity_type("minecraft:copper_chest"),
            Some("minecraft:chest")
        );
        assert_eq!(
            block_entity_type("minecraft:waxed_oxidized_copper_chest"),
            Some("minecraft:chest")
        );
        assert_eq!(block_entity_type("minecraft:stone"), None);
    }

    #[test]
    fn block_entities_come_from_the_cached_section_in_scan_order() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:chest",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let encoder = ChunkEncoder::new(states, &builtin, &[], &[], Default::default());
        let mut chunk = Chunk::empty(2, -3);
        for (x, y, z, state) in [(15, 3, 0, 2), (0, 3, 15, 3), (4, 3, 4, 1), (7, 40, 2, 2)] {
            chunk.set(x, MIN_Y + y, z, state);
        }
        // Every block of a section looked at, as the scan did before the cache.
        let scan = |chunk: &Chunk| {
            let mut found = Vec::new();
            for (i, s) in chunk.sections.iter().enumerate() {
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            let state = s.get(crate::chunk::index(x, y, z));
                            if let Some(kind) = encoder.entity_type(state) {
                                found.push((x, MIN_Y + i as i32 * 16 + y, z, kind));
                            }
                        }
                    }
                }
            }
            // Then the order the packet gives them, as encode_blocks does.
            java_hash_order(&mut found, |e| {
                (chunk.x * 16 + e.0, e.1, chunk.z * 16 + e.2)
            });
            found
        };
        let sent = |chunk: &Chunk| {
            let packet = encoder.encode(LevelShape::OVERWORLD, chunk, &FxHashMap::default());
            let infos = packet.chunk.block_entities;
            infos
                .iter()
                .map(|e| {
                    let xz = e.packed_xz as u8;
                    (
                        i32::from(xz >> 4),
                        i32::from(e.y),
                        i32::from(xz & 15),
                        e.kind,
                    )
                })
                .collect::<Vec<_>>()
        };
        let expected = scan(&chunk);
        assert_eq!(expected.len(), 3);
        assert_eq!(sent(&chunk), expected);
        // From the cache the second time, and after an edit.
        assert_eq!(sent(&chunk), expected);
        chunk.set(15, MIN_Y + 3, 0, 0);
        chunk.set(9, MIN_Y + 3, 9, 3);
        assert_eq!(sent(&chunk), scan(&chunk));
    }

    /// Shared types are resolved per state; undeclared and stale entities stay off the wire.

    #[test]
    fn shared_block_entity_types_supply_chunks_updates_and_detached_encoders() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7},
                "test:machine": {"protocol_id": 49},
                "test:casing": {"protocol_id": 50}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [
                ("test:press".into(), "test:machine".into()),
                ("test:mill".into(), "test:machine".into()),
            ]
            .into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            ["test:machine".into()],
        );
        let states = [
            "minecraft:air",
            "test:press",
            "test:mill",
            "test:press",
            "test:casing",
        ]
        .map(|n| {
            (
                Arc::<str>::from(n),
                false,
                (n == "test:press").then_some(crate::blocks::SignForm {
                    hanging: false,
                    wall: false,
                }),
            )
        });
        let mut encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        for state in [1, 2, 3] {
            assert_eq!(encoder.entity_type(state), Some(49));
        }
        assert_eq!(
            encoder.entity_type(4),
            None,
            "no implicit type=block fallback"
        );
        encoder.mod_update_tag = Some(|pos, entity| {
            let mut tag = Compound::new();
            tag.insert(
                "active".into(),
                entity.nbt.get(&JavaString::from("active"))?.clone(),
            );
            tag.insert("x".into(), Tag::Int(pos[0]));
            Some(tag)
        });
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        chunk.set(5, MIN_Y + 2, 5, 4);
        chunk.set(2, MIN_Y + 2, 3, 2);
        chunk.set(3, MIN_Y + 2, 3, 3);
        chunk.set(4, MIN_Y + 2, 3, 1); // declared, but no instance
        let mut machine = ModBlockEntity::new("test:machine".into(), Default::default());
        machine.nbt.insert("active".into(), Tag::Byte(1));
        machine.nbt.insert("recipe".into(), Tag::Int(7));
        let mut block_entities = FxHashMap::from_iter([
            (
                (1, MIN_Y + 2, 3),
                BlockEntity::Mod(Box::new(machine.clone())),
            ),
            ((2, MIN_Y + 2, 3), BlockEntity::Mod(Box::new(machine))),
            (
                (3, MIN_Y + 2, 3),
                BlockEntity::Mod(Box::new(ModBlockEntity::new(
                    "test:wrong".into(),
                    Default::default(),
                ))),
            ),
        ]);
        assert!(!encoder.entity_matches(1, None));
        assert!(!encoder.entity_matches(3, block_entities.get(&(3, MIN_Y + 2, 3))));
        let infos = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities)
            .chunk
            .block_entities;
        assert_eq!(infos.len(), 2, "only the two matching entities are sent");
        for info in &infos {
            assert_eq!((info.kind, info.y), (49, (MIN_Y + 2) as i16));
            let mut expected = Compound::new();
            expected.insert("active".into(), Tag::Byte(1));
            expected.insert("x".into(), Tag::Int(i32::from(info.packed_xz as u8 >> 4)));
            assert_eq!(info.tag, Tag::Compound(expected));
        }
        // As does a detached encoder.
        let far = encoder
            .detached()
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities);
        assert_eq!(far.chunk.block_entities.len(), 2);
        for info in far.chunk.block_entities {
            let original = infos
                .iter()
                .find(|i| i.packed_xz == info.packed_xz)
                .unwrap();
            assert_eq!(info.tag, original.tag);
        }
        // The alternate property state of press uses the same type.
        block_entities.insert(
            (3, MIN_Y + 2, 3),
            block_entities[&(1, MIN_Y + 2, 3)].clone(),
        );
        let all = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities)
            .chunk
            .block_entities;
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|e| e.kind == 49));
        // An empty tag is not sent either (BlockEntityInfo.create).
        encoder.mod_update_tag = Some(|_, _| Some(Compound::new()));
        let infos = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities)
            .chunk
            .block_entities;
        assert_eq!(infos[0].tag, Tag::End);
        // Without the hook, nothing of it is sent.
        encoder.mod_update_tag = None;
        let infos = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities)
            .chunk
            .block_entities;
        assert_eq!(infos[0].tag, Tag::End);
    }

    /// The published shapes are in the chunk's block entity info and in its updates.
    #[test]
    fn published_shapes_go_out_with_the_chunk_and_its_updates() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            ["test:machine".into()],
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        let encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        let mut chunk = Chunk::empty(0, 0);
        let pos = (1, MIN_Y + 2, 3);
        chunk.set(pos.0, pos.1, pos.2, 1);
        let mut machine = ModBlockEntity::new("test:machine".into(), Default::default());
        machine.set_shapes(Some(Arc::new(
            crate::containers::PublishedShapes::new(mod_api::BlockEntityShapes {
                outline: vec![],
                collision: vec![[0.0, 0.0, 0.0, 1.0, 0.5, 1.0]],
            })
            .unwrap(),
        )));
        let entities = FxHashMap::from_iter([(pos, BlockEntity::Mod(Box::new(machine)))]);
        let sent = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &entities)
            .chunk
            .block_entities;
        let update = encoder.update_tag(pos, 1, &entities[&pos]).unwrap();
        assert_eq!(sent[0].tag, update);
        // A client's copy made from it has the shapes before anything ticks.
        let (Tag::Compound(tag), BlockEntity::Mod(sent_from)) = (&update, &entities[&pos]) else {
            panic!("not a compound");
        };
        let mut copy = ModBlockEntity::new("test:machine".into(), Default::default());
        copy.merge_update_tag(tag);
        assert_eq!(copy.shapes(), sent_from.shapes());
        assert!(copy.shapes().is_some());
    }

    /// A clear and a later publish before the change goes out: clients get the shape the
    /// block entity holds now, whatever mod fields are queued beside it.
    #[test]
    fn a_clear_never_overrides_a_later_publish_in_the_tag_a_change_sends() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            ["test:machine".into()],
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        let encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        let pos = (1, MIN_Y + 2, 3);
        let shapes = |top: f64| {
            Arc::new(
                crate::containers::PublishedShapes::new(mod_api::BlockEntityShapes {
                    outline: vec![],
                    collision: vec![[0.0, 0.0, 0.0, 1.0, top, 1.0]],
                })
                .unwrap(),
            )
        };
        let mut machine = ModBlockEntity::new("test:machine".into(), Default::default());
        machine.set_shapes(Some(shapes(0.5)));
        let effect = (JavaString::from("effect"), Tag::Int(23));
        machine.set_client_update_fields(Compound::from([effect.clone()]));
        // Cleared: the tag says so, beside the mod's queued field.
        machine.set_shapes(None);
        let mut entity = BlockEntity::Mod(Box::new(machine));
        let key = JavaString::from(crate::containers::SHAPES_KEY);
        let empty = Tag::Compound(Compound::new());
        assert_eq!(
            encoder.update_tag(pos, 1, &entity),
            Some(Tag::Compound(Compound::from([(
                key.clone(),
                empty.clone()
            )])))
        );
        let Some(Tag::Compound(tag)) = encoder.change_tag(pos, 1, &entity) else {
            panic!("no tag");
        };
        assert_eq!(tag.get(&key), Some(&empty));
        assert_eq!(tag.get(&effect.0), Some(&effect.1));
        // Published again before the flush: the tag carries that shape, and a client that
        // had the old one ends with the new one.
        let BlockEntity::Mod(machine) = &mut entity else {
            unreachable!()
        };
        machine.set_shapes(Some(shapes(0.25)));
        let Some(Tag::Compound(tag)) = encoder.change_tag(pos, 1, &entity) else {
            panic!("no tag");
        };
        let BlockEntity::Mod(machine) = &entity else {
            unreachable!()
        };
        assert_eq!(tag.get(&key), Some(&machine.shapes().unwrap().to_tag()));
        let mut client = ModBlockEntity::new("test:machine".into(), Default::default());
        client.set_shapes(Some(shapes(0.5)));
        client.merge_update_tag(&tag);
        assert_eq!(client.shapes(), machine.shapes());
    }

    /// A chunk leaves queued one-shot fields alone; a change's tag takes them, once.
    #[test]
    fn only_a_changes_tag_takes_queued_client_update_fields() {
        use crate::block_entity_types::BlockEntityTypes;
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type":{"entries":{"test:machine":{"protocol_id":49}}}}"#,
        )
        .unwrap();
        let types = BlockEntityTypes::new(
            [("test:machine".into(), "test:machine".into())].into(),
            builtin
                .get("minecraft:block_entity_type")
                .unwrap()
                .names
                .clone(),
            ["test:machine".into()],
        );
        let states = ["minecraft:air", "test:machine"].map(|n| (Arc::<str>::from(n), false, None));
        let mut encoder =
            ChunkEncoder::with_types(states, &builtin, &[], &[], Some(&types), Default::default());
        encoder.mod_update_tag =
            Some(|_, entity| (!entity.nbt.is_empty()).then(|| entity.nbt.clone()));
        let mut chunk = Chunk::empty(0, 0);
        let pos = (1, MIN_Y + 2, 3);
        chunk.set(pos.0, pos.1, pos.2, 1);
        let progress = (JavaString::from("progress"), Tag::Int(7));
        let effect = (JavaString::from("effect"), Tag::Int(23));
        let machine = ModBlockEntity::new(
            "test:machine".into(),
            crate::containers::ModBlockEntityFields {
                nbt: Compound::from([progress.clone()]),
                ..Default::default()
            },
        );
        machine.set_client_update_fields(Compound::from([effect.clone()]));
        let entities = FxHashMap::from_iter([(pos, BlockEntity::Mod(Box::new(machine)))]);
        let plain = Tag::Compound(Compound::from([progress.clone()]));
        for _ in 0..2 {
            let sent = encoder
                .encode(LevelShape::OVERWORLD, &chunk, &entities)
                .chunk
                .block_entities;
            assert_eq!(sent[0].tag, plain);
        }
        assert_eq!(
            encoder.update_tag(pos, 0, &entities[&pos]),
            Some(plain.clone())
        );
        assert_eq!(
            encoder.change_tag(pos, 0, &entities[&pos]),
            Some(Tag::Compound(Compound::from([progress, effect.clone()])))
        );
        let BlockEntity::Mod(queued) = &entities[&pos] else {
            unreachable!()
        };
        // This fits on wire but exceeds the default NBT heap quota. The one-shot
        // merge must not discard it: the update packet uses the trusted codec.
        let large = Tag::List(vec![Tag::Byte(0); sunrise_protocol::buf::NBT_MAX_TAGS + 1]);
        let key = JavaString::from("effect");
        queued.set_client_update_fields(Compound::from([(key.clone(), large.clone())]));
        let merged = encoder.change_tag(pos, 0, &entities[&pos]).unwrap();
        assert_eq!(merged.get("effect"), Some(&large));
        assert!(!queued.has_client_update_fields());

        // A named End still cannot be serialized; that field is consumed without replacing
        // the plain tag.
        queued.set_client_update_fields(Compound::from([(key, Tag::End)]));
        assert_eq!(encoder.change_tag(pos, 0, &entities[&pos]), Some(plain));
        assert!(!queued.has_client_update_fields());
        // A block entity whose mod sends no tag still sends its fields, alone.
        let silent = ModBlockEntity::new("test:machine".into(), Default::default());
        silent.set_client_update_fields(Compound::from([effect.clone()]));
        let silent = BlockEntity::Mod(Box::new(silent));
        assert_eq!(
            encoder.change_tag(pos, 0, &silent),
            Some(Tag::Compound(Compound::from([effect])))
        );
        assert_eq!(encoder.change_tag(pos, 0, &silent), None);
    }

    /// A mod's sign is of vanilla's block entity type, as its block is on
    /// `BlockEntityType.SIGN`'s list, and goes out with its text. Another mod
    /// block's type stays its own, and a sign block entity on it stays out.
    #[test]
    fn a_mods_sign_goes_out_with_vanillas_type_and_its_text() {
        use crate::blocks::SignForm;

        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7},
                "minecraft:hanging_sign": {"protocol_id": 8},
                "test:notice": {"protocol_id": 49},
                "test:lantern": {"protocol_id": 50},
                "test:casing": {"protocol_id": 51}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "test:notice",
            "test:lantern",
            "test:casing",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let states = states.map(|(name, fluid)| {
            let form = match &*name {
                "test:notice" => Some(SignForm {
                    hanging: false,
                    wall: false,
                }),
                "test:lantern" => Some(SignForm {
                    hanging: true,
                    wall: true,
                }),
                _ => None,
            };
            (name, fluid, form)
        });
        let encoder = ChunkEncoder::with_signs(states, &builtin, &[], &[], Default::default());
        let (notice, lantern, casing) = ((1, MIN_Y + 2, 3), (5, MIN_Y + 2, 5), (9, MIN_Y + 2, 9));
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(notice.0, notice.1, notice.2, 1);
        chunk.set(lantern.0, lantern.1, lantern.2, 2);
        chunk.set(casing.0, casing.1, casing.2, 3);
        let mut sign = sunrise_level::signs_data::SignData::default();
        sign.front.lines[0] = "Hello".into();
        let hanging = sunrise_level::signs_data::SignData {
            hanging: true,
            ..Default::default()
        };
        let block_entities = FxHashMap::from_iter([
            (notice, BlockEntity::Sign(sign.clone())),
            (lantern, BlockEntity::Sign(hanging.clone())),
            (casing, BlockEntity::Sign(sign.clone())),
        ]);
        let infos = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &block_entities)
            .chunk
            .block_entities;
        let sent = |kind: i32| infos.iter().find(|i| i.kind == kind).map(|i| &i.tag);
        assert_eq!(sent(7), Some(&Tag::compound(sign.encode())));
        assert_eq!(sent(8), Some(&Tag::compound(hanging.encode())));
        assert_eq!(infos.len(), 2, "the casing is no sign: {infos:?}");
        // The same encoder supplies the type and fresh tag for incremental
        // BlockEntityData packets, even after the chunk's section was cached.
        sign.back.lines[0] = "Back".into();
        sign.front.color = 9;
        sign.back.glowing = true;
        sign.waxed = true;
        let entity = BlockEntity::Sign(sign);
        assert_eq!(encoder.entity_type(1), Some(7));
        assert_eq!(encoder.entity_type(2), Some(8));
        let tag = encoder.update_tag(notice, 1, &entity).unwrap();
        let mut nbt = match tag {
            Tag::Compound(fields) => fields,
            _ => panic!("sign update is not a compound"),
        };
        nbt.insert("id".into(), Tag::String("minecraft:sign".into()));
        for (axis, value) in ["x", "y", "z"]
            .into_iter()
            .zip([notice.0, notice.1, notice.2])
        {
            nbt.insert(axis.into(), Tag::Int(value));
        }
        let (_, loaded) = crate::save::decode_block_entity(&Tag::Compound(nbt)).unwrap();
        assert!(
            matches!((&loaded, &entity), (BlockEntity::Sign(a), BlockEntity::Sign(b)) if a == b)
        );
        let changed = FxHashMap::from_iter([(notice, entity)]);
        for encoder in [encoder.detached(), encoder] {
            let sent = encoder
                .encode(LevelShape::OVERWORLD, &chunk, &changed)
                .chunk
                .block_entities;
            assert_eq!(
                sent.iter().find(|i| i.kind == 7).unwrap().tag,
                encoder.update_tag(notice, 1, &changed[&notice]).unwrap()
            );
        }
    }

    fn encoder() -> ChunkEncoder {
        let states = ["minecraft:air", "minecraft:stone", "minecraft:water"]
            .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
        ChunkEncoder::new(states, &Builtin::default(), &[], &[], Default::default())
    }

    /// The bytes on the wire for a section, encoded afresh.
    fn fresh(encoder: &ChunkEncoder, section: &Section) -> Vec<u8> {
        let mut w = ::sunrise_core::vanilla_bytes::Writer::new();
        encoder.coder.section(section).0.write(&mut w);
        w.data
    }

    #[test]
    fn uniform_and_mixed_biomes_keep_the_network_palette() {
        let names = ["minecraft:plains".to_owned(), "minecraft:desert".to_owned()];
        let encoder = ChunkEncoder::new(
            [(Arc::<str>::from("minecraft:air"), false)],
            &Builtin::default(),
            &names,
            &[names[1].clone(), names[0].clone()],
            Default::default(),
        );
        let mut section = Section::default();
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
        section.biomes.set(13, 1);
        let mut expected = [1; BIOMES];
        expected[13] = 0;
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted::from_values(&expected, Strategy::Biomes, 1)
        );
        section.biomes.set(13, 0);
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
        // An index past the table (a placeholder for a saved biome the world lacks) is sent as
        // plains, network id 1 here, not as whichever biome sorts first.
        section.biomes =
            sunrise_core::paletted::PalettedContainer::new(section.biomes.strategy(), 99);
        assert_eq!(
            encoder.coder.biomes(&section),
            Paletted {
                bits: 0,
                palette: vec![1],
                data: Vec::new()
            }
        );
    }

    #[test]
    fn a_batch_encodes_each_shared_section_once() {
        let encoder = encoder();
        let air = Arc::new(Section::default());
        let mut stone = Section::default();
        stone.blocks = sunrise_core::paletted::PalettedContainer::new(stone.blocks.strategy(), 1);
        let stone = Arc::new(stone);
        let mut edited = Chunk::empty(9, 9);
        edited.set(3, MIN_Y + 40, 5, 2);
        let mixed = edited.sections[2].clone();
        let (mut a, mut b) = (Chunk::empty(0, 0), Chunk::empty(1, 0));
        for (i, s) in a.sections.iter_mut().enumerate() {
            *s = if i % 2 == 0 {
                air.clone()
            } else {
                stone.clone()
            };
        }
        for (i, s) in b.sections.iter_mut().enumerate() {
            *s = if i % 3 == 0 {
                stone.clone()
            } else {
                air.clone()
            };
        }
        a.sections[7] = mixed.clone();
        b.sections[5] = mixed.clone();
        let layout = Layout::of(LevelShape::OVERWORLD);
        let job = encoder.job(&layout, &[&a, &b]).unwrap();
        assert_eq!(job.sections.len(), 3);
        job.run();
        encoder.keep(&job);
        for s in [&air, &stone, &mixed] {
            let kept = encoder
                .cached(s, |e| e.wire.clone())
                .expect("kept by the job");
            assert_eq!(&*kept.0, fresh(&encoder, s));
        }
        for c in [&a, &b] {
            let expected: Vec<u8> = c.sections.iter().flat_map(|s| fresh(&encoder, s)).collect();
            assert_eq!(
                encoder
                    .encode(LevelShape::OVERWORLD, c, &FxHashMap::default())
                    .chunk
                    .buffer,
                expected
            );
        }
    }

    #[test]
    fn uniform_and_mixed_sections_report_the_same_occupancy() {
        let encoder = encoder();
        let layout = Layout::of(LevelShape::OVERWORLD);
        let mut chunk = Chunk::empty(0, 0);
        for (i, state) in [(1, 1), (4, 2), (10, 99)] {
            let section = Arc::make_mut(&mut chunk.sections[i]);
            section.blocks =
                sunrise_core::paletted::PalettedContainer::new(section.blocks.strategy(), state);
        }
        chunk.set(1, MIN_Y + 7 * 16, 1, 1);
        assert_eq!(
            encoder.occupied(&layout, &chunk),
            SectionMask::from_iter([1, 4, 7])
        );
        chunk.set(1, MIN_Y + 7 * 16, 1, 0);
        assert_eq!(
            encoder.occupied(&layout, &chunk),
            SectionMask::from_iter([1, 4])
        );
    }

    #[test]
    fn cached_sections_follow_edits() {
        let encoder = encoder();
        let layout = Layout::of(LevelShape::OVERWORLD);
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(1, MIN_Y + 2, 3, 1);
        let before = encoder.encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default());
        assert_eq!(encoder.occupied(&layout, &chunk), SectionMask::single(0));
        assert_eq!(
            &*encoder.section_wire(&chunk.sections[0]).0,
            fresh(&encoder, &chunk.sections[0])
        );
        // An edit moves the section: the cache sees a new one.
        chunk.set(4, MIN_Y + 20, 4, 2);
        chunk.set(1, MIN_Y + 2, 3, 0);
        assert_eq!(encoder.occupied(&layout, &chunk), SectionMask::single(1));
        let after = encoder.encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default());
        assert_ne!(before.chunk.buffer, after.chunk.buffer);
        let mut expected = Vec::new();
        for s in &chunk.sections {
            expected.extend(fresh(&encoder, s));
        }
        assert_eq!(after.chunk.buffer, expected);
    }

    #[test]
    fn light_layers_pack_two_blocks_per_byte() {
        let mut chunk = Chunk::empty(0, 0);
        let mut light = Box::new([0u8; 4096]);
        for (i, v) in light.iter_mut().enumerate() {
            *v = (i * 37 % 251) as u8;
        }
        Arc::make_mut(&mut chunk.sections[3]).light = Light::Full(light.clone());
        let data = light_data(&chunk.sections, SectionMask::ALL);
        // Layer 4 holds section 3. Below the world (layer 0) there is no sky
        // light, so the sky layers listed start at layer 1; section 3 has the
        // only block light.
        let (sky, block) = (&data.sky[3], &data.block[0]);
        for j in 0..4096 {
            let (s, b) = if j & 1 == 0 {
                (sky[j >> 1] & 15, block[j >> 1] & 15)
            } else {
                (sky[j >> 1] >> 4, block[j >> 1] >> 4)
            };
            assert_eq!((s, b), (light[j] >> 4, light[j] & 15), "block {j}");
        }
    }

    #[test]
    fn cached_light_follows_edits() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        let mut light = Box::new([0x5Au8; 4096]);
        Arc::make_mut(&mut chunk.sections[2]).light = Light::Full(light.clone());
        let first = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default())
            .light;
        assert_eq!(first, light_data(&chunk.sections, SectionMask::ALL));
        // Relighting moves the section, so the cached layers aren't reused.
        light[7] = 0xF3;
        Arc::make_mut(&mut chunk.sections[2]).light = Light::Full(light);
        let second = encoder
            .encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default())
            .light;
        assert_ne!(first, second);
        assert_eq!(second, light_data(&chunk.sections, SectionMask::ALL));
        // Sent again unchanged (a player coming back in range), the same light.
        assert_eq!(
            encoder
                .encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default())
                .light,
            second
        );
    }

    /// A light update carries the layers of the sections that changed, and
    /// only those.
    #[test]
    fn light_updates_carry_the_changed_sections() {
        let encoder = encoder();
        let mut chunk = Chunk::empty(0, 0);
        // Sky light 5 and block light 10 in section 2, others in section 5.
        Arc::make_mut(&mut chunk.sections[2]).light = Light::Full(Box::new([0x5A; 4096]));
        Arc::make_mut(&mut chunk.sections[5]).light = Light::Full(Box::new([0x21; 4096]));
        let mut changed = SectionMask::EMPTY;
        changed.insert(3);
        let bytes = encoder.light_update(LevelShape::OVERWORLD, &chunk, changed);
        let mut r = sunrise_protocol::buf::Reader::new(&bytes);
        let id = r.varint().unwrap();
        let Ok(play::Clientbound::LightUpdate(update)) = play::Clientbound::decode(id, r.rest())
        else {
            panic!("not a light update");
        };
        let light = update.light;
        // Light section 3 holds section 2, the only one sent.
        let bit = sunrise_protocol::buf::bit;
        let sent = |mask: &[u8]| {
            (0..SECTIONS + 2)
                .filter(|&b| bit(mask, b))
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(&light.sky_mask), [3]);
        assert_eq!(sent(&light.block_mask), [3]);
        assert_eq!(light.sky, [vec![0x55; 2048]]);
        assert_eq!(light.block, [vec![0xAA; 2048]]);
    }

    /// A neighbour still a proto chunk counts for the light layers as it
    /// will once loaded (#4294: vanilla counts a neighbour at
    /// INITIALIZE_LIGHT).
    #[test]
    fn a_proto_neighbour_counts_for_the_light_layers() {
        let encoder = encoder();
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        for x in -1..=1 {
            for z in -1..=1 {
                let mut chunk = Chunk::empty(x, z);
                chunk.set(0, MIN_Y, 0, 1);
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        // The neighbour east has a block ten sections up.
        let mut tall = Chunk::empty(1, 0);
        tall.set(0, MIN_Y, 0, 1);
        tall.set(0, MIN_Y + 16 * 10, 0, 1);
        world.chunks.insert((1, 0), Arc::new(tall));
        let centre = world.chunks[&(0, 0)].clone();
        let loaded = encoder
            .body_in(LevelShape::OVERWORLD, &centre, &world)
            .unwrap();
        world.chunks.remove(&(1, 0));
        assert_ne!(
            encoder
                .body_in(LevelShape::OVERWORLD, &centre, &world)
                .unwrap(),
            loaded
        );
        let mut sections = SectionMask::EMPTY;
        sections.insert(0);
        sections.insert(10);
        let proto = |x, z| ((x, z) == (1, 0)).then_some(sections);
        assert_eq!(
            encoder
                .body_with(LevelShape::OVERWORLD, &centre, &world, &proto)
                .unwrap(),
            loaded
        );
    }

    #[test]
    fn light_masks_cover_the_world_plus_borders() {
        let chunk = Chunk::empty(0, 0);
        // A column with nothing around it has no light layers at all.
        assert!(
            light_data(&chunk.sections, SectionMask::EMPTY)
                .sky
                .is_empty()
        );
        let data = light_data(&chunk.sections, SectionMask::ALL);
        // Default sections are full sky light and no block light.
        assert_eq!(data.sky.len(), SECTIONS);
        assert_eq!(data.block.len(), 0);
        assert_eq!(data.sky[0][0], 0xFF);
        assert!(sunrise_protocol::buf::bit(&data.empty_block_mask, 5));

        use sunrise_protocol::buf::bit;
        for mask in [
            &data.sky_mask,
            &data.block_mask,
            &data.empty_sky_mask,
            &data.empty_block_mask,
        ] {
            assert!(!bit(mask, 0));
            assert!(!bit(mask, SECTIONS + 1));
        }

        let mut chunk = chunk;
        let mut layers = vec![(None, None); SECTIONS + 2];
        layers[0].1 = Some(vec![0x33; 2048]);
        layers[SECTIONS + 1].0 = Some(vec![0; 2048]);
        crate::light::light_from_layers(&mut chunk, &layers, true);
        let data = encoder()
            .encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default())
            .light;
        assert!(bit(&data.block_mask, 0));
        assert_eq!(data.block[0][0], 0x33);
        assert!(!bit(&data.sky_mask, 0) && !bit(&data.empty_sky_mask, 0));
        assert!(bit(&data.empty_sky_mask, SECTIONS + 1));
        assert!(!bit(&data.block_mask, SECTIONS + 1) && !bit(&data.empty_block_mask, SECTIONS + 1));
    }

    #[test]
    fn a_saved_column_resends_its_published_layers() {
        use sunrise_protocol::buf::{Reader, bit};
        use sunrise_world::registry::BlockStateId;
        let mut chunk = Chunk::empty(0, 0);
        // A saved zero array is data, not an empty layer. No other layers in NBT.
        let mut saved = vec![(None, None); SECTIONS + 2];
        saved[1].1 = Some([0; 2048]);
        crate::light::light_from_saved_layers(&mut chunk, &saved, true);
        let mut world = crate::world::World::new(BlockStateId(0), 0);
        let mut neighbour = Chunk::empty(1, 0);
        neighbour.add_light_support(0);
        world.install_light_column(neighbour);
        world.install_light_column(chunk);
        let chunk = &world.chunks[&(0, 0)];
        let encoder = encoder();
        let bytes = encoder
            .body_with(LevelShape::OVERWORLD, chunk, &world, &|_, _| {
                Some(SectionMask::ALL)
            })
            .unwrap();
        let read_light = |bytes: &[u8]| {
            let mut reader = Reader::new(bytes);
            let id = reader.varint().unwrap();
            let Ok(play::Clientbound::LevelChunkWithLight(packet)) =
                play::Clientbound::decode(id, reader.rest())
            else {
                panic!("not a chunk packet");
            };
            packet.light
        };
        let initial = read_light(&bytes);
        assert_eq!(
            encoder
                .body_in(LevelShape::OVERWORLD, chunk, &world)
                .unwrap(),
            bytes
        );
        let mask = |mask: &[u8]| {
            (0..SECTIONS + 2)
                .filter(|&b| bit(mask, b))
                .collect::<Vec<_>>()
        };
        assert!(mask(&initial.sky_mask).is_empty());
        assert_eq!(mask(&initial.empty_sky_mask), [0, 1, 2]);
        assert_eq!(mask(&initial.block_mask), [1]);
        assert_eq!(mask(&initial.empty_block_mask), [0, 2]);
        assert_eq!(initial.block, [vec![0; 2048]]);
        let mut client = Chunk::empty(0, 0);
        crate::light::light_from_layers(&mut client, &initial.layers(SECTIONS + 2), true);
        for y in MIN_Y - 16..=MIN_Y + (SECTIONS as i32 + 1) * 16 {
            assert_eq!(client.light(0, y, 0), world.light(0, y, 0), "y={y}");
        }

        // The dummy sky listener emits no sky masks or bytes, but block layers are unchanged.
        let no_sky = LevelShape {
            sky_light: false,
            ..LevelShape::OVERWORLD
        };
        let light = encoder.encode(no_sky, chunk, &FxHashMap::default()).light;
        assert!(
            light.sky_mask.is_empty() && light.empty_sky_mask.is_empty() && light.sky.is_empty()
        );
        assert_eq!(light.block_mask, initial.block_mask);
        assert_eq!(light.empty_block_mask, initial.empty_block_mask);
        assert_eq!(light.block, initial.block);

        let neighbour = world.unload_chunk((1, 0)).unwrap();
        let unsupported = read_light(
            &encoder
                .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
                .unwrap(),
        );
        assert!(unsupported.sky_mask.is_empty() && unsupported.empty_sky_mask.is_empty());
        assert!(unsupported.block_mask.is_empty() && unsupported.empty_block_mask.is_empty());
        world.install_light_column((*neighbour).clone());
        let restored = read_light(
            &encoder
                .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
                .unwrap(),
        );
        assert_eq!(mask(&restored.sky_mask), [0, 1, 2]);
        assert_eq!(
            restored.sky,
            [vec![0xFF; 2048], vec![0xFF; 2048], vec![0xFF; 2048]]
        );
        assert!(restored.empty_sky_mask.is_empty() && restored.block_mask.is_empty());
        assert_eq!(mask(&restored.empty_block_mask), [0, 1, 2]);
        assert_eq!(world.light(0, MIN_Y - 1, 0), 0xF0);
    }

    #[test]
    fn a_saved_column_resend_drops_layers_after_the_last_supporting_neighbour_unloads() {
        use sunrise_protocol::buf::{Reader, bit};
        use sunrise_world::registry::BlockStateId;

        let mut world = crate::world::World::new(BlockStateId(0), 0);
        for (x, z, s) in [(1, 0, 0), (0, 1, 0), (-1, 0, 4)] {
            let mut neighbour = Chunk::empty(x, z);
            neighbour.add_light_support(s);
            world.install_light_column(neighbour);
        }
        let mut chunk = Chunk::empty(0, 0);
        let mut layers = vec![(None, None); SECTIONS + 2];
        layers[1].1 = Some([0x22; 2048]);
        let mut upper = [0x33; 2048];
        upper[..128].fill(0x77);
        layers[4].0 = Some(upper);
        crate::light::light_from_saved_layers(&mut chunk, &layers, true);
        world.install_light_column(chunk);
        let encoder = encoder();
        let first = encoder
            .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
            .unwrap();
        assert_eq!(world.light(0, MIN_Y, 0), 2);
        world.unload_chunk((1, 0)).unwrap();
        assert_eq!(
            encoder
                .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
                .unwrap(),
            first
        );

        world.unload_chunk((0, 1)).unwrap();
        assert_eq!(world.light(0, MIN_Y - 1, 0), 0x70);
        assert_eq!(world.light(0, MIN_Y, 0), 0x70);
        assert_eq!(world.light(0, MIN_Y + 16, 0), 0x70);
        let resend = encoder
            .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
            .unwrap();
        let mut reader = Reader::new(&resend);
        let id = reader.varint().unwrap();
        let Ok(play::Clientbound::LevelChunkWithLight(packet)) =
            play::Clientbound::decode(id, reader.rest())
        else {
            panic!("not a chunk packet");
        };
        for mask in [
            &packet.light.sky_mask,
            &packet.light.block_mask,
            &packet.light.empty_sky_mask,
            &packet.light.empty_block_mask,
        ] {
            assert!((0..=2).all(|b| !bit(mask, b)));
        }
        assert!(bit(&packet.light.sky_mask, 4));
        assert_eq!(packet.light.sky[0], upper);
        let mut client = Chunk::empty(0, 0);
        crate::light::light_from_layers(&mut client, &packet.light.layers(SECTIONS + 2), true);
        assert_eq!(client.light(0, MIN_Y - 1, 0), world.light(0, MIN_Y - 1, 0));
    }

    #[test]
    fn the_body_is_the_packet_encoded() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:chest": {"protocol_id": 1},
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:chest",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), false));
        let encoder = ChunkEncoder::new(states, &builtin, &[], &[], Default::default());
        let mut chunk = Chunk::empty(-7, 12);
        // Every kind of light section: uniform dark, uniform lit, sky and
        // block light varying, none at all.
        let mut light = Box::new([0u8; 4096]);
        for (i, v) in light.iter_mut().enumerate() {
            *v = (i * 53 % 256) as u8;
        }
        Arc::make_mut(&mut chunk.sections[4]).light = Light::Full(light);
        Arc::make_mut(&mut chunk.sections[5]).light = Light::Uniform(0x07);
        Arc::make_mut(&mut chunk.sections[6]).light = Light::Uniform(0);
        Arc::make_mut(&mut chunk.sections[7]).light = Light::Full(Box::new([0x30; 4096]));
        for (x, y, z, state) in [
            (3, 70, 9, 1),
            (5, 70, 5, 2),
            (0, -60, 15, 2),
            (15, 300, 0, 1),
            (8, 64, 1, 3),
        ] {
            chunk.set(x, y, z, state);
        }
        // A sign's update tag goes with the column.
        let mut entities = FxHashMap::default();
        entities.insert(
            (-7 * 16 + 8, 64, 12 * 16 + 1),
            BlockEntity::Sign(sunrise_level::signs_data::SignData::default()),
        );
        let overworld = Layout::of(LevelShape::OVERWORLD);
        let nether = Layout::of(LevelShape::NETHER);
        let packet = |encoder: &ChunkEncoder, layout: &Layout, around: SectionMask| {
            let mut packet = encoder.encode_blocks(layout, &chunk, &entities);
            packet.light = encoder.light_data(layout, &chunk, around);
            sunrise_protocol::packets::play::Clientbound::LevelChunkWithLight(packet).encode()
        };
        let sent = encoder
            .encode_blocks(&overworld, &chunk, &entities)
            .chunk
            .block_entities;
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().any(|e| e.tag != Tag::End));
        for around in [
            SectionMask::EMPTY,
            SectionMask::single(0),
            SectionMask::from_iter([5, 7]),
            SectionMask::single(23),
            SectionMask::ALL,
        ] {
            assert_eq!(
                encoder.body(&overworld, &chunk, &entities, around).unwrap(),
                packet(&encoder, &overworld, around),
                "around {around:?}"
            );
        }
        assert_eq!(
            encoder
                .body(&nether, &chunk, &entities, SectionMask::ALL)
                .unwrap(),
            packet(&encoder, &nether, SectionMask::ALL)
        );
    }

    /// Columns whose sections and heightmaps the warm-up threads made give
    /// the bytes each gives on its own, also with a column twice and its
    /// neighbours' sections deciding the light layers.
    #[test]
    fn stored_palette_ids_pack_as_the_values_do() {
        // Lists with values held twice and ids no entry uses, as `set` can
        // leave them, at every list width blocks use.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for len in [2usize, 3, 15, 16, 17, 40, 200, 256] {
            let list: Vec<u32> = (0..len).map(|_| next(30_000) as u32).collect();
            let mut list = list;
            list[len - 1] = list[0];
            let used = (len - 1).max(1) as u64;
            let raw: Vec<u16> = (0..BLOCKS).map(|_| next(used) as u16).collect();
            let values: Vec<i32> = raw.iter().map(|&r| list[usize::from(r)] as i32).collect();
            let mut ids = vec![0u32; BLOCKS];
            let (palette, uses) = network_palette(&list, &raw, &mut ids);
            assert_eq!(
                Paletted::from_palette(palette, &ids, Strategy::Blocks, 15),
                Paletted::from_values(&values, Strategy::Blocks, 15),
                "{len} stored ids"
            );
            assert_eq!(
                uses.iter().map(|&n| i32::from(n)).sum::<i32>(),
                BLOCKS as i32
            );
        }
    }

    #[test]
    fn warmed_columns_give_the_same_bodies() {
        let builtin = Builtin::parse(
            r#"{"minecraft:block_entity_type": {"entries": {
                "minecraft:sign": {"protocol_id": 7}}}}"#,
        )
        .unwrap();
        let states = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:water",
            "minecraft:oak_sign",
        ]
        .map(|n| (Arc::<str>::from(n), n.ends_with("water")));
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        for x in -2..2 {
            for z in -2..2 {
                let mut chunk = Chunk::empty(x, z);
                let n = (x * 7 + z * 13).rem_euclid(17);
                for i in 0..40 + n * 30 {
                    let (bx, bz) = ((i * 5 + n) % 16, (i * 11) % 16);
                    chunk.set(bx, MIN_Y + (i * 37 + n * 50) % 384, bz, 1 + (i % 3) as u32);
                }
                let mut light = Box::new([0u8; 4096]);
                for (i, v) in light.iter_mut().enumerate() {
                    *v = (i * 31 + n as usize) as u8;
                }
                Arc::make_mut(&mut chunk.sections[(n % 24) as usize]).light = Light::Full(light);
                world.block_entities.insert(
                    (x * 16 + 2, 70, z * 16 + 3),
                    BlockEntity::Sign(sunrise_level::signs_data::SignData::default()),
                );
                chunk.set(2, 70, 3, 3);
                world.chunks.insert((x, z), Arc::new(chunk));
            }
        }
        let mut keys: Vec<(i32, i32)> =
            (-2..2).flat_map(|x| (-2..2).map(move |z| (x, z))).collect();
        keys.push(keys[5]);
        let chunks: Vec<&Chunk> = keys
            .iter()
            .map(|k| &**world.chunks.get(k).unwrap())
            .collect();
        // (air, fluid, blocks motion, blocks motion and is not leaves) per state.
        let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
            crate::assets::Properties::for_tests(&[
                (true, false, false, false),
                (false, false, true, true),
                (false, true, true, true),
                (false, false, false, false),
            ]),
        ));
        let mut alone = ChunkEncoder::new(states.clone(), &builtin, &[], &[], Default::default());
        alone.tables = Some(tables.clone());
        let expected: Vec<Vec<u8>> = chunks
            .iter()
            .map(|c| alone.body_in(LevelShape::OVERWORLD, c, &world).unwrap())
            .collect();
        let mut warmed = ChunkEncoder::new(states.clone(), &builtin, &[], &[], Default::default());
        warmed.tables = Some(tables);
        let bodies = |encoder: &ChunkEncoder| -> Vec<Vec<u8>> {
            chunks
                .iter()
                .map(|c| encoder.body_in(LevelShape::OVERWORLD, c, &world).unwrap())
                .collect()
        };
        assert!(chunks.len() * SECTIONS >= WARM_MIN);
        warmed.warm(LevelShape::OVERWORLD, &chunks);
        assert_eq!(bodies(&warmed), expected);
        // Run on this thread alone, the job makes every column's heightmaps
        // (once for the column there twice) and sections.
        let mut cold = ChunkEncoder::new(states, &builtin, &[], &[], Default::default());
        cold.tables = alone.tables.clone();
        let layout = Layout::of(LevelShape::OVERWORLD);
        let job = cold.job(&layout, &chunks).unwrap();
        assert_eq!((job.columns.len(), job.sections.len()), (16, 16 * SECTIONS));
        job.run();
        cold.keep(&job);
        assert_eq!(cold.heights.lock().unwrap().len(), 16);
        assert_eq!(bodies(&cold), expected);
        // Again, from the cache, with nothing left to warm.
        warmed.warm(LevelShape::OVERWORLD, &chunks);
        assert_eq!(bodies(&warmed), expected);
        warmed.warm(LevelShape::OVERWORLD, &[]);
    }

    #[test]
    fn a_nether_column_sends_its_sixteen_sections_without_sky_light() {
        let chunk = Chunk::empty(0, 0);
        let encoder = ChunkEncoder::new(
            [("minecraft:air".into(), false)],
            &Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        let overworld = encoder.encode(LevelShape::OVERWORLD, &chunk, &FxHashMap::default());
        let nether = encoder.encode(LevelShape::NETHER, &chunk, &FxHashMap::default());
        // An all-air section is the same bytes wherever it is.
        let per_section = overworld.chunk.buffer.len() / SECTIONS;
        assert_eq!(nether.chunk.buffer.len(), per_section * 16);
        assert!(nether.light.sky.is_empty() && nether.light.sky_mask.is_empty());
        // Block light layers: one below and one above the sixteen sections.
        assert!(sunrise_protocol::buf::bit(
            &nether.light.empty_block_mask,
            17
        ));
        assert!(!sunrise_protocol::buf::bit(
            &nether.light.empty_block_mask,
            18
        ));
    }

    #[test]
    fn a_tall_column_sends_its_whole_height() {
        let shape = LevelShape::new(-64, 2096, 2096, true, false).unwrap();
        let mut chunk = Chunk::with_layout(0, 0, shape.column());
        chunk.set(3, 2000, 4, 1);
        let encoder = encoder();
        let vanilla = encoder.encode(
            LevelShape::OVERWORLD,
            &Chunk::empty(0, 0),
            &FxHashMap::default(),
        );
        let tall = encoder.encode(shape, &chunk, &FxHashMap::default());
        // 131 sections, one of them holding stone instead of air: longer than
        // 131 air sections. There are no stored pads.
        let per_section = vanilla.chunk.buffer.len() / SECTIONS;
        assert!(tall.chunk.buffer.len() > per_section * 131);
        assert_eq!(tall.light.sky.len(), 131);
        for mask in [
            &tall.light.sky_mask,
            &tall.light.block_mask,
            &tall.light.empty_sky_mask,
            &tall.light.empty_block_mask,
        ] {
            assert!(!sunrise_protocol::buf::bit(mask, 0));
            assert!(!sunrise_protocol::buf::bit(mask, 132));
        }
    }

    #[test]
    fn alternating_shapes_on_the_same_column_match_dedicated_encoders() {
        let tables = Arc::new(crate::save::SaveTables::for_heightmaps(
            crate::assets::Properties::for_tests(&[
                (true, false, false, false),
                (false, false, true, true),
                (false, true, true, true),
            ]),
        ));
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(2, 70, 3, 1);
        chunk.set(2, 120, 3, 1);
        let mut world = crate::world::World::new(sunrise_world::registry::BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(chunk));

        let mut shared = encoder();
        shared.tables = Some(tables.clone());
        let mut solo_ow = encoder();
        solo_ow.tables = Some(tables.clone());
        let mut solo_ne = encoder();
        solo_ne.tables = Some(tables);

        let want_ow = solo_ow
            .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
            .unwrap();
        let want_ne = solo_ne
            .body_in(LevelShape::NETHER, &world.chunks[&(0, 0)], &world)
            .unwrap();
        assert_ne!(want_ow, want_ne);

        for _ in 0..3 {
            assert_eq!(
                shared
                    .body_in(LevelShape::OVERWORLD, &world.chunks[&(0, 0)], &world)
                    .unwrap(),
                want_ow
            );
            assert_eq!(
                shared
                    .body_in(LevelShape::NETHER, &world.chunks[&(0, 0)], &world)
                    .unwrap(),
                want_ne
            );
        }
    }

    #[test]
    fn beacon_gateway_and_heart_update_tags_load_on_the_client() {
        use crate::containers::{Beacon, CreakingHeart, EndGateway};
        // What a client loads from the tag (handleBlockEntityData).
        let load = |id: &str, entity: BlockEntity| {
            let Some(Tag::Compound(mut tag)) = entity_tag(&entity, false, &Default::default())
            else {
                panic!("no update tag for {id}");
            };
            tag.insert("id".into(), Tag::String(id.into()));
            for k in ["x", "y", "z"] {
                tag.insert(k.into(), Tag::Int(0));
            }
            crate::save::decode_block_entity(&Tag::Compound(tag))
                .expect("loads")
                .1
        };
        let beacon = Beacon {
            levels: 4,
            primary: Some("minecraft:speed".into()),
            secondary: Some("minecraft:regeneration".into()),
            ..Default::default()
        };
        let beacon = BlockEntity::Beacon(Box::new(beacon));
        // getUpdateTag (saveCustomOnly) carries Levels; loadAdditional never reads them.
        assert_eq!(
            entity_tag(&beacon, false, &Default::default())
                .unwrap()
                .get("Levels"),
            Some(&Tag::Int(4))
        );
        let BlockEntity::Beacon(b) = load("minecraft:beacon", beacon) else {
            panic!("not a beacon");
        };
        assert_eq!(b.levels, 0);
        assert_eq!(b.primary.as_deref(), Some("minecraft:speed"));
        assert_eq!(b.secondary.as_deref(), Some("minecraft:regeneration"));
        let gateway = EndGateway {
            age: 150,
            exit_portal: Some([8, 100, 0]),
            exact_teleport: false,
        };
        let tag = entity_tag(
            &BlockEntity::EndGateway(gateway.clone()),
            false,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(tag.get("ExactTeleport"), None);
        let BlockEntity::EndGateway(g) = load(
            "minecraft:end_gateway",
            BlockEntity::EndGateway(gateway.clone()),
        ) else {
            panic!("not a gateway");
        };
        assert_eq!(g, gateway);
        let exact = EndGateway {
            exact_teleport: true,
            ..gateway
        };
        let tag = entity_tag(
            &BlockEntity::EndGateway(exact.clone()),
            false,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(tag.get("ExactTeleport"), Some(&Tag::Byte(1)));
        let BlockEntity::EndGateway(g) = load(
            "minecraft:end_gateway",
            BlockEntity::EndGateway(exact.clone()),
        ) else {
            panic!("not a gateway");
        };
        assert_eq!(g, exact);
        let heart = CreakingHeart {
            creaking: Some((Some(7), [1, 2, 3, 4])),
            ..Default::default()
        };
        let BlockEntity::CreakingHeart(h) = load(
            "minecraft:creaking_heart",
            BlockEntity::CreakingHeart(Box::new(heart)),
        ) else {
            panic!("not a creaking heart");
        };
        assert_eq!(h.creaking, Some((None, [1, 2, 3, 4])));
        // Without a protector the tag is empty.
        let lone = entity_tag(
            &BlockEntity::CreakingHeart(Box::default()),
            false,
            &Default::default(),
        );
        assert_eq!(
            lone,
            Some(Tag::Compound(sunrise_core::nbt::Compound::new()))
        );
    }

    #[test]
    fn trial_spawner_update_tag_has_the_countdown_only_when_active() {
        let spawner = |next_mob_spawns_at| {
            BlockEntity::TrialSpawner(Box::new(crate::chunk::block_entity::TrialSpawner {
                next_mob_spawns_at,
                ..Default::default()
            }))
        };
        let countdown = |tag: Option<Tag>| tag.and_then(|t| t.get("next_mob_spawns_at").cloned());
        // getUpdateTag(ACTIVE) writes it whatever its value, 0 included.
        assert_eq!(
            countdown(entity_tag(&spawner(1234), true, &Default::default())),
            Some(Tag::Long(1234))
        );
        assert_eq!(
            countdown(entity_tag(&spawner(0), true, &Default::default())),
            Some(Tag::Long(0))
        );
        // Any other state leaves it out: no spawn data either, so no tag.
        assert_eq!(entity_tag(&spawner(1234), false, &Default::default()), None);
        // The encoder decides from the block state of the spawner.
        let mut encoder = ChunkEncoder::new(
            [
                "minecraft:air",
                "minecraft:trial_spawner",
                "minecraft:trial_spawner",
            ]
            .map(|n| (Arc::<str>::from(n), false)),
            &sunrise_protocol::registry::Builtin::default(),
            &[],
            &[],
            Default::default(),
        );
        encoder.trial_active = vec![2];
        let at = (0, 64, 0);
        assert_eq!(
            countdown(encoder.update_tag(at, 2, &spawner(7))),
            Some(Tag::Long(7))
        );
        assert_eq!(encoder.update_tag(at, 1, &spawner(7)), None);
    }
}
