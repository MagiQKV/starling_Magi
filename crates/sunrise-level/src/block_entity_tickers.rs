//! Vanilla `Level.blockEntityTickers` and `pendingBlockEntityTickers` list in insertion order.
use crate::fast_hash::FxHashMap;
use sunrise_core::position::BlockPos;

/// Monotonic identity for a registered block-entity ticker slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TickerId(pub u64);

/// One live ticker entry yielded during a block-entity tick pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickerEntry<T> {
    pub id: TickerId,
    pub pos: BlockPos,
    pub kind: T,
}

/// Cursor tracking one in-progress tick pass over [`BlockEntityTickers`].
#[derive(Debug)]
pub struct TickPass {
    read: usize,
    write: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Location {
    Active(usize),
    Pending(usize),
}

#[derive(Clone, Debug)]
struct Slot<T> {
    id: TickerId,
    pos: BlockPos,
    kind: Option<T>,
}

/// Per-level block-entity ticker list mirroring `Level.blockEntityTickers` and `pendingBlockEntityTickers`.
#[derive(Clone, Debug)]
pub struct BlockEntityTickers<T> {
    // ORDER: Level.blockEntityTickers
    active: Vec<Slot<T>>,
    // ORDER: Level.pendingBlockEntityTickers
    pending: Vec<Slot<T>>,
    // LOOKUP
    by_pos: FxHashMap<BlockPos, Location>,
    ticking: bool,
    next_id: u64,
}

impl<T> Default for BlockEntityTickers<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> BlockEntityTickers<T> {
    pub fn new() -> Self {
        Self {
            active: Vec::new(),
            pending: Vec::new(),
            by_pos: FxHashMap::default(),
            ticking: false,
            next_id: 1,
        }
    }

    pub fn len(&self) -> usize {
        self.by_pos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_pos.is_empty()
    }

    pub fn is_ticking(&self) -> bool {
        self.ticking
    }

    pub fn contains(&self, pos: BlockPos) -> bool {
        self.by_pos.contains_key(&pos)
    }

    pub fn get(&self, pos: BlockPos) -> Option<&T> {
        match *self.by_pos.get(&pos)? {
            Location::Active(idx) => self.active[idx].kind.as_ref(),
            Location::Pending(idx) => self.pending[idx].kind.as_ref(),
        }
    }

    pub fn get_mut(&mut self, pos: BlockPos) -> Option<&mut T> {
        match *self.by_pos.get(&pos)? {
            Location::Active(idx) => self.active[idx].kind.as_mut(),
            Location::Pending(idx) => self.pending[idx].kind.as_mut(),
        }
    }

    pub fn id_at(&self, pos: BlockPos) -> Option<TickerId> {
        match *self.by_pos.get(&pos)? {
            Location::Active(idx) => Some(self.active[idx].id),
            Location::Pending(idx) => Some(self.pending[idx].id),
        }
    }

    /// True if `pos` is still registered under `id` and has not been removed or replaced.
    pub fn is_live(&self, pos: BlockPos, id: TickerId) -> bool {
        match self.by_pos.get(&pos) {
            Some(&Location::Active(idx)) => {
                self.active[idx].id == id && self.active[idx].kind.is_some()
            }
            Some(&Location::Pending(idx)) => {
                self.pending[idx].id == id && self.pending[idx].kind.is_some()
            }
            None => false,
        }
    }

    /// Register `pos` with `kind`, or rebind in place if `pos` already has a live ticker slot.
    pub fn add(&mut self, pos: BlockPos, kind: T) -> TickerId {
        if let Some(&loc) = self.by_pos.get(&pos) {
            let slot = match loc {
                Location::Active(idx) => &mut self.active[idx],
                Location::Pending(idx) => &mut self.pending[idx],
            };
            slot.kind = Some(kind);
            return slot.id;
        }
        let id = TickerId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        let slot = Slot {
            id,
            pos,
            kind: Some(kind),
        };
        if self.ticking {
            let idx = self.pending.len();
            self.pending.push(slot);
            self.by_pos.insert(pos, Location::Pending(idx));
        } else {
            let idx = self.active.len();
            self.active.push(slot);
            self.by_pos.insert(pos, Location::Active(idx));
        }
        id
    }

    /// Mark the ticker at `pos` removed (`TickingBlockEntity.isRemoved`); swept during the next pass.
    pub fn remove(&mut self, pos: BlockPos) -> Option<T> {
        let loc = self.by_pos.remove(&pos)?;
        match loc {
            Location::Active(idx) => self.active[idx].kind.take(),
            Location::Pending(idx) => self.pending[idx].kind.take(),
        }
    }

