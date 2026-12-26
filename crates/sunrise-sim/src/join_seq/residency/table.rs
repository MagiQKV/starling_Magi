//! A journal-fed index. Every hit is checked against its named storage owner;
//! there is no owner reconciliation scan or reference back to the game.
#[cfg(test)]
use super::Event;
use super::{
    Batches, Change, DimensionKey, Identity, IdentityDetails, Journal, Kind, MembershipChange,
    MembershipOp, Owner, SavedUuidUpdate, Source,
};
use crate::lan::guest::GuestKind;

#[path = "table/spatial.rs"]
mod spatial;
#[path = "table/uuid_index.rs"]
mod uuid_index;
use super::member::Member;
use crate::join_seq::JoinSeq;
use spatial::SpatialIndex;
pub use spatial::{SectionCandidate, SectionKey, SectionSearch};
use std::{
    collections::{BTreeSet, hash_map::Entry},
    num::NonZeroU32,
    ops::Bound::{Excluded, Unbounded},
};
use sunrise_core::fast_hash::FxHashMap;
use uuid_index::UuidIndex;

/// Stable storage identity, never a cached element index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub owner: Owner,
    pub join: JoinSeq,
    pub source: super::Source,
}

/// Why a real payload is owned outside the loaded entity stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RetainedReason {
    RefusedAdmission,
    RemovedVehicle,
    DetachedNaturalCandidate,
}

/// Membership classification; a bound ordinary resident becomes loaned after source validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipState {
    Resident,
    PendingId,
    Loaned,
    Retained(RetainedReason),
    Transferred { destination: Option<Location> },
    Auxiliary,
    ActorOwned,
}

/// Distinguishes owners that can have the same old level location.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MembershipStorage {
    Bound,
    Retained(RetainedReason),
    Transferred,
}

/// Exact storage address for membership operations, scoped to the journal epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MembershipAddress {
    pub location: Location,
    pub id: Option<NonZeroU32>,
    pub storage: MembershipStorage,
}

impl MembershipAddress {
    /// Address of a bound member before its normal ID assignment.
    pub fn pending(location: Location) -> Self {
        Self {
            location,
            id: None,
            storage: MembershipStorage::Bound,
        }
    }

    fn id_key(self) -> Option<(DimensionKey, NonZeroU32)> {
        Some((self.location.owner.dimension, self.id?))
    }

    fn join_key(self) -> Option<(Owner, JoinSeq)> {
        let Location { owner, join, .. } = self.location;
        join.is_joined().then_some((owner, join))
    }
}

/// Result of probing the exact named source with shared access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipAvailability {
    Present,
    Taken,
    MetadataOnly,
}

/// Physical source validation failed; a loan never hides a mismatched address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MembershipSourceError {
    UnknownAddress,
    Missing,
    Mismatch { observed: MembershipAddress },
}

/// Capability to resolve an ID through an existing lookup route.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DirectoryRoute {
    #[default]
    None,
    Ordinary,
    Actor,
    Part,
}

/// The existing independent turn route.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TurnRoute {
    #[default]
    None,
    Simulated,
    ListenerOnly,
    Actor,
}

/// Existing save participation, subject to the encoder and its ordinary guards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SaveRoute {
    #[default]
    None,
    Always,
    Conditional,
    Actor,
}

/// Guest body state borrowed from the actor owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestMembership {
    pub kind: GuestKind,
    pub placed: bool,
    pub held: bool,
    pub respawning: bool,
    pub released: bool,
}

/// Independent visibility inputs supplied by the source projection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MembershipQualifiers {
    pub mob_removed: bool,
    pub level_removal: bool,
    pub destroying_vehicle: bool,
    pub transaction_removal: bool,
    pub provisional_admission: bool,
    pub guest: Option<GuestMembership>,
}

/// Owner capabilities before live chunk, subtype, connection and lifecycle guards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MembershipPolicy {
    pub directory: DirectoryRoute,
    pub ordered: bool,
    pub turn: TurnRoute,
    pub save: SaveRoute,
    pub pairing: bool,
    pub join_hook: bool,
    pub leave_hook: bool,
    pub always_ticking: bool,
    pub freeze_exempt: bool,
}

impl MembershipPolicy {
    fn bound(location: Location) -> Self {
        let kind = location.owner.kind;
        match kind {
            Kind::DragonPart => Self {
                directory: DirectoryRoute::Part,
                ..Self::default()
            },
            Kind::Player => Self {
                directory: DirectoryRoute::Actor,
                ordered: true,
                turn: TurnRoute::Actor,
                save: SaveRoute::Actor,
                pairing: matches!(location.source, Source::Guest(_)),
                always_ticking: true,
                freeze_exempt: true,
                ..Self::default()
            },
            Kind::Hook => Self {
                directory: DirectoryRoute::Actor,
                ordered: true,
                turn: TurnRoute::Actor,
                pairing: true,
                ..Self::default()
            },
            _ => {
                let has_hooks = !matches!(
                    kind,
                    Kind::Fangs | Kind::Spawner | Kind::Cloud | Kind::Bolt | Kind::Knot
                );
                Self {
                    directory: DirectoryRoute::Ordinary,
                    ordered: true,
                    turn: match kind {
                        Kind::Knot => TurnRoute::None,
                        Kind::Other => TurnRoute::ListenerOnly,
                        _ => TurnRoute::Simulated,
                    },
                    save: match kind {
                        Kind::Bolt | Kind::Knot => SaveRoute::None,
                        Kind::Projectile | Kind::Cloud | Kind::General => SaveRoute::Conditional,
                        _ => SaveRoute::Always,
                    },
                    pairing: true,
                    join_hook: has_hooks,
                    leave_hook: has_hooks,
                    ..Self::default()
                }
            }
        }
    }
}

/// A value descriptor; payload and mutable locators remain with the actual owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MembershipRecord {
    pub location: Location,
    pub id: Option<NonZeroU32>,
    pub details: IdentityDetails,
    pub state: MembershipState,
    pub policy: MembershipPolicy,
    pub qualifiers: MembershipQualifiers,
}

impl MembershipRecord {
    /// Describe a bound owner with family defaults; subtype and guest facts come from its source.
    pub fn bound(location: Location, id: Option<NonZeroU32>, details: IdentityDetails) -> Self {
        let state = match location.owner.kind {
            Kind::DragonPart => MembershipState::Auxiliary,
            Kind::Player | Kind::Hook => MembershipState::ActorOwned,
            _ if id.is_none() => MembershipState::PendingId,
            _ => MembershipState::Resident,
        };
        Self {
            location,
            id,
            details,
            state,
            policy: MembershipPolicy::bound(location),
            qualifiers: MembershipQualifiers::default(),
        }
    }

