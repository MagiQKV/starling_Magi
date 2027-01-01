use super::RidingLookup;
use crate::lan::player_record::PlayerBody;
use crate::lan::track::{ConnIncarnation, DataEntry, General, PairingInputs, TrackKey, ViewerCaps};
use crate::store::{entity_store::SyncBits, key::EntityKey};
use mod_api::EntityTypeKey;
use sunrise_protocol::packets::play::{AttributeSnapshot, MapItemData, MinecartStep};

pub type RowKey = TrackKey<PlayerBody>;

/// What one scheduled K9 pass may do with a level's tracked rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackPhase {
    /// The level's one scheduled `ChunkMap.tick`: pairing, unpairing and exactly one `sendChanges` per eligible row.
    Scheduled,
    /// The scheduled pass already ran this tick: only pairing, unpairing and retirement from live state.
    AlreadySent,
    /// A paused or view-only refresh: only pairing, unpairing and retirement from live state.
    VisibilityOnly,
}

impl TrackPhase {
    pub const fn sends_changes(self) -> bool {
        matches!(self, Self::Scheduled)
    }
}

/// `PersistentEntitySectionManager`'s accessibility of the section at `position` (owner: `native_entity_refs_common.rs`): its column is loaded in `chunks`.
pub fn entity_section_accessible(
    chunks: &sunrise_level::chunk_map::ChunkMap,
    [x, _, z]: [f64; 3],
) -> bool {
    x.is_finite()
        && z.is_finite()
        && chunks.contains_key(&(
            sunrise_core::mth::floor(x) >> 4,
            sunrise_core::mth::floor(z) >> 4,
        ))
}

/// One tracked row's live facts as `sendChanges` reads them, re-read after every `before_sync`.
#[derive(Clone, Copy, Debug)]
pub struct TrackFacts {
    pub id: i32,
    pub kind: EntityTypeKey,
    /// `Entity.trackingPosition`: the delta codec's base and every sent position.
    pub position: [f64; 3],
    /// `position` (owner: `native_entity_refs_common.rs`): the section, chunk and range a row is tracked by, and a new-behaviour cart's codec base.
    pub entity_position: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    pub data: i32,
    pub on_ground: bool,
    pub vertical_collision: bool,
    pub horizontal_collision: bool,
    pub precise: bool,
    pub stepped: bool,
    pub improved_cart: bool,
    pub fall_flying: bool,
    pub acceleration: Option<f64>,
    pub leash: Option<i32>,
    pub sync: SyncBits,
    pub in_ticking_range: bool,
    pub spectator: bool,
    pub watching: bool,
    pub hidden: Option<u8>,
    pub sync_hint: RowSyncHint,
}

impl TrackFacts {
    /// The subset pairing and unpairing read, copied field for field.
    pub const fn probe(&self) -> TrackProbe {
        TrackProbe {
            id: self.id,
            kind: self.kind,
            entity_position: self.entity_position,
            spectator: self.spectator,
            watching: self.watching,
            hidden: self.hidden,
        }
    }
}

/// What a row's next `sendDirtyEntityData` would consume: packed synched data, pending attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowDirt {
    pub data: bool,
    pub attributes: bool,
}

impl RowDirt {
    pub const fn any(self) -> bool {
        self.data || self.attributes
    }
}

/// Compact snapshot of effect-projection need and [`RowDirt`] captured during `facts` so `before_sync_with_facts` can skip store lookups on clean rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowSyncHint(u8);

impl RowSyncHint {
    pub const UNKNOWN: Self = Self(0);
    const KNOWN: u8 = 1 << 0;
    const EFFECTS_DIRTY: u8 = 1 << 1;
    const DATA_DIRTY: u8 = 1 << 2;
    const ATTRS_DIRTY: u8 = 1 << 3;

    pub const fn known(effects_dirty: bool, data: bool, attributes: bool) -> Self {
        Self(
            Self::KNOWN
                | ((effects_dirty as u8) << 1)
                | ((data as u8) << 2)
                | ((attributes as u8) << 3),
        )
    }

