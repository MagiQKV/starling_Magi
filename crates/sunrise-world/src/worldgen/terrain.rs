//! Noise-stage chunk filling. Material rules, structures and chunk lifecycle are
//! separate stages; this module does not produce a complete generated chunk.
use super::aquifer::{
    AquiferBlockStates, AquiferError, DisabledAquifer, FluidPicker, NoiseBasedAquifer,
};
use crate::{
    chunk::{BlockSection, SectionColumnParts},
    heightmap::{Heightmap, HeightmapChunk, HeightmapError, HeightmapState, HeightmapType},
    registry::{BlockRegistry, BlockStateId},
};
use std::io;
use sunrise_core::{
    density::{DensitySampler, SampleError, SamplerContext, sample_volume_fused},
    noise::DensityVolume,
    position::ChunkPos,
    random::PositionalRandom,
    ticks::ProtoChunkTicks,
};

/// Behavior and resolved tags for every state in the chunk's immutable registry.
pub trait TerrainBlockStates {
    type State: HeightmapState;
    fn heightmap_state(&self, id: BlockStateId) -> Self::State;
}

pub trait TerrainAquifer {
    fn compute_substance(
        &mut self,
        context: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError>;
    fn should_schedule_fluid_update(&self) -> bool;
    /// The y above which every non-positive density is the aquifer's air. The
    /// fill skips those blocks without asking the aquifer; `None` keeps the
    /// per-block call (a picker with no `FluidPicker::level_bound` there).
    fn air_above_y(&self) -> Option<i32> {
        None
    }
    /// The fill decided this block without the aquifer (positive density or air
    /// above its skip height). Both old paths cleared the pending fluid update.
    fn note_skipped(&mut self) {}
}
impl<P: FluidPicker> TerrainAquifer for DisabledAquifer<P> {
    fn compute_substance(
        &mut self,
        _: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        Ok(DisabledAquifer::compute_substance(self, position, density))
    }
    fn should_schedule_fluid_update(&self) -> bool {
        false
    }
}
impl<P: FluidPicker, F: PositionalRandom, B: AquiferBlockStates> TerrainAquifer
    for NoiseBasedAquifer<P, F, B>
{
    fn compute_substance(
        &mut self,
        context: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        NoiseBasedAquifer::compute_substance(self, context, position, density)
    }
    fn should_schedule_fluid_update(&self) -> bool {
        NoiseBasedAquifer::should_schedule_fluid_update(self)
    }
    fn air_above_y(&self) -> Option<i32> {
        NoiseBasedAquifer::air_above_y(self)
    }
    fn note_skipped(&mut self) {
        NoiseBasedAquifer::note_skipped(self);
    }
}

#[derive(Debug)]
pub enum TerrainError {
    Storage(io::Error),
    Heightmap(HeightmapError),
    Sample(SampleError),
    Aquifer(AquiferError),
    MissingAir,
    InvalidState,
    InvalidVolume,
    OutsideBuildHeight,
}
impl std::fmt::Display for TerrainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TerrainError {}
impl From<io::Error> for TerrainError {
    fn from(value: io::Error) -> Self {
        Self::Storage(value)
    }
}
impl From<HeightmapError> for TerrainError {
    fn from(value: HeightmapError) -> Self {
        Self::Heightmap(value)
    }
}
impl From<SampleError> for TerrainError {
    fn from(value: SampleError) -> Self {
        Self::Sample(value)
    }
}
impl From<AquiferError> for TerrainError {
    fn from(value: AquiferError) -> Self {
        Self::Aquifer(value)
    }
}

/// Resident registry-backed sections, optional heightmaps and ordered per-section
/// fluid postprocessing offsets for the noise and surface generation stages.
pub struct TerrainChunk<'r, B: TerrainBlockStates> {
    stage: PreLightChunkStage,
    below_zero_retrogen: Option<crate::retrogen::BelowZeroRetrogen>,
    position: ChunkPos,
    blocks: TerrainBlocks<'r, B>,
    heightmaps: [Option<Heightmap>; 6],
    postprocessing: Vec<Vec<u16>>,
    block_ticks: ProtoChunkTicks,
    fluid_ticks: ProtoChunkTicks,
}
/// The persisted generation statuses before lighting initialization. This models
/// status-dependent storage and upgrade cleanup, not scheduling, lighting or
/// save-dirty notifications.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreLightChunkStage {
    #[default]
    Empty,
    StructureStarts,
    StructureReferences,
    Biomes,
    Terrain,
    Features,
}
impl PreLightChunkStage {
    pub const ALL: [Self; 6] = [
        Self::Empty,
        Self::StructureStarts,
        Self::StructureReferences,
        Self::Biomes,
        Self::Terrain,
        Self::Features,
    ];
    pub fn status(self) -> crate::chunk_status::ChunkStatus {
        crate::chunk_status::ChunkStatus::ALL[self as usize]
    }
    pub fn name(self) -> &'static str {
        self.status().name().strip_prefix("minecraft:").unwrap()
    }
    pub fn heightmaps(self) -> &'static [HeightmapType] {
        self.status().heightmaps()
    }
}
struct TerrainBlocks<'r, B: TerrainBlockStates> {
    min_y: i32,
    height: i32,
    sections: Vec<BlockSection<'r>>,
    non_air: Vec<u16>,
    registry: &'r BlockRegistry,
    properties: B,
    air: BlockStateId,
    void_air: BlockStateId,
}
impl<B: TerrainBlockStates> HeightmapChunk for TerrainBlocks<'_, B> {
    type State = B::State;
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn highest_section_y(&self) -> i32 {
        self.non_air
            .iter()
            .rposition(|&count| count != 0)
            .map_or(self.min_y, |i| self.min_y + i as i32 * 16)
    }
    fn block_state(&self, x: i32, y: i32, z: i32) -> B::State {
        self.properties.heightmap_state(self.block(x, y, z))
    }
}
impl<B: TerrainBlockStates> TerrainBlocks<'_, B> {
    #[inline]
    fn section_index(&self, y: i32) -> Option<usize> {
        let dy = i64::from(y) - i64::from(self.min_y);
        (dy >= 0 && dy < i64::from(self.height)).then_some((dy >> 4) as usize)
    }
    #[inline]
    fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        let Some(section) = self.section_index(y) else {
            return self.void_air;
        };
        if self.non_air[section] == 0 {
            return self.air;
        }
        self.sections[section].state(local_index(x, y, z))
    }
    /// Every state of section `index` in `local_index` order, as `block`
    /// reads them one by one.
    fn section_states(&self, index: usize, out: &mut [u32; 4096]) {
        if self.non_air[index] == 0 {
            out.fill(self.air.0);
        } else {
            self.sections[index].fill_states(out);
        }
    }
}
#[inline]
fn local_index(x: i32, y: i32, z: i32) -> usize {
    (((y & 15) << 8) | ((z & 15) << 4) | (x & 15)) as usize
}