    /// Remove the ticker at `pos` only if its slot identity still matches `id`.
    pub fn remove_if_id(&mut self, pos: BlockPos, id: TickerId) -> Option<T> {
        if self.is_live(pos, id) {
            self.remove(pos)
        } else {
            None
        }
    }

    /// Remove every ticker belonging to chunk `(chunk_x, chunk_z)`, preserving order of survivors.
    pub fn remove_chunk(&mut self, chunk_x: i32, chunk_z: i32) {
        self.retain(|pos, _| (pos.x >> 4) != chunk_x || (pos.z >> 4) != chunk_z);
    }

    /// Keep only tickers for which `keep(pos, kind)` returns true, preserving insertion order.
    pub fn retain(&mut self, mut keep: impl FnMut(BlockPos, &T) -> bool) {
        for slot in &mut self.active {
            if let Some(kind) = &slot.kind
                && !keep(slot.pos, kind)
            {
                slot.kind = None;
                self.by_pos.remove(&slot.pos);
            }
        }
        for slot in &mut self.pending {
            if let Some(kind) = &slot.kind
                && !keep(slot.pos, kind)
            {
                slot.kind = None;
                self.by_pos.remove(&slot.pos);
            }
        }
        if !self.ticking {
            self.compact_inactive();
        }
    }

    pub fn clear(&mut self) {
        self.by_pos.clear();
        if self.ticking {
            for slot in &mut self.active {
                slot.kind = None;
            }
            for slot in &mut self.pending {
                slot.kind = None;
            }
        } else {
            self.active.clear();
            self.pending.clear();
        }
    }

    /// Start one `Level.tickBlockEntities` pass, promoting `pending` into `active` in order.
    pub fn begin_tick(&mut self) -> TickPass {
        debug_assert!(
            !self.ticking,
            "BlockEntityTickers::begin_tick called while already ticking"
        );
        self.ticking = true;
        if !self.pending.is_empty() {
            let pending = std::mem::take(&mut self.pending);
            self.active.reserve(pending.len());
            for slot in pending {
                if slot.kind.is_some() {
                    let pos = slot.pos;
                    let idx = self.active.len();
                    self.active.push(slot);
                    self.by_pos.insert(pos, Location::Active(idx));
                }
            }
        }
        TickPass { read: 0, write: 0 }
    }

    /// Advance the active pass, compacting removed entries in place and returning the next live entry.
    pub fn next_in_pass(&mut self, pass: &mut TickPass) -> Option<TickerEntry<T>>
    where
        T: Clone,
    {
        debug_assert!(
            self.ticking,
            "BlockEntityTickers::next_in_pass called outside begin_tick/end_tick"
        );
        while pass.read < self.active.len() {
            if self.active[pass.read].kind.is_none() {
                pass.read += 1;
                continue;
            }
            if pass.write != pass.read {
                self.active.swap(pass.write, pass.read);
                let pos = self.active[pass.write].pos;
                self.by_pos.insert(pos, Location::Active(pass.write));
            }
            let slot = &self.active[pass.write];
            let entry = TickerEntry {
                id: slot.id,
                pos: slot.pos,
                kind: slot.kind.as_ref().expect("checked live").clone(),
            };
            pass.write += 1;
            pass.read += 1;
            return Some(entry);
        }
        self.active.truncate(pass.write);
        None
    }

    /// Finish the pass, compacting any unvisited tail if stopped early, and leave ticking mode.
    pub fn end_tick(&mut self, mut pass: TickPass) {
        debug_assert!(
            self.ticking,
            "BlockEntityTickers::end_tick called outside begin_tick/end_tick"
        );
        for read in pass.read..self.active.len() {
            if self.active[read].kind.is_some() {
                if pass.write != read {
                    self.active.swap(pass.write, read);
                    let pos = self.active[pass.write].pos;
                    self.by_pos.insert(pos, Location::Active(pass.write));
                }
                pass.write += 1;
            }
        }
        self.active.truncate(pass.write);
        self.ticking = false;
    }

    /// Run one full pass in insertion order for callers that do not mutate `self` during each tick.
    pub fn tick_each(&mut self, mut visit: impl FnMut(TickerEntry<T>))
    where
        T: Clone,
    {
        let mut pass = self.begin_tick();
        while let Some(entry) = self.next_in_pass(&mut pass) {
            visit(entry);
        }
        self.end_tick(pass);
    }

    /// Live tickers in active order followed by pending order.
    pub fn iter(&self) -> impl Iterator<Item = (BlockPos, &T)> {
        self.active
            .iter()
            .chain(self.pending.iter())
            .filter_map(|slot| slot.kind.as_ref().map(|kind| (slot.pos, kind)))
    }