    /// Pre-captured [`RowDirt`] when the row is known to need no effect projection, else `None`.
    pub const fn clean_effects_dirt(self) -> Option<RowDirt> {
        if (self.0 & Self::KNOWN) != 0 && (self.0 & Self::EFFECTS_DIRTY) == 0 {
            Some(RowDirt {
                data: (self.0 & Self::DATA_DIRTY) != 0,
                attributes: (self.0 & Self::ATTRS_DIRTY) != 0,
            })
        } else {
            None
        }
    }
}

/// The fields pairing and unpairing read of a row: [`TrackFacts`] without what only `sendChanges` reads.
#[derive(Clone, Copy, Debug)]
pub struct TrackProbe {
    pub id: i32,
    pub kind: EntityTypeKey,
    pub entity_position: [f64; 3],
    pub spectator: bool,
    pub watching: bool,
    pub hidden: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackIdentity<'a> {
    pub uuid: u128,
    pub custom_kind: Option<&'a str>,
    pub general: Option<General>,
}

/// What one `sendDirtyEntityData` consumed: packed dirty slots in slot order and the pending attribute set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DirtyBatch {
    pub data: Vec<DataEntry>,
    pub attributes: Vec<AttributeSnapshot>,
}

/// One `MapItemSavedData.getUpdatePacket` an item frame's `sendChanges` sends one player of its level.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameMapPacket {
    pub to: ConnIncarnation,
    pub caps: ViewerCaps,
    pub packet: MapItemData,
}

/// The live world a K9 pass reads and drains, by validated row key; a missing row is a lifecycle violation, never zeroed facts.
pub trait TrackSource {
    /// The live store entity `k` resolves to now (directory occupant); None for players and non-store rows.
    fn admitted_key(&self, k: RowKey) -> Option<EntityKey>;
    fn identity(&self, k: RowKey) -> TrackIdentity<'_>;
    fn facts(&self, k: RowKey) -> TrackFacts;
    /// `facts(k)` when the directory still names `admitted`, else `None` with nothing read.
    fn current_facts(&self, k: RowKey, admitted: Option<EntityKey>) -> Option<TrackFacts> {
        (self.admitted_key(k) == admitted).then(|| self.facts(k))
    }
    /// `current_facts(k, admitted)` projected to the fields pairing and unpairing read.
    fn current_probe(&self, k: RowKey, admitted: Option<EntityKey>) -> Option<TrackProbe> {
        self.current_facts(k, admitted).map(|f| f.probe())
    }
    /// `project_dirty_effects` before pairing and before each eligible `sendChanges`; returns the dirt the next drain would consume and never changes the row's `TrackFacts`.
    fn before_sync(&mut self, k: RowKey) -> RowDirt;
    /// [`Self::before_sync`] allowed to reuse `f.sync_hint` captured in the same pass when no effect projection is needed.
    fn before_sync_with_facts(&mut self, k: RowKey, _f: &TrackFacts) -> RowDirt {
        self.before_sync(k)
    }
    /// Replaces `out` with the non-default synched values now (`getNonDefaultValues`).
    fn non_default(&self, k: RowKey, out: &mut Vec<DataEntry>);
    /// Fills the live pairing inputs (`add.data`, attributes, equipment, passengers, vehicle, leash holder) into `out`.
    fn pairing_live(&self, k: RowKey, out: &mut PairingInputs);
    /// `packDirty` clearing only the consumed slot latches then the pending attributes it consumed; `dirt` is this row's `before_sync` answer cleared by earlier drains; may return an empty batch without reading when `!dirt.any()`.
    fn drain_dirty(&mut self, k: RowKey, dirt: RowDirt) -> DirtyBatch;
    /// Moves `NewMinecartBehavior.lerpSteps` into `out` and clears them.
    fn take_cart_steps(&mut self, k: RowKey, out: &mut Vec<MinecartStep>);
    /// Clears exactly `bits` of the row's sync requests.
    fn ack_sync(&mut self, k: RowKey, bits: SyncBits);
    /// `sendChanges` (SE:106-119) for item frame `k`: ticks its filled map for every player of the level and appends the update packets owed, in player order.
    fn frame_map(&mut self, k: RowKey, out: &mut Vec<FrameMapPacket>);
    fn riding(&self) -> &dyn RidingLookup;
}