/// `TerrainChunk::worldgen_column_bounds`, indexed by `HeightmapType`.
pub(crate) type ColumnBounds = [i32; HeightmapType::ALL.len()];

impl<'r, B: TerrainBlockStates> TerrainChunk<'r, B> {
    /// Its heap bytes by part (`sunrise-ctl memory`; scheduled ticks not
    /// counted): packed block storage, the sections' palettes and lists,
    /// heightmaps, and the rest (post-processing marks, non-air counts).
    pub fn heap_bytes(&self) -> [usize; 4] {
        let blocks = &self.blocks;
        let [mut storage, mut lists] = [
            0,
            blocks.sections.capacity() * std::mem::size_of::<BlockSection<'_>>(),
        ];
        for section in &blocks.sections {
            let [s, l] = section.heap_bytes();
            storage += s;
            lists += l;
        }
        [
            storage,
            lists,
            self.heightmaps
                .iter()
                .flatten()
                .map(Heightmap::heap_bytes)
                .sum(),
            blocks.non_air.capacity() * std::mem::size_of::<u16>()
                + self.postprocessing.capacity() * std::mem::size_of::<Vec<u16>>()
                + self
                    .postprocessing
                    .iter()
                    .map(|p| p.capacity() * std::mem::size_of::<u16>())
                    .sum::<usize>(),
        ]
    }
    /// How many of its sections pack their blocks at each bit width (index
    /// = bits, 0 = a single state).
    pub fn storage_bits(&self) -> [usize; 16] {
        let mut bits = [0; 16];
        for section in &self.blocks.sections {
            bits[usize::from(section.storage_bits()).min(15)] += 1;
        }
        bits
    }
    pub fn new(
        position: ChunkPos,
        min_y: i32,
        height: i32,
        registry: &'r BlockRegistry,
        properties: B,
    ) -> Result<Self, TerrainError> {
        // Share the heightmap's supported range and fail before allocating sections.
        Heightmap::new(HeightmapType::WorldSurfaceWg, min_y, height)?;
        let air = registry
            .default_state("minecraft:air")
            .ok_or(TerrainError::MissingAir)?;
        let void_air = registry
            .default_state("minecraft:void_air")
            .ok_or(TerrainError::MissingAir)?;
        let section_count = (height / 16) as usize;
        let sections = (0..section_count)
            .map(|_| BlockSection::uniform(air, registry))
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            stage: PreLightChunkStage::Empty,
            below_zero_retrogen: None,
            position,
            blocks: TerrainBlocks {
                min_y,
                height,
                sections,
                non_air: vec![0; section_count],
                registry,
                properties,
                air,
                void_air,
            },
            heightmaps: std::array::from_fn(|_| None),
            postprocessing: vec![Vec::new(); section_count],
            block_ticks: ProtoChunkTicks::default(),
            fluid_ticks: ProtoChunkTicks::default(),
        })
    }
    /// A chunk with no sections, heightmaps or ticks at this one's position and registry, allocating nothing.
    pub(super) fn empty_standin(&self) -> Self
    where
        B: Clone,
    {
        Self {
            stage: PreLightChunkStage::Empty,
            below_zero_retrogen: None,
            position: self.position,
            blocks: TerrainBlocks {
                min_y: self.blocks.min_y,
                height: 0,
                sections: Vec::new(),
                non_air: Vec::new(),
                registry: self.blocks.registry,
                properties: self.blocks.properties.clone(),
                air: self.blocks.air,
                void_air: self.blocks.void_air,
            },
            heightmaps: std::array::from_fn(|_| None),
            postprocessing: Vec::new(),
            block_ticks: Default::default(),
            fluid_ticks: Default::default(),
        }
    }
    /// The section starting at block `base_y`, as `block` reads it.
    fn column_section(&self, base_y: i32) -> Option<usize> {
        let index = self.blocks.section_index(base_y)?;
        (i64::from(base_y) == i64::from(self.blocks.min_y) + index as i64 * 16).then_some(index)
    }
    /// Moves the blocks of the section starting at `base_y` out, leaving it all air; `None` off a section start.
    pub fn take_section_column_parts(&mut self, base_y: i32) -> Option<SectionColumnParts> {
        let index = self.column_section(base_y)?;
        if self.blocks.non_air[index] == 0 {
            return Some(SectionColumnParts::Uniform(self.blocks.air.0));
        }
        let parts = self.blocks.sections[index].take_column_parts(self.blocks.air);
        if !matches!(parts, SectionColumnParts::Fallback) {
            self.blocks.non_air[index] = 0;
        }
        Some(parts)
    }
    /// [`Self::take_section_column_parts`] as copies, leaving the section as it is.
    pub fn clone_section_column_parts(&self, base_y: i32) -> Option<SectionColumnParts> {
        let index = self.column_section(base_y)?;
        if self.blocks.non_air[index] == 0 {
            return Some(SectionColumnParts::Uniform(self.blocks.air.0));
        }
        Some(self.blocks.sections[index].clone_column_parts())
    }
    pub(crate) fn registry(&self) -> &BlockRegistry {
        self.blocks.registry
    }
    pub(super) fn air(&self) -> BlockStateId {
        self.blocks.air
    }
    pub(super) fn void_air(&self) -> BlockStateId {
        self.blocks.void_air
    }
    pub(super) fn block_properties_table(&self) -> &B {
        &self.blocks.properties
    }
    /// The indexes of the sections holding a block other than air
    /// (`LevelChunkSection.hasOnlyAir`, negated).
    pub fn filled_sections(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.blocks.non_air.len()).filter(|&i| self.blocks.non_air[i] != 0)
    }
    pub fn highest_filled_section_index(&self) -> Option<usize> {
        self.blocks.non_air.iter().rposition(|&count| count != 0)
    }
    pub fn block_properties(&self, state: BlockStateId) -> B::State {
        self.blocks.properties.heightmap_state(state)
    }
    pub fn same_block(&self, left: BlockStateId, right: BlockStateId) -> bool {
        self.blocks
            .registry
            .state(left)
            .zip(self.blocks.registry.state(right))
            .is_some_and(|(left, right)| left.name == right.name)
    }
    pub fn generation_stage(&self) -> PreLightChunkStage {
        self.stage
    }
    /// Retained old terrain may already have completed stages that the new
    /// below-zero generation has not reached. Biome reads use this status.
    pub fn highest_generated_status(&self) -> crate::chunk_status::ChunkStatus {
        self.below_zero_retrogen
            .as_ref()
            .map_or(self.stage.status(), |data| {
                self.stage.status().max(data.target_status())
            })
    }
    /// Changing status alone does not prime or clear any heightmaps. Native
    /// persisted-status assignment also permits earlier statuses. Reaching an
    /// installed upgrade target clears its metadata; save-dirty tracking is separate.
    pub fn set_generation_stage(&mut self, stage: PreLightChunkStage) {
        self.stage = stage;
        if self
            .below_zero_retrogen
            .as_ref()
            .is_some_and(|data| stage.status() >= data.target_status())
        {
            self.below_zero_retrogen = None;
        }
    }
    pub fn below_zero_retrogen(&self) -> Option<&crate::retrogen::BelowZeroRetrogen> {
        self.below_zero_retrogen.as_ref()
    }
    /// Installation alone does not compare the target with the current status.
    /// A subsequent persisted-stage assignment performs completion cleanup.
    pub fn set_below_zero_retrogen(&mut self, data: Option<crate::retrogen::BelowZeroRetrogen>) {
        self.below_zero_retrogen = data;
    }
    pub fn is_upgrading(&self) -> bool {
        self.below_zero_retrogen.is_some()
    }
    /// Generation minimum Y and height. Storage bounds remain unchanged.
    pub fn height_for_generation(&self) -> (i32, i32) {
        if self.is_upgrading() {
            (-64, 64)
        } else {
            (self.min_y(), self.height())
        }
    }
    /// ProtoChunk writes before lighting. The current stage selects heightmaps;
    /// missing maps are primed after existing maps are updated.
    pub fn set_block_worldgen(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<BlockStateId, TerrainError> {
        let Some(section) = self.blocks.section_index(y) else {
            return Ok(self.blocks.void_air);
        };
        if self.blocks.non_air[section] == 0 && state == self.blocks.air {
            return Ok(state);
        }
        let previous = self.set_block_raw(x, y, z, state)?;
        let mut missing = Vec::new();
        for &kind in self.stage.heightmaps() {
            match self.heightmap(kind) {
                // `Heightmap::update` would return at once: no state is read.
                Some(map) if map.below_update(&self.blocks, x & 15, y, z & 15) => {
                    if self.blocks.registry.state(state).is_none() {
                        return Err(TerrainError::InvalidState);
                    }
                }
                Some(_) => {
                    self.update_heightmap(kind, x & 15, y, z & 15, state)?;
                }
                None => missing.push(kind),
            }
        }
        if !missing.is_empty() {
            self.prime_heightmaps(&missing)?;
        }
        Ok(previous)
    }
    /// Per stage heightmap (indexed by `HeightmapType`), the highest y at
    /// which a write cannot change it in column `x`, `z`: its first available
    /// y - 2 (`Heightmap::update`). `None` when a stage map is missing.
    pub(crate) fn worldgen_column_bounds(&self, x: i32, z: i32) -> Option<ColumnBounds> {
        let mut bounds = [i32::MAX; HeightmapType::ALL.len()];
        for &kind in self.stage.heightmaps() {
            bounds[kind as usize] = self
                .heightmap(kind)?
                .first_available(x & 15, z & 15)
                .ok()?
                .wrapping_sub(2);
        }
        Some(bounds)
    }
    /// `set_block_worldgen` for writes in one column, with that column's
    /// `worldgen_column_bounds`: updates at or below a map's bound, which
    /// change nothing, are not made. Refreshes `bounds` when a map changes.
    pub(crate) fn set_block_worldgen_column(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
        bounds: &mut Option<ColumnBounds>,
    ) -> Result<BlockStateId, TerrainError> {
        let Some(limits) = bounds else {
            // A missing map is primed by the general path.
            let previous = self.set_block_worldgen(x, y, z, state)?;
            *bounds = self.worldgen_column_bounds(x, z);
            return Ok(previous);
        };
        let Some(section) = self.blocks.section_index(y) else {
            return Ok(self.blocks.void_air);
        };
        if self.blocks.non_air[section] == 0 && state == self.blocks.air {
            return Ok(state);
        }
        // `BlockSection::set` rejects a state outside the registry first.
        let previous = self.set_block_raw(x, y, z, state)?;
        let (x, z) = (x & 15, z & 15);
        let properties = self.blocks.properties.heightmap_state(state);
        for &kind in self.stage.heightmaps() {
            if y <= limits[kind as usize] {
                continue;
            }
            let map = self.heightmaps[kind as usize]
                .as_mut()
                .expect("bounds are taken from present maps");
            if map.update(&self.blocks, x, y, z, properties)? {
                limits[kind as usize] = map.first_available(x, z)?.wrapping_sub(2);
            }
        }
        Ok(previous)
    }
    /// Whether writing `state` at every y of a run changes the stage's
    /// heightmaps as writing it at the run's top y alone does: an opaque block
    /// raises a map only at the y written (`Heightmap::update` returns below
    /// `first_available - 2`), and no fluid waits for post-processing.
    pub(crate) fn stage_heightmaps_opaque(&self, state: BlockStateId) -> bool {
        let properties = self.blocks.properties.heightmap_state(state);
        !properties.has_fluid()
            && self
                .stage
                .heightmaps()
                .iter()
                .all(|&kind| kind.is_opaque(properties))
    }
    pub fn position(&self) -> ChunkPos {
        self.position
    }
    pub fn min_y(&self) -> i32 {
        self.blocks.min_y
    }
    pub fn height(&self) -> i32 {
        self.blocks.height
    }
    pub fn highest_section_y(&self) -> i32 {
        self.blocks.highest_section_y()
    }
    /// ProtoChunk reads collapse an all-air section to its default AIR state.
    #[inline]
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.blocks.block(x, y, z)
    }
    /// The states of the 16-block section starting at block `y` (a multiple
    /// of 16 inside this chunk), in `(y << 8) | (z << 4) | x` order, read in
    /// one pass; false (and `out` untouched) when `y` is not such a start.
    pub fn section_states(&self, y: i32, out: &mut [u32; 4096]) -> bool {
        match self.blocks.section_index(y) {
            Some(index) if y & 15 == 0 => {
                self.blocks.section_states(index, out);
                true
            }
            _ => false,
        }
    }
    /// `FeatureWorld::scan_column` in this chunk: an all-air section is
    /// tested once, a mixed one read without looking the section up per block.
    pub fn scan_column(
        &self,
        [x, mut y, z]: [i32; 3],
        step: i32,
        mut limit: i32,
        mut keep: impl FnMut(BlockStateId) -> bool,
    ) -> i32 {
        debug_assert!(step == 1 || step == -1);
        let blocks = &self.blocks;
        while limit > 0 {
            let Some(section) = blocks.section_index(y) else {
                if !keep(blocks.void_air) {
                    return y;
                }
                y = y.wrapping_add(step);
                limit -= 1;
                continue;
            };
            // Blocks from y to this section's end in the walk's direction.
            let within = (y - blocks.min_y) & 15;
            let run = if step > 0 { 16 - within } else { within + 1 }.min(limit);
            limit -= run;
            if blocks.non_air[section] == 0 {
                if !keep(blocks.air) {
                    return y;
                }
                y = y.wrapping_add(step * run);
                continue;
            }
            let storage = &blocks.sections[section];
            for _ in 0..run {
                if !keep(storage.state(local_index(x, y, z))) {
                    return y;
                }
                y = y.wrapping_add(step);
            }
        }
        y
    }
    /// The blocks of column `x`, `z` from `low` up to `high`, as
    /// `visit(state, count)` runs: an all-air or one-state section's part at
    /// once, a mixed section's blocks one by one from its storage. The same
    /// states `block` reads.
    pub(crate) fn column_runs(
        &self,
        x: i32,
        z: i32,
        low: i32,
        high: i32,
        mut visit: impl FnMut(BlockStateId, usize),
    ) {
        let blocks = &self.blocks;
        let mut y = low;
        while y <= high {
            let Some(section) = blocks.section_index(y) else {
                visit(blocks.void_air, 1);
                if y == high {
                    break;
                }
                y += 1;
                continue;
            };
            // To this section's top, or `high`.
            let end = y.wrapping_add(15 - ((y - blocks.min_y) & 15)).min(high);
            let run = (end - y + 1) as usize;
            if blocks.non_air[section] == 0 {
                visit(blocks.air, run);
            } else if let Some(state) = blocks.sections[section].uniform_state() {
                visit(state, run);
            } else {
                let storage = &blocks.sections[section];
                for y in y..=end {
                    visit(storage.state(local_index(x, y, z)), 1);
                }
            }
            if end == i32::MAX {
                break;
            }
            y = end + 1;
        }
    }
    pub fn section(&self, index: usize) -> Option<&BlockSection<'r>> {
        self.blocks.sections.get(index)
    }
    pub fn heightmap(&self, kind: HeightmapType) -> Option<&Heightmap> {
        self.heightmaps[kind as usize].as_ref()
    }
    pub fn block_ticks(&self) -> &ProtoChunkTicks {
        &self.block_ticks
    }
    pub fn block_ticks_mut(&mut self) -> &mut ProtoChunkTicks {
        &mut self.block_ticks
    }
    pub fn fluid_ticks(&self) -> &ProtoChunkTicks {
        &self.fluid_ticks
    }
    pub fn fluid_ticks_mut(&mut self) -> &mut ProtoChunkTicks {
        &mut self.fluid_ticks
    }
    pub fn postprocessing(&self) -> &[Vec<u16>] {
        &self.postprocessing
    }

    pub fn ensure_heightmap(&mut self, kind: HeightmapType) -> &mut Heightmap {
        self.heightmaps[kind as usize].get_or_insert_with(|| {
            Heightmap::new(kind, self.blocks.min_y, self.blocks.height)
                .expect("validated chunk range")
        })
    }
    /// Section write only. The caller chooses which generation-stage maps to update.
    pub fn set_block_raw(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<BlockStateId, TerrainError> {
        let section = self
            .blocks
            .section_index(y)
            .ok_or(TerrainError::OutsideBuildHeight)?;
        let old = self.blocks.sections[section].set(local_index(x, y, z), state)?;
        let old_air = self.blocks.properties.heightmap_state(old).is_air();
        let new_air = self.blocks.properties.heightmap_state(state).is_air();
        if old_air && !new_air {
            self.blocks.non_air[section] += 1;
        } else if !old_air && new_air {
            self.blocks.non_air[section] -= 1;
        }
        Ok(old)
    }
    /// Write a vertical run of one non-air state from `y_top` downward, all
    /// inside the chunk. Returns how many blocks changed from air; section
    /// non-air counts are updated here and the caller owns the heightmaps.
    pub fn fill_solid_run(
        &mut self,
        x: i32,
        y_top: i32,
        z: i32,
        len: i32,
        state: BlockStateId,
    ) -> Result<u16, TerrainError> {
        let air = self.blocks.air;
        let mut added = 0u16;
        let mut top = y_top;
        let mut left = len;
        while left > 0 {
            let section = self
                .blocks
                .section_index(top)
                .ok_or(TerrainError::OutsideBuildHeight)?;
            let local_top = top & 15;
            let take = (local_top + 1).min(left);
            let local_start = local_top - take + 1;
            let now = self.blocks.sections[section].fill_run(
                x & 15,
                local_start,
                z & 15,
                take,
                state,
                air,
            )?;
            self.blocks.non_air[section] = self.blocks.non_air[section].saturating_add(now);
            added = added.saturating_add(now);
            top -= take;
            left -= take;
        }
        Ok(added)
    }
    /// `fill_solid_run`, leaving out the sections set in `skip` (one bit per section index); a failure names its piece's top y.
    fn fill_solid_run_except(
        &mut self,
        x: i32,
        y_top: i32,
        z: i32,
        len: i32,
        state: BlockStateId,
        skip: &SectionBits,
    ) -> Result<(), (TerrainError, i32)> {
        let mut top = y_top;
        let mut left = len;
        while left > 0 {
            let section = self
                .blocks
                .section_index(top)
                .ok_or((TerrainError::OutsideBuildHeight, top))?;
            let take = ((top & 15) + 1).min(left);
            if !section_bit(skip, section) {
                self.fill_solid_run(x, top, z, take, state)
                    .map_err(|error| (error, top))?;
            }
            top -= take;
            left -= take;
        }
        Ok(())
    }
    pub fn update_heightmap(
        &mut self,
        kind: HeightmapType,
        x: i32,
        y: i32,
        z: i32,
        state: BlockStateId,
    ) -> Result<bool, TerrainError> {
        if self.blocks.registry.state(state).is_none() {
            return Err(TerrainError::InvalidState);
        }
        self.ensure_heightmap(kind);
        let state = self.blocks.properties.heightmap_state(state);
        Ok(self.heightmaps[kind as usize]
            .as_mut()
            .unwrap()
            .update(&self.blocks, x, y, z, state)?)
    }
    pub fn prime_heightmaps(&mut self, kinds: &[HeightmapType]) -> Result<(), TerrainError> {
        let mut order = Vec::new();
        for &kind in kinds {
            self.ensure_heightmap(kind);
            if !order.contains(&(kind as usize)) {
                order.push(kind as usize);
            }
        }
        // Split references preserve the supplied set's iteration order.
        let mut maps: Vec<_> = self
            .heightmaps
            .iter_mut()
            .enumerate()
            .filter_map(|(i, map)| {
                order
                    .iter()
                    .position(|&key| key == i)
                    .map(|position| (position, map.as_mut().unwrap()))
            })
            .collect();
        maps.sort_by_key(|(position, _)| *position);
        Heightmap::prime(
            &self.blocks,
            &mut maps.into_iter().map(|(_, map)| map).collect::<Vec<_>>(),
        )?;
        Ok(())
    }
    /// Before replaying a saved chunk's `PostProcessing` lists.
    pub fn clear_postprocessing(&mut self) {
        self.postprocessing.iter_mut().for_each(Vec::clear);
    }
    /// Preserves duplicates and insertion order, as ProtoChunk does.
    pub fn mark_postprocessing(&mut self, x: i32, y: i32, z: i32) {
        if let Some(section) = self.blocks.section_index(y) {
            self.postprocessing[section]
                .push(((x & 15) | ((y & 15) << 4) | ((z & 15) << 8)) as u16);
        }
    }
}

