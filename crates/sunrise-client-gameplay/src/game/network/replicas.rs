use super::replica_facts::EndpointFactTable;
use mod_api::{EntityId, EntityTypeKey, PlayerRecord, ReplicaSerial};
use std::fmt;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::remote::minecarts::CartLerp;
use sunrise_protocol::packets::play::AttributeSnapshot;
use sunrise_sim::{
    fast_hash::FxHashMap,
    lan::view_transition::{InvalidTransition, RoleBinding, ViewEpoch, ViewRole, ViewTransition},
    mobs::OldLiving,
    pose::SizeAnswer,
    store::{
        barrier::{BarrierActive, StoreBarrier},
        base::{EntityBase, RemovalReason},
        classes_generated::{EffectId, EqRule, SlotSpec, kind_spec},
        column::SlotColumn,
        entity_store::{EntityStore, StoreView, layout_slot},
        family::Family,
        key::{EntityKey, Occupant},
        occupant::ClientOccupant,
        sim_caps::{Retire, RetireReason},
        synced::{
            SyncedEffects,
            identity::IdentifiedSlotMut,
            receive::{SyncedReceiveTarget, SyncedWireValue, assign_wire_identified},
            write::SyncedHost,
        },
    },
};
use sunrise_world::{
    attributes::Instance, linear_interpolation::LinearInterpolation,
    stepped_interpolation::SteppedInterpolation,
};

/// An exact client replica: one wire id held by one replica, never a later one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReplicaId {
    pub wire: EntityId,
    pub serial: ReplicaSerial,
}

/// The session counter of replica serials; it outlives every registry.
#[derive(Clone, Copy, Debug)]
pub struct ReplicaSerials {
    next: Option<ReplicaSerial>,
    next_player_record: u64,
}

impl Default for ReplicaSerials {
    fn default() -> Self {
        Self {
            next: Some(ReplicaSerial::FIRST),
            next_player_record: 1,
        }
    }
}

impl ReplicaSerials {
    /// The next `PlayerRecord`; panics only after `u64::MAX` records in one session.
    pub fn next_player_record(&mut self) -> PlayerRecord {
        let raw = self.next_player_record;
        self.next_player_record = raw
            .checked_add(1)
            .expect("a session mints fewer than u64::MAX player records");
        PlayerRecord::new(raw).expect("player record counter starts at 1")
    }

    /// The next serial; panics only after `u64::MAX` replicas in one session.
    pub fn mint(&mut self) -> ReplicaSerial {
        let serial = self
            .next
            .expect("a session mints fewer than u64::MAX replicas");
        self.next = serial.next();
        serial
    }
}

/// Why a registry refused a transition; a refusal leaves the registry untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionRefused {
    Invalid(InvalidTransition),
    /// The incoming binding of this registry's role is not later than the one it holds.
    Stale {
        role: ViewRole,
        held: ViewEpoch,
        incoming: ViewEpoch,
    },
}

impl fmt::Display for TransitionRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(invalid) => fmt::Display::fmt(invalid, f),
            Self::Stale {
                role,
                held,
                incoming,
            } => write!(
                f,
                "view role {role:?} holds epoch {} and cannot rebind to epoch {}",
                held.get(),
                incoming.get()
            ),
        }
    }
}

impl std::error::Error for TransitionRefused {}

/// The storage column that holds a client replica after placement finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplicaColumn {
    Body(Family),
    LocalPlayer,
    Display,
    Interaction,
    General,
    BaseOnly,
}

/// Why a registry refused to record a completed placement; a refusal leaves the registry untouched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementError {
    /// The key is not bound to a live replica in this registry.
    Absent(EntityKey),
    /// The replica handle does not match the live replica currently bound to `key`.
    Stale { replica: ReplicaId, key: EntityKey },
    /// The replica already finished placement in `existing`.
    AlreadyPlaced {
        key: EntityKey,
        existing: ReplicaColumn,
    },
}

impl fmt::Display for PlacementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent(key) => write!(
                f,
                "replica key ({}:{}) is not bound in this registry",
                key.slot(),
                key.r#gen()
            ),
            Self::Stale { replica, key } => write!(
                f,
                "replica ({}#{}) is stale for key ({}:{})",
                replica.wire.get(),
                replica.serial.get(),
                key.slot(),
                key.r#gen()
            ),
            Self::AlreadyPlaced { key, existing } => write!(
                f,
                "replica key ({}:{}) is already placed in {existing:?}",
                key.slot(),
                key.r#gen()
            ),
        }
    }
}

impl std::error::Error for PlacementError {}

/// Vanilla `LivingEntity` head-yaw easing (`lerpHeadTo` / `lerpHeadRotationStep`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeadRotationStep {
    pub target: f32,
    pub steps: u16,
}

impl HeadRotationStep {
    pub fn set_target(&mut self, head_yaw: f32, steps: u16) {
        self.target = head_yaw;
        self.steps = steps;
    }

    pub fn cancel(&mut self) {
        self.steps = 0;
    }

    pub fn step(&mut self, cur_head_yaw: f32) -> f32 {
        if self.steps == 0 {
            return cur_head_yaw;
        }
        let from = f64::from(cur_head_yaw);
        let a = 1.0 / f64::from(self.steps);
        let next = from + a * sunrise_core::mth::wrap_degrees_f64(f64::from(self.target) - from);
        self.steps -= 1;
        next as f32
    }
}

/// The client-only pose state of one replica: the previous tick's values and what interpolates it.
#[derive(Clone, Debug)]
pub struct LivePose {
    pub old_pos: Vec3,
    pub old_yaw: f32,
    pub old_pitch: f32,
    pub head_yaw: f32,
    pub old_head_yaw: f32,
    pub old_body_yaw: f32,
    pub codec_base: Vec3,
    pub tick_count: i32,
    pub size_answer: Option<SizeAnswer>,
    pub linear: Option<LinearInterpolation>,
    pub head_step: Option<HeadRotationStep>,
    pub stepped: Option<SteppedInterpolation>,
    pub mod_fire_immune: bool,
}

impl LivePose {
    pub fn new(pos: Vec3, yaw: f32, pitch: f32) -> Self {
        Self {
            old_pos: pos,
            old_yaw: yaw,
            old_pitch: pitch,
            head_yaw: yaw,
            old_head_yaw: yaw,
            old_body_yaw: yaw,
            codec_base: pos,
            tick_count: 0,
            size_answer: None,
            linear: None,
            head_step: None,
            stepped: None,
            mod_fire_immune: false,
        }
    }

    /// `Entity.getViewYRot`: a living entity looks along its head, any other along its body.
    pub fn view_y_rot(&self, base: &EntityBase, is_living: bool) -> f32 {
        if is_living { self.head_yaw } else { base.yaw }
    }

    /// `Entity.baseTick` and `LivingEntity.tick`: the current values become the previous tick's.
    pub fn advance_old(&mut self, base: &EntityBase) {
        self.old_pos = base.position();
        self.old_yaw = base.yaw;
        self.old_pitch = base.pitch;
        self.old_head_yaw = self.head_yaw;
    }

    /// The previous tick's living pose, read by value before any column is lent mutably.
    pub fn old_living(&self) -> OldLiving {
        OldLiving {
            pos: self.old_pos,
            yaw: self.old_yaw,
            pitch: self.old_pitch,
            head_yaw: self.old_head_yaw,
            body_yaw: self.old_body_yaw,
        }
    }

    /// `setOldPosAndRot` (see `native_entity_previous_common.rs`) and `LivingEntity`'s old head and body: the current values become the previous tick's, leaving age, interpolation and codec alone.
    pub fn snap_living(&mut self, base: &EntityBase, head: f32, body: f32) {
        self.set_old_living(OldLiving {
            pos: base.position(),
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: head,
            body_yaw: body,
        });
    }

    /// Replaces the previous tick's living pose with an explicitly supplied one (a seat placement or a detached preview's prior transform).
    pub fn set_old_living(&mut self, old: OldLiving) {
        self.old_pos = old.pos;
        self.old_yaw = old.yaw;
        self.old_pitch = old.pitch;
        self.old_head_yaw = old.head_yaw;
        self.old_body_yaw = old.body_yaw;
    }
}

/// The three `DisplayEntity` latches a synced-data update raises for the next client tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayLatches {
    pub update_start_tick: bool,
    pub update_interpolation_duration: bool,
    pub update_render_state: bool,
}

