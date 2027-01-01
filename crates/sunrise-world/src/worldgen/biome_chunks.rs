//! The generator's cache of chunks' biomes ([`super::generator`]).

use super::{biome::BiomeId, biome_chunk::BiomeChunk};
use std::sync::{Arc, Weak};
use sunrise_core::fast_hash::FxHashMap;

/// Chunks the biome cache keeps ([`BiomeChunks`]).
pub(crate) const CACHE_LIMIT: usize = 4096;

/// Chunks' biomes: a weak index finds any chunk something still holds, two strong generations keep recent ones.
#[derive(Default)]
pub(crate) struct BiomeChunks {
    now: FxHashMap<(i32, i32), Arc<BiomeChunk<BiomeId>>>, // LOOKUP
    old: FxHashMap<(i32, i32), Arc<BiomeChunk<BiomeId>>>, // LOOKUP
    live: FxHashMap<(i32, i32), Weak<BiomeChunk<BiomeId>>>, // LOOKUP
}
impl BiomeChunks {
    pub(crate) fn get(&mut self, key: &(i32, i32)) -> Option<Arc<BiomeChunk<BiomeId>>> {
        if let Some(chunk) = self.now.get(key) {
            return Some(chunk.clone());
        }
        let chunk = match self.old.remove(key) {
            Some(chunk) => chunk,
            None => match self.live.get(key)?.upgrade() {
                Some(chunk) => chunk,
                None => {
                    self.live.remove(key);
                    return None;
                }
            },
        };
        self.insert(*key, chunk.clone());
        Some(chunk)
    }
    pub(crate) fn insert(&mut self, key: (i32, i32), chunk: Arc<BiomeChunk<BiomeId>>) {
        self.live.insert(key, Arc::downgrade(&chunk));
        if self.now.len() >= CACHE_LIMIT / 2 && !self.now.contains_key(&key) {
            self.old = std::mem::take(&mut self.now);
            self.live.retain(|_, chunk| chunk.strong_count() > 0); // ORDER-FREE: prunes dead weak refs
        }
        self.now.insert(key, chunk);
    }
    /// The chunks held strongly.
    pub(crate) fn len(&self) -> usize {
        self.now.len() + self.old.len()
    }
    /// The chunks held strongly; those only indexed belong to whoever holds them.
    pub(crate) fn values(&self) -> impl Iterator<Item = &Arc<BiomeChunk<BiomeId>>> {
        self.now.values().chain(self.old.values()) // ORDER-FREE: callers sum
    }
    /// Entry slots of all three maps.
    pub(crate) fn capacity(&self) -> usize {
        self.now.capacity() + self.old.capacity() + self.live.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::position::ChunkPos;

    fn chunk(x: i32) -> Arc<BiomeChunk<BiomeId>> {
        Arc::new(BiomeChunk::new(ChunkPos::new(x, 0), 0, 16, BiomeId(x as u32)).unwrap())
    }

    /// The biome cache keeps a chunk that is read again across generations, and never holds more than
    /// its limit.
    #[test]
    fn biome_chunks_keep_what_is_read_again() {
        let mut cache = BiomeChunks::default();
        cache.insert((-1, 0), chunk(-1));
        let kept = cache.get(&(-1, 0)).unwrap();
        let kept_ptr = Arc::as_ptr(&kept);
        drop(kept);
        for x in 0..(CACHE_LIMIT * 3) as i32 {
            cache.insert((x, 0), chunk(x));
            // Read every so often, it moves up to the generation filling.
            if x % 512 == 0 {
                assert_eq!(Arc::as_ptr(&cache.get(&(-1, 0)).unwrap()), kept_ptr);
            }
            assert!(cache.len() <= CACHE_LIMIT);
        }
        assert_eq!(Arc::as_ptr(&cache.get(&(-1, 0)).unwrap()), kept_ptr);
        // The last chunks inserted are there; the first ones, never read again nor held, are gone.
        let last = (CACHE_LIMIT * 3) as i32 - 1;
        assert_eq!(
            cache.get(&(last, 0)).unwrap().section(0),
            chunk(last).section(0)
        );
        assert!(cache.get(&(0, 0)).is_none());
        assert_eq!(cache.live.len(), cache.len());
    }

    /// A chunk held outside the cache is found however many chunks came after it, and leaves once dropped.
    #[test]
    fn biome_chunks_find_what_is_held_elsewhere_until_it_is_dropped() {
        let mut cache = BiomeChunks::default();
        let held = chunk(-1);
        cache.insert((-1, 0), held.clone());
        let mut next = 0;
        let mut push_out = |cache: &mut BiomeChunks| {
            for _ in 0..CACHE_LIMIT * 3 {
                cache.insert((next, 0), chunk(next));
                next += 1;
                assert!(cache.len() <= CACHE_LIMIT);
            }
        };
        push_out(&mut cache);
        assert!(!cache.now.contains_key(&(-1, 0)) && !cache.old.contains_key(&(-1, 0)));
        assert!(Arc::ptr_eq(&cache.get(&(-1, 0)).unwrap(), &held));
        push_out(&mut cache);
        assert!(!cache.now.contains_key(&(-1, 0)) && !cache.old.contains_key(&(-1, 0)));
        drop(held);
        assert!(cache.get(&(-1, 0)).is_none());
        assert!(!cache.live.contains_key(&(-1, 0)));
        // A dropped chunk the cache is never asked for again leaves at the next generation.
        let gone = chunk(-2);
        cache.insert((-2, 0), gone.clone());
        push_out(&mut cache);
        drop(gone);
        assert!(cache.live.contains_key(&(-2, 0)));
        push_out(&mut cache);
        assert!(!cache.live.contains_key(&(-2, 0)));
        assert_eq!(cache.live.len(), cache.len());
    }
}
