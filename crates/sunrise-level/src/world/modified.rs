//! `LevelChunk.markUnsaved` and `ChunkMap`'s insertion-ordered eager queue.
use crate::fast_hash::{FxHashMap, FxHashSet};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    ops::{Bound, Deref},
    time::{Duration, Instant},
};

type Key = (i32, i32);
const COOLDOWN: Duration = Duration::from_millis(10_000);

/// A chunk's place in `ModifiedChunks` before a tentative write marked it: what a transaction
/// keeps to put the mark back if it aborts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkMark {
    dirty: bool,
    queued: Option<u64>,
}

#[derive(Default)]
pub struct ModifiedChunks {
    dirty: FxHashSet<Key>, // LOOKUP
    // Ordered independently of the dirty set: an autosave leaves queue entries
    // in place until the eager loop visits them, including cooled-down ones.
    order: BTreeMap<u64, Key>, // ORDER: Sunrise autosave queue sequence, no vanilla field
    queued: FxHashMap<Key, u64>, // LOOKUP
    sequence: u64,
    next_save: FxHashMap<Key, Instant>, // LOOKUP
    // Queued `(sequence, key)` entries parked until their save cooldown expires
    // so eager passes don't rescan thousands of cooling chunks every tick.
    cooling: BinaryHeap<Reverse<(Instant, u64, Key)>>,
}
impl Deref for ModifiedChunks {
    type Target = FxHashSet<Key>;
    fn deref(&self) -> &Self::Target {
        &self.dirty
    }
}
impl IntoIterator for ModifiedChunks {
    type Item = Key;
    type IntoIter = std::collections::hash_set::IntoIter<Key>;
    fn into_iter(self) -> Self::IntoIter {
        self.dirty.into_iter()
    }
}
impl ModifiedChunks {
    pub fn insert(&mut self, key: Key) -> bool {
        let changed = self.dirty.insert(key);
        if changed && !self.queued.contains_key(&key) {
            self.sequence += 1;
            self.order.insert(self.sequence, key);
            self.queued.insert(key, self.sequence);
        }
        changed
    }
    pub fn extend(&mut self, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            self.insert(key);
        }
    }
    /// Where `key` stands now, dirty and queued or not, for `restore`.
    pub fn mark(&self, key: Key) -> ChunkMark {
        ChunkMark {
            dirty: self.dirty.contains(&key),
            queued: self.queued.get(&key).copied(),
        }
    }
    /// Puts back what `mark` kept of `key`: a chunk that was clean is clean again, and a queue
    /// entry made since goes. A chunk that was dirty stays as it is now, since only a save
    /// clears a mark, and a save then saw what it saved.
    pub fn restore(&mut self, key: Key, mark: ChunkMark) {
        if !mark.dirty {
            self.dirty.remove(&key);
        }
        if mark.queued.is_none()
            && let Some(sequence) = self.queued.remove(&key)
        {
            self.order.remove(&sequence);
        }
    }
    pub fn remove(&mut self, key: &Key) -> bool {
        self.dirty.remove(key)
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Key> + '_ {
        self.dirty.drain()
    }
    /// Like `drain`: queue entries of chunks no longer dirty go at the next eager pass.
    pub fn clear(&mut self) {
        self.dirty.clear();
    }
    /// `ChunkMap.scheduleUnload`: forget the cooldown, including clean chunks.
    pub fn unloaded(&mut self, key: &Key) {
        self.next_save.remove(key);
        if let Some(&sequence) = self.queued.get(key) {
            self.order.insert(sequence, *key);
        }
    }
    /// `ChunkMap.saveAllChunks(false)`: clear cooldowns, then save all dirty
    /// full chunks without a limit, starting a fresh cooldown for each write.
    pub fn autosaved(&mut self, keys: &[Key], now: Instant) {
        self.next_save.clear();
        self.next_save
            .extend(keys.iter().map(|&key| (key, now + COOLDOWN)));
        while let Some(Reverse((_, sequence, key))) = self.cooling.pop() {
            if self.queued.get(&key) == Some(&sequence) {
                self.order.insert(sequence, key);
            }
        }
    }
    /// `ChunkMap.saveChunksEagerly` / `saveChunkIfNeeded`. `available` checks
    /// both haveTime and activeChunkWrites before each candidate. `loaded` returns
    /// `None` for an absent chunk, `Some(true)` for a lit chunk eligible to save.
    /// Consume the mark before `save` captures the chunk; any new edit queues it again.
    pub fn save_eagerly(
        &mut self,
        now: Instant,
        mut available: impl FnMut() -> bool,
        mut loaded: impl FnMut(Key) -> Option<bool>,
        mut save: impl FnMut(Key, &mut Self) -> bool,
    ) {
        while let Some(&Reverse((at, sequence, key))) = self.cooling.peek() {
            if now < at {
                break;
            }
            self.cooling.pop();
            if self.queued.get(&key) == Some(&sequence) {
                self.order.insert(sequence, key);
            }
        }
        let mut saved = 0;
        let mut after = Bound::Unbounded;
        let last = self.sequence;
        let mut stale = Vec::new();
        let mut parked = Vec::new();
        while saved < 20 {
            let mut ready = None;
            for (&sequence, &key) in self.order.range((after, Bound::Included(last))) {
                if !available() {
                    break;
                }
                match loaded(key) {
                    None => stale.push((sequence, key)),
                    _ if !self.dirty.contains(&key) => stale.push((sequence, key)),
                    Some(true) => match self.next_save.get(&key) {
                        Some(&at) if now < at => parked.push((at, sequence, key)),
                        _ => {
                            ready = Some((sequence, key));
                            break;
                        }
                    },
                    Some(false) => {
                        if let Some(&at) = self.next_save.get(&key)
                            && now < at
                        {
                            parked.push((at, sequence, key));
                        }
                    }
                }
            }
            for (sequence, key) in stale.drain(..) {
                self.order.remove(&sequence);
                self.queued.remove(&key);
            }
            for (at, sequence, key) in parked.drain(..) {
                self.order.remove(&sequence);
                self.cooling.push(Reverse((at, sequence, key)));
            }
            let Some((sequence, key)) = ready else { break };
            after = Bound::Excluded(sequence);
            self.order.remove(&sequence);
            self.queued.remove(&key);
            self.dirty.remove(&key);
            if save(key, self) {
                self.next_save.insert(key, now + COOLDOWN);
                saved += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restored_mark_takes_back_the_dirty_flag_and_queue_entry_a_write_made() {
        let mut modified = ModifiedChunks::default();
        modified.insert((1, 1));
        let clean = modified.mark((0, 0));
        let dirty = modified.mark((1, 1));
        modified.insert((0, 0));
        modified.insert((1, 1));
        modified.restore((0, 0), clean);
        modified.restore((1, 1), dirty);
        assert!(!modified.contains(&(0, 0)));
        assert!(modified.contains(&(1, 1)));
        assert_eq!(modified.mark((0, 0)), clean);
        assert_eq!(modified.mark((1, 1)), dirty);
        let mut saved = Vec::new();
        modified.save_eagerly(
            Instant::now(),
            || true,
            |_| Some(true),
            |key, _| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 1)]);
    }

    #[test]
    fn an_edit_during_an_eager_save_stays_dirty() {
        let mut modified = ModifiedChunks::default();
        let key = (3, 4);
        let now = Instant::now();
        modified.insert(key);
        modified.save_eagerly(
            now,
            || true,
            |_| Some(true),
            |saving, marks| {
                assert_eq!(saving, key);
                assert!(
                    marks.insert(key),
                    "the old mark was consumed before capture"
                );
                true
            },
        );
        assert!(modified.contains(&key));
        let mut resaved = Vec::new();
        modified.save_eagerly(
            now + COOLDOWN,
            || true,
            |_| Some(true),
            |saving, _| {
                resaved.push(saving);
                true
            },
        );
        assert_eq!(resaved, [key]);
        assert!(!modified.contains(&key));
    }

    #[test]
    fn cooling_chunks_are_skipped_until_cooldown_expires_and_preserve_order() {
        let mut modified = ModifiedChunks::default();
        let t0 = Instant::now();
        // Save two chunks at staggered times so (0, 0) cools later than (1, 0),
        // then re-dirty (0, 0) before (1, 0) so (0, 0) has the lower sequence.
        modified.insert((0, 0));
        modified.save_eagerly(
            t0 + Duration::from_secs(2),
            || true,
            |_| Some(true),
            |_, _| true,
        );
        modified.insert((1, 0));
        modified.save_eagerly(t0, || true, |_| Some(true), |_, _| true);

        modified.insert((0, 0));
        modified.insert((1, 0));

        // First pass parks both chunks on cooldown.
        let mut checks = 0usize;
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0 + Duration::from_secs(3),
            || {
                checks += 1;
                true
            },
            |_| Some(true),
            |k, _| {
                saved.push(k);
                true
            },
        );
        assert!(saved.is_empty());
        assert_eq!(checks, 2);

        // Subsequent passes while still on cooldown touch zero chunks.
        checks = 0;
        modified.save_eagerly(
            t0 + Duration::from_secs(4),
            || {
                checks += 1;
                true
            },
            |_| Some(true),
            |k, _| {
                saved.push(k);
                true
            },
        );
        assert!(saved.is_empty());
        assert_eq!(checks, 0);

        // Once both cooldowns expire, they wake and save in original sequence order.
        modified.save_eagerly(
            t0 + COOLDOWN + Duration::from_secs(2),
            || true,
            |_| Some(true),
            |k, _| {
                saved.push(k);
                true
            },
        );
        assert_eq!(saved, [(0, 0), (1, 0)]);
    }

    #[test]
    fn unload_and_autosave_wake_parked_cooldown_entries() {
        let mut modified = ModifiedChunks::default();
        let t0 = Instant::now();
        modified.insert((5, 5));
        modified.insert((6, 6));
        modified.save_eagerly(t0, || true, |_| Some(true), |_, _| true);
        modified.insert((5, 5));
        modified.insert((6, 6));
        // Park both.
        modified.save_eagerly(
            t0 + Duration::from_secs(1),
            || true,
            |_| Some(true),
            |_, _| true,
        );

        // Unloading forgets (5, 5)'s cooldown so reloading it saves immediately.
        modified.unloaded(&(5, 5));
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0 + Duration::from_secs(2),
            || true,
            |_| Some(true),
            |k, _| {
                saved.push(k);
                true
            },
        );
        assert_eq!(saved, [(5, 5)]);

        // Autosaving other chunks clears (6, 6)'s cooldown and wakes it.
        modified.autosaved(&[(9, 9)], t0 + Duration::from_secs(3));
        saved.clear();
        modified.save_eagerly(
            t0 + Duration::from_secs(3),
            || true,
            |_| Some(true),
            |k, _| {
                saved.push(k);
                true
            },
        );
        assert_eq!(saved, [(6, 6)]);
    }
}