impl DisplayLatches {
    pub const fn any(&self) -> bool {
        self.update_start_tick || self.update_interpolation_duration || self.update_render_state
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// What the renderer must rebuild for one replica.
#[derive(Clone, Debug, Default)]
pub struct Presentation {
    pub latches: DisplayLatches,
    pub render_version: u64,
}

/// An owned copy of a replica's pose, kept after the replica itself is gone.
#[derive(Clone, Debug)]
pub struct OwnedPose {
    pub pos: Vec3,
    pub old_pos: Vec3,
    pub yaw: f32,
    pub old_yaw: f32,
    pub pitch: f32,
    pub old_pitch: f32,
    pub head_yaw: f32,
    pub old_head_yaw: f32,
    pub eye_height: f32,
    pub kind: EntityTypeKey,
}

/// The camera left on its last subject when that replica was retired.
#[derive(Clone, Debug)]
pub struct DetachedCamera {
    pub subject: Option<ReplicaId>,
    pub snapshot: OwnedPose,
}

/// The old player's attributes a respawn carries to the new player (`handleRespawn`).
#[derive(Clone, Debug, Default)]
pub struct PendingLocalAttributes {
    pub keep_modifiers: bool,
    pub modifiers_lost: bool,
    pub instances: Vec<(String, Instance)>,
    pub early: Vec<Vec<AttributeSnapshot>>,
}

/// Ownership metadata for a remote fishing hook replica.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemoteHookOwner {
    pub owner: u32,
    pub owner_fishing: bool,
}

/// One view role's replica registry: wire id to exact replica, plus the per-replica client columns.
pub struct ReplicaRegistry {
    binding: RoleBinding,
    by_wire: FxHashMap<EntityId, (EntityKey, ReplicaSerial)>,
    by_key: FxHashMap<EntityKey, EntityId>, // LOOKUP
    local: Option<(EntityId, EntityKey, ReplicaSerial)>,
    columns: SlotColumn<(ReplicaSerial, ReplicaColumn)>,
    live_poses: SlotColumn<LivePose>,
    present: SlotColumn<Presentation>,
    cart_lerps: SlotColumn<CartLerp>,
    hook_owners: SlotColumn<RemoteHookOwner>,
    pending_local_attributes: Option<(ReplicaId, PendingLocalAttributes)>,
    player_records_by_uuid: FxHashMap<u128, PlayerRecord>, // LOOKUP
    player_uuids_by_record: FxHashMap<PlayerRecord, u128>, // LOOKUP
}

impl fmt::Debug for ReplicaRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplicaRegistry")
            .field("binding", &self.binding)
            .field("by_wire", &self.by_wire)
            .field("by_key", &self.by_key)
            .field("local", &self.local)
            .field("columns", &self.columns)
            .field("live_poses", &self.live_poses)
            .field("present", &self.present)
            .field("cart_lerps_len", &self.cart_lerps.len())
            .field("hook_owners", &self.hook_owners)
            .field("pending_local_attributes", &self.pending_local_attributes)
            .field("player_records_by_uuid", &self.player_records_by_uuid)
            .field("player_uuids_by_record", &self.player_uuids_by_record)
            .finish()
    }
}

impl ReplicaRegistry {
    pub fn new(binding: RoleBinding) -> Self {
        Self {
            binding,
            by_wire: FxHashMap::default(),
            by_key: FxHashMap::default(),
            local: None,
            columns: SlotColumn::new(),
            live_poses: SlotColumn::new(),
            present: SlotColumn::new(),
            cart_lerps: SlotColumn::new(),
            hook_owners: SlotColumn::new(),
            pending_local_attributes: None,
            player_records_by_uuid: FxHashMap::default(),
            player_uuids_by_record: FxHashMap::default(),
        }
    }

    pub const fn binding(&self) -> RoleBinding {
        self.binding
    }

    pub const fn role(&self) -> ViewRole {
        self.binding.role
    }

    /// The exact handle of whatever replica holds `wire` now.
    pub fn mint_by_wire(&self, wire: EntityId) -> Option<ReplicaId> {
        let &(_, serial) = self.by_wire.get(&wire)?;
        Some(ReplicaId { wire, serial })
    }

    /// The storage key only while the same replica still holds the wire id.
    pub fn resolve_exact(&self, replica: ReplicaId) -> Option<EntityKey> {
        match self.by_wire.get(&replica.wire) {
            Some(&(key, serial)) if serial == replica.serial => Some(key),
            _ => None,
        }
    }

    /// The storage key of whatever replica holds `wire` now.
    pub fn key_by_wire(&self, wire: EntityId) -> Option<EntityKey> {
        self.by_wire.get(&wire).map(|&(key, _)| key)
    }

    /// `key_by_wire` for a packet's signed entity id; zero holds no replica.
    pub fn key_by_wire_i32(&self, wire: i32) -> Option<EntityKey> {
        self.key_by_wire(EntityId::from_wire(wire)?)
    }

    /// Mints or returns the session-scoped `PlayerRecord` for `uuid`, stable across respawn and tracking re-entry.
    pub fn ensure_player_record(
        &mut self,
        serials: &mut ReplicaSerials,
        uuid: u128,
    ) -> PlayerRecord {
        if let Some(&record) = self.player_records_by_uuid.get(&uuid) {
            return record;
        }
        let record = serials.next_player_record();
        self.player_records_by_uuid.insert(uuid, record);
        self.player_uuids_by_record.insert(record, uuid);
        record
    }

    /// Retires `uuid`'s `PlayerRecord` (`PlayerInfoRemove`); a later sighting mints a fresh one.
    pub fn retire_player_record(&mut self, uuid: u128) -> Option<PlayerRecord> {
        let record = self.player_records_by_uuid.remove(&uuid)?;
        self.player_uuids_by_record.remove(&record);
        Some(record)
    }

    /// The session-scoped `PlayerRecord` for `uuid`, if sighted in this session.
    pub fn player_record_of(&self, uuid: u128) -> Option<PlayerRecord> {
        self.player_records_by_uuid.get(&uuid).copied()
    }

    /// The profile UUID bound to `record` in this session, if live.
    pub fn uuid_of_player_record(&self, record: PlayerRecord) -> Option<u128> {
        self.player_uuids_by_record.get(&record).copied()
    }

    /// Drops the session's `PlayerRecord` map on disconnect.
    pub fn clear_player_records(&mut self) {
        self.player_records_by_uuid.clear();
        self.player_uuids_by_record.clear();
    }

    /// The wire id a storage key is bound under now.
    pub fn wire_of_key(&self, key: EntityKey) -> Option<EntityId> {
        self.by_key.get(&key).copied()
    }

