use super::{
    DensityError, DensityVolume, GradientTable, PERLIN_GRADIENTS, dot, lerp2, lerp3, smoothstep,
    smoothstep_derivative, wrap,
};
use crate::{geometry::floor_i32, random::RandomSource};

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    table: GradientTable,
}

impl PerlinNoise {
    pub fn new(random: &mut impl RandomSource) -> Self {
        Self {
            table: GradientTable::new(random, 256.0),
        }
    }
    pub fn table(&self) -> &GradientTable {
        &self.table
    }
    pub fn range(&self) -> [f32; 2] {
        [-2.0, 2.0]
    }
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3(wrap(x), 0.0, wrap(z))
    }
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (cell, relative) = self.coordinates([x, y, z]);
        let point = relative.map(|v| v as f32);
        self.sample(cell, point, point[1])
    }

    fn coordinates(&self, point: [f64; 3]) -> ([i32; 3], [f64; 3]) {
        let shifted: [f64; 3] = std::array::from_fn(|i| wrap(point[i]) + self.table.offsets[i]);
        let cell = shifted.map(floor_i32);
        (
            cell,
            std::array::from_fn(|i| shifted[i] - f64::from(cell[i])),
        )
    }

    fn gradients(&self, cell: [i32; 3]) -> [[f32; 3]; 8] {
        self.gradients_at(
            self.table.permute(cell[0]),
            self.table.permute(cell[0].wrapping_add(1)),
            cell[1],
            cell[2],
        )
    }

    /// Corner gradients for a Y cell, with the X column's permutation already
    /// resolved. `add_volume` reuses one X column across every Y, so hoisting
    /// the two X permutes out of that loop avoids repeating them per Y.
    #[inline]
    fn gradients_at(&self, p: i32, q: i32, cell_y: i32, cell_z: i32) -> [[f32; 3]; 8] {
        // A loop rather than `array::map`, whose closure LLVM may leave out of line.
        let mut gradients = [[0.0; 3]; 8];
        for (gradient, index) in gradients
            .iter_mut()
            .zip(self.gradient_indices_at(p, q, cell_y, cell_z))
        {
            *gradient = PERLIN_GRADIENTS[index];
        }
        gradients
    }

    /// The [`PERLIN_GRADIENTS`] index of each corner of [`Self::gradients_at`].
    #[inline]
    fn gradient_indices_at(&self, p: i32, q: i32, cell_y: i32, cell_z: i32) -> [usize; 8] {
        let lower = self.table.permute(p.wrapping_add(cell_y));
        let upper = self.table.permute(p.wrapping_add(cell_y).wrapping_add(1));
        let lower_x = self.table.permute(q.wrapping_add(cell_y));
        let upper_x = self.table.permute(q.wrapping_add(cell_y).wrapping_add(1));
        let rows = [
            lower, lower_x, upper, upper_x, lower, lower_x, upper, upper_x,
        ];
        std::array::from_fn(|i| {
            (self
                .table
                .permute(rows[i].wrapping_add(cell_z).wrapping_add((i / 4) as i32))
                & 15) as usize
        })
    }

    fn corner_values(gradients: [[f32; 3]; 8], point: [f32; 3]) -> [f32; 8] {
        std::array::from_fn(|i| {
            dot(
                gradients[i],
                [
                    point[0] - (i & 1) as f32,
                    point[1] - ((i >> 1) & 1) as f32,
                    point[2] - ((i >> 2) & 1) as f32,
                ],
            )
        })
    }

    fn sample(&self, cell: [i32; 3], point: [f32; 3], interpolation_y: f32) -> f32 {
        let values = Self::corner_values(self.gradients(cell), point);
        lerp3(
            [
                smoothstep(point[0]),
                smoothstep(interpolation_y),
                smoothstep(point[2]),
            ],
            values,
        )
    }

    /// Returns the sampled value and adds its gradient into the supplied array.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        let (cell, relative) = self.coordinates([x, y, z]);
        let point = relative.map(|v| v as f32);
        let gradients = self.gradients(cell);
        let values = Self::corner_values(gradients, point);
        let fade = point.map(smoothstep);
        let gradient =
            std::array::from_fn::<_, 3, _>(|axis| lerp3(fade, gradients.map(|g| g[axis])));
        let changes = [
            lerp2(
                fade[1],
                fade[2],
                [
                    values[1] - values[0],
                    values[3] - values[2],
                    values[5] - values[4],
                    values[7] - values[6],
                ],
            ),
            lerp2(
                fade[2],
                fade[0],
                [
                    values[2] - values[0],
                    values[6] - values[4],
                    values[3] - values[1],
                    values[7] - values[5],
                ],
            ),
            lerp2(
                fade[0],
                fade[1],
                [
                    values[4] - values[0],
                    values[5] - values[1],
                    values[6] - values[2],
                    values[7] - values[3],
                ],
            ),
        ];
        for axis in 0..3 {
            derivative[axis] += gradient[axis] + smoothstep_derivative(point[axis]) * changes[axis];
        }
        lerp3(fade, values)
    }

    /// Adds a scaled volume using vanilla's cached X/Z dot products and Y loop.
    /// Extra buffer elements are untouched; short buffers are rejected up front.
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.add_volume::<true>(buffer, volume, xz_scale, y_scale, amplitude, None, None)
    }

    /// Like [`Self::add_to_volume`], skipping Ys cleared in `needed` (up to 384 Ys, `ceil(size_y / 64)` words per column).
    pub fn add_to_needed(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        needed: &[u64],
    ) -> Result<(), DensityError> {
        self.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            None,
            Some(needed),
        )
    }

    /// `BATCH` = false evaluates one Y at a time: the reference the batched loop is tested against.
    #[allow(clippy::too_many_arguments)]
    fn add_volume<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        needed: Option<&[u64]>,
    ) -> Result<(), DensityError> {
        self.add_volume_impl::<BATCH, true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            fudge_y_scale,
            needed,
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn add_volume_portable(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        needed: Option<&[u64]>,
    ) -> Result<(), DensityError> {
        self.add_volume_impl::<true, false>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            fudge_y_scale,
            needed,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn add_volume_impl<const BATCH: bool, const USE_AVX2: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        needed: Option<&[u64]>,
    ) -> Result<(), DensityError> {
        if buffer.len() < volume.size() {
            return Err(DensityError::BufferTooShort);
        }
        let [size_x, size_y, size_z] = volume.sizes();
        let mask_words = size_y.div_ceil(64);
        let required_mask = size_x
            .checked_mul(size_z)
            .and_then(|columns| columns.checked_mul(mask_words));
        let needed = needed.filter(|needed| {
            size_y <= MAX_MASK_Y && required_mask.is_some_and(|req| needed.len() >= req)
        });
        // Precompute Y cells, fades and offsets once per volume across all X/Z columns.
        let mut stack = ([0_i32; STACK_Y], [0.0_f32; STACK_Y], [0.0_f32; STACK_Y]);
        let mut heap = (Vec::new(), Vec::new(), Vec::new());
        let (cells, fades, offsets): (&mut [i32], &mut [f32], &mut [f32]) = if size_y <= STACK_Y {
            (
                &mut stack.0[..size_y],
                &mut stack.1[..size_y],
                &mut stack.2[..size_y],
            )
        } else {
            heap.0.resize(size_y, 0);
            heap.1.resize(size_y, 0.0);
            heap.2.resize(size_y, 0.0);
            (&mut heap.0[..], &mut heap.1[..], &mut heap.2[..])
        };
        for y in 0..size_y {
            let input_y = f64::from(volume.coordinate(1, y)) * y_scale;
            let shifted_y = wrap(input_y) + self.table.offsets[1];
            let cell = floor_i32(shifted_y);
            let dy = shifted_y - f64::from(cell);
            cells[y] = cell;
            fades[y] = smoothstep(dy as f32);
            // The Y offset inside the cell used for the corner values, after any fudge.
            offsets[y] = match fudge_y_scale {
                Some(scale) => (dy - compute_fudge_y(input_y, dy, scale)) as f32,
                None => dy as f32,
            };
        }
        let (cells, fades, offsets) = (&*cells, &*fades, &*offsets);
        // Tabulate the 16 gradient terms per column when the Y cell changes often.
        let changes = cells.windows(2).filter(|pair| pair[0] != pair[1]).count();
        let tabulate = BATCH && changes >= TABULATE_CHANGES;
        #[cfg(target_arch = "x86_64")]
        if BATCH && USE_AVX2 && std::arch::is_x86_feature_detected!("avx2") {
            // Safety: runtime feature detection above verified AVX2 support.
            unsafe {
                self.add_volume_columns_avx2(
                    buffer, volume, xz_scale, amplitude, cells, fades, offsets, tabulate, needed,
                    mask_words,
                );
            }
            return Ok(());
        }
        self.add_volume_columns::<BATCH>(
            buffer, volume, xz_scale, amplitude, cells, fades, offsets, tabulate, needed,
            mask_words,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn add_volume_columns<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        amplitude: f32,
        cells: &[i32],
        fades: &[f32],
        offsets: &[f32],
        tabulate: bool,
        needed: Option<&[u64]>,
        mask_words: usize,
    ) {
        let [size_x, size_y, size_z] = volume.sizes();
        let mut index = 0;
        for z in 0..size_z {
            let shifted_z =
                wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
            let cell_z = floor_i32(shifted_z);
            let dz = (shifted_z - f64::from(cell_z)) as f32;
            let fade_z = smoothstep(dz);
            for x in 0..size_x {
                let col = x + z * size_x;
                let col_mask = needed.map(|n| &n[col * mask_words..(col + 1) * mask_words]);
                if col_mask.is_some_and(|m| m.iter().all(|&w| w == 0)) {
                    index += size_y;
                    continue;
                }
                let shifted_x =
                    wrap(f64::from(volume.coordinate(0, x)) * xz_scale) + self.table.offsets[0];
                let cell_x = floor_i32(shifted_x);
                let dx = (shifted_x - f64::from(cell_x)) as f32;
                let fade_x = smoothstep(dx);
                let p = self.table.permute(cell_x);
                let q = self.table.permute(cell_x.wrapping_add(1));
                let terms = tabulate.then(|| CornerTerms::new(dx, dz));
                let mut previous_y = i32::MIN;
                let mut xz_dots = [0.0_f32; 8];
                let mut y_gradients = [0.0_f32; 8];
                let column = &mut buffer[index..index + size_y];
                let mut y = 0;
                while y < size_y {
                    if let Some(mask) = col_mask {
                        let next = next_needed_y(mask, y);
                        if next != y {
                            y = next;
                            continue;
                        }
                    }
                    let cell = cells[y];
                    // Process four Ys in distinct cells side by side using tabulated corner terms.
                    if let Some(terms) = terms.as_ref().filter(|_| y + 4 <= size_y) {
                        let block = &cells[y..y + 4];
                        if block.windows(2).all(|pair| pair[0] != pair[1]) {
                            let indices: [[usize; 8]; 4] = std::array::from_fn(|lane| {
                                self.gradient_indices_at(p, q, block[lane], cell_z)
                            });
                            add_four(
                                &mut column[y..y + 4],
                                &offsets[y..y + 4],
                                &fades[y..y + 4],
                                |i, lane| terms.get(i, indices[lane][i]),
                                [fade_x, fade_z],
                                amplitude,
                            );
                            y += 4;
                            continue;
                        }
                    }
                    if previous_y != cell {
                        if let Some(terms) = &terms {
                            let indices = self.gradient_indices_at(p, q, cell, cell_z);
                            for i in 0..8 {
                                [xz_dots[i], y_gradients[i]] = terms.get(i, indices[i]);
                            }
                        } else {
                            let gradients = self.gradients_at(p, q, cell, cell_z);
                            for i in 0..8 {
                                xz_dots[i] = gradients[i][0] * (dx - (i & 1) as f32)
                                    + gradients[i][2] * (dz - ((i >> 2) & 1) as f32);
                                y_gradients[i] = gradients[i][1];
                            }
                        }
                        previous_y = cell;
                    }
                    // Process four Ys in the same cell side by side when available.
                    if BATCH && y + 4 <= size_y && cells[y + 1..y + 4].iter().all(|&c| c == cell) {
                        add_four(
                            &mut column[y..y + 4],
                            &offsets[y..y + 4],
                            &fades[y..y + 4],
                            |i, _| [xz_dots[i], y_gradients[i]],
                            [fade_x, fade_z],
                            amplitude,
                        );
                        y += 4;
                        continue;
                    }
                    let dy = offsets[y];
                    let values = std::array::from_fn(|i| {
                        xz_dots[i] + y_gradients[i] * (dy - ((i >> 1) & 1) as f32)
                    });
                    column[y] += amplitude * lerp3([fade_x, fades[y], fade_z], values);
                    y += 1;
                }
                index += size_y;
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_arguments)]
    unsafe fn add_volume_columns_avx2(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        amplitude: f32,
        cells: &[i32],
        fades: &[f32],
        offsets: &[f32],
        tabulate: bool,
        needed: Option<&[u64]>,
        mask_words: usize,
    ) {
        use std::arch::x86_64::{_mm256_set1_ps, _mm256_setr_ps};
        let [size_x, size_y, size_z] = volume.sizes();
        let mut index = 0;
        for z in 0..size_z {
            let shifted_z =
                wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
            let cell_z = floor_i32(shifted_z);
            let dz = (shifted_z - f64::from(cell_z)) as f32;
            let fade_z = smoothstep(dz);
            for x in 0..size_x {
                let col = x + z * size_x;
                let col_mask = needed.map(|n| &n[col * mask_words..(col + 1) * mask_words]);
                if col_mask.is_some_and(|m| m.iter().all(|&w| w == 0)) {
                    index += size_y;
                    continue;
                }
                let shifted_x =
                    wrap(f64::from(volume.coordinate(0, x)) * xz_scale) + self.table.offsets[0];
                let cell_x = floor_i32(shifted_x);
                let dx = (shifted_x - f64::from(cell_x)) as f32;
                let fade_x = smoothstep(dx);
                let p = self.table.permute(cell_x);
                let q = self.table.permute(cell_x.wrapping_add(1));
                let terms = tabulate.then(|| CornerTerms::new(dx, dz));
                let mut previous_y = i32::MIN;
                let mut xz_dots = [0.0_f32; 8];
                let mut y_gradients = [0.0_f32; 8];
                let column = &mut buffer[index..index + size_y];
                let mut y = 0;
                while y < size_y {
                    if let Some(mask) = col_mask {
                        let next = next_needed_y(mask, y);
                        if next != y {
                            y = next;
                            continue;
                        }
                    }
                    let cell = cells[y];
                    // Process eight Ys in distinct cells using AVX2 without FMA.
                    if let Some(terms) = terms.as_ref().filter(|_| y + 8 <= size_y) {
                        let block = &cells[y..y + 8];
                        if block.windows(2).all(|pair| pair[0] != pair[1]) {
                            let indices: [[usize; 8]; 8] = std::array::from_fn(|lane| {
                                self.gradient_indices_at(p, q, block[lane], cell_z)
                            });
                            let mut dots = [_mm256_set1_ps(0.0); 8];
                            let mut grads = [_mm256_set1_ps(0.0); 8];
                            for i in 0..8 {
                                let t0 = terms.get(i, indices[0][i]);
                                let t1 = terms.get(i, indices[1][i]);
                                let t2 = terms.get(i, indices[2][i]);
                                let t3 = terms.get(i, indices[3][i]);
                                let t4 = terms.get(i, indices[4][i]);
                                let t5 = terms.get(i, indices[5][i]);
                                let t6 = terms.get(i, indices[6][i]);
                                let t7 = terms.get(i, indices[7][i]);
                                dots[i] = _mm256_setr_ps(
                                    t0[0], t1[0], t2[0], t3[0], t4[0], t5[0], t6[0], t7[0],
                                );
                                grads[i] = _mm256_setr_ps(
                                    t0[1], t1[1], t2[1], t3[1], t4[1], t5[1], t6[1], t7[1],
                                );
                            }
                            let out: &mut [f32; 8] = (&mut column[y..y + 8]).try_into().unwrap();
                            let off: &[f32; 8] = (&offsets[y..y + 8]).try_into().unwrap();
                            let fad: &[f32; 8] = (&fades[y..y + 8]).try_into().unwrap();
                            add_eight_avx2(out, off, fad, dots, grads, [fade_x, fade_z], amplitude);
                            y += 8;
                            continue;
                        }
                    }
                    if let Some(terms) = terms.as_ref().filter(|_| y + 4 <= size_y) {
                        let block = &cells[y..y + 4];
                        if block.windows(2).all(|pair| pair[0] != pair[1]) {
                            let indices: [[usize; 8]; 4] = std::array::from_fn(|lane| {
                                self.gradient_indices_at(p, q, block[lane], cell_z)
                            });
                            add_four(
                                &mut column[y..y + 4],
                                &offsets[y..y + 4],
                                &fades[y..y + 4],
                                |i, lane| terms.get(i, indices[lane][i]),
                                [fade_x, fade_z],
                                amplitude,
                            );
                            y += 4;
                            continue;
                        }
                    }
                    if previous_y != cell {
                        if let Some(terms) = &terms {
                            let indices = self.gradient_indices_at(p, q, cell, cell_z);
                            for i in 0..8 {
                                [xz_dots[i], y_gradients[i]] = terms.get(i, indices[i]);
                            }
                        } else {
                            let gradients = self.gradients_at(p, q, cell, cell_z);
                            for i in 0..8 {
                                xz_dots[i] = gradients[i][0] * (dx - (i & 1) as f32)
                                    + gradients[i][2] * (dz - ((i >> 2) & 1) as f32);
                                y_gradients[i] = gradients[i][1];
                            }
                        }
                        previous_y = cell;
                    }
                    // Process eight Ys in the same cell using AVX2 without FMA.
                    if y + 8 <= size_y && cells[y + 1..y + 8].iter().all(|&c| c == cell) {
                        let dots = [
                            _mm256_set1_ps(xz_dots[0]),
                            _mm256_set1_ps(xz_dots[1]),
                            _mm256_set1_ps(xz_dots[2]),
                            _mm256_set1_ps(xz_dots[3]),
                            _mm256_set1_ps(xz_dots[4]),
                            _mm256_set1_ps(xz_dots[5]),
                            _mm256_set1_ps(xz_dots[6]),
                            _mm256_set1_ps(xz_dots[7]),
                        ];
                        let grads = [
                            _mm256_set1_ps(y_gradients[0]),
                            _mm256_set1_ps(y_gradients[1]),
                            _mm256_set1_ps(y_gradients[2]),
                            _mm256_set1_ps(y_gradients[3]),
                            _mm256_set1_ps(y_gradients[4]),
                            _mm256_set1_ps(y_gradients[5]),
                            _mm256_set1_ps(y_gradients[6]),
                            _mm256_set1_ps(y_gradients[7]),
                        ];
                        let out: &mut [f32; 8] = (&mut column[y..y + 8]).try_into().unwrap();
                        let off: &[f32; 8] = (&offsets[y..y + 8]).try_into().unwrap();
                        let fad: &[f32; 8] = (&fades[y..y + 8]).try_into().unwrap();
                        add_eight_avx2(out, off, fad, dots, grads, [fade_x, fade_z], amplitude);
                        y += 8;
                        continue;
                    }
                    if y + 4 <= size_y && cells[y + 1..y + 4].iter().all(|&c| c == cell) {
                        add_four(
                            &mut column[y..y + 4],
                            &offsets[y..y + 4],
                            &fades[y..y + 4],
                            |i, _| [xz_dots[i], y_gradients[i]],
                            [fade_x, fade_z],
                            amplitude,
                        );
                        y += 4;
                        continue;
                    }
                    let dy = offsets[y];
                    let values = std::array::from_fn(|i| {
                        xz_dots[i] + y_gradients[i] * (dy - ((i >> 1) & 1) as f32)
                    });
                    column[y] += amplitude * lerp3([fade_x, fades[y], fade_z], values);
                    y += 1;
                }
                index += size_y;
            }
        }
    }
}

/// Maximum number of 64-bit demand-mask words per column (384 Y samples).
const MAX_MASK_WORDS: usize = 6;
const MAX_MASK_Y: usize = MAX_MASK_WORDS * 64;
/// Y columns up to this height keep their per-Y samples on the stack.
const STACK_Y: usize = 384;
/// Y cell changes per column from which [`CornerTerms`] are tabulated.
const TABULATE_CHANGES: usize = 4;

#[inline]
fn next_needed_y(mask: &[u64], y: usize) -> usize {
    let word_index = y >> 6;
    let shifted = mask[word_index] >> (y & 63);
    if shifted == 0 {
        (word_index + 1) * 64
    } else {
        y + shifted.trailing_zeros() as usize
    }
}

/// One column's corner terms by XZ corner (bit 0 X, bit 1 Z) and gradient index:
/// the XZ dot product, computed exactly as for a single cell, and the Y gradient.
struct CornerTerms([[[f32; 2]; 16]; 4]);

impl CornerTerms {
    fn new(dx: f32, dz: f32) -> Self {
        Self(std::array::from_fn(|corner| {
            std::array::from_fn(|gradient| {
                let [gx, gy, gz] = PERLIN_GRADIENTS[gradient];
                [
                    gx * (dx - (corner & 1) as f32) + gz * (dz - (corner >> 1) as f32),
                    gy,
                ]
            })
        }))
    }

    /// The XZ dot product and Y gradient of `corner` (bit 0 X, bit 1 Y, bit 2 Z).
    #[inline]
    fn get(&self, corner: usize, gradient: usize) -> [f32; 2] {
        self.0[(corner & 1) | ((corner >> 1) & 2)][gradient & 15]
    }
}

#[derive(Clone, Debug)]
pub struct SmearedPerlinNoise {
    base: PerlinNoise,
    fudge_y_scale: f64,
}

impl SmearedPerlinNoise {
    pub fn new(random: &mut impl RandomSource, fudge_y_scale: f64) -> Self {
        Self {
            base: PerlinNoise::new(random),
            fudge_y_scale,
        }
    }
    pub fn table(&self) -> &GradientTable {
        self.base.table()
    }
    pub fn range(&self) -> Result<[f32; 2], super::NanRange> {
        let bound = (self.fudge_y_scale.abs() + 2.0) as f32;
        if bound.is_nan() {
            Err(super::NanRange)
        } else {
            Ok([-bound, bound])
        }
    }
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3(wrap(x), 0.0, wrap(z))
    }
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (cell, relative) = self.base.coordinates([x, y, z]);
        let fudge = compute_fudge_y(y, relative[1], self.fudge_y_scale);
        self.base.sample(
            cell,
            [
                relative[0] as f32,
                (relative[1] - fudge) as f32,
                relative[2] as f32,
            ],
            relative[1] as f32,
        )
    }
    // This inherited method samples the unsmeared field, just as vanilla does.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        self.base.noise_with_derivative(x, y, z, derivative)
    }
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.base.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
            None,
        )
    }
    pub fn add_to_needed(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        needed: &[u64],
    ) -> Result<(), DensityError> {
        self.base.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
            Some(needed),
        )
    }
}

