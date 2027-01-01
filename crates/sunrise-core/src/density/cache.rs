use super::*;
use crate::position::BlockPos;

#[derive(Debug)]
pub(super) struct CacheCell {
    volume: Option<DensityVolume>,
    buffer: Vec<f32>,
    value_key: Option<i64>,
    value: f32,
    active: bool,
}
impl Default for CacheCell {
    fn default() -> Self {
        Self {
            volume: None,
            buffer: Vec::new(),
            value_key: None,
            value: f32::NAN,
            active: false,
        }
    }
}
impl CacheCell {
    /// Forgets the cached scalar and volume while keeping the buffer's capacity.
    pub(super) fn reset(&mut self) {
        self.volume = None;
        self.value_key = None;
        self.value = f32::NAN;
        self.active = false;
    }
    #[cfg(test)]
    pub(super) fn is_cleared(&self) -> bool {
        self.volume.is_none() && self.value_key.is_none() && self.value.is_nan() && !self.active
    }
}
impl SamplerContext {
    /// Cache cells belong to this evaluation context, never to shared samplers.
    pub fn cached() -> Self {
        Self {
            caches: Some(Vec::new()),
            ..Self::default()
        }
    }
    /// Far previews evaluate only the supplied lattice. Ordinary generation
    /// retains vanilla's dense strided-volume evaluation and rounding.
    pub fn sparse() -> Self {
        Self {
            sparse: true,
            ..Self::cached()
        }
    }
    /// Keeps each y-fixed slice's plane (a function of x and z only), so that
    /// sampling the same x/z lattice again, at other heights or another
    /// vertical step, reuses it. For one evaluation over one graph: far
    /// previews sample a tile coarsely, then again around its surface.
    pub fn with_planes(mut self) -> Self {
        self.planes = Some(Default::default());
        self
    }
    pub fn clear_caches(&mut self) {
        if let Some(caches) = &mut self.caches {
            for cell in caches.iter_mut() {
                cell.reset();
            }
        }
    }
    fn prepare_cache(&mut self, id: usize) -> Result<bool, SampleError> {
        let Some(caches) = &mut self.caches else {
            return Ok(false);
        };
        if id >= caches.len() {
            caches.resize_with((id + 16) & !15, CacheCell::default);
        }
        if caches[id].active {
            return Err(SampleError::RecursiveCache);
        }
        Ok(true)
    }
}

/// A compiled acyclic cache node. IDs are allocated by the graph compiler and
/// shared only for the same function. The bounded API accepts IDs 0..=65535.
#[derive(Clone, Debug)]
pub struct CachingDensitySampler {
    id: usize,
    input: Arc<dyn DensitySampler>,
}
impl CachingDensitySampler {
    pub fn new(id: usize, input: Arc<dyn DensitySampler>) -> Result<Self, SampleError> {
        if id > 65535 {
            return Err(SampleError::CacheIdOutOfRange);
        }
        Ok(Self { id, input })
    }
    pub fn id(&self) -> usize {
        self.id
    }
    fn populate_volume(
        &self,
        context: &mut SamplerContext,
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        if cell.volume == Some(volume) {
            return Ok(());
        }
        let mut cached = std::mem::take(&mut cell.buffer);
        cached.resize(volume.size(), 0.0);
        // Zero-fill so partial writes on child failure match vanilla's zero-initialized arena.
        cached.fill(0.0);
        cell.volume = Some(volume);
        cell.active = true;
        let result = self.input.sample_volume(context, &mut cached, volume);
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        cell.active = false;
        cell.buffer = cached;
        result
    }
}
impl DensitySampler for CachingDensitySampler {
    fn fused_node(&self) -> Option<FusedNode<'_>> {
        Some(FusedNode::Cache(self))
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        if !context.prepare_cache(self.id)? {
            return self.input.sample_value(context, position);
        }
        let key = BlockPos::new(position[0], position[1], position[2]).pack();
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        if cell.value_key == Some(key) && !cell.value.is_nan() {
            return Ok(cell.value);
        }
        if let Some(volume) = cell.volume
            && let Some(index) = volume.index_of_block(position)
        {
            return Ok(cell.buffer[index]);
        }
        cell.active = true;
        let result = self.input.sample_value(context, position);
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        cell.active = false;
        if let Ok(value) = result {
            cell.value_key = Some(key);
            cell.value = value;
        }
        result
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        if !context.prepare_cache(self.id)? {
            return self.input.sample_volume(context, buffer, volume);
        }
        check_exact_buffer(buffer, volume)?;
        self.populate_volume(context, volume)?;
        buffer.copy_from_slice(&context.caches.as_ref().unwrap()[self.id].buffer);
        Ok(())
    }
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        if !context.prepare_cache(self.id)? {
            return self.input.sample_needed(context, buffer, volume, needed);
        }
        check_exact_buffer(buffer, volume)?;
        self.populate_volume(context, volume)?;
        if usable_mask(needed, volume).is_some_and(|m| m.iter().all(|&w| w == 0)) {
            return Ok(());
        }
        buffer.copy_from_slice(&context.caches.as_ref().unwrap()[self.id].buffer);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Debug)]
    struct Shared(Arc<AtomicU32>);
    impl DensitySampler for Shared {
        fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
            Ok(self.0.load(Ordering::Relaxed) as f32)
        }
    }

    #[test]
    fn reset_keeps_cache_buffers_but_no_cached_results() {
        let value = Arc::new(AtomicU32::new(5));
        let cached = CachingDensitySampler::new(3, Arc::new(Shared(Arc::clone(&value)))).unwrap();
        let volume = DensityVolume::new([2; 3], [0; 3], [1; 3]).unwrap();
        let mut output = [0.0; 8];
        let mut context = SamplerContext::cached();
        for (round, clear) in [SamplerContext::reset, SamplerContext::clear_caches]
            .into_iter()
            .enumerate()
        {
            let before = 5 + 2 * round as u32;
            value.store(before, Ordering::Relaxed);
            cached
                .sample_volume(&mut context, &mut output, volume)
                .unwrap();
            assert_eq!(output, [before as f32; 8]);
            assert_eq!(cached.sample_value(&mut context, [0; 3]), Ok(before as f32));
            assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(before as f32));
            let cell = &context.caches.as_ref().unwrap()[3];
            let (allocation, capacity) = (cell.buffer.as_ptr(), cell.buffer.capacity());
            assert!(capacity >= 8);
            clear(&mut context);
            let cell = &context.caches.as_ref().unwrap()[3];
            assert_eq!(cell.buffer.as_ptr(), allocation);
            assert_eq!(cell.buffer.capacity(), capacity);
            value.store(before + 1, Ordering::Relaxed);
            let after = (before + 1) as f32;
            assert_eq!(cached.sample_value(&mut context, [0; 3]), Ok(after));
            assert_eq!(cached.sample_value(&mut context, [9; 3]), Ok(after));
            cached
                .sample_volume(&mut context, &mut output, volume)
                .unwrap();
            assert_eq!(output, [after; 8]);
            assert_eq!(
                context.caches.as_ref().unwrap()[3].buffer.as_ptr(),
                allocation
            );
            context.reset();
        }
        context.clear_scratch();
        assert!(context.caches.as_ref().unwrap().is_empty());
    }
}
