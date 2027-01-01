//! Structure terrain adaptation from ordered rigid pieces and jigsaw junctions.
//! Discovery/filtering of live structure starts is a separate world subsystem.
use super::{DensitySampler, SampleError, SamplerContext, check_buffer};
use crate::noise::DensityVolume;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructureBounds {
    minimum: [i32; 3],
    maximum: [i32; 3],
}
impl StructureBounds {
    /// Already normalized inclusive bounds. Invalid inputs are rejected rather
    /// than invoking vanilla's development-mode logging/repair path.
    pub fn new(minimum: [i32; 3], maximum: [i32; 3]) -> Option<Self> {
        (0..3)
            .all(|axis| minimum[axis] <= maximum[axis])
            .then_some(Self { minimum, maximum })
    }
    pub fn minimum(self) -> [i32; 3] {
        self.minimum
    }
    pub fn maximum(self) -> [i32; 3] {
        self.maximum
    }
    pub fn contains(self, position: [i32; 3]) -> bool {
        (0..3).all(|i| position[i] >= self.minimum[i] && position[i] <= self.maximum[i])
    }
    fn intersects(self, minimum: [i32; 3], maximum: [i32; 3]) -> bool {
        (0..3).all(|i| self.maximum[i] >= minimum[i] && self.minimum[i] <= maximum[i])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainAdjustment {
    None,
    Bury,
    BeardThin,
    BeardBox,
    Encapsulate,
}
#[derive(Clone, Copy, Debug)]
pub struct RigidPiece {
    pub bounds: StructureBounds,
    pub adjustment: TerrainAdjustment,
    pub ground_level_delta: i32,
}
#[derive(Clone, Copy, Debug)]
pub struct JigsawJunction {
    pub source_x: i32,
    pub source_ground_y: i32,
    pub source_z: i32,
}

/// A structure library's terrain kernel: YUNG's API's and MoogsStructureLib's
/// enhanced terrain adaptation (EnhancedTerrainAdaptation.computeDensityFactor).
/// Like vanilla's beard, but with its own size and falloff, and an action
/// above the piece's floor and one below it: bury adds terrain, carve takes
/// it away.
#[derive(Debug)]
pub struct TerrainKernel {
    size: i32,
    /// Density sign above the floor and below it: 1 buries, -1 carves, 0 none.
    top: i32,
    bottom: i32,
    weights: Vec<f32>,
}
impl TerrainKernel {
    /// A kernel `size` blocks across whose weights fall off as
    /// e^(-d²/`distance`). Size 0 is the libraries' NONE: no density.
    pub fn new(size: i32, distance: i32, top: i32, bottom: i32) -> Self {
        let size = size.max(0);
        let radius = size / 2;
        let mut weights = vec![0.; (size as usize).pow(3)];
        for x in 0..size {
            for y in 0..size {
                for z in 0..size {
                    let (kx, ky, kz) = (
                        f64::from(x - radius),
                        f64::from(y - radius) + 0.5,
                        f64::from(z - radius),
                    );
                    let squared = kx * kx + ky * ky + kz * kz;
                    weights[((z * size + x) * size + y) as usize] =
                        crate::jmath::pow(std::f64::consts::E, -squared / f64::from(distance))
                            as f32;
                }
            }
        }
        Self {
            size,
            top,
            bottom,
            weights,
        }
    }
    pub fn radius(&self) -> i32 {
        self.size / 2
    }
    /// The libraries' NONE: no kernel at all.
    pub fn is_none(&self) -> bool {
        self.size == 0
    }
    /// The density at (`dx`, `dy`, `dz`) from the nearest point of a piece
    /// (or a junction), `floor` blocks above the piece's floor.
    fn factor(&self, dx: i32, dy: i32, dz: i32, floor: i32) -> f64 {
        let radius = self.radius();
        let k = [dx, dy, dz].map(|v| v.wrapping_add(radius));
        if k.iter().any(|v| !(0..self.size).contains(v)) {
            return 0.;
        }
        let weight = self.weights[((k[2] * self.size + k[0]) * self.size + k[1]) as usize];
        let floor = f64::from(floor) + 0.5;
        let squared = f64::from(dx) * f64::from(dx) + floor * floor + f64::from(dz) * f64::from(dz);
        // Mth.invSqrt(double): 1 / sqrt, not vanilla beard's fast estimate.
        let multiplier = (floor * (1. / (squared / 2.).sqrt()) / 2.).abs();
        let sign = if floor > 0. { self.top } else { self.bottom };
        multiplier * f64::from(weight) * f64::from(sign)
    }
}
/// A rigid piece's box under a terrain kernel (already moved, padded or cut
/// to a band as the piece's adaptation says).
#[derive(Clone, Debug)]
pub struct KernelPiece {
    pub bounds: StructureBounds,
    pub kernel: Arc<TerrainKernel>,
}
/// A jigsaw junction under a terrain kernel; `source` holds the ground
/// height with the adaptation's offset.
#[derive(Clone, Debug)]
pub struct KernelJunction {
    pub source: [i32; 3],
    pub kernel: Arc<TerrainKernel>,
}

const STACK_ACTIVE: usize = 64;

enum ActiveList<T> {
    Stack {
        items: [T; STACK_ACTIVE],
        len: usize,
    },
    Heap(Vec<T>),
}

impl<T: Copy + Default> ActiveList<T> {
    fn new() -> Self {
        Self::Stack {
            items: [T::default(); STACK_ACTIVE],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, item: T) {
        match self {
            Self::Stack { items, len } => {
                if *len < STACK_ACTIVE {
                    items[*len] = item;
                    *len += 1;
                } else {
                    let mut heap = Vec::with_capacity(STACK_ACTIVE * 2);
                    heap.extend_from_slice(items);
                    heap.push(item);
                    *self = Self::Heap(heap);
                }
            }
            Self::Heap(heap) => heap.push(item),
        }
    }

    #[inline]
    fn as_slice(&self) -> &[T] {
        match self {
            Self::Stack { items, len } => &items[..*len],
            Self::Heap(heap) => heap.as_slice(),
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        match self {
            Self::Stack { len, .. } => *len == 0,
            Self::Heap(heap) => heap.is_empty(),
        }
    }
}

#[derive(Clone, Copy)]
struct ActivePiece {
    dx: i32,
    dz: i32,
    low_y: i32,
    high_y: i32,
    ground: i32,
    adjustment: TerrainAdjustment,
}

impl Default for ActivePiece {
    fn default() -> Self {
        Self {
            dx: 0,
            dz: 0,
            low_y: 0,
            high_y: 0,
            ground: 0,
            adjustment: TerrainAdjustment::None,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ActiveJunction {
    dx: i32,
    dz: i32,
    source_ground_y: i32,
}

#[derive(Clone, Copy, Default)]
struct ActiveKernelItem {
    index: usize,
    dx: i32,
    dz: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Beardifier {
    pieces: Vec<RigidPiece>,
    junctions: Vec<JigsawJunction>,
    kernel_pieces: Vec<KernelPiece>,
    kernel_junctions: Vec<KernelJunction>,
    affected: Option<StructureBounds>,
}
impl Beardifier {
    /// Matches the runtime constructor. A missing affected box makes the entire
    /// sampler empty, even when the supplied component lists are nonempty.
    pub fn new(
        pieces: Vec<RigidPiece>,
        junctions: Vec<JigsawJunction>,
        affected: Option<StructureBounds>,
    ) -> Self {
        Self {
            pieces,
            junctions,
            affected,
            ..Self::default()
        }
    }
    /// Adds terrain kernels' pieces and junctions, summed after vanilla's
    /// density in double precision as the libraries' Beardifier mixins do.
    /// `affected` must cover them.
    pub fn with_kernels(
        mut self,
        pieces: Vec<KernelPiece>,
        junctions: Vec<KernelJunction>,
    ) -> Self {
        self.kernel_pieces = pieces;
        self.kernel_junctions = junctions;
        self
    }
    fn sample_unchecked(&self, [x, y, z]: [i32; 3]) -> f32 {
        let mut value = 0.;
        // The kernel is a process-wide constant; resolving it once keeps the
        // per-piece and per-junction beard evaluations off the OnceLock.
        let kernel = kernel();
        for piece in &self.pieces {
            let low = piece.bounds.minimum;
            let high = piece.bounds.maximum;
            let dx = 0.max(low[0].wrapping_sub(x).max(x.wrapping_sub(high[0])));
            let dz = 0.max(low[2].wrapping_sub(z).max(z.wrapping_sub(high[2])));
            let ground = low[1].wrapping_add(piece.ground_level_delta);
            let dy = y.wrapping_sub(ground);
            let distance_y = match piece.adjustment {
                TerrainAdjustment::None => 0,
                TerrainAdjustment::Bury | TerrainAdjustment::BeardThin => dy,
                TerrainAdjustment::BeardBox => {
                    0.max(ground.wrapping_sub(y).max(y.wrapping_sub(high[1])))
                }
                TerrainAdjustment::Encapsulate => {
                    0.max(low[1].wrapping_sub(y).max(y.wrapping_sub(high[1])))
                }
            };
            value += match piece.adjustment {
                TerrainAdjustment::None => 0.,
                TerrainAdjustment::Bury => bury(dx as f32, distance_y as f32 / 2., dz as f32),
                TerrainAdjustment::BeardThin | TerrainAdjustment::BeardBox => {
                    beard(kernel, dx, distance_y, dz, dy) * 0.8
                }
                TerrainAdjustment::Encapsulate => {
                    bury(dx as f32 / 2., distance_y as f32 / 2., dz as f32 / 2.) * 0.8
                }
            };
        }
        for junction in &self.junctions {
            let dx = x.wrapping_sub(junction.source_x);
            let dy = y.wrapping_sub(junction.source_ground_y);
            let dz = z.wrapping_sub(junction.source_z);
            value += beard(kernel, dx, dy, dz, dy) * 0.4;
        }
        if self.kernel_pieces.is_empty() && self.kernel_junctions.is_empty() {
            return value;
        }
        let mut density = f64::from(value);
        for piece in &self.kernel_pieces {
            let (low, high) = (piece.bounds.minimum, piece.bounds.maximum);
            let d: [i32; 3] = std::array::from_fn(|i| {
                0.max(
                    low[i]
                        .wrapping_sub([x, y, z][i])
                        .max([x, y, z][i].wrapping_sub(high[i])),
                )
            });
            density += piece
                .kernel
                .factor(d[0], d[1], d[2], y.wrapping_sub(low[1]))
                * 0.8;
        }
        for junction in &self.kernel_junctions {
            let d: [i32; 3] =
                std::array::from_fn(|i| [x, y, z][i].wrapping_sub(junction.source[i]));
            density += junction.kernel.factor(d[0], d[1], d[2], d[1]) * 0.4;
        }
        density as f32
    }
    fn volume_bounds(&self, volume: DensityVolume) -> Option<([i32; 3], [i32; 3])> {
        let bounds = self.affected?;
        let minimum = volume.minimum();
        if !bounds.intersects(minimum, volume.maximum()) {
            return None;
        }
        let steps = volume.steps();
        let sizes = volume.sizes();
        // Deliberately floor, not ceil: the first bulk lattice sample can lie below the affected bounds.
        let low: [i32; 3] = std::array::from_fn(|i| {
            bounds.minimum[i]
                .wrapping_sub(minimum[i])
                .max(0)
                .div_euclid(steps[i])
        });
        let high: [i32; 3] = std::array::from_fn(|i| {
            ((sizes[i] - 1) as i32).min(
                bounds.maximum[i]
                    .wrapping_sub(minimum[i])
                    .div_euclid(steps[i]),
            )
        });
        Some((low, high))
    }
    fn sample_column_culled(
        &self,
        volume: DensityVolume,
        x_idx: i32,
        z_idx: i32,
        low_y: i32,
        high_y: i32,
        column: &mut [f32],
    ) {
        if low_y > high_y {
            return;
        }
        let minimum = volume.minimum();
        let steps = volume.steps();
        let x = minimum[0].wrapping_add(x_idx.wrapping_mul(steps[0]));
        let z = minimum[2].wrapping_add(z_idx.wrapping_mul(steps[2]));

        let mut active_pieces = ActiveList::<ActivePiece>::new();
        for piece in &self.pieces {
            let low = piece.bounds.minimum;
            let high = piece.bounds.maximum;
            let dx = 0.max(low[0].wrapping_sub(x).max(x.wrapping_sub(high[0])));
            let dz = 0.max(low[2].wrapping_sub(z).max(z.wrapping_sub(high[2])));
            match piece.adjustment {
                TerrainAdjustment::None => continue,
                TerrainAdjustment::Bury => {
                    let (fx, fz) = (dx as f32, dz as f32);
                    if fx * fx + fz * fz >= 36.0 {
                        continue;
                    }
                }
                TerrainAdjustment::BeardThin | TerrainAdjustment::BeardBox => {
                    if !(0..24).contains(&dx.wrapping_add(12))
                        || !(0..24).contains(&dz.wrapping_add(12))
                    {
                        continue;
                    }
                }
                TerrainAdjustment::Encapsulate => {
                    let (fx, fz) = (dx as f32 / 2.0, dz as f32 / 2.0);
                    if fx * fx + fz * fz >= 36.0 {
                        continue;
                    }
                }
            }
            active_pieces.push(ActivePiece {
                dx,
                dz,
                low_y: low[1],
                high_y: high[1],
                ground: low[1].wrapping_add(piece.ground_level_delta),
                adjustment: piece.adjustment,
            });
        }

        let mut active_junctions = ActiveList::<ActiveJunction>::new();
        for junction in &self.junctions {
            let dx = x.wrapping_sub(junction.source_x);
            let dz = z.wrapping_sub(junction.source_z);
            if !(0..24).contains(&dx.wrapping_add(12)) || !(0..24).contains(&dz.wrapping_add(12)) {
                continue;
            }
            active_junctions.push(ActiveJunction {
                dx,
                dz,
                source_ground_y: junction.source_ground_y,
            });
        }

        let mut active_kernel_pieces = ActiveList::<ActiveKernelItem>::new();
        for (index, piece) in self.kernel_pieces.iter().enumerate() {
            let low = piece.bounds.minimum;
            let high = piece.bounds.maximum;
            let dx = 0.max(low[0].wrapping_sub(x).max(x.wrapping_sub(high[0])));
            let dz = 0.max(low[2].wrapping_sub(z).max(z.wrapping_sub(high[2])));
            let radius = piece.kernel.radius();
            if !(0..piece.kernel.size).contains(&dx.wrapping_add(radius))
                || !(0..piece.kernel.size).contains(&dz.wrapping_add(radius))
            {
                continue;
            }
            active_kernel_pieces.push(ActiveKernelItem { index, dx, dz });
        }

        let mut active_kernel_junctions = ActiveList::<ActiveKernelItem>::new();
        for (index, junction) in self.kernel_junctions.iter().enumerate() {
            let dx = x.wrapping_sub(junction.source[0]);
            let dz = z.wrapping_sub(junction.source[2]);
            let radius = junction.kernel.radius();
            if !(0..junction.kernel.size).contains(&dx.wrapping_add(radius))
                || !(0..junction.kernel.size).contains(&dz.wrapping_add(radius))
            {
                continue;
            }
            active_kernel_junctions.push(ActiveKernelItem { index, dx, dz });
        }

        if active_pieces.is_empty()
            && active_junctions.is_empty()
            && active_kernel_pieces.is_empty()
            && active_kernel_junctions.is_empty()
        {
            return;
        }

        let kernel = kernel();
        let pieces = active_pieces.as_slice();
        let junctions = active_junctions.as_slice();
        let kernel_pieces = active_kernel_pieces.as_slice();
        let kernel_junctions = active_kernel_junctions.as_slice();
        let has_kernels = !kernel_pieces.is_empty() || !kernel_junctions.is_empty();

        for y_idx in low_y..=high_y {
            let y = minimum[1].wrapping_add(y_idx.wrapping_mul(steps[1]));
            let mut value = 0.;
            for piece in pieces {
                let dy = y.wrapping_sub(piece.ground);
                let distance_y = match piece.adjustment {
                    TerrainAdjustment::None => 0,
                    TerrainAdjustment::Bury | TerrainAdjustment::BeardThin => dy,
                    TerrainAdjustment::BeardBox => 0.max(
                        piece
                            .ground
                            .wrapping_sub(y)
                            .max(y.wrapping_sub(piece.high_y)),
                    ),
                    TerrainAdjustment::Encapsulate => 0.max(
                        piece
                            .low_y
                            .wrapping_sub(y)
                            .max(y.wrapping_sub(piece.high_y)),
                    ),
                };
                value += match piece.adjustment {
                    TerrainAdjustment::None => 0.,
                    TerrainAdjustment::Bury => {
                        bury(piece.dx as f32, distance_y as f32 / 2., piece.dz as f32)
                    }
                    TerrainAdjustment::BeardThin | TerrainAdjustment::BeardBox => {
                        beard(kernel, piece.dx, distance_y, piece.dz, dy) * 0.8
                    }
                    TerrainAdjustment::Encapsulate => {
                        bury(
                            piece.dx as f32 / 2.,
                            distance_y as f32 / 2.,
                            piece.dz as f32 / 2.,
                        ) * 0.8
                    }
                };
            }
            for junction in junctions {
                let dy = y.wrapping_sub(junction.source_ground_y);
                value += beard(kernel, junction.dx, dy, junction.dz, dy) * 0.4;
            }
            column[y_idx as usize] = if !has_kernels {
                value
            } else {
                let mut density = f64::from(value);
                for entry in kernel_pieces {
                    let piece = &self.kernel_pieces[entry.index];
                    let (piece_low_y, piece_high_y) =
                        (piece.bounds.minimum[1], piece.bounds.maximum[1]);
                    let dy = 0.max(
                        piece_low_y
                            .wrapping_sub(y)
                            .max(y.wrapping_sub(piece_high_y)),
                    );
                    density +=
                        piece
                            .kernel
                            .factor(entry.dx, dy, entry.dz, y.wrapping_sub(piece_low_y))
                            * 0.8;
                }
                for entry in kernel_junctions {
                    let junction = &self.kernel_junctions[entry.index];
                    let dy = y.wrapping_sub(junction.source[1]);
                    density += junction.kernel.factor(entry.dx, dy, entry.dz, dy) * 0.4;
                }
                density as f32
            };
        }
    }
    pub(super) fn sample_volume_column(
        &self,
        volume: DensityVolume,
        x_idx: usize,
        z_idx: usize,
        column: &mut [f32],
    ) {
        let height = volume.sizes()[1];
        column[..height].fill(0.);
        let Some((low, high)) = self.volume_bounds(volume) else {
            return;
        };
        let (Ok(x_i32), Ok(z_i32)) = (i32::try_from(x_idx), i32::try_from(z_idx)) else {
            return;
        };
        if !(low[0]..=high[0]).contains(&x_i32) || !(low[2]..=high[2]).contains(&z_i32) {
            return;
        }
        self.sample_column_culled(volume, x_i32, z_i32, low[1], high[1], &mut column[..height]);
    }
}
impl DensitySampler for Beardifier {
    fn sample_value(&self, _: &mut SamplerContext, position: [i32; 3]) -> Result<f32, SampleError> {
        Ok(
            if self
                .affected
                .is_some_and(|bounds| bounds.contains(position))
            {
                self.sample_unchecked(position)
            } else {
                0.
            },
        )
    }
    fn sample_volume(
        &self,
        _: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        buffer.fill(0.);
        let Some((low, high)) = self.volume_bounds(volume) else {
            return Ok(());
        };
        let height = volume.sizes()[1];
        for z in low[2]..=high[2] {
            for x in low[0]..=high[0] {
                let base = volume
                    .index([x as usize, 0, z as usize])
                    .expect("bounded structure density indices");
                self.sample_column_culled(
                    volume,
                    x,
                    z,
                    low[1],
                    high[1],
                    &mut buffer[base..base + height],
                );
            }
        }
        Ok(())
    }
    fn fused_node(&self) -> Option<super::FusedNode<'_>> {
        Some(super::FusedNode::Beardifier(self))
    }
}
fn bury(x: f32, y: f32, z: f32) -> f32 {
    let squared = (x * x + y * y) + z * z;
    if squared >= 36. {
        0.
    } else {
        1. - squared.sqrt() / 6.
    }
}
fn beard(kernel: &[f32; 13824], x: i32, y: i32, z: i32, ground_delta: i32) -> f32 {
    let indices = [x, y, z].map(|v| v.wrapping_add(12));
    if indices.iter().any(|v| !(0..24).contains(v)) {
        return 0.;
    }
    let vertical = ground_delta as f32 + 0.5;
    let squared = (x as f32 * x as f32 + vertical * vertical) + z as f32 * z as f32;
    let factor = (-vertical * fast_inverse_sqrt(f64::from(squared / 2.)) as f32) / 2.;
    factor * kernel[((indices[2] * 24 + indices[0]) * 24 + indices[1]) as usize]
}
fn fast_inverse_sqrt(value: f64) -> f64 {
    let half = 0.5 * value;
    let bits = 6_910_469_410_427_058_090i64.wrapping_sub((value.to_bits() as i64) >> 1);
    let estimate = f64::from_bits(bits as u64);
    estimate * (1.5 - half * estimate * estimate)
}
fn kernel() -> &'static [f32; 13824] {
    static KERNEL: OnceLock<[f32; 13824]> = OnceLock::new();
    KERNEL.get_or_init(|| {
        std::array::from_fn(|i| {
            let z = (i / 576) as f64 - 12.;
            let x = ((i / 24) % 24) as f64 - 12.;
            let y = (i % 24) as f64 - 12. + 0.5;
            let squared = (x * x + y * y) + z * z;
            crate::jmath::pow(std::f64::consts::E, -squared / 16.) as f32
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(beardifier: &Beardifier, position: [i32; 3]) -> f32 {
        beardifier
            .sample_value(&mut SamplerContext::default(), position)
            .unwrap()
    }

    /// YUNG's carved top (kernel 24, distance 24, carve above, nothing
    /// below) around a 5-block cube, values worked out from
    /// EnhancedTerrainAdaptation.computeDensityFactor.
    #[test]
    fn kernel_pieces_carve_above_the_floor_only() {
        let kernel = Arc::new(TerrainKernel::new(24, 24, -1, 0));
        let bounds = StructureBounds::new([0; 3], [4; 3]).unwrap();
        let affected = StructureBounds::new([-20; 3], [20; 3]);
        let b = Beardifier::new(Vec::new(), Vec::new(), affected)
            .with_kernels(vec![KernelPiece { bounds, kernel }], Vec::new());
        // Inside, on the floor: |0.5 / sqrt(0.125) / 2| * e^(-0.25/24) * -0.8.
        assert!((sample(&b, [2, 0, 2]) + 0.559_823_4).abs() < 1e-6);
        // Three blocks east: |0.5 / sqrt(4.625) / 2| * e^(-9.25/24) * -0.8.
        assert!((sample(&b, [7, 0, 2]) + 0.063_254_3).abs() < 1e-6);
        // Below the floor the bottom action (none) applies; past the radius
        // nothing does.
        assert_eq!(sample(&b, [2, -3, 2]), 0.);
        assert_eq!(sample(&b, [17, 2, 2]), 0.);
    }

    #[test]
    fn kernel_junctions_bury_at_four_tenths() {
        let kernel = Arc::new(TerrainKernel::new(24, 24, 1, 1));
        let b = Beardifier::new(
            Vec::new(),
            Vec::new(),
            StructureBounds::new([-20; 3], [80; 3]),
        )
        .with_kernels(
            Vec::new(),
            vec![KernelJunction {
                source: [0, 64, 0],
                kernel,
            }],
        );
        assert!((sample(&b, [0, 64, 0]) - 0.279_911_7).abs() < 1e-6);
        assert!(sample(&b, [0, 60, 0]) > 0.);
        assert!(TerrainKernel::new(0, 0, 1, 1).is_none());
    }

    /// `Beardifier.BEARD_KERNEL`: the table vanilla's static initialiser fills
    /// from `computeBeardContribution(xi - 12, yi - 12, zi - 12)`, stored at
    /// `zi * 24 * 24 + xi * 24 + yi` — `e^(-(dx² + (dy + 0.5)² + dz²) / 16)` as
    /// a `float`. 13824 values can't be read, so the ones below are pinned as
    /// the bits they have in vanilla (that initialiser's formula run under
    /// javac/java 21 and printed with `Float.floatToIntBits`), and `TABLE`
    /// hashes every entry so a change to the exponent, the offset or the index
    /// order fails here instead of in a world.
    #[test]
    fn the_beard_kernel_table_is_vanillas() {
        let k = kernel();
        // (index, float bits): the corner, the three axes' first steps, the
        // centre (dy 0.5), an off-axis point and the far corner.
        for (index, bits) in [
            (0usize, 747_230_124u32),
            (1, 763_905_896),
            (25, 781_152_350),
            (300, 956_222_450),
            (3067, 966_315_629),
            (7212, 1_065_093_109),
            (13_823, 781_758_625),
        ] {
            assert_eq!(
                k[index].to_bits(),
                bits,
                "kernel[{index}] is {} not {}",
                k[index],
                f32::from_bits(bits)
            );
        }
        // The centre entry is the largest: every step away falls off.
        assert_eq!(
            (0..k.len()).max_by(|a, b| k[*a].total_cmp(&k[*b])),
            Some(7212)
        );
        let mut hash = 1_125_899_906_842_597u64;
        for value in k.iter() {
            hash = hash
                .wrapping_mul(31)
                .wrapping_add(u64::from(value.to_bits()));
        }
        assert_eq!(hash, 0xb44d_13f8_c3d9_8c65);
    }

    #[test]
    fn culled_volume_and_column_match_sample_unchecked_bit_for_bit() {
        let pieces = vec![
            RigidPiece {
                bounds: StructureBounds::new([0, 4, 0], [2, 8, 2]).unwrap(),
                adjustment: TerrainAdjustment::None,
                ground_level_delta: 0,
            },
            RigidPiece {
                bounds: StructureBounds::new([0, 4, 0], [0, 8, 0]).unwrap(),
                adjustment: TerrainAdjustment::Bury,
                ground_level_delta: 1,
            },
            RigidPiece {
                bounds: StructureBounds::new([-2, 5, -2], [1, 9, 1]).unwrap(),
                adjustment: TerrainAdjustment::BeardThin,
                ground_level_delta: 2,
            },
            RigidPiece {
                bounds: StructureBounds::new([2, 3, -4], [4, 10, -1]).unwrap(),
                adjustment: TerrainAdjustment::BeardBox,
                ground_level_delta: 1,
            },
            RigidPiece {
                bounds: StructureBounds::new([-1, 2, 2], [1, 7, 4]).unwrap(),
                adjustment: TerrainAdjustment::Encapsulate,
                ground_level_delta: 0,
            },
        ];
        let junctions = vec![
            JigsawJunction {
                source_x: 0,
                source_ground_y: 6,
                source_z: 0,
            },
            JigsawJunction {
                source_x: -5,
                source_ground_y: 8,
                source_z: 4,
            },
        ];
        let none_kernel = Arc::new(TerrainKernel::new(0, 0, 1, 1));
        let carve_kernel = Arc::new(TerrainKernel::new(10, 12, -1, 1));
        let bury_kernel = Arc::new(TerrainKernel::new(12, 16, 1, 0));
        let kernel_pieces = vec![
            KernelPiece {
                bounds: StructureBounds::new([0, 4, 0], [2, 6, 2]).unwrap(),
                kernel: Arc::clone(&none_kernel),
            },
            KernelPiece {
                bounds: StructureBounds::new([1, 5, 1], [3, 8, 3]).unwrap(),
                kernel: Arc::clone(&carve_kernel),
            },
            KernelPiece {
                bounds: StructureBounds::new([-4, 4, -3], [-2, 7, -1]).unwrap(),
                kernel: bury_kernel,
            },
        ];
        let kernel_junctions = vec![
            KernelJunction {
                source: [2, 6, -2],
                kernel: carve_kernel,
            },
            KernelJunction {
                source: [0, 5, 0],
                kernel: none_kernel,
            },
        ];
        let affected = StructureBounds::new([-18, -2, -18], [22, 17, 22]);
        let beardifier = Beardifier::new(pieces, junctions, affected)
            .with_kernels(kernel_pieces, kernel_junctions);

        let volumes = [
            DensityVolume::new([45, 24, 45], [-20, -4, -20], [1, 1, 1]).unwrap(),
            DensityVolume::new([14, 14, 14], [-24, -6, -24], [4, 2, 4]).unwrap(),
        ];

        for volume in volumes {
            let mut buffer = vec![99.0; volume.size()];
            beardifier
                .sample_volume(&mut SamplerContext::default(), &mut buffer, volume)
                .unwrap();

            let (low, high) = beardifier.volume_bounds(volume).unwrap();
            let sizes = volume.sizes();
            let minimum = volume.minimum();
            let steps = volume.steps();
            let mut column = vec![0.0; sizes[1]];

            for z in 0..sizes[2] {
                for x in 0..sizes[0] {
                    column.fill(77.0);
                    beardifier.sample_volume_column(volume, x, z, &mut column);
                    let in_xz = (low[0]..=high[0]).contains(&(x as i32))
                        && (low[2]..=high[2]).contains(&(z as i32));
                    for y in 0..sizes[1] {
                        let expected = if in_xz && (low[1]..=high[1]).contains(&(y as i32)) {
                            let local = [x as i32, y as i32, z as i32];
                            let point = std::array::from_fn(|i| {
                                minimum[i].wrapping_add(local[i].wrapping_mul(steps[i]))
                            });
                            beardifier.sample_unchecked(point)
                        } else {
                            0.0
                        };
                        let idx = volume.index([x, y, z]).unwrap();
                        assert_eq!(
                            buffer[idx].to_bits(),
                            expected.to_bits(),
                            "sample_volume mismatch at [{x}, {y}, {z}] steps={steps:?}"
                        );
                        assert_eq!(
                            column[y].to_bits(),
                            expected.to_bits(),
                            "sample_volume_column mismatch at [{x}, {y}, {z}] steps={steps:?}"
                        );
                    }
                }
            }
        }

        // Exercise the heap fallback when a column has more than STACK_ACTIVE active pieces.
        let many_pieces = (0..STACK_ACTIVE + 8)
            .map(|i| RigidPiece {
                bounds: StructureBounds::new([0, (i % 5) as i32, 0], [1, 6, 1]).unwrap(),
                adjustment: TerrainAdjustment::Bury,
                ground_level_delta: 0,
            })
            .collect();
        let dense = Beardifier::new(
            many_pieces,
            Vec::new(),
            StructureBounds::new([-2; 3], [8; 3]),
        );
        let small = DensityVolume::new([6, 8, 6], [-1, 0, -1], [1, 1, 1]).unwrap();
        let mut dense_buf = vec![0.0; small.size()];
        dense
            .sample_volume(&mut SamplerContext::default(), &mut dense_buf, small)
            .unwrap();
        let mut dense_col = vec![1.0; small.sizes()[1]];
        dense.sample_volume_column(small, 1, 1, &mut dense_col);
        for y in 0..small.sizes()[1] {
            let expected = dense.sample_unchecked([0, y as i32, 0]);
            let idx = small.index([1, y, 1]).unwrap();
            assert_eq!(dense_buf[idx].to_bits(), expected.to_bits());
            assert_eq!(dense_col[y].to_bits(), expected.to_bits());
        }
    }
}
