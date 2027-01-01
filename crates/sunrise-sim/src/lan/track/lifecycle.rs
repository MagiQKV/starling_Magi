use super::order::{TrackerMap, TrackerMapUndo};
use crate::lan::entity::DirtyBatch;
use crate::lan::player_record::PlayerBody;
use smallvec::SmallVec;
use std::num::NonZeroU64;
use std::sync::Arc;
use sunrise_protocol::entity_data::Value;
use sunrise_protocol::item::Stack;
use sunrise_protocol::packets::play::{AddEntity, AttributeSnapshot, Clientbound};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnIncarnation(NonZeroU64);

impl ConnIncarnation {
    pub const fn new(raw: NonZeroU64) -> Self {
        Self(raw)
    }

    pub const fn from_u64(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }

    pub const fn get(self) -> u64 {
        self.0.get()
    }

    pub const fn into_inner(self) -> NonZeroU64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ViewerCaps {
    pub sunrise_mod_particles: bool,
}

impl ViewerCaps {
    pub const VANILLA: Self = Self {
        sunrise_mod_particles: false,
    };
    pub const SUNRISE: Self = Self {
        sunrise_mod_particles: true,
    };
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Audience {
    pub conns: SmallVec<[(ConnIncarnation, ViewerCaps); 4]>,
}

impl Audience {
    pub fn new() -> Self {
        Self {
            conns: SmallVec::new(),
        }
    }

    pub fn single(conn: ConnIncarnation, caps: ViewerCaps) -> Self {
        let mut conns = SmallVec::new();
        conns.push((conn, caps));
        Self { conns }
    }

    pub fn push(&mut self, conn: ConnIncarnation, caps: ViewerCaps) {
        self.conns.push((conn, caps));
    }

    pub fn len(&self) -> usize {
        self.conns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.conns.is_empty()
    }

