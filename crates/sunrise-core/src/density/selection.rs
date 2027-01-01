use super::*;

#[derive(Clone, Debug)]
pub struct RangeChoiceSampler {
    pub input: Arc<dyn DensitySampler>,
    pub min_inclusive: f32,
    pub max_exclusive: f32,
    pub when_in_range: Arc<dyn DensitySampler>,
    pub when_out_of_range: Arc<dyn DensitySampler>,
}
impl RangeChoiceSampler {
    fn contains(&self, value: f32) -> bool {
        value >= self.min_inclusive && value < self.max_exclusive
    }

    /// Keeps `in_range`'s value where `input` is in range and takes `outside`'s elsewhere:
    /// vanilla's conditional store, as a select on the values' bits.
    ///
    /// Its own function over three plain slices on purpose. Written inside `sample_volume` as
    /// `if self.contains(input) { *value } else { outside }`, the loop compiles to one branch
    /// per value, mispredicted wherever the choice changes; this form is vectorized.
    #[inline(never)]
    fn choose(&self, in_range: &mut [f32], input: &[f32], outside: &[f32]) {
        let (min, max) = (self.min_inclusive, self.max_exclusive);
        for ((value, &input), &outside) in in_range.iter_mut().zip(input).zip(outside) {
            let keep = u32::from(input >= min && input < max).wrapping_neg();
            *value = f32::from_bits((value.to_bits() & keep) | (outside.to_bits() & !keep));
        }
    }
}
impl DensitySampler for RangeChoiceSampler {
    fn fused_node(&self) -> Option<FusedNode<'_>> {
        Some(FusedNode::RangeChoice {
            input: &self.input,
            min_inclusive: self.min_inclusive,
            max_exclusive: self.max_exclusive,
            when_in_range: &self.when_in_range,
            when_out_of_range: &self.when_out_of_range,
        })
    }
    fn vertical_slice_inputs(&self) -> Option<(i32, Vec<&Arc<dyn DensitySampler>>)> {
        Some((
            1,
            vec![&self.input, &self.when_in_range, &self.when_out_of_range],
        ))
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        if self.contains(self.input.sample_value(context, position)?) {
            self.when_in_range.sample_value(context, position)
        } else {
            self.when_out_of_range.sample_value(context, position)
        }
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_choice(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_choice(context, buffer, volume, usable_mask(needed, volume))
    }
}
impl RangeChoiceSampler {
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_choice(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        // Vanilla evaluates the in-range branch before the selector in bulk.
        sample_with(&*self.when_in_range, context, buffer, volume, needed)?;
        context.with_buffer(volume.size(), |context, input| {
            sample_with(&*self.input, context, input, volume, needed)?;
            // The other branch is read only where the selector is out of range, so it need
            // not be sampled elsewhere. It is still asked, in vanilla's order.
            let outside_needed = needed_where(input, volume, needed, |v| !self.contains(v));
            let outside_needed = outside_needed.as_deref();
            context.with_buffer(volume.size(), |context, outside| {
                sample_with(
                    &*self.when_out_of_range,
                    context,
                    outside,
                    volume,
                    outside_needed,
                )?;
                self.choose(buffer, input, outside);
                Ok(())
            })
        })
    }
}