fn compute_fudge_y(input_y: f64, relative_y: f64, scale: f64) -> f64 {
    let limited_y = if input_y >= 0.0 && input_y < relative_y {
        input_y
    } else {
        relative_y
    };
    f64::from(floor_i32(limited_y / scale + f64::from(1e-7_f32))) * scale
}

/// Adds four Y samples, laid out lane by lane so LLVM vectorizes them (no intrinsics, no target
/// feature). `corner(i, lane)` is corner `i`'s XZ dot product and Y gradient in that lane's cell.
/// Each lane does the one-at-a-time loop's operations in the same order.
#[inline]
fn add_four(
    out: &mut [f32],
    offsets: &[f32],
    fades: &[f32],
    corner: impl Fn(usize, usize) -> [f32; 2],
    [fade_x, fade_z]: [f32; 2],
    amplitude: f32,
) {
    let dy: [f32; 4] = std::array::from_fn(|lane| offsets[lane]);
    let fy: [f32; 4] = std::array::from_fn(|lane| fades[lane]);
    let values: [[f32; 4]; 8] = std::array::from_fn(|i| {
        std::array::from_fn(|lane| {
            let [dot, gradient] = corner(i, lane);
            dot + gradient * (dy[lane] - ((i >> 1) & 1) as f32)
        })
    });
    for lane in 0..4 {
        out[lane] += amplitude * lerp3([fade_x, fy[lane], fade_z], values.map(|v| v[lane]));
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn lerp_avx2(
    delta: std::arch::x86_64::__m256,
    start: std::arch::x86_64::__m256,
    end: std::arch::x86_64::__m256,
) -> std::arch::x86_64::__m256 {
    use std::arch::x86_64::{_mm256_add_ps, _mm256_mul_ps, _mm256_sub_ps};
    _mm256_add_ps(start, _mm256_mul_ps(delta, _mm256_sub_ps(end, start)))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn lerp2_avx2(
    a: std::arch::x86_64::__m256,
    b: std::arch::x86_64::__m256,
    v0: std::arch::x86_64::__m256,
    v1: std::arch::x86_64::__m256,
    v2: std::arch::x86_64::__m256,
    v3: std::arch::x86_64::__m256,
) -> std::arch::x86_64::__m256 {
    lerp_avx2(b, lerp_avx2(a, v0, v1), lerp_avx2(a, v2, v3))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn lerp3_avx2(
    fx: std::arch::x86_64::__m256,
    fy: std::arch::x86_64::__m256,
    fz: std::arch::x86_64::__m256,
    values: [std::arch::x86_64::__m256; 8],
) -> std::arch::x86_64::__m256 {
    lerp_avx2(
        fz,
        lerp2_avx2(fx, fy, values[0], values[1], values[2], values[3]),
        lerp2_avx2(fx, fy, values[4], values[5], values[6], values[7]),
    )
}

/// Adds eight Y samples in AVX2 without FMA, matching scalar IEEE-754 operation order.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn add_eight_avx2(
    out: &mut [f32; 8],
    offsets: &[f32; 8],
    fades: &[f32; 8],
    dots: [std::arch::x86_64::__m256; 8],
    grads: [std::arch::x86_64::__m256; 8],
    [fade_x, fade_z]: [f32; 2],
    amplitude: f32,
) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_loadu_ps, _mm256_mul_ps, _mm256_set1_ps, _mm256_storeu_ps,
        _mm256_sub_ps,
    };
    let dy = unsafe { _mm256_loadu_ps(offsets.as_ptr()) };
    let fy = unsafe { _mm256_loadu_ps(fades.as_ptr()) };
    let dy0 = _mm256_sub_ps(dy, _mm256_set1_ps(0.0));
    let dy1 = _mm256_sub_ps(dy, _mm256_set1_ps(1.0));
    let values = [
        _mm256_add_ps(dots[0], _mm256_mul_ps(grads[0], dy0)),
        _mm256_add_ps(dots[1], _mm256_mul_ps(grads[1], dy0)),
        _mm256_add_ps(dots[2], _mm256_mul_ps(grads[2], dy1)),
        _mm256_add_ps(dots[3], _mm256_mul_ps(grads[3], dy1)),
        _mm256_add_ps(dots[4], _mm256_mul_ps(grads[4], dy0)),
        _mm256_add_ps(dots[5], _mm256_mul_ps(grads[5], dy0)),
        _mm256_add_ps(dots[6], _mm256_mul_ps(grads[6], dy1)),
        _mm256_add_ps(dots[7], _mm256_mul_ps(grads[7], dy1)),
    ];
    let fx = _mm256_set1_ps(fade_x);
    let fz = _mm256_set1_ps(fade_z);
    let amp = _mm256_set1_ps(amplitude);
    let sample = _mm256_mul_ps(amp, lerp3_avx2(fx, fy, fz, values));
    let cur = unsafe { _mm256_loadu_ps(out.as_ptr()) };
    unsafe { _mm256_storeu_ps(out.as_mut_ptr(), _mm256_add_ps(cur, sample)) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::LegacyRandom;

    /// The batched loop, with and without a mask of needed Ys, against the one-at-a-time loop.
    #[test]
    fn batched_volume_is_bit_identical() {
        let scales = [
            0.0,
            -0.0,
            0.001,
            -0.001,
            0.125,
            -0.5,
            1.0,
            4.0,
            1e100,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let amplitudes = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::from_bits(1),
        ];
        for seed in [0, -1, 1234, i64::MIN] {
            let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
            let mut random = LegacyRandom::new(seed);
            for height in [1, 2, 3, 4, 5, 7, 8, 9, 31, 64, 65, 97] {
                for (case, &scale) in scales.iter().enumerate() {
                    let minimum = [
                        [-17, -64, 49],
                        [i32::MAX, i32::MIN, -16777216],
                        [16777216, 33554431, -33554432],
                    ][case % 3];
                    let volume = DensityVolume::new(
                        [2, height, 2],
                        minimum,
                        [4, if case % 3 == 0 { i32::MAX } else { 1 }, 16],
                    )
                    .unwrap();
                    for fudge in [None, Some(0.125), Some(-0.25), Some(0.0), Some(f64::NAN)] {
                        let initial = [0.0, -0.0, 1.5, f32::from_bits(1)];
                        let mut a: Vec<_> =
                            (0..volume.size() + 3).map(|i| initial[i % 4]).collect();
                        let (mut b, mut c) = (a.clone(), a.clone());
                        let amplitude = amplitudes[case % amplitudes.len()];
                        // No Y, every Y, and two random sets.
                        let needed = [
                            0,
                            u64::MAX,
                            random.next_long() as u64,
                            random.next_long() as u64,
                        ];
                        let (s, f) = (scale, fudge);
                        noise
                            .add_volume::<false>(&mut a, volume, s, s, amplitude, f, None)
                            .unwrap();
                        noise
                            .add_volume::<true>(&mut b, volume, s, s, amplitude, f, None)
                            .unwrap();
                        noise
                            .add_volume::<true>(&mut c, volume, s, s, amplitude, f, Some(&needed))
                            .unwrap();
                        for (i, ((a, b), c)) in a.iter().zip(&b).zip(&c).enumerate() {
                            let case = (seed, height, scale, fudge, i);
                            assert_eq!(a.to_bits(), b.to_bits(), "{case:?}");
                            // Unneeded Ys (and the tail) hold either the sample or the initial value.
                            let (column, y) = (i / height as usize, i % height as usize);
                            let read = i < volume.size()
                                && (height > 64 || (needed[column] >> y) & 1 == 1);
                            if read || c.to_bits() != initial[i % 4].to_bits() {
                                assert_eq!(a.to_bits(), c.to_bits(), "needed {case:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn multi_word_needed_and_avx2_are_bit_identical() {
        let scales = [
            0.0,
            -0.0,
            0.01,
            -0.05,
            0.25,
            1.0,
            1.3,
            4.0,
            f64::from_bits(1),
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let amplitudes = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f32::from_bits(1),
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
        ];
        let heights = [8, 9, 16, 64, 65, 97, 128, 192, 384];
        let noise = PerlinNoise::new(&mut LegacyRandom::new(1234));
        let mut random = LegacyRandom::new(5678);
        for &height in &heights {
            let mask_words = (height as usize).div_ceil(64);
            for (case, &scale) in scales.iter().enumerate() {
                let volume =
                    DensityVolume::new([2, height, 2], [-17, -64, 49], [4, 1, 16]).unwrap();
                let amplitude = amplitudes[case % amplitudes.len()];
                let mut needed = vec![0_u64; 4 * mask_words];
                for word in 0..mask_words {
                    needed[mask_words + word] = u64::MAX;
                    needed[2 * mask_words + word] = 1_u64 << ((word * 13 + case) % 64);
                    needed[3 * mask_words + word] = random.next_long() as u64;
                }
                let last_y = height as usize - 1;
                needed[2 * mask_words + (last_y >> 6)] |= 1_u64 << (last_y & 63);
                for fudge in [None, Some(0.125)] {
                    let initial = [0.0, -0.0, 1.5, f32::from_bits(1)];
                    let mut scalar: Vec<_> =
                        (0..volume.size() + 3).map(|i| initial[i % 4]).collect();
                    let mut portable = scalar.clone();
                    let mut dispatched = scalar.clone();
                    let mut masked_portable = scalar.clone();
                    let mut masked_dispatched = scalar.clone();
                    noise
                        .add_volume::<false>(
                            &mut scalar,
                            volume,
                            scale,
                            scale,
                            amplitude,
                            fudge,
                            None,
                        )
                        .unwrap();
                    noise
                        .add_volume_portable(
                            &mut portable,
                            volume,
                            scale,
                            scale,
                            amplitude,
                            fudge,
                            None,
                        )
                        .unwrap();
                    noise
                        .add_volume::<true>(
                            &mut dispatched,
                            volume,
                            scale,
                            scale,
                            amplitude,
                            fudge,
                            None,
                        )
                        .unwrap();
                    noise
                        .add_volume_portable(
                            &mut masked_portable,
                            volume,
                            scale,
                            scale,
                            amplitude,
                            fudge,
                            Some(&needed),
                        )
                        .unwrap();
                    noise
                        .add_volume::<true>(
                            &mut masked_dispatched,
                            volume,
                            scale,
                            scale,
                            amplitude,
                            fudge,
                            Some(&needed),
                        )
                        .unwrap();
                    for i in 0..scalar.len() {
                        let ctx = (height, scale, amplitude, fudge, i);
                        assert_eq!(
                            scalar[i].to_bits(),
                            portable[i].to_bits(),
                            "portable {ctx:?}"
                        );
                        assert_eq!(
                            scalar[i].to_bits(),
                            dispatched[i].to_bits(),
                            "dispatched {ctx:?}"
                        );
                        let (column, y) = (i / height as usize, i % height as usize);
                        let read = i < volume.size()
                            && ((needed[column * mask_words + (y >> 6)] >> (y & 63)) & 1 == 1);
                        for (label, buf) in [
                            ("masked_portable", &masked_portable),
                            ("masked_dispatched", &masked_dispatched),
                        ] {
                            if read || buf[i].to_bits() != initial[i % 4].to_bits() {
                                assert_eq!(
                                    scalar[i].to_bits(),
                                    buf[i].to_bits(),
                                    "{label} {ctx:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
        // Verify finite non-smeared bulk output against scalar PerlinNoise::get3.
        for &height in &[8, 16, 65, 384] {
            let volume = DensityVolume::new([2, height, 2], [-17, -64, 49], [4, 1, 16]).unwrap();
            for &scale in &[0.05, 1.25] {
                let mut buf = vec![0.0_f32; volume.size()];
                noise
                    .add_to_volume(&mut buf, volume, scale, scale, 1.0)
                    .unwrap();
                let mut index = 0;
                for z in 0..2 {
                    let cz = f64::from(volume.coordinate(2, z)) * scale;
                    for x in 0..2 {
                        let cx = f64::from(volume.coordinate(0, x)) * scale;
                        for y in 0..height as usize {
                            let cy = f64::from(volume.coordinate(1, y)) * scale;
                            let expected = 0.0_f32 + noise.get3(cx, cy, cz);
                            assert_eq!(
                                buf[index].to_bits(),
                                expected.to_bits(),
                                "get3 ({height}, {scale}, {x}, {y}, {z})"
                            );
                            index += 1;
                        }
                    }
                }
            }
        }
    }
}
