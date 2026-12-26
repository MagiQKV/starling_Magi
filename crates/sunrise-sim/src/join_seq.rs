//! PURPOSE: the join sequence: when each entity joined the level, kept in one
//! counter that rises with every join, whatever the kind.
//! WHY: ids do not say it (primed TNT, falling blocks, projectiles, tridents and
//! rockets take theirs late, in kind-list order), and vanilla ticks entities in
//! the order they were added, so a walk in that order needs a number that does
//! (#6509, tick order slice).
//! REFS: vanilla `EntityLookup` / `EntitySectionStorage` insertion order,
//! `PersistentEntitySectionManager.addEntity`; issue #6509; PR #7808.
//! LOGS: none. READS-BY: `game/entities/entity.rs` (the join-order walk, the save order).
//! ENDS-WHEN: kinds share one stored entity list, which is its own order.

use self::residency::PendingIdChange;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    ops::{Deref, Index, IndexMut, RangeBounds},
    slice::SliceIndex,
};

#[path = "join_seq/residency.rs"]
pub mod residency;
#[path = "join_seq/visibility.rs"]
pub mod visibility;
#[path = "join_seq/write_observer.rs"]
mod write_observer;
pub use write_observer::WriteObserver;

static NEXT: AtomicU64 = AtomicU64::new(1);
static NEXT_LIST: AtomicU64 = AtomicU64::new(1);

#[cfg(any(test, feature = "test-support"))]
std::thread_local! {
    static TEST_JOIN_ALLOCATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Identifies a list and its write generation. Equal stamps mean the same list
/// with no intervening mutable access. Clones receive a fresh identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListStamp {
    list: u64,
    writes: u64,
}

impl ListStamp {
    /// Count intervening writes when both stamps refer to the same list and are in order.
    pub fn writes_since(self, earlier: Self) -> Option<u64> {
        if self.list != earlier.list {
            return None;
        }
        self.writes.checked_sub(earlier.writes)
    }

    fn new() -> Self {
        Self {
            list: NEXT_LIST.fetch_add(1, Ordering::Relaxed),
            writes: 0,
        }
    }
}

/// A write grant or retain operation recorded for a join list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListWrite<'a> {
    Indexed(&'a [usize]),
    Unclassified,
    AllKeptRetain,
}

impl ListWrite<'_> {
    pub const fn count(self) -> u64 {
        match self {
            Self::AllKeptRetain => 2,
            Self::Indexed(_) | Self::Unclassified => 1,
        }
    }
}

/// When an entity joined: a number above every earlier join's. Zero means it
/// has not joined a list yet. One counter for the process, so entities of
/// different levels compare too; only the order of the numbers means anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JoinSeq(u64);

impl JoinSeq {
    /// Not joined yet.
    pub const UNJOINED: Self = Self(0);
    /// Assign the next number when an entity joins, with one relaxed add.
    pub fn next() -> Self {
        #[cfg(any(test, feature = "test-support"))]
        TEST_JOIN_ALLOCATIONS.set(TEST_JOIN_ALLOCATIONS.get() + 1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
    /// Count allocations on this thread without interference from parallel tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn thread_allocations() -> u64 {
        TEST_JOIN_ALLOCATIONS.get()
    }

    /// The latest sequence assigned anywhere in this process.
    pub fn latest() -> Self {
        Self(NEXT.load(Ordering::Relaxed) - 1)
    }

    /// Above every number a join can get.
    pub const MAX: Self = Self(u64::MAX);
    /// The number the next join will get or a later one: every entity that has
    /// joined so far is below it.
    pub fn upcoming() -> Self {
        Self(NEXT.load(Ordering::Relaxed))
    }
    pub fn is_joined(self) -> bool {
        self.0 != 0
    }
    pub fn get(self) -> u64 {
        self.0
    }
}

/// A kind that stores when it joined.
pub trait Joined {
    fn join_seq(&self) -> JoinSeq;
    fn set_join_seq(&mut self, seq: JoinSeq);
    /// Entity id when this joined value carries staged mod part registrations waiting for
    /// the owning server `Game`, so `JoinList` can drain them without scanning every element.
    fn pending_mod_part_id(&self) -> Option<u32> {
        None
    }
}

/// The existing pass-specific order of survivors and nested spawns.
#[derive(Clone, Copy, Debug)]
pub enum RestoreOrder {
    /// Keep ticked survivors before entities created during the pass.
    SurvivorsFirst,
    /// Keep nested spawns before the ticked survivors.
    SpawnsFirst,
}

/// Bound [`visibility::Lease`] or process-wide [`visibility::PassLease`] across an extraction.
#[derive(Debug)]
pub struct ExtractionLease {
    _lease: Result<visibility::Lease, visibility::PassLease>,
}

/// Implements [`Joined`] for a struct with a `join: JoinSeq` field.
#[macro_export]
macro_rules! impl_joined {
    ($($ty:ty),* $(,)?) => {$(
        impl $crate::join_seq::Joined for $ty {
            fn join_seq(&self) -> $crate::join_seq::JoinSeq {
                self.join
            }
            fn set_join_seq(&mut self, seq: $crate::join_seq::JoinSeq) {
                self.join = seq;
            }
        }
    )*};
}

#[macro_export]
macro_rules! impl_joined_core {
    ($($ty:ty),* $(,)?) => {$(
        impl $crate::join_seq::Joined for $ty {
            fn join_seq(&self) -> $crate::join_seq::JoinSeq {
                self.core.join
            }
            fn set_join_seq(&mut self, seq: $crate::join_seq::JoinSeq) {
                self.core.join = seq;
            }
        }
    )*};
}

/// One kind's entity list, with explicit structural operations and immutable slice access.
/// `DIRECT = false` closes mutable element access: state edits are scoped and
/// whole-value replacement must carry the attachment slot through `store_back`.
///
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32, false>::default();
/// list[0] = 1;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32, false>::default();
/// let _ = list.get_mut(0);
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32, false>::default();
/// let _ = list.iter_mut();
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32, false>::default();
/// let _ = list.get_disjoint_mut([0, 1]);
/// ```
/// An entity put in without a join number gets the next one; a numbered entity
/// keeps its number when taken out and put back. Mutable element access is for
/// entity state; identity changes and whole-entity replacement remain audited
/// at their owning game boundaries.
///
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32>::default();
/// let _: &mut Vec<u32> = &mut list;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32>::default();
/// let _: &mut [u32] = &mut list;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32>::default();
/// list.iter_mut().as_mut_slice().reverse();
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let mut list = JoinList::<u32>::default();
/// (&mut list).into_iter().as_mut_slice().reverse();
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let _: JoinList<u32> = vec![1].into();
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::JoinList;
/// let list = JoinList::<u32>::default();
/// let _: Vec<u32> = list.into();
/// ```
/// Mutable access (`get_mut`, `IndexMut`, and edit callbacks) is state-only.
/// Whole-value replacement silently changes membership without journal events.
/// Bound owners must prohibit replacement or explicitly retire/install identities;
/// Game bindings must audit and test every such call site before enabling emission.
const SLOT_WRITE_LOG_LEN: usize = 32;
const SLOT_WRITE_LOG_MASK: usize = SLOT_WRITE_LOG_LEN - 1;

/// Fixed-size inline ring recording the most recent single-slot indexed writes
/// to a [`JoinList`], so per-slot caches can refresh in O(delta) instead of
/// rescanning the entire list after ordinary element edits.
#[derive(Clone, Copy, Debug)]
struct SlotWriteLog {
    writes: [u64; SLOT_WRITE_LOG_LEN],
    slots: [u32; SLOT_WRITE_LOG_LEN],
}

impl Default for SlotWriteLog {
    fn default() -> Self {
        Self {
            writes: [0; SLOT_WRITE_LOG_LEN],
            slots: [u32::MAX; SLOT_WRITE_LOG_LEN],
        }
    }
}

impl SlotWriteLog {
    #[inline(always)]
    fn record_slot(&mut self, write: u64, slot: usize) {
        let i = (write as usize) & SLOT_WRITE_LOG_MASK;
        self.writes[i] = write;
        self.slots[i] = u32::try_from(slot)
            .ok()
            .filter(|&s| s != u32::MAX)
            .unwrap_or(u32::MAX);
    }