    /// Describe a payload retained under its current scope, even if it never joined.
    pub fn retained(
        location: Location,
        id: NonZeroU32,
        details: IdentityDetails,
        reason: RetainedReason,
    ) -> Self {
        Self {
            state: MembershipState::Retained(reason),
            policy: MembershipPolicy {
                save: match reason {
                    RetainedReason::RefusedAdmission => SaveRoute::Conditional,
                    RetainedReason::RemovedVehicle | RetainedReason::DetachedNaturalCandidate => {
                        SaveRoute::None
                    }
                },
                ..MembershipPolicy::default()
            },
            ..Self::bound(location, Some(id), details)
        }
    }

    /// Describe a body actually owned in transit, scoped to its source location.
    pub fn transferred(
        location: Location,
        id: NonZeroU32,
        details: IdentityDetails,
        destination: Option<Location>,
    ) -> Self {
        Self {
            state: MembershipState::Transferred { destination },
            policy: MembershipPolicy::default(),
            ..Self::bound(location, Some(id), details)
        }
    }

    /// Address stable across loans and visibility changes.
    pub fn address(self) -> MembershipAddress {
        MembershipAddress {
            location: self.location,
            id: self.id,
            storage: match self.state {
                MembershipState::Retained(reason) => MembershipStorage::Retained(reason),
                MembershipState::Transferred { .. } => MembershipStorage::Transferred,
                _ => MembershipStorage::Bound,
            },
        }
    }

    /// Apply membership gates after an exact source probe and borrowed policy projection.
    pub fn effective_policy(self, availability: MembershipAvailability) -> MembershipPolicy {
        let mut policy = self.policy;
        let qualifiers = self.qualifiers;
        policy.ordered &= !qualifiers.mob_removed
            && !qualifiers.level_removal
            && !qualifiers.destroying_vehicle
            && !qualifiers.transaction_removal
            && !qualifiers.provisional_admission;
        if let Some(guest) = qualifiers.guest {
            if guest.respawning || guest.released {
                return MembershipPolicy::default();
            }
            if !guest.placed || guest.held || guest.kind == GuestKind::Fake {
                policy.turn = TurnRoute::None;
                policy.save = SaveRoute::None;
                policy.pairing = false;
                policy.always_ticking = false;
                policy.freeze_exempt = false;
            }
            policy.ordered &= guest.placed && !guest.held;
        }
        if self.id.is_none() {
            policy.directory = DirectoryRoute::None;
            policy.pairing = false;
            policy.join_hook = false;
            policy.leave_hook = false;
        }
        if availability == MembershipAvailability::Taken {
            policy.turn = TurnRoute::None;
            policy.save = SaveRoute::None;
            policy.always_ticking = false;
            policy.freeze_exempt = false;
            policy.pairing = false;
            policy.join_hook = false;
            policy.leave_hook = false;
        }
        policy
    }

    /// Ordinary absent residents are loaned; actors, parts and pending IDs keep their classification.
    pub fn state_at(self, availability: MembershipAvailability) -> MembershipState {
        match (self.state, availability) {
            (MembershipState::Resident, MembershipAvailability::Taken) => MembershipState::Loaned,
            (state, _) => state,
        }
    }
}

/// A candidate obtained by locating the join in exactly the named owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceEntity<T> {
    pub id: u32,
    pub value: T,
}

/// A validated result or a narrowly scoped temporary absence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityLookup<T> {
    Missing,
    Taken,
    Found { location: Location, value: T },
}

/// Unfinished operations expired at the tick boundary, never retained as Taken.
/// `lifts` counts outstanding passes, including nested passes of the same owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnbalancedPass {
    pub extractions: usize,
    pub lifts: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResidentRow {
    location: Location,
    details: IdentityDetails,
    admission: JoinSeq,
    /// When it entered the section it is in: its admission (it joins the
    /// section it is filed in), or its last crossing (`Callback.onMove` adds it
    /// at the end of the section it entered).
    entry: JoinSeq,
    section: Option<SectionKey>,
}

// Lookup membership ordered by admission, not by current section entry.
type LevelAdmissions = FxHashMap<DimensionKey, BTreeSet<(JoinSeq, NonZeroU32)>>;

#[derive(Default)]
struct MembershipBucket {
    bound: Option<MembershipAddress>,
    others: Vec<MembershipAddress>,
}

impl MembershipBucket {
    fn preferred(&self) -> Option<MembershipAddress> {
        self.bound.or(match self.others.as_slice() {
            [only] => Some(*only),
            _ => None,
        })
    }

    fn insert(&mut self, address: MembershipAddress, preferred: bool) {
        if preferred {
            self.bound = Some(address);
        } else {
            self.others.push(address);
        }
    }

    fn remove(&mut self, address: MembershipAddress) -> bool {
        if self.bound == Some(address) {
            self.bound = None;
        } else if let Some(index) = self.others.iter().position(|&key| key == address) {
            self.others.swap_remove(index);
        }
        self.bound.is_none() && self.others.is_empty()
    }
}

fn remove_membership_key<K: Eq + std::hash::Hash>(
    index: &mut FxHashMap<K, MembershipBucket>,
    key: K,
    address: MembershipAddress,
) {
    if let Entry::Occupied(mut entry) = index.entry(key)
        && entry.get_mut().remove(address)
    {
        entry.remove();
    }
}

/// A prepared immutable view of one dimension's structural membership.
#[derive(Default)]
pub struct MembershipView {
    dimension: Option<DimensionKey>,
    records: FxHashMap<MembershipAddress, MembershipRecord>,
    ids: FxHashMap<(DimensionKey, NonZeroU32), MembershipBucket>,
    joins: FxHashMap<(Owner, JoinSeq), MembershipBucket>,
    lifted: FxHashMap<Owner, usize>,
    extracted: FxHashMap<MembershipAddress, usize>,
}

impl MembershipView {
    /// Dimension of the prepared view, if it has been refreshed.
    pub fn dimension(&self) -> Option<DimensionKey> {
        self.dimension
    }

    /// Prefer the bound owner; return a unique exceptional owner if there is no bound owner.
    pub fn by_id(&self, id: NonZeroU32) -> Option<&MembershipRecord> {
        self.get(self.ids.get(&(self.dimension?, id))?.preferred()?)
    }

    /// Resolve a numbered root, actor, or pending member by storage join; use the offset for parts.
    pub fn by_owner_join(&self, owner: Owner, join: JoinSeq) -> Option<&MembershipRecord> {
        if owner.kind == Kind::DragonPart {
            return None;
        }
        self.get(self.joins.get(&(owner, join))?.preferred()?)
    }

    /// Select a derived part by its zero-based offset, using its DragonPart owner and the parent's join.
    pub fn by_part(&self, owner: Owner, join: JoinSeq, offset: u8) -> Option<&MembershipRecord> {
        self.get(self.part_address(owner, join, offset)?)
    }

    /// Resolve the exact generation and source, including retained or transit ownership.
    pub fn get(&self, address: MembershipAddress) -> Option<&MembershipRecord> {
        self.records.get(&address)
    }