/// Evaluate final density in bulk, then visit Z/X/descending Y; failures retain exactly the earlier writes and aquifer/cache state.
pub fn fill_noise<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    volume: DensityVolume,
    final_density: &dyn DensitySampler,
    context: &mut SamplerContext,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    default_block: BlockStateId,
) -> Result<(), TerrainError> {
    fill_noise_with_scratch(
        chunk,
        volume,
        final_density,
        context,
        aquifer,
        default_block,
        &mut Vec::new(),
    )
}

/// [`fill_noise`] sampling into `scratch`, whose storage the caller keeps for the next fill.
pub fn fill_noise_with_scratch<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    volume: DensityVolume,
    final_density: &dyn DensitySampler,
    context: &mut SamplerContext,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    default_block: BlockStateId,
    scratch: &mut Vec<f32>,
) -> Result<(), TerrainError> {
    // Zeroed: a sampler need not write every value of its buffer.
    scratch.clear();
    scratch.resize(volume.size(), 0.0);
    fill_noise_inner(
        chunk,
        volume,
        final_density,
        context,
        aquifer,
        default_block,
        scratch,
        true,
    )
}

/// One bit per section index, for the first 256 sections.
type SectionBits = [u64; 4];
#[inline]
fn section_bit(bits: &SectionBits, index: usize) -> bool {
    bits.get(index / 64)
        .is_some_and(|word| word & (1 << (index % 64)) != 0)
}