    #[inline(always)]
    fn record_unclassified(&mut self, write: u64) {
        let i = (write as usize) & SLOT_WRITE_LOG_MASK;
        self.writes[i] = write;
        self.slots[i] = u32::MAX;
    }
}

#[derive(Debug)]
pub struct JoinList<T, const DIRECT: bool = true>(
    Vec<T>,
    Option<residency::Binding<T>>,
    ListStamp,
    Option<visibility::Binding>,
    Option<visibility::PassLease>,
    Vec<(u32, JoinSeq)>,
    SlotWriteLog,
);
impl<T: Clone, const DIRECT: bool> Clone for JoinList<T, DIRECT> {
    fn clone(&self) -> Self {
        Self(
            self.0.clone(),
            None,
            ListStamp::new(),
            None,
            None,
            self.5.clone(),
            SlotWriteLog::default(),
        )
    }
}
impl<T, const DIRECT: bool> Drop for JoinList<T, DIRECT> {
    fn drop(&mut self) {
        self.clear();
    }
}

/// A singleton resident owner with explicit membership operations.
/// State borrows remain audited: callers must not replace the whole entity or
/// change its identity through [`Self::as_mut`]. No mutable `Option` escapes.
///
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentSlot;
/// let mut owner = ResidentSlot::<u32>::default();
/// owner = Some(1);
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentSlot;
/// let mut owner = ResidentSlot::<u32>::default();
/// let _: &mut Option<u32> = &mut owner;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentSlot;
/// let mut owner = ResidentSlot::<u32>::default();
/// owner.take();
/// ```
pub struct ResidentSlot<T>(
    Option<T>,
    Option<residency::Binding<T>>,
    Option<visibility::Visibility>,
);

impl<T> Default for ResidentSlot<T> {
    fn default() -> Self {
        Self(None, None, None)
    }
}
impl<T> Drop for ResidentSlot<T> {
    fn drop(&mut self) {
        self.discard();
    }
}
impl<T> ResidentSlot<T> {
    /// Bind the shared save signal; bare extraction requires a caller-held lease.
    pub fn bind_visibility(&mut self, sink: &visibility::Visibility) {
        self.2 = Some(sink.clone());
    }
    pub fn visibility_lease(&self) -> Option<visibility::Lease> {
        self.2.as_ref().map(|s| s.enter())
    }
    /// Bind the singleton to its owning dimension and journal.
    pub fn bind_residency(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
    ) {
        self.bind_residency_specialized(
            journal,
            owner,
            identity,
            residency::Source::Ordinary,
            None,
            None,
        );
    }
    /// Bind a real specialized singleton or its fixed semantic children. The
    /// projection is part of every parent structural operation, not a second pass.
    pub fn bind_residency_specialized(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
        source: residency::Source,
        children: Option<(residency::Kind, u8, fn(&T, u8) -> Option<[i32; 4]>)>,
        known_uuid: Option<fn(&T) -> Option<[i32; 4]>>,
    ) {
        let mut binding = journal.bind(owner, identity);
        binding.source(source);
        binding.known_uuid(known_uuid);
        if let Some((kind, count, uuid)) = children {
            binding.children(kind, count, uuid);
        }
        if self
            .1
            .as_ref()
            .is_some_and(|current| current.same(&binding))
        {
            return;
        }
        self.emit_current(PendingIdChange::Remove);
        self.1 = Some(binding);
        self.emit_current(PendingIdChange::Install);
    }
    fn emit_current(&self, change: PendingIdChange) {
        if let (Some(binding), Some(entity)) = (&self.1, &self.0) {
            binding.transition_entity(entity, change);
        }
    }
    /// Canonical metadata travelling with this actual filled slot. This is not
    /// a source lookup and carries no element position or reference to a Game.
    pub fn resident_location(&self) -> Option<residency::table::Location> {
        self.1.as_ref()?.location(self.0.as_ref()?)
    }
    /// Validate a filled slot's actual binding, even while its runtime ID is pending.
    pub fn membership_address(&self) -> Option<residency::table::MembershipAddress> {
        Some(self.1.as_ref()?.membership_address(self.0.as_ref()?))
    }
    /// The whole real slot is moving into a caller-held actor frame. Its
    /// payload and binding travel together; only this identity is unavailable.
    pub fn begin_loan(&self) {
        self.emit_current(PendingIdChange::Extract);
    }
    pub fn finish_loan(&self) {
        self.emit_current(PendingIdChange::PutBack);
    }
    /// Begin loaning out `self`'s current owner and swap in an already-loaned slot.
    pub fn swap_in_loan(&mut self, incoming: &mut Self) {
        self.begin_loan();
        std::mem::swap(self, incoming);
    }
    /// Report the existing allocator's delayed zero-to-live id assignment.
    pub fn id_assigned(&self) {
        if let Some(binding) = &self.1 {
            binding.all(self.0.as_slice(), residency::Change::Spawned);
        }
    }
    /// Finish a consumed extraction after its terminal work has completed.
    pub fn retire_extracted(&self, id: u32, join: JoinSeq) {
        if let Some(binding) = &self.1 {
            binding.retire_identity(id, join);
        }
    }
    /// Physically discard the owner, if present.
    pub fn discard(&mut self) {
        self.emit_current(PendingIdChange::Remove);
        self.0 = None;
    }
}

impl<T: Joined> ResidentSlot<T> {
    /// Find the singleton owner by its stable join number.
    pub fn locate(&self, join: JoinSeq) -> Option<usize> {
        self.0
            .as_ref()
            .filter(|entity| entity.join_seq() == join)
            .map(|_| 0)
    }
    /// Install only into an empty owner, returning a refused entity unchanged.
    pub fn install(&mut self, entity: T) -> Result<(), T> {
        if self.0.is_some() {
            return Err(entity);
        }
        self.replace(entity);
        Ok(())
    }
    /// Explicitly retire any previous owner and install its replacement.
    pub fn replace(&mut self, mut entity: T) {
        JoinList::<T>::number(&mut entity);
        self.discard();
        self.0 = Some(entity);
        self.emit_current(PendingIdChange::Install);
    }
    /// Temporarily move the owner out without retiring its membership.
    pub fn extract(&mut self) -> Option<T> {
        self.emit_current(PendingIdChange::Extract);
        self.0.take()
    }
    /// Return an extracted owner, replacing any intervening singleton as before.
    pub fn put_back(&mut self, entity: T) {
        self.discard();
        self.0 = Some(entity);
        self.emit_current(PendingIdChange::PutBack);
    }
    /// Borrow entity state; identity and whole-value replacement stay audited.
    pub fn as_mut(&mut self) -> Option<&mut T> {
        self.0.as_mut()
    }
}

impl<T> Deref for ResidentSlot<T> {
    type Target = Option<T>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Off-walk entity storage using the same numbering and boundary as [`JoinList`].
/// No mutable vector, slice, element reference or iterator escapes. State edits
/// are scoped; identity and replacement remain audited by their callers.
///
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentList;
/// let mut list = ResidentList::<u32>::default();
/// let _: &mut Vec<u32> = &mut list;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentList;
/// let mut list = ResidentList::<u32>::default();
/// list[0] = 1;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentList;
/// let mut list = ResidentList::<u32>::default();
/// let _: &mut [u32] = &mut list;
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentList;
/// let mut list = ResidentList::<u32>::default();
/// list.iter_mut().for_each(|entity| *entity = 1);
/// ```
/// ```compile_fail
/// use sunrise_sim::join_seq::ResidentList;
/// let mut list = ResidentList::<u32>::default();
/// let escaped = list.update(0, |entity| entity);
/// ```
#[derive(Clone, Debug)]
pub struct ResidentList<T>(JoinList<T, false>);

impl<T> Default for ResidentList<T> {
    fn default() -> Self {
        Self(JoinList::default())
    }
}

impl<T: Joined> ResidentList<T> {
    /// Bind save visibility without activating membership producers.
    pub fn bind_visibility(&mut self, sink: &visibility::Visibility) {
        self.0.bind_visibility(sink);
    }
    /// Lease bare extraction or a caller's held-out copy until its terminal work.
    pub fn visibility_lease(&self) -> Option<visibility::Lease> {
        self.0.visibility_lease()
    }
    /// Bind this family's storage to its owning dimension and journal.
    pub fn bind_residency(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
    ) {
        self.0.bind_residency(journal, owner, identity);
    }
    pub fn bind_residency_with_subtype(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
        subtype: fn(&T) -> residency::EntitySubtype,
    ) {
        self.0
            .bind_residency_with_subtype(journal, owner, identity, subtype);
    }
    /// Report the existing allocator's delayed zero-to-live id assignment.
    pub fn id_assigned(&self, index: usize) {
        self.0.id_assigned(index);
    }
    /// Write stamp advancing whenever the list mutates.
    pub fn stamp(&self) -> ListStamp {
        self.0.stamp()
    }
    /// Find an owner using the same lookup as the joined entity lists.
    pub fn locate(&self, join: JoinSeq) -> Option<usize> {
        self.0.locate(join)
    }
    /// Install an owner, assigning its stable join number only on first entry.
    pub fn push(&mut self, entity: T) {
        self.0.push(entity);
    }
    /// Append a batch after any owners already in this storage.
    pub fn append(&mut self, other: &mut Self) {
        self.0.append(&mut other.0);
    }
    pub fn remove(&mut self, index: usize) -> T {
        self.0.remove(index)
    }
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.0.retain(keep);
    }
    pub fn retain_mut(&mut self, keep: impl FnMut(&mut T) -> bool) {
        self.0.retain_where(keep);
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn drain(&mut self, range: impl RangeBounds<usize>) -> std::vec::IntoIter<T> {
        self.0.drain(range)
    }
    pub fn update<R>(&mut self, index: usize, edit: impl FnOnce(&mut T) -> R) -> R {
        self.0.written();
        edit(&mut self.0.0[index])
    }
    pub fn for_each_mut(&mut self, edit: impl FnMut(&mut T)) {
        self.0.written();
        self.0.0.iter_mut().for_each(edit);
    }
    /// Take the owners for a pass, leaving a spawn buffer in their place.
    pub fn lift(&mut self) -> Self {
        Self(self.0.lift())
    }
    /// Restore survivors before entities spawned while the pass was lifted.
    pub fn restore(&mut self, taken: Self, order: RestoreOrder) {
        self.0.restore(taken.0, order);
    }
}

impl<T: Joined> FromIterator<T> for ResidentList<T> {
    fn from_iter<I: IntoIterator<Item = T>>(entities: I) -> Self {
        Self(entities.into_iter().collect())
    }
}

impl<T> Deref for ResidentList<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<'a, T> IntoIterator for &'a ResidentList<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<T, const DIRECT: bool> Default for JoinList<T, DIRECT> {
    fn default() -> Self {
        Self(
            Vec::new(),
            None,
            ListStamp::new(),
            None,
            None,
            Vec::new(),
            SlotWriteLog::default(),
        )
    }
}

impl<T, const DIRECT: bool> JoinList<T, DIRECT> {
    /// Bind snapshot visibility independently of the residency journal. Clones
    /// are detached; bindings follow resident storage across level swaps.
    pub fn bind_visibility(&mut self, sink: &visibility::Visibility) {
        assert!(
            self.3.as_ref().is_none_or(|b| b.lease.is_none()),
            "rebinding a lifted pass"
        );
        self.3 = Some(visibility::Binding::resident(sink));
    }
    /// Lease a bare extraction or a held-out local copy. `extract` returns T,
    /// so its caller must hold this across put_back OR permanent retirement.
    pub fn visibility_lease(&self) -> Option<visibility::Lease> {
        self.3.as_ref().map(|b| b.sink.enter())
    }
    /// Acquire the bound visibility lease, or a process-wide pass lease when unbound.
    pub fn extraction_lease(&self) -> ExtractionLease {
        ExtractionLease {
            _lease: self
                .visibility_lease()
                .ok_or_else(visibility::PassLease::enter),
        }
    }
    /// This list's identity and write generation. Any mutable element access or
    /// structural operation invalidates earlier stamps, even if it is a no-op.
    pub fn stamp(&self) -> ListStamp {
        self.2
    }
    /// If every write since `earlier` was a single-slot indexed write still
    /// within the inline write log, visits each written slot in chronological
    /// order and returns `true`. Returns `false` after any structural,
    /// unclassified or multi-slot write, or if more writes occurred than the log
    /// retains.
    pub fn visit_indexed_writes_since(
        &self,
        earlier: ListStamp,
        mut visit: impl FnMut(usize),
    ) -> bool {
        let Some(delta) = self.2.writes_since(earlier) else {
            return false;
        };
        if delta == 0 {
            return true;
        }
        if delta > SLOT_WRITE_LOG_LEN as u64 {
            return false;
        }
        for step in 1..=delta {
            let write = earlier.writes + step;
            let i = (write as usize) & SLOT_WRITE_LOG_MASK;
            if self.6.writes[i] != write || self.6.slots[i] == u32::MAX {
                return false;
            }
        }
        for step in 1..=delta {
            let write = earlier.writes + step;
            let i = (write as usize) & SLOT_WRITE_LOG_MASK;
            visit(self.6.slots[i] as usize);
        }
        true
    }
    #[inline(always)]
    fn written(&mut self) {
        self.record_write(ListWrite::Unclassified);
    }
    #[inline(always)]
    fn record_write(&mut self, write: ListWrite<'_>) {
        self.2.writes += 1;
        match write {
            ListWrite::Indexed(&[index]) => self.6.record_slot(self.2.writes, index),
            ListWrite::AllKeptRetain => {
                self.6.record_unclassified(self.2.writes);
                self.2.writes += 1;
                self.6.record_unclassified(self.2.writes);
            }
            ListWrite::Indexed(_) | ListWrite::Unclassified => {
                self.6.record_unclassified(self.2.writes);
            }
        }
        write_observer::record(self.2, write);
    }
    #[inline(always)]
    fn written_at(&mut self, index: usize) {
        self.2.writes += 1;
        self.6.record_slot(self.2.writes, index);
        if write_observer::is_watched(self.2) {
            let write = if index < self.0.len() {
                ListWrite::Indexed(std::slice::from_ref(&index))
            } else {
                ListWrite::Unclassified
            };
            write_observer::record_slow(self.2, write);
        }
    }
    /// Record the writes of a retain that keeps every row without visiting the rows.
    pub fn retain_all(&mut self) {
        self.record_write(ListWrite::AllKeptRetain);
    }
    /// Associate storage with its owning dimension; old membership leaves first.
    pub fn bind_residency(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
    ) {
        self.written();
        self.bind_to(journal.bind(owner, identity));
    }
    /// Bind immutable receiver class from the same actual stored payload.
    pub fn bind_residency_with_subtype(
        &mut self,
        journal: &residency::Journal,
        owner: residency::Owner,
        identity: fn(&T) -> (u32, JoinSeq),
        subtype: fn(&T) -> residency::EntitySubtype,
    ) {
        let mut binding = journal.bind(owner, identity);
        binding.subtype(subtype);
        self.bind_to(binding);
    }
    fn bind_to(&mut self, binding: residency::Binding<T>) {
        self.written();
        if let Some(old) = &self.1 {
            old.transition_entities(&self.0, || PendingIdChange::Remove);
        }
        binding.transition_entities(&self.0, || PendingIdChange::Install);
        self.1 = Some(binding);
    }
    /// Report the existing allocator's delayed zero-to-live id assignment.
    pub fn id_assigned(&self, index: usize) {
        if let Some(binding) = &self.1 {
            binding.entity(&self.0[index], residency::Change::Spawned);
        }
    }
    /// Finish a consumed extraction after its terminal work has completed.
    pub fn retire_extracted(&self, id: u32, join: JoinSeq) {
        if let Some(binding) = &self.1 {
            binding.retire_identity(id, join);
        }
    }
    /// Lift a whole pass, leaving an empty spawn buffer behind.
    pub fn lift(&mut self) -> Self {
        self.written();
        let mut taken = std::mem::take(self);
        assert!(taken.4.is_none(), "lifting an already owned pass");
        if taken.3.is_none() {
            taken.4 = Some(visibility::PassLease::enter());
        }
        self.1 = taken.1.clone();
        self.3 = taken
            .3
            .as_ref()
            .map(|b| visibility::Binding::resident(&b.sink));
        if let Some(binding) = &mut taken.3 {
            assert!(binding.lease.is_none(), "lifting an already owned pass");
            binding.lease = Some(binding.sink.enter());
        }
        if let Some(binding) = &self.1 {
            binding.marker(residency::Change::Lifted);
        }
        taken
    }
    /// Move a pass already obtained by `lift`, leaving its temporary holder
    /// empty and unbound. This emits no new marker: consume the moved pass with
    /// `restore` to close its existing lift. Resident storage must use `lift`.
    pub fn take_owned_pass(&mut self) -> Self {
        self.written();
        std::mem::take(self)
    }
    /// Restore a lifted pass using its established spawn-buffer ordering.
    /// An unbound staged batch is admitted without closing another pass.
    pub fn restore(&mut self, mut taken: Self, order: RestoreOrder) {
        self.written();
        let visibility_lease = taken.3.as_mut().and_then(|b| b.lease.take());
        let pass_lease = taken.4.take();
        if let (Some(a), Some(b)) = (&self.3, &taken.3) {
            assert!(
                a.sink.same(&b.sink),
                "restoring a different visibility owner"
            );
        }
        if taken.3.is_none() {
            taken.3 = self
                .3
                .as_ref()
                .map(|b| visibility::Binding::resident(&b.sink));
        }
        if self.3.is_none() {
            self.3 = taken
                .3
                .as_ref()
                .map(|b| visibility::Binding::resident(&b.sink));
        }
        let closes_lift = taken.1.is_some();
        match (&self.1, &taken.1) {
            (Some(a), Some(b)) => assert!(a.same(b), "restoring a different entity owner"),
            (Some(binding), None) => taken.bind_to(binding.clone()),
            (None, Some(binding)) => self.bind_to(binding.clone()),
            (None, None) => {}
        }
        match order {
            RestoreOrder::SurvivorsFirst => {
                taken.append(self);
                *self = taken;
            }
            RestoreOrder::SpawnsFirst if self.is_empty() => {
                taken.5.append(&mut self.5);
                *self = taken;
            }
            RestoreOrder::SpawnsFirst => self.append(&mut taken),
        }
        if closes_lift && let Some(binding) = &self.1 {
            binding.marker(residency::Change::Restored);
        }
        drop(visibility_lease);
        drop(pass_lease);
    }
    pub fn with_capacity(capacity: usize) -> Self {
        Self(
            Vec::with_capacity(capacity),
            None,
            ListStamp::new(),
            None,
            None,
            Vec::new(),
            SlotWriteLog::default(),
        )
    }
    /// Whether any inserted entity carried staged mod part registrations not yet drained.
    pub fn has_pending_mod_parts(&self) -> bool {
        !self.5.is_empty()
    }
    /// Take the queued `(id, join)` pairs for entities inserted with staged mod parts.
    pub fn take_pending_mod_parts(&mut self) -> Vec<(u32, JoinSeq)> {
        std::mem::take(&mut self.5)
    }
    /// Drop a matching tail entry after an immediate flush on insert/load.
    pub fn pop_pending_mod_part(&mut self, id: u32, join: JoinSeq) {
        if self.5.last() == Some(&(id, join)) {
            self.5.pop();
        }
    }
    /// Move a batch back without changing its join numbers or order.
    pub fn append(&mut self, other: &mut Self) {
        self.written();
        let same = match (&self.1, &other.1) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            if let Some(binding) = &other.1 {
                binding.transition_entities(&other.0, || PendingIdChange::Remove);
            }
            if let Some(binding) = &self.1 {
                binding.transition_entities(&other.0, || PendingIdChange::Install);
            }
        }
        other.written();
        self.0.append(&mut other.0);
        self.5.append(&mut other.5);
    }
    pub fn remove(&mut self, index: usize) -> T {
        self.written();
        let entity = self.0.remove(index);
        if let Some(binding) = &self.1 {
            binding.transition_entity(&entity, PendingIdChange::Remove);
        }
        entity
    }
    /// Extract selected owners eagerly in list order, compacting survivors in place.
    /// The predicate cannot replace an entity or change its identity.
    pub fn extract_if(&mut self, mut take: impl FnMut(&T) -> bool) -> std::vec::IntoIter<T> {
        self.extract_where(|entity| take(entity))
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn extract_where(&mut self, mut take: impl FnMut(&mut T) -> bool) -> impl Iterator<Item = T> {
        self.written();
        let binding = &self.1;
        self.0.extract_if(.., move |entity| {
            let before = binding.as_ref().map(|binding| binding.read(entity));
            let removed = take(entity);
            if removed && let (Some(binding), Some((id, join))) = (binding, before) {
                binding.retire_identity(id, join);
            }
            removed
        })
    }
    pub fn swap_remove(&mut self, index: usize) -> T {
        self.written();
        let entity = self.0.swap_remove(index);
        if let Some(binding) = &self.1 {
            binding.transition_entity(&entity, PendingIdChange::Remove);
        }
        entity
    }
    pub fn pop(&mut self) -> Option<T> {
        self.written();
        let entity = self.0.pop()?;
        if let Some(binding) = &self.1 {
            binding.transition_entity(&entity, PendingIdChange::Remove);
        }
        Some(entity)
    }
    pub fn clear(&mut self) {
        self.written();
        self.5.clear();
        self.truncate(0);
    }
    pub fn truncate(&mut self, len: usize) {
        self.written();
        if len == 0 {
            self.5.clear();
        }
        if let Some(binding) = &self.1 {
            binding
                .transition_entities(&self.0[len.min(self.0.len())..], || PendingIdChange::Remove);
        }
        self.0.truncate(len);
    }
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        self.written();
        self.retain_where(|entity| keep(entity));
    }
    fn retain_where(&mut self, mut keep: impl FnMut(&mut T) -> bool) {
        self.written();
        let binding = &self.1;
        self.0.retain_mut(|entity| {
            let before = binding.as_ref().map(|b| b.read(entity));
            let retained = keep(entity);
            if !retained && let (Some(binding), Some((id, join))) = (binding, before) {
                binding.retire_identity(id, join);
            }
            retained
        });
    }
    /// Remove the range before returning, even if the owned iterator is forgotten.
    pub fn drain(&mut self, range: impl RangeBounds<usize>) -> std::vec::IntoIter<T> {
        self.written();
        let drained: Vec<_> = self.0.drain(range).collect();
        if let Some(binding) = &self.1 {
            binding.transition_entities(drained.as_slice(), || PendingIdChange::Remove);
        }
        drained.into_iter()
    }
    pub fn swap(&mut self, a: usize, b: usize) {
        self.written();
        self.0.swap(a, b);
    }
}

impl<T> JoinList<T> {
    /// Edit one entity while reading every other entity through disjoint slices.
    /// The slices retain list order and exclude the edited entity.
    pub fn with_one_and_rest<R>(
        &mut self,
        index: usize,
        edit: impl FnOnce(&mut T, &[T], &[T]) -> R,
    ) -> Option<R> {
        if index >= self.0.len() {
            return None;
        }
        self.record_write(ListWrite::Indexed(&[index]));
        let (before, at_and_after) = self.0.split_at_mut(index);
        let (at, after) = at_and_after.split_first_mut()?;
        Some(edit(at, before, after))
    }