    /// Iterate descriptors in arbitrary order, including metadata-only and unjoined rows.
    pub fn records(&self) -> impl Iterator<Item = &MembershipRecord> + '_ {
        self.records.values()
    }

    /// Pass the observed address even if mismatched; use `None` for an absent body or a metadata-only owner.
    pub fn availability(
        &self,
        address: MembershipAddress,
        observed: Option<MembershipAddress>,
    ) -> Result<MembershipAvailability, MembershipSourceError> {
        let record = self
            .get(address)
            .ok_or(MembershipSourceError::UnknownAddress)?;
        if let Some(observed) = observed
            && observed != address
        {
            return Err(MembershipSourceError::Mismatch { observed });
        }
        if address.storage != MembershipStorage::Bound {
            return Ok(MembershipAvailability::MetadataOnly);
        }
        let auxiliary = record.state == MembershipState::Auxiliary;
        if observed.is_some() {
            return Ok(if auxiliary {
                MembershipAvailability::MetadataOnly
            } else {
                MembershipAvailability::Present
            });
        }
        let mut owner = address.location.owner;
        if auxiliary {
            owner.kind = Kind::Dragon;
        }
        if self.extracted.contains_key(&address) || self.lifted.contains_key(&owner) {
            return Ok(MembershipAvailability::Taken);
        }
        Err(MembershipSourceError::Missing)
    }

    fn part_address(&self, owner: Owner, join: JoinSeq, offset: u8) -> Option<MembershipAddress> {
        if owner.kind != Kind::DragonPart || offset >= 8 {
            return None;
        }
        self.joins
            .get(&(owner, join))?
            .others
            .iter()
            .copied()
            .find(|address| address.location.source == Source::DragonPart(offset))
    }

    fn index(&mut self, record: MembershipRecord) {
        let address = record.address();
        let bound = address.storage == MembershipStorage::Bound;
        if let Some(key) = address.id_key() {
            self.ids.entry(key).or_default().insert(address, bound);
        }
        if let Some(key) = address.join_key() {
            self.joins
                .entry(key)
                .or_default()
                .insert(address, bound && key.0.kind != Kind::DragonPart);
        }
        self.records.insert(address, record);
    }

    fn remove(&mut self, address: MembershipAddress) -> Option<MembershipRecord> {
        let record = self.records.remove(&address)?;
        if let Some(key) = address.id_key() {
            remove_membership_key(&mut self.ids, key, address);
        }
        if let Some(key) = address.join_key() {
            remove_membership_key(&mut self.joins, key, address);
        }
        self.extracted.remove(&address);
        Some(record)
    }

    fn bound_id_address(&self, address: MembershipAddress) -> Option<MembershipAddress> {
        self.ids.get(&address.id_key()?)?.bound
    }

    fn bound_join_address(&self, address: MembershipAddress) -> Option<MembershipAddress> {
        let (owner, join) = address.join_key()?;
        match address.location.source {
            Source::DragonPart(offset) => self.part_address(owner, join, offset),
            _ => self.joins.get(&(owner, join))?.bound,
        }
    }

    fn put_back(&mut self, address: MembershipAddress, details: IdentityDetails) {
        if self.get(address).is_some() {
            close_membership_loan(&mut self.extracted, address);
        } else if address.storage == MembershipStorage::Bound
            && self.bound_id_address(address).is_none()
            && self.bound_join_address(address).is_none()
        {
            self.install(MembershipRecord::bound(
                address.location,
                address.id,
                details,
            ));
        }
    }

    fn install(&mut self, record: MembershipRecord) {
        let address = record.address();
        if address.location.owner.kind == Kind::DragonPart
            && !matches!(address.location.source, Source::DragonPart(0..=7))
        {
            return;
        }
        if let Some(existing) = self.records.get_mut(&address) {
            *existing = record;
            return;
        }
        if address.storage == MembershipStorage::Bound {
            if let Some(previous) = self.bound_id_address(address) {
                self.remove(previous);
            }
            if let Some(previous) = self.bound_join_address(address) {
                self.remove(previous);
            }
        }
        self.index(record);
    }

    fn publish_legacy(&mut self, address: MembershipAddress, details: IdentityDetails) {
        self.install(MembershipRecord::bound(
            address.location,
            address.id,
            details,
        ));
        self.extracted.remove(&address);
    }

    fn extract(&mut self, address: MembershipAddress) {
        if self.records.contains_key(&address) {
            *self.extracted.entry(address).or_default() += 1;
        }
    }

    fn clear(&mut self) {
        self.records.clear();
        self.ids.clear();
        self.joins.clear();
        self.lifted.clear();
        self.extracted.clear();
    }
}

/// Reusable storage for a dimension's view and its replay input.
#[derive(Default)]
pub struct MembershipSnapshot {
    view: MembershipView,
    ops: Vec<MembershipOp>,
}

impl MembershipSnapshot {
    /// Access the prepared view until the next refresh of this scratch buffer.
    pub fn view(&self) -> &MembershipView {
        &self.view
    }
}

fn close_membership_loan<K: Eq + std::hash::Hash>(loans: &mut FxHashMap<K, usize>, key: K) {
    if let Entry::Occupied(mut entry) = loans.entry(key) {
        *entry.get_mut() -= 1;
        if *entry.get() == 0 {
            entry.remove();
        }
    }
}

fn legacy_address(owner: Owner, identity: Identity) -> MembershipAddress {
    MembershipAddress {
        location: Location {
            owner,
            join: identity.join,
            source: identity.source,
        },
        id: Some(identity.id),
        storage: MembershipStorage::Bound,
    }
}

fn apply_membership_op(view: &mut MembershipView, op: MembershipOp) {
    if view
        .dimension
        .is_some_and(|dimension| dimension != membership_owner(op).dimension)
    {
        return;
    }
    match op {
        MembershipOp::Membership(change) => match change {
            MembershipChange::Install(record) => view.install(record),
            MembershipChange::Remove(address) => {
                view.remove(address);
            }
            MembershipChange::Extract(address) => view.extract(address),
            MembershipChange::PutBack(address, details) if address.id.is_none() => {
                view.put_back(address, details);
            }
            MembershipChange::PutBack(address, _) => {
                close_membership_loan(&mut view.extracted, address);
            }
        },
        MembershipOp::Legacy(event) => match event.change {
            Change::Install(identity) => {
                let address = legacy_address(event.owner, identity);
                view.publish_legacy(address, identity.details);
            }
            Change::Spawned(identity) => {
                let address = legacy_address(event.owner, identity);
                let pending = MembershipAddress::pending(address.location);
                let depth = view.extracted.get(&pending).copied();
                let mut record =
                    MembershipRecord::bound(address.location, address.id, identity.details);
                if let Some(previous) = view.remove(pending).or_else(|| view.get(address).copied())
                {
                    record.policy = previous.policy;
                    record.qualifiers = previous.qualifiers;
                }
                view.install(record);
                if let Some(depth) = depth {
                    view.extracted.insert(address, depth);
                } else {
                    view.extracted.remove(&address);
                }
            }
            Change::Extract(identity) => view.extract(legacy_address(event.owner, identity)),
            Change::PutBack(identity) => {
                view.put_back(legacy_address(event.owner, identity), identity.details);
            }
            Change::Remove(identity) => {
                view.remove(legacy_address(event.owner, identity));
            }
            Change::Lifted => {
                *view.lifted.entry(event.owner).or_default() += 1;
            }
            Change::Restored => close_membership_loan(&mut view.lifted, event.owner),
        },
    }
}