#[cfg(any(test, feature = "test-support"))]
pub use fixture::{FixtureRow, TrackFixture};

#[cfg(any(test, feature = "test-support"))]
mod fixture {
    use super::*;
    use crate::lan::entity::Riding;
    use crate::lan::track::TrackTag;
    use smallvec::SmallVec;
    use sunrise_protocol::item::Stack;

    /// One fixture entity: live facts, pending dirt and the live pairing payload a test controls.
    #[derive(Clone, Debug)]
    pub struct FixtureRow {
        pub id: i32,
        pub uuid: u128,
        pub kind: EntityTypeKey,
        pub entity_key: Option<EntityKey>,
        pub custom_kind: Option<String>,
        pub general: Option<General>,
        pub position: [f64; 3],
        /// The vanilla `position` where it differs from the tracking `position` (a painting's anchor).
        pub physical: Option<[f64; 3]>,
        pub velocity: [f64; 3],
        pub yaw: f32,
        pub pitch: f32,
        pub head_yaw: f32,
        pub data: i32,
        pub on_ground: bool,
        pub vertical_collision: bool,
        pub horizontal_collision: bool,
        pub precise: bool,
        pub stepped: bool,
        pub fall_flying: bool,
        pub acceleration: Option<f64>,
        pub leash: Option<i32>,
        pub sync: SyncBits,
        pub in_ticking_range: bool,
        pub spectator: bool,
        pub watching: bool,
        pub hidden: Option<u8>,
        pub cart_steps: Option<Vec<MinecartStep>>,
        pub dirty_data: Vec<DataEntry>,
        pub dirty_attributes: Vec<AttributeSnapshot>,
        pub non_default: Vec<DataEntry>,
        pub effects_on_sync: Vec<DataEntry>,
        pub equipment: Vec<(u8, Option<Stack>)>,
        pub attributes: Vec<AttributeSnapshot>,
        /// How many times the tracker read this row's facts.
        pub facts_reads: std::cell::Cell<u32>,
        pub before_sync_calls: u32,
        pub drains: u32,
        pub cart_takes: u32,
        pub acked: SyncBits,
        /// The map packets each `frame_map` of this row hands out.
        pub frame_maps: Vec<FrameMapPacket>,
        pub frame_map_calls: u32,
    }

    impl FixtureRow {
        pub fn new(id: i32, uuid: u128, kind: EntityTypeKey) -> Self {
            Self {
                id,
                uuid,
                kind,
                entity_key: None,
                custom_kind: None,
                general: None,
                position: [0.0; 3],
                physical: None,
                velocity: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                head_yaw: 0.0,
                data: 0,
                on_ground: false,
                vertical_collision: false,
                horizontal_collision: false,
                precise: false,
                stepped: false,
                fall_flying: false,
                acceleration: None,
                leash: None,
                sync: SyncBits::EMPTY,
                in_ticking_range: true,
                spectator: false,
                watching: false,
                hidden: None,
                cart_steps: None,
                dirty_data: Vec::new(),
                dirty_attributes: Vec::new(),
                non_default: Vec::new(),
                effects_on_sync: Vec::new(),
                equipment: Vec::new(),
                attributes: Vec::new(),
                facts_reads: std::cell::Cell::new(0),
                before_sync_calls: 0,
                drains: 0,
                cart_takes: 0,
                acked: SyncBits::EMPTY,
                frame_maps: Vec::new(),
                frame_map_calls: 0,
            }
        }