    /// Edit two distinct entities while reading the rest through disjoint
    /// slices in list order. Arguments `first` and `second` follow the given
    /// indices even when those indices are reversed.
    pub fn with_two_and_rest<R>(
        &mut self,
        first: usize,
        second: usize,
        edit: impl FnOnce(&mut T, &mut T, &[T], &[T], &[T]) -> R,
    ) -> Option<R> {
        if first == second || first >= self.0.len() || second >= self.0.len() {
            return None;
        }
        self.record_write(ListWrite::Indexed(&[first, second]));
        let (low, high) = (first.min(second), first.max(second));
        let (before, low_and_after) = self.0.split_at_mut(low);
        let (low_item, after_low) = low_and_after.split_first_mut()?;
        let (between, high_and_after) = after_low.split_at_mut(high - low - 1);
        let (high_item, after) = high_and_after.split_first_mut()?;
        Some(if first == low {
            edit(low_item, high_item, before, between, after)
        } else {
            edit(high_item, low_item, before, between, after)
        })
    }

    /// Lazily yield selected owners in list order, compacting survivors in place.
    /// Unlike `extract_if`, dropping this iterator leaves unvisited rows untouched.
    /// A panicking predicate retains its current row and edits, without emitting
    /// its removal. Only yielded rows retire, using their pre-predicate identity.
    /// No journal lock is held while the predicate runs.
    pub fn extract_if_mut(&mut self, take: impl FnMut(&mut T) -> bool) -> impl Iterator<Item = T> {
        self.extract_where(take)
    }
    pub fn retain_mut(&mut self, keep: impl FnMut(&mut T) -> bool) {
        self.written();
        self.retain_where(keep);
    }
    /// Run an audited state edit without returning a mutable entity reference.
    /// Whole-entity replacement belongs to the owning residency boundary.
    ///
    /// ```compile_fail
    /// use sunrise_sim::join_seq::JoinList;
    /// let mut list = JoinList::<u32>::default();
    /// let escaped = list.update(0, |entity| entity);
    /// ```
    pub fn update<R>(&mut self, index: usize, edit: impl FnOnce(&mut T) -> R) -> R {
        self.written_at(index);
        edit(&mut self.0[index])
    }
    /// Edit each entity in list order without lending out mutable iteration.
    pub fn for_each_mut(&mut self, edit: impl FnMut(&mut T)) {
        self.written();
        self.0.iter_mut().for_each(edit);
    }
    pub fn iter_mut(&mut self) -> IterMut<'_, T> {
        self.written();
        IterMut(self.0.iter_mut())
    }
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.written_at(index);
        self.0.get_mut(index)
    }
    pub fn last_mut(&mut self) -> Option<&mut T> {
        self.written_at(self.0.len().wrapping_sub(1));
        self.0.last_mut()
    }
    /// Borrow distinct entities without lending out a mutable slice.
    pub fn get_disjoint_mut<const N: usize>(
        &mut self,
        indices: [usize; N],
    ) -> Result<[&mut T; N], std::slice::GetDisjointMutError> {
        self.2.writes += 1;
        if N == 1 {
            self.6.record_slot(self.2.writes, indices[0]);
        } else {
            self.6.record_unclassified(self.2.writes);
        }
        if write_observer::is_watched(self.2) {
            let write =
                if indices.iter().enumerate().all(|(offset, index)| {
                    *index < self.0.len() && !indices[..offset].contains(index)
                }) {
                    ListWrite::Indexed(&indices)
                } else {
                    ListWrite::Unclassified
                };
            write_observer::record_slow(self.2, write);
        }
        self.0.get_disjoint_mut(indices)
    }
}

impl<T: sunrise_mod_runtime::attachments::HasAttachmentLifetime, const DIRECT: bool>
    JoinList<T, DIRECT>
{
    /// Remove an owner leaving this level, retiring its source registration now.
    /// The retained token records whether arrival must rebind; it owns no live row.
    pub fn remove_for_transfer(&mut self, index: usize) -> T {
        self.written();
        let mut entity = self.remove(index);
        entity.attachment_lifetime().retire();
        entity
    }
    /// Store a tick clone without dropping the owner's lifetime slot.
    pub fn store_back(&mut self, index: usize, entity: T) -> bool
    where
        T: Joined,
    {
        self.written();
        let join = entity.join_seq();
        let Some(index) = Some(index)
            .filter(|&i| self.0.get(i).is_some_and(|old| old.join_seq() == join))
            .or_else(|| self.locate(join))
        else {
            return false;
        };
        store_back(&mut self.0[index], entity);
        true
    }
}

impl<T: sunrise_mod_runtime::attachments::HasAttachmentLifetime> JoinList<T, false> {
    /// Audited state edit; debug assertions detect a changed bound registration.
    pub fn update<R>(&mut self, index: usize, edit: impl FnOnce(&mut T) -> R) -> R {
        self.written();
        checked_edit(&mut self.0[index], edit)
    }
    /// Edit one entity while lending the other rows read-only, with the same
    /// registration check as [`Self::update`].
    pub fn update_with_rest<R>(
        &mut self,
        index: usize,
        edit: impl FnOnce(&mut T, &[T], &[T]) -> R,
    ) -> R {
        self.written();
        let (before, at_and_after) = self.0.split_at_mut(index);
        let (at, after) = at_and_after
            .split_first_mut()
            .expect("a valid entity index");
        checked_edit(at, |at| edit(at, before, after))
    }
    pub fn for_each_mut(&mut self, mut edit: impl FnMut(&mut T)) {
        self.written();
        for entity in &mut self.0 {
            checked_edit(entity, &mut edit);
        }
    }
}

fn checked_edit<T: sunrise_mod_runtime::attachments::HasAttachmentLifetime, R>(
    entity: &mut T,
    edit: impl FnOnce(&mut T) -> R,
) -> R {
    #[cfg(debug_assertions)]
    let before = entity.attachment_lifetime().registration();
    let result = edit(entity);
    #[cfg(debug_assertions)]
    debug_assert!(
        before.is_none_or(|old| entity
            .attachment_lifetime()
            .registration()
            .is_some_and(|current| old.same_registration(&current))),
        "entity edit overwrote its registration"
    );
    result
}

/// Carry lifetime authority from a stored owner into its unbound replacement.
/// Return the previous state with an unbound slot, so a decoder replacement
/// can retain runtime-only state without retiring the resident owner.
pub fn store_back<T: sunrise_mod_runtime::attachments::HasAttachmentLifetime>(
    old: &mut T,
    mut new: T,
) -> T {
    debug_assert!(!new.attachment_lifetime().is_bound());
    std::mem::swap(old.attachment_lifetime(), new.attachment_lifetime());
    std::mem::replace(old, new)
}

impl<T, const DIRECT: bool> Deref for JoinList<T, DIRECT> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}
impl<T, const DIRECT: bool> AsRef<[T]> for JoinList<T, DIRECT> {
    fn as_ref(&self) -> &[T] {
        self
    }
}
impl<T, I: SliceIndex<[T]>, const DIRECT: bool> Index<I> for JoinList<T, DIRECT> {
    type Output = I::Output;
    fn index(&self, index: I) -> &Self::Output {
        &self.0[index]
    }
}
impl<T> IndexMut<usize> for JoinList<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        self.written_at(index);
        &mut self.0[index]
    }
}

impl<T: Joined, const DIRECT: bool> JoinList<T, DIRECT> {
    /// Find a resident by its stable join number, or return `None` while absent.
    /// Usually lists are in join order: search them in logarithmic time. Lists
    /// restored out of order, and missing joins, fall back to a linear walk.
    pub fn locate(&self, join: JoinSeq) -> Option<usize> {
        match self.0.binary_search_by_key(&join, Joined::join_seq) {
            Ok(i) => Some(i),
            Err(_) => self.0.iter().position(|entity| entity.join_seq() == join),
        }
    }

    /// Temporarily lift one numbered owner without treating it as a retirement.
    pub fn extract(&mut self, join: JoinSeq) -> Option<T> {
        self.written();
        let index = self.locate(join)?;
        let entity = self.0.remove(index);
        if let Some(binding) = &self.1 {
            binding.transition_entity(&entity, PendingIdChange::Extract);
        }
        Some(entity)
    }

    /// Return an extracted owner at its former position, preserving its number.
    /// If other mutations shortened the list, restore it at the end instead.
    pub fn put_back(&mut self, index: usize, entity: T) {
        self.written();
        let index = index.min(self.0.len());
        if let Some(id) = entity.pending_mod_part_id() {
            self.5.push((id, entity.join_seq()));
        }
        self.0.insert(index, entity);
        if let Some(binding) = &self.1 {
            binding.transition_entity(&self.0[index], PendingIdChange::PutBack);
        }
    }
    /// Move an existing numbered owner to the end without retiring its identity.
    pub fn reposition_to_end(&mut self, join: JoinSeq) -> bool {
        let Some(owner) = self.extract(join) else {
            return false;
        };
        let end = self.len();
        self.put_back(end, owner);
        true
    }

    fn number(entity: &mut T) {
        if !entity.join_seq().is_joined() {
            entity.set_join_seq(JoinSeq::next());
        }
    }
    pub fn push(&mut self, mut entity: T) {
        self.written();
        Self::number(&mut entity);
        if let Some(id) = entity.pending_mod_part_id() {
            self.5.push((id, entity.join_seq()));
        }
        self.0.push(entity);
        if let Some(binding) = &self.1 {
            binding.transition_entity(self.0.last().unwrap(), PendingIdChange::Install);
        }
    }
    pub fn insert(&mut self, index: usize, mut entity: T) {
        self.written();
        Self::number(&mut entity);
        if let Some(id) = entity.pending_mod_part_id() {
            self.5.push((id, entity.join_seq()));
        }
        self.0.insert(index, entity);
        if let Some(binding) = &self.1 {
            binding.transition_entity(&self.0[index], PendingIdChange::Install);
        }
    }
    pub fn extend(&mut self, entities: impl IntoIterator<Item = T>) {
        self.written();
        for entity in entities {
            self.push(entity);
        }
    }
}

impl<T: Joined, const DIRECT: bool> FromIterator<T> for JoinList<T, DIRECT> {
    fn from_iter<I: IntoIterator<Item = T>>(entities: I) -> Self {
        let entities = entities.into_iter();
        let mut list = Self::with_capacity(entities.size_hint().0);
        list.extend(entities);
        list
    }
}

impl<'a, T, const DIRECT: bool> IntoIterator for &'a JoinList<T, DIRECT> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}
/// Mutable entity iteration without lending out the backing slice.
/// Unlike `slice::IterMut`, this cannot reorder the remaining list as a slice.
pub struct IterMut<'a, T>(std::slice::IterMut<'a, T>);

impl<'a, T> Iterator for IterMut<'a, T> {
    type Item = &'a mut T;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        self.0.nth(n)
    }
}
impl<T> DoubleEndedIterator for IterMut<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back()
    }
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        self.0.nth_back(n)
    }
}
impl<T> ExactSizeIterator for IterMut<'_, T> {}
impl<T> std::iter::FusedIterator for IterMut<'_, T> {}

impl<'a, T> IntoIterator for &'a mut JoinList<T> {
    type Item = &'a mut T;
    type IntoIter = IterMut<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}
impl<T, const DIRECT: bool> IntoIterator for JoinList<T, DIRECT> {
    type Item = T;
    type IntoIter = IntoIter<T>;
    fn into_iter(mut self) -> Self::IntoIter {
        self.written();
        if let Some(binding) = &self.1 {
            binding.transition_entities(&self.0, || PendingIdChange::Remove);
        }
        IntoIter {
            rows: std::mem::take(&mut self.0).into_iter(),
            _lease: self.3.as_mut().and_then(|b| b.lease.take()),
            _pass: self.4.take(),
        }
    }
}