fn membership_owner(op: MembershipOp) -> Owner {
    match op {
        MembershipOp::Legacy(event) => event.owner,
        MembershipOp::Membership(MembershipChange::Install(record)) => record.location.owner,
        MembershipOp::Membership(
            MembershipChange::Remove(address)
            | MembershipChange::Extract(address)
            | MembershipChange::PutBack(address, _),
        ) => address.location.owner,
    }
}

/// One game's index, shared by active and parked dimensions through the journal.
/// Runtime ids are allocated by the game's one counter, not per dimension.
pub struct EntityTable {
    journal: Journal,
    pending: Batches,
    membership: MembershipView,
    uuids: UuidIndex,
    rows: FxHashMap<NonZeroU32, ResidentRow>,
    level_admissions: LevelAdmissions,
    spatial: SpatialIndex,
    extracted: FxHashMap<NonZeroU32, Location>,
    lifted: FxHashMap<Owner, usize>,
}
impl EntityTable {
    /// Observe this game's existing structural-event sink.
    pub fn new(journal: Journal) -> Self {
        Self {
            journal,
            pending: Batches::default(),
            membership: MembershipView::default(),
            uuids: UuidIndex::default(),
            rows: FxHashMap::default(),
            level_admissions: FxHashMap::default(),
            spatial: SpatialIndex::default(),
            extracted: FxHashMap::default(),
            lifted: FxHashMap::default(),
        }
    }
    /// Check an assigned player’s applied row and pending structural events without draining.
    pub fn is_settled_player(&self, member: &Member) -> bool {
        let Some((journal, owner, identity)) = member.assigned_binding() else {
            return false;
        };
        owner.kind == Kind::Player
            && self.journal.same_epoch(journal)
            && self.rows.get(&identity.id).is_some_and(|row| {
                row.location.owner == owner
                    && row.location.join == identity.join
                    && row.location.source == identity.source
                    && row.details == identity.details
            })
            && !self.extracted.contains_key(&identity.id)
            && !self.lifted.contains_key(&owner)
            && self.journal.player_events_are_neutral(owner, identity)
    }

    /// Check the current owner and id once, returning its already located value.
    /// The callback must only inspect the supplied owner, not scan other kinds
    /// or dimensions. A missing or mismatched source retires the stale cache row.
    pub fn entity_lookup<T>(
        &mut self,
        dimension: &DimensionKey,
        id: u32,
        locate: impl FnOnce(Location) -> Option<SourceEntity<T>>,
    ) -> EntityLookup<T> {
        self.lookup(Some(dimension), id, locate)
    }
    /// Resolve an id across all loaded dimensions. The resolver still validates
    /// exactly the named owner; it must not swap levels or search other owners.
    pub fn server_entity_lookup<T>(
        &mut self,
        id: u32,
        locate: impl FnOnce(Location) -> Option<SourceEntity<T>>,
    ) -> EntityLookup<T> {
        self.lookup(None, id, locate)
    }
    fn lookup<T>(
        &mut self,
        dimension: Option<&DimensionKey>,
        id: u32,
        locate: impl FnOnce(Location) -> Option<SourceEntity<T>>,
    ) -> EntityLookup<T> {
        let Some(id) = NonZeroU32::new(id) else {
            return EntityLookup::Missing;
        };
        self.drain();
        let Some(&ResidentRow { location, .. }) = self.rows.get(&id) else {
            return EntityLookup::Missing;
        };
        if dimension.is_some_and(|dimension| location.owner.dimension != *dimension) {
            return EntityLookup::Missing;
        }
        if let Some(source) = locate(location) {
            if source.id == id.get() {
                return EntityLookup::Found {
                    location,
                    value: source.value,
                };
            }
            // Finding a different entity is corruption, not a lifted absence.
        } else if self.extracted.get(&id) == Some(&location)
            || self.lifted.contains_key(&location.owner)
        {
            return EntityLookup::Taken;
        }
        forget_row(
            &mut self.rows,
            &mut self.uuids,
            &mut self.level_admissions,
            &mut self.spatial,
            id,
            location,
        );
        forget(&mut self.extracted, id, location);
        EntityLookup::Missing
    }
    /// Apply pending operations in mutation order, reusing the event buffer.
    pub fn drain(&mut self) {
        self.journal.drain_batches(&mut self.pending);
        // Saved UUIDs and residency are independent inputs. A UUID may be
        // written before an owner admits the object, or while it is resident.
        for update in self.pending.saved_uuids.drain(..) {
            self.uuids
                .remember(update, self.rows.get(&update.id).copied());
        }
        let membership_enabled = self.journal.membership_enabled();
        for op in self.pending.drain_membership_ops() {
            if membership_enabled {
                apply_membership_op(&mut self.membership, op);
            }
            let MembershipOp::Legacy(event) = op else {
                continue;
            };
            let location = |identity: Identity| Location {
                owner: event.owner,
                join: identity.join,
                source: identity.source,
            };
            match event.change {
                Change::Install(identity)
                | Change::Spawned(identity)
                | Change::PutBack(identity) => {
                    let location = location(identity);
                    let old = self.rows.get(&identity.id).copied();
                    // A new member joins the lookup now, or, given its id
                    // after it spawned, when it joined its storage.
                    let admission = old.map_or_else(
                        || match event.change {
                            Change::Spawned(_) => identity.join,
                            _ => JoinSeq::next(),
                        },
                        |row| row.admission,
                    );
                    let row = ResidentRow {
                        location,
                        details: identity.details,
                        admission,
                        entry: old.map_or(admission, |row| row.entry),
                        section: old.and_then(|row| row.section),
                    };
                    if let Some(old) = self.rows.insert(identity.id, row) {
                        debug_assert_eq!(old.location, location, "duplicate loaded entity id");
                        debug_assert_eq!(
                            old.details, identity.details,
                            "immutable identity details changed without replacement"
                        );
                    } else {
                        self.uuids.admit(identity.id, row);
                        if location.owner.kind != Kind::DragonPart {
                            self.level_admissions
                                .entry(location.owner.dimension)
                                .or_default()
                                .insert((row.admission, identity.id));
                            self.spatial.unfile(identity.id, row);
                        }
                    }
                    self.extracted.remove(&identity.id);
                }
                Change::Remove(identity) => {
                    let location = location(identity);
                    forget_row(
                        &mut self.rows,
                        &mut self.uuids,
                        &mut self.level_admissions,
                        &mut self.spatial,
                        identity.id,
                        location,
                    );
                    forget(&mut self.extracted, identity.id, location);
                }
                Change::Extract(identity) => {
                    let location = location(identity);
                    if self.rows.get(&identity.id).map(|row| row.location) == Some(location) {
                        self.extracted.insert(identity.id, location);
                    }
                }
                Change::Lifted => {
                    *self.lifted.entry(event.owner).or_default() += 1;
                }
                Change::Restored => {
                    if let Some(depth) = self.lifted.get_mut(&event.owner) {
                        *depth -= 1;
                        if *depth == 0 {
                            self.lifted.remove(&event.owner);
                        }
                    }
                }
            }
        }
    }

