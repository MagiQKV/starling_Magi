use std::fmt;

use mod_api::EntityId;
use sunrise_core::{
    LevelKey,
    geometry::{Aabb, Vec3},
    nbt::Tag,
};

use super::{
    base::{BaseFlags, RemovalReason},
    codec::RetainedBranch,
    departures::DepartureMark,
    entity_store::{PlayerSyncedBody, RuntimeBits},
    key::{EntityKey, Occupant},
    level_lifetime::{LevelInstance, LevelLifetime, LevelPin},
    owner::DirectoryRow,
    riding::{RideState, RideUndo},
    section_index::SectionSeat,
    synced::write::{SyncedJournalSink, SyncedSnapshotValue, SyncedUndoEntry},
    tags::{BodyUndoTags, TagUndoSlot},
};
use crate::{
    fast_hash::FxHashSet,
    lan::{
        player_record::PlayerBody,
        track::{LevelAtRest, TrackOutput, TrackerUndo, lifecycle::TrackerScopeSink},
    },
};

pub use super::synced::identity::{CanonicalId, SlotIdentity};

pub const CAPTURE_SCAN_THRESHOLD: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DerivedUndo {
    Bounds {
        width: f32,
        height: f32,
        eye_height: f32,
        aabb: Aabb,
    },
    PositionCodecBase(Vec3),
    LatchFlags(u32),
    Position(Vec3),
    DragonPartBounds {
        part: u8,
        aabb: Aabb,
    },
    ArmorStandBoundsFlags(i8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnsyncedBaseSnapshot {
    pub velocity: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fall_distance: f64,
    pub fire_ticks: i32,
    pub portal_cooldown: i32,
    pub tick_count: u32,
    pub flags: BaseFlags,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsyncedBodySnapshot {
    Mob { ai_cooldown: u32 },
    Dragon { ai_cooldown: u32 },
    Item { pickup_delay: i16 },
    Display { interpolation_ticks: i32 },
    Cloud { wait_time: i32 },
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnsyncedPlayerSnapshot {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub portal_cooldown: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CaptureKey<O: Occupant> {
    Synced { at: O, slot: u8 },
    BodyTags { at: O },
    UnsyncedBase { key: EntityKey },
    UnsyncedBody { key: EntityKey },
    UnsyncedPlayer { body: PlayerBody },
    PlayerUnknownNbt { body: PlayerBody },
    PlayerRetained { body: PlayerBody },
    Runtime { key: EntityKey },
    UnknownNbt { key: EntityKey },
}

#[derive(Debug)]
pub enum Inverse<O: Occupant> {
    Spawned {
        key: EntityKey,
        directory: Option<DirectoryRow>,
        part_ids: Vec<EntityId>,
        seat: Option<SectionSeat>,
        ticked: bool,
    },
    Removed {
        key: EntityKey,
        was_reason: Option<RemovalReason>,
        directory: Option<DirectoryRow>,
        seat: Option<SectionSeat>,
        tick: Option<u32>,
    },
    Moved {
        at: O,
        from_pos: Vec3,
        from_seat: Option<SectionSeat>,
        to_seat: Option<SectionSeat>,
    },
    Rode(RideUndo<O>),
    RideState {
        vehicle: O,
        was: Option<RideState>,
    },
    Ticking {
        o: O,
        was: Option<u32>,
    },
    Synced {
        at: O,
        slot: u8,
        was: SyncedSnapshotValue,
        was_dirty: bool,
    },
    Derived {
        at: O,
        undo: DerivedUndo,
    },
    Tracker(TrackerUndo<PlayerBody>),
    BodyTags {
        at: O,
        was: BodyUndoTags,
    },
    RemovalFlag {
        key: EntityKey,
        was: Option<RemovalReason>,
    },
    BaseSnapshot {
        key: EntityKey,
        before: UnsyncedBaseSnapshot,
    },
    BodySnapshot {
        key: EntityKey,
        before: UnsyncedBodySnapshot,
    },
    PlayerBaseSnapshot {
        body: PlayerBody,
        before: UnsyncedPlayerSnapshot,
    },
    PlayerUnknownNbt {
        body: PlayerBody,
        before: Vec<(String, Tag)>,
    },
    PlayerRetained {
        body: PlayerBody,
        before: Vec<RetainedBranch<EntityId>>,
    },
    PlayerBodyRegistered {
        body: PlayerBody,
    },
    PlayerBodyUnregistered {
        body: PlayerBody,
        data: Box<PlayerSyncedBody>,
    },
    PlayerDirectoryBound {
        row: DirectoryRow,
    },
    PlayerDirectoryUnbound {
        row: DirectoryRow,
    },
    Runtime {
        key: EntityKey,
        was: RuntimeBits,
    },
    UnknownNbt {
        key: EntityKey,
        was: Vec<(String, Tag)>,
    },
}

impl<O: Occupant> Inverse<O> {
    #[inline]
    pub const fn capture_key(&self) -> Option<CaptureKey<O>> {
        match self {
            Self::Synced { at, slot, .. } => Some(CaptureKey::Synced {
                at: *at,
                slot: *slot,
            }),
            Self::BodyTags { at, .. } => Some(CaptureKey::BodyTags { at: *at }),
            Self::BaseSnapshot { key, .. } => Some(CaptureKey::UnsyncedBase { key: *key }),
            Self::BodySnapshot { key, .. } => Some(CaptureKey::UnsyncedBody { key: *key }),
            Self::PlayerBaseSnapshot { body, .. } => {
                Some(CaptureKey::UnsyncedPlayer { body: *body })
            }
            Self::PlayerUnknownNbt { body, .. } => {
                Some(CaptureKey::PlayerUnknownNbt { body: *body })
            }
            Self::PlayerRetained { body, .. } => Some(CaptureKey::PlayerRetained { body: *body }),
            Self::Runtime { key, .. } => Some(CaptureKey::Runtime { key: *key }),
            Self::UnknownNbt { key, .. } => Some(CaptureKey::UnknownNbt { key: *key }),
            Self::Spawned { .. }
            | Self::Removed { .. }
            | Self::Moved { .. }
            | Self::Rode(_)
            | Self::RideState { .. }
            | Self::Ticking { .. }
            | Self::Derived { .. }
            | Self::Tracker(_)
            | Self::RemovalFlag { .. }
            | Self::PlayerBodyRegistered { .. }
            | Self::PlayerBodyUnregistered { .. }
            | Self::PlayerDirectoryBound { .. }
            | Self::PlayerDirectoryUnbound { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeFrame {
    pub inverse_start: usize,
    pub notices_start: usize,
    pub departures_mark: DepartureMark,
    pub removals_start: usize,
    pub stream_start: usize,
    pub capture_count: usize,
    pub using_set: bool,
}

#[derive(Debug)]
pub enum CommitOutcome {
    Nested,
    Root,
}

/// The level's tracker stream in emission order; while a scope is open, entry `base + i` carries rollback scope `rollback_scopes[i]` (0 survives every abort, d > 0 belongs to open scope depth d).
#[derive(Debug, Default)]
struct TrackStream {
    outputs: Vec<TrackOutput>,
    base: usize,
    rollback_scopes: Vec<u32>,
}

impl TrackStream {
    #[inline]
    fn outputs(&self) -> &[TrackOutput] {
        &self.outputs
    }

    fn open_root(&mut self) {
        debug_assert!(self.rollback_scopes.is_empty());
        self.base = self.outputs.len();
    }

    fn push(&mut self, output: TrackOutput, open: bool, rollback_scope: u32) {
        if open {
            self.rollback_scopes.push(rollback_scope);
        }
        self.outputs.push(output);
    }

    fn commit(&mut self, depth: u32, from: usize) {
        if depth == 1 {
            self.rollback_scopes.clear();
            return;
        }
        for scope in &mut self.rollback_scopes[from - self.base..] {
            if *scope == depth {
                *scope = depth - 1;
            }
        }
    }

    fn abort(&mut self, depth: u32, from: usize) {
        let mut kept = from;
        for read in from..self.outputs.len() {
            if self.rollback_scopes[read - self.base] < depth {
                self.outputs.swap(kept, read);
                self.rollback_scopes
                    .swap(kept - self.base, read - self.base);
                kept += 1;
            }
        }
        self.outputs.truncate(kept);
        self.rollback_scopes.truncate(kept - self.base);
        if depth == 1 {
            self.rollback_scopes.clear();
        }
    }

    fn at_rest(&mut self) -> &mut Vec<TrackOutput> {
        debug_assert!(self.rollback_scopes.is_empty());
        &mut self.outputs
    }
}

#[derive(Debug)]
pub struct AbortedScope<O: Occupant> {
    pub frame: ScopeFrame,
    pub reversed: Vec<Inverse<O>>,
    pub released_pin: Option<LevelPin>,
}

struct TagCaptureScratch<O> {
    taken: bool,
    target: Option<O>,
    captured: Option<BodyUndoTags>,
}

impl<O> TagCaptureScratch<O> {
    const fn new() -> Self {
        Self {
            taken: false,
            target: None,
            captured: None,
        }
    }
}

pub struct LevelJournal<O: Occupant> {
    level: LevelLifetime,
    pin: Option<LevelPin>,
    inverse: Vec<Inverse<O>>,
    scopes: Vec<ScopeFrame>,
    active_sets: Vec<Option<FxHashSet<CaptureKey<O>>>>,
    free_sets: Vec<FxHashSet<CaptureKey<O>>>,
    stream: TrackStream,
    tag_scratch: TagCaptureScratch<O>,
}

impl<O: Occupant> LevelJournal<O> {
    pub fn new(level: LevelLifetime) -> Self {
        Self {
            level,
            pin: None,
            inverse: Vec::new(),
            scopes: Vec::new(),
            active_sets: Vec::new(),
            free_sets: Vec::new(),
            stream: TrackStream::default(),
            tag_scratch: TagCaptureScratch::new(),
        }
    }

    #[inline]
    pub const fn lifetime(&self) -> LevelLifetime {
        self.level
    }

    #[inline]
    pub const fn instance(&self) -> LevelInstance {
        self.level.instance
    }

    #[inline]
    pub const fn level(&self) -> LevelKey {
        self.level.key
    }

    #[inline]
    pub fn held_pin(&self) -> Option<&LevelPin> {
        self.pin.as_ref()
    }

    #[inline]
    pub fn is_pinned(&self) -> bool {
        self.pin.is_some()
    }

    #[inline]
    pub fn depth(&self) -> usize {
        self.scopes.len()
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        !self.scopes.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.inverse.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inverse.is_empty()
    }

    #[inline]
    pub fn inverse(&self) -> &[Inverse<O>] {
        &self.inverse
    }

    #[inline]
    pub fn scopes(&self) -> &[ScopeFrame] {
        &self.scopes
    }

    #[inline]
    pub fn current_frame(&self) -> Option<&ScopeFrame> {
        self.scopes.last()
    }

    /// Every tracker output not yet delivered, in emission order, including those an abort would still drop.
    #[inline]
    pub fn track_stream(&self) -> &[TrackOutput] {
        self.stream.outputs()
    }

    /// The stream as a plain buffer for at-rest emitters; every entry in it already survives any abort.
    pub fn track_stream_at_rest(&mut self) -> &mut Vec<TrackOutput> {
        debug_assert!(!self.is_open(), "the tracker stream is lent only at rest");
        self.stream.at_rest()
    }

    /// Hands every output to delivery; only at rest, so no drained entry can still be rolled back.
    pub fn drain_track_stream(&mut self) -> std::vec::Drain<'_, TrackOutput> {
        debug_assert!(!self.is_open(), "the tracker stream drains only at rest");
        self.stream.at_rest().drain(..)
    }

    /// Appends a journaled output: an abort of the current scope drops it, a commit hands it to the parent scope.
    pub fn emit_track_output(&mut self, output: TrackOutput) {
        let depth = self.scope_depth();
        self.emit_track_output_in(output, depth);
    }

    /// Appends an output that an abort of open scope `scope` (or any shallower one) drops and deeper aborts keep; 0 survives every abort.
    pub fn emit_track_output_in(&mut self, output: TrackOutput, scope: u32) {
        let depth = self.scope_depth();
        assert!(
            scope <= depth,
            "rollback scope {scope} is not open (depth {depth})"
        );
        self.stream.push(output, depth > 0, scope);
    }

    fn scope_depth(&self) -> u32 {
        u32::try_from(self.scopes.len()).expect("scope depth fits in u32")
    }

    #[inline]
    pub fn level_at_rest(&self) -> Option<LevelAtRest> {
        LevelAtRest::assert_at_rest(self.depth())
    }

    pub fn pooled_set_count(&self) -> usize {
        self.free_sets.len()
    }

    pub fn begin_scope_pinned(
        &mut self,
        notices_start: usize,
        departures_mark: DepartureMark,
        removals_start: usize,
        pin: LevelPin,
    ) -> usize {
        self.begin_scope_inner(notices_start, departures_mark, removals_start, Some(pin))
    }

    pub fn begin_nested_scope(
        &mut self,
        notices_start: usize,
        departures_mark: DepartureMark,
        removals_start: usize,
    ) -> usize {
        assert!(self.is_open(), "nested scope requires an open root scope");
        self.begin_scope_inner(notices_start, departures_mark, removals_start, None)
    }

    fn begin_scope_inner(
        &mut self,
        notices_start: usize,
        departures_mark: DepartureMark,
        removals_start: usize,
        pin: Option<LevelPin>,
    ) -> usize {
        self.flush_pending_tag_undo();
        if let Some(pin) = pin {
            assert_eq!(
                pin.lifetime(),
                self.level,
                "journal pin must match exact level lifetime"
            );
            if self.pin.is_none() {
                self.pin = Some(pin);
            }
        }
        if self.scopes.is_empty() {
            self.stream.open_root();
        }
        let frame = ScopeFrame {
            inverse_start: self.inverse.len(),
            notices_start,
            departures_mark,
            removals_start,
            stream_start: self.stream.outputs().len(),
            capture_count: 0,
            using_set: false,
        };
        self.scopes.push(frame);
        self.active_sets.push(None);
        self.scopes.len()
    }

    pub fn is_captured_in_current(&mut self, key: CaptureKey<O>) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let start = self.scopes[scope_idx].inverse_start;
        self.scope_has_captured_in_range(scope_idx, start, key)
    }

    pub fn push_inverse(&mut self, inverse: Inverse<O>) {
        self.flush_pending_tag_undo();
        if !self.is_open() {
            return;
        }
        if let Some(key) = inverse.capture_key() {
            let scope_idx = self.scopes.len() - 1;
            let start = self.scopes[scope_idx].inverse_start;
            if self.scope_has_captured_in_range(scope_idx, start, key) {
                return;
            }
            self.inverse.push(inverse);
            self.register_capture_in_scope(scope_idx, key);
        } else {
            self.inverse.push(inverse);
        }
    }

    pub fn record_synced(
        &mut self,
        at: O,
        slot: u8,
        was: SyncedSnapshotValue,
        was_dirty: bool,
    ) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let key = CaptureKey::Synced { at, slot };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, key) {
            return false;
        }
        self.inverse.push(Inverse::Synced {
            at,
            slot,
            was,
            was_dirty,
        });
        self.register_capture_in_scope(scope_idx, key);
        true
    }

    pub fn record_derived(&mut self, at: O, undo: DerivedUndo) {
        self.push_inverse(Inverse::Derived { at, undo });
    }

    pub fn record_rode(&mut self, undo: RideUndo<O>) {
        self.push_inverse(Inverse::Rode(undo));
    }

    pub fn record_ride_state(&mut self, vehicle: O, was: Option<RideState>) {
        self.push_inverse(Inverse::RideState { vehicle, was });
    }

    pub fn record_tracker(&mut self, undo: TrackerUndo<PlayerBody>) {
        self.push_inverse(Inverse::Tracker(undo));
    }

    pub fn record_base_snapshot(&mut self, key: EntityKey, before: UnsyncedBaseSnapshot) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::UnsyncedBase { key };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse.push(Inverse::BaseSnapshot { key, before });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_body_snapshot(&mut self, key: EntityKey, before: UnsyncedBodySnapshot) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::UnsyncedBody { key };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse.push(Inverse::BodySnapshot { key, before });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_player_base_snapshot(
        &mut self,
        body: PlayerBody,
        before: UnsyncedPlayerSnapshot,
    ) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::UnsyncedPlayer { body };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse
            .push(Inverse::PlayerBaseSnapshot { body, before });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_player_unknown_nbt(
        &mut self,
        body: PlayerBody,
        before: Vec<(String, Tag)>,
    ) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::PlayerUnknownNbt { body };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse
            .push(Inverse::PlayerUnknownNbt { body, before });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_player_retained(
        &mut self,
        body: PlayerBody,
        before: Vec<RetainedBranch<EntityId>>,
    ) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::PlayerRetained { body };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse.push(Inverse::PlayerRetained { body, before });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_runtime(&mut self, key: EntityKey, was: RuntimeBits) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::Runtime { key };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse.push(Inverse::Runtime { key, was });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_unknown_nbt(&mut self, key: EntityKey, was: Vec<(String, Tag)>) -> bool {
        self.flush_pending_tag_undo();
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let capture = CaptureKey::UnknownNbt { key };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, capture) {
            return false;
        }
        self.inverse.push(Inverse::UnknownNbt { key, was });
        self.register_capture_in_scope(scope_idx, capture);
        true
    }

    pub fn record_body_tags(&mut self, at: O, was: BodyUndoTags) -> bool {
        self.flush_pending_tag_undo();
        self.record_body_tags_inner(at, was)
    }

    fn record_body_tags_inner(&mut self, at: O, was: BodyUndoTags) -> bool {
        let Some(scope_idx) = self.scopes.len().checked_sub(1) else {
            return false;
        };
        let key = CaptureKey::BodyTags { at };
        let start = self.scopes[scope_idx].inverse_start;
        if self.scope_has_captured_in_range(scope_idx, start, key) {
            return false;
        }
        self.inverse.push(Inverse::BodyTags { at, was });
        self.register_capture_in_scope(scope_idx, key);
        true
    }

    pub fn has_synced_capture(&mut self, at: O) -> bool {
        self.flush_pending_tag_undo();
        self.inverse
            .iter()
            .any(|inv| matches!(inv, Inverse::Synced { at: target, .. } if *target == at))
    }

    pub fn commit_scope(&mut self) -> Option<CommitOutcome> {
        let (outcome, _released_pin) = self.commit_scope_keep_pin()?;
        Some(outcome)
    }

    pub(super) fn commit_scope_keep_pin(&mut self) -> Option<(CommitOutcome, Option<LevelPin>)> {
        self.flush_pending_tag_undo();
        let depth = self.scope_depth();
        let child = self.scopes.pop()?;
        self.stream.commit(depth, child.stream_start);
        if let Some(mut set) = self.active_sets.pop().flatten() {
            set.clear();
            self.free_sets.push(set);
        }
        if self.scopes.is_empty() {
            self.inverse.clear();
            let released_pin = self.pin.take();
            return Some((CommitOutcome::Root, released_pin));
        }
        if child.capture_count == 0 {
            return Some((CommitOutcome::Nested, None));
        }
        let parent_idx = self.scopes.len() - 1;
        let parent_start = self.scopes[parent_idx].inverse_start;
        let child_records: Vec<Inverse<O>> = self.inverse.drain(child.inverse_start..).collect();
        for record in child_records {
            if let Some(key) = record.capture_key() {
                if self.scope_has_captured_in_range(parent_idx, parent_start, key) {
                    continue;
                }
                self.inverse.push(record);
                self.register_capture_in_scope(parent_idx, key);
            } else {
                self.inverse.push(record);
            }
        }
        Some((CommitOutcome::Nested, None))
    }

    pub fn abort_scope(&mut self) -> Option<AbortedScope<O>> {
        self.flush_pending_tag_undo();
        let depth = self.scope_depth();
        let frame = self.scopes.pop()?;
        if let Some(mut set) = self.active_sets.pop().flatten() {
            set.clear();
            self.free_sets.push(set);
        }
        self.stream.abort(depth, frame.stream_start);
        let reversed: Vec<Inverse<O>> = self.inverse.drain(frame.inverse_start..).rev().collect();
        let released_pin = self.scopes.is_empty().then(|| self.pin.take()).flatten();
        Some(AbortedScope {
            frame,
            reversed,
            released_pin,
        })
    }

    pub(super) fn prepare_tag_slot(&mut self, at: O) -> Option<TagUndoSlot<'_>> {
        self.flush_pending_tag_undo();
        if !self.is_open() {
            return None;
        }
        let already = self.is_captured_in_current(CaptureKey::BodyTags { at });
        debug_assert!(self.tag_scratch.captured.is_none());
        self.tag_scratch.taken = already;
        self.tag_scratch.target = (!already).then_some(at);
        Some(TagUndoSlot::into_slot(
            &mut self.tag_scratch.taken,
            &mut self.tag_scratch.captured,
        ))
    }

    pub(crate) fn flush_pending_tag_undo(&mut self) {
        let Some(at) = self.tag_scratch.target.take() else {
            return;
        };
        if let Some(was) = self.tag_scratch.captured.take() {
            self.record_body_tags_inner(at, was);
        }
    }

    fn scope_has_captured_in_range(
        &self,
        scope_idx: usize,
        start: usize,
        key: CaptureKey<O>,
    ) -> bool {
        if let Some(ref set) = self.active_sets[scope_idx] {
            return set.contains(&key);
        }
        self.inverse[start..]
            .iter()
            .any(|inv| inv.capture_key() == Some(key))
    }

    fn register_capture_in_scope(&mut self, scope_idx: usize, key: CaptureKey<O>) {
        self.scopes[scope_idx].capture_count += 1;
        if let Some(ref mut set) = self.active_sets[scope_idx] {
            set.insert(key);
            return;
        }
        if self.scopes[scope_idx].capture_count > CAPTURE_SCAN_THRESHOLD {
            let mut set = self.free_sets.pop().unwrap_or_default();
            let start = self.scopes[scope_idx].inverse_start;
            for inv in &self.inverse[start..] {
                if let Some(k) = inv.capture_key() {
                    set.insert(k);
                }
            }
            self.active_sets[scope_idx] = Some(set);
            self.scopes[scope_idx].using_set = true;
        }
    }
}

impl<O: Occupant> SyncedJournalSink<O> for LevelJournal<O> {
    fn is_open(&self) -> bool {
        LevelJournal::is_open(self)
    }

    fn already_captured(&mut self, occupant: O, slot: u8) -> bool {
        self.is_captured_in_current(CaptureKey::Synced { at: occupant, slot })
    }

    fn record_undo(&mut self, entry: SyncedUndoEntry<O>) {
        self.record_synced(entry.occupant, entry.slot, entry.was, entry.was_dirty);
    }
}

impl<O: Occupant> TrackerScopeSink<PlayerBody> for LevelJournal<O> {
    fn record_tracker_undo(&mut self, undo: TrackerUndo<PlayerBody>) {
        self.record_tracker(undo);
    }

    fn push_track_output(&mut self, output: TrackOutput) {
        self.emit_track_output(output);
    }
}

impl<O: Occupant> fmt::Debug for LevelJournal<O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LevelJournal")
            .field("level", &self.level)
            .field("pinned", &self.pin.is_some())
            .field("depth", &self.scopes.len())
            .field("inverse_len", &self.inverse.len())
            .field("track_stream_len", &self.stream.outputs().len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        departures::Departures,
        tags::{LiveTagsMut, TagSet},
    };
    use sunrise_core::nbt::JavaString;

    fn open_journal() -> LevelJournal<EntityKey> {
        let lifetime = LevelLifetime {
            key: LevelKey::OVERWORLD,
            instance: LevelInstance::FIRST,
        };
        let mut journal = LevelJournal::new(lifetime);
        journal.begin_scope_inner(0, Departures::default().mark(), 0, None);
        journal
    }

    fn add_through_slot(
        journal: &mut LevelJournal<EntityKey>,
        at: EntityKey,
        set: &mut TagSet,
        tag: &str,
    ) {
        let slot = journal.prepare_tag_slot(at);
        assert!(LiveTagsMut::new(set, slot).add(JavaString::from(tag)));
    }

    #[test]
    fn tag_slot_records_once_and_skips_already_captured_bodies() {
        let at = EntityKey::from_parts(3, 1);
        let mut journal = open_journal();
        let mut set = TagSet::default();
        let original = set.clone();

        add_through_slot(&mut journal, at, &mut set, "a");
        assert_eq!(journal.tag_scratch.target, Some(at));
        journal.flush_pending_tag_undo();
        assert_eq!(journal.tag_scratch.target, None);
        assert_eq!(journal.tag_scratch.captured, None);
        assert_eq!(journal.len(), 1);

        add_through_slot(&mut journal, at, &mut set, "b");
        assert_eq!(journal.tag_scratch.target, None);
        journal.flush_pending_tag_undo();
        assert_eq!(journal.len(), 1);

        let aborted = journal.abort_scope().expect("the scope is open");
        let [Inverse::BodyTags { at: undone, was }] = aborted.reversed.as_slice() else {
            panic!("one body tag undo expected");
        };
        assert_eq!((*undone, was.0.clone()), (at, original));
    }

    #[test]
    fn runtime_and_unknown_nbt_capture_first_write_across_nested_scopes() {
        use crate::store::entity_store::SyncBits;

        let key = EntityKey::from_parts(2, 1);
        let mut journal = open_journal();
        let first_rt = RuntimeBits {
            sync: SyncBits::NEEDS,
            life: RuntimeBits::TRANSIENT,
        };
        let second_rt = RuntimeBits {
            sync: SyncBits::ALL,
            life: RuntimeBits::RAW_PRESENT,
        };
        assert!(journal.record_runtime(key, first_rt));
        assert!(!journal.record_runtime(key, second_rt));

        journal.begin_nested_scope(0, Departures::default().mark(), 0);
        assert!(journal.record_runtime(key, second_rt));
        assert!(journal.record_unknown_nbt(key, vec![(String::from("k"), Tag::Int(1))]));
        assert!(!journal.record_unknown_nbt(key, vec![(String::from("k"), Tag::Int(2))]));
        assert!(matches!(
            journal.commit_scope(),
            Some(CommitOutcome::Nested)
        ));

        let aborted = journal.abort_scope().expect("outer scope open");
        assert_eq!(aborted.reversed.len(), 2);
        assert!(matches!(
            &aborted.reversed[0],
            Inverse::UnknownNbt { key: k, was }
                if *k == key && was == &vec![(String::from("k"), Tag::Int(1))]
        ));
        assert!(matches!(
            &aborted.reversed[1],
            Inverse::Runtime { key: k, was } if *k == key && *was == first_rt
        ));
    }
}