/// Consuming a lifted list keeps its visibility obligation through the loop.
/// Bare yielded rows do not carry a lease after the iterator is dropped.
pub struct IntoIter<T> {
    rows: std::vec::IntoIter<T>,
    _lease: Option<visibility::Lease>,
    _pass: Option<visibility::PassLease>,
}
impl<T> Iterator for IntoIter<T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        self.rows.next()
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.rows.size_hint()
    }
}
impl<T> DoubleEndedIterator for IntoIter<T> {
    fn next_back(&mut self) -> Option<T> {
        self.rows.next_back()
    }
}
impl<T> ExactSizeIterator for IntoIter<T> {}
impl<T> std::iter::FusedIterator for IntoIter<T> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug)]
    struct Entity {
        join: JoinSeq,
        value: u32,
    }
    crate::impl_joined!(Entity);
    #[derive(Debug)]
    struct E {
        join: JoinSeq,
    }
    crate::impl_joined!(E);

    #[test]
    fn write_delta_requires_the_same_list_identity() {
        let mut list = JoinList::<()>::default();
        let before = list.stamp();
        assert!(list.get_mut(0).is_none());
        assert_eq!(list.stamp().writes_since(before), Some(1));
        list.retain(|_| true);
        assert_eq!(
            list.stamp().writes_since(before),
            Some(1 + super::ListWrite::AllKeptRetain.count())
        );
        assert_eq!(JoinList::<()>::default().stamp().writes_since(before), None);
    }

    /// A numbered entity put back lands by its join number; a new one goes last.
    #[test]
    fn put_back_keeps_the_join_order() {
        let mut list: JoinList<E> = JoinList::default();
        for _ in 0..3 {
            list.push(E {
                join: JoinSeq::UNJOINED,
            });
        }
        let first = list.remove(0);
        let first_seq = first.join;
        list.put_back(0, first);
        assert_eq!(list[0].join, first_seq, "back before the later joins");
        list.push(E {
            join: JoinSeq::UNJOINED,
        });
        let seqs: Vec<_> = list.iter().map(|e| e.join).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
        assert_eq!(seqs.len(), 4);
    }

    fn entity(value: u32) -> Entity {
        Entity {
            join: JoinSeq::UNJOINED,
            value,
        }
    }

    #[test]
    fn stamps_track_every_mutable_boundary_and_preserve_reads() {
        let writes: &[fn(&mut JoinList<Entity>)] = &[
            |l| {
                l[0].value += 1;
            },
            |l| {
                l.get_mut(0);
            },
            |l| {
                l.last_mut();
            },
            |l| {
                l.get_disjoint_mut([0, 1]).unwrap();
            },
            |l| {
                l.iter_mut();
            },
            |l| {
                for _ in &mut *l {}
            },
            |l| {
                l.update(0, |_| ());
            },
            |l| {
                l.for_each_mut(|_| ());
            },
            |l| {
                l.retain(|_| true);
            },
            |l| {
                l.retain_mut(|_| true);
            },
            |l| {
                l.extract_if(|_| false);
            },
            |l| {
                l.drain(0..0);
            },
            |l| {
                l.swap(0, 0);
            },
            |l| {
                l.remove(0);
            },
            |l| {
                l.swap_remove(0);
            },
            |l| {
                l.pop();
            },
            |l| {
                l.truncate(100);
            },
            |l| {
                l.clear();
            },
            |l| {
                l.push(entity(9));
            },
            |l| {
                l.insert(0, entity(9));
            },
            |l| {
                l.extend([]);
            },
            |l| {
                l.extract(JoinSeq::UNJOINED);
            },
            |l| {
                l.put_back(0, entity(9));
            },
            |l| {
                l.append(&mut JoinList::default());
            },
            |l| {
                l.restore(JoinList::default(), RestoreOrder::SpawnsFirst);
            },
        ];
        for write in writes {
            let mut list: JoinList<_> = (1..=3).map(entity).collect();
            let stamp = list.stamp();
            let _ = (list.len(), list[0].value, list.iter().count());
            for _ in &list {}
            assert_eq!(list.stamp(), stamp);
            write(&mut list);
            assert_ne!(list.stamp(), stamp);
        }
        let mut list: JoinList<_> = (1..=3).map(entity).collect();
        let stamp = list.stamp();
        assert_ne!(list.clone().stamp(), stamp);
        assert_ne!(JoinList::<Entity>::default().stamp(), stamp);
        let mut target = JoinList::default();
        target.append(&mut list);
        assert_ne!(list.stamp(), stamp);
        for order in [RestoreOrder::SurvivorsFirst, RestoreOrder::SpawnsFirst] {
            let stamp = target.stamp();
            let pass = target.lift();
            assert_ne!(target.stamp(), stamp);
            assert_ne!(pass.stamp(), stamp);
            target.restore(pass, order);
            assert_ne!(target.stamp(), stamp);
        }
    }

    #[test]
    fn restricted_state_edits_and_store_back_invalidate_stamps() {
        let mut list = JoinList::<_, false>::default();
        list.push(Bound {
            join: JoinSeq::UNJOINED,
            lifetime: Default::default(),
        });
        let stamp = list.stamp();
        list.update(0, |_| ());
        assert_ne!(list.stamp(), stamp);
        let stamp = list.stamp();
        list.for_each_mut(|_| ());
        assert_ne!(list.stamp(), stamp);
        let stamp = list.stamp();
        assert!(list.store_back(0, list[0].clone()));
        assert_ne!(list.stamp(), stamp);
    }

    fn snapshot(list: &JoinList<Entity>) -> Vec<(u32, JoinSeq)> {
        list.iter().map(|e| (e.value, e.join)).collect()
    }

    #[test]
    fn locate_finds_ordered_reordered_and_temporarily_absent_owners() {
        let mut list = JoinList::<Entity>::default();
        assert_eq!(list.locate(JoinSeq::UNJOINED), None);
        list.extend((0..5).map(entity));
        let joins: Vec<_> = list.iter().map(Joined::join_seq).collect();
        for (i, &join) in joins.iter().enumerate() {
            assert_eq!(list.locate(join), Some(i));
        }
        list.swap(0, 4);
        list.swap(1, 3);
        for (i, owner) in list.iter().enumerate() {
            assert_eq!(list.locate(owner.join), Some(i));
        }
        let taken = list.remove(2);
        assert_eq!(list.locate(taken.join), None);
        let join = taken.join;
        list.insert(2, taken);
        assert_eq!(list.locate(join), Some(2));
        let mut taken = std::mem::take(&mut list);
        assert_eq!(list.locate(join), None);
        list.push(entity(99));
        list.append(&mut taken);
        assert_eq!(list.locate(join), Some(3));
    }

    #[test]
    fn locate_keeps_binary_hit_selection_for_duplicate_joins() {
        let mut list: JoinList<_> = (0..16).map(entity).collect();
        let duplicate = list[13].clone();
        list[14] = duplicate;
        // Preserve the old helper's binary hit, not the linear first match.
        assert_eq!(list.locate(list[13].join), Some(14));
    }

    #[test]
    fn store_back_uses_its_supplied_slot_without_searching() {
        use std::cell::Cell;
        use sunrise_mod_runtime::attachments::{AttachmentLifetime, HasAttachmentLifetime};
        #[derive(Clone, Default)]
        struct Counted {
            join: JoinSeq,
            reads: Cell<usize>,
            lifetime: AttachmentLifetime,
        }
        impl Joined for Counted {
            fn join_seq(&self) -> JoinSeq {
                self.reads.set(self.reads.get() + 1);
                self.join
            }
            fn set_join_seq(&mut self, join: JoinSeq) {
                self.join = join;
            }
        }
        impl HasAttachmentLifetime for Counted {
            fn attachment_lifetime(&mut self) -> &mut AttachmentLifetime {
                &mut self.lifetime
            }
        }
        let mut list: JoinList<_, false> = (0..16).map(|_| Counted::default()).collect();
        for owner in &list {
            owner.reads.set(0);
        }
        let clone = list[7].clone();
        assert!(list.store_back(7, clone));
        // The clone's key is read once. The direct candidate is checked once;
        // replacement stores the clone's count, and no peers are consulted.
        assert_eq!(list[7].reads.get(), 1);
        assert!(
            list.iter()
                .enumerate()
                .all(|(i, owner)| i == 7 || owner.reads.get() == 0)
        );
    }

    #[derive(Clone)]
    struct Bound {
        join: JoinSeq,
        lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    }
    crate::impl_joined!(Bound);
    impl sunrise_mod_runtime::attachments::HasAttachmentLifetime for Bound {
        fn attachment_lifetime(
            &mut self,
        ) -> &mut sunrise_mod_runtime::attachments::AttachmentLifetime {
            &mut self.lifetime
        }
    }

    #[test]
    fn store_back_preserves_join_and_registration_after_reordering() {
        use std::sync::{Arc, Mutex};
        use sunrise_mod_runtime::attachments::{
            AttachmentLifetime, Attachments, index::AttachmentIndex,
        };
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut map = Attachments::default();
        let lifetime = AttachmentLifetime::new(map.bind_index(&index, 1u32));
        let registration = lifetime.registration().unwrap();
        let mut list = JoinList::<_, false>::default();
        list.push(Bound {
            join: JoinSeq::UNJOINED,
            lifetime,
        });
        list.push(Bound {
            join: JoinSeq::UNJOINED,
            lifetime: AttachmentLifetime::default(),
        });
        let join = list[0].join;
        let other = list[1].join;
        assert_ne!(join, other);
        let tick_clone = list[0].clone();
        list.swap(0, 1);
        assert!(list.store_back(0, tick_clone));
        assert_eq!(list.locate(join), Some(1));
        assert_eq!(list[0].join, other);
        assert!(registration.same_registration(&list[1].lifetime.registration().unwrap()));
        let mut gone = list.remove(1).clone();
        assert_eq!(list.locate(join), None);
        assert!(!list.store_back(0, gone.clone()));
        gone.join = JoinSeq::UNJOINED;
        list.push(gone);
        assert_ne!(list[1].join, join);
        assert_eq!(list.locate(join), None);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "entity edit overwrote its registration")]
    fn bound_update_rejects_whole_entity_overwrite() {
        use std::sync::{Arc, Mutex};
        use sunrise_mod_runtime::attachments::{
            AttachmentLifetime, Attachments, index::AttachmentIndex,
        };
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut map = Attachments::default();
        let mut list = JoinList::<_, false>::default();
        list.push(Bound {
            join: JoinSeq::UNJOINED,
            lifetime: AttachmentLifetime::new(map.bind_index(&index, 1u32)),
        });
        list.update(0, |owner| *owner = owner.clone());
    }

    #[test]
    fn scoped_edits_preserve_order_and_keep_results_local_to_each_entity() {
        let mut list: JoinList<_> = (1..=3).map(entity).collect();
        let joins: Vec<_> = list.iter().map(Joined::join_seq).collect();
        assert_eq!(
            list.update(1, |e| {
                e.value += 10;
                e.value
            }),
            12
        );
        let mut visited = Vec::new();
        list.for_each_mut(|e| {
            if e.value == 12 {
                return;
            }
            visited.push(e.value);
            e.value *= 2;
        });
        assert_eq!(visited, [1, 3]);
        assert_eq!(
            snapshot(&list),
            [(2, joins[0]), (12, joins[1]), (6, joins[2])]
        );
    }

    #[test]
    fn collection_insert_and_extend_only_number_new_entities() {
        let old = JoinSeq::next();
        let another = JoinSeq::next();
        let mut list: JoinList<_> = [
            entity(1),
            Entity {
                join: old,
                value: 2,
            },
        ]
        .into_iter()
        .collect();
        let first = list[0].join;
        list.insert(1, entity(3));
        let inserted = list[1].join;
        list.extend([
            entity(4),
            Entity {
                join: another,
                value: 5,
            },
        ]);
        assert!(old < first && first < inserted && inserted < list[3].join);
        assert_eq!(
            snapshot(&list),
            [
                (1, first),
                (3, inserted),
                (2, old),
                (4, list[3].join),
                (5, another)
            ]
        );
    }

    #[test]
    fn scoped_edits_exclude_mutated_elements_and_preserve_order() {
        let mut list: JoinList<_> = (0..5).map(entity).collect();
        let stamp = list.stamp();
        list.with_one_and_rest(2, |at, before, after| {
            assert_eq!(before.iter().map(|x| x.value).collect::<Vec<_>>(), [0, 1]);
            assert_eq!(after.iter().map(|x| x.value).collect::<Vec<_>>(), [3, 4]);
            at.value = 20;
        })
        .unwrap();
        assert_ne!(list.stamp(), stamp);

        list.with_two_and_rest(3, 1, |first, second, before, between, after| {
            assert_eq!((first.value, second.value), (3, 1));
            assert_eq!(before.iter().map(|x| x.value).collect::<Vec<_>>(), [0]);
            assert_eq!(between.iter().map(|x| x.value).collect::<Vec<_>>(), [20]);
            assert_eq!(after.iter().map(|x| x.value).collect::<Vec<_>>(), [4]);
            first.value = 30;
            second.value = 10;
        })
        .unwrap();
        assert_eq!(
            list.iter().map(|x| x.value).collect::<Vec<_>>(),
            [0, 10, 20, 30, 4]
        );
        let stamp = list.stamp();
        assert!(list.with_one_and_rest(5, |_, _, _| ()).is_none());
        assert!(list.with_two_and_rest(2, 2, |_, _, _, _, _| ()).is_none());
        assert!(list.with_two_and_rest(0, 5, |_, _, _, _, _| ()).is_none());
        assert_eq!(list.stamp(), stamp);
    }

    #[test]
    fn removals_and_retention_preserve_survivor_numbers_and_order() {
        let mut list: JoinList<_> = (1..=7).map(entity).collect();
        let before = snapshot(&list);
        assert_eq!(list.remove(1).value, 2);
        assert_eq!(list.swap_remove(1).value, 3);
        list.retain(|e| e.value != 4);
        list.retain_mut(|e| {
            e.value *= 10;
            e.value != 50
        });
        assert_eq!(
            snapshot(&list),
            [(10, before[0].1), (70, before[6].1), (60, before[5].1)]
        );
        let [first, last] = list.get_disjoint_mut([0, 2]).unwrap();
        first.value += 1;
        last.value += 1;
        assert_eq!(
            snapshot(&list),
            [(11, before[0].1), (70, before[6].1), (61, before[5].1)]
        );
    }

    #[test]
    fn partial_drain_and_swap_keep_the_remaining_joins() {
        let mut list: JoinList<_> = (1..=6).map(entity).collect();
        let before = snapshot(&list);
        {
            let mut drain = list.drain(1..4);
            assert_eq!(drain.next().unwrap().join, before[1].1);
            // Dropping a partially consumed drain still removes its whole range.
        }
        list.swap(0, 2);
        assert_eq!(snapshot(&list), [before[5], before[4], before[0]]);
        assert_eq!(list.pop().unwrap().join, before[0].1);
        list.truncate(1);
        assert_eq!(snapshot(&list), [before[5]]);
        list.clear();
        assert!(list.is_empty());
    }

    #[test]
    fn append_preserves_batch_numbers_and_receiver_order() {
        let mut list = JoinList::<Entity>::default();
        for value in 1..=2 {
            list.push(Entity {
                join: JoinSeq::UNJOINED,
                value,
            });
        }
        let joins: Vec<_> = list.iter().map(Joined::join_seq).collect();
        let mut taken = std::mem::take(&mut list);
        list.push(Entity {
            join: JoinSeq::UNJOINED,
            value: 3,
        });
        let fresh = list[0].join;
        list.append(&mut taken);
        assert!(taken.is_empty());
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [3, 1, 2]);
        assert_eq!(
            list.iter().map(Joined::join_seq).collect::<Vec<_>>(),
            [fresh, joins[0], joins[1]]
        );
        assert!(joins.into_iter().all(|join| join < fresh));
    }

    fn journal_list() -> (JoinList<Entity>, residency::Journal) {
        let journal = residency::Journal::default();
        let mut list: JoinList<_> = (1..=3).map(entity).collect();
        list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        (list, journal)
    }
    fn journal_owner() -> residency::Owner {
        residency::Owner {
            dimension: mod_api::DimensionKey::OVERWORLD,
            kind: residency::Kind::Mob,
        }
    }
    fn key(entity: &Entity) -> residency::Identity {
        residency::Identity::new(entity.value, entity.join).unwrap()
    }
    fn changes(journal: &residency::Journal) -> Vec<residency::Change> {
        let mut events = Vec::new();
        journal.drain_into(&mut events);
        events
            .into_iter()
            .map(|e| {
                assert_eq!(e.owner, journal_owner());
                e.change
            })
            .collect()
    }

    fn pending_address(
        owner: residency::Owner,
        join: JoinSeq,
    ) -> residency::table::MembershipAddress {
        use residency::table::{Location, MembershipAddress};
        MembershipAddress::pending(Location {
            owner,
            join,
            source: residency::Source::Ordinary,
        })
    }

    #[test]
    fn pending_list_terminals_retire_only_removed_rows() {
        use residency::table::{EntityTable, MembershipSnapshot};

        type Terminal = fn(JoinList<Entity>) -> JoinList<Entity>;
        let cases: &[(&str, Terminal, &[usize])] = &[
            (
                "remove",
                |mut l| {
                    l.remove(1);
                    l
                },
                &[0, 2],
            ),
            (
                "swap_remove",
                |mut l| {
                    l.swap_remove(1);
                    l
                },
                &[0, 2],
            ),
            (
                "pop",
                |mut l| {
                    l.pop();
                    l
                },
                &[0, 1],
            ),
            (
                "truncate",
                |mut l| {
                    l.truncate(1);
                    l
                },
                &[0],
            ),
            (
                "clear",
                |mut l| {
                    l.clear();
                    l
                },
                &[],
            ),
            (
                "drain",
                |mut l| {
                    drop(l.drain(1..2));
                    l
                },
                &[0, 2],
            ),
            (
                "retain",
                |mut l| {
                    let join = l[1].join;
                    l.retain(|e| e.join != join);
                    l
                },
                &[0, 2],
            ),
            (
                "retain_mut",
                |mut l| {
                    let join = l[1].join;
                    l.retain_mut(|e| {
                        if e.join == join {
                            e.value = 17;
                            false
                        } else {
                            true
                        }
                    });
                    l
                },
                &[0, 2],
            ),
            (
                "extract_if",
                |mut l| {
                    let join = l[1].join;
                    drop(l.extract_if(|e| e.join == join));
                    l
                },
                &[0, 2],
            ),
            (
                "extract_if_mut",
                |mut l| {
                    let original = l[0].join;
                    let mut extracted = l.extract_if_mut(|e| {
                        e.value = 17;
                        e.join = JoinSeq::UNJOINED;
                        true
                    });
                    assert_eq!(extracted.next().unwrap().value, 17);
                    drop(extracted);
                    assert_eq!(l[0].value, 0);
                    assert_ne!(l[0].join, original);
                    l
                },
                &[1, 2],
            ),
            (
                "into_iter",
                |l| {
                    drop(l.into_iter());
                    JoinList::default()
                },
                &[],
            ),
            (
                "drop",
                |l| {
                    drop(l);
                    JoinList::default()
                },
                &[],
            ),
        ];

        let owner = journal_owner();
        for &(name, terminal, survivors) in cases {
            let journal = residency::Journal::default();
            let observer = journal.observe_structural_events();
            let mut table = EntityTable::new(journal.clone());
            let mut scratch = MembershipSnapshot::default();
            let mut list: JoinList<_> = (0..3).map(|_| entity(0)).collect();
            list.bind_residency(&journal, owner, |e| (e.value, e.join));
            let addresses: Vec<_> = list
                .iter()
                .map(|e| pending_address(owner, e.join))
                .collect();
            table.drain();
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert_eq!(view.records().count(), 3, "{name}");
            let before = TEST_JOIN_ALLOCATIONS.get();

            let list = terminal(list);
            assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before, "{name}");
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            for (i, &address) in addresses.iter().enumerate() {
                assert_eq!(
                    view.get(address).is_some(),
                    survivors.contains(&i),
                    "{name}"
                );
            }
            assert_eq!(view.records().count(), survivors.len(), "{name}");
            assert!(changes(&observer).is_empty(), "{name}");
            drop(list);
            table.drain();
            assert_eq!(
                table
                    .membership_snapshot(owner.dimension, &mut scratch)
                    .records()
                    .count(),
                0,
                "{name}"
            );
            assert!(changes(&observer).is_empty(), "{name}");
        }
    }

    #[test]
    fn pending_list_rebind_and_append_move_the_exact_membership() {
        use residency::table::{EntityTable, MembershipSnapshot};

        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let table = EntityTable::new(journal.clone());
        let mut scratch = MembershipSnapshot::default();
        let first = journal_owner();
        let second = residency::Owner {
            kind: residency::Kind::Projectile,
            ..first
        };
        let mut list = JoinList::<Entity>::default();
        let mut destination = JoinList::<Entity>::default();
        list.bind_residency(&journal, first, |e| (e.value, e.join));
        list.insert(0, entity(0));
        let join = list[0].join;
        let before = TEST_JOIN_ALLOCATIONS.get();
        destination.bind_residency(&journal, second, |e| (e.value, e.join));
        destination.append(&mut list);

        let view = table.membership_snapshot(first.dimension, &mut scratch);
        assert!(view.get(pending_address(first, join)).is_none());
        assert!(view.get(pending_address(second, join)).is_some());
        assert_eq!(view.records().count(), 1);

        destination.bind_residency(&journal, first, |e| (e.value, e.join));
        let view = table.membership_snapshot(first.dimension, &mut scratch);
        assert!(view.get(pending_address(second, join)).is_none());
        assert!(view.get(pending_address(first, join)).is_some());
        assert_eq!(view.records().count(), 1);
        assert_eq!(destination[0].join, join);
        assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before);
        assert!(changes(&observer).is_empty());
    }

    #[test]
    fn pending_list_loans_keep_pass_order_and_legacy_spawn_trace() {
        use residency::{
            Change::{Lifted, Remove, Restored, Spawned},
            table::{
                EntityTable, MembershipAvailability, MembershipSnapshot, MembershipSourceError,
            },
        };
        use std::num::NonZeroU32;

        let owner = journal_owner();
        for order in [RestoreOrder::SurvivorsFirst, RestoreOrder::SpawnsFirst] {
            let journal = residency::Journal::default();
            let observer = journal.observe_structural_events();
            let table = EntityTable::new(journal.clone());
            let mut scratch = MembershipSnapshot::default();
            let mut list = JoinList::<Entity>::default();
            list.bind_residency(&journal, owner, |e| (e.value, e.join));
            list.push(entity(0));
            let original = list[0].join;
            let original_address = pending_address(owner, original);
            list.push(entity(0));
            let survivor = list[1].join;
            let original_stamp = list.stamp();
            let mut pass = list.lift();
            assert_eq!(pass.stamp().writes, original_stamp.writes + 1);
            assert_eq!(list.stamp().writes, 0);
            list.push(entity(0));
            let spawn = list[0].join;
            let spawn_address = pending_address(owner, spawn);
            let before = TEST_JOIN_ALLOCATIONS.get();
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert_eq!(
                view.availability(original_address, None),
                Ok(MembershipAvailability::Taken)
            );
            assert_eq!(
                view.availability(spawn_address, Some(spawn_address)),
                Ok(MembershipAvailability::Present)
            );

            let taken = pass.extract(original).unwrap();
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert_eq!(
                view.availability(original_address, None),
                Ok(MembershipAvailability::Taken)
            );
            list.restore(pass, order);
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert_eq!(
                view.availability(original_address, None),
                Ok(MembershipAvailability::Taken)
            );
            match order {
                RestoreOrder::SurvivorsFirst => {
                    assert_eq!(list.stamp().list, original_stamp.list);
                    assert_eq!(list.stamp().writes, original_stamp.writes + 3);
                }
                RestoreOrder::SpawnsFirst => assert_eq!(list.stamp().writes, 3),
            }

            let restored = match order {
                RestoreOrder::SurvivorsFirst => [survivor, spawn],
                RestoreOrder::SpawnsFirst => [spawn, survivor],
            };
            assert_eq!(
                list.iter().map(Joined::join_seq).collect::<Vec<_>>(),
                restored
            );

            list.put_back(0, taken);
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert_eq!(
                view.availability(original_address, None),
                Err(MembershipSourceError::Missing)
            );
            assert_eq!(
                list.iter().map(Joined::join_seq).collect::<Vec<_>>(),
                [original, restored[0], restored[1]]
            );
            let old = list.extract(spawn).unwrap();
            list.retire_extracted(0, old.join);
            assert!(
                table
                    .membership_snapshot(owner.dimension, &mut scratch)
                    .get(spawn_address)
                    .is_none()
            );
            assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before);
            assert_eq!(changes(&observer), [Lifted, Restored]);

            list.update(0, |e| e.value = 7);
            let stamp = list.stamp();
            list.id_assigned(0);
            let view = table.membership_snapshot(owner.dimension, &mut scratch);
            assert!(view.get(original_address).is_none());
            assert_eq!(
                view.by_id(NonZeroU32::new(7).unwrap()).unwrap().location,
                original_address.location
            );
            assert_eq!(list.stamp(), stamp);
            assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before);
            let assigned = key(&list[0]);
            drop(list);
            assert_eq!(changes(&observer), [Spawned(assigned), Remove(assigned)]);
        }
    }

    #[test]
    fn pending_slot_loans_replacement_and_discard_use_actual_body_metadata() {
        use residency::{
            Kind, Owner, Source,
            table::{
                EntityTable, Location, MembershipAddress, MembershipAvailability,
                MembershipSnapshot, MembershipSourceError,
            },
        };

        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let table = EntityTable::new(journal.clone());
        let mut scratch = MembershipSnapshot::default();
        let owner = Owner {
            kind: Kind::Hook,
            ..journal_owner()
        };
        let source = Source::Hook { caster: Some(3) };
        let mut slot = ResidentSlot::<Entity>::default();
        slot.replace(entity(0));
        let join = slot.as_ref().unwrap().join;
        let address = MembershipAddress::pending(Location {
            owner,
            join,
            source,
        });
        slot.bind_residency_specialized(
            &journal,
            owner,
            |e| (e.value, e.join),
            source,
            None,
            Some(|_| Some([1, 2, 3, 4])),
        );
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(
            view.get(address).unwrap().details.known_uuid,
            Some([1, 2, 3, 4])
        );
        slot.begin_loan();
        let body = slot.extract().unwrap();
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(
            view.availability(address, None),
            Ok(MembershipAvailability::Taken)
        );

        slot.put_back(body);
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(
            view.availability(address, None),
            Ok(MembershipAvailability::Taken)
        );
        slot.finish_loan();
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(
            view.availability(address, None),
            Err(MembershipSourceError::Missing)
        );
        assert_eq!(
            view.availability(address, Some(address)),
            Ok(MembershipAvailability::Present)
        );

        slot.replace(entity(0));
        let replacement = slot.as_ref().unwrap().join;
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert!(view.get(address).is_none());
        assert_eq!(
            view.by_owner_join(owner, replacement)
                .unwrap()
                .location
                .source,
            source
        );
        slot.discard();
        assert_eq!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .records()
                .count(),
            0
        );

        slot.replace(entity(0));
        let body = slot.extract().unwrap();
        slot.retire_extracted(0, body.join);
        assert_eq!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .records()
                .count(),
            0
        );
        let mut detached = ResidentSlot::default();
        detached.replace(entity(0));
        let body = detached.extract().unwrap();
        let address = MembershipAddress::pending(Location {
            owner,
            join: body.join,
            source,
        });
        slot.put_back(body);
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(
            view.get(address).unwrap().details.known_uuid,
            Some([1, 2, 3, 4])
        );
        slot.discard();
        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert!(events.is_empty());
    }

    #[test]
    fn pending_wrapper_promotion_publishes_the_dragon_and_all_parts() {
        use residency::{
            Change, Kind, Owner, Source,
            table::{EntityTable, MembershipSnapshot},
        };

        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let table = EntityTable::new(journal.clone());
        let mut scratch = MembershipSnapshot::default();
        let owner = Owner {
            kind: Kind::Dragon,
            ..journal_owner()
        };
        let parts = Owner {
            kind: Kind::DragonPart,
            ..owner
        };
        let mut slot = ResidentSlot::default();
        slot.bind_residency_specialized(
            &journal,
            owner,
            |e: &Entity| (e.value, e.join),
            Source::Ordinary,
            Some((Kind::DragonPart, 8, |_, offset| {
                Some([i32::from(offset); 4])
            })),
            None,
        );
        slot.replace(entity(0));
        let join = slot.as_ref().unwrap().join;
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(view.records().count(), 1);
        assert_eq!(view.by_owner_join(owner, join).unwrap().id, None);

        slot.as_mut().unwrap().value = 80;
        slot.id_assigned();
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(view.records().count(), 9);
        assert_eq!(
            view.by_owner_join(owner, join).unwrap().id.unwrap().get(),
            80
        );
        for offset in 0..8 {
            let part = view.by_part(parts, join, offset).unwrap();
            assert_eq!(part.id.unwrap().get(), 81 + u32::from(offset));
            assert_eq!(part.details.known_uuid, Some([i32::from(offset); 4]));
        }
        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert_eq!(events.len(), 9);
        for (index, event) in events.into_iter().enumerate() {
            let Change::Spawned(identity) = event.change else {
                panic!("unexpected event: {event:?}")
            };
            assert_eq!(event.owner, if index == 0 { owner } else { parts });
            assert_eq!(identity.id.get(), 80 + index as u32);
            assert_eq!(identity.join, join);
        }

        let mut list = ResidentList::default();
        let projectiles = Owner {
            kind: Kind::Projectile,
            ..owner
        };
        list.bind_residency(&journal, projectiles, |e: &Entity| (e.value, e.join));
        list.push(entity(0));
        let pending = list[0].join;
        assert!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .by_owner_join(projectiles, pending)
                .is_some()
        );
        list.clear();
        assert!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .by_owner_join(projectiles, pending)
                .is_none()
        );
        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert!(events.is_empty());
    }

    #[test]
    fn pending_member_preserves_legacy_binding_results_and_generations() {
        use residency::{
            Change::{Install, Remove},
            Event, Kind, Owner, Source,
            member::Member,
            table::{
                EntityTable, Location, MembershipAddress, MembershipAvailability,
                MembershipSnapshot, MembershipSourceError,
            },
        };

        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let table = EntityTable::new(journal.clone());
        let mut scratch = MembershipSnapshot::default();
        let owner = Owner {
            kind: Kind::Player,
            ..journal_owner()
        };
        let uuid = Some([1, 2, 3, 4]);
        let mut member = Member::default();
        let join = member.join();
        let before = TEST_JOIN_ALLOCATIONS.get();
        let location = Location {
            owner,
            join,
            source: Source::LocalPlayer,
        };
        let address = MembershipAddress::pending(location);
        assert!(!member.bind(&journal, owner, 0, location.source, uuid));
        assert!(!member.bind(&journal, owner, 0, location.source, uuid));
        assert_eq!(member.identity(), None);
        assert_eq!(member.location(), None);
        member.extract();
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert_eq!(view.get(address).unwrap().details.known_uuid, uuid);
        assert_eq!(
            view.availability(address, None),
            Ok(MembershipAvailability::Taken)
        );
        member.put_back();
        assert_eq!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .availability(address, None),
            Err(MembershipSourceError::Missing)
        );

        let fresh_journal = residency::Journal::default();
        let fresh_table = EntityTable::new(fresh_journal.clone());
        member.rebind(&fresh_journal);
        assert!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .get(address)
                .is_none()
        );
        assert_eq!(
            fresh_table
                .membership_snapshot(owner.dimension, &mut scratch)
                .get(address)
                .unwrap()
                .details
                .known_uuid,
            uuid
        );
        member.rebind(&journal);

        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert!(events.is_empty());
        assert!(member.bind(&journal, owner, 7, location.source, uuid));
        assert_eq!(member.location(), Some(location));
        assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before);
        let assigned = residency::Identity::new(7, join)
            .unwrap()
            .at_source(location.source)
            .with_known_uuid(uuid);
        assert_eq!(member.identity(), Some(assigned));
        let view = table.membership_snapshot(owner.dimension, &mut scratch);
        assert!(view.get(address).is_none());
        assert_eq!(view.by_id(assigned.id).unwrap().location, location);

        assert!(!member.bind(&journal, owner, 0, location.source, uuid));
        assert_ne!(member.join(), join);
        assert_eq!(TEST_JOIN_ALLOCATIONS.get(), before + 1);
        let replacement = member.join();
        assert!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .by_owner_join(owner, replacement)
                .is_some()
        );
        drop(member);
        assert_eq!(
            table
                .membership_snapshot(owner.dimension, &mut scratch)
                .records()
                .count(),
            0
        );
        observer.drain_into(&mut events);
        assert_eq!(
            events,
            [
                Event {
                    owner,
                    change: Install(assigned)
                },
                Event {
                    owner,
                    change: Remove(assigned)
                }
            ]
        );
    }

    #[test]
    fn journal_owned_pass_handoff_closes_each_lift_exactly_once() {
        use residency::Change::{Lifted, Restored};
        let (mut list, journal) = journal_list();
        let original: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        let mut pass = list.lift();
        list.restore(pass.take_owned_pass(), RestoreOrder::SurvivorsFirst);
        assert!(pass.is_empty());
        let next = list.lift();
        list.restore(next, RestoreOrder::SurvivorsFirst);
        drop(pass);
        assert_eq!(list.iter().map(key).collect::<Vec<_>>(), original);
        assert_eq!(changes(&journal), [Lifted, Restored, Lifted, Restored]);
    }

    #[test]
    fn journal_records_every_permanent_list_operation_and_only_removed_owners() {
        use residency::Change::{Install, Remove};
        let (mut list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        assert_eq!(
            changes(&journal),
            keys.iter().copied().map(Install).collect::<Vec<_>>()
        );
        list.insert(1, entity(4));
        let inserted = key(&list[1]);
        assert_eq!(list.remove(1).value, 4);
        assert_eq!(list.swap_remove(1).value, 2);
        assert_eq!(list.pop().unwrap().value, 3);
        list.truncate(100);
        list.clear();
        assert!(list.pop().is_none());
        assert_eq!(
            changes(&journal),
            [
                Install(inserted),
                Remove(inserted),
                Remove(keys[1]),
                Remove(keys[2]),
                Remove(keys[0])
            ]
        );
        list.extend((5..=8).map(entity));
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        list.retain_mut(|e| e.value != 6);
        assert_eq!(list.extract_if(|e| e.value == 7).next().unwrap().value, 7);
        drop(list.drain(..1));
        list.retain(|_| false);
        assert!(list.is_empty());
        assert_eq!(
            changes(&journal),
            [
                Remove(keys[1]),
                Remove(keys[2]),
                Remove(keys[0]),
                Remove(keys[3])
            ]
        );
        list.push(entity(9));
        let last = key(&list[0]);
        assert_eq!(list.into_iter().next().unwrap().value, 9);
        assert_eq!(changes(&journal), [Install(last), Remove(last)]);
        let (list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        drop(list);
        assert_eq!(
            changes(&journal),
            keys.into_iter().map(Remove).collect::<Vec<_>>()
        );
        for id in [0, 7] {
            let mut list = JoinList::default();
            list.push(entity(id));
            list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
            let expected: Vec<_> = residency::Identity::new(id, list[0].join)
                .map(Remove)
                .into_iter()
                .collect();
            changes(&journal);
            list.retain_mut(|e| {
                e.value = 70;
                e.join = JoinSeq::next();
                false
            });
            assert_eq!(changes(&journal), expected);
        }
    }

    #[test]
    fn lazy_mutable_extraction_keeps_unvisited_rows_and_original_identity() {
        let (mut list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        let mut visited = Vec::new();
        {
            let mut extracted = list.extract_if_mut(|row| {
                visited.push(row.value);
                row.value += 10;
                row.join = JoinSeq::next();
                true
            });
            assert_eq!(extracted.next().unwrap().value, 11);
        }
        assert_eq!(visited, [1]);
        assert_eq!(changes(&journal), [residency::Change::Remove(keys[0])]);
        assert_eq!(list.iter().map(key).collect::<Vec<_>>(), keys[1..]);
    }

    #[test]
    fn lazy_mutable_extraction_panics_without_retiring_current_edits() {
        let (mut list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut iter = list.extract_if_mut(|row| {
                let value = row.value;
                row.value += 10;
                // Binding access during a predicate must not hold a journal lock.
                assert!(changes(&journal).is_empty());
                assert_ne!(value, 2, "predicate panic");
                true
            });
            assert_eq!(iter.next().unwrap().value, 11);
            assert_eq!(changes(&journal), [residency::Change::Remove(keys[0])]);
            iter.next();
        }));
        assert!(panic.is_err());
        assert!(changes(&journal).is_empty());
        assert_eq!(
            list.iter().map(|row| row.join).collect::<Vec<_>>(),
            keys[1..].iter().map(|key| key.join).collect::<Vec<_>>()
        );
        assert_eq!(
            list.iter().map(|row| row.value).collect::<Vec<_>>(),
            [12, 3]
        );
    }

    #[test]
    fn journal_panicking_extract_if_keeps_events_and_survivors_in_sync() {
        let (mut list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            list.extract_if(|e| {
                assert_ne!(e.value, 2, "predicate panic");
                true
            });
        }));
        assert!(result.is_err());
        assert_eq!(changes(&journal), [residency::Change::Remove(keys[0])]);
        assert_eq!(list.iter().map(key).collect::<Vec<_>>(), keys[1..]);
    }

    #[test]
    fn journal_forgotten_drain_preserves_the_undrained_owner() {
        let (mut list, journal) = journal_list();
        list.truncate(1);
        let survivor = key(&list[0]);
        changes(&journal);
        std::mem::forget(list.drain(0..0));
        assert_eq!(list.iter().map(key).collect::<Vec<_>>(), [survivor]);
        assert!(changes(&journal).is_empty());
    }

    #[test]
    fn journal_forgotten_extract_if_preserves_the_unselected_owner() {
        let (mut list, journal) = journal_list();
        list.truncate(1);
        let survivor = key(&list[0]);
        changes(&journal);
        std::mem::forget(list.extract_if(|_| false));
        assert_eq!(list.iter().map(key).collect::<Vec<_>>(), [survivor]);
        assert!(changes(&journal).is_empty());
    }

    #[test]
    fn journal_extraction_has_distinct_put_back_and_retirement_terminals() {
        use residency::Change::{Extract, PutBack, Remove};
        let (mut list, journal) = journal_list();
        let keys: Vec<_> = list.iter().map(key).collect();
        changes(&journal);
        let first = list.extract(keys[0].join).unwrap();
        assert_eq!(list.locate(keys[0].join), None);
        list.put_back(0, first);
        assert_eq!(
            snapshot(&list).iter().map(|e| e.0).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        let _ = list.extract(keys[1].join).unwrap();
        list.retire_extracted(2, keys[1].join);
        assert_eq!(
            changes(&journal),
            [
                Extract(keys[0]),
                PutBack(keys[0]),
                Extract(keys[1]),
                Remove(keys[1])
            ]
        );
        assert_eq!(list.locate(keys[1].join), None);
    }

    #[test]
    fn journal_lift_and_both_restore_orders_never_reinstall_survivors() {
        use residency::Change::{Install, Lifted, Remove, Restored};
        for (order, expected) in [
            (RestoreOrder::SurvivorsFirst, [1, 3, 4]),
            (RestoreOrder::SpawnsFirst, [4, 1, 3]),
        ] {
            let (mut list, journal) = journal_list();
            let removed = key(&list[1]);
            changes(&journal);
            let mut taken = list.lift();
            list.push(entity(4));
            let spawned = key(&list[0]);
            let _ = taken.remove(1);
            list.restore(taken, order);
            assert_eq!(
                changes(&journal),
                [Lifted, Install(spawned), Remove(removed), Restored]
            );
            assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn journal_restore_admits_an_unbound_batch_without_reinstalling_the_spawn_buffer() {
        use residency::Change::Install;
        for (order, expected) in [
            (RestoreOrder::SurvivorsFirst, [4, 5, 1, 2, 3]),
            (RestoreOrder::SpawnsFirst, [1, 2, 3, 4, 5]),
        ] {
            let (mut list, journal) = journal_list();
            changes(&journal);
            let staged: JoinList<_> = (4..=5).map(entity).collect();
            let admitted: Vec<_> = staged.iter().map(key).collect();
            list.restore(staged, order);
            assert_eq!(
                changes(&journal),
                [Install(admitted[0]), Install(admitted[1])]
            );
            assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn journal_unbound_admission_preserves_an_enclosing_lift() {
        use residency::Change::{Install, Lifted, Restored};
        for order in [RestoreOrder::SurvivorsFirst, RestoreOrder::SpawnsFirst] {
            let (mut list, journal) = journal_list();
            let original = snapshot(&list);
            changes(&journal);
            let outer = list.lift();
            assert_eq!(changes(&journal), [Lifted]);
            let staged: JoinList<_> = [entity(4)].into_iter().collect();
            let admitted = key(&staged[0]);
            list.restore(staged, order);
            assert_eq!(changes(&journal), [Install(admitted)]);
            assert_eq!(list.locate(original[0].1), None);
            assert_eq!(snapshot(&outer), original);
            let inner = list.lift();
            list.restore(inner, order);
            assert_eq!(changes(&journal), [Lifted, Restored]);
            list.restore(outer, order);
            assert_eq!(changes(&journal), [Restored]);
            let mut expected = original;
            let added = (admitted.id.get(), admitted.join);
            match order {
                RestoreOrder::SurvivorsFirst => expected.push(added),
                RestoreOrder::SpawnsFirst => expected.insert(0, added),
            }
            assert_eq!(snapshot(&list), expected);
        }
    }

    #[test]
    fn journal_snapshots_are_detached_and_delayed_ids_install_only_after_assignment() {
        use residency::Change::{Remove, Spawned};
        let (mut list, journal) = journal_list();
        changes(&journal);
        let mut snapshot = list.clone();
        snapshot.clear();
        snapshot.push(entity(99));
        drop(snapshot.into_iter());
        assert!(changes(&journal).is_empty());
        list.clear();
        changes(&journal);
        list.push(entity(0));
        let join = list[0].join;
        assert!(changes(&journal).is_empty());
        list.update(0, |e| e.value = 7);
        list.id_assigned(0);
        let assigned = residency::Identity::new(7, join).unwrap();
        list.clear();
        assert_eq!(changes(&journal), [Spawned(assigned), Remove(assigned)]);
    }

    #[test]
    fn journal_epoch_rebind_reinstalls_live_members_and_updates_the_producer() {
        use residency::Change::Install;
        let (mut list, mut journal) = journal_list();
        let stale = journal.clone();
        journal.reset_epoch();
        list.push(entity(4));
        assert!(changes(&journal).is_empty());
        assert!(changes(&stale).is_empty());
        let keys: Vec<_> = list.iter().map(key).collect();
        list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        assert_eq!(
            changes(&journal),
            keys.into_iter().map(Install).collect::<Vec<_>>()
        );
        assert!(changes(&stale).is_empty());
        list.push(entity(5));
        assert_eq!(changes(&journal), [Install(key(&list[4]))]);
    }

    #[test]
    fn list_and_slot_publish_removals_before_dropping_owners() {
        use residency::Change::Remove;
        use std::rc::Rc;

        struct Owner {
            id: u32,
            join: JoinSeq,
            journal: residency::Journal,
            on_drop: Rc<std::cell::RefCell<Vec<(u32, Vec<residency::Change>)>>>,
        }
        impl Joined for Owner {
            fn join_seq(&self) -> JoinSeq {
                self.join
            }
            fn set_join_seq(&mut self, join: JoinSeq) {
                self.join = join;
            }
        }
        impl Drop for Owner {
            fn drop(&mut self) {
                self.on_drop
                    .borrow_mut()
                    .push((self.id, changes(&self.journal)));
            }
        }
        let journal = residency::Journal::default();
        let on_drop = Rc::new(std::cell::RefCell::new(Vec::new()));
        let owner = |id| Owner {
            id,
            join: JoinSeq::UNJOINED,
            journal: journal.clone(),
            on_drop: on_drop.clone(),
        };

        let mut list = JoinList::<Owner>::default();
        list.bind_residency(&journal, journal_owner(), |row| (row.id, row.join));
        list.push(owner(1));
        list.push(owner(2));
        let first = residency::Identity::new(1, list[0].join).unwrap();
        let second = residency::Identity::new(2, list[1].join).unwrap();
        changes(&journal);
        drop(list);
        // Whichever owner drops first, both removals are already published, in list order, and
        // the second owner finds nothing left.
        {
            let drops = on_drop.borrow();
            assert_eq!(drops.len(), 2);
            assert_eq!(drops[0].1, [Remove(first), Remove(second)]);
            assert!(drops[1].1.is_empty());
            let mut ids = [drops[0].0, drops[1].0];
            ids.sort_unstable();
            assert_eq!(ids, [1, 2]);
        }

        on_drop.borrow_mut().clear();
        let mut slot = ResidentSlot::default();
        slot.bind_residency(&journal, journal_owner(), |row: &Owner| (row.id, row.join));
        assert!(slot.install(owner(3)).is_ok());
        let third = residency::Identity::new(3, slot.as_ref().unwrap().join).unwrap();
        changes(&journal);
        drop(slot);
        assert_eq!(*on_drop.borrow(), [(3, vec![Remove(third)])]);
    }

    #[test]
    fn journal_singleton_replacement_and_extraction_have_distinct_terminals() {
        use residency::Change::{Extract, Install, PutBack, Remove};
        let journal = residency::Journal::default();
        let mut slot = super::ResidentSlot::default();
        slot.bind_residency(&journal, journal_owner(), |e: &Entity| (e.value, e.join));
        slot.install(entity(1)).unwrap();
        let first = key(slot.as_ref().unwrap());
        assert!(!slot.install(entity(99)).unwrap_err().join.is_joined());
        assert_eq!(changes(&journal), [Install(first)]);
        let held = slot.extract().unwrap();
        assert_eq!(slot.locate(first.join), None);
        slot.replace(entity(2));
        let nested = key(slot.as_ref().unwrap());
        slot.put_back(held);
        assert_eq!(key(slot.as_ref().unwrap()), first);
        assert_eq!(
            changes(&journal),
            [
                Extract(first),
                Install(nested),
                Remove(nested),
                PutBack(first)
            ]
        );
        slot.replace(entity(4));
        let replacement = key(slot.as_ref().unwrap());
        assert_eq!(changes(&journal), [Remove(first), Install(replacement)]);
        assert_eq!(slot.locate(first.join), None);
        let _ = slot.extract().unwrap();
        slot.retire_extracted(4, replacement.join);
        slot.discard();
        assert_eq!(
            changes(&journal),
            [Extract(replacement), Remove(replacement)]
        );
        slot.replace(entity(3));
        let last = key(slot.as_ref().unwrap());
        assert_eq!(changes(&journal), [Install(last)]);
        drop(slot);
        assert_eq!(changes(&journal), [Remove(last)]);
    }

    #[test]
    fn journal_singleton_delayed_id_and_rebind_report_the_actual_owner() {
        use residency::{
            Change::{Install, Remove},
            Event, Kind, Owner,
        };
        let journal = residency::Journal::default();
        let home = Owner {
            kind: Kind::Dragon,
            ..journal_owner()
        };
        let away = Owner {
            dimension: mod_api::DimensionKey::NETHER,
            ..home
        };
        let mut slot = super::ResidentSlot::default();
        slot.replace(entity(0));
        slot.bind_residency(&journal, home, |e| (e.value, e.join));
        assert!(changes(&journal).is_empty());
        let join = slot.as_ref().unwrap().join;
        slot.as_mut().unwrap().value = 7;
        slot.id_assigned();
        let identity = residency::Identity::new(7, join).unwrap();
        let mut events = Vec::new();
        journal.drain_into(&mut events);
        assert_eq!(
            events,
            [Event {
                owner: home,
                change: residency::Change::Spawned(identity)
            }]
        );
        events.clear();
        slot.bind_residency(&journal, away, |e| (e.value, e.join));
        journal.drain_into(&mut events);
        assert_eq!(
            events,
            [
                Event {
                    owner: home,
                    change: Remove(identity)
                },
                Event {
                    owner: away,
                    change: Install(identity)
                }
            ]
        );
        events.clear();
        slot.discard();
        drop(slot);
        journal.drain_into(&mut events);
        assert_eq!(
            events,
            [Event {
                owner: away,
                change: Remove(identity)
            }]
        );
    }

    #[test]
    fn journal_resident_wrapper_shares_lift_and_delayed_assignment_protocol() {
        use residency::Change::{Install, Lifted, Remove, Restored};
        let journal = residency::Journal::default();
        let mut list: super::ResidentList<_> = (1..=2).map(entity).collect();
        list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        let original: Vec<_> = list.iter().map(key).collect();
        assert_eq!(
            changes(&journal),
            original.into_iter().map(Install).collect::<Vec<_>>()
        );
        let taken = list.lift();
        list.push(entity(3));
        let spawned = key(&list[0]);
        list.restore(taken, super::RestoreOrder::SurvivorsFirst);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(changes(&journal), [Lifted, Install(spawned), Restored]);
        list.clear();
        changes(&journal);
        list.push(entity(0));
        let join = list[0].join;
        list.update(0, |e| e.value = 7);
        list.id_assigned(0);
        list.clear();
        let assigned = residency::Identity::new(7, join).unwrap();
        assert_eq!(
            changes(&journal),
            [residency::Change::Spawned(assigned), Remove(assigned)]
        );
    }

    const SINGLETON_OWNER: residency::Owner = residency::Owner {
        dimension: mod_api::DimensionKey::OVERWORLD,
        kind: residency::Kind::Dragon,
    };

    fn slot_lookup(
        table: &mut residency::table::EntityTable,
        slot: &super::ResidentSlot<Entity>,
        id: u32,
    ) -> residency::table::EntityLookup<u32> {
        table.entity_lookup(&SINGLETON_OWNER.dimension, id, |at| {
            if at.owner != SINGLETON_OWNER {
                return None;
            }
            slot.locate(at.join).map(|_| {
                let entity = slot.as_ref().unwrap();
                residency::table::SourceEntity {
                    id: entity.value,
                    value: entity.value,
                }
            })
        })
    }

    #[test]
    fn journal_singleton_table_keeps_extraction_and_intervening_replacement_distinct() {
        use residency::table::{EntityLookup, EntityTable};
        let journal = residency::Journal::default();
        let mut table = EntityTable::new(journal.clone());
        let mut slot = super::ResidentSlot::default();
        slot.bind_residency(&journal, SINGLETON_OWNER, |e: &Entity| (e.value, e.join));
        slot.replace(entity(7));
        assert!(matches!(
            slot_lookup(&mut table, &slot, 7),
            EntityLookup::Found { value: 7, .. }
        ));
        let held = slot.extract().unwrap();
        assert_eq!(slot_lookup(&mut table, &slot, 7), EntityLookup::Taken);
        slot.replace(entity(8));
        assert!(matches!(
            slot_lookup(&mut table, &slot, 8),
            EntityLookup::Found { value: 8, .. }
        ));
        slot.put_back(held);
        assert_eq!(slot_lookup(&mut table, &slot, 8), EntityLookup::Missing);
        assert!(matches!(
            slot_lookup(&mut table, &slot, 7),
            EntityLookup::Found { value: 7, .. }
        ));
        slot.discard();
        assert_eq!(slot_lookup(&mut table, &slot, 7), EntityLookup::Missing);
        table.end_tick().unwrap();
    }

    #[test]
    fn journal_singleton_epoch_rebind_replaces_the_retired_producer() {
        use residency::table::{EntityLookup, EntityTable};
        let journal = residency::Journal::default();
        let mut table = EntityTable::new(journal.clone());
        let mut slot = super::ResidentSlot::default();
        slot.bind_residency(&journal, SINGLETON_OWNER, |e: &Entity| (e.value, e.join));
        slot.replace(entity(7));
        assert!(matches!(
            slot_lookup(&mut table, &slot, 7),
            EntityLookup::Found { .. }
        ));
        table.reset();
        slot.replace(entity(8));
        assert_eq!(slot_lookup(&mut table, &slot, 8), EntityLookup::Missing);
        let join = slot.as_ref().unwrap().join;
        slot.bind_residency(&table.producer(), SINGLETON_OWNER, |e| (e.value, e.join));
        assert_eq!(slot.as_ref().unwrap().join, join);
        assert!(matches!(
            slot_lookup(&mut table, &slot, 8),
            EntityLookup::Found { value: 8, .. }
        ));
        slot.replace(entity(9));
        assert_eq!(slot_lookup(&mut table, &slot, 8), EntityLookup::Missing);
        assert!(matches!(
            slot_lookup(&mut table, &slot, 9),
            EntityLookup::Found { value: 9, .. }
        ));
        assert!(changes(&journal).is_empty());
        table.end_tick().unwrap();
    }

    #[test]
    fn journal_same_owner_transfer_between_games_updates_both_sinks() {
        use residency::Change::{Install, Remove};
        let (mut source, old_journal) = journal_list();
        let keys: Vec<_> = source.iter().map(key).collect();
        changes(&old_journal);
        let new_journal = residency::Journal::default();
        let mut target = JoinList::default();
        target.bind_residency(&new_journal, journal_owner(), |e: &Entity| {
            (e.value, e.join)
        });
        target.append(&mut source);
        assert!(source.is_empty());
        assert_eq!(target.iter().map(key).collect::<Vec<_>>(), keys);
        assert_eq!(
            changes(&old_journal),
            keys.iter().copied().map(Remove).collect::<Vec<_>>()
        );
        assert_eq!(
            changes(&new_journal),
            keys.into_iter().map(Install).collect::<Vec<_>>()
        );
    }

    #[test]
    fn journal_batch_transfer_changes_dimension_without_changing_identity() {
        use residency::{
            Change::{Install, Remove},
            Event, Kind, Owner,
        };
        let (mut source, journal) = journal_list();
        let keys: Vec<_> = source.iter().map(key).collect();
        changes(&journal);
        let destination = Owner {
            dimension: mod_api::DimensionKey::NETHER,
            kind: Kind::Other,
        };
        let mut target = JoinList::default();
        target.bind_residency(&journal, destination, |e: &Entity| (e.value, e.join));
        target.append(&mut source);
        assert!(source.is_empty());
        assert_eq!(target.iter().map(key).collect::<Vec<_>>(), keys);
        let expected: Vec<_> = keys
            .iter()
            .map(|&k| Event {
                owner: journal_owner(),
                change: Remove(k),
            })
            .chain(keys.iter().map(|&k| Event {
                owner: destination,
                change: Install(k),
            }))
            .collect();
        let mut events = Vec::new();
        journal.drain_into(&mut events);
        assert_eq!(events, expected);
        // Opening/resetting a level may rebind retained storage to its dimension.
        target.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        let expected: Vec<_> = keys
            .iter()
            .map(|&k| Event {
                owner: destination,
                change: Remove(k),
            })
            .chain(keys.iter().map(|&k| Event {
                owner: journal_owner(),
                change: Install(k),
            }))
            .collect();
        events.clear();
        journal.drain_into(&mut events);
        assert_eq!(events, expected);
        assert_eq!(target.iter().map(key).collect::<Vec<_>>(), keys);
    }

    #[test]
    fn lift_restore_order_with_spawns_and_unwind_preserves_unbalanced_contract() {
        use residency::Change::{Install, Lifted, Remove, Restored};
        use residency::table::{EntityLookup, EntityTable, SourceEntity, UnbalancedPass};
        for (order, expected) in [
            (RestoreOrder::SurvivorsFirst, [1, 3, 99]),
            (RestoreOrder::SpawnsFirst, [99, 1, 3]),
        ] {
            let (mut list, journal) = journal_list();
            let sink = visibility::Visibility::default();
            list.bind_visibility(&sink);
            changes(&journal);
            let removed = key(&list[1]);

            let mut taken = list.lift();
            assert!(!sink.settled());
            let _ = taken.remove(1);
            list.push(entity(99));
            let spawned = key(&list[0]);
            list.restore(taken, order);
            assert!(sink.settled());

            assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), expected);
            assert_eq!(
                changes(&journal),
                [Lifted, Remove(removed), Install(spawned), Restored]
            );
        }

        let journal = residency::Journal::default();
        let mut table = EntityTable::new(journal.clone());
        let sink = visibility::Visibility::default();
        let mut list: JoinList<_> = (1..=2).map(entity).collect();
        list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        list.bind_visibility(&sink);
        let keys: Vec<_> = list.iter().map(key).collect();
        let mut settled_during = None;
        let mut before_remove = None;
        let mut after_remove = None;
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut taken = list.lift();
            settled_during = Some(sink.settled());
            before_remove = Some(table.entity_lookup(&journal_owner().dimension, 1, |_| None));
            let _ = taken.remove(0);
            after_remove = Some(table.entity_lookup(&journal_owner().dimension, 1, |_| None));
            panic!("lifted pass panic");
        }));
        let payload = panicked.expect_err("lifted pass must unwind");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"lifted pass panic"));
        assert_eq!(settled_during, Some(false));
        assert_eq!(before_remove, Some(EntityLookup::<u32>::Taken));
        assert_eq!(after_remove, Some(EntityLookup::<u32>::Missing));
        assert!(sink.settled());
        assert!(list.is_empty());
        assert_eq!(
            table.entity_lookup(&journal_owner().dimension, keys[1].id.get(), |at| {
                list.locate(at.join).map(|i| SourceEntity {
                    id: list[i].value,
                    value: list[i].value,
                })
            }),
            EntityLookup::Missing
        );
        let end_tick = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| table.end_tick()));
        assert_eq!(end_tick.is_err(), cfg!(debug_assertions));
        if let Ok(result) = end_tick {
            assert_eq!(
                result,
                Err(UnbalancedPass {
                    extractions: 0,
                    lifts: 1
                })
            );
        }
        table.end_tick().unwrap();

        let r_journal = residency::Journal::default();
        let r_sink = visibility::Visibility::default();
        let mut r_list: ResidentList<_> = (1..=2).map(entity).collect();
        r_list.bind_residency(&r_journal, journal_owner(), |e| (e.value, e.join));
        r_list.bind_visibility(&r_sink);
        changes(&r_journal);
        let taken = r_list.lift();
        assert!(!r_sink.settled());
        r_list.push(entity(9));
        let spawned = key(&r_list[0]);
        r_list.restore(taken, RestoreOrder::SpawnsFirst);
        assert!(r_sink.settled());
        assert_eq!(
            r_list.iter().map(|e| e.value).collect::<Vec<_>>(),
            [9, 1, 2]
        );
        assert_eq!(changes(&r_journal), [Lifted, Install(spawned), Restored]);
    }

    #[test]
    fn extraction_lease_and_reposition_match_raw_protocol() {
        use residency::Change::{Extract, PutBack, Remove};
        use residency::table::{EntityLookup, EntityTable, SourceEntity};
        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let sink = visibility::Visibility::default();
        let mut table = EntityTable::new(journal.clone());
        let mut list: JoinList<_> = (1..=3).map(entity).collect();
        list.bind_residency(&journal, journal_owner(), |e| (e.value, e.join));
        list.bind_visibility(&sink);
        let keys: Vec<_> = list.iter().map(key).collect();
        let mut discard = Vec::new();
        observer.drain_into(&mut discard);

        let lease = list.extraction_lease();
        assert!(!sink.settled());
        let writes_before = list.stamp().writes;
        let taken = list.extract(keys[0].join).unwrap();
        assert_eq!(list.stamp().writes, writes_before + 1);
        assert_eq!(
            table.entity_lookup(&journal_owner().dimension, 1, |at| {
                list.locate(at.join).map(|i| SourceEntity {
                    id: list[i].value,
                    value: list[i].value,
                })
            }),
            EntityLookup::Taken
        );
        list.put_back(0, taken);
        assert_eq!(list.stamp().writes, writes_before + 2);
        drop(lease);
        assert!(sink.settled());

        let unbound: JoinList<Entity> = JoinList::default();
        drop(unbound.extraction_lease());

        let writes_before = list.stamp().writes;
        assert!(list.reposition_to_end(keys[0].join));
        assert_eq!(list.stamp().writes, writes_before + 2);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [2, 3, 1]);
        assert!(!list.reposition_to_end(JoinSeq::UNJOINED));
        assert_eq!(list.stamp().writes, writes_before + 3);

        let writes_before = list.stamp().writes;
        let _retired = list.extract(keys[1].join).unwrap();
        assert_eq!(list.stamp().writes, writes_before + 1);
        list.retire_extracted(2, keys[1].join);
        assert_eq!(list.stamp().writes, writes_before + 1);
        assert_eq!(
            table.entity_lookup(&journal_owner().dimension, 2, |_| None),
            EntityLookup::<u32>::Missing
        );
        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert_eq!(
            events.into_iter().map(|e| e.change).collect::<Vec<_>>(),
            [
                Extract(keys[0]),
                PutBack(keys[0]),
                Extract(keys[0]),
                PutBack(keys[0]),
                Extract(keys[1]),
                Remove(keys[1]),
            ]
        );
        table.end_tick().unwrap();
    }

    #[test]
    fn slot_swap_in_loan_and_member_preserve_guest_turn_marker_order() {
        use residency::Change::{Extract, PutBack};
        use residency::table::{EntityLookup, EntityTable, SourceEntity};
        use residency::{Kind, Owner, Source};
        let journal = residency::Journal::default();
        let observer = journal.observe_structural_events();
        let mut table = EntityTable::new(journal.clone());
        let dim = mod_api::DimensionKey::OVERWORLD;
        let player_owner = Owner {
            dimension: dim,
            kind: Kind::Player,
        };
        let hook_owner = Owner {
            dimension: dim,
            kind: Kind::Hook,
        };
        let mut outer_actor = residency::member::Member::default();
        outer_actor.bind(&journal, player_owner, 1, Source::LocalPlayer, None);
        let mut guest_actor = residency::member::Member::default();
        guest_actor.bind(&journal, player_owner, 2, Source::Guest(7), None);

        let mut active_hook = ResidentSlot::default();
        active_hook.bind_residency_specialized(
            &journal,
            hook_owner,
            |e: &Entity| (e.value, e.join),
            Source::Hook { caster: None },
            None,
            None,
        );
        active_hook.replace(entity(11));

        let mut guest_hook = ResidentSlot::default();
        guest_hook.bind_residency_specialized(
            &journal,
            hook_owner,
            |e: &Entity| (e.value, e.join),
            Source::Hook { caster: Some(7) },
            None,
            None,
        );
        guest_hook.replace(entity(12));

        let outer_id = outer_actor.identity().unwrap();
        let guest_id = guest_actor.identity().unwrap();
        let outer_hook_id =
            key(active_hook.as_ref().unwrap()).at_source(Source::Hook { caster: None });
        let guest_hook_id =
            key(guest_hook.as_ref().unwrap()).at_source(Source::Hook { caster: Some(7) });
        table.drain();
        let mut discard = Vec::new();
        observer.drain_into(&mut discard);

        // Entry bracket in turns_server.rs order.
        guest_actor.extract();
        guest_hook.begin_loan();
        outer_actor.extract();
        active_hook.swap_in_loan(&mut guest_hook);
        guest_actor.put_back();
        active_hook.finish_loan();

        // Mid-loan handle states: guest actor/hook Found, outer actor/hook Taken.
        assert!(matches!(
            table.entity_lookup(&dim, 2, |at| {
                (at.join == guest_actor.join()).then_some(SourceEntity { id: 2, value: 2 })
            }),
            EntityLookup::Found { value: 2, .. }
        ));
        assert!(matches!(
            table.entity_lookup(&dim, 12, |at| {
                active_hook
                    .locate(at.join)
                    .map(|_| SourceEntity { id: 12, value: 12 })
            }),
            EntityLookup::Found { value: 12, .. }
        ));
        assert_eq!(
            table.entity_lookup(&dim, 1, |_| None),
            EntityLookup::<u32>::Taken
        );
        assert_eq!(
            table.entity_lookup(&dim, 11, |at| {
                active_hook
                    .locate(at.join)
                    .map(|_| SourceEntity { id: 11, value: 11 })
            }),
            EntityLookup::Taken
        );

        // Exit bracket in turns_server.rs order.
        guest_actor.extract();
        active_hook.begin_loan();
        std::mem::swap(&mut active_hook, &mut guest_hook);
        guest_actor.put_back();
        guest_hook.finish_loan();
        outer_actor.put_back();
        active_hook.finish_loan();

        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert_eq!(
            events.into_iter().map(|e| e.change).collect::<Vec<_>>(),
            [
                Extract(guest_id),
                Extract(guest_hook_id),
                Extract(outer_id),
                Extract(outer_hook_id),
                PutBack(guest_id),
                PutBack(guest_hook_id),
                Extract(guest_id),
                Extract(guest_hook_id),
                PutBack(guest_id),
                PutBack(guest_hook_id),
                PutBack(outer_id),
                PutBack(outer_hook_id),
            ]
        );
        table.end_tick().unwrap();
    }
}

