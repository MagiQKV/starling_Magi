//! A level's capability generations: a number per block position that a provider advances
//! (`level_invalidate_capabilities`) when its answer there changes with no block change, which a
//! kept capability (`BlockCapabilityCache`) compares to know it must look again (#3446).
//!
//! Only positions a provider invalidated have an entry; every other position reads the level's
//! floor. Entries go with their chunk. Every number, an entry's or the floor's, is drawn once
//! from the level's own counter, so a position never reads a number it read before while the
//! level is open: when a chunk that held entries unloads, the floor moves on, and a position of
//! that chunk read again after it reloads differs from anything read before. That costs the
//! level's other uninvalidated positions one changed read, so their caches look again once.
use std::collections::HashMap;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};

/// Push-invalidated capability cache listeners keyed by chunk and block position (NeoForge's
/// `ILevelExtension.registerCapabilityListener`). Dropping invalidates all registered listeners.
/// A flag registered while a transaction is open is also held by that frame, which clears it on abort.
#[derive(Debug, Default)]
pub struct CapabilityListeners {
    chunks: HashMap<(i32, i32), HashMap<(i32, i32, i32), Vec<Weak<AtomicBool>>>>,
}

impl CapabilityListeners {
    /// Register a cache's validity flag at `pos`.
    pub fn register(&mut self, pos: (i32, i32, i32), flag: &Arc<AtomicBool>) {
        let list = self
            .chunks
            .entry(chunk_of(pos))
            .or_default()
            .entry(pos)
            .or_default();
        // Prune dead listeners if the slot grows so repeated churn doesn't accumulate Weak pointers.
        if list.len() >= 8 {
            list.retain(|w| w.strong_count() > 0);
        }
        list.push(Arc::downgrade(flag));
    }

    /// Invalidate all caches registered at `pos`. Constant-time no-op when no listeners exist.
    #[inline]
    pub fn invalidate_pos(&mut self, pos: (i32, i32, i32)) {
        if self.chunks.is_empty() {
            return;
        }
        let chunk_key = chunk_of(pos);
        if let Some(chunk) = self.chunks.get_mut(&chunk_key) {
            if let Some(list) = chunk.remove(&pos) {
                for weak in list {
                    if let Some(flag) = weak.upgrade() {
                        flag.store(false, Ordering::Release);
                    }
                }
            }
            if chunk.is_empty() {
                self.chunks.remove(&chunk_key);
            }
        }
    }

    /// Invalidate all caches registered in `chunk`.
    #[inline]
    pub fn unload_chunk(&mut self, chunk: (i32, i32)) {
        if self.chunks.is_empty() {
            return;
        }
        if let Some(positions) = self.chunks.remove(&chunk) {
            for (_, list) in positions {
                for weak in list {
                    if let Some(flag) = weak.upgrade() {
                        flag.store(false, Ordering::Release);
                    }
                }
            }
        }
    }

    /// Invalidate all caches whose position matches `pred` (used by `BlockEntities::unload`).
    #[inline]
    pub fn invalidate_matching(&mut self, mut pred: impl FnMut(&(i32, i32, i32)) -> bool) {
        if self.chunks.is_empty() {
            return;
        }
        self.chunks.retain(|_, positions| {
            positions.retain(|pos, list| {
                if pred(pos) {
                    for weak in list.drain(..) {
                        if let Some(flag) = weak.upgrade() {
                            flag.store(false, Ordering::Release);
                        }
                    }
                    false
                } else {
                    true
                }
            });
            !positions.is_empty()
        });
    }

    /// Invalidate every registered listener across the whole level (on clear or drop, never on park).
    #[inline]
    pub fn invalidate_all(&mut self) {
        if self.chunks.is_empty() {
            return;
        }
        for (_, positions) in self.chunks.drain() {
            for (_, list) in positions {
                for weak in list {
                    if let Some(flag) = weak.upgrade() {
                        flag.store(false, Ordering::Release);
                    }
                }
            }
        }
    }
}

impl Drop for CapabilityListeners {
    fn drop(&mut self) {
        self.invalidate_all();
    }
}

/// The capability generations of one level, dropped with it.
#[derive(Debug, Default)]
pub struct CapabilityGenerations {
    /// The last number drawn.
    drawn: u64,
    /// What a position without an entry reads.
    floor: u64,
    /// The positions invalidated since their chunk loaded, by chunk.
    chunks: HashMap<(i32, i32), HashMap<(i32, i32, i32), u64>>,
    /// Push-invalidated listeners registered by `BlockCapabilityCache`.
    listeners: CapabilityListeners,
}

