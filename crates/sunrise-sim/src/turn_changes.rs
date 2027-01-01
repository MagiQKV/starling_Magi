use crate::fast_hash::FxHashSet;
use crate::store::{key::EntityKey, level_lifetime::LevelInstance, occupant::ServerOccupant};

/// A point on a revision line: `epoch` closes on overflow or discontinuity, `rev` counts within it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RevisionStamp {
    pub epoch: u64,
    pub rev: u64,
}

impl RevisionStamp {
    pub const ZERO: Self = Self { epoch: 0, rev: 0 };

    pub const fn new(epoch: u64, rev: u64) -> Self {
        Self { epoch, rev }
    }
}

/// A monotone revision counter that opens a new epoch instead of wrapping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckedRevision {
    epoch: u64,
    rev: u64,
    overflow_count: u64,
}

impl CheckedRevision {
    pub const fn new() -> Self {
        Self {
            epoch: 0,
            rev: 0,
            overflow_count: 0,
        }
    }

    #[cfg(test)]
    pub fn with_raw(epoch: u64, rev: u64) -> Self {
        Self {
            epoch,
            rev,
            overflow_count: 0,
        }
    }

    pub const fn stamp(&self) -> RevisionStamp {
        RevisionStamp::new(self.epoch, self.rev)
    }

    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    pub const fn rev(&self) -> u64 {
        self.rev
    }

    pub const fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    pub fn bump(&mut self) -> RevisionStamp {
        match self.rev.checked_add(1) {
            Some(rev) => {
                self.rev = rev;
                self.stamp()
            }
            None => self.reset_epoch(),
        }
    }

    pub fn advance(&mut self, delta: u64) -> RevisionStamp {
        match self.rev.checked_add(delta) {
            Some(rev) => {
                self.rev = rev;
                self.stamp()
            }
            None => {
                let overflow = delta - (u64::MAX - self.rev) - 1;
                self.epoch = self.epoch.checked_add(1).expect("revision epoch exhausted");
                self.rev = overflow;
                self.overflow_count = self.overflow_count.saturating_add(1);
                self.stamp()
            }
        }
    }

    pub fn reset_epoch(&mut self) -> RevisionStamp {
        self.epoch = self.epoch.checked_add(1).expect("revision epoch exhausted");
        self.rev = 0;
        self.overflow_count = self.overflow_count.saturating_add(1);
        self.stamp()
    }
}

/// The state family a change touched; `All` stands for every family at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeDomain {
    StoreBase,
    StoreBounds,
    StoreFlags,
    StoreSynced,
    StoreMembership,
    StoreTransfer,
    Riding,
    Boat,
    MobColumn,
    Players,
    Scoreboard,
    World,
    All,
}

const DOMAIN_COUNT: usize = 12;

impl ChangeDomain {
    const SPECIFIC: [Self; DOMAIN_COUNT] = [
        Self::StoreBase,
        Self::StoreBounds,
        Self::StoreFlags,
        Self::StoreSynced,
        Self::StoreMembership,
        Self::StoreTransfer,
        Self::Riding,
        Self::Boat,
        Self::MobColumn,
        Self::Players,
        Self::Scoreboard,
        Self::World,
    ];