        pub fn at(mut self, position: [f64; 3]) -> Self {
            self.position = position;
            self
        }

        pub fn moving(mut self, velocity: [f64; 3]) -> Self {
            self.velocity = velocity;
            self
        }

        pub fn custom(mut self, custom_kind: &str, general: Option<General>) -> Self {
            self.custom_kind = Some(custom_kind.to_owned());
            self.general = general;
            self
        }

        pub fn admitted(mut self, key: EntityKey) -> Self {
            self.entity_key = Some(key);
            self
        }

        pub fn idle(mut self) -> Self {
            self.in_ticking_range = false;
            self
        }

        pub fn key(&self) -> RowKey {
            TrackKey::Entity(TrackTag { id: self.id as u32 })
        }
    }

    /// A test-only [`TrackSource`] over owned rows and a riding table, run through the production K9 algorithm.
    #[derive(Default)]
    pub struct TrackFixture {
        pub rows: Vec<FixtureRow>,
        pub riding: Riding,
    }

    impl TrackFixture {
        pub fn new() -> Self {
            Self::default()
        }

        /// Adds `row`, replacing a row with the same id in place.
        pub fn push(&mut self, row: FixtureRow) -> &mut FixtureRow {
            let at = match self.rows.iter().position(|r| r.id == row.id) {
                Some(at) => {
                    self.rows[at] = row;
                    at
                }
                None => {
                    self.rows.push(row);
                    self.rows.len() - 1
                }
            };
            &mut self.rows[at]
        }

        pub fn with(mut self, row: FixtureRow) -> Self {
            self.push(row);
            self
        }

        pub fn remove(&mut self, id: i32) -> Option<FixtureRow> {
            let at = self.rows.iter().position(|r| r.id == id)?;
            Some(self.rows.remove(at))
        }

        /// The row with wire id `id`, found at once when rows sit in id order from 1.
        pub fn get(&self, id: i32) -> Option<&FixtureRow> {
            match self.dense_index(id) {
                Some(at) => Some(&self.rows[at]),
                None => self.rows.iter().find(|r| r.id == id),
            }
        }

        pub fn get_mut(&mut self, id: i32) -> Option<&mut FixtureRow> {
            match self.dense_index(id) {
                Some(at) => Some(&mut self.rows[at]),
                None => self.rows.iter_mut().find(|r| r.id == id),
            }
        }

        fn dense_index(&self, id: i32) -> Option<usize> {
            let at = usize::try_from(id).ok()?.checked_sub(1)?;
            (self.rows.get(at)?.id == id).then_some(at)
        }

        /// The rows' keys in fixture order, for the standalone presence and admission lists.
        pub fn keys(&self) -> Vec<RowKey> {
            self.rows.iter().map(FixtureRow::key).collect()
        }

        fn row(&self, k: RowKey) -> &FixtureRow {
            self.get(k.id() as i32)
                .unwrap_or_else(|| panic!("fixture has no row {}", k.id()))
        }

        fn row_mut(&mut self, k: RowKey) -> &mut FixtureRow {
            self.get_mut(k.id() as i32)
                .unwrap_or_else(|| panic!("fixture has no row {}", k.id()))
        }
    }

    impl TrackSource for TrackFixture {
        fn admitted_key(&self, k: RowKey) -> Option<EntityKey> {
            self.get(k.id() as i32).and_then(|r| r.entity_key)
        }

        fn identity(&self, k: RowKey) -> TrackIdentity<'_> {
            let r = self.row(k);
            TrackIdentity {
                uuid: r.uuid,
                custom_kind: r.custom_kind.as_deref(),
                general: r.general,
            }
        }

        fn facts(&self, k: RowKey) -> TrackFacts {
            facts_of(self.row(k))
        }

        fn current_facts(&self, k: RowKey, admitted: Option<EntityKey>) -> Option<TrackFacts> {
            let r = match self.get(k.id() as i32) {
                Some(r) => r,
                None if admitted.is_none() => panic!("fixture has no row {}", k.id()),
                None => return None,
            };
            (r.entity_key == admitted).then(|| facts_of(r))
        }

