use std::cmp::Ordering;
use std::fmt;
use std::sync::atomic::{self, AtomicU64};

use crate::lan::player_record::PlayerBody;
use crate::turn_changes::RevisionStamp;

use super::{
    barrier::{BarrierActive, StoreBarrier},
    key::{EntityKey, Occupant},
    occupant::{ClientOccupant, ServerOccupant},
    riding::RideAddress,
};

const NOT_DENSE: u32 = u32::MAX;

pub trait OccupantKey: Occupant + RideAddress {
    fn entity_key(self) -> Option<EntityKey>;
    fn from_entity_key(key: EntityKey) -> Self;
    fn as_server_occupant(self) -> Option<ServerOccupant>;
    fn player_body(self) -> Option<PlayerBody>;
}

impl OccupantKey for EntityKey {
    #[inline]
    fn entity_key(self) -> Option<EntityKey> {
        Some(self)
    }

    #[inline]
    fn from_entity_key(key: EntityKey) -> Self {
        key
    }

    #[inline]
    fn as_server_occupant(self) -> Option<ServerOccupant> {
        None
    }

    #[inline]
    fn player_body(self) -> Option<PlayerBody> {
        None
    }
}

impl OccupantKey for ClientOccupant {
    #[inline]
    fn entity_key(self) -> Option<EntityKey> {
        Some(self.key())
    }

    #[inline]
    fn from_entity_key(key: EntityKey) -> Self {
        Self(key)
    }

    #[inline]
    fn as_server_occupant(self) -> Option<ServerOccupant> {
        None
    }

    #[inline]
    fn player_body(self) -> Option<PlayerBody> {
        None
    }
}

impl OccupantKey for ServerOccupant {
    #[inline]
    fn entity_key(self) -> Option<EntityKey> {
        ServerOccupant::entity_key(self)
    }

    #[inline]
    fn from_entity_key(key: EntityKey) -> Self {
        Self::Entity(key)
    }

    #[inline]
    fn as_server_occupant(self) -> Option<ServerOccupant> {
        Some(self)
    }

    #[inline]
    fn player_body(self) -> Option<PlayerBody> {
        ServerOccupant::player(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SparseState {
    Vacant,
    Occupied(u32),
    PendingFree,
}

#[derive(Clone, Copy, Debug)]
struct SparseSlot {
    r#gen: u32,
    state: SparseState,
}

#[derive(Clone, Debug)]
pub struct Column<T> {
    sparse: Vec<SparseSlot>,
    values: Vec<T>,
    dense_keys: Vec<EntityKey>,
    free_list: Vec<u32>,
    pending_free: Vec<u32>,
    len: usize,
}

impl<T> Default for Column<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Column<T> {
    pub const fn new() -> Self {
        Self {
            sparse: Vec::new(),
            values: Vec::new(),
            dense_keys: Vec::new(),
            free_list: Vec::new(),
            pending_free: Vec::new(),
            len: 0,
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            sparse: Vec::with_capacity(capacity),
            values: Vec::with_capacity(capacity),
            dense_keys: Vec::with_capacity(capacity),
            free_list: Vec::new(),
            pending_free: Vec::new(),
            len: 0,
        }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn slot_count(&self) -> usize {
        self.sparse.len()
    }

    #[inline]
    pub fn pending_free_len(&self) -> usize {
        self.pending_free.len()
    }

    #[inline]
    pub fn values(&self) -> &[T] {
        &self.values
    }

    #[inline]
    pub fn values_mut(&mut self) -> &mut [T] {
        &mut self.values
    }

    pub fn alloc(&mut self, value: T) -> EntityKey {
        let dense_idx = u32::try_from(self.values.len()).expect("Column dense index overflow");
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &mut self.sparse[slot_idx as usize];
            debug_assert_eq!(slot.state, SparseState::Vacant);
            let key = EntityKey::from_parts(slot_idx, slot.r#gen);
            slot.state = SparseState::Occupied(dense_idx);
            self.values.push(value);
            self.dense_keys.push(key);
            self.len += 1;
            return key;
        }
        let slot_idx = u32::try_from(self.sparse.len()).expect("Column slot index overflow");
        let r#gen = 1;
        let key = EntityKey::from_parts(slot_idx, r#gen);
        self.sparse.push(SparseSlot {
            r#gen,
            state: SparseState::Occupied(dense_idx),
        });
        self.values.push(value);
        self.dense_keys.push(key);
        self.len += 1;
        key
    }

    #[inline]
    fn dense_index(&self, key: EntityKey) -> Option<usize> {
        let slot = self.sparse.get(key.slot() as usize)?;
        if slot.r#gen != key.r#gen() {
            return None;
        }
        match slot.state {
            SparseState::Occupied(dense_idx) => Some(dense_idx as usize),
            SparseState::Vacant | SparseState::PendingFree => None,
        }
    }

    #[inline]
    pub fn contains(&self, key: EntityKey) -> bool {
        self.dense_index(key).is_some()
    }

    #[inline]
    pub fn get(&self, key: EntityKey) -> Option<&T> {
        let dense_idx = self.dense_index(key)?;
        self.values.get(dense_idx)
    }

    #[inline]
    pub fn get_mut(&mut self, key: EntityKey) -> Option<&mut T> {
        let dense_idx = self.dense_index(key)?;
        self.values.get_mut(dense_idx)
    }

    pub fn get_pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(&mut T, &mut T)> {
        if a.slot() == b.slot() {
            return None;
        }
        let da = self.dense_index(a)?;
        let db = self.dense_index(b)?;
        match da.cmp(&db) {
            Ordering::Less => {
                let (left, right) = self.values.split_at_mut(db);
                Some((&mut left[da], &mut right[0]))
            }
            Ordering::Greater => {
                let (left, right) = self.values.split_at_mut(da);
                Some((&mut right[0], &mut left[db]))
            }
            Ordering::Equal => None,
        }
    }

    pub fn remove(&mut self, key: EntityKey, barrier: &StoreBarrier) -> Option<T> {
        let idx = key.slot() as usize;
        let slot = self.sparse.get(idx)?;
        if slot.r#gen != key.r#gen() {
            return None;
        }
        let SparseState::Occupied(dense_idx) = slot.state else {
            return None;
        };
        let pos = dense_idx as usize;
        let removed = self.values.swap_remove(pos);
        self.dense_keys.swap_remove(pos);
        if pos < self.dense_keys.len() {
            let moved_key = self.dense_keys[pos];
            self.sparse[moved_key.slot() as usize].state = SparseState::Occupied(dense_idx);
        }
        let can_compact = barrier.can_compact();
        let slot = &mut self.sparse[idx];
        slot.state = if can_compact {
            SparseState::Vacant
        } else {
            SparseState::PendingFree
        };
        self.len -= 1;
        if can_compact {
            if let Some(next_gen) = slot.r#gen.checked_add(1) {
                slot.r#gen = next_gen;
                self.free_list.push(key.slot());
            }
        } else {
            self.pending_free.push(key.slot());
        }
        Some(removed)
    }

    pub fn restore(&mut self, key: EntityKey, value: T) -> bool {
        let Some(slot) = self.sparse.get_mut(key.slot() as usize) else {
            return false;
        };
        if slot.r#gen != key.r#gen() || slot.state != SparseState::PendingFree {
            return false;
        }
        let dense_idx = u32::try_from(self.values.len()).expect("Column dense index overflow");
        slot.state = SparseState::Occupied(dense_idx);
        self.values.push(value);
        self.dense_keys.push(key);
        self.len += 1;
        true
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        !self.pending_free.is_empty()
    }

    pub fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        if !self.needs_compact() {
            return Ok(0);
        }
        let mut reclaimed = 0;
        for slot_idx in self.pending_free.drain(..) {
            let slot = &mut self.sparse[slot_idx as usize];
            if slot.state == SparseState::PendingFree {
                slot.state = SparseState::Vacant;
                if let Some(next_gen) = slot.r#gen.checked_add(1) {
                    slot.r#gen = next_gen;
                    self.free_list.push(slot_idx);
                }
                reclaimed += 1;
            }
        }
        Ok(reclaimed)
    }

    pub fn slot_gen(&self, slot: u32) -> Option<u32> {
        self.sparse.get(slot as usize).map(|s| s.r#gen)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (EntityKey, &T)> {
        self.dense_keys.iter().copied().zip(self.values.iter())
    }

    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (EntityKey, &mut T)> {
        self.dense_keys.iter().copied().zip(self.values.iter_mut())
    }

    pub fn keys(&self) -> impl ExactSizeIterator<Item = EntityKey> + '_ {
        self.dense_keys.iter().copied()
    }
}