    const fn slot(self) -> Option<usize> {
        match self {
            Self::StoreBase => Some(0),
            Self::StoreBounds => Some(1),
            Self::StoreFlags => Some(2),
            Self::StoreSynced => Some(3),
            Self::StoreMembership => Some(4),
            Self::StoreTransfer => Some(5),
            Self::Riding => Some(6),
            Self::Boat => Some(7),
            Self::MobColumn => Some(8),
            Self::Players => Some(9),
            Self::Scoreboard => Some(10),
            Self::World => Some(11),
            Self::All => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeReason {
    Insert,
    Replace,
    Remove,
    RelocateTail,
    MutGrant,
    BulkMutGrant,
    BaseWrite,
    BoundsOrSection,
    FlagsWrite,
    SyncedWrite,
    SyncedBypass,
    TransferOut,
    TransferIn,
    Rollback,
    RideAttach,
    RideReseat,
    RideDetach,
    RideControl,
    BoatUpdate,
    PlayerUpdate,
    TeamUpdate,
    LevelSwap,
    Discontinuity,
    EpochReset,
}

impl ChangeReason {
    const fn breaks_continuity(self) -> bool {
        matches!(
            self,
            Self::LevelSwap | Self::Discontinuity | Self::EpochReset
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OccupantChange {
    pub occupant: ServerOccupant,
    pub old_domain: ChangeDomain,
    pub new_domain: ChangeDomain,
    pub reason: ChangeReason,
    pub stamp: RevisionStamp,
}

/// A derivation that reads the change feed and keeps its own cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConsumerId {
    Seen,
    Species,
    CapIndex,
    PlayerGrid,
    WorldInputs,
    IslandPlanner,
}

impl ConsumerId {
    pub const COUNT: usize = 6;

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsumerCursor {
    pub stamp: RevisionStamp,
    pub event_offset: usize,
    pub needs_full_rebuild: bool,
}

/// The overall revision plus one revision per domain; any rollover opens a new epoch on every line.
#[derive(Clone, Debug, Default)]
pub struct Revisions {
    overall: CheckedRevision,
    store_base: CheckedRevision,
    store_bounds: CheckedRevision,
    store_flags: CheckedRevision,
    store_synced: CheckedRevision,
    store_membership: CheckedRevision,
    store_transfer: CheckedRevision,
    riding: CheckedRevision,
    boat: CheckedRevision,
    mob_column: CheckedRevision,
    players: CheckedRevision,
    scoreboard: CheckedRevision,
    world: CheckedRevision,
    changed_at: [RevisionStamp; DOMAIN_COUNT],
}

impl Revisions {
    pub const fn new() -> Self {
        Self {
            overall: CheckedRevision::new(),
            store_base: CheckedRevision::new(),
            store_bounds: CheckedRevision::new(),
            store_flags: CheckedRevision::new(),
            store_synced: CheckedRevision::new(),
            store_membership: CheckedRevision::new(),
            store_transfer: CheckedRevision::new(),
            riding: CheckedRevision::new(),
            boat: CheckedRevision::new(),
            mob_column: CheckedRevision::new(),
            players: CheckedRevision::new(),
            scoreboard: CheckedRevision::new(),
            world: CheckedRevision::new(),
            changed_at: [RevisionStamp::ZERO; DOMAIN_COUNT],
        }
    }

    fn domain_mut(&mut self, domain: ChangeDomain) -> &mut CheckedRevision {
        match domain {
            ChangeDomain::StoreBase => &mut self.store_base,
            ChangeDomain::StoreBounds => &mut self.store_bounds,
            ChangeDomain::StoreFlags => &mut self.store_flags,
            ChangeDomain::StoreSynced => &mut self.store_synced,
            ChangeDomain::StoreMembership => &mut self.store_membership,
            ChangeDomain::StoreTransfer => &mut self.store_transfer,
            ChangeDomain::Riding => &mut self.riding,
            ChangeDomain::Boat => &mut self.boat,
            ChangeDomain::MobColumn => &mut self.mob_column,
            ChangeDomain::Players => &mut self.players,
            ChangeDomain::Scoreboard => &mut self.scoreboard,
            ChangeDomain::World => &mut self.world,
            ChangeDomain::All => &mut self.overall,
        }
    }

    /// Bumps `domain` and returns its stamp with whether any revision rolled over, which resets every epoch.
    pub fn bump(&mut self, domain: ChangeDomain) -> (RevisionStamp, bool) {
        let rolls = self.overall.rev() == u64::MAX
            || match domain.slot() {
                Some(_) => self.stamp(domain).rev == u64::MAX,
                None => ChangeDomain::SPECIFIC
                    .iter()
                    .any(|&each| self.stamp(each).rev == u64::MAX),
            };
        if rolls {
            return (self.reset_epoch(), true);
        }
        match domain.slot() {
            Some(_) => {
                self.domain_mut(domain).bump();
            }
            None => {
                for each in ChangeDomain::SPECIFIC {
                    self.domain_mut(each).bump();
                }
            }
        }
        let stamp = self.overall.bump();
        match domain.slot() {
            Some(slot) => self.changed_at[slot] = stamp,
            None => self.changed_at = [stamp; DOMAIN_COUNT],
        }
        (stamp, false)
    }

    pub const fn stamp(&self, domain: ChangeDomain) -> RevisionStamp {
        match domain {
            ChangeDomain::StoreBase => self.store_base.stamp(),
            ChangeDomain::StoreBounds => self.store_bounds.stamp(),
            ChangeDomain::StoreFlags => self.store_flags.stamp(),
            ChangeDomain::StoreSynced => self.store_synced.stamp(),
            ChangeDomain::StoreMembership => self.store_membership.stamp(),
            ChangeDomain::StoreTransfer => self.store_transfer.stamp(),
            ChangeDomain::Riding => self.riding.stamp(),
            ChangeDomain::Boat => self.boat.stamp(),
            ChangeDomain::MobColumn => self.mob_column.stamp(),
            ChangeDomain::Players => self.players.stamp(),
            ChangeDomain::Scoreboard => self.scoreboard.stamp(),
            ChangeDomain::World => self.world.stamp(),
            ChangeDomain::All => self.overall.stamp(),
        }
    }

    /// The overall stamp at which `domain` last changed.
    const fn changed_at(&self, domain: ChangeDomain) -> RevisionStamp {
        match domain.slot() {
            Some(slot) => self.changed_at[slot],
            None => self.overall.stamp(),
        }
    }

    pub const fn overall(&self) -> RevisionStamp {
        self.overall.stamp()
    }

    pub fn reset_epoch(&mut self) -> RevisionStamp {
        for each in ChangeDomain::SPECIFIC {
            self.domain_mut(each).reset_epoch();
        }
        let stamp = self.overall.reset_epoch();
        self.changed_at = [stamp; DOMAIN_COUNT];
        stamp
    }

    /// Every overall epoch rollover, whether from overflow, a domain rollover or an explicit reset.
    pub const fn overflow_count(&self) -> u64 {
        self.overall.overflow_count()
    }
}

/// Changes recorded since every consumer last caught up; past `max_events` it refuses events.
#[derive(Clone, Debug)]
pub struct ChangeSet {
    events: Vec<OccupantChange>,
    dirty_occupants: Vec<ServerOccupant>,
    dirty_set: FxHashSet<ServerOccupant>, // LOOKUP
    max_events: usize,
}

impl Default for ChangeSet {
    fn default() -> Self {
        Self::new()
    }
}

impl ChangeSet {
    pub const DEFAULT_MAX_EVENTS: usize = 16_384;

    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            dirty_occupants: Vec::new(),
            dirty_set: FxHashSet::default(),
            max_events: Self::DEFAULT_MAX_EVENTS,
        }
    }

    /// Appends `change`, or returns `false` without it once `max_events` are held.
    #[must_use]
    pub fn record(&mut self, change: OccupantChange) -> bool {
        if self.events.len() >= self.max_events {
            return false;
        }
        self.events.push(change);
        if self.dirty_set.insert(change.occupant) {
            self.dirty_occupants.push(change.occupant);
        }
        true
    }

    pub fn events(&self) -> &[OccupantChange] {
        &self.events
    }

    pub fn dirty_occupants(&self) -> &[ServerOccupant] {
        &self.dirty_occupants
    }

    pub fn clear(&mut self) {
        self.events.clear();
        self.dirty_occupants.clear();
        self.dirty_set.clear();
    }
}

/// One level instance's change feed: revisions, the shared change set and a cursor per consumer.
#[derive(Clone, Debug)]
pub struct TurnChanges {
    level: Option<LevelInstance>,
    revisions: Revisions,
    changes: ChangeSet,
    cursors: [ConsumerCursor; ConsumerId::COUNT],
    discontinuity_count: u64,
    last_discontinuity: Option<ChangeReason>,
}

impl Default for TurnChanges {
    fn default() -> Self {
        Self::new(None)
    }
}

impl TurnChanges {
    pub fn new(level: Option<LevelInstance>) -> Self {
        let cursor = ConsumerCursor {
            needs_full_rebuild: true,
            ..ConsumerCursor::default()
        };
        Self {
            level,
            revisions: Revisions::new(),
            changes: ChangeSet::new(),
            cursors: [cursor; ConsumerId::COUNT],
            discontinuity_count: 0,
            last_discontinuity: None,
        }
    }

    pub const fn level(&self) -> Option<LevelInstance> {
        self.level
    }

    /// Binds the feed to `level`; any other instance than the bound one invalidates every derivation and returns `false`.
    pub fn ensure_level(&mut self, level: LevelInstance) -> bool {
        if self.level == Some(level) {
            return true;
        }
        self.invalidate_all(ChangeReason::LevelSwap);
        self.level = Some(level);
        false
    }

    pub fn record_occupant(
        &mut self,
        occupant: ServerOccupant,
        old_domain: ChangeDomain,
        new_domain: ChangeDomain,
        reason: ChangeReason,
    ) -> RevisionStamp {
        let rolled = old_domain != new_domain && self.revisions.bump(old_domain).1;
        let (stamp, rolled_new) = self.revisions.bump(new_domain);
        if rolled || rolled_new {
            self.discontinuity(ChangeReason::EpochReset);
            return self.revisions.overall();
        }
        if self.cursors.iter().all(|cursor| cursor.needs_full_rebuild) {
            return stamp;
        }
        let recorded = self.changes.record(OccupantChange {
            occupant,
            old_domain,
            new_domain,
            reason,
            stamp,
        });
        if !recorded {
            return self.invalidate_all(ChangeReason::Discontinuity);
        }
        stamp
    }

    pub fn record_entity(
        &mut self,
        key: EntityKey,
        old_domain: ChangeDomain,
        new_domain: ChangeDomain,
        reason: ChangeReason,
    ) -> RevisionStamp {
        self.record_occupant(ServerOccupant::Entity(key), old_domain, new_domain, reason)
    }

    /// Bumps `domain` without an occupant event; a level swap, discontinuity or epoch reset invalidates everything.
    pub fn record_domain(&mut self, domain: ChangeDomain, reason: ChangeReason) -> RevisionStamp {
        if reason.breaks_continuity() {
            return self.invalidate_all(reason);
        }
        let (stamp, rolled) = self.revisions.bump(domain);
        if rolled {
            self.discontinuity(ChangeReason::EpochReset);
        }
        stamp
    }

    /// A rollback of one occupant is an event; a rollback with no occupant named invalidates every derivation.
    pub fn record_rollback(
        &mut self,
        occupant: Option<ServerOccupant>,
        domain: ChangeDomain,
    ) -> RevisionStamp {
        match occupant {
            Some(occupant) => {
                self.record_occupant(occupant, domain, domain, ChangeReason::Rollback)
            }
            None => self.invalidate_all(ChangeReason::Rollback),
        }
    }

    pub fn invalidate_all(&mut self, reason: ChangeReason) -> RevisionStamp {
        let stamp = self.revisions.reset_epoch();
        self.discontinuity(reason);
        stamp
    }

    /// Every consumer rebuilds and the obsolete events go, so a consumer that acks reads events again at once.
    fn discontinuity(&mut self, reason: ChangeReason) {
        self.discontinuity_count = self.discontinuity_count.saturating_add(1);
        self.last_discontinuity = Some(reason);
        self.changes.clear();
        for cursor in &mut self.cursors {
            cursor.needs_full_rebuild = true;
            cursor.event_offset = 0;
        }
    }

    pub const fn revisions(&self) -> &Revisions {
        &self.revisions
    }

    pub fn changes(&self) -> &ChangeSet {
        &self.changes
    }

    pub const fn discontinuity_count(&self) -> u64 {
        self.discontinuity_count
    }

    pub const fn last_discontinuity(&self) -> Option<ChangeReason> {
        self.last_discontinuity
    }

    pub const fn cursor(&self, consumer: ConsumerId) -> ConsumerCursor {
        self.cursors[consumer.index()]
    }

    /// Whether `domain` changed after `consumer` last caught up, or the consumer must rebuild.
    pub fn is_consumer_dirty(&self, consumer: ConsumerId, domain: ChangeDomain) -> bool {
        let cursor = self.cursors[consumer.index()];
        cursor.needs_full_rebuild || self.revisions.changed_at(domain) > cursor.stamp
    }

    pub fn consumer_needs_rebuild(&self, consumer: ConsumerId) -> bool {
        self.cursors[consumer.index()].needs_full_rebuild
    }

    pub fn pending_for(&self, consumer: ConsumerId) -> &[OccupantChange] {
        let cursor = self.cursors[consumer.index()];
        let events = self.changes.events();
        if cursor.needs_full_rebuild || cursor.event_offset >= events.len() {
            return &[];
        }
        &events[cursor.event_offset..]
    }

    /// Moves only `consumer` to the present; the change set empties once every consumer reading events has caught up.
    pub fn ack_consumer(&mut self, consumer: ConsumerId) {
        let len = self.changes.events().len();
        let overall = self.revisions.overall();
        let cursor = &mut self.cursors[consumer.index()];
        cursor.stamp = overall;
        cursor.event_offset = len;
        cursor.needs_full_rebuild = false;
        let all_caught_up = self
            .cursors
            .iter()
            .all(|cursor| cursor.needs_full_rebuild || cursor.event_offset == len);
        if all_caught_up {
            self.changes.clear();
            for cursor in &mut self.cursors {
                cursor.event_offset = 0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CONSUMERS: [ConsumerId; ConsumerId::COUNT] = [
        ConsumerId::Seen,
        ConsumerId::Species,
        ConsumerId::CapIndex,
        ConsumerId::PlayerGrid,
        ConsumerId::WorldInputs,
        ConsumerId::IslandPlanner,
    ];

    fn entity(slot: u32) -> ServerOccupant {
        ServerOccupant::Entity(EntityKey::from_parts(slot, 1))
    }

    fn level(raw: u64) -> LevelInstance {
        LevelInstance::new(raw).unwrap()
    }

    fn caught_up(level_raw: u64) -> TurnChanges {
        let mut feed = TurnChanges::new(Some(level(level_raw)));
        for consumer in ALL_CONSUMERS {
            feed.ack_consumer(consumer);
        }
        feed
    }

    #[test]
    fn checked_bump_is_monotone() {
        let mut revision = CheckedRevision::new();
        let a = revision.bump();
        let b = revision.bump();
        assert_eq!(a, RevisionStamp::new(0, 1));
        assert_eq!(b, RevisionStamp::new(0, 2));
        assert!(b > a);
        assert_eq!(revision.overflow_count(), 0);
    }

    #[test]
    fn checked_bump_at_max_opens_a_new_epoch_instead_of_wrapping() {
        let mut revision = CheckedRevision::with_raw(3, u64::MAX);
        let before = revision.stamp();
        let after = revision.bump();
        assert_eq!(after, RevisionStamp::new(4, 0));
        assert!(after > before);
        assert_eq!(revision.overflow_count(), 1);
        assert_eq!(revision.bump(), RevisionStamp::new(4, 1));
    }

    #[test]
    #[should_panic(expected = "revision epoch exhausted")]
    fn checked_bump_refuses_to_wrap_the_epoch() {
        CheckedRevision::with_raw(u64::MAX, u64::MAX).bump();
    }

    #[test]
    fn a_domain_rollover_closes_the_overall_epoch() {
        let mut revisions = Revisions::new();
        revisions.riding = CheckedRevision::with_raw(0, u64::MAX);
        let (stamp, rolled) = revisions.bump(ChangeDomain::Riding);
        assert!(rolled);
        assert_eq!(stamp, RevisionStamp::new(1, 0));
        assert_eq!(revisions.overall(), stamp);
        assert_eq!(
            revisions.stamp(ChangeDomain::Riding),
            RevisionStamp::new(1, 0)
        );
        assert_eq!(revisions.overflow_count(), 1);
        let (next, rolled) = revisions.bump(ChangeDomain::Boat);
        assert!(!rolled);
        assert_eq!(next, RevisionStamp::new(1, 1));
        assert_eq!(
            revisions.stamp(ChangeDomain::Boat),
            RevisionStamp::new(1, 1)
        );
    }

    #[test]
    fn a_domain_rollover_is_a_discontinuity_for_every_consumer() {
        let mut feed = caught_up(1);
        feed.record_domain(ChangeDomain::World, ChangeReason::BaseWrite);
        for consumer in ALL_CONSUMERS {
            feed.ack_consumer(consumer);
        }
        feed.revisions.riding = CheckedRevision::with_raw(0, u64::MAX);
        feed.record_entity(
            EntityKey::from_parts(1, 1),
            ChangeDomain::Riding,
            ChangeDomain::Riding,
            ChangeReason::RideAttach,
        );
        assert_eq!(feed.discontinuity_count(), 1);
        assert_eq!(feed.last_discontinuity(), Some(ChangeReason::EpochReset));
        for consumer in ALL_CONSUMERS {
            assert!(feed.consumer_needs_rebuild(consumer));
            assert!(feed.is_consumer_dirty(consumer, ChangeDomain::World));
            assert!(feed.pending_for(consumer).is_empty());
        }
        assert!(feed.changes().events().is_empty());
    }

    #[test]
    fn ensure_level_keeps_the_same_instance_and_invalidates_another() {
        let mut feed = caught_up(1);
        assert!(feed.ensure_level(level(1)));
        assert_eq!(feed.discontinuity_count(), 0);
        assert!(!feed.consumer_needs_rebuild(ConsumerId::Seen));
        assert!(!feed.ensure_level(level(2)));
        assert_eq!(feed.level(), Some(level(2)));
        assert_eq!(feed.discontinuity_count(), 1);
        assert_eq!(feed.last_discontinuity(), Some(ChangeReason::LevelSwap));
        for consumer in ALL_CONSUMERS {
            assert!(feed.consumer_needs_rebuild(consumer));
        }
        assert!(feed.ensure_level(level(2)));
        assert_eq!(feed.discontinuity_count(), 1);
    }

    #[test]
    fn consumers_ack_independently_and_keep_unread_changes() {
        let mut feed = caught_up(1);
        feed.record_entity(
            EntityKey::from_parts(1, 1),
            ChangeDomain::MobColumn,
            ChangeDomain::MobColumn,
            ChangeReason::MutGrant,
        );
        assert!(feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::MobColumn));
        assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::Riding));
        feed.ack_consumer(ConsumerId::Seen);
        assert!(feed.pending_for(ConsumerId::Seen).is_empty());
        assert!(!feed.is_consumer_dirty(ConsumerId::Seen, ChangeDomain::MobColumn));
        feed.record_occupant(
            entity(2),
            ChangeDomain::StoreBase,
            ChangeDomain::StoreBase,
            ChangeReason::BaseWrite,
        );
        assert_eq!(feed.pending_for(ConsumerId::Seen).len(), 1);
        assert_eq!(feed.pending_for(ConsumerId::Seen)[0].occupant, entity(2));
        let species = feed.pending_for(ConsumerId::Species);
        assert_eq!(species.len(), 2);
        assert_eq!(species[0].occupant, entity(1));
        assert_eq!(feed.changes().dirty_occupants(), &[entity(1), entity(2)]);
        for consumer in ALL_CONSUMERS {
            feed.ack_consumer(consumer);
        }
        assert!(feed.changes().events().is_empty());
        assert!(feed.changes().dirty_occupants().is_empty());
        feed.record_occupant(
            entity(3),
            ChangeDomain::Riding,
            ChangeDomain::Riding,
            ChangeReason::RideAttach,
        );
        assert_eq!(feed.pending_for(ConsumerId::IslandPlanner).len(), 1);
    }

    #[test]
    fn rollback_of_one_occupant_is_an_event_and_an_unnamed_rollback_invalidates() {
        let mut feed = caught_up(1);
        let stamp = feed.record_rollback(Some(entity(4)), ChangeDomain::StoreSynced);
        let pending = feed.pending_for(ConsumerId::CapIndex);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].reason, ChangeReason::Rollback);
        assert_eq!(pending[0].stamp, stamp);
        assert_eq!(feed.discontinuity_count(), 0);
        feed.record_rollback(None, ChangeDomain::StoreSynced);
        assert_eq!(feed.discontinuity_count(), 1);
        assert!(feed.consumer_needs_rebuild(ConsumerId::CapIndex));
        assert!(feed.pending_for(ConsumerId::CapIndex).is_empty());
    }

    fn base_write(feed: &mut TurnChanges, slot: u32) -> RevisionStamp {
        feed.record_occupant(
            entity(slot),
            ChangeDomain::StoreBase,
            ChangeDomain::StoreBase,
            ChangeReason::BaseWrite,
        )
    }

    #[test]
    fn the_event_cap_turns_into_a_full_rebuild_and_stops_growing() {
        let mut feed = caught_up(1);
        feed.changes.max_events = 2;
        let before = feed.revisions().overall();
        let _ = base_write(&mut feed, 0);
        let _ = base_write(&mut feed, 1);
        let returned_stamp = base_write(&mut feed, 2);
        assert!(returned_stamp.epoch > before.epoch);
        assert_eq!(returned_stamp, feed.revisions().overall());
        assert_eq!(feed.discontinuity_count(), 1);
        for slot in 3..5 {
            let _ = base_write(&mut feed, slot);
        }
        assert_eq!(feed.discontinuity_count(), 1);
        assert_eq!(feed.last_discontinuity(), Some(ChangeReason::Discontinuity));
        assert!(feed.changes().events().is_empty());
        for consumer in ALL_CONSUMERS {
            assert!(feed.consumer_needs_rebuild(consumer));
        }
    }

    #[test]
    fn a_lone_consumer_reads_events_again_after_the_cap_overflows() {
        let mut feed = caught_up(1);
        feed.changes.max_events = 2;
        for slot in 0..3 {
            base_write(&mut feed, slot);
        }
        assert!(feed.consumer_needs_rebuild(ConsumerId::Seen));
        feed.ack_consumer(ConsumerId::Seen);
        for round in 0..4 {
            base_write(&mut feed, 10 + round);
            assert!(!feed.consumer_needs_rebuild(ConsumerId::Seen));
            let pending = feed.pending_for(ConsumerId::Seen);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].occupant, entity(10 + round));
            feed.ack_consumer(ConsumerId::Seen);
        }
        assert_eq!(feed.discontinuity_count(), 1);
        for consumer in &ALL_CONSUMERS[1..] {
            assert!(feed.consumer_needs_rebuild(*consumer));
        }
    }
}