    /// Replay queued operations into reusable scratch without draining or consulting live bodies.
    pub fn membership_snapshot<'scratch>(
        &self,
        dimension: DimensionKey,
        scratch: &'scratch mut MembershipSnapshot,
    ) -> &'scratch MembershipView {
        let view = &mut scratch.view;
        view.clear();
        view.dimension = Some(dimension);
        for record in self
            .membership
            .records()
            .filter(|record| record.location.owner.dimension == dimension)
        {
            view.index(*record);
        }
        view.lifted.extend(
            self.membership
                .lifted
                .iter()
                .filter_map(|(&owner, &depth)| {
                    (owner.dimension == dimension).then_some((owner, depth))
                }),
        );
        view.extracted.extend(
            self.membership
                .extracted
                .iter()
                .filter_map(|(&address, &depth)| {
                    (address.location.owner.dimension == dimension).then_some((address, depth))
                }),
        );
        self.journal.copy_membership_ops_into(&mut scratch.ops);
        for &op in &scratch.ops {
            apply_membership_op(view, op);
        }
        view
    }

    /// Drain and expire open markers before reporting an unfinished operation.
    /// Log the counts in every build; debug builds then assert, while release
    /// returns a typed error. Later lookups never remain permanently Taken.
    /// Valid ticks allocate nothing; work scales with markers, not resident rows.
    pub fn end_tick(&mut self) -> Result<(), UnbalancedPass> {
        self.drain();
        let leaked = self.extracted.len() + self.lifted.len();
        let unfinished = (leaked != 0).then(|| UnbalancedPass {
            extractions: self.extracted.len(),
            lifts: self.lifted.values().sum(),
        });
        self.extracted.clear();
        self.lifted.clear();
        self.membership.extracted.clear();
        self.membership.lifted.clear();
        if let Some(error) = unfinished {
            log::error!("entity residency operation did not finish: {error:?}");
            debug_assert_eq!(leaked, 0, "entity residency operation did not finish");
            return Err(error);
        }
        Ok(())
    }
    /// Resolve once and return immutable metadata from that same primary row.
    /// Real loans keep metadata even without an available physical payload.
    pub fn server_admitted_identity<T>(
        &mut self,
        id: u32,
        locate: impl FnOnce(Location) -> Option<SourceEntity<T>>,
    ) -> Option<(Location, EntityLookup<T>, IdentityDetails)> {
        let state = self.lookup(None, id, locate);
        if matches!(state, EntityLookup::Missing) {
            return None;
        }
        let row = self.rows.get(&NonZeroU32::new(id)?)?;
        Some((row.location, state, row.details))
    }

    /// Candidate-only metadata, including Taken. Collect into a reusable buffer
    /// and release this borrow before invoking any source or UUID resolver.
    pub fn admitted_metadata(
        &mut self,
    ) -> impl Iterator<Item = (u32, Location, IdentityDetails)> + '_ {
        self.drain();
        self.rows
            .iter()
            .map(|(id, row)| (id.get(), row.location, row.details))
    }

    /// The next admitted ID for this level and UUID. The caller still checks
    /// the owner and visibility, including temporarily taken payloads.
    pub fn level_uuid_candidate(
        &mut self,
        dimension: DimensionKey,
        uuid: [i32; 4],
        after: Option<NonZeroU32>,
    ) -> Option<NonZeroU32> {
        self.drain();
        self.uuids.candidate(dimension, uuid, after)
    }

    /// The UUID an admitted entity is indexed under in its level: its known
    /// UUID or the one saved for it.
    pub fn resident_uuid(&mut self, id: u32) -> Option<[i32; 4]> {
        self.drain();
        let id = NonZeroU32::new(id)?;
        let row = *self.rows.get(&id)?;
        self.uuids.key(id, row).map(|(_, uuid)| uuid)
    }

    /// Copy the next candidate in lookup insertion order, starting at the first if `after`
    /// is `None`. The cursor also works after the prior key has left the table.
    /// Extraction/restoration preserves order; removal and re-admission moves to the end.
    /// Dragon parts are not members of vanilla's entity lookup.
    pub fn level_entity_candidate_after(
        &mut self,
        dimension: DimensionKey,
        after: Option<(JoinSeq, NonZeroU32)>,
    ) -> Option<(JoinSeq, NonZeroU32)> {
        self.drain();
        let admissions = self.level_admissions.get(&dimension)?;
        match after {
            Some(key) => admissions.range((Excluded(key), Unbounded)).next(),
            None => admissions.first(),
        }
        .copied()
    }

    /// Each admitted id's lookup admission, for callers that answer in lookup
    /// order (equip answers).
    pub fn admission_order(&mut self) -> impl Fn(u32) -> Option<JoinSeq> + '_ {
        self.drain();
        |id| Some(self.rows.get(&NonZeroU32::new(id)?)?.admission)
    }

    /// `Callback.onMove`: member `id` crossed into another section, so it is
    /// at the end of that section now; its lookup place does not change. The
    /// section authority calls this at the movement boundary, as each move
    /// happens, so the order of the calls is the order of the moves: a move out
    /// and back is two entries, and a passenger moved after its vehicle enters
    /// after it.
    pub fn entered_section(&mut self, id: u32, at: [f64; 3]) {
        self.drain();
        if let Some(id) = NonZeroU32::new(id)
            && let Some(row) = self.rows.get_mut(&id)
        {
            let old = (row.entry, id);
            row.entry = JoinSeq::next();
            if row.location.owner.kind != Kind::DragonPart {
                self.spatial.cross(id, row, old, at);
            }
        }
    }

    /// Whether some row of `dimension` waits for a query to resolve its position.
    pub fn has_unfiled_section_members(&mut self, dimension: DimensionKey) -> bool {
        self.drain();
        self.spatial.has_unfiled(dimension)
    }

    /// Copy an unfiled ID; source position resolution must happen outside the table borrow.
    pub fn unfiled_section_candidate_after(
        &mut self,
        dimension: DimensionKey,
        after: Option<NonZeroU32>,
    ) -> Option<NonZeroU32> {
        self.drain();
        self.spatial.unfiled_after(dimension, after)
    }

    /// File a still-resident unfiled row at its resolved live position.
    pub fn file_section_member(&mut self, id: NonZeroU32, position: [f64; 3]) {
        if let Some(row) = self.rows.get_mut(&id) {
            self.spatial.file(id, row, position);
        }
    }

    /// Copy one ordinary candidate in section/entry order without lending the bucket.
    pub fn level_section_candidate_after(
        &self,
        dimension: DimensionKey,
        search: SectionSearch,
        after: Option<SectionCandidate>,
    ) -> Option<SectionCandidate> {
        self.spatial.candidate_after(dimension, search, after)
    }

    /// Each admitted id's place in its section (`EntitySection` keeps its
    /// entities in the order they entered it), so a chunk saved section by
    /// section in this order loads back in it.
    pub fn section_entry_order(&mut self) -> impl Fn(u32) -> Option<JoinSeq> + '_ {
        self.drain();
        |id| Some(self.rows.get(&NonZeroU32::new(id)?)?.entry)
    }

    /// Whether this table’s journal collects membership.
    pub fn membership_enabled(&self) -> bool {
        self.journal.membership_enabled()
    }

    /// Clone the current producer authority when binding storage.
    pub fn producer(&self) -> Journal {
        self.journal.clone()
    }
    /// Retire the epoch and clear cached state. Rebind every retained owner.
    pub fn reset(&mut self) {
        self.reset_with_membership(self.journal.membership_enabled());
    }

    /// Start a fresh epoch with the requested membership collection mode; rebind surviving owners.
    pub fn reset_with_membership(&mut self, enabled: bool) {
        self.journal.reset_epoch_with_membership(enabled);
        self.pending.clear_structural();
        self.pending.saved_uuids.clear();
        self.membership.clear();
        self.uuids = UuidIndex::default();
        self.rows.clear();
        self.level_admissions.clear();
        self.spatial = SpatialIndex::default();
        self.extracted.clear();
        self.lifted.clear();
    }
}
fn forget_row(
    rows: &mut FxHashMap<NonZeroU32, ResidentRow>,
    uuids: &mut UuidIndex,
    level_admissions: &mut LevelAdmissions,
    spatial: &mut SpatialIndex,
    id: NonZeroU32,
    location: Location,
) {
    if let Some(&row) = rows.get(&id)
        && row.location == location
    {
        uuids.retire(id, row);
        spatial.retire(id, row);
        if location.owner.kind != Kind::DragonPart
            && let Entry::Occupied(mut level) = level_admissions.entry(location.owner.dimension)
        {
            level.get_mut().remove(&(row.admission, id));
            if level.get().is_empty() {
                level.remove();
            }
        }
        rows.remove(&id);
    }
}
fn forget(map: &mut FxHashMap<NonZeroU32, Location>, id: NonZeroU32, location: Location) {
    if map.get(&id) == Some(&location) {
        map.remove(&id);
    }
}