/// A derivation kept in step with a `SlotColumn`: it hears every write before any `&mut T` is handed out, except a visit, which it hears once over.
pub trait ColumnObserver<T>: Send + Sync + std::fmt::Debug {
    fn on_insert(&mut self, dense_idx: usize, key: EntityKey, value: &T);
    fn on_replace(&mut self, dense_idx: usize, key: EntityKey, old: &T, new: &T);
    fn on_swap_remove(
        &mut self,
        removed_dense: usize,
        removed_key: EntityKey,
        removed_value: &T,
        moved_tail: Option<(usize, EntityKey, &T)>,
    );
    fn on_grant_mut(&mut self, dense_idx: usize, key: EntityKey);
    fn on_grant_all_mut(&mut self, len: usize);
    fn on_clear(&mut self);
    /// Every `&mut T` handed out earlier has ended: granted rows hold their final values.
    fn on_settle(&mut self, _values: &[T]) {}
    /// A `visit_dense_slots_mut` over the slots this observer named has ended, by return or by unwind.
    fn on_visit_end(&mut self, values: &[T]);
    fn clone_box(&self) -> Box<dyn ColumnObserver<T>>;
    fn as_any(&self) -> &dyn std::any::Any;
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

const DIRTY_KEY_CAP: usize = 4096;

/// A column's revisions and dirty keys; revisions open a new epoch instead of wrapping.
#[derive(Clone, Debug, Default)]
pub struct ColumnChanges {
    epoch: u64,
    order_rev: u64,
    structural_rev: u64,
    write_rev: u64,
    overflow_count: u64,
    recording: bool,
    dirty_all: bool,
    dirty_keys: Vec<EntityKey>,
}

impl ColumnChanges {
    pub const fn new() -> Self {
        Self {
            epoch: 0,
            order_rev: 0,
            structural_rev: 0,
            write_rev: 0,
            overflow_count: 0,
            recording: false,
            dirty_all: false,
            dirty_keys: Vec::new(),
        }
    }

    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    pub const fn order_rev(&self) -> u64 {
        self.order_rev
    }

    pub const fn structural_rev(&self) -> u64 {
        self.structural_rev
    }

    /// Steps once with every write an attached observer hears, so an observer counting those hooks stays level with it.
    pub const fn write_rev(&self) -> RevisionStamp {
        RevisionStamp::new(self.epoch, self.write_rev)
    }

    pub const fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    pub const fn is_recording(&self) -> bool {
        self.recording
    }

    /// Switching recording either way leaves the dirty keys incomplete, so it marks everything dirty.
    pub fn set_recording(&mut self, enabled: bool) {
        if self.recording != enabled {
            self.recording = enabled;
            self.mark_all();
        }
    }

    pub const fn dirty_all(&self) -> bool {
        self.dirty_all
    }

    pub fn dirty_keys(&self) -> &[EntityKey] {
        &self.dirty_keys
    }

    pub fn clear_dirty(&mut self) {
        self.dirty_keys.clear();
        self.dirty_all = false;
    }

