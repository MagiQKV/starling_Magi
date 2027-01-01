//! Stateful 26.3 underground fluid and pressure selection.
use super::{AquiferField, AquiferSamplers, FluidPicker, FluidStatus};
use crate::registry::{BlockRegistry, BlockStateId};
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::{
    density::{SampleError, SamplerContext},
    noise::{DensityError, DensityVolume},
    position::{BlockPos, ChunkPos},
    random::{PositionalRandom, RandomSource},
};

const WAY_BELOW_MIN_Y: i32 = -32512;
const FLOWING_UPDATE_SIMILARITY: f64 = 1.0 - 44.0 / 25.0;
const SURFACE_OFFSETS: [[i32; 2]; 13] = [
    [0, 0],
    [-2, -1],
    [-1, -1],
    [0, -1],
    [1, -1],
    [-3, 0],
    [-2, 0],
    [-1, 0],
    [1, 0],
    [-2, 1],
    [-1, 1],
    [0, 1],
    [1, 1],
];

/// All IDs and block classifications must refer to the same immutable registry.
/// Lava/water tests classify the block, whereas default-lava equality tests the
/// exact state. Air tests include cave air and void air.
pub trait AquiferBlockStates {
    fn air(&self) -> BlockStateId;
    fn lava(&self) -> BlockStateId;
    fn is_air(&self, state: BlockStateId) -> bool;
    fn is_lava(&self, state: BlockStateId) -> bool;
    fn is_water(&self, state: BlockStateId) -> bool;
}
pub struct RegistryAquiferBlockStates<'a> {
    registry: &'a BlockRegistry,
    air: BlockStateId,
    lava: BlockStateId,
    /// The default water state, if the registry has water.
    water: Option<BlockStateId>,
}
impl<'a> RegistryAquiferBlockStates<'a> {
    pub fn new(registry: &'a BlockRegistry) -> Result<Self, AquiferError> {
        Ok(Self {
            registry,
            air: registry
                .default_state("minecraft:air")
                .ok_or(AquiferError::MissingBlock)?,
            lava: registry
                .default_state("minecraft:lava")
                .ok_or(AquiferError::MissingBlock)?,
            water: registry.default_state("minecraft:water"),
        })
    }
    fn name(&self, state: BlockStateId) -> Option<&str> {
        self.registry.state(state).map(|s| s.name.as_str())
    }
}
// Almost every state asked about is default air, water or lava, whose blocks
// are known without reading their names; any other state reads its name.
impl AquiferBlockStates for RegistryAquiferBlockStates<'_> {
    fn air(&self) -> BlockStateId {
        self.air
    }
    fn lava(&self) -> BlockStateId {
        self.lava
    }
    fn is_air(&self, state: BlockStateId) -> bool {
        state == self.air
            || (state != self.lava
                && Some(state) != self.water
                && matches!(
                    self.name(state),
                    Some("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
                ))
    }
    fn is_lava(&self, state: BlockStateId) -> bool {
        state == self.lava
            || (state != self.air
                && Some(state) != self.water
                && self.name(state) == Some("minecraft:lava"))
    }
    fn is_water(&self, state: BlockStateId) -> bool {
        Some(state) == self.water
            || (state != self.air
                && state != self.lava
                && self.name(state) == Some("minecraft:water"))
    }
}
#[derive(Debug)]
pub enum AquiferError {
    Sample(SampleError),
    InvalidGrid,
    OutsideGrid,
    Allocation,
    MissingBlock,
}
impl From<SampleError> for AquiferError {
    fn from(value: SampleError) -> Self {
        Self::Sample(value)
    }
}
impl From<DensityError> for AquiferError {
    fn from(value: DensityError) -> Self {
        Self::Sample(value.into())
    }
}
impl std::fmt::Display for AquiferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sample(e) => e.fmt(f),
            Self::InvalidGrid => f.write_str("aquifer grid is invalid or exceeds 16777216 cells"),
            Self::OutsideGrid => f.write_str("aquifer query lies outside its grid"),
            Self::Allocation => f.write_str("aquifer allocation failed"),
            Self::MissingBlock => f.write_str("aquifer registry lacks default air or lava"),
        }
    }
}
impl std::error::Error for AquiferError {}