#[cfg(test)]
fn collect_level_entities(table: &mut EntityTable, dimension: DimensionKey) -> Vec<u32> {
    let mut after = None;
    std::iter::from_fn(|| {
        let key = table.level_entity_candidate_after(dimension, after)?;
        after = Some(key);
        Some(key.1.get())
    })
    .collect()
}

#[cfg(test)]
#[path = "table/completion_tests.rs"]
mod completion_tests;
#[cfg(test)]
#[path = "table/membership_tests.rs"]
mod membership_tests;
#[cfg(test)]
#[path = "table/metadata_tests.rs"]
mod metadata_tests;
#[cfg(test)]
#[path = "table/section_tests.rs"]
mod section_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::join_seq::residency::{DimensionKey, Kind};
    use crate::join_seq::{JoinList, Joined, RestoreOrder};
    const HOME: Owner = Owner {
        dimension: DimensionKey::OVERWORLD,
        kind: Kind::Mob,
    };

    struct Fixture {
        journal: Journal,
        table: EntityTable,
        source: FxHashMap<Location, SourceEntity<usize>>,
        dimension: DimensionKey,
    }
    impl Fixture {
        fn new() -> Self {
            let journal = Journal::default();
            Self {
                table: EntityTable::new(journal.clone()),
                journal,
                source: FxHashMap::default(),
                dimension: HOME.dimension,
            }
        }
        fn admit(&mut self, id: u32, owner: Owner) -> Location {
            let location = Location {
                owner,
                join: JoinSeq::next(),
                source: Default::default(),
            };
            self.source.insert(location, SourceEntity { id, value: 42 });
            self.emit(
                location,
                Change::Install(Identity::new(id, location.join).unwrap()),
            );
            location
        }
        fn emit(&self, location: Location, change: Change) {
            self.journal.push(Event {
                owner: location.owner,
                change,
            });
        }
        fn entity_lookup(&mut self, id: u32) -> EntityLookup<usize> {
            self.table.entity_lookup(&self.dimension, id, |location| {
                self.source.get(&location).copied()
            })
        }
    }

    #[test]
    fn settled_players_require_their_epoch_and_neutral_pending_events() {
        let mut f = Fixture::new();
        let owner = Owner {
            kind: Kind::Player,
            ..HOME
        };
        let mut member = Member::default();
        member.bind(&f.journal, owner, 41, super::super::Source::Guest(1), None);
        assert!(!f.table.is_settled_player(&member));
        f.table.drain();
        assert!(f.table.is_settled_player(&member));
        member.extract();
        assert!(!f.table.is_settled_player(&member));
        member.put_back();
        assert!(f.table.is_settled_player(&member));

        let mut other = Member::default();
        other.bind(&f.journal, owner, 42, super::super::Source::Guest(2), None);
        assert!(f.table.is_settled_player(&member));

        let foreign = Journal::default();
        let mut foreign_table = EntityTable::new(foreign.clone());
        foreign.push(Event {
            owner,
            change: Change::Install(member.identity().unwrap()),
        });
        foreign_table.drain();
        assert!(!foreign_table.is_settled_player(&member));

        f.journal.push(Event {
            owner,
            change: Change::Remove(member.identity().unwrap()),
        });
        member.extract();
        member.put_back();
        assert!(!f.table.is_settled_player(&member));
        f.table.drain();
        assert!(f.table.is_settled_player(&member));

        member.extract();
        assert!(!f.table.is_settled_player(&member));
        f.journal.clear();
        assert!(f.table.is_settled_player(&member));
    }

    #[test]
    fn disabled_epoch_skips_membership_and_rebinding_enables_a_consistent_view() {
        let mut table = EntityTable::new(Journal::default());
        table.reset_with_membership(false);
        let disabled = table.producer();
        let observer = disabled.observe_structural_events();
        let mut scratch = MembershipSnapshot::default();
        let owner = HOME;
        let dimension = owner.dimension;
        let resident = Identity::new(14, JoinSeq::next()).unwrap();
        let pending = MembershipRecord::bound(
            Location {
                owner,
                join: JoinSeq::next(),
                source: super::super::Source::Ordinary,
            },
            None,
            IdentityDetails::default(),
        );
        let install = Event {
            owner,
            change: Change::Install(resident),
        };
        disabled.push(install);
        disabled.push_membership(MembershipChange::Install(pending));
        assert_eq!(collect_level_entities(&mut table, dimension), [14]);
        assert_eq!(table.membership.records().count(), 0);
        assert_eq!(
            table
                .membership_snapshot(dimension, &mut scratch)
                .records()
                .count(),
            0
        );
        let mut events = Vec::new();
        observer.drain_into(&mut events);
        assert_eq!(events, [install]);

        table.reset_with_membership(true);
        let enabled = table.producer();
        enabled.push(install);
        enabled.push_membership(MembershipChange::Install(pending));
        let view = table.membership_snapshot(dimension, &mut scratch);
        assert_eq!(
            view.by_id(resident.id).unwrap().location.join,
            resident.join
        );
        assert_eq!(
            view.by_owner_join(owner, pending.location.join),
            Some(&pending)
        );
        assert_eq!(view.records().count(), 2);
        assert_eq!(collect_level_entities(&mut table, dimension), [14]);
        assert_eq!(table.membership.records().count(), 2);
    }

    #[test]
    fn lookup_iteration_preserves_insertion_order_not_id_or_family_order() {
        let mut f = Fixture::new();
        let first = f.admit(90, HOME);
        let boat = Owner {
            kind: Kind::Boat,
            ..HOME
        };
        f.admit(3, boat);
        f.admit(40, HOME);
        f.admit(
            2,
            Owner {
                kind: Kind::DragonPart,
                ..HOME
            },
        );
        f.admit(
            1,
            Owner {
                dimension: DimensionKey::NETHER,
                ..HOME
            },
        );
        // Also compared to the runtime vanilla EntityLookup by the parity harness.
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, HOME.dimension)
        );
        assert_eq!(
            collect_level_entities(&mut f.table, HOME.dimension),
            vec![90, 3, 40]
        );
        let identity = Identity::new(90, first.join).unwrap();
        f.emit(first, Change::Extract(identity));
        f.emit(first, Change::PutBack(identity));
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, HOME.dimension)
        );
        assert_eq!(
            collect_level_entities(&mut f.table, HOME.dimension),
            vec![90, 3, 40]
        );
        f.emit(first, Change::Remove(identity));
        f.emit(first, Change::Install(identity));
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, HOME.dimension)
        );
        assert_eq!(
            collect_level_entities(&mut f.table, HOME.dimension),
            vec![3, 40, 90]
        );
        f.emit(first, Change::Remove(identity));
        let away = f.admit(
            90,
            Owner {
                dimension: DimensionKey::NETHER,
                ..HOME
            },
        );
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, HOME.dimension)
        );
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, DimensionKey::NETHER)
        );
        f.emit(away, Change::Remove(Identity::new(90, away.join).unwrap()));
        f.admit(90, HOME);
        println!(
            "lookup-order: {:?}",
            collect_level_entities(&mut f.table, HOME.dimension)
        );
    }

    #[test]
    fn server_lookup_follows_a_transfer_without_a_dimension_scan() {
        let mut f = Fixture::new();
        let old = f.admit(7, HOME);
        let away = Owner {
            dimension: DimensionKey::NETHER,
            kind: Kind::Boat,
        };
        f.emit(old, Change::Remove(Identity::new(7, old.join).unwrap()));
        f.source.remove(&old);
        let arrived = f.admit(7, away);
        assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
        assert_eq!(
            f.table.server_entity_lookup(7, |at| {
                assert_eq!(at, arrived);
                f.source.get(&at).copied()
            }),
            EntityLookup::Found {
                location: arrived,
                value: 42
            }
        );
        f.emit(arrived, Change::Lifted);
        f.source.remove(&arrived);
        assert_eq!(
            f.table.server_entity_lookup::<()>(7, |_| None),
            EntityLookup::Taken
        );
        assert_eq!(
            f.table
                .server_entity_lookup::<()>(0, |_| panic!("zero reached storage")),
            EntityLookup::Missing
        );
    }

    struct Stored(u32, JoinSeq);
    impl Joined for Stored {
        fn join_seq(&self) -> JoinSeq {
            self.1
        }
        fn set_join_seq(&mut self, join: JoinSeq) {
            self.1 = join;
        }
    }
    fn locate(list: &JoinList<Stored>, at: Location) -> Option<SourceEntity<usize>> {
        list.locate(at.join).map(|i| SourceEntity {
            id: list[i].0,
            value: i,
        })
    }

    #[test]
    fn a_spawn_during_a_real_lift_is_found_while_the_survivor_is_taken() {
        let mut list = JoinList::default();
        list.push(Stored(7, JoinSeq::UNJOINED));
        let mut table = EntityTable::new(Journal::default());
        list.bind_residency(&table.producer(), HOME, |v| (v.0, v.1));
        let first = Location {
            owner: HOME,
            join: list[0].1,
            source: Default::default(),
        };
        let taken = list.lift();
        assert_eq!(
            table.entity_lookup(&HOME.dimension, 7, |at| locate(&list, at)),
            EntityLookup::Taken
        );
        list.push(Stored(8, JoinSeq::UNJOINED));
        let second = Location {
            owner: HOME,
            join: list[0].1,
            source: Default::default(),
        };
        assert_eq!(
            table.entity_lookup(&HOME.dimension, 8, |at| locate(&list, at)),
            EntityLookup::Found {
                location: second,
                value: 0
            }
        );
        list.restore(taken, RestoreOrder::SurvivorsFirst);
        table.end_tick().unwrap();
        assert_eq!(
            table.entity_lookup(&HOME.dimension, 7, |at| locate(&list, at)),
            EntityLookup::Found {
                location: first,
                value: 0
            }
        );
        assert_eq!(
            table.entity_lookup(&HOME.dimension, 8, |at| locate(&list, at)),
            EntityLookup::Found {
                location: second,
                value: 1
            }
        );
    }

    #[test]
    fn nested_real_lifts_remain_taken_until_the_outer_restore() {
        let mut list = JoinList::default();
        list.push(Stored(7, JoinSeq::UNJOINED));
        let mut table = EntityTable::new(Journal::default());
        list.bind_residency(&table.producer(), HOME, |v| (v.0, v.1));
        let outer = list.lift();
        let inner = list.lift();
        list.restore(inner, RestoreOrder::SurvivorsFirst);
        assert_eq!(
            table.entity_lookup(&HOME.dimension, 7, |at| locate(&list, at)),
            EntityLookup::Taken
        );
        list.restore(outer, RestoreOrder::SurvivorsFirst);
        assert!(matches!(
            table.entity_lookup(&HOME.dimension, 7, |at| locate(&list, at)),
            EntityLookup::Found { value: 0, .. }
        ));
        table.end_tick().unwrap();
    }

    #[test]
    fn validated_hits_keep_the_located_value_and_purge_both_kinds_of_stale_row() {
        let mut f = Fixture::new();
        let location = f.admit(7, HOME);
        assert_eq!(
            f.entity_lookup(7),
            EntityLookup::Found {
                location,
                value: 42
            }
        );
        for wrong_source in [None, Some(SourceEntity { id: 8, value: 99 })] {
            match wrong_source {
                None => {
                    f.source.remove(&location);
                }
                Some(source) => {
                    f.source.insert(location, source);
                }
            }
            assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
            // A physical row alone must not resurrect a purged cache entry.
            f.source.insert(location, SourceEntity { id: 7, value: 42 });
            assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
            f.emit(
                location,
                Change::Install(Identity::new(7, location.join).unwrap()),
            );
            assert_eq!(
                f.entity_lookup(7),
                EntityLookup::Found {
                    location,
                    value: 42
                }
            );
        }
        f.admit(1, HOME);
        assert_eq!(
            f.table
                .entity_lookup::<()>(&HOME.dimension, 0, |_| panic!("zero id inspected storage")),
            EntityLookup::Missing
        );
    }

    #[test]
    fn extraction_and_lift_only_hide_missing_sources_and_finish_in_order() {
        let mut f = Fixture::new();
        let location = f.admit(7, HOME);
        let identity = Identity::new(7, location.join).unwrap();
        let source = f.source.remove(&location).unwrap();
        f.emit(location, Change::Extract(identity));
        assert_eq!(f.entity_lookup(7), EntityLookup::Taken);
        f.source.insert(location, source);
        // Exposed replay storage is readable even before its marker closes.
        assert!(
            matches!(f.entity_lookup(7), EntityLookup::Found { location: at, .. } if at == location)
        );
        f.emit(location, Change::PutBack(identity));
        f.table.end_tick().unwrap();
        f.source.remove(&location);
        f.emit(location, Change::Lifted);
        let spawned = f.admit(8, HOME);
        assert_eq!(f.entity_lookup(7), EntityLookup::Taken);
        assert_eq!(
            f.entity_lookup(8),
            EntityLookup::Found {
                location: spawned,
                value: 42
            }
        );
        f.source.insert(location, source);
        f.emit(location, Change::Restored);
        f.table.end_tick().unwrap();
        assert!(
            matches!(f.entity_lookup(7), EntityLookup::Found { location: at, .. } if at == location)
        );
        // Retirement is authoritative, even if an unreported old view remains.
        f.emit(location, Change::Extract(identity));
        f.emit(location, Change::Remove(identity));
        assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
        f.table.end_tick().unwrap();
        f.source.remove(&location);
    }

    #[test]
    fn an_id_mismatch_is_not_disguised_as_a_temporary_absence() {
        for lift in [false, true] {
            let mut f = Fixture::new();
            let location = f.admit(7, HOME);
            f.source.get_mut(&location).unwrap().id = 8;
            let identity = Identity::new(7, location.join).unwrap();
            f.emit(
                location,
                if lift {
                    Change::Lifted
                } else {
                    Change::Extract(identity)
                },
            );
            assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
            f.source.get_mut(&location).unwrap().id = 7;
            assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
            if lift {
                f.emit(location, Change::Restored);
            }
            f.table.end_tick().unwrap();
        }
    }

    #[test]
    fn parked_transfer_and_late_retirement_cannot_erase_a_new_owner() {
        let mut f = Fixture::new();
        let old = f.admit(7, HOME);
        assert!(matches!(f.entity_lookup(7), EntityLookup::Found { .. }));
        let new = Location {
            owner: Owner {
                dimension: DimensionKey::NETHER,
                kind: Kind::Other,
            },
            ..old
        };
        let source = f.source.remove(&old).unwrap();
        let identity = Identity::new(7, old.join).unwrap();
        f.emit(old, Change::Remove(identity));
        f.source.insert(new, source);
        f.dimension = new.owner.dimension;
        f.emit(new, Change::Install(identity));
        assert_eq!(
            f.table.entity_lookup::<()>(&HOME.dimension, 7, |_| panic!(
                "wrong dimension inspected storage"
            )),
            EntityLookup::Missing
        );
        assert!(
            matches!(f.entity_lookup(7), EntityLookup::Found { location, .. } if location == new)
        );
        f.emit(old, Change::Remove(identity));
        assert!(
            matches!(f.entity_lookup(7), EntityLookup::Found { location, .. } if location == new)
        );
        f.source.remove(&new);
        f.emit(new, Change::Remove(identity));
        let replacement = f.admit(7, new.owner);
        f.emit(new, Change::Remove(identity));
        assert!(
            matches!(f.entity_lookup(7), EntityLookup::Found { location, .. } if location == replacement)
        );
    }

    #[test]
    fn end_tick_expires_leaks_before_debug_panics_and_release_lookups_miss() {
        for lift in [false, true] {
            let mut f = Fixture::new();
            let location = f.admit(7, HOME);
            f.source.remove(&location);
            let identity = Identity::new(7, location.join).unwrap();
            f.emit(
                location,
                if lift {
                    Change::Lifted
                } else {
                    Change::Extract(identity)
                },
            );
            assert_eq!(f.entity_lookup(7), EntityLookup::Taken);
            f.admit(8, HOME);
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f.table.end_tick()));
            assert_eq!(result.is_err(), cfg!(debug_assertions));
            if !cfg!(debug_assertions) {
                assert_eq!(
                    result.unwrap(),
                    Err(UnbalancedPass {
                        extractions: usize::from(!lift),
                        lifts: usize::from(lift),
                    })
                );
            }
            let mut leftover = Vec::new();
            f.journal.drain_into(&mut leftover);
            assert!(leftover.is_empty(), "end_tick did not drain the journal");
            assert!(f.table.pending.is_empty());
            assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
            f.table.end_tick().unwrap();
        }
    }

    #[test]
    fn reset_discards_pending_state_and_requires_fresh_producers() {
        let mut f = Fixture::new();
        let old = f.admit(7, HOME);
        assert!(matches!(f.entity_lookup(7), EntityLookup::Found { .. }));
        f.emit(old, Change::Extract(Identity::new(7, old.join).unwrap()));
        f.emit(old, Change::Lifted);
        f.table.drain();
        f.admit(9, HOME);
        f.table.reset();
        assert_eq!(f.entity_lookup(7), EntityLookup::Missing);
        assert_eq!(f.entity_lookup(9), EntityLookup::Missing);
        f.table.end_tick().unwrap();
        f.admit(8, HOME);
        assert_eq!(f.entity_lookup(8), EntityLookup::Missing);
        f.journal = f.table.producer();
        let new = f.admit(8, HOME);
        assert_eq!(
            f.entity_lookup(8),
            EntityLookup::Found {
                location: new,
                value: 42
            }
        );
    }
}