    pub fn has_mixed_caps(&self) -> bool {
        let Some(&(_, first)) = self.conns.first() else {
            return false;
        };
        self.conns.iter().any(|&(_, caps)| caps != first)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, (ConnIncarnation, ViewerCaps)> {
        self.conns.iter()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Delivery {
    #[default]
    Trackers,
    TrackersAndSelf(ConnIncarnation),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrackTag {
    pub id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerTrack<P = PlayerBody> {
    pub id: u32,
    pub body: P,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackKey<P = PlayerBody> {
    Entity(TrackTag),
    Player(PlayerTrack<P>),
}

impl<P> TrackKey<P> {
    pub const fn id(&self) -> u32 {
        match self {
            Self::Entity(tag) => tag.id,
            Self::Player(player) => player.id,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowMatch {
    Exact,
    Replaced,
    Gone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DataEntry {
    pub index: u8,
    pub serializer: i32,
    pub value: Value,
}

impl DataEntry {
    pub fn to_wire(&self) -> (u8, i32, Value) {
        (self.index, self.serializer, self.value.clone())
    }

    pub fn into_wire(self) -> (u8, i32, Value) {
        (self.index, self.serializer, self.value)
    }
}

pub fn data_needs_split(entries: &[DataEntry]) -> bool {
    entries
        .iter()
        .any(|entry| value_has_mod_particle(&entry.value))
}

pub fn project_data_entries(entries: &[DataEntry], caps: ViewerCaps) -> Vec<(u8, i32, Value)> {
    if caps.sunrise_mod_particles {
        return entries.iter().map(DataEntry::to_wire).collect();
    }
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        match &entry.value {
            Value::Particle(p) if p.sunrise_only() => {}
            Value::Particles(list) => {
                let mut filtered = list.clone();
                filtered.retain(|p| !p.sunrise_only());
                out.push((entry.index, entry.serializer, Value::Particles(filtered)));
            }
            _ => out.push(entry.to_wire()),
        }
    }
    out
}

fn value_has_mod_particle(value: &Value) -> bool {
    match value {
        Value::Particle(p) => p.sunrise_only(),
        Value::Particles(list) => list.has_sunrise_only(),
        _ => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PairingSnapshot(Arc<Vec<DataEntry>>);

impl PairingSnapshot {
    pub fn new(entries: Vec<DataEntry>) -> Self {
        Self(Arc::new(entries))
    }

    pub fn as_slice(&self) -> &[DataEntry] {
        self.0.as_slice()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn needs_split(&self) -> bool {
        data_needs_split(&self.0)
    }

    pub fn project(&self, caps: ViewerCaps) -> Vec<(u8, i32, Value)> {
        project_data_entries(&self.0, caps)
    }

    // Reuses the Vec in place when unshared so steady-state refreshes allocate nothing.
    pub fn refresh(&mut self, fill: impl FnOnce(&mut Vec<DataEntry>)) {
        if let Some(entries) = Arc::get_mut(&mut self.0) {
            entries.clear();
            fill(entries);
        } else {
            let mut entries = Vec::with_capacity(self.0.len());
            fill(&mut entries);
            self.0 = Arc::new(entries);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneralSpawn {
    pub type_key: String,
    pub rotation: [f32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct PairingInputs {
    pub add: AddEntity,
    pub data: PairingSnapshot,
    pub attributes: Vec<AttributeSnapshot>,
    pub equipment: SmallVec<[(u8, Option<Stack>); 6]>,
    pub passengers: SmallVec<[i32; 4]>,
    pub vehicle: Option<(i32, SmallVec<[i32; 4]>)>,
    pub leash_holder: Option<i32>,
    pub tracked: Arc<crate::lan::entity::Tracked>,
    pub general: Option<GeneralSpawn>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrackClock {
    pub tick_count: u32,
    pub update_interval: u32,
    pub tracking_range: u8,
    pub track_deltas: bool,
}

impl TrackClock {
    pub const NEVER_INTERVAL: u32 = i32::MAX as u32;

    pub const fn is_never(&self) -> bool {
        self.update_interval == 0 || self.update_interval == Self::NEVER_INTERVAL
    }

    pub fn interval_due(&self) -> bool {
        !self.is_never() && self.tick_count.is_multiple_of(self.update_interval)
    }

    pub fn step_tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);
    }

    // Vanilla `UpdateInterval.nextInterval`: NEVER resets `tick_count` to 0.
    pub fn advance_sync_position(&mut self) {
        if self.is_never() {
            self.tick_count = 0;
        } else {
            let rem = self.tick_count % self.update_interval;
            self.tick_count = self.tick_count.wrapping_add(self.update_interval - rem);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SentState {
    pub position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: i8,
    pub pitch: i8,
    pub head_yaw: i8,
    pub on_ground: bool,
    pub passengers: SmallVec<[i32; 4]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeenBy {
    viewers: SmallVec<[(ConnIncarnation, ViewerCaps); 4]>,
}

impl SeenBy {
    pub fn new() -> Self {
        Self {
            viewers: SmallVec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.viewers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.viewers.is_empty()
    }

    pub fn contains(&self, conn: ConnIncarnation) -> bool {
        self.viewers.iter().any(|&(c, _)| c == conn)
    }

    pub fn insert(&mut self, conn: ConnIncarnation, caps: ViewerCaps) -> bool {
        if self.contains(conn) {
            return false;
        }
        self.viewers.push((conn, caps));
        true
    }

    pub fn remove(&mut self, conn: ConnIncarnation) -> Option<ViewerCaps> {
        let pos = self.viewers.iter().position(|&(c, _)| c == conn)?;
        Some(self.viewers.remove(pos).1)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, (ConnIncarnation, ViewerCaps)> {
        self.viewers.iter()
    }

    pub fn to_audience(&self) -> Audience {
        Audience {
            conns: self.viewers.clone(),
        }
    }

    pub fn to_audience_with(&self, delivery: Delivery, self_caps: Option<ViewerCaps>) -> Audience {
        let mut audience = self.to_audience();
        if let Delivery::TrackersAndSelf(conn) = delivery
            && !self.contains(conn)
            && let Some(caps) = self_caps
        {
            audience.push(conn, caps);
        }
        audience
    }

    pub fn clear(&mut self) {
        self.viewers.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackedRow<P = PlayerBody> {
    pub key: TrackKey<P>,
    seen_by: SeenBy,
    pub last_sent: SentState,
    pub clock: TrackClock,
    pub delivery: Delivery,
    pub pairing: PairingSnapshot,
    pub last_section: u64,
    pub(crate) aux: crate::lan::entity::ServerEntity,
}

impl<P> TrackedRow<P> {
    pub(crate) fn new(
        key: TrackKey<P>,
        last_sent: SentState,
        clock: TrackClock,
        delivery: Delivery,
        pairing: PairingSnapshot,
        last_section: u64,
        aux: crate::lan::entity::ServerEntity,
    ) -> Self {
        Self {
            key,
            seen_by: SeenBy::new(),
            last_sent,
            clock,
            delivery,
            pairing,
            last_section,
            aux,
        }
    }

    pub fn seen_by(&self) -> &SeenBy {
        &self.seen_by
    }

    pub(crate) fn admitted_key(&self) -> Option<crate::store::key::EntityKey> {
        self.aux.admitted_key()
    }

    pub(crate) fn add_viewer_at_rest(
        &mut self,
        _rest: &LevelAtRest,
        conn: ConnIncarnation,
        caps: ViewerCaps,
        inputs: Arc<PairingInputs>,
        out: &mut Vec<TrackOutput>,
    ) -> bool {
        if !self.seen_by.insert(conn, caps) {
            return false;
        }
        out.push(TrackOutput::Pair {
            id: self.key.id(),
            to: Audience::single(conn, caps),
            inputs,
        });
        true
    }

    pub(crate) fn remove_viewer_at_rest(
        &mut self,
        _rest: &LevelAtRest,
        conn: ConnIncarnation,
        out: &mut Vec<TrackOutput>,
    ) -> bool {
        let Some(was_caps) = self.seen_by.remove(conn) else {
            return false;
        };
        out.push(TrackOutput::Unpair {
            id: self.key.id(),
            to: Audience::single(conn, was_caps),
        });
        true
    }

    pub(crate) fn send_dirty_at_rest(
        &mut self,
        _rest: &LevelAtRest,
        self_caps: Option<ViewerCaps>,
        batch: DirtyBatch,
        fill_non_default: impl FnOnce(&mut Vec<DataEntry>),
        out: &mut Vec<TrackOutput>,
    ) -> bool {
        self.send_dirty_into(self_caps, batch, fill_non_default, |output| {
            out.push(output)
        })
    }

    // `ServerEntity.sendDirtyEntityData`: the pairing snapshot refreshes only after a nonempty data pack.
    fn send_dirty_into(
        &mut self,
        self_caps: Option<ViewerCaps>,
        batch: DirtyBatch,
        fill_non_default: impl FnOnce(&mut Vec<DataEntry>),
        mut emit: impl FnMut(TrackOutput),
    ) -> bool {
        let DirtyBatch { data, attributes } = batch;
        let id = self.key.id();
        let has_data = !data.is_empty();
        if has_data {
            self.pairing.refresh(fill_non_default);
        }
        if has_data || !attributes.is_empty() {
            let to = self.seen_by.to_audience_with(self.delivery, self_caps);
            if !to.is_empty() {
                if has_data && !attributes.is_empty() {
                    emit(TrackOutput::DirtyData {
                        id,
                        to: to.clone(),
                        entries: data,
                    });
                    emit(TrackOutput::DirtyAttributes { id, to, attributes });
                } else if has_data {
                    emit(TrackOutput::DirtyData {
                        id,
                        to,
                        entries: data,
                    });
                } else {
                    emit(TrackOutput::DirtyAttributes { id, to, attributes });
                }
            }
        }
        has_data
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrackOutput {
    Pair {
        id: u32,
        to: Audience,
        inputs: Arc<PairingInputs>,
    },
    Unpair {
        id: u32,
        to: Audience,
    },
    Broadcast {
        id: u32,
        to: Audience,
        packet: Clientbound,
    },
    DirtyData {
        id: u32,
        to: Audience,
        entries: Vec<DataEntry>,
    },
    DirtyAttributes {
        id: u32,
        to: Audience,
        attributes: Vec<AttributeSnapshot>,
    },
    Equipment {
        id: u32,
        to: Audience,
        slots: SmallVec<[(u8, Option<Stack>); 6]>,
    },
    Passengers {
        vehicle: u32,
        to: Audience,
        passengers: SmallVec<[i32; 4]>,
    },
    Link {
        source: u32,
        dest: i32,
        to: Audience,
    },
}

impl TrackOutput {
    pub fn audience(&self) -> &Audience {
        match self {
            Self::Pair { to, .. }
            | Self::Unpair { to, .. }
            | Self::Broadcast { to, .. }
            | Self::DirtyData { to, .. }
            | Self::DirtyAttributes { to, .. }
            | Self::Equipment { to, .. }
            | Self::Passengers { to, .. }
            | Self::Link { to, .. } => to,
        }
    }

    pub fn needs_capability_split(&self) -> bool {
        match self {
            Self::Pair { inputs, .. } => inputs.data.needs_split(),
            Self::DirtyData { entries, .. } => data_needs_split(entries),
            Self::Broadcast {
                packet: Clientbound::SetEntityData(data),
                ..
            } => data
                .values
                .iter()
                .any(|(_, _, value)| value_has_mod_particle(value)),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScopeSegment {
    outputs: Vec<TrackOutput>,
}

impl ScopeSegment {
    pub fn new() -> Self {
        Self {
            outputs: Vec::new(),
        }
    }

    pub fn push(&mut self, output: TrackOutput) {
        self.outputs.push(output);
    }

    pub fn outputs(&self) -> &[TrackOutput] {
        &self.outputs
    }

    pub fn len(&self) -> usize {
        self.outputs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.outputs.is_empty()
    }

    pub fn truncate(&mut self, mark: usize) {
        self.outputs.truncate(mark);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrackerUndo<P = PlayerBody> {
    Map(TrackerMapUndo<TrackedRow<P>>),
    Row {
        id: u32,
        was: Box<TrackedRow<P>>,
    },
    SeenBy {
        id: u32,
        conn: ConnIncarnation,
        was: Option<ViewerCaps>,
    },
    Pairing {
        id: u32,
        was: PairingSnapshot,
    },
    LastSection {
        id: u32,
        was: u64,
    },
    Clock {
        id: u32,
        was: TrackClock,
    },
    Delivery {
        id: u32,
        was: Delivery,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackOrder<P = PlayerBody> {
    map: TrackerMap<TrackedRow<P>>,
    retired: Vec<u32>,
}

impl<P> Default for TrackOrder<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P> TrackOrder<P> {
    pub fn new() -> Self {
        Self {
            map: TrackerMap::new(),
            retired: Vec::new(),
        }
    }

    pub fn with_expected(expected: usize, load_factor: f32) -> Self {
        Self {
            map: TrackerMap::with_expected(expected, load_factor),
            retired: Vec::new(),
        }
    }

    pub const fn len(&self) -> usize {
        self.map.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn contains(&self, id: u32) -> bool {
        self.map.contains_key(id)
    }

    pub fn get(&self, id: u32) -> Option<&TrackedRow<P>> {
        self.map.get(id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut TrackedRow<P>> {
        self.map.get_mut(id)
    }

    pub fn match_player(&self, id: u32, body: &P) -> RowMatch
    where
        P: Eq,
    {
        match self.map.get(id) {
            None => RowMatch::Gone,
            Some(row) => match &row.key {
                TrackKey::Player(player) if player.body == *body => RowMatch::Exact,
                _ => RowMatch::Replaced,
            },
        }
    }

    pub fn map(&self) -> &TrackerMap<TrackedRow<P>> {
        &self.map
    }

    pub fn map_mut(&mut self) -> &mut TrackerMap<TrackedRow<P>> {
        &mut self.map
    }

    pub fn iter(&self) -> super::order::TrackerMapIter<'_, TrackedRow<P>> {
        self.map.iter()
    }

    pub fn iter_mut(&mut self) -> super::order::TrackerMapIterMut<'_, TrackedRow<P>> {
        self.map.iter_mut()
    }

    pub(crate) fn drain_retired(&mut self) -> std::vec::Drain<'_, u32> {
        self.retired.drain(..)
    }

    #[cfg(test)]
    pub(crate) fn seed_row(&mut self, mut row: TrackedRow<P>, viewers: &Audience) {
        let id = row.key.id();
        row.seen_by.clear();
        for &(conn, caps) in viewers.iter() {
            row.seen_by.insert(conn, caps);
        }
        self.map.insert(id, row);
    }

    pub fn apply_undo(&mut self, undo: TrackerUndo<P>) {
        match undo {
            TrackerUndo::Map(map_undo) => {
                let retired_key = match &map_undo {
                    TrackerMapUndo::RemovedNull { .. } => Some(0),
                    TrackerMapUndo::Removed { key, .. }
                    | TrackerMapUndo::RemovedWithShrink { key, .. } => Some(*key),
                    _ => None,
                };
                if let Some(key) = retired_key
                    && let Some(pos) = self.retired.iter().rposition(|&rid| rid == key)
                {
                    self.retired.remove(pos);
                }
                self.map.apply_undo(map_undo);
            }
            TrackerUndo::Row { id, was } => {
                if let Some(slot) = self.map.get_mut(id) {
                    *slot = *was;
                }
            }
            TrackerUndo::SeenBy { id, conn, was } => {
                if let Some(row) = self.map.get_mut(id) {
                    match was {
                        Some(caps) => {
                            row.seen_by.insert(conn, caps);
                        }
                        None => {
                            row.seen_by.remove(conn);
                        }
                    }
                }
            }
            TrackerUndo::Pairing { id, was } => {
                if let Some(row) = self.map.get_mut(id) {
                    row.pairing = was;
                }
            }
            TrackerUndo::LastSection { id, was } => {
                if let Some(row) = self.map.get_mut(id) {
                    row.last_section = was;
                }
            }
            TrackerUndo::Clock { id, was } => {
                if let Some(row) = self.map.get_mut(id) {
                    row.clock = was;
                }
            }
            TrackerUndo::Delivery { id, was } => {
                if let Some(row) = self.map.get_mut(id) {
                    row.delivery = was;
                }
            }
        }
    }

    pub fn unwind(&mut self, undo: &mut Vec<TrackerUndo<P>>, to_mark: usize) {
        while undo.len() > to_mark {
            if let Some(record) = undo.pop() {
                self.apply_undo(record);
            }
        }
    }
}

/// Receives tracker undo records and staged outputs inside an open mutation scope.
pub trait TrackerScopeSink<P = PlayerBody> {
    fn record_tracker_undo(&mut self, undo: TrackerUndo<P>);
    fn push_track_output(&mut self, output: TrackOutput);
    fn tracker_row_captured(&self, _id: u32) -> bool {
        false
    }
}

enum OutputTarget<'s, P> {
    AtRest(&'s mut Vec<TrackOutput>),
    ScopedBuffers {
        scope: &'s mut ScopeSegment,
        undo: &'s mut Vec<TrackerUndo<P>>,
        undo_start: usize,
    },
    ScopedSink(&'s mut dyn TrackerScopeSink<P>),
}

pub struct TrackingView<'s, P = PlayerBody> {
    order: &'s mut TrackOrder<P>,
    target: OutputTarget<'s, P>,
}

impl<'s, P> TrackingView<'s, P> {
    pub fn unscoped(order: &'s mut TrackOrder<P>, level_stream: &'s mut Vec<TrackOutput>) -> Self {
        Self {
            order,
            target: OutputTarget::AtRest(level_stream),
        }
    }

    pub fn at_rest(
        order: &'s mut TrackOrder<P>,
        _rest: &LevelAtRest,
        level_stream: &'s mut Vec<TrackOutput>,
    ) -> Self {
        Self {
            order,
            target: OutputTarget::AtRest(level_stream),
        }
    }

    pub fn scoped(
        order: &'s mut TrackOrder<P>,
        scope: &'s mut ScopeSegment,
        undo: &'s mut Vec<TrackerUndo<P>>,
    ) -> Self {
        let undo_start = undo.len();
        Self {
            order,
            target: OutputTarget::ScopedBuffers {
                scope,
                undo,
                undo_start,
            },
        }
    }

    pub fn with_sink(order: &'s mut TrackOrder<P>, sink: &'s mut dyn TrackerScopeSink<P>) -> Self {
        Self {
            order,
            target: OutputTarget::ScopedSink(sink),
        }
    }

    pub fn order(&self) -> &TrackOrder<P> {
        self.order
    }

    pub fn is_scoped(&self) -> bool {
        !matches!(self.target, OutputTarget::AtRest(_))
    }

    fn record_undo(&mut self, undo: TrackerUndo<P>) {
        match &mut self.target {
            OutputTarget::AtRest(_) => {}
            OutputTarget::ScopedBuffers { undo: log, .. } => log.push(undo),
            OutputTarget::ScopedSink(sink) => sink.record_tracker_undo(undo),
        }
    }

    pub(crate) fn insert_row(&mut self, mut row: TrackedRow<P>) -> bool {
        let id = row.key.id();
        row.seen_by.clear();
        if self.is_scoped() {
            let map_undo = self.order.map.insert_journaled(id, row);
            let inserted = map_undo.replaced_value().is_none();
            self.record_undo(TrackerUndo::Map(map_undo));
            inserted
        } else {
            self.order.map.insert(id, row).is_none()
        }
    }

    pub fn admit(
        &mut self,
        row: TrackedRow<P>,
        initial_viewers: Audience,
        inputs: Arc<PairingInputs>,
    ) {
        let id = row.key.id();
        self.insert_row(row);
        if initial_viewers.is_empty() {
            return;
        }
        let mut emitted = Audience::new();
        if let Some(inserted) = self.order.map.get_mut(id) {
            for &(conn, caps) in initial_viewers.iter() {
                if inserted.seen_by.insert(conn, caps) {
                    emitted.push(conn, caps);
                }
            }
        }
        if !emitted.is_empty() {
            self.emit(TrackOutput::Pair {
                id,
                to: emitted,
                inputs,
            });
        }
    }

    pub fn retire(&mut self, id: u32) -> bool {
        let Some(audience) = self.order.map.get(id).map(|row| row.seen_by.to_audience()) else {
            return false;
        };
        if self.is_scoped() {
            if let Some(map_undo) = self.order.map.remove_journaled(id) {
                self.record_undo(TrackerUndo::Map(map_undo));
            }
        } else {
            self.order.map.remove(id);
        }
        self.order.retired.push(id);
        if !audience.is_empty() {
            self.emit(TrackOutput::Unpair { id, to: audience });
        }
        true
    }

    pub fn change_row<R>(&mut self, id: u32, f: impl FnOnce(&mut TrackedRow<P>) -> R) -> Option<R>
    where
        P: Clone,
    {
        let row = self.order.map.get_mut(id)?;
        match &mut self.target {
            OutputTarget::AtRest(_) => {}
            OutputTarget::ScopedBuffers {
                undo, undo_start, ..
            } => {
                let captured = undo[*undo_start..]
                    .iter()
                    .any(|entry| matches!(entry, TrackerUndo::Row { id: prev, .. } if *prev == id));
                if !captured {
                    undo.push(TrackerUndo::Row {
                        id,
                        was: Box::new(row.clone()),
                    });
                }
            }
            OutputTarget::ScopedSink(sink) => {
                if !sink.tracker_row_captured(id) {
                    sink.record_tracker_undo(TrackerUndo::Row {
                        id,
                        was: Box::new(row.clone()),
                    });
                }
            }
        }
        Some(f(row))
    }

    pub fn add_viewer(
        &mut self,
        id: u32,
        conn: ConnIncarnation,
        caps: ViewerCaps,
        inputs: Arc<PairingInputs>,
    ) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        if !row.seen_by.insert(conn, caps) {
            return false;
        }
        self.record_undo(TrackerUndo::SeenBy {
            id,
            conn,
            was: None,
        });
        self.emit(TrackOutput::Pair {
            id,
            to: Audience::single(conn, caps),
            inputs,
        });
        true
    }

    pub fn remove_viewer(&mut self, id: u32, conn: ConnIncarnation) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        let Some(was_caps) = row.seen_by.remove(conn) else {
            return false;
        };
        self.record_undo(TrackerUndo::SeenBy {
            id,
            conn,
            was: Some(was_caps),
        });
        self.emit(TrackOutput::Unpair {
            id,
            to: Audience::single(conn, was_caps),
        });
        true
    }

    pub fn set_last_section(&mut self, id: u32, section: u64) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        if row.last_section == section {
            return false;
        }
        let was = std::mem::replace(&mut row.last_section, section);
        self.record_undo(TrackerUndo::LastSection { id, was });
        true
    }

    pub fn set_pairing(&mut self, id: u32, snapshot: PairingSnapshot) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        let was = std::mem::replace(&mut row.pairing, snapshot);
        self.record_undo(TrackerUndo::Pairing { id, was });
        true
    }

    pub fn set_clock(&mut self, id: u32, clock: TrackClock) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        let was = std::mem::replace(&mut row.clock, clock);
        self.record_undo(TrackerUndo::Clock { id, was });
        true
    }

    pub fn set_delivery(&mut self, id: u32, delivery: Delivery) -> bool {
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        let was = std::mem::replace(&mut row.delivery, delivery);
        self.record_undo(TrackerUndo::Delivery { id, was });
        true
    }

    /// Vanilla `ServerEntity.sendDirtyEntityData`: refreshes `pairing` and emits `DirtyData` if dirty, then independently emits `DirtyAttributes`.
    pub fn send_dirty_entity_data(
        &mut self,
        id: u32,
        self_caps: Option<ViewerCaps>,
        batch: DirtyBatch,
        fill_non_default: impl FnOnce(&mut Vec<DataEntry>),
    ) -> bool {
        let scoped = self.is_scoped();
        let Some(row) = self.order.map.get_mut(id) else {
            return false;
        };
        let pairing_undo = (scoped && !batch.data.is_empty()).then(|| row.pairing.clone());
        let target = &mut self.target;
        if let Some(was) = pairing_undo {
            match target {
                OutputTarget::AtRest(_) => {}
                OutputTarget::ScopedBuffers { undo, .. } => {
                    undo.push(TrackerUndo::Pairing { id, was });
                }
                OutputTarget::ScopedSink(sink) => {
                    sink.record_tracker_undo(TrackerUndo::Pairing { id, was });
                }
            }
        }
        let emit = |output: TrackOutput| match target {
            OutputTarget::AtRest(stream) => stream.push(output),
            OutputTarget::ScopedBuffers { scope, .. } => scope.push(output),
            OutputTarget::ScopedSink(sink) => sink.push_track_output(output),
        };
        row.send_dirty_into(self_caps, batch, fill_non_default, emit);
        true
    }

    pub fn emit(&mut self, output: TrackOutput) {
        match &mut self.target {
            OutputTarget::AtRest(stream) => stream.push(output),
            OutputTarget::ScopedBuffers { scope, .. } => scope.push(output),
            OutputTarget::ScopedSink(sink) => sink.push_track_output(output),
        }
    }
}

// Proof token constructible only when a level's mutation journal depth is zero.
#[derive(Debug)]
pub struct LevelAtRest {
    _private: (),
}

impl LevelAtRest {
    pub const fn assert_at_rest(journal_depth: usize) -> Option<Self> {
        if journal_depth == 0 {
            Some(Self { _private: () })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn byte_entry(index: u8, value: i8) -> DataEntry {
        DataEntry {
            index,
            serializer: 0,
            value: Value::Byte(value),
        }
    }

    #[test]
    fn dirty_refresh_of_a_tracked_row_reuses_its_pairing_allocation() {
        let mut order: TrackOrder<u64> = TrackOrder::new();
        let mut stream = Vec::new();
        let mut entries = Vec::with_capacity(4);
        entries.push(byte_entry(0, 1));
        let row = TrackedRow::new(
            TrackKey::Entity(TrackTag { id: 1 }),
            SentState::default(),
            TrackClock::default(),
            Delivery::Trackers,
            PairingSnapshot::new(entries),
            0,
            crate::lan::entity::ServerEntity::fixture(1),
        );
        order.map_mut().insert(1, row);
        let arc_ptr = Arc::as_ptr(&order.get(1).unwrap().pairing.0);
        let buffer_ptr = order.get(1).unwrap().pairing.0.as_ptr();
        for value in 2..6 {
            let mut view = TrackingView::unscoped(&mut order, &mut stream);
            assert!(view.send_dirty_entity_data(
                1,
                None,
                DirtyBatch {
                    data: vec![byte_entry(0, value)],
                    attributes: Vec::new(),
                },
                |entries| entries.push(byte_entry(0, value)),
            ));
            let pairing = &order.get(1).unwrap().pairing;
            assert_eq!(Arc::strong_count(&pairing.0), 1);
            assert_eq!(Arc::as_ptr(&pairing.0), arc_ptr);
            assert_eq!(pairing.0.as_ptr(), buffer_ptr);
            assert_eq!(pairing.as_slice(), [byte_entry(0, value)]);
        }
    }

    #[test]
    fn change_row_undo_restores_aux_and_aborted_retire_leaves_retired_empty() {
        let mut order: TrackOrder<u64> = TrackOrder::new();
        let mut stream = Vec::new();
        let row = TrackedRow::new(
            TrackKey::Entity(TrackTag { id: 7 }),
            SentState::default(),
            TrackClock::default(),
            Delivery::Trackers,
            PairingSnapshot::default(),
            0,
            crate::lan::entity::ServerEntity::fixture(7),
        );
        assert!(TrackingView::unscoped(&mut order, &mut stream).insert_row(row));
        let before = order.clone();
        let (mut scope, mut undo) = (ScopeSegment::new(), Vec::new());
        {
            let mut view = TrackingView::scoped(&mut order, &mut scope, &mut undo);
            let old = view.change_row(7, |r| {
                let prev = r.aux.leash_for_test();
                r.aux.set_leash_for_test(Some(99));
                r.last_sent.yaw = 12;
                prev
            });
            assert_eq!(old, Some(None));
            assert_eq!(view.order().get(7).unwrap().aux.leash_for_test(), Some(99));
            assert!(view.retire(7));
        }
        assert!(!order.contains(7));
        order.unwind(&mut undo, 0);
        scope.truncate(0);
        assert_eq!(order, before);
        assert_eq!(order.get(7).unwrap().aux.leash_for_test(), None);
        assert_eq!(order.get(7).unwrap().last_sent.yaw, 0);
        assert_eq!(order.drain_retired().collect::<Vec<_>>(), Vec::<u32>::new());
        struct CaptureOnceSink {
            undo: Vec<TrackerUndo<u64>>,
            captured: Vec<u32>,
        }
        impl TrackerScopeSink<u64> for CaptureOnceSink {
            fn record_tracker_undo(&mut self, undo: TrackerUndo<u64>) {
                if let TrackerUndo::Row { id, .. } = &undo {
                    self.captured.push(*id);
                }
                self.undo.push(undo);
            }
            fn push_track_output(&mut self, _output: TrackOutput) {}
            fn tracker_row_captured(&self, id: u32) -> bool {
                self.captured.contains(&id)
            }
        }
        let mut sink = CaptureOnceSink {
            undo: Vec::new(),
            captured: Vec::new(),
        };
        {
            let mut view = TrackingView::with_sink(&mut order, &mut sink);
            assert!(
                view.change_row(7, |r| r.aux.set_leash_for_test(Some(11)))
                    .is_some()
            );
            assert!(
                view.change_row(7, |r| r.aux.set_leash_for_test(Some(22)))
                    .is_some()
            );
        }
        assert_eq!(sink.undo.len(), 1);
        assert_eq!(order.get(7).unwrap().aux.leash_for_test(), Some(22));
        order.unwind(&mut sink.undo, 0);
        assert_eq!(order, before);
        assert!(TrackingView::unscoped(&mut order, &mut stream).retire(7));
        assert_eq!(order.drain_retired().collect::<Vec<_>>(), vec![7]);
        assert_eq!(order.drain_retired().collect::<Vec<_>>(), Vec::<u32>::new());
    }
}