/// Sections still all air whose 4,096 densities (16-wide columns from `by`, `sy` high) are all positive, NaN not.
fn whole_solid_sections<B: TerrainBlockStates>(
    chunk: &TerrainChunk<'_, B>,
    density: &[f32],
    by: i32,
    sy: usize,
) -> SectionBits {
    let mut solid = [0; 4];
    let blocks = &chunk.blocks;
    if blocks.min_y & 15 != 0 {
        return solid;
    }
    for (index, section) in blocks.sections.iter().enumerate().take(256) {
        let offset = i64::from(blocks.min_y) + index as i64 * 16 - i64::from(by);
        if offset < 0
            || offset + 16 > sy as i64
            || blocks.non_air[index] != 0
            || section.uniform_state() != Some(blocks.air)
        {
            continue;
        }
        let offset = offset as usize;
        if (0..256).all(|column| {
            density[column * sy + offset..][..16]
                .iter()
                .all(|&value| value > 0.0)
        }) {
            solid[index / 64] |= 1 << (index % 64);
        }
    }
    solid
}

/// Where a failed walk stopped: column `(x, z)`, in which a run-by-run walk had written the whole-solid-section blocks from `written_from` up.
struct Stopped {
    error: TerrainError,
    x: usize,
    z: usize,
    written_from: i32,
}