    fn compact_inactive(&mut self) {
        let mut write = 0;
        for read in 0..self.active.len() {
            if self.active[read].kind.is_some() {
                if write != read {
                    self.active.swap(write, read);
                    let pos = self.active[write].pos;
                    self.by_pos.insert(pos, Location::Active(write));
                }
                write += 1;
            }
        }
        self.active.truncate(write);

        let mut pwrite = 0;
        for read in 0..self.pending.len() {
            if self.pending[read].kind.is_some() {
                if pwrite != read {
                    self.pending.swap(pwrite, read);
                    let pos = self.pending[pwrite].pos;
                    self.by_pos.insert(pos, Location::Pending(pwrite));
                }
                pwrite += 1;
            }
        }
        self.pending.truncate(pwrite);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    #[test]
    fn preserves_insertion_order_and_defers_pending_to_next_tick() {
        let mut tickers = BlockEntityTickers::new();
        tickers.add(p(3, 64, 0), "bell");
        tickers.add(p(1, 64, 0), "shulker");
        tickers.add(p(2, 64, 0), "conduit");

        let mut pass1 = Vec::new();
        let mut pass = tickers.begin_tick();
        while let Some(entry) = tickers.next_in_pass(&mut pass) {
            pass1.push((entry.pos, entry.kind));
            if entry.pos == p(1, 64, 0) {
                tickers.add(p(0, 64, 0), "sculk");
            }
        }
        tickers.end_tick(pass);
        assert_eq!(
            pass1,
            vec![
                (p(3, 64, 0), "bell"),
                (p(1, 64, 0), "shulker"),
                (p(2, 64, 0), "conduit"),
            ]
        );

        let mut pass2 = Vec::new();
        tickers.tick_each(|entry| pass2.push((entry.pos, entry.kind)));
        assert_eq!(
            pass2,
            vec![
                (p(3, 64, 0), "bell"),
                (p(1, 64, 0), "shulker"),
                (p(2, 64, 0), "conduit"),
                (p(0, 64, 0), "sculk"),
            ]
        );
    }

    #[test]
    fn removal_during_tick_skips_unvisited_and_self_readd_moves_to_end() {
        let mut tickers = BlockEntityTickers::new();
        let a_id = tickers.add(p(1, 0, 0), 1u32);
        tickers.add(p(2, 0, 0), 2u32);
        tickers.add(p(3, 0, 0), 3u32);

        let mut seen = Vec::new();
        let mut pass = tickers.begin_tick();
        while let Some(entry) = tickers.next_in_pass(&mut pass) {
            seen.push((entry.pos, entry.kind));
            if entry.pos == p(1, 0, 0) {
                assert_eq!(tickers.remove(p(2, 0, 0)), Some(2));
                assert_eq!(tickers.remove(p(1, 0, 0)), Some(1));
                assert!(!tickers.is_live(p(1, 0, 0), a_id));
                let a2_id = tickers.add(p(1, 0, 0), 10);
                assert_ne!(a2_id, a_id);
                assert!(tickers.is_live(p(1, 0, 0), a2_id));
            }
        }
        tickers.end_tick(pass);
        assert_eq!(seen, vec![(p(1, 0, 0), 1), (p(3, 0, 0), 3)]);

        let mut next = Vec::new();
        tickers.tick_each(|entry| next.push((entry.pos, entry.kind)));
        assert_eq!(next, vec![(p(3, 0, 0), 3), (p(1, 0, 0), 10)]);
    }

    #[test]
    fn rebind_keeps_slot_order_and_early_stop_compacts_cleanly() {
        let mut tickers = BlockEntityTickers::new();
        let id_a = tickers.add(p(0, 0, 0), "a");
        tickers.add(p(16, 0, 0), "b");
        tickers.add(p(32, 0, 0), "c");
        assert_eq!(tickers.add(p(0, 0, 0), "a2"), id_a);

        let mut pass = tickers.begin_tick();
        let first = tickers.next_in_pass(&mut pass).unwrap();
        assert_eq!((first.pos, first.kind), (p(0, 0, 0), "a2"));
        tickers.remove(p(16, 0, 0));
        tickers.end_tick(pass);

        let mut after = Vec::new();
        tickers.tick_each(|entry| after.push((entry.pos, entry.kind)));
        assert_eq!(after, vec![(p(0, 0, 0), "a2"), (p(32, 0, 0), "c")]);

        tickers.remove_chunk(2, 0);
        assert_eq!(tickers.len(), 1);
        assert_eq!(tickers.get(p(0, 0, 0)), Some(&"a2"));
        assert!(!tickers.contains(p(32, 0, 0)));
    }
}