    /// Every bound `(wire, key, serial)`, in no particular order.
    pub fn iter_wire(&self) -> impl Iterator<Item = (EntityId, EntityKey, ReplicaSerial)> + '_ {
        self.by_wire
            .iter()
            .map(|(&wire, &(key, serial))| (wire, key, serial))
    }

    fn live_serial(&self, key: EntityKey) -> Option<ReplicaSerial> {
        let &wire = self.by_key.get(&key)?;
        let &(bound_key, serial) = self.by_wire.get(&wire)?;
        (bound_key == key).then_some(serial)
    }

    /// The storage column recorded for `key`, or `None` when absent, stale, or still constructing.
    pub fn column_of(&self, key: EntityKey) -> Option<ReplicaColumn> {
        let serial = self.live_serial(key)?;
        self.columns
            .get(key)
            .filter(|&&(placed_serial, _)| placed_serial == serial)
            .map(|&(_, col)| col)
    }

    /// Whether `key` is bound to a live replica that has not yet finished placement.
    pub fn is_constructing(&self, key: EntityKey) -> bool {
        self.live_serial(key).is_some() && self.column_of(key).is_none()
    }

    /// Records the completed storage column for a live replica once; refuses absent keys or duplicate writes.
    pub fn finish_placement(
        &mut self,
        key: EntityKey,
        col: ReplicaColumn,
    ) -> Result<(), PlacementError> {
        let Some(serial) = self.live_serial(key) else {
            return Err(PlacementError::Absent(key));
        };
        if let Some(&(placed_serial, existing)) = self.columns.get(key)
            && placed_serial == serial
        {
            return Err(PlacementError::AlreadyPlaced { key, existing });
        }
        self.columns.insert(key, (serial, col));
        Ok(())
    }

    /// Records the completed storage column for `replica` at `key` once; refuses absent keys, stale handles, or duplicate writes.
    pub fn finish_placement_for(
        &mut self,
        replica: ReplicaId,
        key: EntityKey,
        col: ReplicaColumn,
    ) -> Result<(), PlacementError> {
        let Some(serial) = self.live_serial(key) else {
            return Err(PlacementError::Absent(key));
        };
        if self.resolve_exact(replica) != Some(key) || serial != replica.serial {
            return Err(PlacementError::Stale { replica, key });
        }
        if let Some(&(placed_serial, existing)) = self.columns.get(key)
            && placed_serial == serial
        {
            return Err(PlacementError::AlreadyPlaced { key, existing });
        }
        self.columns.insert(key, (replica.serial, col));
        Ok(())
    }

    /// Number of bound replicas whose placement has finished.
    pub fn placed_len(&self) -> usize {
        self.columns.len()
    }

    fn clear_local_wire(&mut self, wire: EntityId) {
        if self
            .local
            .is_some_and(|(local_wire, ..)| local_wire == wire)
        {
            self.local = None;
            self.pending_local_attributes = None;
        }
    }

    /// `AddEntity`: binds a new replica under a new serial and returns the one it retired, if any.
    pub fn attach(
        &mut self,
        serials: &mut ReplicaSerials,
        wire: EntityId,
        key: EntityKey,
    ) -> (ReplicaId, Option<ReplicaId>) {
        let serial = serials.mint();
        if let Some(prev_wire) = self.by_key.remove(&key)
            && prev_wire != wire
        {
            self.by_wire.remove(&prev_wire);
            self.forget_key(key);
            self.clear_local_wire(prev_wire);
        }
        let retired = self
            .by_wire
            .insert(wire, (key, serial))
            .map(|(old_key, old)| {
                self.forget_key(old_key);
                self.clear_local_wire(wire);
                ReplicaId { wire, serial: old }
            });
        self.columns.remove(key);
        self.by_key.insert(key, wire);
        (ReplicaId { wire, serial }, retired)
    }

    /// Retires the replica holding `wire`, if any; retiring the local replica drops its carry.
    pub fn detach(&mut self, wire: EntityId) -> Option<ReplicaId> {
        let (key, serial) = self.by_wire.remove(&wire)?;
        self.forget_key(key);
        self.clear_local_wire(wire);
        Some(ReplicaId { wire, serial })
    }

    fn forget_key(&mut self, key: EntityKey) {
        self.by_key.remove(&key);
        self.columns.remove(key);
        self.live_poses.remove(key);
        self.present.remove(key);
        self.cart_lerps.remove(key);
        self.clear_remote_hook_owner(key);
    }

    /// `Login`: admits the local player as an endpoint with an empty carry that queues its early attributes.
    pub fn login_endpoint(
        &mut self,
        serials: &mut ReplicaSerials,
        wire: EntityId,
        key: EntityKey,
    ) -> (ReplicaId, Option<ReplicaId>) {
        self.pending_local_attributes = None;
        let (fresh, retired) = self.bind_local(serials, wire, key);
        self.pending_local_attributes = Some((fresh, PendingLocalAttributes::default()));
        (fresh, retired)
    }

    /// Respawn: the previous local replica retires and the new one mints a new serial, taking over the carry.
    pub fn respawn_local(
        &mut self,
        serials: &mut ReplicaSerials,
        wire: EntityId,
        key: EntityKey,
    ) -> (ReplicaId, Option<ReplicaId>) {
        self.bind_local(serials, wire, key)
    }

    fn bind_local(
        &mut self,
        serials: &mut ReplicaSerials,
        wire: EntityId,
        key: EntityKey,
    ) -> (ReplicaId, Option<ReplicaId>) {
        let prior = self.local_id();
        let carry = self.pending_local_attributes.take();
        let prior_retired = prior
            .filter(|prior| prior.wire != wire)
            .and_then(|prior| self.detach(prior.wire));
        let (fresh, retired) = self.attach(serials, wire, key);
        let retired = retired.or(prior_retired);
        self.local = Some((wire, key, fresh.serial));
        self.pending_local_attributes = carry
            .filter(|&(bound, _)| Some(bound) == prior)
            .map(|(_, pending)| (fresh, pending));
        self.finish_placement_for(fresh, key, ReplicaColumn::LocalPlayer)
            .expect("fresh local replica accepts LocalPlayer placement");
        (fresh, retired)
    }

    /// Moves the replica `replica` onto the body at `key`, keeping its serial; `false` when it is no longer held.
    pub fn rebind_body(&mut self, replica: ReplicaId, key: EntityKey) -> bool {
        let Some(old_key) = self.resolve_exact(replica) else {
            return false;
        };
        if old_key == key {
            return true;
        }
        if self.by_key.get(&key).is_some_and(|&w| w != replica.wire) {
            return false;
        }
        self.by_wire.insert(replica.wire, (key, replica.serial));
        self.by_key.remove(&old_key);
        self.by_key.insert(key, replica.wire);
        if let Some((placed_serial, col)) = self.columns.remove(old_key)
            && placed_serial == replica.serial
        {
            self.columns.insert(key, (placed_serial, col));
        } else {
            self.columns.remove(key);
        }
        if let Some(pose) = self.live_poses.remove(old_key) {
            self.live_poses.insert(key, pose);
        }
        if let Some(present) = self.present.remove(old_key) {
            self.present.insert(key, present);
        }
        if let Some(cart_lerp) = self.cart_lerps.remove(old_key) {
            self.cart_lerps.insert(key, cart_lerp);
        }
        if let Some(hook_owner) = self.hook_owners.remove(old_key) {
            self.hook_owners.insert(key, hook_owner);
        }
        if let Some((wire, local_key, _)) = self.local.as_mut()
            && *wire == replica.wire
        {
            *local_key = key;
        }
        true
    }

    pub fn local(&self) -> Option<(EntityKey, ReplicaSerial)> {
        self.local.map(|(_, key, serial)| (key, serial))
    }

    pub fn is_local_key(&self, key: EntityKey) -> bool {
        self.local.is_some_and(|(_, local_key, _)| local_key == key)
    }

    /// The exact handle of the local player's replica.
    pub fn local_id(&self) -> Option<ReplicaId> {
        self.local
            .map(|(wire, _, serial)| ReplicaId { wire, serial })
    }

    /// Retires every replica of this registry; the registry stays bound to its role.
    pub fn retire_all(&mut self) {
        self.by_wire.clear();
        self.by_key.clear();
        self.local = None;
        self.columns = SlotColumn::new();
        self.live_poses = SlotColumn::new();
        self.present = SlotColumn::new();
        self.cart_lerps = SlotColumn::new();
        self.hook_owners = SlotColumn::new();
        self.pending_local_attributes = None;
    }

    /// Retires the replica holding `wire` from the registry, endpoint facts and store, detaching its riding there.
    pub fn retire_local(
        &mut self,
        store: &mut EntityStore<ClientOccupant>,
        facts: &mut EndpointFactTable,
        wire: EntityId,
        reason: RemovalReason,
    ) -> Option<(EntityKey, ReplicaId)> {
        let key = self.key_by_wire(wire)?;
        let replica = self.detach(wire)?;
        facts.remove(key);
        let mut edit = store.edit();
        edit.stop_riding(ClientOccupant(key));
        edit.eject_passengers(ClientOccupant(key));
        edit.remove(key, reason);
        Some((key, replica))
    }

    pub fn live_pose(&self, key: EntityKey) -> Option<&LivePose> {
        self.live_poses.get(key)
    }

    pub fn live_pose_mut(&mut self, key: EntityKey) -> Option<&mut LivePose> {
        self.live_poses.get_mut(key)
    }

    /// The previous tick's living pose of the replica still bound at exactly `key`.
    pub fn old_living(&self, key: EntityKey) -> Option<OldLiving> {
        self.live_serial(key)?;
        self.live_poses.get(key).map(LivePose::old_living)
    }

    /// Snaps the living pose of the replica still bound at exactly `key`; a removed or replaced row takes no write.
    pub fn snap_living(
        &mut self,
        key: EntityKey,
        base: &EntityBase,
        head: f32,
        body: f32,
    ) -> Option<OldLiving> {
        self.live_serial(key)?;
        let pose = self.live_poses.get_mut(key)?;
        pose.snap_living(base, head, body);
        Some(pose.old_living())
    }

    pub fn set_live_pose(&mut self, key: EntityKey, pose: LivePose) {
        self.live_poses.insert(key, pose);
    }

    pub fn iter_live_poses(&self) -> impl Iterator<Item = (EntityKey, &LivePose)> {
        self.live_poses.iter()
    }

    pub fn iter_live_poses_mut(&mut self) -> impl Iterator<Item = (EntityKey, &mut LivePose)> {
        self.live_poses.iter_mut()
    }

    pub fn cart_lerp(&self, key: EntityKey) -> Option<&CartLerp> {
        self.cart_lerps.get(key)
    }

    pub fn cart_lerp_mut(&mut self, key: EntityKey) -> Option<&mut CartLerp> {
        self.cart_lerps.get_mut(key)
    }

    pub fn set_cart_lerp(&mut self, key: EntityKey, lerp: CartLerp) {
        self.cart_lerps.insert(key, lerp);
    }

    pub fn remove_cart_lerp(&mut self, key: EntityKey) -> Option<CartLerp> {
        self.cart_lerps.remove(key)
    }

    pub fn has_cart_lerp(&self, key: EntityKey) -> bool {
        self.cart_lerps.contains(key)
    }

    pub fn hook_owner(&self, key: EntityKey) -> Option<RemoteHookOwner> {
        self.hook_owners.get(key).copied()
    }

    pub fn set_hook_owner(&mut self, key: EntityKey, meta: RemoteHookOwner) {
        self.hook_owners.insert(key, meta);
    }

    pub fn register_remote_hook_owner(&mut self, key: EntityKey, owner: u32) {
        for (_, meta) in self.hook_owners.iter_mut() {
            if meta.owner == owner {
                meta.owner_fishing = false;
            }
        }
        self.hook_owners.insert(
            key,
            RemoteHookOwner {
                owner,
                owner_fishing: true,
            },
        );
    }

    pub fn clear_remote_hook_owner(&mut self, key: EntityKey) -> Option<RemoteHookOwner> {
        let removed = self.hook_owners.remove(key)?;
        for (_, meta) in self.hook_owners.iter_mut() {
            if meta.owner == removed.owner {
                meta.owner_fishing = false;
            }
        }
        Some(removed)
    }

    pub fn iter_hook_owners(&self) -> impl Iterator<Item = (EntityKey, &RemoteHookOwner)> {
        self.hook_owners.iter()
    }

    pub fn has_remote_hook(&self, key: EntityKey) -> bool {
        self.hook_owners.contains(key)
    }

    pub fn presentation(&self, key: EntityKey) -> Option<&Presentation> {
        self.present.get(key)
    }

    pub fn presentation_mut(&mut self, key: EntityKey) -> Option<&mut Presentation> {
        self.present.get_mut(key)
    }

    pub fn ensure_presentation_mut(&mut self, key: EntityKey) -> &mut Presentation {
        if !self.present.contains(key) {
            self.present.insert(key, Presentation::default());
        }
        self.present
            .get_mut(key)
            .expect("the presentation row was just ensured")
    }

    /// Start of a client tick: every pose its own tick does not step takes its current values as the previous ones.
    pub fn advance_old_poses(
        &mut self,
        store: &StoreView<'_, ClientOccupant>,
        ticks_itself: impl Fn(EntityKey) -> bool,
    ) {
        for (key, pose) in self.live_poses.iter_mut() {
            if !ticks_itself(key)
                && let Some(base) = store.base(key)
            {
                pose.advance_old(base);
            }
        }
    }

    /// Frees vacated slots in every per-replica column once the store's barrier allows it.
    pub fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        let mut freed = 0;
        freed += self.columns.compact(barrier)?;
        freed += self.live_poses.compact(barrier)?;
        freed += self.present.compact(barrier)?;
        freed += self.cart_lerps.compact(barrier)?;
        freed += self.hook_owners.compact(barrier)?;
        Ok(freed)
    }

    pub fn pending_local_attributes(&self) -> Option<(ReplicaId, &PendingLocalAttributes)> {
        self.pending_local_attributes
            .as_ref()
            .map(|(replica, pending)| (*replica, pending))
    }

    pub fn pending_local_attributes_mut(
        &mut self,
    ) -> Option<(ReplicaId, &mut PendingLocalAttributes)> {
        self.pending_local_attributes
            .as_mut()
            .map(|(replica, pending)| (*replica, pending))
    }

    /// Binds `pending` to `replica`, retiring any carry a prior replica left.
    pub fn set_pending_local_attributes(
        &mut self,
        replica: ReplicaId,
        pending: PendingLocalAttributes,
    ) {
        self.pending_local_attributes = Some((replica, pending));
    }

    /// The carry only for `expected`; a carry bound to any other replica is stale and dropped.
    pub fn take_pending_local_attributes(
        &mut self,
        expected: ReplicaId,
    ) -> Option<PendingLocalAttributes> {
        let (replica, pending) = self.pending_local_attributes.take()?;
        (replica == expected).then_some(pending)
    }

    pub fn clear_pending_local_attributes(&mut self) {
        self.pending_local_attributes = None;
    }

    /// Retires and rebinds when `transition` rebuilds this registry's role; any other registry is untouched.
    pub fn apply(&mut self, transition: &ViewTransition) -> Result<bool, TransitionRefused> {
        transition.validate().map_err(TransitionRefused::Invalid)?;
        if !transition.retires(self.binding.role) {
            return Ok(false);
        }
        if let Some(incoming) = transition.binding_for(self.binding.role) {
            if incoming.epoch <= self.binding.epoch {
                return Err(TransitionRefused::Stale {
                    role: self.binding.role,
                    held: self.binding.epoch,
                    incoming: incoming.epoch,
                });
            }
            self.binding = incoming;
        }
        self.retire_all();
        Ok(true)
    }

    pub fn len(&self) -> usize {
        self.by_wire.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_wire.is_empty()
    }
}