#[cfg(test)]
mod resident_tests {
    use super::{JoinSeq, Joined, ResidentList, ResidentSlot};

    #[derive(Clone, Debug)]
    struct Numbered {
        value: i32,
        join: JoinSeq,
    }
    impl Numbered {
        fn new(value: i32) -> Self {
            Self {
                value,
                join: JoinSeq::UNJOINED,
            }
        }
    }
    crate::impl_joined!(Numbered);

    use std::{cell::Cell, rc::Rc};

    #[test]
    fn joined_lift_leaves_a_spawn_buffer_and_keeps_the_original_numbers() {
        fn check<const DIRECT: bool>() {
            let mut owners: super::JoinList<_, DIRECT> = (1..=2).map(Numbered::new).collect();
            let joins: Vec<_> = owners.iter().map(Joined::join_seq).collect();
            let taken = owners.lift();
            assert!(owners.is_empty());
            assert_eq!(taken.iter().map(|e| e.value).collect::<Vec<_>>(), [1, 2]);
            owners.push(Numbered::new(3));
            let spawned = owners[0].join;
            assert!(spawned > joins[1]);
            owners.restore(taken, super::RestoreOrder::SurvivorsFirst);
            assert_eq!(
                owners.iter().map(|e| e.value).collect::<Vec<_>>(),
                [1, 2, 3]
            );
            for (index, join) in joins.into_iter().chain([spawned]).enumerate() {
                assert_eq!(owners.locate(join), Some(index));
            }
        }
        check::<true>();
        check::<false>();
    }