    /// Opens a new epoch and moves every revision forward, so no stamp from before compares equal.
    pub fn note_discontinuity(&mut self) {
        self.open_epoch();
        self.advance(true, true);
    }

    fn advance(&mut self, order: bool, structural: bool) {
        let order_rev = if order {
            self.order_rev.checked_add(1)
        } else {
            Some(self.order_rev)
        };
        let structural_rev = if structural {
            self.structural_rev.checked_add(1)
        } else {
            Some(self.structural_rev)
        };
        match (order_rev, structural_rev, self.write_rev.checked_add(1)) {
            (Some(order_rev), Some(structural_rev), Some(write_rev)) => {
                self.order_rev = order_rev;
                self.structural_rev = structural_rev;
                self.write_rev = write_rev;
            }
            _ => {
                self.open_epoch();
                self.order_rev = 0;
                self.structural_rev = 0;
                self.write_rev = 0;
            }
        }
    }

    fn open_epoch(&mut self) {
        self.epoch = self
            .epoch
            .checked_add(1)
            .expect("column revision epoch exhausted");
        self.overflow_count = self.overflow_count.saturating_add(1);
        self.mark_all();
    }

    fn note_key(&mut self, key: EntityKey) {
        if !self.recording || self.dirty_all || self.dirty_keys.last() == Some(&key) {
            return;
        }
        if self.dirty_keys.len() >= DIRTY_KEY_CAP {
            self.mark_all();
            return;
        }
        self.dirty_keys.push(key);
    }

    fn mark_all(&mut self) {
        self.dirty_all = true;
        self.dirty_keys.clear();
    }
}

static NEXT_COLUMN_ID: AtomicU64 = AtomicU64::new(1);

fn next_column_id() -> u64 {
    NEXT_COLUMN_ID
        .try_update(atomic::Ordering::Relaxed, atomic::Ordering::Relaxed, |id| {
            id.checked_add(1)
        })
        .expect("column ids exhausted")
}

/// Ends a mutable visit for its observer on every exit once armed, an unwinding visitor included.
struct VisitEnd<'a, T> {
    observer: &'a mut (dyn ColumnObserver<T> + 'static),
    values: &'a mut [T],
    armed: bool,
}

impl<T> Drop for VisitEnd<'_, T> {
    fn drop(&mut self) {
        if self.armed {
            self.observer.on_visit_end(self.values);
        }
    }
}

pub struct SlotColumn<T> {
    id: u64,
    sparse_dense: Vec<u32>,
    sparse_gen: Vec<u32>,
    values: Vec<T>,
    dense_keys: Vec<EntityKey>,
    len: usize,
    changes: ColumnChanges,
    observer: Option<Box<dyn ColumnObserver<T>>>,
}

impl<T: Clone> Clone for SlotColumn<T> {
    fn clone(&self) -> Self {
        Self {
            id: next_column_id(),
            sparse_dense: self.sparse_dense.clone(),
            sparse_gen: self.sparse_gen.clone(),
            values: self.values.clone(),
            dense_keys: self.dense_keys.clone(),
            len: self.len,
            changes: self.changes.clone(),
            observer: self.observer.as_ref().map(|observer| observer.clone_box()),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for SlotColumn<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SlotColumn")
            .field("id", &self.id)
            .field("sparse_dense", &self.sparse_dense)
            .field("sparse_gen", &self.sparse_gen)
            .field("values", &self.values)
            .field("dense_keys", &self.dense_keys)
            .field("len", &self.len)
            .field("changes", &self.changes)
            .field("observer", &self.observer)
            .finish()
    }
}

pub struct ColumnRest<'a, T> {
    sparse_dense: &'a [u32],
    sparse_gen: &'a [u32],
    dense_keys: &'a [EntityKey],
    segments: [(usize, &'a [T]); 3],
}

impl<'a, T> ColumnRest<'a, T> {
    pub fn get(&self, key: EntityKey) -> Option<&'a T> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let dense = *self.sparse_dense.get(idx)?;
        if dense == NOT_DENSE {
            return None;
        }
        let dense = dense as usize;
        self.segments
            .iter()
            .find(|(start, values)| (*start..*start + values.len()).contains(&dense))
            .map(|&(start, values)| &values[dense - start])
    }

    pub fn contains(&self, key: EntityKey) -> bool {
        self.get(key).is_some()
    }

    pub fn iter(&self) -> impl Iterator<Item = (EntityKey, &'a T)> + use<'a, T> {
        let keys = self.dense_keys;
        self.segments.into_iter().flat_map(move |(start, values)| {
            keys[start..start + values.len()]
                .iter()
                .copied()
                .zip(values.iter())
        })
    }

    pub fn len(&self) -> usize {
        self.segments.iter().map(|(_, values)| values.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T> Default for SlotColumn<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> SlotColumn<T> {
    pub fn new() -> Self {
        Self {
            id: next_column_id(),
            sparse_dense: Vec::new(),
            sparse_gen: Vec::new(),
            values: Vec::new(),
            dense_keys: Vec::new(),
            len: 0,
            changes: ColumnChanges::new(),
            observer: None,
        }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            id: next_column_id(),
            sparse_dense: Vec::with_capacity(capacity),
            sparse_gen: Vec::with_capacity(capacity),
            values: Vec::with_capacity(capacity),
            dense_keys: Vec::with_capacity(capacity),
            len: 0,
            changes: ColumnChanges::new(),
            observer: None,
        }
    }

    /// Unique per column in the process, a clone included.
    #[inline]
    pub const fn column_id(&self) -> u64 {
        self.id
    }

    /// Moves whenever dense order may have changed: a remove, a clear or a discontinuity.
    #[inline]
    pub const fn order_epoch(&self) -> RevisionStamp {
        RevisionStamp::new(self.changes.epoch(), self.changes.order_rev())
    }

    /// Lets the observer read the rows granted earlier, whose borrows have all ended.
    #[inline]
    pub fn settle_observer(&mut self) {
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.on_settle(&self.values);
        }
    }

    #[inline]
    pub const fn changes(&self) -> &ColumnChanges {
        &self.changes
    }

    #[inline]
    pub fn changes_mut(&mut self) -> &mut ColumnChanges {
        &mut self.changes
    }

    /// Installs `observer` and replays the current contents to it as a clear followed by one insert per row.
    pub fn attach_observer(&mut self, mut observer: Box<dyn ColumnObserver<T>>) {
        observer.on_clear();
        for (dense_idx, (&key, value)) in self.dense_keys.iter().zip(&self.values).enumerate() {
            observer.on_insert(dense_idx, key, value);
        }
        self.observer = Some(observer);
    }

    #[inline]
    pub fn has_observer(&self) -> bool {
        self.observer.is_some()
    }

    pub fn observer_ref<O: 'static>(&self) -> Option<&O> {
        self.observer.as_deref()?.as_any().downcast_ref::<O>()
    }

    pub fn observer_mut<O: 'static>(&mut self) -> Option<&mut O> {
        self.observer
            .as_deref_mut()?
            .as_any_mut()
            .downcast_mut::<O>()
    }

    #[inline]
    pub fn dense_keys(&self) -> &[EntityKey] {
        &self.dense_keys
    }

    #[inline]
    pub fn dense_values(&self) -> &[T] {
        &self.values
    }

    #[inline]
    pub fn key_at_dense(&self, dense_idx: usize) -> Option<EntityKey> {
        self.dense_keys.get(dense_idx).copied()
    }

    #[inline]
    pub fn value_at_dense(&self, dense_idx: usize) -> Option<&T> {
        self.values.get(dense_idx)
    }

    pub fn value_at_dense_mut(&mut self, dense_idx: usize) -> Option<&mut T> {
        if dense_idx >= self.values.len() {
            return None;
        }
        self.settle_observer();
        self.grant(dense_idx);
        self.values.get_mut(dense_idx)
    }

    /// Hands out the rows the observer of type `O` names by dense index, then tells it the visit ended; `false` when no such observer named any.
    pub fn visit_dense_slots_mut<O: 'static>(
        &mut self,
        slots_of: impl FnOnce(&mut O) -> Option<&[u32]>,
        mut visit: impl FnMut(EntityKey, &mut T),
    ) -> bool {
        let Some(observer) = self.observer.as_deref_mut() else {
            return false;
        };
        observer.on_settle(&self.values);
        let mut end = VisitEnd {
            observer,
            values: &mut self.values,
            armed: false,
        };
        let Some(slots) = end
            .observer
            .as_any_mut()
            .downcast_mut::<O>()
            .and_then(slots_of)
        else {
            return false;
        };
        self.changes.advance(false, false);
        end.armed = true;
        for &slot in slots {
            let dense_idx = slot as usize;
            let key = self.dense_keys[dense_idx];
            self.changes.note_key(key);
            visit(key, &mut end.values[dense_idx]);
        }
        true
    }