/// Canonical entity type name for a replica kind, covering vanilla and mod-registered types.
pub fn replica_kind_name(kind: EntityTypeKey) -> Option<&'static str> {
    kind_spec(kind)
        .map(|spec| spec.id)
        .or_else(|| mod_api::__private::entity_type_name(kind))
}

/// Side marker for the dispatcher that runs `on_assign` effects after a client packet wrote a slot.
pub enum Client {}

/// The client bodies of every `onSyncedDataUpdated` override the generator places in an `on_assign` list.
pub trait ClientEffectBodies<O: Occupant> {
    fn refresh_dimensions(&mut self, at: O);
    fn living_set_pos_to_bed(&mut self, at: O);
    fn living_sync_use_item(&mut self, at: O);
    fn local_player_sync_use_item(&mut self, at: O);
    fn local_player_elytra_sound(&mut self, at: O);
    fn mannequin_update_skin(&mut self, at: O);
    fn display_update_culling(&mut self, at: O);
    fn display_set_pos_rot_interp_length(&mut self, at: O);
    fn display_latch_start_tick(&mut self, at: O);
    fn display_latch_interpolation_duration(&mut self, at: O);
    fn display_latch_render_state(&mut self, at: O);
    fn armadillo_reset_state_ticks(&mut self, at: O);
    fn camel_sync_dash_cooldown(&mut self, at: O);
    fn nautilus_sync_dash_cooldown(&mut self, at: O);
    fn frog_pose_animations(&mut self, at: O);
    fn steering_on_synced(&mut self, at: O);
    fn sniffer_sync_state_and_dimensions(&mut self, at: O);
    fn ender_dragon_sync_phase(&mut self, at: O);
    fn armor_stand_sync_client_flags(&mut self, at: O);
    fn hanging_set_direction(&mut self, at: O);
    fn item_frame_on_item_changed(&mut self, at: O);
    fn hanging_recalculate_bounding_box(&mut self, at: O);
    fn enderman_play_stare_sound(&mut self, at: O);
    fn guardian_reset_attack_target(&mut self, at: O);
    fn phantom_update_size_info(&mut self, at: O);
    fn shulker_rebuild_bounding_box(&mut self, at: O);
    fn breeze_pose_animations(&mut self, at: O);
    fn cube_mob_sync_size(&mut self, at: O);
    fn sulfur_cube_sync_fuse(&mut self, at: O);
    fn warden_pose_animations(&mut self, at: O);
    fn fishing_hook_sync_hooked_entity(&mut self, at: O);
    fn fishing_hook_sync_biting(&mut self, at: O);
    fn arrow_sync_in_ground_shake(&mut self, at: O);
    fn command_cart_sync_last_output(&mut self, at: O);
    fn command_cart_sync_command(&mut self, at: O);
}