/// The 12 grid cells around one anchor, in vanilla's `x, y, z` loop order.
#[derive(Clone, Copy)]
struct Cells {
    /// The cell's index in the grid's caches.
    index: [u32; 12],
    x: [i32; 12],
    y: [i32; 12],
    z: [i32; 12],
    /// `dx * dx + dz * dz` from the cell's location to the current column.
    horizontal: [i32; 12],
}
impl Cells {
    const EMPTY: Self = Self {
        index: [0; 12],
        x: [0; 12],
        y: [0; 12],
        z: [0; 12],
        horizontal: [0; 12],
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusScope {
    Unset,
    Volume,
    ColumnQuad(i32, i32),
}

/// The buffers a [`NoiseBasedAquifer`] refills for every volume, kept between chunks by its owner.
#[derive(Default)]
pub struct AquiferScratch {
    statuses: Vec<Option<FluidStatus>>,
    locations: Vec<i64>,
    points: Vec<[i32; 3]>,
    surfaces: FxHashMap<i64, i32>,        // LOOKUP
    scalar_surfaces: FxHashMap<i64, i32>, // LOOKUP
    surface_buffer: Vec<f32>,
}
impl AquiferScratch {
    /// Frees the buffers' memory.
    pub fn release(&mut self) {
        *self = Self::default();
    }
}
fn refill<T: Clone>(buffer: &mut Vec<T>, count: usize, value: T) -> Result<(), AquiferError> {
    buffer.clear();
    buffer
        .try_reserve_exact(count)
        .map_err(|_| AquiferError::Allocation)?;
    buffer.resize(count, value);
    Ok(())
}

pub struct NoiseBasedAquifer<P, F, B> {
    samplers: AquiferSamplers,
    picker: P,
    random: F,
    blocks: B,
    minimum: [i32; 3],
    size_x: i32,
    size_z: i32,
    statuses: Vec<Option<FluidStatus>>,
    locations: Vec<i64>,
    /// Each drawn location as `BlockPos.getX/Y/Z` read it back.
    points: Vec<[i32; 3]>,
    /// Bulk-prefilled (`sample_volume`) `[4, 1, 4]` preliminary surface levels.
    surfaces: FxHashMap<i64, i32>, // LOOKUP
    /// Scalar-miss (`sample_value`) `[4, 1, 4]` preliminary surface levels kept separate from `surfaces`.
    scalar_surfaces: FxHashMap<i64, i32>, // LOOKUP
    /// The bulk surface levels `sample_volume` writes before they enter `surfaces`.
    surface_buffer: Vec<f32>,
    /// Inclusive `[low_q, high_q]` quart bounds prefilled for the active volume.
    prefill_bounds: [[i32; 2]; 2],
    /// Active inclusive `[low_q, high_q]` lookup bounds (`prefill_bounds` or the column's 7×7 box).
    active_prefill: [[i32; 2]; 2],
    /// Which prefill boundary populated `statuses`; switching scopes clears `statuses`.
    status_scope: StatusScope,
    /// The anchor `cells` holds, once all 12 of its cells are in the grid.
    anchor: Option<[i32; 3]>,
    /// The column `cells.horizontal` was computed for.
    column: [i32; 2],
    cells: Cells,
    skip_above_y: i32,
    /// The volume's block columns, `[x, z]` from its minimum to its maximum.
    columns: [[i32; 2]; 2],
    schedule: bool,
}
impl<P: FluidPicker, F: PositionalRandom, B: AquiferBlockStates> NoiseBasedAquifer<P, F, B> {
    fn grid_bounds(
        volume: DensityVolume,
    ) -> Result<([i32; 3], [i32; 3], [i32; 3], usize), AquiferError> {
        let low = volume.minimum();
        let high = volume.maximum();
        let minimum = [
            low[0].wrapping_sub(5) >> 4,
            low[1].wrapping_add(1).div_euclid(12).wrapping_sub(1),
            low[2].wrapping_sub(5) >> 4,
        ];
        let maximum = [
            (high[0].wrapping_sub(5) >> 4).wrapping_add(1),
            high[1].wrapping_add(1).div_euclid(12).wrapping_add(1),
            (high[2].wrapping_sub(5) >> 4).wrapping_add(1),
        ];
        let sizes: [i32; 3] =
            std::array::from_fn(|i| maximum[i].wrapping_sub(minimum[i]).wrapping_add(1));
        let count = sizes
            .into_iter()
            .try_fold(1usize, |n, s| {
                if s > 0 {
                    n.checked_mul(s as usize)
                } else {
                    None
                }
            })
            .filter(|n| *n <= 16_777_216)
            .ok_or(AquiferError::InvalidGrid)?;
        Ok((minimum, maximum, sizes, count))
    }
    /// Constructs an aquifer with the caller's positional factory and shared sampler context.
    pub fn new(
        samplers: AquiferSamplers,
        picker: P,
        random: F,
        blocks: B,
        volume: DensityVolume,
        context: &mut SamplerContext,
    ) -> Result<Self, AquiferError> {
        Self::new_in(
            AquiferScratch::default(),
            samplers,
            picker,
            random,
            blocks,
            volume,
            context,
        )
    }
    /// [`Self::new`] refilling `scratch`'s buffers; [`Self::into_scratch`] returns them. A failure drops them.
    pub fn new_in(
        scratch: AquiferScratch,
        samplers: AquiferSamplers,
        picker: P,
        random: F,
        blocks: B,
        volume: DensityVolume,
        context: &mut SamplerContext,
    ) -> Result<Self, AquiferError> {
        let mut result = Self {
            samplers,
            picker,
            random,
            blocks,
            minimum: [0; 3],
            size_x: 0,
            size_z: 0,
            statuses: scratch.statuses,
            locations: scratch.locations,
            points: scratch.points,
            surfaces: scratch.surfaces,
            scalar_surfaces: scratch.scalar_surfaces,
            surface_buffer: scratch.surface_buffer,
            prefill_bounds: [[0; 2]; 2],
            active_prefill: [[0; 2]; 2],
            status_scope: StatusScope::Unset,
            anchor: None,
            column: [0; 2],
            cells: Cells::EMPTY,
            skip_above_y: 0,
            columns: [[0; 2]; 2],
            schedule: false,
        };
        result.reset(volume, context)?;
        Ok(result)
    }
    /// The buffers to construct the next aquifer in ([`Self::new_in`]).
    pub fn into_scratch(self) -> AquiferScratch {
        AquiferScratch {
            statuses: self.statuses,
            locations: self.locations,
            points: self.points,
            surfaces: self.surfaces,
            scalar_surfaces: self.scalar_surfaces,
            surface_buffer: self.surface_buffer,
        }
    }
    /// Re-targets this aquifer to `volume`, forgetting every cache: it then answers as [`Self::new`] would.
    pub fn reset(
        &mut self,
        volume: DensityVolume,
        context: &mut SamplerContext,
    ) -> Result<(), AquiferError> {
        let [prefill_min, prefill_max] = self.retarget(volume)?;
        self.surfaces.clear();
        self.scalar_surfaces.clear();
        let max_surface = self.max_surface_level(context, prefill_min, prefill_max)?;
        self.set_skip_above_y(max_surface);
        Ok(())
    }
    /// Re-targets this aquifer to `volume`, reusing bounded batch-local grid and surface caches.
    pub fn reconfigure(
        &mut self,
        volume: DensityVolume,
        context: &mut SamplerContext,
    ) -> Result<(), AquiferError> {
        let [prefill_min, prefill_max] = self.retarget(volume)?;
        if self.surfaces.len() > 65_536 {
            self.surfaces.clear();
        }
        if self.scalar_surfaces.len() > 65_536 {
            self.scalar_surfaces.clear();
        }
        let max_surface = self.max_surface_level_cached(context, prefill_min, prefill_max)?;
        self.set_skip_above_y(max_surface);
        Ok(())
    }
    /// Sizes the grid for `volume` and clears every per-volume state but the surface caches; returns the prefill box.
    fn retarget(&mut self, volume: DensityVolume) -> Result<[[i32; 2]; 2], AquiferError> {
        let low = volume.minimum();
        let high = volume.maximum();
        let (minimum, maximum, sizes, count) = Self::grid_bounds(volume)?;
        refill(&mut self.statuses, count, None)?;
        refill(&mut self.locations, count, i64::MAX)?;
        refill(&mut self.points, count, [0; 3])?;
        self.minimum = minimum;
        self.size_x = sizes[0];
        self.size_z = sizes[2];
        self.anchor = None;
        self.column = [0; 2];
        self.cells = Cells::EMPTY;
        self.columns = [[low[0], low[2]], [high[0], high[2]]];
        self.schedule = false;
        let prefill_min = [minimum[0].wrapping_shl(4), minimum[2].wrapping_shl(4)];
        let prefill_max = [
            maximum[0].wrapping_shl(4).wrapping_add(9),
            maximum[2].wrapping_shl(4).wrapping_add(9),
        ];
        self.prefill_bounds = [prefill_min.map(|v| v >> 2), prefill_max.map(|v| v >> 2)];
        self.active_prefill = self.prefill_bounds;
        self.status_scope = StatusScope::Unset;
        Ok([prefill_min, prefill_max])
    }
    fn set_skip_above_y(&mut self, max_surface: i32) {
        let skip_grid = max_surface
            .wrapping_add(8)
            .wrapping_add(12)
            .div_euclid(12)
            .wrapping_add(1);
        self.skip_above_y = skip_grid.wrapping_mul(12).wrapping_add(11).wrapping_sub(1);
    }
    /// Inclusive `[low_q, high_q]` quart bounds a standalone `(x, z)` aquifer prefills via `sample_volume`.
    #[inline(always)]
    fn standalone_prefill_bounds(x: i32, z: i32) -> [[i32; 2]; 2] {
        let min_x = x.wrapping_sub(5) >> 4;
        let max_x = min_x.wrapping_add(1);
        let min_z = z.wrapping_sub(5) >> 4;
        let max_z = min_z.wrapping_add(1);
        [
            [min_x.wrapping_shl(4) >> 2, min_z.wrapping_shl(4) >> 2],
            [
                max_x.wrapping_shl(4).wrapping_add(9) >> 2,
                max_z.wrapping_shl(4).wrapping_add(9) >> 2,
            ],
        ]
    }
    /// Exact standalone `skip_above_y` for `(x, z)` derived from the bulk `surfaces` cache.
    pub fn skip_above_y_for_column(&self, x: i32, z: i32) -> Option<i32> {
        let [[low_x, low_z], [high_x, high_z]] = Self::standalone_prefill_bounds(x, z);
        let size_x = high_x.wrapping_sub(low_x).wrapping_add(1);
        let size_z = high_z.wrapping_sub(low_z).wrapping_add(1);
        if size_x <= 0 || size_z <= 0 {
            return None;
        }
        let mut maximum = i32::MIN;
        for dz in 0..size_z {
            let bz = low_z.wrapping_add(dz).wrapping_shl(2);
            for dx in 0..size_x {
                let bx = low_x.wrapping_add(dx).wrapping_shl(2);
                let &value = self.surfaces.get(&ChunkPos::new(bx, bz).pack())?;
                maximum = maximum.max(value);
            }
        }
        let max_surface = maximum.wrapping_add(8);
        let skip_grid = max_surface.wrapping_add(12).div_euclid(12).wrapping_add(1);
        Some(skip_grid.wrapping_mul(12).wrapping_add(11).wrapping_sub(1))
    }
    /// Read-only diagnostic state; enumeration never populates a cache.
    pub fn cached_cells(&self) -> impl Iterator<Item = (i64, Option<FluidStatus>)> + '_ {
        self.locations
            .iter()
            .copied()
            .zip(self.statuses.iter().copied())
    }
    pub fn cached_surfaces(&self) -> impl Iterator<Item = (i64, i32)> + '_ {
        self.surfaces
            .iter()
            .chain(self.scalar_surfaces.iter()) // ORDER-FREE: callers sort
            .map(|(key, value)| (*key, *value))
    }
    pub fn should_schedule_fluid_update(&self) -> bool {
        self.schedule
    }
    pub fn skip_sampling_above_y(&self) -> i32 {
        self.skip_above_y
    }
    /// The fill decided a block without this aquifer. Both old decisions
    /// (positive density and air above the skip height) cleared the pending
    /// fluid update, so the caller reproduces that side effect.
    pub fn note_skipped(&mut self) {
        self.schedule = false;
    }
    /// The y above which a non-positive density is the global fluid's air: above
    /// the skip height, `compute_substance` answers the picker's fluid below its
    /// level and air at or above it, so the picker's bound over this volume's
    /// columns decides it. `None` when the picker can't bound its level there.
    pub fn air_above_y(&self) -> Option<i32> {
        let [min, max] = self.columns;
        self.picker
            .level_bound(min, max)
            .map(|level| self.skip_above_y.max(level))
    }
    fn sample(
        &self,
        field: AquiferField,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f64, AquiferError> {
        Ok(self.samplers.get(field).sample_value(context, position)? as f64)
    }
    fn surface_level(
        &mut self,
        context: &mut SamplerContext,
        x: i32,
        z: i32,
    ) -> Result<i32, AquiferError> {
        let qx = x >> 2;
        let qz = z >> 2;
        let bx = qx.wrapping_shl(2);
        let bz = qz.wrapping_shl(2);
        let key = ChunkPos::new(bx, bz).pack();
        let [low, high] = self.active_prefill;
        let in_prefill = (qx.wrapping_sub(low[0]) as u32) <= (high[0].wrapping_sub(low[0]) as u32)
            && (qz.wrapping_sub(low[1]) as u32) <= (high[1].wrapping_sub(low[1]) as u32);
        if in_prefill {
            if let Some(&level) = self.surfaces.get(&key) {
                return Ok(level);
            }
            let volume = DensityVolume::new([1, 1, 1], [bx, 0, bz], [4, 1, 4])?;
            let mut value = [0.0f32; 1];
            self.samplers
                .get(AquiferField::SurfaceLevel)
                .sample_volume(context, &mut value, volume)?;
            let level = (value[0] as f64).floor() as i32;
            self.surfaces.insert(key, level);
            return Ok(level);
        }
        if let Some(&level) = self.scalar_surfaces.get(&key) {
            return Ok(level);
        }
        // Isolate caches in column-quad scope so wider chunk bulk prefills cannot satisfy scalar misses.
        let sampled = if matches!(self.status_scope, StatusScope::ColumnQuad(_, _)) {
            context.with_isolated_caches(|ctx| {
                self.sample(AquiferField::SurfaceLevel, ctx, [bx, 0, bz])
            })
        } else {
            self.sample(AquiferField::SurfaceLevel, context, [bx, 0, bz])
        }?;
        let level = sampled.floor() as i32;
        self.scalar_surfaces.insert(key, level);
        Ok(level)
    }
    fn max_surface_level(
        &mut self,
        context: &mut SamplerContext,
        minimum: [i32; 2],
        maximum: [i32; 2],
    ) -> Result<i32, AquiferError> {
        let low = minimum.map(|v| v >> 2);
        let high = maximum.map(|v| v >> 2);
        let sizes: [i32; 2] = std::array::from_fn(|i| high[i].wrapping_sub(low[i]).wrapping_add(1));
        let volume = DensityVolume::new(
            [sizes[0], 1, sizes[1]],
            [low[0].wrapping_shl(2), 0, low[1].wrapping_shl(2)],
            [4, 1, 4],
        )?;
        if volume.size() > 2_097_152 {
            return Err(AquiferError::InvalidGrid);
        }
        refill(&mut self.surface_buffer, volume.size(), 0.)?;
        self.samplers
            .get(AquiferField::SurfaceLevel)
            .sample_volume(context, &mut self.surface_buffer, volume)?;
        self.surfaces
            .try_reserve(volume.size())
            .map_err(|_| AquiferError::Allocation)?;
        let mut maximum = i32::MIN;
        let mut index = 0;
        for z in 0..sizes[1] {
            for x in 0..sizes[0] {
                let value = (self.surface_buffer[index] as f64).floor() as i32;
                index += 1;
                self.surfaces.insert(
                    ChunkPos::new(
                        low[0].wrapping_add(x).wrapping_shl(2),
                        low[1].wrapping_add(z).wrapping_shl(2),
                    )
                    .pack(),
                    value,
                );
                maximum = maximum.max(value);
            }
        }
        Ok(maximum)
    }
    /// Like [`Self::max_surface_level`], reusing cached `[4, 1, 4]` entries and sampling only the missing bounding box.
    fn max_surface_level_cached(
        &mut self,
        context: &mut SamplerContext,
        minimum: [i32; 2],
        maximum: [i32; 2],
    ) -> Result<i32, AquiferError> {
        let low = minimum.map(|v| v >> 2);
        let high = maximum.map(|v| v >> 2);
        let sizes: [i32; 2] = std::array::from_fn(|i| high[i].wrapping_sub(low[i]).wrapping_add(1));
        if sizes[0] <= 0 || sizes[1] <= 0 {
            return Err(AquiferError::InvalidGrid);
        }
        let total = (sizes[0] as usize)
            .checked_mul(sizes[1] as usize)
            .filter(|&n| n <= 2_097_152)
            .ok_or(AquiferError::InvalidGrid)?;
        if self.surfaces.is_empty() {
            return self.max_surface_level(context, minimum, maximum);
        }
        let mut max_val = i32::MIN;
        let mut miss_min_x = i32::MAX;
        let mut miss_max_x = i32::MIN;
        let mut miss_min_z = i32::MAX;
        let mut miss_max_z = i32::MIN;
        for z in 0..sizes[1] {
            let bz = low[1].wrapping_add(z).wrapping_shl(2);
            for x in 0..sizes[0] {
                let bx = low[0].wrapping_add(x).wrapping_shl(2);
                if let Some(&value) = self.surfaces.get(&ChunkPos::new(bx, bz).pack()) {
                    max_val = max_val.max(value);
                } else {
                    miss_min_x = miss_min_x.min(x);
                    miss_max_x = miss_max_x.max(x);
                    miss_min_z = miss_min_z.min(z);
                    miss_max_z = miss_max_z.max(z);
                }
            }
        }
        if miss_min_x <= miss_max_x {
            let miss_sx = miss_max_x - miss_min_x + 1;
            let miss_sz = miss_max_z - miss_min_z + 1;
            let volume = DensityVolume::new(
                [miss_sx, 1, miss_sz],
                [
                    low[0].wrapping_add(miss_min_x).wrapping_shl(2),
                    0,
                    low[1].wrapping_add(miss_min_z).wrapping_shl(2),
                ],
                [4, 1, 4],
            )?;
            refill(&mut self.surface_buffer, volume.size(), 0.)?;
            self.samplers
                .get(AquiferField::SurfaceLevel)
                .sample_volume(context, &mut self.surface_buffer, volume)?;
            let _ = total;
            self.surfaces
                .try_reserve(volume.size())
                .map_err(|_| AquiferError::Allocation)?;
            let mut index = 0;
            for dz in 0..miss_sz {
                let bz = low[1]
                    .wrapping_add(miss_min_z)
                    .wrapping_add(dz)
                    .wrapping_shl(2);
                for dx in 0..miss_sx {
                    let bx = low[0]
                        .wrapping_add(miss_min_x)
                        .wrapping_add(dx)
                        .wrapping_shl(2);
                    let value = (self.surface_buffer[index] as f64).floor() as i32;
                    index += 1;
                    self.surfaces.insert(ChunkPos::new(bx, bz).pack(), value);
                    max_val = max_val.max(value);
                }
            }
        }
        Ok(max_val)
    }
    fn grid_index(&self, position: [i32; 3]) -> Result<usize, AquiferError> {
        let relative: [i32; 3] = std::array::from_fn(|i| position[i].wrapping_sub(self.minimum[i]));
        // Vanilla checks the final array index, rather than each coordinate.
        let index = relative[1]
            .wrapping_mul(self.size_z)
            .wrapping_add(relative[2])
            .wrapping_mul(self.size_x)
            .wrapping_add(relative[0]);
        if index < 0 || index as usize >= self.locations.len() {
            return Err(AquiferError::OutsideGrid);
        }
        Ok(index as usize)
    }
    /// Loads the 12 cells around `grid` for the column `[x, z]`, drawing missing
    /// locations in vanilla's loop order. A cell outside the grid stops the
    /// loop where vanilla's index check would, and leaves no anchor cached.
    #[inline(never)]
    fn load_cells(&mut self, grid: [i32; 3], column: [i32; 2]) -> Result<(), AquiferError> {
        // The fill walks each column down: one anchor down, the 8 cells at the
        // old anchor's y and the y below stay. Their slots move up by one y
        // (2 slots); the 4 cells below are new, and vanilla's loop meets them
        // in the same order (slots 0, 1, 6, 7) with only drawn cells between.
        let down = self.anchor == Some([grid[0], grid[1].wrapping_add(1), grid[2]]);
        self.anchor = None;
        if down {
            let cells = &mut self.cells;
            for to in [11, 10, 9, 8, 5, 4, 3, 2] {
                cells.index[to] = cells.index[to - 2];
                cells.x[to] = cells.x[to - 2];
                cells.y[to] = cells.y[to - 2];
                cells.z[to] = cells.z[to - 2];
                cells.horizontal[to] = cells.horizontal[to - 2];
            }
            for (slot, dx, dz) in [(0, 0, 0), (1, 0, 1), (6, 1, 0), (7, 1, 1)] {
                self.load_cell(slot, [dx, -1, dz], grid, column)?;
            }
            if self.column != column {
                self.column = column;
                self.measure_column();
            }
        } else {
            let mut slot = 0;
            for dx in 0..=1i32 {
                for dy in -1..=1i32 {
                    for dz in 0..=1i32 {
                        self.load_cell(slot, [dx, dy, dz], grid, column)?;
                        slot += 1;
                    }
                }
            }
            self.column = column;
        }
        self.anchor = Some(grid);
        Ok(())
    }
    #[inline(always)]
    fn load_cell(
        &mut self,
        slot: usize,
        [dx, dy, dz]: [i32; 3],
        grid: [i32; 3],
        [x, z]: [i32; 2],
    ) -> Result<(), AquiferError> {
        let cell = [
            grid[0].wrapping_add(dx),
            grid[1].wrapping_add(dy),
            grid[2].wrapping_add(dz),
        ];
        let index = self.grid_index(cell)?;
        if self.locations[index] == i64::MAX {
            let mut random = self.random.at(BlockPos::new(cell[0], cell[1], cell[2]));
            let px = cell[0]
                .wrapping_shl(4)
                .wrapping_add(random.next_int_bound(10).expect("positive bound"));
            let py = cell[1]
                .wrapping_mul(12)
                .wrapping_add(random.next_int_bound(9).expect("positive bound"));
            let pz = cell[2]
                .wrapping_shl(4)
                .wrapping_add(random.next_int_bound(10).expect("positive bound"));
            let location = BlockPos::new(px, py, pz).pack();
            let point = BlockPos::unpack(location);
            self.locations[index] = location;
            self.points[index] = [point.x, point.y, point.z];
        }
        let [px, py, pz] = self.points[index];
        let (ax, az) = (px.wrapping_sub(x), pz.wrapping_sub(z));
        // The grid holds at most 16777216 cells, so indices fit.
        self.cells.index[slot] = index as u32;
        self.cells.x[slot] = px;
        self.cells.y[slot] = py;
        self.cells.z[slot] = pz;
        self.cells.horizontal[slot] = ax.wrapping_mul(ax).wrapping_add(az.wrapping_mul(az));
        Ok(())
    }
    /// Recomputes every cell's horizontal distance to `column`.
    fn measure_column(&mut self) {
        let [x, z] = self.column;
        for i in 0..12 {
            let ax = self.cells.x[i].wrapping_sub(x);
            let az = self.cells.z[i].wrapping_sub(z);
            self.cells.horizontal[i] = ax.wrapping_mul(ax).wrapping_add(az.wrapping_mul(az));
        }
    }
    #[inline(always)]
    fn status(
        &mut self,
        context: &mut SamplerContext,
        index: usize,
    ) -> Result<FluidStatus, AquiferError> {
        match self.statuses[index] {
            Some(status) => Ok(status),
            None => self.compute_status(context, index),
        }
    }
    #[inline(never)]
    fn compute_status(
        &mut self,
        context: &mut SamplerContext,
        index: usize,
    ) -> Result<FluidStatus, AquiferError> {
        let [x, y, z] = self.points[index];
        let status = self.compute_fluid(context, [x, y, z])?;
        self.statuses[index] = Some(status);
        Ok(status)
    }
    fn compute_fluid(
        &mut self,
        context: &mut SamplerContext,
        [x, y, z]: [i32; 3],
    ) -> Result<FluidStatus, AquiferError> {
        let global = self.picker.compute([x, y, z]);
        let upper = y.wrapping_add(12);
        let lower = y.wrapping_sub(12);
        let mut minimum = i32::MAX;
        let mut center_fluid = false;
        for [dx, dz] in SURFACE_OFFSETS {
            let sx = x.wrapping_add(dx.wrapping_mul(16));
            let sz = z.wrapping_add(dz.wrapping_mul(16));
            let surface = self.surface_level(context, sx, sz)?;
            let adjusted = surface.wrapping_add(8);
            let center = dx == 0 && dz == 0;
            if center && lower > adjusted {
                return Ok(global);
            }
            let above = upper > adjusted;
            if above || center {
                let status = self.picker.compute([sx, adjusted, sz]);
                if !self.blocks.is_air(status.at(adjusted, self.blocks.air())) {
                    if center {
                        center_fluid = true;
                    }
                    if above {
                        return Ok(status);
                    }
                }
            }
            minimum = minimum.min(surface);
        }
        let level =
            self.compute_surface_level(context, [x, y, z], global, minimum, center_fluid)?;
        let mut state = global.state;
        if level <= -10
            && level != WAY_BELOW_MIN_Y
            && state != self.blocks.lava()
            && self
                .sample(
                    AquiferField::Lava,
                    context,
                    [x.div_euclid(64), y.div_euclid(40), z.div_euclid(64)],
                )?
                .abs()
                > 0.3
        {
            state = self.blocks.lava();
        }
        Ok(FluidStatus { level, state })
    }
    fn compute_surface_level(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
        global: FluidStatus,
        minimum: i32,
        center_fluid: bool,
    ) -> Result<i32, AquiferError> {
        let [x, y, z] = position;
        let (dry, flooded) = if self.sample(AquiferField::Exclusion, context, position)? > 0. {
            (-1., -1.)
        } else {
            let distance = minimum.wrapping_add(8).wrapping_sub(y);
            let factor = if center_fluid {
                let alpha = (distance as f64 - 0.) / (64. - 0.);
                if alpha < 0. {
                    1.
                } else if alpha > 1. {
                    0.
                } else {
                    1. + alpha * (0. - 1.)
                }
            } else {
                0.
            };
            let value = self
                .sample(AquiferField::Floodedness, context, position)?
                .clamp(-1., 1.);
            let alpha = (factor - 1.) / (0. - 1.);
            let threshold_flooded = -0.3 + alpha * (0.8 - -0.3);
            let threshold_dry = -0.8 + alpha * (0.4 - -0.8);
            (value - threshold_dry, value - threshold_flooded)
        };
        if flooded > 0. {
            return Ok(global.level);
        }
        if dry > 0. {
            let spread = self.samplers.get(AquiferField::Spread).sample_value(
                context,
                [x.div_euclid(16), y.div_euclid(40), z.div_euclid(16)],
            )? * 10.;
            let offset = ((spread as f64 / 3.).floor() as i32).wrapping_mul(3);
            return Ok(minimum.min(
                y.div_euclid(40)
                    .wrapping_mul(40)
                    .wrapping_add(20)
                    .wrapping_add(offset),
            ));
        }
        Ok(WAY_BELOW_MIN_Y)
    }
    fn pressure(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
        memo: &mut f64,
        a: FluidStatus,
        b: FluidStatus,
    ) -> Result<f64, AquiferError> {
        let y = position[1];
        let sa = a.at(y, self.blocks.air());
        let sb = b.at(y, self.blocks.air());
        if (self.blocks.is_lava(sa) && self.blocks.is_water(sb))
            || (self.blocks.is_water(sa) && self.blocks.is_lava(sb))
        {
            return Ok(2.);
        }
        let gap = a.level.wrapping_sub(b.level).wrapping_abs();
        if gap == 0 {
            return Ok(0.);
        }
        let midpoint = 0.5 * a.level.wrapping_add(b.level) as f64;
        let dy = y as f64 + 0.5 - midpoint;
        let edge = gap as f64 / 2. - dy.abs();
        let q = if dy > 0. {
            let n = 0. + edge;
            if n > 0. { n / 1.5 } else { n / 2.5 }
        } else {
            let n = 3. + edge;
            if n > 0. { n / 3. } else { n / 10. }
        };
        let barrier = if q < -2. || q > 2. {
            0.
        } else {
            if memo.is_nan() {
                *memo = self.sample(AquiferField::Barrier, context, position)?;
            }
            *memo
        };
        Ok(2. * (barrier + q))
    }
    pub fn compute_substance(
        &mut self,
        context: &mut SamplerContext,
        position: [i32; 3],
        density: f64,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        self.compute_substance_in_scope(
            context,
            position,
            density,
            self.skip_above_y,
            StatusScope::Volume,
            self.prefill_bounds,
        )
    }
    /// Like [`Self::compute_substance`], scoped to the column's `skip_above_y` and standalone 7×7 prefill box.
    pub fn compute_substance_with_skip(
        &mut self,
        context: &mut SamplerContext,
        [x, y, z]: [i32; 3],
        density: f64,
        skip_above_y: i32,
    ) -> Result<Option<BlockStateId>, AquiferError> {
        let scope = StatusScope::ColumnQuad(x.wrapping_sub(5) >> 4, z.wrapping_sub(5) >> 4);
        let prefill = Self::standalone_prefill_bounds(x, z);
        self.compute_substance_in_scope(context, [x, y, z], density, skip_above_y, scope, prefill)
    }
    fn compute_substance_in_scope(
        &mut self,
        context: &mut SamplerContext,
        [x, y, z]: [i32; 3],
        density: f64,
        skip_above_y: i32,
        scope: StatusScope,
        prefill: [[i32; 2]; 2],
    ) -> Result<Option<BlockStateId>, AquiferError> {
        if density > 0. {
            self.schedule = false;
            return Ok(None);
        }
        let global = self.picker.compute([x, y, z]);
        if y > skip_above_y {
            self.schedule = false;
            return Ok(Some(global.at(y, self.blocks.air())));
        }
        if self.blocks.is_lava(global.at(y, self.blocks.air())) {
            self.schedule = false;
            return Ok(Some(self.blocks.lava()));
        }
        if self.status_scope != scope {
            if self.status_scope != StatusScope::Unset {
                self.statuses.fill(None);
            }
            self.status_scope = scope;
            self.active_prefill = prefill;
        }
        let (distances, indices) = self.closest([x, y, z])?;
        self.resolve(context, [x, y, z], density, distances, indices)
    }
    /// The squared distances to the 4 cell locations closest to the block, and
    /// their grid indices, closest first.
    #[inline(always)]
    fn closest(&mut self, [x, y, z]: [i32; 3]) -> Result<([i32; 4], [usize; 4]), AquiferError> {
        let grid = [
            x.wrapping_sub(5) >> 4,
            y.wrapping_add(1).div_euclid(12),
            z.wrapping_sub(5) >> 4,
        ];
        if self.anchor != Some(grid) {
            self.load_cells(grid, [x, z])?;
        } else if self.column != [x, z] {
            self.column = [x, z];
            self.measure_column();
        }
        let mut distances = [i32::MAX; 4];
        let mut indices = [0usize; 4];
        for i in 0..12 {
            let ay = self.cells.y[i].wrapping_sub(y);
            let distance = self.cells.horizontal[i].wrapping_add(ay.wrapping_mul(ay));
            let index = self.cells.index[i] as usize;
            // Equal distances insert before existing entries, as in vanilla.
            if distance <= distances[0] {
                distances = [distance, distances[0], distances[1], distances[2]];
                indices = [index, indices[0], indices[1], indices[2]];
            } else if distance <= distances[1] {
                distances[3] = distances[2];
                distances[2] = distances[1];
                distances[1] = distance;
                indices[3] = indices[2];
                indices[2] = indices[1];
                indices[1] = index;
            } else if distance <= distances[2] {
                distances[3] = distances[2];
                distances[2] = distance;
                indices[3] = indices[2];
                indices[2] = index;
            } else if distance <= distances[3] {
                distances[3] = distance;
                indices[3] = index;
            }
        }
        Ok((distances, indices))
    }
    /// The block's substance from its 4 closest cells.
    #[inline(always)]
    fn resolve(
        &mut self,
        context: &mut SamplerContext,
        [x, y, z]: [i32; 3],
        density: f64,
        distances: [i32; 4],
        indices: [usize; 4],
    ) -> Result<Option<BlockStateId>, AquiferError> {
        let a = self.status(context, indices[0])?;
        let s01 = similarity(distances[0], distances[1]);
        let candidate = a.at(y, self.blocks.air());
        if s01 <= 0. {
            self.schedule = if s01 >= FLOWING_UPDATE_SIMILARITY {
                a != self.status(context, indices[1])?
            } else {
                false
            };
            return Ok(Some(candidate));
        }
        if self.blocks.is_water(candidate)
            && self.blocks.is_lava(
                self.picker
                    .compute([x, y.wrapping_sub(1), z])
                    .at(y.wrapping_sub(1), self.blocks.air()),
            )
        {
            self.schedule = true;
            return Ok(Some(candidate));
        }
        let mut memo = f64::NAN;
        let b = self.status(context, indices[1])?;
        if density + s01 * self.pressure(context, [x, y, z], &mut memo, a, b)? > 0. {
            self.schedule = false;
            return Ok(None);
        }
        let c = self.status(context, indices[2])?;
        let s02 = similarity(distances[0], distances[2]);
        if s02 > 0.
            && density + s01 * s02 * self.pressure(context, [x, y, z], &mut memo, a, c)? > 0.
        {
            self.schedule = false;
            return Ok(None);
        }
        let s12 = similarity(distances[1], distances[2]);
        if s12 > 0.
            && density + s01 * s12 * self.pressure(context, [x, y, z], &mut memo, b, c)? > 0.
        {
            self.schedule = false;
            return Ok(None);
        }
        self.schedule = a != b
            || (s12 >= FLOWING_UPDATE_SIMILARITY && b != c)
            || (s02 >= FLOWING_UPDATE_SIMILARITY && a != c)
            || (s02 >= FLOWING_UPDATE_SIMILARITY
                && similarity(distances[0], distances[3]) >= FLOWING_UPDATE_SIMILARITY
                && a != self.status(context, indices[3])?);
        Ok(Some(candidate))
    }
}
fn similarity(a: i32, b: i32) -> f64 {
    1. - b.wrapping_sub(a) as f64 / 25.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::aquifer::GlobalFluidPicker;
    use std::sync::Arc;
    use sunrise_core::nbt::Tag;
    use sunrise_core::{density::DensitySampler, random::LegacyPositionalRandom};

    /// States as `(name, level)`; each name's first state is its default.
    fn registry(states: &[(&str, &str)]) -> BlockRegistry {
        let mut defaults = Vec::new();
        for (id, (name, _)) in states.iter().enumerate() {
            if !defaults.iter().any(|(n, _)| n == name) {
                defaults.push((*name, Tag::Int(id as i32)));
            }
        }
        let states = states.iter().map(|(name, level)| {
            let id = ("id", Tag::String((*name).into()));
            match *level {
                "" => Tag::compound([id]),
                level => Tag::compound([
                    id,
                    (
                        "properties",
                        Tag::compound([("level", Tag::String(level.into()))]),
                    ),
                ]),
            }
        });
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states.collect())),
            ("defaults", Tag::compound(defaults)),
        ]))
        .unwrap()
    }
    const STATES: [(&str, &str); 10] = [
        ("minecraft:stone", ""),
        ("minecraft:water", "0"),
        ("minecraft:water", "3"),
        ("minecraft:lava", "0"),
        ("minecraft:lava", "5"),
        ("minecraft:air", ""),
        ("minecraft:cave_air", ""),
        ("minecraft:void_air", ""),
        ("minecraft:lava_cauldron", ""),
        ("minecraft:waterlogged", ""),
    ];

    /// The block classification before its default-state shortcuts: every
    /// state reads its name.
    struct NameBlocks<'a>(RegistryAquiferBlockStates<'a>);
    impl AquiferBlockStates for NameBlocks<'_> {
        fn air(&self) -> BlockStateId {
            self.0.air
        }
        fn lava(&self) -> BlockStateId {
            self.0.lava
        }
        fn is_air(&self, state: BlockStateId) -> bool {
            matches!(
                self.0.name(state),
                Some("minecraft:air" | "minecraft:cave_air" | "minecraft:void_air")
            )
        }
        fn is_lava(&self, state: BlockStateId) -> bool {
            self.0.name(state) == Some("minecraft:lava")
        }
        fn is_water(&self, state: BlockStateId) -> bool {
            self.0.name(state) == Some("minecraft:water")
        }
    }

    #[test]
    fn block_classification_matches_the_names() {
        // With and without a water default. IDs past the end name no block.
        let no_water = [
            ("minecraft:air", ""),
            ("minecraft:lava", ""),
            ("minecraft:stone", ""),
        ];
        for registry in [registry(&STATES), registry(&no_water)] {
            let fast = RegistryAquiferBlockStates::new(&registry).unwrap();
            let names = NameBlocks(RegistryAquiferBlockStates::new(&registry).unwrap());
            for id in 0..registry.len() as u32 + 3 {
                let state = BlockStateId(id);
                assert_eq!(fast.is_air(state), names.is_air(state), "{id}");
                assert_eq!(fast.is_lava(state), names.is_lava(state), "{id}");
                assert_eq!(fast.is_water(state), names.is_water(state), "{id}");
            }
        }
    }

    /// A cheap, position-dependent stand-in for a noise root, spread over
    /// `base .. base + span`, so every aquifer branch is reached.
    #[derive(Debug)]
    struct Pattern {
        salt: u32,
        base: f32,
        span: f32,
    }
    impl DensitySampler for Pattern {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            [x, y, z]: [i32; 3],
        ) -> Result<f32, SampleError> {
            Ok(self.base + hash(self.salt, x, y, z) as f32 / 16_777_216. * self.span)
        }
    }
    fn hash(salt: u32, x: i32, y: i32, z: i32) -> u32 {
        let mut h = (x as u32).wrapping_mul(0x9e37_79b9)
            ^ (y as u32).wrapping_mul(0x85eb_ca6b)
            ^ (z as u32).wrapping_mul(0xc2b2_ae35)
            ^ salt.wrapping_mul(0x2718_2818);
        h ^= h >> 15;
        h = h.wrapping_mul(0x2545_f491);
        h ^= h >> 13;
        h >> 8
    }
    fn samplers() -> AquiferSamplers {
        let pattern =
            |salt, base, span| Arc::new(Pattern { salt, base, span }) as Arc<dyn DensitySampler>;
        // AquiferField::ALL order: barrier, floodedness, spread, lava,
        // exclusion, surface level. Surfaces from deep below the lava level
        // to above sea level, so cells reach every fluid rule.
        AquiferSamplers::new([
            pattern(1, -1.5, 3.),
            pattern(2, -1.2, 2.4),
            pattern(3, -1., 2.),
            pattern(4, -0.6, 1.2),
            pattern(5, -1., 1.3),
            pattern(6, -90., 190.),
        ])
    }

    /// The closest-cell search before the cell arrays, kept verbatim: a
    /// neighbourhood of packed locations, a column cache and a two-array
    /// insertion.
    #[derive(Default)]
    struct Previous {
        neighborhood: Option<([i32; 3], [(usize, BlockPos); 12])>,
        cached_col: [i32; 2],
        cached_y_anchor: i32,
        cached_h: [i32; 12],
        cached_py: [i32; 12],
        cached_indices: [usize; 12],
    }
    type NameAquifer<'a> =
        NoiseBasedAquifer<GlobalFluidPicker, LegacyPositionalRandom, NameBlocks<'a>>;
    impl Previous {
        fn compute_substance(
            &mut self,
            this: &mut NameAquifer<'_>,
            context: &mut SamplerContext,
            [x, y, z]: [i32; 3],
            density: f64,
        ) -> Result<Option<BlockStateId>, AquiferError> {
            if density > 0. {
                this.schedule = false;
                return Ok(None);
            }
            let global = this.picker.compute([x, y, z]);
            if y > this.skip_above_y {
                this.schedule = false;
                return Ok(Some(global.at(y, this.blocks.air())));
            }
            if this.blocks.is_lava(global.at(y, this.blocks.air())) {
                this.schedule = false;
                return Ok(Some(this.blocks.lava()));
            }
            let grid = [
                x.wrapping_sub(5) >> 4,
                y.wrapping_add(1).div_euclid(12),
                z.wrapping_sub(5) >> 4,
            ];
            if self.neighborhood.as_ref().map(|(key, _)| *key) != Some(grid) {
                let mut entries = [(0, BlockPos::default()); 12];
                let mut next = 0;
                for dx in 0..=1i32 {
                    for dy in -1..=1i32 {
                        for dz in 0..=1i32 {
                            let cell = [
                                grid[0].wrapping_add(dx),
                                grid[1].wrapping_add(dy),
                                grid[2].wrapping_add(dz),
                            ];
                            let index = this.grid_index(cell)?;
                            if this.locations[index] == i64::MAX {
                                let mut random =
                                    this.random.at(BlockPos::new(cell[0], cell[1], cell[2]));
                                let px = cell[0].wrapping_shl(4).wrapping_add(
                                    random.next_int_bound(10).expect("positive bound"),
                                );
                                let py = cell[1].wrapping_mul(12).wrapping_add(
                                    random.next_int_bound(9).expect("positive bound"),
                                );
                                let pz = cell[2].wrapping_shl(4).wrapping_add(
                                    random.next_int_bound(10).expect("positive bound"),
                                );
                                this.locations[index] = BlockPos::new(px, py, pz).pack();
                                // The status cache reads the unpacked location.
                                let point = BlockPos::unpack(this.locations[index]);
                                this.points[index] = [point.x, point.y, point.z];
                            }
                            entries[next] = (index, BlockPos::unpack(this.locations[index]));
                            next += 1;
                        }
                    }
                }
                self.neighborhood = Some((grid, entries));
            }
            if x != self.cached_col[0] || z != self.cached_col[1] || grid[1] != self.cached_y_anchor
            {
                self.cached_col = [x, z];
                self.cached_y_anchor = grid[1];
                let entries = &self
                    .neighborhood
                    .as_ref()
                    .expect("populated neighborhood")
                    .1;
                for i in 0..12 {
                    let (index, point) = entries[i];
                    let ax = point.x.wrapping_sub(x);
                    let az = point.z.wrapping_sub(z);
                    self.cached_indices[i] = index;
                    self.cached_h[i] = ax.wrapping_mul(ax).wrapping_add(az.wrapping_mul(az));
                    self.cached_py[i] = point.y;
                }
            }
            let mut distances = [i32::MAX; 4];
            let mut indices = [0usize; 4];
            for i in 0..12 {
                let ay = self.cached_py[i].wrapping_sub(y);
                let distance = self.cached_h[i].wrapping_add(ay.wrapping_mul(ay));
                let index = self.cached_indices[i];
                if distance <= distances[0] {
                    distances = [distance, distances[0], distances[1], distances[2]];
                    indices = [index, indices[0], indices[1], indices[2]];
                } else if distance <= distances[1] {
                    distances[3] = distances[2];
                    distances[2] = distances[1];
                    distances[1] = distance;
                    indices[3] = indices[2];
                    indices[2] = indices[1];
                    indices[1] = index;
                } else if distance <= distances[2] {
                    distances[3] = distances[2];
                    distances[2] = distance;
                    indices[3] = indices[2];
                    indices[2] = index;
                } else if distance <= distances[3] {
                    distances[3] = distance;
                    indices[3] = index;
                }
            }
            this.resolve(context, [x, y, z], density, distances, indices)
        }
    }

    /// The cell arrays, the inlined status cache and the default-state
    /// classification answer what the code before them answered, bit for bit:
    /// the same block (or default block), the same pending fluid update and the
    /// same errors, then the same cached locations, statuses and surfaces.
    /// Columns are swept top-down as the noise fill does (ocean water, the
    /// lava level below -54, cave air with barriers between aquifers), then
    /// blocks are asked in a scrambled order, then outside the grid.
    #[test]
    fn substance_matches_the_previous_code_bit_for_bit() {
        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let picker = GlobalFluidPicker::new(63, water, lava, air);
        for (seed, chunk) in [(7, [0, 0]), (-3, [-5, 12]), (12345, [31, -32])] {
            let volume =
                DensityVolume::new([16, 384, 16], [chunk[0] * 16, -64, chunk[1] * 16], [1; 3])
                    .unwrap();
            let mut context = SamplerContext::cached();
            let mut candidate = NoiseBasedAquifer::new(
                samplers(),
                picker,
                LegacyPositionalRandom::new(seed),
                RegistryAquiferBlockStates::new(&registry).unwrap(),
                volume,
                &mut context,
            )
            .unwrap();
            let mut reference = NoiseBasedAquifer::new(
                samplers(),
                picker,
                LegacyPositionalRandom::new(seed),
                NameBlocks(RegistryAquiferBlockStates::new(&registry).unwrap()),
                volume,
                &mut context,
            )
            .unwrap();
            let mut previous = Previous {
                cached_col: [i32::MIN, i32::MIN],
                cached_y_anchor: i32::MIN,
                ..Previous::default()
            };
            assert_eq!(
                candidate.skip_sampling_above_y(),
                reference.skip_sampling_above_y()
            );
            let [bx, bz] = [chunk[0] * 16, chunk[1] * 16];
            let mut positions = Vec::new();
            for z in 0..16 {
                for x in 0..16 {
                    for y in (-64..320).rev() {
                        positions.push([bx + x, y, bz + z]);
                    }
                }
            }
            positions.extend((0..20_000).map(|i| {
                let h = hash(seed as u32, i, 0, 0);
                let y = -64 + (hash(9, i, 1, 0) % 384) as i32;
                [bx + (h & 15) as i32, y, bz + ((h >> 4) & 15) as i32]
            }));
            // Outside the grid: errors, then the cache must still answer.
            // Vanilla checks only the final index, so some of these wrap onto
            // other rows of the grid instead of failing.
            positions.extend([
                [bx + 100_000, 0, bz],
                [bx + 3, -40, bz + 3],
                [bx, 10, bz - 100_000],
                [bx + 40, 10, bz],
                [bx - 100, 10, bz - 100],
                [bx + 4, -41, bz + 4],
                [bx + 4, -42, bz + 4],
            ]);
            let mut outcomes = [0usize; 6];
            for position in positions {
                let [x, y, z] = position;
                // Mostly open space, some solid, a few NaN: barriers decide
                // where the density is just below zero.
                let h = hash(seed as u32 ^ 77, x, y, z);
                let density = match h % 64 {
                    0 => f64::NAN,
                    1..=6 => 0.2,
                    _ => -f64::from(h % 1000) / 1500.,
                };
                let got = candidate.compute_substance(&mut context, position, density);
                let want =
                    previous.compute_substance(&mut reference, &mut context, position, density);
                match (&got, &want) {
                    (Ok(got), Ok(want)) => assert_eq!(got, want, "{position:?} {density}"),
                    (Err(got), Err(want)) => {
                        assert_eq!(got.to_string(), want.to_string(), "{position:?}")
                    }
                    _ => panic!("{position:?} {density}: {got:?} vs {want:?}"),
                }
                assert_eq!(
                    candidate.should_schedule_fluid_update(),
                    reference.should_schedule_fluid_update(),
                    "{position:?} {density}"
                );
                // Errors, barriers, air, water, lava, pending updates.
                let seen = [
                    got.is_err(),
                    density <= 0. && matches!(got, Ok(None)),
                    matches!(got, Ok(Some(s)) if s == air),
                    matches!(got, Ok(Some(s)) if s == water),
                    matches!(got, Ok(Some(s)) if s == lava),
                    candidate.should_schedule_fluid_update(),
                ];
                for (count, seen) in outcomes.iter_mut().zip(seen) {
                    *count += usize::from(seen);
                }
            }
            assert!(outcomes.iter().all(|&n| n > 0), "{outcomes:?}");
            assert!(candidate.cached_cells().eq(reference.cached_cells()));
            for (location, point) in candidate.locations.iter().zip(&candidate.points) {
                if *location != i64::MAX {
                    let unpacked = BlockPos::unpack(*location);
                    assert_eq!(*point, [unpacked.x, unpacked.y, unpacked.z]);
                }
            }
            let mut surfaces: Vec<_> = candidate.cached_surfaces().collect();
            let mut want: Vec<_> = reference.cached_surfaces().collect();
            surfaces.sort();
            want.sort();
            assert_eq!(surfaces, want);
        }
    }
    /// A picker whose fluid stands higher for x in 100..200, as a mod's replacement of
    /// `GlobalFluidPicker` can make it, and that states that level as its bound there.
    #[derive(Debug)]
    struct ColumnLake {
        sea: GlobalFluidPicker,
        level: i32,
    }
    impl FluidPicker for ColumnLake {
        fn compute(&self, position: [i32; 3]) -> FluidStatus {
            let sea = self.sea.compute(position);
            if (100..200).contains(&position[0]) && position[1] >= -54 {
                FluidStatus {
                    level: self.level,
                    state: sea.state,
                }
            } else {
                sea
            }
        }
        fn level_bound(&self, min: [i32; 2], max: [i32; 2]) -> Option<i32> {
            let sea = self.sea.level_bound(min, max)?;
            Some(if min[0] < 200 && max[0] >= 100 {
                sea.max(self.level)
            } else {
                sea
            })
        }
    }

    #[derive(Clone, Copy)]
    struct Kind {
        air: bool,
        fluid: bool,
    }
    impl crate::heightmap::HeightmapState for Kind {
        fn is_air(self) -> bool {
            self.air
        }
        fn is_air_block(self) -> bool {
            self.air
        }
        fn has_fluid(self) -> bool {
            self.fluid
        }
        fn blocks_motion_in_heightmap(self) -> bool {
            !self.air && !self.fluid
        }
        fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
            !self.air && !self.fluid
        }
    }
    struct Kinds {
        air: BlockStateId,
        water: BlockStateId,
    }
    impl crate::worldgen::terrain::TerrainBlockStates for Kinds {
        type State = Kind;
        fn heightmap_state(&self, id: BlockStateId) -> Kind {
            Kind {
                air: id == self.air,
                fluid: id == self.water,
            }
        }
    }

    /// The noise fill writes a picker's higher fluid in the columns it raises, above the
    /// skip height too, where it no longer asks the aquifer block by block. Columns the
    /// picker leaves at sea level stay air there.
    #[test]
    fn the_fill_keeps_a_picker_s_higher_fluid_in_the_columns_it_raises() {
        use crate::worldgen::terrain::{TerrainChunk, fill_noise};
        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let level = 250;
        let picker = ColumnLake {
            sea: GlobalFluidPicker::new(63, water, lava, air),
            level,
        };
        let volume = DensityVolume::new([16, 384, 16], [96, -64, 0], [1; 3]).unwrap();
        let mut context = SamplerContext::cached();
        let mut aquifer = NoiseBasedAquifer::new(
            samplers(),
            picker,
            LegacyPositionalRandom::new(7),
            RegistryAquiferBlockStates::new(&registry).unwrap(),
            volume,
            &mut context,
        )
        .unwrap();
        let skip = aquifer.skip_sampling_above_y();
        assert!(
            skip < level - 1,
            "the case needs fluid above the skip height"
        );
        let mut chunk = TerrainChunk::new(
            ChunkPos::new(6, 0),
            -64,
            384,
            &registry,
            Kinds { air, water },
        )
        .unwrap();
        fill_noise(
            &mut chunk,
            volume,
            &sunrise_core::density::ConstantSampler(-1.0),
            &mut context,
            &mut aquifer,
            stone,
        )
        .unwrap();
        // Local x 8 is world x 104, in the raised columns; local x 0 is world x 96.
        for y in skip + 1..level {
            assert_eq!(chunk.block(8, y, 5), water, "raised column at y {y}");
            assert_eq!(chunk.block(0, y, 5), air, "sea-level column at y {y}");
        }
        assert_eq!(chunk.block(8, level, 5), air);
    }

    #[test]
    fn reconfigured_shared_aquifer_matches_single_column_aquifer() {
        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let picker = GlobalFluidPicker::new(63, water, lava, air);
        let random = LegacyPositionalRandom::new(99);
        let mut shared_ctx = SamplerContext::cached();
        let mut shared = NoiseBasedAquifer::new(
            samplers(),
            picker,
            random,
            RegistryAquiferBlockStates::new(&registry).unwrap(),
            DensityVolume::new([16, 192, 16], [-16, -64, -16], [1; 3]).unwrap(),
            &mut shared_ctx,
        )
        .unwrap();

        for (origin, sizes) in [
            ([-16, -64, -16], [16, 192, 16]),
            ([0, -64, 0], [16, 192, 16]),
            ([32, -64, -32], [1, 192, 1]),
            ([-48, -64, 16], [9, 192, 7]),
        ] {
            let vol = DensityVolume::new(sizes, origin, [1; 3]).unwrap();
            shared_ctx.clear_caches();
            shared.reconfigure(vol, &mut shared_ctx).unwrap();
            for dz in [0, sizes[2] / 2, sizes[2] - 1] {
                for dx in [0, sizes[0] / 2, sizes[0] - 1] {
                    let x = origin[0] + dx;
                    let z = origin[2] + dz;
                    let mut scalar_ctx = SamplerContext::cached();
                    let mut scalar = NoiseBasedAquifer::new(
                        samplers(),
                        picker,
                        random,
                        RegistryAquiferBlockStates::new(&registry).unwrap(),
                        DensityVolume::new([1, sizes[1], 1], [x, origin[1], z], [1; 3]).unwrap(),
                        &mut scalar_ctx,
                    )
                    .unwrap();
                    let col_skip = shared.skip_above_y_for_column(x, z).unwrap();
                    assert_eq!(
                        col_skip,
                        scalar.skip_sampling_above_y(),
                        "skip_above_y mismatch at ({x}, {z})"
                    );
                    for y in (origin[1]..origin[1] + sizes[1]).rev() {
                        let d = if (x ^ y ^ z) & 3 == 0 { 0.25 } else { -0.35 };
                        let got = shared
                            .compute_substance_with_skip(&mut shared_ctx, [x, y, z], d, col_skip)
                            .unwrap();
                        let want = scalar
                            .compute_substance(&mut scalar_ctx, [x, y, z], d)
                            .unwrap();
                        assert_eq!(got, want, "substance mismatch at ({x}, {y}, {z})");
                    }
                }
            }
        }
    }

    #[test]
    fn reconfigured_shared_aquifer_separates_bulk_and_scalar_surface_caches_across_adjacent_groups()
    {
        /// Sampler with distinct `sample_volume` and `sample_value` outputs to test bulk/scalar separation.
        #[derive(Debug)]
        struct SplitPathSurface;
        impl SplitPathSurface {
            fn values(x: i32, z: i32) -> (f32, f32) {
                let h = hash(17, x, 0, z);
                if h & 1 == 0 {
                    // Bulk high, scalar low.
                    (48.0 + (h & 63) as f32, -32.0 + ((h >> 6) & 31) as f32)
                } else {
                    // Bulk low, scalar high (catches scalar misses raising later bulk skip heights).
                    (-24.0 + (h & 63) as f32, 72.0 + ((h >> 6) & 31) as f32)
                }
            }
        }
        impl DensitySampler for SplitPathSurface {
            fn sample_value(
                &self,
                _: &mut SamplerContext,
                [x, _, z]: [i32; 3],
            ) -> Result<f32, SampleError> {
                Ok(Self::values(x, z).1)
            }
            fn sample_volume(
                &self,
                _: &mut SamplerContext,
                buffer: &mut [f32],
                volume: DensityVolume,
            ) -> Result<(), SampleError> {
                let [sx, sy, sz] = volume.sizes();
                let [ox, _, oz] = volume.minimum();
                let [tx, _, tz] = volume.steps();
                for z in 0..sz {
                    let bz = oz.wrapping_add((z as i32).wrapping_mul(tz));
                    for x in 0..sx {
                        let bx = ox.wrapping_add((x as i32).wrapping_mul(tx));
                        let bulk = Self::values(bx, bz).0;
                        let base = (x + z * sx) * sy;
                        buffer[base..base + sy].fill(bulk);
                    }
                }
                Ok(())
            }
        }

        #[derive(Debug)]
        struct BelowThreshold(i32);
        impl DensitySampler for BelowThreshold {
            fn sample_value(
                &self,
                _: &mut SamplerContext,
                [_, y, _]: [i32; 3],
            ) -> Result<f32, SampleError> {
                Ok(if y <= self.0 { 1.0 } else { -1.0 })
            }
        }

        let top_surface_graph: Arc<dyn DensitySampler> = Arc::new(
            sunrise_core::density::compile_surface_search(
                Arc::new(BelowThreshold(120)),
                Arc::new(SplitPathSurface),
                -64,
                8,
            )
            .unwrap(),
        );
        let interpolated_graph: Arc<dyn DensitySampler> = Arc::new(
            sunrise_core::density::InterpolatedSampler::new(Arc::new(SplitPathSurface), 4, 8)
                .unwrap(),
        );
        let cached_interpolated_graph: Arc<dyn DensitySampler> = Arc::new(
            sunrise_core::density::CachingDensitySampler::new(0, interpolated_graph.clone())
                .unwrap(),
        );

        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let picker = GlobalFluidPicker::new(63, water, lava, air);
        let random = LegacyPositionalRandom::new(123);

        for (label, surface_sampler) in [
            ("find_top_surface", top_surface_graph),
            ("interpolated", interpolated_graph),
            ("cached_interpolated", cached_interpolated_graph),
        ] {
            let pattern = |salt, base, span| {
                Arc::new(Pattern { salt, base, span }) as Arc<dyn DensitySampler>
            };
            let make_samplers = || {
                AquiferSamplers::new([
                    pattern(1, -1.5, 3.),
                    pattern(2, -1.2, 2.4),
                    pattern(3, -1., 2.),
                    pattern(4, -0.6, 1.2),
                    pattern(5, -1., 1.3),
                    surface_sampler.clone(),
                ])
            };

            let mut shared_ctx = SamplerContext::cached();
            let mut shared = NoiseBasedAquifer::new(
                make_samplers(),
                picker,
                random,
                RegistryAquiferBlockStates::new(&registry).unwrap(),
                DensityVolume::new([16, 192, 16], [-16, -64, -16], [1; 3]).unwrap(),
                &mut shared_ctx,
            )
            .unwrap();

            // Visit adjacent chunks and revisit the first to exercise scalar/bulk overlaps and all 4 quadrants.
            for origin in [
                [-16, -64, -16],
                [0, -64, 0],
                [16, -64, 0],
                [0, -64, 16],
                [-16, -64, -16],
            ] {
                let vol = DensityVolume::new([16, 192, 16], origin, [1; 3]).unwrap();
                shared_ctx.clear_caches();
                shared.reconfigure(vol, &mut shared_ctx).unwrap();
                for dz in [0, 4, 5, 15] {
                    for dx in [0, 4, 5, 15] {
                        let x = origin[0] + dx;
                        let z = origin[2] + dz;
                        let mut scalar_ctx = SamplerContext::cached();
                        let mut standalone = NoiseBasedAquifer::new(
                            make_samplers(),
                            picker,
                            random,
                            RegistryAquiferBlockStates::new(&registry).unwrap(),
                            DensityVolume::new([1, 192, 1], [x, origin[1], z], [1; 3]).unwrap(),
                            &mut scalar_ctx,
                        )
                        .unwrap();
                        let col_skip = shared.skip_above_y_for_column(x, z).unwrap();
                        assert_eq!(
                            col_skip,
                            standalone.skip_sampling_above_y(),
                            "{label}: skip_above_y mismatch at ({x}, {z})"
                        );
                        for y in (origin[1]..origin[1] + 192).rev() {
                            let d = if (x ^ y ^ z) & 7 == 0 { 0.25 } else { -0.35 };
                            let got = shared
                                .compute_substance_with_skip(
                                    &mut shared_ctx,
                                    [x, y, z],
                                    d,
                                    col_skip,
                                )
                                .unwrap();
                            let want = standalone
                                .compute_substance(&mut scalar_ctx, [x, y, z], d)
                                .unwrap();
                            assert_eq!(got, want, "{label}: substance mismatch at ({x}, {y}, {z})");
                            assert_eq!(
                                shared.should_schedule_fluid_update(),
                                standalone.should_schedule_fluid_update(),
                                "{label}: schedule mismatch at ({x}, {y}, {z})"
                            );
                        }
                    }
                }
            }

            // Confirm overlapping keys exist in both bulk and scalar caches with distinct values.
            let overlap_diff = shared
                .surfaces
                .iter()
                .filter(|(k, bulk)| shared.scalar_surfaces.get(k).is_some_and(|s| s != *bulk))
                .count();
            assert!(
                overlap_diff > 0,
                "{label}: expected overlapping bulk and scalar surface entries with distinct values"
            );
        }
    }

    /// Block positions a chunk's fill asks about: some columns top-down, then a scrambled sample.
    fn chunk_positions(seed: u32, [bx, bz]: [i32; 2], height: i32) -> Vec<[i32; 3]> {
        let mut positions = Vec::new();
        for z in (0..16).step_by(3) {
            for x in (0..16).step_by(3) {
                positions.extend((-64..-64 + height).rev().map(|y| [bx + x, y, bz + z]));
            }
        }
        positions.extend((0..2000).map(|i| {
            let h = hash(seed, i, 0, 0);
            let y = -64 + (hash(9, i, 1, 0) % height as u32) as i32;
            [bx + (h & 15) as i32, y, bz + ((h >> 4) & 15) as i32]
        }));
        positions
    }
    fn density_at(seed: u32, [x, y, z]: [i32; 3]) -> f64 {
        let h = hash(seed ^ 77, x, y, z);
        match h % 64 {
            0 => f64::NAN,
            1..=6 => 0.2,
            _ => -f64::from(h % 1000) / 1500.,
        }
    }

    /// Aquifers reset or rebuilt in junk-filled reused buffers answer as fresh ones; `reconfigure` too, surfaces aside.
    #[test]
    fn reused_aquifers_answer_as_fresh_ones_across_chunks() {
        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let picker = GlobalFluidPicker::new(63, water, lava, air);
        let random = LegacyPositionalRandom::new(31);
        let blocks = || RegistryAquiferBlockStates::new(&registry).unwrap();
        let make = |volume| {
            NoiseBasedAquifer::new(
                samplers(),
                picker,
                random,
                blocks(),
                volume,
                &mut SamplerContext::cached(),
            )
            .unwrap()
        };
        let first = DensityVolume::new([16, 384, 16], [0, -64, 0], [1; 3]).unwrap();
        let mut reset = make(first);
        let mut reconfigured = make(first);
        let mut junk = FxHashMap::default();
        for x in -64..64 {
            for z in -64..64 {
                junk.insert(ChunkPos::new(x * 4, z * 4).pack(), 300);
            }
        }
        let mut scratch = Some(AquiferScratch {
            statuses: vec![
                Some(FluidStatus {
                    level: 5,
                    state: lava
                });
                50
            ],
            locations: vec![7; 50],
            points: vec![[1, 2, 3]; 50],
            surfaces: junk.clone(),
            scalar_surfaces: junk,
            surface_buffer: vec![1e9; 10],
        });
        for (seed, chunk, height) in [
            (1, [0, 0], 384),
            (2, [1, 0], 384),
            (3, [-7, 3], 384),
            (4, [2, -1], 192),
            (5, [1, 0], 384),
        ] {
            let volume = DensityVolume::new(
                [16, height, 16],
                [chunk[0] * 16, -64, chunk[1] * 16],
                [1; 3],
            )
            .unwrap();
            let mut fresh = make(volume);
            reset.reset(volume, &mut SamplerContext::cached()).unwrap();
            reconfigured
                .reconfigure(volume, &mut SamplerContext::cached())
                .unwrap();
            let mut rebuilt = NoiseBasedAquifer::new_in(
                scratch.take().unwrap(),
                samplers(),
                picker,
                random,
                blocks(),
                volume,
                &mut SamplerContext::cached(),
            )
            .unwrap();
            let skip = fresh.skip_sampling_above_y();
            assert_eq!(reset.skip_sampling_above_y(), skip);
            assert_eq!(rebuilt.skip_sampling_above_y(), skip);
            assert_eq!(reconfigured.skip_sampling_above_y(), skip);
            let mut context = SamplerContext::cached();
            for position in chunk_positions(seed, [chunk[0] * 16, chunk[1] * 16], height) {
                let density = density_at(seed, position);
                let want = format!(
                    "{:?}",
                    fresh.compute_substance(&mut context, position, density)
                );
                for candidate in [&mut reset, &mut rebuilt, &mut reconfigured] {
                    let got = candidate.compute_substance(&mut context, position, density);
                    assert_eq!(format!("{got:?}"), want, "{chunk:?} {position:?} {density}");
                    assert_eq!(
                        candidate.should_schedule_fluid_update(),
                        fresh.should_schedule_fluid_update(),
                        "{chunk:?} {position:?} {density}"
                    );
                }
            }
            let mut want: Vec<_> = fresh.cached_surfaces().collect();
            want.sort();
            for candidate in [&reset, &rebuilt] {
                assert!(candidate.cached_cells().eq(fresh.cached_cells()));
                let mut surfaces: Vec<_> = candidate.cached_surfaces().collect();
                surfaces.sort();
                assert_eq!(surfaces, want, "{chunk:?}");
            }
            scratch = Some(rebuilt.into_scratch());
        }
    }

    /// The pipeline's two-variant aquifer answers as the boxed trait object it replaces.
    #[test]
    fn pipeline_aquifer_answers_as_the_boxed_one() {
        use crate::worldgen::{
            aquifer::{DisabledAquifer, PipelineAquifer},
            terrain::TerrainAquifer,
        };
        type Pipeline<'a> = PipelineAquifer<
            GlobalFluidPicker,
            LegacyPositionalRandom,
            RegistryAquiferBlockStates<'a>,
        >;
        let registry = registry(&STATES);
        let air = registry.default_state("minecraft:air").unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();
        let picker = GlobalFluidPicker::new(63, water, lava, air);
        let volume = DensityVolume::new([16, 384, 16], [32, -64, -48], [1; 3]).unwrap();
        let noise = || {
            NoiseBasedAquifer::new(
                samplers(),
                picker,
                LegacyPositionalRandom::new(5),
                RegistryAquiferBlockStates::new(&registry).unwrap(),
                volume,
                &mut SamplerContext::cached(),
            )
            .unwrap()
        };
        let disabled: Box<dyn TerrainAquifer + '_> = Box::new(DisabledAquifer::new(picker, air));
        let noise_based: Box<dyn TerrainAquifer + '_> = Box::new(noise());
        let pairs: [(_, Pipeline<'_>); 2] = [
            (
                disabled,
                PipelineAquifer::Disabled(DisabledAquifer::new(picker, air)),
            ),
            (noise_based, PipelineAquifer::NoiseBased(noise())),
        ];
        for (noise_based, (mut boxed, mut pipeline)) in [false, true].into_iter().zip(pairs) {
            assert_eq!(boxed.air_above_y(), pipeline.air_above_y());
            let (mut boxed_context, mut context) =
                (SamplerContext::cached(), SamplerContext::cached());
            for (i, position) in chunk_positions(8, [32, -48], 384).into_iter().enumerate() {
                let density = density_at(8, position);
                let want = boxed.compute_substance(&mut boxed_context, position, density);
                let got = pipeline.compute_substance(&mut context, position, density);
                assert_eq!(format!("{got:?}"), format!("{want:?}"), "{position:?}");
                if i % 7 == 0 {
                    boxed.note_skipped();
                    pipeline.note_skipped();
                }
                assert_eq!(
                    pipeline.should_schedule_fluid_update(),
                    boxed.should_schedule_fluid_update()
                );
            }
            assert_eq!(pipeline.into_scratch().is_some(), noise_based);
        }
    }
}