        fn before_sync(&mut self, k: RowKey) -> RowDirt {
            let r = self.row_mut(k);
            r.before_sync_calls += 1;
            let effects = std::mem::take(&mut r.effects_on_sync);
            for entry in effects {
                match r.non_default.iter_mut().find(|e| e.index == entry.index) {
                    Some(kept) => *kept = entry.clone(),
                    None => r.non_default.push(entry.clone()),
                }
                r.dirty_data.retain(|e| e.index != entry.index);
                r.dirty_data.push(entry);
            }
            r.dirty_data.sort_by_key(|e| e.index);
            RowDirt {
                data: !r.dirty_data.is_empty(),
                attributes: !r.dirty_attributes.is_empty(),
            }
        }

        fn non_default(&self, k: RowKey, out: &mut Vec<DataEntry>) {
            out.clear();
            out.extend_from_slice(&self.row(k).non_default);
        }

        fn pairing_live(&self, k: RowKey, out: &mut PairingInputs) {
            let r = self.row(k);
            out.add.data = if r.general.is_some() { 0 } else { r.data };
            out.attributes.clear();
            out.attributes.extend(r.attributes.iter().cloned());
            out.equipment.clear();
            out.equipment.extend(r.equipment.iter().cloned());
            out.equipment.sort_by_key(|&(slot, _)| slot);
            RidingLookup::passengers(&self.riding, r.id, &mut out.passengers);
            out.vehicle = self.riding.vehicle_of(r.id).map(|v| {
                let mut seats = SmallVec::new();
                RidingLookup::passengers(&self.riding, v, &mut seats);
                (v, seats)
            });
            out.leash_holder = r.leash;
        }

        fn drain_dirty(&mut self, k: RowKey, _dirt: RowDirt) -> DirtyBatch {
            let r = self.row_mut(k);
            r.drains += 1;
            DirtyBatch {
                data: std::mem::take(&mut r.dirty_data),
                attributes: std::mem::take(&mut r.dirty_attributes),
            }
        }

        fn take_cart_steps(&mut self, k: RowKey, out: &mut Vec<MinecartStep>) {
            let r = self.row_mut(k);
            r.cart_takes += 1;
            if let Some(steps) = &mut r.cart_steps {
                out.append(steps);
            }
        }

        fn ack_sync(&mut self, k: RowKey, bits: SyncBits) {
            let r = self.row_mut(k);
            r.sync.remove(bits);
            r.acked |= bits;
        }

        fn frame_map(&mut self, k: RowKey, out: &mut Vec<FrameMapPacket>) {
            let r = self.row_mut(k);
            r.frame_map_calls += 1;
            out.extend(r.frame_maps.iter().cloned());
        }

        fn riding(&self) -> &dyn RidingLookup {
            &self.riding
        }
    }

    fn facts_of(r: &FixtureRow) -> TrackFacts {
        r.facts_reads.set(r.facts_reads.get() + 1);
        TrackFacts {
            id: r.id,
            kind: r.kind,
            position: r.position,
            entity_position: r.physical.unwrap_or(r.position),
            velocity: r.velocity,
            yaw: r.yaw,
            pitch: r.pitch,
            head_yaw: r.head_yaw,
            data: r.data,
            on_ground: r.on_ground,
            vertical_collision: r.vertical_collision,
            horizontal_collision: r.horizontal_collision,
            precise: r.precise,
            stepped: r.stepped,
            improved_cart: r.cart_steps.is_some(),
            fall_flying: r.fall_flying,
            acceleration: r.acceleration,
            leash: r.leash,
            sync: r.sync,
            in_ticking_range: r.in_ticking_range,
            spectator: r.spectator,
            watching: r.watching,
            hidden: r.hidden,
            sync_hint: RowSyncHint::UNKNOWN,
        }
    }
}