/// Runs `SyncedEffects<Client, O>` over any `ClientEffectBodies`; the orphan rule bars a blanket impl on the bodies themselves.
pub struct ClientEffects<'a, H: ?Sized>(pub &'a mut H);

impl<O: Occupant, H: ClientEffectBodies<O> + ?Sized> SyncedEffects<Client, O>
    for ClientEffects<'_, H>
{
    fn run_effect(&mut self, at: O, effect: EffectId) {
        let host = &mut *self.0;
        match effect {
            EffectId::RefreshDimensions => host.refresh_dimensions(at),
            EffectId::LivingSetPosToBed => host.living_set_pos_to_bed(at),
            EffectId::LivingSyncUseItem => host.living_sync_use_item(at),
            EffectId::LocalPlayerSyncUseItem => host.local_player_sync_use_item(at),
            EffectId::LocalPlayerElytraSound => host.local_player_elytra_sound(at),
            EffectId::MannequinUpdateSkin => host.mannequin_update_skin(at),
            EffectId::DisplayUpdateCulling => host.display_update_culling(at),
            EffectId::DisplaySetPosRotInterpLength => host.display_set_pos_rot_interp_length(at),
            EffectId::DisplayLatchStartTick => host.display_latch_start_tick(at),
            EffectId::DisplayLatchInterpolationDuration => {
                host.display_latch_interpolation_duration(at)
            }
            EffectId::DisplayLatchRenderState => host.display_latch_render_state(at),
            EffectId::ArmadilloResetStateTicks => host.armadillo_reset_state_ticks(at),
            EffectId::CamelSyncDashCooldown => host.camel_sync_dash_cooldown(at),
            EffectId::NautilusSyncDashCooldown => host.nautilus_sync_dash_cooldown(at),
            EffectId::FrogPoseAnimations => host.frog_pose_animations(at),
            EffectId::SteeringOnSynced => host.steering_on_synced(at),
            EffectId::SnifferSyncStateAndDimensions => host.sniffer_sync_state_and_dimensions(at),
            EffectId::EnderDragonSyncPhase => host.ender_dragon_sync_phase(at),
            EffectId::ArmorStandSyncClientFlags => host.armor_stand_sync_client_flags(at),
            EffectId::HangingSetDirection => host.hanging_set_direction(at),
            EffectId::ItemFrameOnItemChanged => host.item_frame_on_item_changed(at),
            EffectId::HangingRecalculateBoundingBox => host.hanging_recalculate_bounding_box(at),
            EffectId::EndermanPlayStareSound => host.enderman_play_stare_sound(at),
            EffectId::GuardianResetAttackTarget => host.guardian_reset_attack_target(at),
            EffectId::PhantomUpdateSizeInfo => host.phantom_update_size_info(at),
            EffectId::ShulkerRebuildBoundingBox => host.shulker_rebuild_bounding_box(at),
            EffectId::BreezePoseAnimations => host.breeze_pose_animations(at),
            EffectId::CubeMobSyncSize => host.cube_mob_sync_size(at),
            EffectId::SulfurCubeSyncFuse => host.sulfur_cube_sync_fuse(at),
            EffectId::WardenPoseAnimations => host.warden_pose_animations(at),
            EffectId::FishingHookSyncHookedEntity => host.fishing_hook_sync_hooked_entity(at),
            EffectId::FishingHookSyncBiting => host.fishing_hook_sync_biting(at),
            EffectId::ArrowSyncInGroundShake => host.arrow_sync_in_ground_shake(at),
            EffectId::CommandCartSyncLastOutput => host.command_cart_sync_last_output(at),
            EffectId::CommandCartSyncCommand => host.command_cart_sync_command(at),
        }
    }
}

/// Vanilla `SynchedEntityData.assignValues` step: runs the slot's `on_assign` effects in generated order.
pub fn run_on_assign<O: Occupant, H: SyncedEffects<Client, O> + ?Sized>(
    host: &mut H,
    at: O,
    slot: &SlotSpec,
) {
    for &effect in slot.on_assign {
        host.run_effect(at, effect);
    }
}

/// The replica a client packet writes into, through the store's synced slots and the kind's layout.
pub struct ReplicaReceiveTarget<'a> {
    store: &'a mut EntityStore<ClientOccupant>,
    key: EntityKey,
    kind: EntityTypeKey,
}

impl<'a> ReplicaReceiveTarget<'a> {
    pub fn new(
        store: &'a mut EntityStore<ClientOccupant>,
        key: EntityKey,
        kind: EntityTypeKey,
    ) -> Self {
        Self { store, key, kind }
    }

    /// The generated spec of slot `index` in this kind's layout, which the store resolves by the family body the replica was admitted with.
    pub fn slot(&self, index: u8) -> Option<&'static SlotSpec> {
        layout_slot(self.kind, self.store.body(self.key), index)
    }
}

impl SyncedReceiveTarget for ReplicaReceiveTarget<'_> {
    fn serializer_of(&self, index: u8) -> Option<i32> {
        self.slot(index).map(|slot| slot.serializer)
    }

    fn assign_wire(&mut self, index: u8, value: SyncedWireValue) -> bool {
        let Some(spec) = self.slot(index) else {
            return false;
        };
        let at = ClientOccupant(self.key);
        let assigned = match spec.eq {
            EqRule::Equals => SyncedHost::write_plain(&mut *self.store, at, index, value).is_some(),
            EqRule::Identity => {
                match SyncedHost::identified_slot_mut(&mut *self.store, at, index) {
                    Some(IdentifiedSlotMut::ItemStack(slot)) => assign_wire_identified(slot, value),
                    Some(IdentifiedSlotMut::Particle(slot)) => assign_wire_identified(slot, value),
                    Some(IdentifiedSlotMut::Particles(slot)) => assign_wire_identified(slot, value),
                    None => false,
                }
            }
        };
        if assigned {
            SyncedHost::observe_write(&mut *self.store, at, index, false);
        }
        assigned
    }
}

/// The retirement a shared-sim turn asks of a client replica, read back by the caller afterwards.
#[derive(Debug, Default)]
pub struct ClientRetire {
    retired: Option<RetireReason>,
}

impl ClientRetire {
    pub fn reason(&self) -> Option<RetireReason> {
        self.retired
    }
}

impl Retire for ClientRetire {
    fn retire(&mut self, reason: RetireReason) {
        self.retired = Some(reason);
    }

