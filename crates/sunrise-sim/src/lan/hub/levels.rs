//! The hub's per-level rows: one per level it has met, addressed by `HubLevelId`, never swapped.

use super::clock_sync::ClockBinding;
use super::{LevelSync, Waiters};
use crate::chunk::LevelShape;
use crate::lan::entity::Entities;
use crate::lan::player_record::PlayerBody;
use crate::lan::track::{TrackOrder, TrackOutput};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

/// A process-unique hub: an id minted by one hub never resolves in another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HubIdentity(NonZeroU64);

impl HubIdentity {
    pub(super) fn mint() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let raw = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("hub identities exhausted");
        Self(NonZeroU64::new(raw).expect("hub identities start at one"))
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// A level's row in one hub, bound to the instance that row was last registered for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HubLevelId {
    index: u32,
    row_gen: u32,
    hub: HubIdentity,
}

impl HubLevelId {
    pub(in crate::lan) fn index(self) -> usize {
        self.index as usize
    }

    pub fn row_gen(self) -> u32 {
        self.row_gen
    }

    pub fn hub(self) -> HubIdentity {
        self.hub
    }
}

/// Where a row is in its publication: views, tracking and joins see only `Live` rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HubRowState {
    Staged,
    Live,
    Quarantined,
}

/// What the hub keeps per level: what it last told that level's players and what it tracks there.
pub struct HubLevel {
    pub key: sunrise_core::level_key::LevelKey,
    pub(in crate::lan) dimension_type: i32,
    pub(in crate::lan) shape: LevelShape,
    pub(in crate::lan) sync: LevelSync,
    /// The `minecraft:world_clock` id this level follows when it is not the Overworld's.
    pub(in crate::lan) clock: Option<i32>,
    /// The layout clock a staged registration bound; legacy rows keep `None` and follow `clock`.
    pub(in crate::lan) binding: ClockBinding,
    pub(in crate::lan) instance: Option<crate::store::level_lifetime::LevelInstance>,
    pub(in crate::lan) row_gen: u32,
    pub(in crate::lan) state: HubRowState,
    pub(in crate::lan) entities: Entities,
    pub(in crate::lan) standalone_order: TrackOrder<PlayerBody>,
    pub(in crate::lan) standalone_stream: Vec<TrackOutput>,
    pub(in crate::lan) store_backed: bool,
    pub(in crate::lan) pending_k9_removals: Vec<(crate::lan::track::ConnIncarnation, Option<u32>)>,
    pub(in crate::lan) held: Waiters,
}

impl HubLevel {
    pub(super) fn new(
        key: sunrise_core::level_key::LevelKey,
        dimension_type: i32,
        shape: LevelShape,
        state: HubRowState,
    ) -> Self {
        Self {
            key,
            dimension_type,
            shape,
            sync: LevelSync::default(),
            clock: None,
            binding: None,
            instance: None,
            row_gen: 0,
            state,
            entities: Entities::default(),
            standalone_order: TrackOrder::new(),
            standalone_stream: Vec::new(),
            store_backed: false,
            pending_k9_removals: Vec::new(),
            held: Waiters::default(),
        }
    }

    pub fn shape(&self) -> LevelShape {
        self.shape
    }

    pub fn dimension_type(&self) -> i32 {
        self.dimension_type
    }

    pub fn state(&self) -> HubRowState {
        self.state
    }

    pub fn instance(&self) -> Option<crate::store::level_lifetime::LevelInstance> {
        self.instance
    }

    pub(in crate::lan) fn is_store_backed(&self) -> bool {
        self.store_backed || self.instance.is_some()
    }

    /// Rebinds the row to a new instance: a new `row_gen` and fresh per-instance state.
    pub(super) fn rebind(&mut self, dimension_type: i32, shape: LevelShape, state: HubRowState) {
        self.row_gen = self
            .row_gen
            .checked_add(1)
            .expect("hub row generations exhausted");
        self.dimension_type = dimension_type;
        self.shape = shape;
        self.state = state;
        self.sync = LevelSync::default();
        self.clock = None;
        self.binding = None;
        self.entities = Entities::default();
        self.standalone_order = TrackOrder::new();
        self.standalone_stream.clear();
        self.store_backed = false;
        self.pending_k9_removals.clear();
        self.held = Waiters::default();
    }
}

/// The rows of one hub; every lookup by `HubLevelId` checks the hub and the row generation.
pub(in crate::lan) struct HubRows {
    hub: HubIdentity,
    rows: Vec<HubLevel>,
}

impl HubRows {
    pub(super) fn new() -> Self {
        Self {
            hub: HubIdentity::mint(),
            rows: Vec::new(),
        }
    }

    pub(super) fn identity(&self) -> HubIdentity {
        self.hub
    }

    pub(super) fn push(&mut self, row: HubLevel) -> HubLevelId {
        let index = u32::try_from(self.rows.len()).expect("hub level table overflow");
        let row_gen = row.row_gen;
        self.rows.push(row);
        HubLevelId {
            index,
            row_gen,
            hub: self.hub,
        }
    }

    /// Rebinds the row at `index` to a new instance and returns its new id.
    pub(super) fn rebind_at(
        &mut self,
        index: usize,
        dimension_type: i32,
        shape: LevelShape,
        state: HubRowState,
    ) -> HubLevelId {
        let row = &mut self.rows[index];
        row.rebind(dimension_type, shape, state);
        HubLevelId {
            index: u32::try_from(index).expect("hub level table overflow"),
            row_gen: row.row_gen,
            hub: self.hub,
        }
    }

    pub(super) fn row_any(&self, id: HubLevelId) -> Option<&HubLevel> {
        let row = self.rows.get(id.index())?;
        (id.hub == self.hub && row.row_gen == id.row_gen).then_some(row)
    }

    pub(super) fn row_any_mut(&mut self, id: HubLevelId) -> Option<&mut HubLevel> {
        let hub = self.hub;
        let row = self.rows.get_mut(id.index())?;
        (id.hub == hub && row.row_gen == id.row_gen).then_some(row)
    }

    pub(super) fn get(&self, id: HubLevelId) -> Option<&HubLevel> {
        self.row_any(id)
            .filter(|row| row.state == HubRowState::Live)
    }

    pub(super) fn get_mut(&mut self, id: HubLevelId) -> Option<&mut HubLevel> {
        self.row_any_mut(id)
            .filter(|row| row.state == HubRowState::Live)
    }

    pub(super) fn rows(&self) -> &[HubLevel] {
        &self.rows
    }

    pub(super) fn rows_mut(&mut self) -> &mut [HubLevel] {
        &mut self.rows
    }
}

impl std::ops::Index<HubLevelId> for HubRows {
    type Output = HubLevel;

    fn index(&self, id: HubLevelId) -> &HubLevel {
        self.get(id).expect("a live row of this hub")
    }
}

impl std::ops::IndexMut<HubLevelId> for HubRows {
    fn index_mut(&mut self, id: HubLevelId) -> &mut HubLevel {
        self.get_mut(id).expect("a live row of this hub")
    }
}