/// The whole-solid-section blocks a run-by-run walk writes before it stops where `stopped` says, in its order.
#[cold]
fn write_solid_sections_before<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    solid: &SectionBits,
    default_block: BlockStateId,
    width: usize,
    stopped: &Stopped,
) -> Result<(), TerrainError> {
    if *solid == [0; 4] {
        return Ok(());
    }
    let sections = chunk.blocks.sections.len().min(256);
    for z in 0..=stopped.z {
        let columns = if z == stopped.z { stopped.x + 1 } else { width };
        for x in 0..columns {
            let last = (x, z) == (stopped.x, stopped.z);
            for index in (0..sections).rev() {
                let base = chunk.blocks.min_y + index as i32 * 16;
                if !section_bit(solid, index) || (last && base < stopped.written_from) {
                    continue;
                }
                chunk.fill_solid_run(x as i32, base + 15, z as i32, 16, default_block)?;
            }
        }
    }
    Ok(())
}

/// `whole_sections` writes all-positive sections whole after the walk, or on failure the blocks it passed; false writes them run by run.
#[allow(clippy::too_many_arguments)]
fn fill_noise_inner<B: TerrainBlockStates>(
    chunk: &mut TerrainChunk<'_, B>,
    volume: DensityVolume,
    final_density: &dyn DensitySampler,
    context: &mut SamplerContext,
    aquifer: &mut (impl TerrainAquifer + ?Sized),
    default_block: BlockStateId,
    density: &mut [f32],
    whole_sections: bool,
) -> Result<(), TerrainError> {
    let [sx, sy, sz] = volume.sizes();
    let [bx, by, bz] = volume.minimum();
    if sx != 16
        || sz != 16
        || volume.steps() != [1; 3]
        || bx != chunk.position.x.wrapping_shl(4)
        || bz != chunk.position.z.wrapping_shl(4)
        || by < chunk.min_y()
        || i64::from(by) + sy as i64 > i64::from(chunk.min_y()) + i64::from(chunk.height())
        || chunk.blocks.registry.state(default_block).is_none()
    {
        return Err(TerrainError::InvalidVolume);
    }
    chunk.ensure_heightmap(HeightmapType::OceanFloorWg);
    chunk.ensure_heightmap(HeightmapType::WorldSurfaceWg);
    if !sample_volume_fused(final_density, context, density, volume)? {
        final_density.sample_volume(context, density, volume)?;
    }
    let air_above = aquifer.air_above_y();
    // A non-air, non-fluid default block may be written as a run without asking
    // the aquifer or touching the heightmap below the run's top.
    let solid_runs = default_block != chunk.blocks.air
        && !chunk
            .blocks
            .properties
            .heightmap_state(default_block)
            .has_fluid();
    const MAPS: [HeightmapType; 2] = [HeightmapType::OceanFloorWg, HeightmapType::WorldSurfaceWg];
    // Heightmap updates for an opaque default block read no blocks, so the walk never sees these sections unwritten.
    let default_opaque = {
        let properties = chunk.blocks.properties.heightmap_state(default_block);
        MAPS.iter().all(|kind| kind.is_opaque(properties))
    };
    let solid_sections = if whole_sections && solid_runs && default_opaque {
        whole_solid_sections(chunk, density, by, sy)
    } else {
        [0; 4]
    };
    let mut stopped = None;
    'walk: for z in 0..sz {
        let world_z = bz.wrapping_add(z as i32);
        for x in 0..sx {
            let stop = |error: TerrainError, written_from: i32| {
                Some(Stopped {
                    error,
                    x,
                    z,
                    written_from,
                })
            };
            let world_x = bx.wrapping_add(x as i32);
            let col_base = (x + z * sx) * sy;
            let col_density = &density[col_base..col_base + sy];
            // Heightmap updates at or below first-available - 2 are no-ops. In a
            // top-down vertical sweep, once an opaque block updates first-available
            // to world_y + 1, all lower blocks have world_y <= bound and can be
            // skipped entirely.
            let mut bounds = MAPS.map(|kind| {
                chunk.heightmaps[kind as usize]
                    .as_ref()
                    .expect("ensured heightmap")
                    .first_available(x as i32, z as i32)
                    .map(|first| first.wrapping_sub(2))
            });
            let mut y = sy;
            while y > 0 {
                y -= 1;
                let world_y = by.wrapping_add(y as i32);
                let value = col_density[y];
                // A positive-density run is entirely the default block. Write it
                // through the section once instead of per block; the heightmap
                // only changes at the run's top.
                if solid_runs && value > 0.0 {
                    let mut run = 1usize;
                    while run <= y && col_density[y - run] > 0.0 {
                        run += 1;
                    }
                    aquifer.note_skipped();
                    if let Err((error, top)) = chunk.fill_solid_run_except(
                        x as i32,
                        world_y,
                        z as i32,
                        run as i32,
                        default_block,
                        &solid_sections,
                    ) {
                        stopped = stop(error, top.wrapping_add(1));
                        break 'walk;
                    }
                    for (kind, bound) in MAPS.into_iter().zip(&mut bounds) {
                        if matches!(bound, Ok(current) if world_y <= *current) {
                            continue;
                        }
                        if let Err(error) =
                            chunk.update_heightmap(kind, x as i32, world_y, z as i32, default_block)
                        {
                            stopped = stop(error, world_y.wrapping_sub(run as i32 - 1));
                            break 'walk;
                        }
                        *bound = chunk.heightmaps[kind as usize]
                            .as_ref()
                            .expect("ensured heightmap")
                            .first_available(x as i32, z as i32)
                            .map(|first| first.wrapping_sub(2));
                    }
                    y -= run - 1;
                    continue;
                }
                // The aquifer answers `None` for positive density, which the fill
                // writes as the default block, and air above its skip/fluid level.
                // Both are decided here so the per-block call is not made at all,
                // with the same pending-update side effect the call had.
                let solid = value > 0.0;
                if solid {
                    aquifer.note_skipped();
                }
                let state = if solid {
                    default_block
                } else if let Some(limit) = air_above.filter(|&limit| world_y > limit) {
                    // Air above the aquifer's level, and so is the run of
                    // non-positive densities below that stays above it: nothing is
                    // written for them and `note_skipped` only clears a flag, so
                    // one call covers the run. A NaN (not `<= 0.0`) ends the run and
                    // starts its own.
                    let mut run = 1usize;
                    while run <= y
                        && col_density[y - run] <= 0.0
                        && world_y.wrapping_sub(run as i32) > limit
                    {
                        run += 1;
                    }
                    aquifer.note_skipped();
                    y -= run - 1;
                    continue;
                } else {
                    match aquifer.compute_substance(
                        context,
                        [world_x, world_y, world_z],
                        f64::from(value),
                    ) {
                        Ok(state) => state.unwrap_or(default_block),
                        Err(error) => {
                            stopped = stop(error.into(), world_y.wrapping_add(1));
                            break 'walk;
                        }
                    }
                };
                if state == chunk.blocks.air {
                    continue;
                }
                if let Err(error) = chunk.set_block_raw(x as i32, world_y, z as i32, state) {
                    stopped = stop(error, world_y.wrapping_add(1));
                    break 'walk;
                }
                for (kind, bound) in MAPS.into_iter().zip(&mut bounds) {
                    if matches!(bound, Ok(current) if world_y <= *current) {
                        continue;
                    }
                    if let Err(error) =
                        chunk.update_heightmap(kind, x as i32, world_y, z as i32, state)
                    {
                        stopped = stop(error, world_y.wrapping_add(1));
                        break 'walk;
                    }
                    *bound = chunk.heightmaps[kind as usize]
                        .as_ref()
                        .expect("ensured heightmap")
                        .first_available(x as i32, z as i32)
                        .map(|first| first.wrapping_sub(2));
                }
                if aquifer.should_schedule_fluid_update()
                    && chunk.blocks.properties.heightmap_state(state).has_fluid()
                {
                    chunk.mark_postprocessing(world_x, world_y, world_z);
                }
            }
        }
    }
    if let Some(stopped) = stopped {
        write_solid_sections_before(chunk, &solid_sections, default_block, sx, &stopped)?;
        return Err(stopped.error);
    }
    // Every block of these was air, so each run counted all of them as added.
    for (word, &bits) in solid_sections.iter().enumerate() {
        let mut bits = bits;
        while bits != 0 {
            let index = word * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            chunk.blocks.sections[index].fill_uniform(default_block)?;
            chunk.blocks.non_air[index] = 4096;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::aquifer::FluidPicker;
    use sunrise_core::density::ConstantSampler;
    use sunrise_core::nbt::Tag;

    #[derive(Clone, Copy)]
    struct State(u32);
    impl HeightmapState for State {
        fn is_air(self) -> bool {
            self.0 < 2
        }
        fn is_air_block(self) -> bool {
            self.0 == 0
        }
        fn has_fluid(self) -> bool {
            self.0 == 3
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            self.0 == 2
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            self.0 == 2
        }
    }
    struct Properties;
    impl TerrainBlockStates for Properties {
        type State = State;
        fn heightmap_state(&self, id: BlockStateId) -> Self::State {
            State(id.0)
        }
    }
    #[derive(Debug)]
    struct TestPicker;
    impl FluidPicker for TestPicker {
        fn compute(&self, _: [i32; 3]) -> crate::worldgen::aquifer::FluidStatus {
            crate::worldgen::aquifer::FluidStatus {
                level: -64,
                state: BlockStateId(3),
            }
        }
        fn level_bound(&self, _: [i32; 2], _: [i32; 2]) -> Option<i32> {
            Some(-64)
        }
    }

    fn test_registry() -> BlockRegistry {
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    Tag::compound([("id", Tag::String("minecraft:air".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:void_air".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:stone".into()))]),
                    Tag::compound([("id", Tag::String("minecraft:water".into()))]),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:void_air", Tag::Int(1)),
                    ("minecraft:stone", Tag::Int(2)),
                    ("minecraft:water", Tag::Int(3)),
                ]),
            ),
        ]))
        .unwrap()
    }

    #[test]
    fn fill_noise_poisoned_scratch_does_not_leak() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let mut chunk_clean =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer_clean = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk_clean,
            volume,
            &sampler,
            &mut context,
            &mut aquifer_clean,
            BlockStateId(2),
        )
        .unwrap();

        // Storage an earlier fill left NaN (and longer than this volume) fills the same chunk.
        let mut scratch = vec![f32::NAN; volume.size() * 2];
        let mut chunk_poisoned =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer_poisoned = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise_with_scratch(
            &mut chunk_poisoned,
            volume,
            &sampler,
            &mut context,
            &mut aquifer_poisoned,
            BlockStateId(2),
            &mut scratch,
        )
        .unwrap();

        for (sec1, sec2) in chunk_clean
            .blocks
            .sections
            .iter()
            .zip(&chunk_poisoned.blocks.sections)
        {
            for idx in 0..4096 {
                assert_eq!(sec1.get(idx).unwrap(), sec2.get(idx).unwrap());
            }
        }
        for (h1, h2) in chunk_clean
            .heightmaps
            .iter()
            .zip(&chunk_poisoned.heightmaps)
        {
            assert_eq!(
                h1.as_ref().map(|m| m.raw_data()),
                h2.as_ref().map(|m| m.raw_data())
            );
        }
    }

    #[test]
    fn fill_noise_heightmap_matches_top_down_surface() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
        fill_noise(
            &mut chunk,
            volume,
            &sampler,
            &mut context,
            &mut aquifer,
            BlockStateId(2),
        )
        .unwrap();

        let ocean_floor = chunk.heightmaps[HeightmapType::OceanFloorWg as usize]
            .as_ref()
            .unwrap();
        let world_surface = chunk.heightmaps[HeightmapType::WorldSurfaceWg as usize]
            .as_ref()
            .unwrap();
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(ocean_floor.first_available(x, z).unwrap(), 320);
                assert_eq!(world_surface.first_available(x, z).unwrap(), 320);
            }
        }
    }

    /// Densities given per cell, in the fill's `(x + z * 16) * height + y` order.
    #[derive(Debug)]
    struct Cells(Vec<f32>);
    impl DensitySampler for Cells {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            unreachable!("the fill samples the volume")
        }
        fn sample_volume(
            &self,
            _: &mut SamplerContext,
            buffer: &mut [f32],
            _: DensityVolume,
        ) -> Result<(), SampleError> {
            buffer.copy_from_slice(&self.0);
            Ok(())
        }
    }
    /// Water below y 0 and air above, recording every call in order.
    #[derive(Default)]
    struct Recording {
        calls: Vec<([i32; 3], u64)>,
        skipped: usize,
        pending: bool,
    }
    impl TerrainAquifer for Recording {
        fn compute_substance(
            &mut self,
            _: &mut SamplerContext,
            position: [i32; 3],
            density: f64,
        ) -> Result<Option<BlockStateId>, AquiferError> {
            self.calls.push((position, density.to_bits()));
            self.pending = position[1] < 0;
            Ok(Some(BlockStateId(if position[1] < 0 { 3 } else { 0 })))
        }
        fn should_schedule_fluid_update(&self) -> bool {
            self.pending
        }
        fn note_skipped(&mut self) {
            self.skipped += 1;
            self.pending = false;
        }
    }
    /// Positive up to a surface at index 152..158, with a non-positive cave at indexes 20..30 in every fifth column.
    fn layered_cells() -> Vec<f32> {
        let mut cells = Vec::with_capacity(16 * 384 * 16);
        for column in 0..256 {
            let surface = 152 + column % 7;
            for y in 0..384 {
                let cave = column % 5 == 0 && (20..30).contains(&y);
                cells.push(if y < surface && !cave {
                    1.0 + y as f32
                } else {
                    -0.5
                });
            }
        }
        cells
    }
    fn cell(x: usize, y: usize, z: usize) -> usize {
        (x + z * 16) * 384 + y
    }
    /// A filled chunk's block states, non-air counts, heightmap words and postprocessing marks.
    struct Snapshot {
        states: Vec<Vec<u32>>,
        non_air: Vec<u16>,
        heightmaps: Vec<Option<Vec<u64>>>,
        postprocessing: Vec<Vec<u16>>,
    }
    impl Snapshot {
        fn of(chunk: &TerrainChunk<'_, Properties>) -> Self {
            Self {
                states: (0..chunk.blocks.sections.len())
                    .map(|index| {
                        let mut out = [0; 4096];
                        chunk.blocks.section_states(index, &mut out);
                        out.to_vec()
                    })
                    .collect(),
                non_air: chunk.blocks.non_air.clone(),
                heightmaps: chunk
                    .heightmaps
                    .iter()
                    .map(|map| map.as_ref().map(|map| map.raw_data().to_vec()))
                    .collect(),
                postprocessing: chunk.postprocessing.clone(),
            }
        }
        fn assert_matches(&self, other: &Self) {
            assert!(self.states == other.states, "section states differ");
            assert_eq!(self.non_air, other.non_air, "non-air counts");
            assert_eq!(self.heightmaps, other.heightmaps, "heightmap words");
            assert_eq!(
                self.postprocessing, other.postprocessing,
                "postprocessing marks"
            );
        }
    }
    /// Fills fresh chunks run by run and section by section, asserts all results match, returns the whole sections.
    fn assert_whole_sections_match(cells: Vec<f32>, default_block: BlockStateId) -> SectionBits {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let fresh = || TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties);
        let whole = whole_solid_sections(&fresh().unwrap(), &cells, -64, 384);
        let sampler = Cells(cells);
        let fill = |whole_sections: bool| {
            let mut chunk = fresh().unwrap();
            let mut aquifer = Recording::default();
            let mut density = vec![0.0; volume.size()];
            fill_noise_inner(
                &mut chunk,
                volume,
                &sampler,
                &mut SamplerContext::sparse(),
                &mut aquifer,
                default_block,
                &mut density,
                whole_sections,
            )
            .unwrap();
            let pending = aquifer.should_schedule_fluid_update();
            (
                Snapshot::of(&chunk),
                (aquifer.calls, aquifer.skipped, pending),
            )
        };
        let (runs, sections) = (fill(false), fill(true));
        runs.0.assert_matches(&sections.0);
        assert!(runs.1 == sections.1, "aquifer calls differ");
        whole
    }
    /// Recording's answers without the bookkeeping, refusing in column `(1, 0)` below `below`.
    struct FailsAt {
        below: i32,
    }
    impl TerrainAquifer for FailsAt {
        fn compute_substance(
            &mut self,
            _: &mut SamplerContext,
            position: [i32; 3],
            _: f64,
        ) -> Result<Option<BlockStateId>, AquiferError> {
            if position[0] == 1 && position[2] == 0 && position[1] < self.below {
                return Err(AquiferError::OutsideGrid);
            }
            Ok(Some(BlockStateId(if position[1] < 0 { 3 } else { 0 })))
        }
        fn should_schedule_fluid_update(&self) -> bool {
            false
        }
    }
    /// Positive below index 160 in every column, so sections 0..=9 are whole and the surface tops section 9.
    fn flat_cells() -> Vec<f32> {
        (0..256)
            .flat_map(|_| (0..384).map(|y| if y < 160 { 1.0 + y as f32 } else { -0.5 }))
            .collect()
    }

    #[test]
    fn a_failed_fill_writes_what_a_run_by_run_fill_wrote() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let fresh =
            || TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        let mut caved = flat_cells();
        caved[cell(1, 25, 0)] = -0.5;
        // Column (1, 0) refused above every whole section, then below eight of them.
        for (cells, below, solid) in [
            (flat_cells(), i32::MAX, 0b11_1111_1111),
            (caved, 0, 0b11_1111_1101),
        ] {
            assert_eq!(
                whole_solid_sections(&fresh(), &cells, -64, 384),
                [solid, 0, 0, 0]
            );
            let sampler = Cells(cells);
            let mut runs = fresh();
            let refused = fill_noise_inner(
                &mut runs,
                volume,
                &sampler,
                &mut SamplerContext::sparse(),
                &mut FailsAt { below },
                BlockStateId(2),
                &mut vec![0.0; volume.size()],
                false,
            );
            assert!(matches!(
                refused,
                Err(TerrainError::Aquifer(AquiferError::OutsideGrid))
            ));
            let mut whole = fresh();
            let refused = fill_noise(
                &mut whole,
                volume,
                &sampler,
                &mut SamplerContext::sparse(),
                &mut FailsAt { below },
                BlockStateId(2),
            );
            assert!(matches!(
                refused,
                Err(TerrainError::Aquifer(AquiferError::OutsideGrid))
            ));
            for kind in [HeightmapType::OceanFloorWg, HeightmapType::WorldSurfaceWg] {
                let top = whole
                    .heightmap(kind)
                    .unwrap()
                    .first_available(0, 0)
                    .unwrap();
                assert_eq!(top, 96, "{kind:?}");
                assert_eq!(whole.block(0, top - 1, 0), BlockStateId(2), "{kind:?}");
            }
            Snapshot::of(&whole).assert_matches(&Snapshot::of(&runs));
        }
    }

    #[test]
    fn fill_noise_whole_sections_match_runs() {
        // Sections 0 and 2..=8 lie under every surface; the caves open section 1.
        assert_eq!(
            assert_whole_sections_match(layered_cells(), BlockStateId(2)),
            [0b1_1111_1101, 0, 0, 0]
        );
    }

    #[test]
    fn fill_noise_whole_sections_skip_a_non_positive_or_nan_cell() {
        let mut zero = layered_cells();
        zero[cell(3, 3 * 16 + 7, 5)] = 0.0;
        assert_eq!(
            assert_whole_sections_match(zero, BlockStateId(2)),
            [0b1_1111_0101, 0, 0, 0]
        );
        let mut nan = layered_cells();
        nan[cell(7, 5 * 16 + 15, 2)] = f32::NAN;
        assert_eq!(
            assert_whole_sections_match(nan, BlockStateId(2)),
            [0b1_1101_1101, 0, 0, 0]
        );
    }

    #[test]
    fn fill_noise_non_opaque_default_block_matches_runs() {
        // Void air is neither air nor fluid, so it is written in runs, but no heightmap counts it.
        assert_whole_sections_match(layered_cells(), BlockStateId(1));
    }

    #[test]
    fn section_column_parts_take_and_clone() {
        let registry = test_registry();
        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let mut chunk =
            TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
        fill_noise(
            &mut chunk,
            volume,
            &Cells(layered_cells()),
            &mut SamplerContext::sparse(),
            &mut Recording::default(),
            BlockStateId(2),
        )
        .unwrap();
        assert_eq!(chunk.clone_section_column_parts(-63), None);
        assert_eq!(chunk.take_section_column_parts(-63), None);
        assert_eq!(
            chunk.clone_section_column_parts(288),
            Some(SectionColumnParts::Uniform(0))
        );
        assert_eq!(
            chunk.clone_section_column_parts(-64),
            Some(SectionColumnParts::Uniform(2))
        );
        assert_eq!(
            chunk.take_section_column_parts(-64),
            Some(SectionColumnParts::Uniform(2))
        );
        assert_eq!(chunk.block(0, -64, 0), BlockStateId(0));
        assert_eq!(chunk.filled_sections().next(), Some(1));
        // Stone and cave water: moved out unless the section cannot hand its storage over.
        let mixed = chunk.clone_section_column_parts(-48).unwrap();
        assert!(!matches!(mixed, SectionColumnParts::Uniform(_)));
        let moved = !matches!(mixed, SectionColumnParts::Fallback);
        assert_eq!(chunk.take_section_column_parts(-48), Some(mixed));
        assert_eq!(chunk.block(0, -44, 0) == BlockStateId(0), moved);
        assert_eq!(
            chunk.filled_sections().next(),
            Some(if moved { 2 } else { 1 })
        );
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_fill_noise() {
        use std::time::Instant;
        let registry = test_registry();

        let volume = DensityVolume::new([16, 384, 16], [0, -64, 0], [1, 1, 1]).unwrap();
        let sampler = ConstantSampler(1.0);
        let mut context = SamplerContext::sparse();

        let iters = 50;
        let start = Instant::now();
        for _ in 0..iters {
            let mut chunk =
                TerrainChunk::new(ChunkPos::new(0, 0), -64, 384, &registry, Properties).unwrap();
            let mut aquifer = DisabledAquifer::new(TestPicker, BlockStateId(0));
            fill_noise(
                &mut chunk,
                volume,
                &sampler,
                &mut context,
                &mut aquifer,
                BlockStateId(2),
            )
            .unwrap();
        }
        let elapsed = start.elapsed();
        println!(
            "benchmark_fill_noise ({} chunks, 384 height): {:?} total, {:.2} ms/chunk",
            iters,
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / iters as f64
        );
    }
}
