use super::{
    barrier::{BarrierActive, StoreBarrier},
    key::Occupant,
};
use crate::fast_hash::FxHashMap;

const LIVE_STAMP: u64 = u64::MAX;
const CANCELLED_STAMP: u64 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TickEntry<O> {
    occupant: O,
    removed_pass: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickWalk {
    cursor: usize,
    end: usize,
    pass: u64,
}

impl TickWalk {
    #[inline]
    pub const fn pass(&self) -> u64 {
        self.pass
    }

    #[inline]
    pub const fn remaining_slots(&self) -> usize {
        self.end.saturating_sub(self.cursor)
    }
}

#[derive(Clone, Debug)]
pub struct TickList<O: Occupant> {
    entries: Vec<TickEntry<O>>,
    live: FxHashMap<O, u32>,
    pass: u64,
}

impl<O: Occupant> Default for TickList<O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: Occupant> TickList<O> {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            live: FxHashMap::default(),
            pass: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.live.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.live.is_empty()
    }

    #[inline]
    pub fn stamped_len(&self) -> usize {
        self.entries.len().saturating_sub(self.live.len())
    }

    #[inline]
    pub const fn pass(&self) -> u64 {
        self.pass
    }

    #[inline]
    pub fn contains(&self, o: O) -> bool {
        self.live.contains_key(&o)
    }

    #[inline]
    pub fn index_of(&self, o: O) -> Option<u32> {
        self.live.get(&o).copied()
    }

    pub fn add(&mut self, o: O) -> bool {
        if self.live.contains_key(&o) {
            return false;
        }
        let idx = u32::try_from(self.entries.len()).expect("TickList entry index overflow");
        self.entries.push(TickEntry {
            occupant: o,
            removed_pass: LIVE_STAMP,
        });
        self.live.insert(o, idx);
        true
    }

    pub fn remove(&mut self, o: O) -> Option<u32> {
        let idx = self.live.remove(&o)?;
        self.entries[idx as usize].removed_pass = self.pass;
        Some(idx)
    }

    pub fn undo_add(&mut self, o: O) {
        if let Some(idx) = self.live.remove(&o) {
            self.entries[idx as usize].removed_pass = CANCELLED_STAMP;
        }
    }

    pub fn undo_remove(&mut self, o: O, idx: u32) {
        let pos = idx as usize;
        debug_assert!(pos < self.entries.len() && self.entries[pos].occupant == o);
        if pos < self.entries.len() && self.entries[pos].occupant == o {
            self.entries[pos].removed_pass = LIVE_STAMP;
            self.live.insert(o, idx);
        }
    }

    pub fn undo_tick(&mut self, o: O, was: Option<u32>) {
        match was {
            Some(idx) => self.undo_remove(o, idx),
            None => self.undo_add(o),
        }
    }

    pub fn begin_walk(&mut self, barrier: &StoreBarrier) -> TickWalk {
        barrier.acquire_walk();
        self.begin_walk_raw()
    }

    pub(super) fn begin_walk_raw(&mut self) -> TickWalk {
        self.pass = self
            .pass
            .checked_add(1)
            .expect("TickList walk pass overflow");
        TickWalk {
            cursor: 0,
            end: self.entries.len(),
            pass: self.pass,
        }
    }

    pub fn next_in_walk(&self, walk: &mut TickWalk) -> Option<O> {
        while walk.cursor < walk.end {
            let entry = self.entries[walk.cursor];
            walk.cursor += 1;
            if entry.removed_pass >= walk.pass {
                return Some(entry.occupant);
            }
        }
        None
    }

    pub fn end_walk(&self, _walk: TickWalk, barrier: &StoreBarrier) {
        barrier.release_walk();
    }

    pub fn for_each_snapshot(&mut self, barrier: &StoreBarrier, mut visit: impl FnMut(O)) {
        let _guard = barrier.hold_walk();
        let mut walk = self.begin_walk_raw();
        while let Some(o) = self.next_in_walk(&mut walk) {
            visit(o);
        }
    }

    pub fn iter_live(&self) -> impl Iterator<Item = O> + '_ {
        self.entries
            .iter()
            .filter(|e| e.removed_pass == LIVE_STAMP)
            .map(|e| e.occupant)
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        self.entries.len() != self.live.len()
    }

    pub fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        if !self.needs_compact() {
            return Ok(0);
        }
        let mut write = 0usize;
        for read in 0..self.entries.len() {
            let entry = self.entries[read];
            if entry.removed_pass == LIVE_STAMP {
                if write != read {
                    self.entries[write] = entry;
                }
                self.live.insert(entry.occupant, write as u32);
                write += 1;
            }
        }
        let dropped = self.entries.len() - write;
        self.entries.truncate(write);
        Ok(dropped)
    }
}