fn chunk_of((x, _, z): (i32, i32, i32)) -> (i32, i32) {
    (x >> 4, z >> 4)
}

impl CapabilityGenerations {
    /// The generation at `pos`: O(1) floor read when empty, else two map lookups, no allocation.
    #[inline]
    pub fn get(&self, pos: (i32, i32, i32)) -> u64 {
        if self.chunks.is_empty() {
            return self.floor;
        }
        self.chunks
            .get(&chunk_of(pos))
            .and_then(|chunk| chunk.get(&pos))
            .copied()
            .unwrap_or(self.floor)
    }
    /// Register a cache's validity flag at `pos`.
    pub fn register_listener(&mut self, pos: (i32, i32, i32), flag: &Arc<AtomicBool>) {
        self.listeners.register(pos, flag);
    }
    /// Invalidate push listeners at `pos` (called on block-state changes).
    #[inline]
    pub fn invalidate_pos(&mut self, pos: (i32, i32, i32)) {
        self.listeners.invalidate_pos(pos);
    }
    /// Invalidate all push listeners in this level (level close and world reset, never park).
    #[inline]
    pub fn invalidate_all_listeners(&mut self) {
        self.listeners.invalidate_all();
    }
    /// Advances the generation at `pos` to a number not read before.
    pub fn invalidate(&mut self, pos: (i32, i32, i32)) {
        self.listeners.invalidate_pos(pos);
        let next = self.draw();
        self.chunks
            .entry(chunk_of(pos))
            .or_default()
            .insert(pos, next);
    }
    /// Drops the entries of chunk `(x, z)`, which leaves the level; when it had any, the floor
    /// moves on, so none of its positions reads an earlier number again.
    pub fn unload_chunk(&mut self, chunk: (i32, i32)) {
        self.listeners.unload_chunk(chunk);
        if self.chunks.remove(&chunk).is_some() {
            self.floor = self.draw();
        }
    }
    /// How many positions have an entry.
    pub fn len(&self) -> usize {
        self.chunks.values().map(HashMap::len).sum()
    }
    /// Whether no position has an entry.
    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }
    fn draw(&mut self) -> u64 {
        self.drawn = self
            .drawn
            .checked_add(1)
            .expect("capability generation space exhausted");
        self.drawn
    }
}

#[cfg(test)]
mod tests {
    use super::CapabilityGenerations;

    #[test]
    fn an_invalidation_changes_only_its_own_position() {
        let mut generations = CapabilityGenerations::default();
        let (pipe, machine) = ((3, 64, 3), (4, 64, 3));
        let (pipe_was, machine_was) = (generations.get(pipe), generations.get(machine));
        generations.invalidate(machine);
        assert_eq!(generations.get(pipe), pipe_was);
        assert_ne!(generations.get(machine), machine_was);
        let once = generations.get(machine);
        generations.invalidate(machine);
        assert_ne!(generations.get(machine), once);
        assert_ne!(generations.get(machine), machine_was);
        assert_eq!(generations.len(), 1);
    }

    #[test]
    fn a_position_never_reads_an_earlier_number_across_its_chunk_unloading() {
        let mut generations = CapabilityGenerations::default();
        let (invalidated, untouched) = ((17, 70, -5), (20, 70, -1));
        let mut read = vec![generations.get(invalidated), generations.get(untouched)];
        generations.invalidate(invalidated);
        read.push(generations.get(invalidated));
        generations.unload_chunk((1, -1));
        assert!(generations.is_empty());
        for pos in [invalidated, untouched] {
            assert!(!read.contains(&generations.get(pos)), "{pos:?} read again");
        }
    }

    #[test]
    fn a_chunk_without_entries_unloads_without_changing_any_read() {
        let mut generations = CapabilityGenerations::default();
        let (kept, elsewhere) = ((0, 64, 0), (100, 64, 100));
        generations.invalidate(kept);
        let (kept_was, elsewhere_was) = (generations.get(kept), generations.get(elsewhere));
        generations.unload_chunk((6, 6));
        assert_eq!(generations.get(kept), kept_was);
        assert_eq!(generations.get(elsewhere), elsewhere_was);
    }
}