/// An explicitly compiled value. Distinguishing literal constants here avoids
/// scratch allocation in the constant-endpoint interpolation specializations.
#[derive(Clone, Debug)]
pub enum DensityValue {
    Constant(f32),
    Sampler(Arc<dyn DensitySampler>),
}
impl DensityValue {
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        match self {
            Self::Constant(value) => Ok(*value),
            Self::Sampler(sampler) => sampler.sample_value(context, position),
        }
    }
    /// Samples the volume, or with `needed` only the Ys it sets ([`DensitySampler::sample_needed`]).
    fn with_volume<T>(
        &self,
        context: &mut SamplerContext,
        volume: DensityVolume,
        needed: Option<&[u64]>,
        use_values: impl FnOnce(&mut SamplerContext, Values<'_>) -> Result<T, SampleError>,
    ) -> Result<T, SampleError> {
        match self {
            Self::Constant(value) => use_values(context, Values::Constant(*value)),
            Self::Sampler(sampler) => context.with_buffer(volume.size(), |context, buffer| {
                match needed {
                    Some(needed) => sampler.sample_needed(context, buffer, volume, needed)?,
                    None => sampler.sample_volume(context, buffer, volume)?,
                }
                use_values(context, Values::Buffer(buffer))
            }),
        }
    }
    /// For a sampled value, the Ys of each column (one bit per Y, if at most 64) that a caller
    /// needing `needed` reads through an `alpha` that `reads` it.
    fn needed(
        &self,
        alpha: &[f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
        reads: fn(f32) -> bool,
    ) -> Option<Vec<u64>> {
        if matches!(self, Self::Constant(_)) {
            return None;
        }
        needed_where(alpha, volume, needed, reads)
    }
}
#[derive(Clone, Copy)]
enum Values<'a> {
    Constant(f32),
    Buffer(&'a [f32]),
}
impl Values<'_> {
    fn get(self, index: usize) -> f32 {
        match self {
            Self::Constant(value) => value,
            Self::Buffer(buffer) => buffer[index],
        }
    }
}
#[derive(Clone, Debug)]
pub struct LerpSampler {
    pub alpha: Arc<dyn DensitySampler>,
    pub first: DensityValue,
    pub second: DensityValue,
}
pub(super) fn interpolate(alpha: f32, first: f32, second: f32) -> f32 {
    if alpha == 0.0 {
        first
    } else if alpha == 1.0 {
        second
    } else {
        first + alpha * (second - first)
    }
}
impl DensitySampler for LerpSampler {
    fn fused_node(&self) -> Option<FusedNode<'_>> {
        Some(FusedNode::Lerp {
            alpha: &self.alpha,
            first: &self.first,
            second: &self.second,
        })
    }
    fn vertical_slice_inputs(&self) -> Option<(i32, Vec<&Arc<dyn DensitySampler>>)> {
        let mut inputs = vec![&self.alpha];
        if let DensityValue::Sampler(s) = &self.first {
            inputs.push(s);
        }
        if let DensityValue::Sampler(s) = &self.second {
            inputs.push(s);
        }
        Some((1, inputs))
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let alpha = self.alpha.sample_value(context, position)?;
        if alpha == 0.0 {
            return self.first.sample_value(context, position);
        }
        if alpha == 1.0 {
            return self.second.sample_value(context, position);
        }
        let first = self.first.sample_value(context, position)?;
        let second = self.second.sample_value(context, position)?;
        Ok(interpolate(alpha, first, second))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_lerp(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_lerp(context, buffer, volume, usable_mask(needed, volume))
    }
}
impl LerpSampler {
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_lerp(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        sample_with(&*self.alpha, context, buffer, volume, needed)?;
        // `interpolate` reads `first` only where alpha is not 1 and `second` only where it is
        // not 0, so they need not be sampled elsewhere.
        let first_needed = (self.first).needed(buffer, volume, needed, |alpha| alpha != 1.0);
        let second_needed = (self.second).needed(buffer, volume, needed, |alpha| alpha != 0.0);
        let (first_needed, second_needed) = (first_needed.as_deref(), second_needed.as_deref());
        self.first
            .with_volume(context, volume, first_needed, |context, first| {
                self.second
                    .with_volume(context, volume, second_needed, |_, second| {
                        for (index, alpha) in buffer.iter_mut().enumerate() {
                            *alpha = interpolate(*alpha, first.get(index), second.get(index));
                        }
                        Ok(())
                    })
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidIntervals;
impl std::fmt::Display for InvalidIntervals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("compiled interval selection requires one more branch than thresholds, at most 256 branches")
    }
}
impl std::error::Error for InvalidIntervals {}

/// Compiled interval selection. Threshold order is preserved, including NaNs
/// and equal thresholds; sorting and codec validation belong to the compiler.
#[derive(Clone, Debug)]
pub struct IntervalSelectSampler {
    input: Arc<dyn DensitySampler>,
    thresholds: Vec<f32>,
    branches: Vec<Arc<dyn DensitySampler>>,
}
impl IntervalSelectSampler {
    pub fn new(
        input: Arc<dyn DensitySampler>,
        thresholds: Vec<f32>,
        branches: Vec<Arc<dyn DensitySampler>>,
    ) -> Result<Self, InvalidIntervals> {
        if branches.len() > 256 || thresholds.len().checked_add(1) != Some(branches.len()) {
            return Err(InvalidIntervals);
        }
        Ok(Self {
            input,
            thresholds,
            branches,
        })
    }
    fn select(&self, value: f32) -> usize {
        self.thresholds
            .iter()
            .position(|threshold| value < *threshold)
            .unwrap_or(self.branches.len() - 1)
    }
}
impl DensitySampler for IntervalSelectSampler {
    fn vertical_slice_inputs(&self) -> Option<(i32, Vec<&Arc<dyn DensitySampler>>)> {
        let mut inputs = Vec::with_capacity(1 + self.branches.len());
        inputs.push(&self.input);
        inputs.extend(self.branches.iter());
        Some((1, inputs))
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let value = self.input.sample_value(context, position)?;
        self.branches[self.select(value)].sample_value(context, position)
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        self.sample_select(context, buffer, volume, None)
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_select(context, buffer, volume, usable_mask(needed, volume))
    }
}
impl IntervalSelectSampler {
    /// The volume, or with `needed` only the Ys it sets.
    fn sample_select(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Result<(), SampleError> {
        check_exact_buffer(buffer, volume)?;
        let total = volume
            .size()
            .checked_mul(self.branches.len())
            .filter(|count| *count <= isize::MAX as usize / size_of::<f32>())
            .ok_or(DensityError::VolumeTooLarge)?;
        sample_with(&*self.input, context, buffer, volume, needed)?;
        // Each value is read from the one branch its input selects, so a branch need not be
        // sampled elsewhere. Every branch is still asked, in vanilla's order.
        let branch_needed = self.branch_needed(buffer, volume, needed);
        let stride = (volume.size() / volume.sizes()[1]) * mask_words(volume.sizes()[1]);
        // Contiguous retained storage replaces a separate allocation per branch.
        // Each child still receives a slice with exactly the logical volume size.
        context.with_buffer(total, |context, values| {
            for (index, (branch, output)) in self
                .branches
                .iter()
                .zip(values.chunks_exact_mut(volume.size()))
                .enumerate()
            {
                let needed = branch_needed
                    .as_ref()
                    .map(|masks| &masks[index * stride..(index + 1) * stride]);
                sample_with(&**branch, context, output, volume, needed)?;
            }
            // Delay every output selection until all child volumes have returned.
            for (index, input) in buffer.iter_mut().enumerate() {
                *input = values[self.select(*input) * volume.size() + index];
            }
            Ok(())
        })
    }

    /// Per-branch Y demand masks for volumes up to `MAX_MASK_Y` tall.
    fn branch_needed(
        &self,
        input: &[f32],
        volume: DensityVolume,
        needed: Option<&[u64]>,
    ) -> Option<Vec<u64>> {
        let size_y = volume.sizes()[1];
        if size_y > MAX_MASK_Y {
            return None;
        }
        let words = mask_words(size_y);
        let columns = volume.size() / size_y;
        let stride = columns * words;
        let needed = needed.and_then(|n| n.get(..stride));
        let mut masks = vec![0_u64; self.branches.len() * stride];
        for (column, values) in input[..volume.size()].chunks_exact(size_y).enumerate() {
            let col_base = column * words;
            for (word, chunk) in values.chunks(64).enumerate() {
                let wanted = needed.map_or(u64::MAX, |n| n[col_base + word]);
                if wanted == 0 {
                    continue;
                }
                for (bit, &value) in chunk.iter().enumerate() {
                    if (wanted >> bit) & 1 != 0 {
                        masks[self.select(value) * stride + col_base + word] |= 1_u64 << bit;
                    }
                }
            }
        }
        Some(masks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingBranch {
        inner: Arc<dyn DensitySampler>,
        spoiled: AtomicUsize,
    }

    impl DensitySampler for CountingBranch {
        fn sample_value(
            &self,
            context: &mut SamplerContext,
            position: [i32; 3],
        ) -> Result<f32, SampleError> {
            self.inner.sample_value(context, position)
        }

        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.inner.sample_volume(context, buffer, volume)
        }

        fn sample_needed(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
            needed: &[u64],
        ) -> Result<(), SampleError> {
            self.inner.sample_volume(context, buffer, volume)?;
            let size_y = volume.sizes()[1];
            let words = mask_words(size_y);
            let Some(mask) = usable_mask(needed, volume) else {
                return Ok(());
            };
            for (col, col_values) in buffer[..volume.size()].chunks_exact_mut(size_y).enumerate() {
                let col_base = col * words;
                for (y, slot) in col_values.iter_mut().enumerate() {
                    if (mask[col_base + (y >> 6)] >> (y & 63)) & 1 == 0 {
                        *slot = f32::NAN;
                        self.spoiled.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Ok(())
        }
    }

    #[test]
    fn interval_select_propagates_multi_word_demand_masks_up_to_max_mask_y() {
        for size_y in [130_i32, MAX_MASK_Y as i32] {
            let input: Arc<dyn DensitySampler> = Arc::new(GradientSampler::new(
                Axis::Y,
                TilingMode::ClampToEdge,
                0,
                size_y,
                0.0,
                3.0,
            ));
            let branches: Vec<Arc<CountingBranch>> = [10.0, 20.0, 30.0]
                .into_iter()
                .map(|v| {
                    Arc::new(CountingBranch {
                        inner: Arc::new(ConstantSampler(v)),
                        spoiled: AtomicUsize::new(0),
                    })
                })
                .collect();
            let sampler = IntervalSelectSampler::new(
                input,
                vec![1.0, 2.0],
                branches
                    .iter()
                    .map(|b| Arc::clone(b) as Arc<dyn DensitySampler>)
                    .collect(),
            )
            .unwrap();
            let volume = DensityVolume::new([2, size_y, 2], [0; 3], [1; 3]).unwrap();
            let mut ctx = SamplerContext::default();
            let mut actual = vec![0.0; volume.size()];
            sampler
                .sample_volume(&mut ctx, &mut actual, volume)
                .unwrap();
            for (index, &val) in actual.iter().enumerate() {
                let y = index % size_y as usize;
                let expected = sampler.sample_value(&mut ctx, [0, y as i32, 0]).unwrap();
                assert_eq!(val.to_bits(), expected.to_bits(), "size_y={size_y} y={y}");
            }
            for (branch_idx, branch) in branches.iter().enumerate() {
                assert!(
                    branch.spoiled.load(Ordering::Relaxed) > 0,
                    "size_y={size_y} branch={branch_idx} should skip unselected Ys"
                );
            }
        }
    }
}