    fn grant(&mut self, dense_idx: usize) {
        let key = self.dense_keys[dense_idx];
        self.changes.advance(false, false);
        self.changes.note_key(key);
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.on_grant_mut(dense_idx, key);
        }
    }

    pub fn clear(&mut self) {
        self.settle_observer();
        self.sparse_dense.clear();
        self.sparse_gen.clear();
        self.values.clear();
        self.dense_keys.clear();
        self.len = 0;
        self.changes.advance(true, true);
        self.changes.mark_all();
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.on_clear();
        }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn slot_capacity(&self) -> usize {
        self.sparse_dense.len()
    }

    #[inline]
    fn dense_index(&self, key: EntityKey) -> Option<usize> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let &dense = self.sparse_dense.get(idx)?;
        (dense != NOT_DENSE).then_some(dense as usize)
    }

    pub fn insert(&mut self, key: EntityKey, value: T) -> Option<T> {
        self.settle_observer();
        let idx = key.slot() as usize;
        if idx >= self.sparse_dense.len() {
            self.sparse_dense.resize(idx + 1, NOT_DENSE);
            self.sparse_gen.resize(idx + 1, 0);
        }
        let existing_dense = self.sparse_dense[idx];
        if existing_dense != NOT_DENSE {
            let pos = existing_dense as usize;
            let prev_same_gen = self.sparse_gen[idx] == key.r#gen();
            let prev_key = self.dense_keys[pos];
            self.sparse_gen[idx] = key.r#gen();
            self.dense_keys[pos] = key;
            let prev = std::mem::replace(&mut self.values[pos], value);
            self.changes.advance(false, true);
            self.changes.note_key(prev_key);
            self.changes.note_key(key);
            if let Some(observer) = self.observer.as_deref_mut() {
                observer.on_replace(pos, key, &prev, &self.values[pos]);
            }
            if prev_same_gen { Some(prev) } else { None }
        } else {
            let dense_idx =
                u32::try_from(self.values.len()).expect("SlotColumn dense index overflow");
            self.sparse_dense[idx] = dense_idx;
            self.sparse_gen[idx] = key.r#gen();
            self.values.push(value);
            self.dense_keys.push(key);
            self.len += 1;
            let pos = dense_idx as usize;
            self.changes.advance(false, true);
            self.changes.note_key(key);
            if let Some(observer) = self.observer.as_deref_mut() {
                observer.on_insert(pos, key, &self.values[pos]);
            }
            None
        }
    }

    #[inline]
    pub fn contains(&self, key: EntityKey) -> bool {
        self.dense_index(key).is_some()
    }

    #[inline]
    pub fn get(&self, key: EntityKey) -> Option<&T> {
        let pos = self.dense_index(key)?;
        self.values.get(pos)
    }

    #[inline]
    pub fn get_mut(&mut self, key: EntityKey) -> Option<&mut T> {
        let pos = self.dense_index(key)?;
        self.settle_observer();
        self.grant(pos);
        self.values.get_mut(pos)
    }

    #[inline]
    pub fn get_by_slot(&self, slot: u32) -> Option<&T> {
        let &dense = self.sparse_dense.get(slot as usize)?;
        (dense != NOT_DENSE)
            .then(|| self.values.get(dense as usize))
            .flatten()
    }

    #[inline]
    pub fn get_by_slot_mut(&mut self, slot: u32) -> Option<&mut T> {
        let &dense = self.sparse_dense.get(slot as usize)?;
        if dense == NOT_DENSE || dense as usize >= self.values.len() {
            return None;
        }
        let pos = dense as usize;
        self.settle_observer();
        self.grant(pos);
        self.values.get_mut(pos)
    }

    pub fn get_pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(&mut T, &mut T)> {
        if a.slot() == b.slot() {
            return None;
        }
        let da = self.dense_index(a)?;
        let db = self.dense_index(b)?;
        if da == db {
            return None;
        }
        self.settle_observer();
        self.grant(da);
        self.grant(db);
        if da < db {
            let (left, right) = self.values.split_at_mut(db);
            Some((&mut left[da], &mut right[0]))
        } else {
            let (left, right) = self.values.split_at_mut(da);
            Some((&mut right[0], &mut left[db]))
        }
    }

    pub fn split_out(
        &mut self,
        a: EntityKey,
        b: Option<EntityKey>,
    ) -> Option<(&mut T, Option<&mut T>, ColumnRest<'_, T>)> {
        if b == Some(a) {
            return None;
        }
        let da = self.dense_index(a)?;
        let db = match b {
            Some(key) => Some(self.dense_index(key)?),
            None => None,
        };
        self.settle_observer();
        self.grant(da);
        if let Some(db) = db {
            self.grant(db);
        }
        let len = self.values.len();
        let (hole_a, hole_b, segments) = match db {
            None => {
                let (left, rest) = self.values.split_at_mut(da);
                let (hole, right) = rest.split_first_mut()?;
                let (left, right): (&[T], &[T]) = (&*left, &*right);
                (hole, None, [(0, left), (da + 1, right), (len, &[][..])])
            }
            Some(db) => {
                let (lo, hi) = (da.min(db), da.max(db));
                let (left, rest) = self.values.split_at_mut(lo);
                let (hole_lo, rest) = rest.split_first_mut()?;
                let (mid, rest) = rest.split_at_mut(hi - lo - 1);
                let (hole_hi, right) = rest.split_first_mut()?;
                let (left, mid, right): (&[T], &[T], &[T]) = (&*left, &*mid, &*right);
                let segments = [(0, left), (lo + 1, mid), (hi + 1, right)];
                if da < db {
                    (hole_lo, Some(hole_hi), segments)
                } else {
                    (hole_hi, Some(hole_lo), segments)
                }
            }
        };
        let rest = ColumnRest {
            sparse_dense: &self.sparse_dense,
            sparse_gen: &self.sparse_gen,
            dense_keys: &self.dense_keys,
            segments,
        };
        Some((hole_a, hole_b, rest))
    }

    pub fn remove(&mut self, key: EntityKey) -> Option<T> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let dense = *self.sparse_dense.get(idx)?;
        if dense == NOT_DENSE {
            return None;
        }
        let pos = dense as usize;
        self.settle_observer();
        let old_tail = self.values.len() - 1;
        let removed = self.values.swap_remove(pos);
        self.dense_keys.swap_remove(pos);
        let moved_key = (pos < self.dense_keys.len()).then(|| self.dense_keys[pos]);
        if let Some(moved_key) = moved_key {
            self.sparse_dense[moved_key.slot() as usize] = dense;
        }
        self.sparse_dense[idx] = NOT_DENSE;
        self.len -= 1;
        self.changes.advance(true, true);
        self.changes.note_key(key);
        if let Some(moved_key) = moved_key {
            self.changes.note_key(moved_key);
        }
        if let Some(observer) = self.observer.as_deref_mut() {
            let moved_tail = moved_key.map(|moved_key| (old_tail, moved_key, &self.values[pos]));
            observer.on_swap_remove(pos, key, &removed, moved_tail);
        }
        Some(removed)
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        self.sparse_dense.last() == Some(&NOT_DENSE)
    }

    pub fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        if !self.needs_compact() {
            return Ok(0);
        }
        let before = self.sparse_dense.len();
        while self.sparse_dense.last() == Some(&NOT_DENSE) {
            self.sparse_dense.pop();
            self.sparse_gen.pop();
        }
        Ok(before - self.sparse_dense.len())
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (EntityKey, &T)> {
        self.dense_keys.iter().copied().zip(self.values.iter())
    }

    /// Counts as a grant of every row up front, so a caller that stops early still leaves the column all dirty.
    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (EntityKey, &mut T)> {
        self.settle_observer();
        self.changes.advance(false, false);
        self.changes.mark_all();
        if let Some(observer) = self.observer.as_deref_mut() {
            observer.on_grant_all_mut(self.values.len());
        }
        self.dense_keys.iter().copied().zip(self.values.iter_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(slot: u32) -> EntityKey {
        EntityKey::from_parts(slot, 1)
    }

    fn column(count: u32) -> SlotColumn<u32> {
        let mut col = SlotColumn::new();
        for slot in 0..count {
            col.insert(key(slot), slot * 10);
        }
        col
    }

    fn rest_items(rest: &ColumnRest<'_, u32>) -> Vec<(EntityKey, u32)> {
        rest.iter().map(|(k, v)| (k, *v)).collect()
    }

    #[test]
    fn split_out_one_hole_skips_it_and_keeps_order() {
        let mut col = column(5);
        let before: Vec<_> = col.iter().map(|(k, v)| (k, *v)).collect();
        {
            let (hole, none, rest) = col.split_out(key(2), None).unwrap();
            assert!(none.is_none());
            *hole += 1;
            assert_eq!(rest.len(), 4);
            assert!(!rest.is_empty());
            assert!(!rest.contains(key(2)));
            assert_eq!(rest.get(key(2)), None);
            assert_eq!(rest.get(key(3)), Some(&30));
            assert_eq!(
                rest_items(&rest),
                vec![(key(0), 0), (key(1), 10), (key(3), 30), (key(4), 40)]
            );
        }
        let after: Vec<_> = col.iter().map(|(k, v)| (k, *v)).collect();
        let mut expected = before;
        expected[2].1 = 21;
        assert_eq!(after, expected);
    }

    #[test]
    fn split_out_two_holes_in_either_order() {
        for (a, b) in [(1, 3), (3, 1), (0, 4), (4, 0), (0, 1), (3, 4)] {
            let mut col = column(5);
            {
                let (ha, hb, rest) = col.split_out(key(a), Some(key(b))).unwrap();
                let hb = hb.unwrap();
                assert_eq!(*ha, a * 10);
                assert_eq!(*hb, b * 10);
                *ha += 1;
                *hb += 2;
                assert_eq!(rest.len(), 3);
                assert!(!rest.contains(key(a)));
                assert!(!rest.contains(key(b)));
                let expected: Vec<_> = (0..5)
                    .filter(|slot| *slot != a && *slot != b)
                    .map(|slot| (key(slot), slot * 10))
                    .collect();
                assert_eq!(rest_items(&rest), expected);
                for (k, v) in &expected {
                    assert_eq!(rest.get(*k), Some(v));
                    assert!(rest.contains(*k));
                }
            }
            assert_eq!(col.get(key(a)), Some(&(a * 10 + 1)));
            assert_eq!(col.get(key(b)), Some(&(b * 10 + 2)));
            let order: Vec<_> = col.iter().map(|(k, _)| k).collect();
            assert_eq!(order, (0..5).map(key).collect::<Vec<_>>());
        }
    }

    #[test]
    fn split_out_rest_is_empty_when_everything_is_a_hole() {
        let mut col = column(2);
        let (_, _, rest) = col.split_out(key(0), Some(key(1))).unwrap();
        assert!(rest.is_empty());
        assert_eq!(rest.iter().count(), 0);
    }

    #[test]
    fn split_out_refuses_same_or_missing_keys() {
        let mut col = column(3);
        assert!(col.split_out(key(1), Some(key(1))).is_none());
        assert!(col.split_out(key(9), None).is_none());
        assert!(col.split_out(key(9), Some(key(1))).is_none());
        assert!(col.split_out(key(1), Some(key(9))).is_none());
        assert!(col.split_out(EntityKey::from_parts(1, 2), None).is_none());
        col.remove(key(1));
        assert!(col.split_out(key(1), None).is_none());
        assert!(col.split_out(key(0), Some(key(1))).is_none());
    }

    #[test]
    fn rest_get_ignores_stale_and_absent_keys() {
        let mut col = column(3);
        let (_, _, rest) = col.split_out(key(0), None).unwrap();
        assert_eq!(rest.get(key(7)), None);
        assert_eq!(rest.get(EntityKey::from_parts(1, 2)), None);
        assert!(!rest.contains(key(7)));
    }

    #[test]
    fn order_epoch_bumps_only_on_successful_remove() {
        let mut col = column(4);
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 0));
        col.insert(key(4), 40);
        col.insert(key(2), 99);
        col.split_out(key(0), Some(key(1))).unwrap();
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 0));
        assert!(col.remove(key(9)).is_none());
        assert!(col.remove(EntityKey::from_parts(1, 2)).is_none());
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 0));
        assert_eq!(col.remove(key(1)), Some(10));
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 1));
        let tail = col.iter().last().unwrap().0;
        assert!(col.remove(tail).is_some());
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 2));
        assert!(col.remove(tail).is_none());
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 2));
        let _ = col.compact(&StoreBarrier::default());
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 2));
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Heard {
        Insert(usize, EntityKey, u32),
        Replace(usize, EntityKey, u32, u32),
        SwapRemove(usize, EntityKey, u32, Option<(usize, EntityKey, u32)>),
        Grant(usize, EntityKey),
        GrantAll(usize),
        Clear,
        VisitEnd,
    }

    #[derive(Clone, Debug, Default)]
    struct Recorder {
        log: Vec<Heard>,
        hot: Vec<u32>,
    }

    impl ColumnObserver<u32> for Recorder {
        fn on_insert(&mut self, dense_idx: usize, key: EntityKey, value: &u32) {
            self.log.push(Heard::Insert(dense_idx, key, *value));
        }

        fn on_replace(&mut self, dense_idx: usize, key: EntityKey, old: &u32, new: &u32) {
            self.log.push(Heard::Replace(dense_idx, key, *old, *new));
        }

        fn on_swap_remove(
            &mut self,
            removed_dense: usize,
            removed_key: EntityKey,
            removed_value: &u32,
            moved_tail: Option<(usize, EntityKey, &u32)>,
        ) {
            let moved_tail = moved_tail.map(|(from, key, value)| (from, key, *value));
            self.log.push(Heard::SwapRemove(
                removed_dense,
                removed_key,
                *removed_value,
                moved_tail,
            ));
        }

        fn on_grant_mut(&mut self, dense_idx: usize, key: EntityKey) {
            self.log.push(Heard::Grant(dense_idx, key));
        }

        fn on_grant_all_mut(&mut self, len: usize) {
            self.log.push(Heard::GrantAll(len));
        }

        fn on_clear(&mut self) {
            self.log.push(Heard::Clear);
        }

        fn on_visit_end(&mut self, _values: &[u32]) {
            self.log.push(Heard::VisitEnd);
        }

        fn clone_box(&self) -> Box<dyn ColumnObserver<u32>> {
            Box::new(self.clone())
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    fn observed(count: u32) -> SlotColumn<u32> {
        let mut col = column(count);
        col.attach_observer(Box::new(Recorder::default()));
        col.observer_mut::<Recorder>().unwrap().log.clear();
        col
    }

    fn take_log(col: &mut SlotColumn<u32>) -> Vec<Heard> {
        std::mem::take(&mut col.observer_mut::<Recorder>().unwrap().log)
    }

    #[test]
    fn attaching_replays_current_rows() {
        let mut col = column(2);
        col.attach_observer(Box::new(Recorder::default()));
        assert!(col.has_observer());
        assert_eq!(
            take_log(&mut col),
            vec![
                Heard::Clear,
                Heard::Insert(0, key(0), 0),
                Heard::Insert(1, key(1), 10)
            ]
        );
    }

    #[test]
    fn observer_hears_inserts_and_replacements() {
        let mut col = observed(0);
        let before = col.changes().structural_rev();
        col.insert(key(0), 0);
        col.insert(key(1), 10);
        assert_eq!(col.insert(key(1), 11), Some(10));
        assert_eq!(col.insert(EntityKey::from_parts(0, 2), 5), None);
        assert_eq!(
            take_log(&mut col),
            vec![
                Heard::Insert(0, key(0), 0),
                Heard::Insert(1, key(1), 10),
                Heard::Replace(1, key(1), 10, 11),
                Heard::Replace(0, EntityKey::from_parts(0, 2), 0, 5),
            ]
        );
        assert_eq!(col.changes().structural_rev(), before + 4);
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 0));
    }

    #[test]
    fn observer_hears_swap_removes_with_and_without_a_moved_tail() {
        let mut col = observed(3);
        assert_eq!(col.remove(key(0)), Some(0));
        assert_eq!(col.remove(key(1)), Some(10));
        assert!(col.remove(key(1)).is_none());
        assert_eq!(
            take_log(&mut col),
            vec![
                Heard::SwapRemove(0, key(0), 0, Some((2, key(2), 20))),
                Heard::SwapRemove(1, key(1), 10, None),
            ]
        );
        assert_eq!(col.dense_keys(), &[key(2)]);
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 2));
    }

    #[test]
    fn every_mutable_borrow_is_announced_first() {
        let mut col = observed(3);
        let writes = col.changes().write_rev();
        *col.get_mut(key(1)).unwrap() += 1;
        *col.get_by_slot_mut(2).unwrap() += 1;
        let _ = col.get_pair_mut(key(0), key(2)).unwrap();
        let _ = col.split_out(key(2), Some(key(0))).unwrap();
        let _ = col.split_out(key(1), None).unwrap();
        *col.value_at_dense_mut(0).unwrap() += 1;
        assert!(col.get_mut(key(9)).is_none());
        assert!(col.get_pair_mut(key(0), key(9)).is_none());
        assert!(col.value_at_dense_mut(3).is_none());
        assert_eq!(
            take_log(&mut col),
            vec![
                Heard::Grant(1, key(1)),
                Heard::Grant(2, key(2)),
                Heard::Grant(0, key(0)),
                Heard::Grant(2, key(2)),
                Heard::Grant(2, key(2)),
                Heard::Grant(0, key(0)),
                Heard::Grant(1, key(1)),
                Heard::Grant(0, key(0)),
            ]
        );
        assert_eq!(
            col.changes().write_rev(),
            RevisionStamp::new(writes.epoch, writes.rev + 8)
        );
        assert_eq!(col.dense_values(), &[1, 11, 21]);
    }

    #[test]
    fn iter_mut_marks_everything_dirty_even_when_stopped_early() {
        let mut col = observed(3);
        col.changes_mut().set_recording(true);
        col.changes_mut().clear_dirty();
        let first = col.iter_mut().next().map(|(k, _)| k);
        assert_eq!(first, Some(key(0)));
        assert!(col.changes().dirty_all());
        assert_eq!(take_log(&mut col), vec![Heard::GrantAll(3)]);
    }

    #[test]
    fn clear_empties_the_column_and_tells_the_observer() {
        let mut col = observed(3);
        col.clear();
        assert!(col.is_empty());
        assert_eq!(col.get(key(0)), None);
        assert_eq!(col.order_epoch(), RevisionStamp::new(0, 1));
        assert!(col.changes().dirty_all());
        assert_eq!(take_log(&mut col), vec![Heard::Clear]);
        col.insert(key(0), 7);
        assert_eq!(col.get(key(0)), Some(&7));
    }

    #[test]
    fn dirty_keys_are_kept_only_while_recording_and_promote_past_the_cap() {
        let mut col = column(3);
        *col.get_mut(key(1)).unwrap() += 1;
        assert!(col.changes().dirty_keys().is_empty());
        assert_eq!(col.changes().dirty_keys.capacity(), 0);
        col.changes_mut().set_recording(true);
        col.changes_mut().clear_dirty();
        *col.get_mut(key(1)).unwrap() += 1;
        *col.get_mut(key(1)).unwrap() += 1;
        *col.get_mut(key(2)).unwrap() += 1;
        assert_eq!(col.changes().dirty_keys(), &[key(1), key(2)]);
        assert!(!col.changes().dirty_all());
        col.changes_mut().clear_dirty();
        for slot in 0..=DIRTY_KEY_CAP as u32 {
            col.insert(key(slot + 3), slot);
        }
        assert!(col.changes().dirty_all());
        assert!(col.changes().dirty_keys().is_empty());
    }

    #[test]
    fn a_discontinuity_opens_an_epoch_and_moves_the_order_epoch() {
        let mut col = column(2);
        let order = col.order_epoch();
        col.changes_mut().note_discontinuity();
        assert_eq!(col.changes().epoch(), 1);
        assert_eq!(col.changes().overflow_count(), 1);
        assert!(col.order_epoch() > order);
        assert!(col.changes().dirty_all());
    }

    #[test]
    fn a_revision_at_max_opens_an_epoch_instead_of_wrapping() {
        let mut col = column(2);
        col.changes_mut().write_rev = u64::MAX;
        let _ = col.get_mut(key(0)).unwrap();
        assert_eq!(col.changes().epoch(), 1);
        assert_eq!(col.changes().write_rev(), RevisionStamp::new(1, 0));
        assert_eq!(col.changes().overflow_count(), 1);
        assert!(col.changes().dirty_all());
    }

    #[test]
    fn moving_and_cloning_keep_the_observer_and_revisions() {
        let mut col = observed(2);
        col.remove(key(0));
        let revisions = (col.changes().order_rev(), col.changes().write_rev());
        let moved = Box::new(col);
        assert_eq!(
            moved.observer_ref::<Recorder>().unwrap().log,
            vec![Heard::SwapRemove(0, key(0), 0, Some((1, key(1), 10)))]
        );
        assert_eq!(
            (moved.changes().order_rev(), moved.changes().write_rev()),
            revisions
        );
        let mut copy = (*moved).clone();
        assert_eq!(
            copy.observer_ref::<Recorder>().unwrap().log,
            moved.observer_ref::<Recorder>().unwrap().log
        );
        let _ = copy.get_mut(key(1));
        assert_eq!(copy.observer_ref::<Recorder>().unwrap().log.len(), 2);
        assert_eq!(moved.observer_ref::<Recorder>().unwrap().log.len(), 1);
        assert!(moved.observer_ref::<String>().is_none());
    }

    #[test]
    fn visit_dense_slots_mut_hands_out_the_rows_the_observer_names() {
        let mut col = observed(4);
        col.changes_mut().set_recording(true);
        col.changes_mut().clear_dirty();
        col.observer_mut::<Recorder>().unwrap().hot = vec![3, 1];
        let mut seen = Vec::new();
        let matched = col.visit_dense_slots_mut::<Recorder>(
            |recorder| Some(recorder.hot.as_slice()),
            |k, value| {
                seen.push(k);
                *value += 1;
            },
        );
        assert!(matched);
        assert_eq!(seen, vec![key(3), key(1)]);
        assert_eq!(col.dense_values(), &[0, 11, 20, 31]);
        assert_eq!(col.changes().dirty_keys(), &[key(3), key(1)]);
        assert_eq!(take_log(&mut col), vec![Heard::VisitEnd]);
        assert!(!col.visit_dense_slots_mut::<String>(|_| None, |_, _| unreachable!()));
        assert!(!col.visit_dense_slots_mut::<Recorder>(|_| None, |_, _| unreachable!()));
        assert_eq!(col.key_at_dense(3), Some(key(3)));
        assert_eq!(col.value_at_dense(3), Some(&31));
    }

    #[test]
    fn a_visit_ends_for_the_observer_even_when_the_visitor_panics() {
        let mut col = observed(3);
        col.observer_mut::<Recorder>().unwrap().hot = vec![2, 0];
        let writes = col.changes().write_rev();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            col.visit_dense_slots_mut::<Recorder>(
                |recorder| Some(recorder.hot.as_slice()),
                |k, value| {
                    *value += 1;
                    if k == key(0) {
                        panic!("visitor failed");
                    }
                },
            )
        }));
        assert!(outcome.is_err());
        assert_eq!(take_log(&mut col), vec![Heard::VisitEnd]);
        assert_eq!(col.dense_values(), &[1, 10, 21]);
        assert_eq!(
            col.changes().write_rev(),
            RevisionStamp::new(writes.epoch, writes.rev + 1)
        );
        col.observer_mut::<Recorder>().unwrap().hot.clear();
        assert!(col.visit_dense_slots_mut::<Recorder>(
            |recorder| Some(recorder.hot.as_slice()),
            |_, _| unreachable!(),
        ));
        assert_eq!(take_log(&mut col), vec![Heard::VisitEnd]);
        assert_eq!(
            col.changes().write_rev(),
            RevisionStamp::new(writes.epoch, writes.rev + 2)
        );
    }

    #[test]
    fn a_selector_panic_leaves_write_rev_and_observer_untouched() {
        let mut col = observed(3);
        let writes = col.changes().write_rev();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            col.visit_dense_slots_mut::<Recorder>(
                |_| panic!("selector failed"),
                |_, _| unreachable!(),
            )
        }));
        assert!(outcome.is_err());
        assert!(take_log(&mut col).is_empty());
        assert_eq!(col.changes().write_rev(), writes);
    }

    #[test]
    fn the_order_stamp_carries_the_epoch_across_a_rollover() {
        let mut col = column(3);
        col.changes_mut().order_rev = u64::MAX - 1;
        col.remove(key(0));
        let before = (col.order_epoch(), col.len());
        assert_eq!(before.0, RevisionStamp::new(0, u64::MAX));
        assert_eq!(col.dense_keys(), &[key(2), key(1)]);
        col.remove(key(2));
        col.insert(key(5), 50);
        assert_eq!(col.len(), before.1);
        assert_eq!(col.dense_keys(), &[key(1), key(5)]);
        assert_eq!(col.changes().order_rev(), 0);
        assert_eq!(col.order_epoch(), RevisionStamp::new(1, 0));
        assert_ne!((col.order_epoch(), col.len()), before);
        col.changes_mut().order_rev = before.0.rev;
        assert_ne!(col.order_epoch(), before.0);
    }

    #[test]
    fn every_column_and_every_clone_has_its_own_id() {
        let first = column(1);
        let second = column(1);
        let copy = first.clone();
        assert_ne!(first.column_id(), second.column_id());
        assert_ne!(first.column_id(), copy.column_id());
        assert_ne!(second.column_id(), copy.column_id());
    }
}