    fn is_retired(&self) -> bool {
        self.retired.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::{ReplicaRegistry, ReplicaSerials};
    use mod_api::{__private::entity_types as vt, EntityTypeKey};
    use sunrise_core::LevelKey;
    use sunrise_sim::{
        lan::view_transition::{RoleBinding, ViewEpoch, ViewRole},
        store::{
            classes_generated::kind_spec,
            entity_store::{FamilyBody, layout_slot},
        },
    };

    const UUID: u128 = 0x1234;

    fn registry() -> ReplicaRegistry {
        ReplicaRegistry::new(RoleBinding {
            role: ViewRole::Active,
            epoch: ViewEpoch::new(1),
            level: LevelKey::OVERWORLD,
        })
    }

    #[test]
    fn retired_player_record_is_replaced_by_a_greater_one() {
        let mut serials = ReplicaSerials::default();
        let mut registry = registry();
        let first = registry.ensure_player_record(&mut serials, UUID);
        assert_eq!(registry.retire_player_record(UUID), Some(first));
        assert_eq!(registry.uuid_of_player_record(first), None);
        assert_eq!(registry.player_record_of(UUID), None);
        let second = registry.ensure_player_record(&mut serials, UUID);
        assert!(second.get() > first.get());
        assert_eq!(registry.uuid_of_player_record(second), Some(UUID));
        assert_eq!(registry.retire_player_record(0xdead), None);
    }

    fn serializers(
        kind: EntityTypeKey,
        body: Option<&FamilyBody>,
        indices: std::ops::RangeInclusive<u8>,
    ) -> Vec<Option<i32>> {
        indices
            .map(|index| layout_slot(kind, body, index).map(|slot| slot.serializer))
            .collect()
    }

    #[test]
    fn an_unregistered_kind_resolves_slots_by_the_family_it_was_admitted_as() {
        let kind = mod_api::__private::parts_installation::entity_type_key(
            sunrise_sim::store::classes_generated::KIND_COUNT as u32,
        );
        assert!(kind_spec(kind).is_none());

        let mob = FamilyBody::for_entity(kind, true, false);
        assert!(matches!(mob, FamilyBody::Mob(_)));
        let pig = serializers(vt::PIG, None, 0..=15);
        assert!(pig.iter().all(Option::is_some));
        assert_eq!(serializers(kind, Some(&mob), 0..=15), pig);

        let thrown = FamilyBody::for_entity(kind, false, true);
        assert!(matches!(thrown, FamilyBody::Projectile(_)));
        let item = layout_slot(vt::SNOWBALL, None, 8).unwrap();
        assert_eq!(
            layout_slot(kind, Some(&thrown), 8).map(|slot| slot.serializer),
            Some(item.serializer)
        );
        assert!(layout_slot(kind, Some(&thrown), 0).is_some());

        let bare = FamilyBody::for_entity(kind, false, false);
        assert!(matches!(bare, FamilyBody::Empty(_)));
        assert!(layout_slot(kind, Some(&bare), 7).is_some());
        assert!(layout_slot(kind, Some(&bare), 8).is_none());
        assert!(layout_slot(kind, None, 8).is_none());
    }

    #[test]
    fn decoded_replica_metadata_stamps_store_synced_in_packet_order_without_dirtying() {
        use super::ReplicaReceiveTarget;
        use mod_api::EntityId;
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_protocol::entity_data::{Particles, Value, serializer};
        use sunrise_sim::{
            store::{
                base::{DEFAULT_MAX_AIR, EntityBase},
                cold::ColdBase,
                entity_store::EntityStore,
                level_lifetime::LevelLives,
                occupant::ClientOccupant,
                synced::{
                    receive::{ReceiveCallbacks, ReceiveError, WireSyncedEntry, apply_entity_data},
                    write::SyncedHost,
                },
            },
            turn_changes::{ChangeDomain, RevisionStamp},
        };

        #[derive(Default)]
        struct Seen(Vec<(u8, RevisionStamp)>);
        impl ReceiveCallbacks<ReplicaReceiveTarget<'_>> for Seen {
            fn on_assign(&mut self, target: &mut ReplicaReceiveTarget<'_>, index: u8) {
                let stamp = target.store.revisions().stamp(ChangeDomain::StoreSynced);
                self.0.push((index, stamp));
            }
            fn on_batch_end(&mut self, _: &mut ReplicaReceiveTarget<'_>) {}
        }

        let mut store =
            EntityStore::<ClientOccupant>::new(LevelLives::default().open(LevelKey::OVERWORLD));
        let pos = Vec3::new(0.5, 64.0, 0.5);
        let base = EntityBase::new(
            EntityId::new(1).expect("nonzero"),
            vt::ZOMBIE,
            [0, 0, 0, 1],
            pos,
            DEFAULT_MAX_AIR,
        );
        let mut edit = store.edit();
        let key = edit
            .spawn(base, ColdBase::new(), Aabb::new(pos, pos), true)
            .expect("fresh store");
        edit.commit();
        let at = ClientOccupant(key);
        let before = store.revisions().stamp(ChangeDomain::StoreSynced);
        let entry = |index, serializer, value| WireSyncedEntry {
            index,
            serializer,
            value,
        };
        let mut seen = Seen::default();
        let mut target = ReplicaReceiveTarget::new(&mut store, key, vt::ZOMBIE);
        let packet = [
            entry(4, serializer::BOOLEAN, Value::Bool(true)),
            entry(0, serializer::BYTE, Value::Byte(2)),
            entry(
                10,
                serializer::PARTICLES,
                Value::Particles(Particles::new()),
            ),
        ];
        assert_eq!(apply_entity_data(&mut target, packet, &mut seen), Ok(()));
        let order: Vec<u8> = seen.0.iter().map(|&(index, _)| index).collect();
        assert_eq!(order, [4, 0, 10]);
        assert!(seen.0[0].1 > before);
        assert!(seen.0[1].1 > seen.0[0].1);
        assert!(seen.0[2].1 > seen.0[1].1);
        assert_eq!(
            store.revisions().stamp(ChangeDomain::StoreSynced),
            seen.0[2].1
        );
        for index in [4, 0, 10] {
            assert!(!SyncedHost::is_dirty(&store, at, index), "slot {index}");
        }
        assert_eq!(
            SyncedHost::read_plain(&store, at, 4),
            Some(Value::Bool(true))
        );

        let settled = store.revisions().stamp(ChangeDomain::StoreSynced);
        let mut target = ReplicaReceiveTarget::new(&mut store, key, vt::ZOMBIE);
        let refused = [entry(4, serializer::BOOLEAN, Value::Int(1))];
        assert_eq!(
            apply_entity_data(&mut target, refused, &mut Seen::default()),
            Err(ReceiveError::ValueMismatch(4))
        );
        assert_eq!(store.revisions().stamp(ChangeDomain::StoreSynced), settled);
    }

    #[test]
    fn player_records_never_repeat_across_clears_and_registries() {
        let mut serials = ReplicaSerials::default();
        let mut registry = registry();
        let first = registry.ensure_player_record(&mut serials, UUID);
        registry.clear_player_records();
        let second = registry.ensure_player_record(&mut serials, UUID);
        let mut fresh = self::registry();
        let third = fresh.ensure_player_record(&mut serials, UUID);
        assert!(first.get() < second.get());
        assert!(second.get() < third.get());
    }

    #[test]
    fn placement_is_bijective_through_rebind() {
        use super::{PlacementError, ReplicaColumn, ReplicaId};
        use mod_api::EntityId;
        use sunrise_core::geometry::{Aabb, Vec3};
        use sunrise_sim::store::{
            barrier::BarrierActive,
            base::{DEFAULT_MAX_AIR, EntityBase, RemovalReason},
            cold::ColdBase,
            entity_store::EntityStore,
            family::Family,
            key::EntityKey,
            level_lifetime::LevelLives,
            occupant::ClientOccupant,
        };

        fn assert_bijective(registry: &ReplicaRegistry) {
            assert_eq!(registry.by_wire.len(), registry.by_key.len());
            assert_eq!(registry.placed_len(), registry.columns.len());
            assert!(registry.columns.len() <= registry.by_wire.len());
            for (&wire, &(key, serial)) in &registry.by_wire {
                assert_eq!(registry.by_key.get(&key), Some(&wire));
                assert_eq!(registry.wire_of_key(key), Some(wire));
                assert_eq!(registry.key_by_wire(wire), Some(key));
                assert_eq!(registry.live_serial(key), Some(serial));
                assert_eq!(
                    registry.resolve_exact(ReplicaId { wire, serial }),
                    Some(key)
                );
                match registry.columns.get(key) {
                    Some(&(placed_serial, col)) => {
                        assert_eq!(placed_serial, serial);
                        assert_eq!(registry.column_of(key), Some(col));
                        assert!(!registry.is_constructing(key));
                    }
                    None => {
                        assert_eq!(registry.column_of(key), None);
                        assert!(registry.is_constructing(key));
                    }
                }
            }
            for (&key, &wire) in &registry.by_key {
                assert_eq!(registry.by_wire.get(&wire).map(|&(k, _)| k), Some(key));
            }
            for (key, &(placed_serial, col)) in registry.columns.iter() {
                let wire = *registry
                    .by_key
                    .get(&key)
                    .expect("every placed column key is live in by_key");
                assert_eq!(
                    registry.by_wire.get(&wire),
                    Some(&(key, placed_serial)),
                    "every placed column key and serial maps back through by_wire"
                );
                assert_eq!(registry.column_of(key), Some(col));
                assert!(!registry.is_constructing(key));
            }
            if let Some((local_wire, local_key, local_serial)) = registry.local {
                assert_eq!(
                    registry.by_wire.get(&local_wire),
                    Some(&(local_key, local_serial))
                );
                assert_eq!(registry.by_key.get(&local_key), Some(&local_wire));
                assert_eq!(
                    registry.columns.get(local_key),
                    Some(&(local_serial, ReplicaColumn::LocalPlayer))
                );
                assert_eq!(
                    registry.column_of(local_key),
                    Some(ReplicaColumn::LocalPlayer)
                );
                assert!(!registry.is_constructing(local_key));
            }
        }

        let mut store =
            EntityStore::<ClientOccupant>::new(LevelLives::default().open(LevelKey::OVERWORLD));
        let mut next_raw = 1u32;
        let mut spawn =
            |store: &mut EntityStore<ClientOccupant>, kind: EntityTypeKey| -> EntityKey {
                let raw = next_raw;
                next_raw += 1;
                let pos = Vec3::new(0.5, 64.0, 0.5);
                let base = EntityBase::new(
                    EntityId::new(raw).expect("nonzero"),
                    kind,
                    [0, 0, 0, raw as i32],
                    pos,
                    DEFAULT_MAX_AIR,
                );
                let mut edit = store.edit();
                let key = edit
                    .spawn(base, ColdBase::new(), Aabb::new(pos, pos), true)
                    .expect("fresh client store");
                edit.commit();
                key
            };
        let wire = |raw: u32| EntityId::new(raw).expect("nonzero wire id");

        let mut serials = ReplicaSerials::default();
        let mut registry = registry();
        assert_bijective(&registry);

        let unattached = spawn(&mut store, vt::ZOMBIE);
        assert_eq!(registry.column_of(unattached), None);
        assert!(!registry.is_constructing(unattached));
        let absent_err = registry
            .finish_placement(unattached, ReplicaColumn::Body(Family::Mob))
            .unwrap_err();
        assert_eq!(absent_err, PlacementError::Absent(unattached));
        assert!(absent_err.to_string().contains("not bound"));
        assert_bijective(&registry);

        let mob_key = spawn(&mut store, vt::ZOMBIE);
        let (mob_replica, retired) = registry.attach(&mut serials, wire(10), mob_key);
        assert_eq!(retired, None);
        assert_eq!(registry.column_of(mob_key), None);
        assert!(registry.is_constructing(mob_key));
        assert_eq!(registry.placed_len(), 0);
        assert_bijective(&registry);
        assert_eq!(
            registry.finish_placement(mob_key, ReplicaColumn::Body(Family::Mob)),
            Ok(())
        );
        assert_eq!(
            registry.column_of(mob_key),
            Some(ReplicaColumn::Body(Family::Mob))
        );
        assert!(!registry.is_constructing(mob_key));
        assert_eq!(registry.placed_len(), 1);
        let dup_err = registry
            .finish_placement(mob_key, ReplicaColumn::Display)
            .unwrap_err();
        assert_eq!(
            dup_err,
            PlacementError::AlreadyPlaced {
                key: mob_key,
                existing: ReplicaColumn::Body(Family::Mob),
            }
        );
        assert!(dup_err.to_string().contains("already placed"));
        assert_eq!(
            registry.finish_placement_for(mob_replica, mob_key, ReplicaColumn::Display),
            Err(PlacementError::AlreadyPlaced {
                key: mob_key,
                existing: ReplicaColumn::Body(Family::Mob),
            })
        );
        assert_eq!(
            registry.column_of(mob_key),
            Some(ReplicaColumn::Body(Family::Mob))
        );
        assert_bijective(&registry);

        let rebound_mob = spawn(&mut store, vt::ZOMBIE);
        assert!(registry.rebind_body(mob_replica, rebound_mob));
        assert_eq!(registry.column_of(mob_key), None);
        assert!(!registry.is_constructing(mob_key));
        assert_eq!(
            registry.column_of(rebound_mob),
            Some(ReplicaColumn::Body(Family::Mob))
        );
        assert_eq!(
            registry.finish_placement(mob_key, ReplicaColumn::BaseOnly),
            Err(PlacementError::Absent(mob_key))
        );
        assert_eq!(
            registry.finish_placement_for(mob_replica, mob_key, ReplicaColumn::BaseOnly),
            Err(PlacementError::Absent(mob_key))
        );
        assert_eq!(
            registry.finish_placement(rebound_mob, ReplicaColumn::BaseOnly),
            Err(PlacementError::AlreadyPlaced {
                key: rebound_mob,
                existing: ReplicaColumn::Body(Family::Mob),
            })
        );
        assert_eq!(
            registry.finish_placement_for(mob_replica, rebound_mob, ReplicaColumn::BaseOnly),
            Err(PlacementError::AlreadyPlaced {
                key: rebound_mob,
                existing: ReplicaColumn::Body(Family::Mob),
            })
        );
        assert!(registry.rebind_body(mob_replica, rebound_mob));
        assert_bijective(&registry);

        let constructing_a = spawn(&mut store, vt::PIG);
        let (other_replica, _) = registry.attach(&mut serials, wire(11), constructing_a);
        assert_eq!(registry.column_of(constructing_a), None);
        assert!(registry.is_constructing(constructing_a));
        assert!(!registry.rebind_body(other_replica, rebound_mob));
        assert_eq!(registry.key_by_wire(wire(10)), Some(rebound_mob));
        assert_eq!(registry.key_by_wire(wire(11)), Some(constructing_a));
        assert_bijective(&registry);

        let constructing_b = spawn(&mut store, vt::PIG);
        assert!(registry.rebind_body(other_replica, constructing_b));
        assert_eq!(registry.column_of(constructing_a), None);
        assert!(!registry.is_constructing(constructing_a));
        assert_eq!(registry.column_of(constructing_b), None);
        assert!(registry.is_constructing(constructing_b));
        assert_eq!(
            registry.finish_placement(constructing_a, ReplicaColumn::Interaction),
            Err(PlacementError::Absent(constructing_a))
        );
        assert_eq!(
            registry.finish_placement_for(
                other_replica,
                constructing_a,
                ReplicaColumn::Interaction,
            ),
            Err(PlacementError::Absent(constructing_a))
        );
        assert_eq!(
            registry.finish_placement(constructing_b, ReplicaColumn::Interaction),
            Ok(())
        );
        assert_eq!(
            registry.column_of(constructing_b),
            Some(ReplicaColumn::Interaction)
        );
        assert_bijective(&registry);

        {
            let mut edit = store.edit();
            assert!(edit.remove(rebound_mob, RemovalReason::Discarded).is_some());
            edit.commit();
        }
        assert!(store.compact().is_ok());
        let recycled_key = spawn(&mut store, vt::ZOMBIE);
        assert_eq!(recycled_key.slot(), rebound_mob.slot());
        assert!(recycled_key.r#gen() > rebound_mob.r#gen());

        let (reused_replica, retired_reuse) = registry.attach(&mut serials, wire(10), recycled_key);
        assert_eq!(retired_reuse, Some(mob_replica));
        assert_ne!(reused_replica.serial, mob_replica.serial);
        assert_eq!(registry.column_of(rebound_mob), None);
        assert_eq!(registry.column_of(recycled_key), None);
        assert!(registry.is_constructing(recycled_key));
        assert_eq!(
            registry.finish_placement(rebound_mob, ReplicaColumn::General),
            Err(PlacementError::Absent(rebound_mob))
        );
        assert_eq!(
            registry.finish_placement_for(mob_replica, recycled_key, ReplicaColumn::General),
            Err(PlacementError::Stale {
                replica: mob_replica,
                key: recycled_key,
            })
        );
        assert_eq!(registry.column_of(recycled_key), None);
        assert!(!registry.rebind_body(mob_replica, unattached));
        assert_bijective(&registry);
        assert_eq!(
            registry.finish_placement_for(reused_replica, recycled_key, ReplicaColumn::BaseOnly),
            Ok(())
        );
        assert_eq!(
            registry.column_of(recycled_key),
            Some(ReplicaColumn::BaseOnly)
        );
        assert_bijective(&registry);

        let (moved_replica, retired_move) = registry.attach(&mut serials, wire(12), constructing_b);
        assert_eq!(retired_move, None);
        assert_eq!(registry.key_by_wire(wire(11)), None);
        assert_eq!(registry.key_by_wire(wire(12)), Some(constructing_b));
        assert_eq!(registry.column_of(constructing_b), None);
        assert!(registry.is_constructing(constructing_b));
        assert_eq!(
            registry.finish_placement_for(other_replica, constructing_b, ReplicaColumn::Display),
            Err(PlacementError::Stale {
                replica: other_replica,
                key: constructing_b,
            })
        );
        assert_eq!(registry.column_of(constructing_b), None);
        assert_eq!(
            registry.finish_placement_for(moved_replica, constructing_b, ReplicaColumn::Display),
            Ok(())
        );
        assert_eq!(
            registry.column_of(constructing_b),
            Some(ReplicaColumn::Display)
        );
        assert_bijective(&registry);

        let local_a = spawn(&mut store, vt::ZOMBIE);
        let (local_id_a, retired_a) = registry.login_endpoint(&mut serials, wire(20), local_a);
        assert_eq!(retired_a, None);
        assert_eq!(
            registry.column_of(local_a),
            Some(ReplicaColumn::LocalPlayer)
        );
        assert_eq!(
            registry.finish_placement(local_a, ReplicaColumn::General),
            Err(PlacementError::AlreadyPlaced {
                key: local_a,
                existing: ReplicaColumn::LocalPlayer,
            })
        );
        assert_bijective(&registry);

        let local_rebound = spawn(&mut store, vt::ZOMBIE);
        assert!(registry.rebind_body(local_id_a, local_rebound));
        assert_eq!(registry.column_of(local_a), None);
        assert_eq!(
            registry.column_of(local_rebound),
            Some(ReplicaColumn::LocalPlayer)
        );
        assert!(registry.is_local_key(local_rebound));
        assert_bijective(&registry);

        let local_b = spawn(&mut store, vt::ZOMBIE);
        let (local_id_b, retired_b) = registry.respawn_local(&mut serials, wire(21), local_b);
        assert_eq!(retired_b, Some(local_id_a));
        assert_eq!(registry.column_of(local_rebound), None);
        assert_eq!(
            registry.column_of(local_b),
            Some(ReplicaColumn::LocalPlayer)
        );
        assert_bijective(&registry);

        let local_c = spawn(&mut store, vt::ZOMBIE);
        let (local_id_c, retired_c) = registry.respawn_local(&mut serials, wire(21), local_c);
        assert_eq!(retired_c, Some(local_id_b));
        assert_eq!(registry.column_of(local_b), None);
        assert_eq!(
            registry.column_of(local_c),
            Some(ReplicaColumn::LocalPlayer)
        );
        assert_bijective(&registry);

        assert_eq!(registry.detach(wire(21)), Some(local_id_c));
        assert_eq!(registry.column_of(local_c), None);
        assert!(!registry.is_constructing(local_c));
        assert_eq!(
            registry.finish_placement(local_c, ReplicaColumn::LocalPlayer),
            Err(PlacementError::Absent(local_c))
        );
        assert_eq!(
            registry.finish_placement_for(local_id_c, local_c, ReplicaColumn::LocalPlayer),
            Err(PlacementError::Absent(local_c))
        );
        assert_eq!(registry.local(), None);
        assert_bijective(&registry);

        let walk = store.barrier().hold_walk();
        assert_eq!(
            registry.compact(store.barrier()),
            Err(BarrierActive {
                walks: 1,
                journals: 0,
            })
        );
        drop(walk);
        let freed = registry
            .compact(store.barrier())
            .expect("barrier is released");
        assert!(freed > 0);
        assert_bijective(&registry);

        let local_overwritten = spawn(&mut store, vt::ZOMBIE);
        let (local_id_overwritten, _) =
            registry.login_endpoint(&mut serials, wire(22), local_overwritten);
        assert_eq!(
            registry.column_of(local_overwritten),
            Some(ReplicaColumn::LocalPlayer)
        );
        let replacement = spawn(&mut store, vt::SNOWBALL);
        let (_, retired_local) = registry.attach(&mut serials, wire(22), replacement);
        assert_eq!(retired_local, Some(local_id_overwritten));
        assert_eq!(registry.local(), None);
        assert!(registry.pending_local_attributes().is_none());
        assert_eq!(registry.column_of(local_overwritten), None);
        assert_eq!(registry.column_of(replacement), None);
        assert_eq!(
            registry.finish_placement(replacement, ReplicaColumn::General),
            Ok(())
        );
        assert_eq!(
            registry.column_of(replacement),
            Some(ReplicaColumn::General)
        );
        assert_bijective(&registry);

        let local_d = spawn(&mut store, vt::ZOMBIE);
        let _ = registry.login_endpoint(&mut serials, wire(31), local_d);
        assert_bijective(&registry);

        let reattach_key = spawn(&mut store, vt::PIG);
        let reattach_wire = wire(40);
        let (first, retired_first) = registry.attach(&mut serials, reattach_wire, reattach_key);
        assert_eq!(retired_first, None);
        assert!(registry.is_constructing(reattach_key));
        assert_bijective(&registry);

        let (second, retired_second) = registry.attach(&mut serials, reattach_wire, reattach_key);
        assert_eq!(retired_second, Some(first));
        assert_ne!(second.serial, first.serial);
        assert!(registry.is_constructing(reattach_key));
        let stale_err = registry
            .finish_placement_for(first, reattach_key, ReplicaColumn::Body(Family::Mob))
            .unwrap_err();
        assert_eq!(
            stale_err,
            PlacementError::Stale {
                replica: first,
                key: reattach_key,
            }
        );
        assert!(stale_err.to_string().contains("stale"));
        assert_eq!(registry.column_of(reattach_key), None);
        assert!(registry.is_constructing(reattach_key));
        assert_bijective(&registry);

        assert_eq!(
            registry.finish_placement_for(second, reattach_key, ReplicaColumn::BaseOnly),
            Ok(())
        );
        assert_eq!(
            registry.column_of(reattach_key),
            Some(ReplicaColumn::BaseOnly)
        );
        assert!(!registry.is_constructing(reattach_key));
        assert_eq!(
            registry.finish_placement_for(second, reattach_key, ReplicaColumn::Display),
            Err(PlacementError::AlreadyPlaced {
                key: reattach_key,
                existing: ReplicaColumn::BaseOnly,
            })
        );
        assert_bijective(&registry);

        assert_eq!(registry.detach(reattach_wire), Some(second));
        assert_eq!(registry.column_of(reattach_key), None);
        assert!(!registry.is_constructing(reattach_key));
        assert_eq!(
            registry.finish_placement_for(second, reattach_key, ReplicaColumn::General),
            Err(PlacementError::Absent(reattach_key))
        );
        let (third, retired_third) = registry.attach(&mut serials, reattach_wire, reattach_key);
        assert_eq!(retired_third, None);
        assert!(registry.is_constructing(reattach_key));
        assert_eq!(
            registry.finish_placement_for(second, reattach_key, ReplicaColumn::General),
            Err(PlacementError::Stale {
                replica: second,
                key: reattach_key,
            })
        );
        assert_eq!(registry.column_of(reattach_key), None);
        assert_eq!(
            registry.finish_placement_for(third, reattach_key, ReplicaColumn::General),
            Ok(())
        );
        assert_eq!(
            registry.column_of(reattach_key),
            Some(ReplicaColumn::General)
        );
        assert_bijective(&registry);

        let rebind_old = spawn(&mut store, vt::ZOMBIE);
        let rebind_new = spawn(&mut store, vt::ZOMBIE);
        let (rebind_replica, _) = registry.attach(&mut serials, wire(41), rebind_old);
        assert!(registry.is_constructing(rebind_old));
        assert!(registry.rebind_body(rebind_replica, rebind_new));
        assert!(!registry.is_constructing(rebind_old));
        assert!(registry.is_constructing(rebind_new));
        assert_eq!(
            registry.finish_placement_for(
                rebind_replica,
                rebind_old,
                ReplicaColumn::Body(Family::Mob),
            ),
            Err(PlacementError::Absent(rebind_old))
        );
        let (rebound_slot_holder, _) = registry.attach(&mut serials, wire(42), rebind_old);
        assert!(registry.is_constructing(rebind_old));
        assert_eq!(
            registry.finish_placement_for(
                rebind_replica,
                rebind_old,
                ReplicaColumn::Body(Family::Mob),
            ),
            Err(PlacementError::Stale {
                replica: rebind_replica,
                key: rebind_old,
            })
        );
        assert_eq!(registry.column_of(rebind_old), None);
        assert_eq!(
            registry.finish_placement_for(
                rebind_replica,
                rebind_new,
                ReplicaColumn::Body(Family::Mob),
            ),
            Ok(())
        );
        assert_eq!(
            registry.finish_placement_for(rebound_slot_holder, rebind_old, ReplicaColumn::BaseOnly),
            Ok(())
        );
        assert_bijective(&registry);

        registry.retire_all();
        assert!(registry.is_empty());
        assert_eq!(registry.placed_len(), 0);
        assert_eq!(registry.local(), None);
        assert_eq!(registry.column_of(recycled_key), None);
        assert_eq!(registry.column_of(constructing_b), None);
        assert_eq!(registry.column_of(replacement), None);
        assert_eq!(registry.column_of(local_d), None);
        assert_eq!(registry.column_of(reattach_key), None);
        assert_eq!(registry.column_of(rebind_old), None);
        assert_eq!(registry.column_of(rebind_new), None);
        assert!(!registry.is_constructing(reattach_key));
        assert!(!registry.is_constructing(rebind_old));
        assert!(!registry.is_constructing(rebind_new));
        assert_bijective(&registry);
    }
}