    #[test]
    fn restore_respects_both_pass_orders_with_and_without_spawns() {
        for (order, expected) in [
            (super::RestoreOrder::SurvivorsFirst, [1, 2, 3]),
            (super::RestoreOrder::SpawnsFirst, [3, 1, 2]),
        ] {
            let mut owners: super::JoinList<_> = (1..=2).map(Numbered::new).collect();
            let joins: Vec<_> = owners.iter().map(Joined::join_seq).collect();
            let taken = owners.lift();
            owners.push(Numbered::new(3));
            owners.restore(taken, order);
            assert_eq!(owners.iter().map(|e| e.value).collect::<Vec<_>>(), expected);
            for join in joins {
                assert!(owners.locate(join).is_some());
            }
            let taken = owners.lift();
            owners.restore(taken, order);
            assert_eq!(owners.iter().map(|e| e.value).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn extraction_keeps_identity_and_restores_the_original_position() {
        let mut list: super::JoinList<_> = (1..=3).map(Numbered::new).collect();
        let joins: Vec<_> = list.iter().map(Joined::join_seq).collect();
        assert!(list.extract(JoinSeq::UNJOINED).is_none());
        let mut owner = list.extract(joins[1]).unwrap();
        assert_eq!(owner.value, 2);
        assert_eq!(list.locate(joins[1]), None);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [1, 3]);
        owner.value = 20;
        list.put_back(1, owner);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [1, 20, 3]);
        for (index, join) in joins.into_iter().enumerate() {
            assert_eq!(list.locate(join), Some(index));
        }
    }

    #[test]
    fn put_back_clamps_a_position_invalidated_by_other_removals() {
        let mut list: super::JoinList<_> = (1..=3).map(Numbered::new).collect();
        let join = list[2].join;
        let owner = list.extract(join).unwrap();
        list.remove(0);
        list.put_back(2, owner);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(list.locate(join), Some(1));
        let owner = list.extract(join).unwrap();
        list.clear();
        list.put_back(usize::MAX, owner);
        assert_eq!(list.locate(join), Some(0));
    }

    #[test]
    fn resident_lookup_tracks_numbered_owners_across_membership_changes() {
        let mut list: ResidentList<_> = (1..=3).map(Numbered::new).collect();
        let joins: Vec<_> = list.iter().map(Joined::join_seq).collect();
        assert!(joins.iter().all(|join| join.is_joined()));
        assert!(joins.windows(2).all(|pair| pair[0] < pair[1]));
        for (index, &join) in joins.iter().enumerate() {
            assert_eq!(list.locate(join), Some(index));
        }
        let removed = list.remove(0);
        assert_eq!(list.locate(joins[0]), None);
        list.retain(|entity| entity.value != 2);
        assert_eq!(list.locate(joins[1]), None);
        assert_eq!(list.locate(joins[2]), Some(0));
        let taken = list.lift();
        list.push(Numbered::new(4));
        let spawned = list[0].join;
        assert!(spawned > joins[2]);
        assert_eq!(list.locate(joins[2]), None);
        list.restore(taken, super::RestoreOrder::SurvivorsFirst);
        assert_eq!(list.locate(joins[2]), Some(0));
        assert_eq!(list.locate(spawned), Some(1));
        list.push(removed);
        assert_eq!(list.locate(joins[0]), Some(2));
        list.clear();
        for join in joins.into_iter().chain([spawned]) {
            assert_eq!(list.locate(join), None);
        }
    }

    #[test]
    fn singleton_lookup_survives_extract_and_rejects_replaced_owners() {
        let mut slot = ResidentSlot::default();
        slot.install(Numbered::new(1)).unwrap();
        let join = slot.as_ref().unwrap().join;
        assert!(join.is_joined());
        assert_eq!(slot.locate(join), Some(0));
        let owner = slot.extract().unwrap();
        assert_eq!(slot.locate(join), None);
        slot.install(owner).unwrap();
        assert_eq!(slot.as_ref().unwrap().join, join);
        assert_eq!(slot.locate(join), Some(0));
        slot.replace(Numbered::new(2));
        let replacement = slot.as_ref().unwrap().join;
        assert!(replacement > join);
        assert_eq!(slot.locate(join), None);
        assert_eq!(slot.locate(replacement), Some(0));
        slot.discard();
        assert_eq!(slot.locate(replacement), None);
    }

    #[test]
    fn resident_restore_keeps_spawn_buffer_and_snapshot_order() {
        let mut list = ResidentList::default();
        for value in [1, 2, 3] {
            list.push(Numbered::new(value));
        }
        let snapshot = list.to_vec();
        let mut taken = list.lift();
        list.push(Numbered::new(4));
        taken.retain_mut(|value| {
            value.value *= 10;
            value.value != 20
        });
        list.restore(taken, super::RestoreOrder::SurvivorsFirst);
        assert_eq!(
            list.iter().map(|e| e.value).collect::<Vec<_>>(),
            [10, 30, 4]
        );
        assert_eq!(
            snapshot.iter().map(|e| e.value).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(list.remove(1).value, 30);
        assert_eq!(list.drain(..1).map(|e| e.value).collect::<Vec<_>>(), [10]);
        assert_eq!(list[0].value, 4);
    }

    #[test]
    fn resident_append_preserves_spawn_buffer_before_survivors() {
        let mut list: ResidentList<_> = [1, 2].into_iter().map(Numbered::new).collect();
        let mut taken = list.lift();
        list.push(Numbered::new(3));
        taken.retain(|e| e.value != 1);
        list.append(&mut taken);
        assert_eq!(list.iter().map(|e| e.value).collect::<Vec<_>>(), [3, 2]);
        assert!(taken.is_empty());
    }

    #[test]
    fn resident_owners_drop_only_on_discard() {
        struct Owner(Rc<Cell<usize>>, JoinSeq);
        impl Joined for Owner {
            fn join_seq(&self) -> JoinSeq {
                self.1
            }
            fn set_join_seq(&mut self, join: JoinSeq) {
                self.1 = join;
            }
        }
        impl Drop for Owner {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let dropped = Rc::new(Cell::new(0));
        let mut list = ResidentList::default();
        for _ in 0..3 {
            list.push(Owner(dropped.clone(), JoinSeq::UNJOINED));
        }
        let taken = list.lift();
        list.push(Owner(dropped.clone(), JoinSeq::UNJOINED));
        assert_eq!(dropped.get(), 0);
        list.restore(taken, super::RestoreOrder::SurvivorsFirst);
        assert_eq!(dropped.get(), 0);
        list.clear();
        assert_eq!(dropped.get(), 4);
        list.push(Owner(dropped.clone(), JoinSeq::UNJOINED));
        drop(list);
        assert_eq!(dropped.get(), 5);
    }

    #[test]
    fn indexed_write_log_tracks_slot_edits_and_rejects_structural_or_overflow() {
        let mut list: super::JoinList<Numbered> =
            [10, 20, 30].into_iter().map(Numbered::new).collect();
        let s0 = list.stamp();
        let mut seen = Vec::new();
        assert!(list.visit_indexed_writes_since(s0, |i| seen.push(i)));
        assert!(seen.is_empty());

        list[1].value = 21;
        list.get_mut(2).unwrap().value = 31;
        list.update(0, |e| e.value = 11);
        assert!(list.visit_indexed_writes_since(s0, |i| seen.push(i)));
        assert_eq!(seen, vec![1, 2, 0]);

        // Structural push invalidates indexed delta from s0.
        let s1 = list.stamp();
        list.push(Numbered::new(40));
        seen.clear();
        assert!(!list.visit_indexed_writes_since(s1, |i| seen.push(i)));
        assert!(seen.is_empty());

        // More than SLOT_WRITE_LOG_LEN indexed writes fall back cleanly.
        let s2 = list.stamp();
        let len = list.len();
        for i in 0..=super::SLOT_WRITE_LOG_LEN {
            list[i % len].value += 1;
        }
        assert!(!list.visit_indexed_writes_since(s2, |i| seen.push(i)));
        assert!(seen.is_empty());
    }
}
