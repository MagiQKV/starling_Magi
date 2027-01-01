//! Entity tracking (ChunkMap.TrackedEntity / ServerEntity) for a level's clients.
pub mod source;
pub use source::{
    DirtyBatch, FrameMapPacket, RowDirt, RowKey, RowSyncHint, TrackFacts, TrackIdentity,
    TrackPhase, TrackProbe, TrackSource, entity_section_accessible,
};
#[cfg(any(test, feature = "test-support"))]
pub use source::{FixtureRow, TrackFixture};

use super::track::{
    self, Audience, ConnIncarnation, Delivery, GeneralSpawn, LevelAtRest, PairingInputs,
    PairingSnapshot, SentState, TrackClock, TrackOrder, TrackOutput, TrackedRow, TrackingView,
    ViewerCaps, encode_output_for_caps,
};
use crate::lan::player_record::PlayerBody;
use crate::store::{
    base::EntityBase,
    entity_store::{EntityStore, StoreTrackIo, SyncBits},
    key::EntityKey,
    occupant::ServerOccupant,
    riding::RidingGraph,
    section_index::section_for_position,
};
use mod_api::{__private::entity_types, EntityId, EntityTypeKey};
use smallvec::SmallVec;
use std::sync::Arc;
use sunrise_mod_runtime::attachments::{AttachmentSyncInput, Holder as AttachmentHolder};
use sunrise_protocol::{
    buf::pack_degrees,
    general_entity,
    packets::configuration::CustomPayload,
    packets::play::{
        self, AddEntity, EntityPositionSync, MoveEntity, MoveEntityPos, MoveEntityPosRot,
        MoveEntityRot, PositionPath, RotateHead, SetEntityData, SetEntityLink, SetEntityMotion,
        SetEquipment, SetPassengers, UpdateAttributes, VecDelta,
    },
};

/// `AbstractArrow`: every update sends its position and rotation.
fn is_arrow(kind: EntityTypeKey) -> bool {
    kind == entity_types::ARROW
        || kind == entity_types::SPECTRAL_ARROW
        || kind == entity_types::TRIDENT
        || crate::projectiles::arrow_type_by_key(kind).is_some()
}

/// Who rides what this tick (`Entity.getPassengers`, `isPassenger`).
#[derive(Default)]
pub struct Riding {
    /// Each vehicle's passengers, in order.
    pub passengers: crate::fast_hash::FxHashMap<i32, Vec<i32>>, // LOOKUP
    /// Each passenger's vehicle.
    pub vehicle: crate::fast_hash::FxHashMap<i32, i32>, // LOOKUP
    /// The passengers each vehicle player's own client was last told it
    /// carries (a mob a mod seated on it): no tracker tells a client of its
    /// own entity. Kept across `clear`; empty in every vanilla game.
    pub told_self: crate::fast_hash::FxHashMap<i32, Vec<i32>>, // LOOKUP
}

impl Riding {
    pub fn clear(&mut self) {
        self.passengers.clear();
        self.vehicle.clear();
    }
    /// `passenger` rides `vehicle`, after the ones already riding it.
    pub fn add(&mut self, vehicle: i32, passenger: i32) {
        self.passengers.entry(vehicle).or_default().push(passenger);
        self.vehicle.insert(passenger, vehicle);
    }
    pub fn passengers(&self, id: i32) -> &[i32] {
        self.passengers.get(&id).map_or(&[], Vec::as_slice)
    }
}

/// The tracker's reads of who rides what, by wire id (`Entity.getPassengers`, `getVehicle`).
pub trait RidingLookup {
    /// Replaces `out` with `vehicle`'s passengers in seat order.
    fn passengers(&self, vehicle: i32, out: &mut SmallVec<[i32; 4]>);
    fn vehicle_of(&self, passenger: i32) -> Option<i32>;
    fn is_passenger(&self, id: i32) -> bool {
        self.vehicle_of(id).is_some()
    }
    /// Conservative prefilter: whether `vehicle` may carry any wired passenger (`false` proves none; `true` still resolves `passengers`); `known` is the store entity the caller validated as its occupant this pass.
    fn carries(&self, vehicle: i32, _known: Option<EntityKey>) -> bool {
        let mut s = SmallVec::new();
        self.passengers(vehicle, &mut s);
        !s.is_empty()
    }
    /// [`Self::is_passenger`] with the same `known` hint; unhinted (`None`) stays equivalent to `is_passenger(passenger)` and `vehicle_of(passenger).is_some()`.
    fn rides(&self, passenger: i32, _known: Option<EntityKey>) -> bool {
        self.is_passenger(passenger)
    }
}

impl RidingLookup for Riding {
    fn passengers(&self, vehicle: i32, out: &mut SmallVec<[i32; 4]>) {
        out.clear();
        out.extend_from_slice(Riding::passengers(self, vehicle));
    }
    fn vehicle_of(&self, passenger: i32) -> Option<i32> {
        self.vehicle.get(&passenger).copied()
    }
    fn carries(&self, vehicle: i32, _known: Option<EntityKey>) -> bool {
        self.passengers.get(&vehicle).is_some_and(|p| !p.is_empty())
    }
}

/// What [`RidingWire`] reads of a level's store: its riding graph, occupants by wire id and entity bases.
pub trait RidingStore {
    fn riding_graph(&self) -> &RidingGraph<ServerOccupant>;
    fn occupant(&self, id: EntityId) -> Option<ServerOccupant>;
    fn entity_base(&self, key: EntityKey) -> Option<&EntityBase>;
}

impl RidingStore for EntityStore<ServerOccupant> {
    fn riding_graph(&self) -> &RidingGraph<ServerOccupant> {
        self.riding()
    }
    fn occupant(&self, id: EntityId) -> Option<ServerOccupant> {
        self.by_id(id)
    }
    fn entity_base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.base(key)
    }
}

impl RidingStore for StoreTrackIo<'_> {
    fn riding_graph(&self) -> &RidingGraph<ServerOccupant> {
        self.riding()
    }
    fn occupant(&self, id: EntityId) -> Option<ServerOccupant> {
        self.by_id(id)
    }
    fn entity_base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.base(key)
    }
}

/// A level's `RidingGraph` read by wire id in seat order (`Entity.java` `passengers`), with the players' wire ids beside it.
pub struct RidingWire<'a, S: RidingStore + ?Sized = EntityStore<ServerOccupant>> {
    store: &'a S,
    players: &'a [(PlayerBody, i32)],
}

impl<'a, S: RidingStore + ?Sized> RidingWire<'a, S> {
    /// `players` holds every player body that may ride or carry here with its entity id (`Hub::fill_rider_wires`).
    pub fn new(store: &'a S, players: &'a [(PlayerBody, i32)]) -> Self {
        Self { store, players }
    }

    fn occupant_of(&self, id: i32) -> Option<ServerOccupant> {
        if let Some(&(body, _)) = self.players.iter().find(|&&(_, wire)| wire == id) {
            return Some(ServerOccupant::Player(body));
        }
        match self
            .store
            .occupant(EntityId::new(u32::try_from(id).ok()?)?)?
        {
            ServerOccupant::Entity(key) => Some(ServerOccupant::Entity(key)),
            ServerOccupant::Player(_) => None,
        }
    }

    fn wire_of(&self, occupant: ServerOccupant) -> Option<i32> {
        match occupant {
            ServerOccupant::Entity(key) => {
                self.store.entity_base(key).map(|base| base.id.get() as i32)
            }
            ServerOccupant::Player(body) => self
                .players
                .iter()
                .find(|&&(b, _)| b == body)
                .map(|&(_, wire)| wire),
        }
    }

    fn push_passengers_of(&self, vehicle: ServerOccupant, out: &mut SmallVec<[i32; 4]>) {
        // ORDER-FREE: passengers_of returns a Vec slice in Entity.passengers order.
        for &rider in self.store.riding_graph().passengers_of(vehicle) {
            if let Some(wire) = self.wire_of(rider) {
                out.push(wire);
            }
        }
    }

    pub fn passengers_of_wire(&self, vehicle: i32) -> SmallVec<[i32; 4]> {
        let mut out = SmallVec::new();
        RidingLookup::passengers(self, vehicle, &mut out);
        out
    }
}

impl RidingWire<'_, EntityStore<ServerOccupant>> {
    /// Fills `out` (keeping `told_self`) with every vehicle's seats, for callers that keep a `Riding`.
    pub fn populate_riding(&self, out: &mut Riding) {
        out.clear();
        let mut seats = SmallVec::new();
        let vehicles = self
            .store
            .iter_live_bases()
            .map(|(key, _)| ServerOccupant::Entity(key))
            .chain(
                self.players
                    .iter()
                    .map(|&(body, _)| ServerOccupant::Player(body)),
            );
        for vehicle in vehicles {
            if !self.store.riding().has_passengers(vehicle) {
                continue;
            }
            let Some(vehicle_wire) = self.wire_of(vehicle) else {
                continue;
            };
            seats.clear();
            self.push_passengers_of(vehicle, &mut seats);
            for &passenger in &seats {
                out.add(vehicle_wire, passenger);
            }
        }
    }
}

impl<S: RidingStore + ?Sized> RidingLookup for RidingWire<'_, S> {
    fn passengers(&self, vehicle: i32, out: &mut SmallVec<[i32; 4]>) {
        out.clear();
        if let Some(vehicle) = self.occupant_of(vehicle) {
            self.push_passengers_of(vehicle, out);
        }
    }
    fn vehicle_of(&self, passenger: i32) -> Option<i32> {
        let passenger = self.occupant_of(passenger)?;
        self.wire_of(self.store.riding_graph().vehicle_of(passenger)?)
    }
    fn carries(&self, vehicle: i32, known: Option<EntityKey>) -> bool {
        let graph = self.store.riding_graph();
        match known {
            Some(key) => graph.has_passengers(ServerOccupant::Entity(key)),
            None => self
                .occupant_of(vehicle)
                .is_some_and(|o| graph.has_passengers(o)),
        }
    }
    fn rides(&self, passenger: i32, known: Option<EntityKey>) -> bool {
        match known {
            Some(key) => {
                self.store
                    .riding_graph()
                    .is_passenger(ServerOccupant::Entity(key))
                    && self.vehicle_of(passenger).is_some()
            }
            None => self.is_passenger(passenger),
        }
    }
}

/// How pairing introduces an entity to a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `AddEntity` with the registry id of its type.
    Type(i32),
    /// A native mod's general row (#792), whose type no client registry holds: a
    /// `sunrise:general_entity` spawn, to the clients that read it.
    General,
}

impl Viewer<'_> {
    /// Whether this client may be paired with an entity introduced as `kind`.
    fn pairs_with(&self, kind: Kind) -> bool {
        kind != Kind::General || self.general_entity
    }

    /// A view from another level: it tracks at most `MAX_ENTITIES` here, and only the visibility pass starts it.
    fn capped(&self) -> bool {
        self.sources.is_some()
    }
}

/// How a row introduces itself, fixed at admission: a registry type id or a general spawn whose encoding was checked.
#[derive(Clone, Debug, PartialEq)]
enum RowSpawn {
    Type(i32),
    General(GeneralSpawn),
}

impl RowSpawn {
    fn kind(&self) -> Kind {
        match self {
            Self::Type(id) => Kind::Type(*id),
            Self::General(_) => Kind::General,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ServerEntity {
    tracked: Arc<Tracked>,
    spawn: RowSpawn,
    range: i32,
    arrow: bool,
    tracked_steps: Vec<([f64; 3], i32)>,
    ticks_since_step: i32,
    was_riding: bool,
    teleport_delay: u32,
    leash: Option<i32>,
    spectator: bool,
    watching: bool,
    hidden: Option<u8>,
    probe_section: u64,
    seen: u64,
    index: usize,
    admitted_key: Option<EntityKey>,
}

/// `Entity.chunkPosition` of a physical position.
fn chunk_of(position: [f64; 3]) -> (i32, i32) {
    (
        (position[0].floor() as i32) >> 4,
        (position[2].floor() as i32) >> 4,
    )
}

fn section_pack(position: [f64; 3]) -> u64 {
    section_for_position(sunrise_core::geometry::Vec3::new(
        position[0],
        position[1],
        position[2],
    ))
}

/// VecDeltaCodec.encode.
fn encode(v: f64) -> i64 {
    sunrise_core::jmath::round(v * 4096.0)
}

/// `VecDeltaCodec.tryEncode`: linear when `steps` is empty, else step by step
/// from the previous raw coordinate; None when a delta is too big for a short.
fn try_encode_steps(
    base: [f64; 3],
    steps: &[([f64; 3], i32)],
    linear: [f64; 3],
) -> Option<VecDelta> {
    let delta = |from: [f64; 3], to: [f64; 3]| {
        let d = [0, 1, 2].map(|k| encode(to[k]) - encode(from[k]));
        d.iter()
            .all(|v| i16::try_from(*v).is_ok())
            .then(|| d.map(|v| v as i16))
    };
    if steps.is_empty() {
        delta(base, linear).map(VecDelta::Linear)
    } else {
        let mut from = base;
        let mut out = Vec::with_capacity(steps.len());
        for &(p, ticks) in steps {
            out.push((delta(from, p)?, ticks));
            from = p;
        }
        Some(VecDelta::Stepped(out))
    }
}

/// `VecDelta.hasDeltaX` and `hasDeltaZ` (any step's, for a stepped delta), as
/// the nonzero x and z `full_precision_required` reads.
fn delta_axes(delta: &VecDelta) -> [i64; 3] {
    match delta {
        VecDelta::Linear(d) => d.map(i64::from),
        VecDelta::Stepped(steps) => [
            i64::from(steps.iter().any(|(d, _)| d[0] != 0)),
            0,
            i64::from(steps.iter().any(|(d, _)| d[2] != 0)),
        ],
    }
}

/// `ClientboundEntityPositionSyncPacket.of`: the position, or the stepped path when `steps` is not empty.
fn position_sync(f: &TrackFacts, steps: &[([f64; 3], i32)]) -> EntityPositionSync {
    EntityPositionSync {
        id: f.id,
        path: if steps.is_empty() {
            PositionPath::Linear(f.position)
        } else {
            PositionPath::Stepped(steps.to_vec())
        },
        yaw: f.yaw,
        pitch: f.pitch,
        on_ground: f.on_ground,
    }
}

/// `ServerEntity.isFullPrecisionEncodingRequired`: an item whose last move was
/// stopped by a block rests where the collision solver left it, which is not on
/// the 1/4096 grid a delta decodes to; vanilla sends its exact position instead.
/// The axis pairs are vanilla's own: a vertical stop looks at x and z, a
/// horizontal one at z and x.
fn full_precision_required(f: &TrackFacts, delta: [i64; 3]) -> bool {
    if f.kind != entity_types::ITEM {
        return false;
    }
    let loss = |v: f64| encode(v) as f64 / 4096.0 - v;
    let vertical =
        delta[0] != 0 && loss(f.position[0]) != 0.0 || delta[2] != 0 && loss(f.position[2]) != 0.0;
    let horizontal =
        delta[0] != 0 && loss(f.position[2]) != 0.0 || delta[2] != 0 && loss(f.position[0]) != 0.0;
    f.vertical_collision && vertical || f.horizontal_collision && horizontal
}

impl ServerEntity {
    pub(crate) fn admitted_key(&self) -> Option<EntityKey> {
        self.admitted_key
    }

    #[cfg(test)]
    pub(crate) fn fixture(uuid: u128) -> Self {
        Self {
            tracked: Arc::new(Tracked {
                uuid,
                kind: "".into(),
                holder: AttachmentHolder::Entity(0),
            }),
            spawn: RowSpawn::Type(0),
            range: 0,
            arrow: false,
            tracked_steps: Vec::new(),
            ticks_since_step: -1,
            was_riding: false,
            teleport_delay: 0,
            leash: None,
            spectator: false,
            watching: false,
            hidden: None,
            probe_section: 0,
            seen: 0,
            index: 0,
            admitted_key: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn leash_for_test(&self) -> Option<i32> {
        self.leash
    }

    #[cfg(test)]
    pub(crate) fn set_leash_for_test(&mut self, leash: Option<i32>) {
        self.leash = leash;
    }

    fn add_step(&mut self, position: [f64; 3]) {
        if self.ticks_since_step > 0 {
            self.tracked_steps.push((position, self.ticks_since_step));
            self.ticks_since_step = 0;
        }
    }
}

/// `ServerEntity`'s constructor at logical tracking start (SE:80-96); None for a zero range.
pub(crate) fn build_row(
    key: RowKey,
    delivery: Delivery,
    source: &mut impl TrackSource,
    mut kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
) -> Option<TrackedRow<PlayerBody>> {
    let identity = source.identity(key);
    let facts = source.facts(key);
    let (range, clock) = if let Some(general) = identity.general {
        let clock = TrackClock {
            tick_count: 0,
            update_interval: general.interval,
            tracking_range: u8::try_from(general.range).unwrap_or(u8::MAX),
            track_deltas: true,
        };
        (general.range, clock)
    } else {
        let clock = track::clock_for_kind(facts.kind);
        (i32::from(clock.tracking_range), clock)
    };
    if range == 0 {
        return None;
    }
    let spawn = match identity.general {
        Some(_) => {
            let Some(type_key) = identity.custom_kind else {
                log::warn!("Sunrise: general entity {} has no type id", facts.id);
                return None;
            };
            let general = GeneralSpawn {
                type_key: type_key.to_owned(),
                rotation: [facts.yaw, facts.pitch],
            };
            let spawn = general_spawn_message(
                facts.id,
                identity.uuid,
                &general,
                facts.position,
                facts.velocity,
            );
            if let Err(error) = general_entity::encode(&spawn) {
                log::warn!("Sunrise: general entity {} not tracked: {error}", facts.id);
                return None;
            }
            RowSpawn::General(general)
        }
        None => RowSpawn::Type(kind(facts.kind, identity.custom_kind)?),
    };
    let registry_name = match identity.custom_kind {
        Some(custom) => std::borrow::Cow::Owned(custom.to_owned()),
        None => std::borrow::Cow::Borrowed(
            crate::store::classes_generated::kind_spec(facts.kind).map_or("", |spec| spec.id),
        ),
    };
    let holder = if facts.kind == entity_types::PLAYER {
        AttachmentHolder::Player(identity.uuid)
    } else {
        AttachmentHolder::Entity(facts.id as u32)
    };
    let tracked = Arc::new(Tracked {
        uuid: identity.uuid,
        kind: registry_name,
        holder,
    });
    let last_sent = SentState {
        position: facts.position,
        velocity: facts.velocity,
        yaw: pack_degrees(facts.yaw),
        pitch: pack_degrees(facts.pitch),
        head_yaw: pack_degrees(facts.head_yaw),
        on_ground: facts.on_ground,
        passengers: SmallVec::new(),
    };
    let section = section_pack(facts.entity_position);
    let mut non_default = Vec::new();
    source.non_default(key, &mut non_default);
    let aux = ServerEntity {
        tracked,
        spawn,
        range,
        arrow: is_arrow(facts.kind),
        tracked_steps: Vec::new(),
        ticks_since_step: if facts.stepped { -1 } else { 0 },
        was_riding: false,
        teleport_delay: 0,
        leash: facts.leash,
        spectator: facts.spectator,
        watching: facts.watching,
        hidden: facts.hidden,
        probe_section: section,
        seen: 0,
        index: 0,
        admitted_key: source.admitted_key(key),
    };
    Some(TrackedRow::new(
        key,
        last_sent,
        clock,
        delivery,
        PairingSnapshot::new(non_default),
        section,
        aux,
    ))
}

fn general_spawn_message(
    id: i32,
    uuid: u128,
    general: &GeneralSpawn,
    position: [f64; 3],
    velocity: [f64; 3],
) -> general_entity::Message {
    general_entity::Message::Spawn {
        id,
        uuid,
        type_key: general.type_key.clone(),
        position,
        rotation: general.rotation,
        velocity,
    }
}

/// `sendPairingData`'s inputs (see `lan/attributes.rs`): last-sent pose and saved snapshot, live add-data, attributes, equipment, seats and leash.
fn build_pairing_inputs(
    row: &TrackedRow<PlayerBody>,
    id: i32,
    source: &impl TrackSource,
) -> Arc<PairingInputs> {
    let (add_kind, general) = match &row.aux.spawn {
        RowSpawn::Type(registry_id) => (*registry_id, None),
        RowSpawn::General(general) => (-1, Some(general.clone())),
    };
    let mut inputs = PairingInputs {
        add: AddEntity {
            id,
            uuid: row.aux.tracked.uuid,
            kind: add_kind,
            position: row.last_sent.position,
            velocity: row.last_sent.velocity,
            pitch: row.last_sent.pitch,
            yaw: row.last_sent.yaw,
            head_yaw: row.last_sent.head_yaw,
            data: 0,
        },
        data: row.pairing.clone(),
        attributes: Vec::new(),
        equipment: SmallVec::new(),
        passengers: SmallVec::new(),
        vehicle: None,
        leash_holder: None,
        tracked: Arc::clone(&row.aux.tracked),
        general,
    };
    source.pairing_live(row.key, &mut inputs);
    Arc::new(inputs)
}

fn encode_general_pair_packets(
    id: u32,
    inputs: &PairingInputs,
    general: &GeneralSpawn,
    caps: ViewerCaps,
) -> SmallVec<[Vec<u8>; 8]> {
    let mut packets = SmallVec::new();
    let spawn = general_spawn_message(
        id as i32,
        inputs.add.uuid,
        general,
        inputs.add.position,
        inputs.add.velocity,
    );
    let Ok(data) = general_entity::encode(&spawn) else {
        return packets;
    };
    packets.push(
        play::Clientbound::CustomPayload(CustomPayload {
            channel: general_entity::CHANNEL.into(),
            data,
        })
        .encode(),
    );
    let values = inputs.data.project(caps);
    if !values.is_empty() {
        packets.push(
            play::Clientbound::SetEntityData(SetEntityData {
                id: id as i32,
                values,
            })
            .encode(),
        );
    }
    if !inputs.attributes.is_empty() {
        packets.push(
            play::Clientbound::UpdateAttributes(UpdateAttributes {
                id: id as i32,
                values: inputs.attributes.clone(),
            })
            .encode(),
        );
    }
    if !inputs.equipment.is_empty() {
        packets.push(
            play::Clientbound::SetEquipment(SetEquipment {
                id: id as i32,
                slots: inputs.equipment.to_vec(),
            })
            .encode(),
        );
    }
    if !inputs.passengers.is_empty() {
        packets.push(
            play::Clientbound::SetPassengers(SetPassengers {
                vehicle: id as i32,
                passengers: inputs.passengers.to_vec(),
            })
            .encode(),
        );
    }
    if let Some((vehicle, passengers)) = &inputs.vehicle {
        packets.push(
            play::Clientbound::SetPassengers(SetPassengers {
                vehicle: *vehicle,
                passengers: passengers.to_vec(),
            })
            .encode(),
        );
    }
    if let Some(holder) = inputs.leash_holder {
        packets.push(
            play::Clientbound::SetEntityLink(SetEntityLink {
                source: id as i32,
                dest: holder,
            })
            .encode(),
        );
    }
    packets
}

fn encode_pair_for_caps(id: u32, output: &TrackOutput, caps: ViewerCaps) -> SmallVec<[Vec<u8>; 8]> {
    if let TrackOutput::Pair { inputs, .. } = output
        && let Some(general) = &inputs.general
    {
        return encode_general_pair_packets(id, inputs, general, caps);
    }
    encode_output_for_caps(output, caps)
}

fn emit_trackers(
    row: &TrackedRow<PlayerBody>,
    stream: &mut Vec<TrackOutput>,
    packet: play::Clientbound,
) {
    if row.seen_by().is_empty() {
        return;
    }
    stream.push(TrackOutput::Broadcast {
        id: row.key.id(),
        to: row.seen_by().to_audience(),
        packet,
    });
}

/// `ServerEntity.sendChanges` (SE:98-214) for one eligible row; returns whether a dirty pack carried synched data.
fn send_changes<S: TrackSource>(
    row: &mut TrackedRow<PlayerBody>,
    source: &mut S,
    f: &TrackFacts,
    carries: bool,
    rest: &LevelAtRest,
    self_caps: Option<ViewerCaps>,
    stream: &mut Vec<TrackOutput>,
) -> bool {
    let key = row.key;
    let mut dirt = source.before_sync_with_facts(key, f);
    let mut passengers: SmallVec<[i32; 4]> = SmallVec::new();
    if carries {
        source.riding().passengers(f.id, &mut passengers);
    }
    if passengers.as_slice() != row.last_sent.passengers.as_slice() {
        row.last_sent.passengers.clear();
        row.last_sent.passengers.extend_from_slice(&passengers);
        if !row.seen_by().is_empty() {
            stream.push(TrackOutput::Passengers {
                vehicle: row.key.id(),
                to: row.seen_by().to_audience(),
                passengers,
            });
        }
    }
    emit_k9_leash(row, f, stream);
    let mut drained_data = false;
    if row.clock.tick_count.is_multiple_of(10)
        && (f.kind == entity_types::ITEM_FRAME || f.kind == entity_types::GLOW_ITEM_FRAME)
    {
        // ServerEntity.java:112 ticks the framed map for every level player, not only the seen-by set, before the frame's dirty data.
        let mut maps = Vec::new();
        source.frame_map(key, &mut maps);
        stream.extend(maps.into_iter().map(|m| TrackOutput::Broadcast {
            id: row.key.id(),
            to: Audience::single(m.to, m.caps),
            packet: play::Clientbound::MapItemData(m.packet),
        }));
        drained_data |= emit_k9_dirty(row, source, &mut dirt, rest, self_caps, stream);
    }
    let sync_position = f.sync.contains(SyncBits::POSITION);
    if f.stepped {
        row.aux.ticks_since_step += 1;
        if sync_position {
            row.aux.add_step(f.position);
        }
    } else if sync_position {
        row.clock.advance_sync_position();
    }
    let needs_sync = f.sync.contains(SyncBits::NEEDS);
    if row.clock.interval_due() || needs_sync || dirt.data {
        let yaw = pack_degrees(f.yaw);
        let pitch = pack_degrees(f.pitch);
        let turned = |a: i8, b: i8| (i32::from(a) - i32::from(b)).abs() >= 1;
        let rotate = turned(yaw, row.last_sent.yaw) || turned(pitch, row.last_sent.pitch);
        if source.riding().rides(f.id, row.aux.admitted_key) {
            if rotate {
                emit_trackers(
                    row,
                    stream,
                    play::Clientbound::MoveEntityRot(MoveEntityRot(MoveEntity {
                        id: f.id,
                        delta: None,
                        rotation: Some((yaw, pitch)),
                        on_ground: f.on_ground,
                    })),
                );
                row.last_sent.yaw = yaw;
                row.last_sent.pitch = pitch;
            }
            row.aux.tracked_steps.clear();
            row.aux.ticks_since_step = 0;
            row.last_sent.position = f.position;
            drained_data |= emit_k9_dirty(row, source, &mut dirt, rest, self_caps, stream);
            row.aux.was_riding = true;
        } else if f.improved_cart {
            drained_data |= emit_k9_dirty(row, source, &mut dirt, rest, self_caps, stream);
            let mut steps = Vec::new();
            source.take_cart_steps(key, &mut steps);
            emit_k9_minecart(row, f, steps, yaw, pitch, rotate, stream);
        } else {
            row.aux.teleport_delay += 1;
            let d: f64 = (0..3)
                .map(|k| (f.position[k] - row.last_sent.position[k]).powi(2))
                .sum();
            let send_position = row.aux.arrow
                || d >= f64::from(7.629_394_5e-6_f32)
                || row.clock.tick_count.is_multiple_of(60);
            let rotate = row.aux.arrow || rotate;
            if f.stepped {
                row.aux.add_step(f.position);
            }
            let packet = if f.precise
                || row.aux.teleport_delay > 400
                || row.aux.was_riding
                || row.last_sent.on_ground != f.on_ground
            {
                row.last_sent.on_ground = f.on_ground;
                row.aux.teleport_delay = 0;
                Some(play::Clientbound::EntityPositionSync(position_sync(
                    f,
                    &row.aux.tracked_steps,
                )))
            } else if send_position {
                let delta =
                    try_encode_steps(row.last_sent.position, &row.aux.tracked_steps, f.position)
                        .filter(|d| !full_precision_required(f, delta_axes(d)));
                if let Some(delta) = delta {
                    let m = MoveEntity {
                        id: f.id,
                        delta: Some(delta),
                        rotation: rotate.then_some((yaw, pitch)),
                        on_ground: f.on_ground,
                    };
                    Some(if rotate {
                        play::Clientbound::MoveEntityPosRot(MoveEntityPosRot(m))
                    } else {
                        play::Clientbound::MoveEntityPos(MoveEntityPos(m))
                    })
                } else {
                    Some(play::Clientbound::EntityPositionSync(position_sync(
                        f,
                        &row.aux.tracked_steps,
                    )))
                }
            } else if rotate {
                Some(play::Clientbound::MoveEntityRot(MoveEntityRot(
                    MoveEntity {
                        id: f.id,
                        delta: None,
                        rotation: Some((yaw, pitch)),
                        on_ground: f.on_ground,
                    },
                )))
            } else {
                None
            };
            row.aux.tracked_steps.clear();
            row.aux.ticks_since_step = 0;
            if row.clock.track_deltas || needs_sync || f.fall_flying {
                let diff: f64 = (0..3)
                    .map(|k| (f.velocity[k] - row.last_sent.velocity[k]).powi(2))
                    .sum();
                let still = f.velocity.iter().map(|v| v * v).sum::<f64>() == 0.0;
                if diff > 1.0e-7 || diff > 0.0 && still {
                    row.last_sent.velocity = f.velocity;
                    let motion = play::Clientbound::SetEntityMotion(SetEntityMotion {
                        id: f.id,
                        velocity: f.velocity,
                    });
                    match f.acceleration {
                        Some(power) => {
                            emit_trackers(
                                row,
                                stream,
                                play::Clientbound::BundleDelimiter(
                                    sunrise_protocol::packets::Empty,
                                ),
                            );
                            emit_trackers(row, stream, motion);
                            emit_trackers(
                                row,
                                stream,
                                play::Clientbound::ProjectilePower(play::ProjectilePower {
                                    id: f.id,
                                    power,
                                }),
                            );
                            emit_trackers(
                                row,
                                stream,
                                play::Clientbound::BundleDelimiter(
                                    sunrise_protocol::packets::Empty,
                                ),
                            );
                        }
                        None => emit_trackers(row, stream, motion),
                    }
                }
            }
            if let Some(packet) = packet {
                let (position, rotated) = match &packet {
                    play::Clientbound::EntityPositionSync(_)
                    | play::Clientbound::MoveEntityPosRot(_) => (true, true),
                    play::Clientbound::MoveEntityPos(_) => (true, false),
                    _ => (false, true),
                };
                emit_trackers(row, stream, packet);
                drained_data |= emit_k9_dirty(row, source, &mut dirt, rest, self_caps, stream);
                if position {
                    row.last_sent.position = f.position;
                }
                if rotated {
                    row.last_sent.yaw = yaw;
                    row.last_sent.pitch = pitch;
                }
            } else {
                drained_data |= emit_k9_dirty(row, source, &mut dirt, rest, self_caps, stream);
            }
            row.aux.was_riding = false;
        }
        emit_k9_head(row, f, stream);
    }
    row.clock.step_tick();
    if f.sync.contains(SyncBits::VELOCITY) {
        let to = row.seen_by().to_audience_with(row.delivery, self_caps);
        if !to.is_empty() {
            stream.push(TrackOutput::Broadcast {
                id: row.key.id(),
                to,
                packet: play::Clientbound::SetEntityMotion(SetEntityMotion {
                    id: f.id,
                    velocity: f.velocity,
                }),
            });
        }
    }
    if !f.sync.is_empty() {
        source.ack_sync(key, f.sync);
    }
    drained_data
}

/// Event-time proxy for `Leashable`'s `sendToTrackingPlayers` link broadcast, which Sunrise does not send yet.
fn emit_k9_leash(row: &mut TrackedRow<PlayerBody>, f: &TrackFacts, stream: &mut Vec<TrackOutput>) {
    if f.leash != row.aux.leash {
        if !row.seen_by().is_empty() {
            stream.push(TrackOutput::Link {
                source: row.key.id(),
                dest: f.leash.unwrap_or(0),
                to: row.seen_by().to_audience(),
            });
        }
        row.aux.leash = f.leash;
    }
}

/// `ServerEntity.handleMinecartPosRot` (SE:261-288) after the dirty call and the step take.
fn emit_k9_minecart(
    row: &mut TrackedRow<PlayerBody>,
    f: &TrackFacts,
    steps: Vec<play::MinecartStep>,
    yaw: i8,
    pitch: i8,
    rotate: bool,
    stream: &mut Vec<TrackOutput>,
) {
    if steps.is_empty() {
        let distance: f64 = (0..3)
            .map(|k| (f.position[k] - row.last_sent.position[k]).powi(2))
            .sum();
        let motion: f64 = (0..3)
            .map(|k| (f.velocity[k] - row.last_sent.velocity[k]).powi(2))
            .sum();
        if distance >= f64::from(7.629_394_5e-6_f32)
            || row.clock.tick_count.is_multiple_of(60)
            || rotate
            || motion > 1.0e-7
        {
            emit_trackers(
                row,
                stream,
                play::Clientbound::MoveMinecartAlongTrack(play::MoveMinecartAlongTrack {
                    id: f.id,
                    steps: vec![play::MinecartStep {
                        position: f.position,
                        movement: f.velocity,
                        yaw,
                        pitch,
                        weight: 1.0,
                    }],
                }),
            );
        }
    } else {
        emit_trackers(
            row,
            stream,
            play::Clientbound::MoveMinecartAlongTrack(play::MoveMinecartAlongTrack {
                id: f.id,
                steps,
            }),
        );
    }
    row.last_sent.yaw = yaw;
    row.last_sent.pitch = pitch;
    row.last_sent.position = f.entity_position;
}

/// One `sendDirtyEntityData` call: drains the source and refreshes the pairing snapshot after a nonempty data pack.
fn emit_k9_dirty<S: TrackSource>(
    row: &mut TrackedRow<PlayerBody>,
    source: &mut S,
    dirt: &mut RowDirt,
    rest: &LevelAtRest,
    self_caps: Option<ViewerCaps>,
    stream: &mut Vec<TrackOutput>,
) -> bool {
    let key = row.key;
    let batch = source.drain_dirty(key, std::mem::take(dirt));
    if batch.data.is_empty() && batch.attributes.is_empty() {
        return false;
    }
    row.send_dirty_at_rest(
        rest,
        self_caps,
        batch,
        |out| source.non_default(key, out),
        stream,
    )
}

fn emit_k9_head(row: &mut TrackedRow<PlayerBody>, f: &TrackFacts, stream: &mut Vec<TrackOutput>) {
    let head = pack_degrees(f.head_yaw);
    if (i32::from(head) - i32::from(row.last_sent.head_yaw)).abs() >= 1 {
        emit_trackers(
            row,
            stream,
            play::Clientbound::RotateHead(RotateHead {
                id: f.id,
                head_yaw: head,
            }),
        );
        row.last_sent.head_yaw = head;
    }
}

#[cfg(test)]
pub(crate) fn seed_transient_order(
    prior: &TrackOrder<PlayerBody>,
    order: &mut TrackOrder<PlayerBody>,
    include_world: bool,
    mut key_and_delivery: impl FnMut(u32) -> Option<(RowKey, Delivery)>,
    mut viewers_of: impl FnMut(u32) -> Audience,
    perm: &mut Vec<u32>,
) {
    perm.clear();
    for (id, existing) in prior.iter() {
        let (key, delivery) = match key_and_delivery(id) {
            Some(pair) => pair,
            None if include_world => (existing.key, existing.delivery),
            None => continue,
        };
        let mut row = existing.clone();
        row.key = key;
        row.delivery = delivery;
        let viewers = viewers_of(id);
        order.seed_row(row, &viewers);
        perm.push(id);
    }
}

#[cfg(test)]
pub(crate) fn write_back_transient_order(
    prior: &mut TrackOrder<PlayerBody>,
    transient: &mut TrackOrder<PlayerBody>,
    perm: &[u32],
) {
    for &id in perm {
        if let Some(updated) = transient.map_mut().remove(id) {
            if let Some(slot) = prior.get_mut(id) {
                *slot = updated;
            } else {
                prior.map_mut().insert(id, updated);
            }
        } else {
            prior.map_mut().remove(id);
        }
    }
    if !transient.is_empty() {
        let added: Vec<u32> = transient.iter().map(|(id, _)| id).collect();
        for id in added {
            if let Some(row) = transient.map_mut().remove(id) {
                prior.map_mut().insert(id, row);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Tracked {
    pub uuid: u128,
    /// Its type's registry id (`minecraft:zombie`), borrowed from the kind table for vanilla kinds.
    pub kind: std::borrow::Cow<'static, str>,
    /// Who its synced attachments belong to: the player's UUID, or the entity's id.
    pub holder: AttachmentHolder,
}

/// A client started or stopped tracking an entity (`ServerEntity.addPairing`
/// and `removePairing`).
#[derive(Debug)]
pub struct TrackEvent {
    pub start: bool,
    pub entity: i32,
    pub tracked: Arc<Tracked>,
    /// Where its packet ends in the client's output of the pass that made it (`Viewer::out`): the
    /// spawn bundle of a start, the removal of a stop. A mod told of it sends what follows that
    /// packet (`Hub::cut_tracking_out`). None for a stop without a packet of the pass: the caller
    /// removes the entities itself (`Tracker::clear`, `Tracker::forget`).
    pub at: Option<usize>,
    /// The holder and exclusive watermark covered by this viewer's initial attachment state.
    pub attachment_sync_from: Option<(AttachmentHolder, u64)>,
}

/// The entities one client tracks (`TrackedEntity.seenBy`, from the
/// client's side), and what started and stopped since the game last took
/// the events.
#[derive(Default)]
pub struct Tracker {
    seen: crate::fast_hash::FxHashMap<i32, Arc<Tracked>>, // LOOKUP
    events: Vec<TrackEvent>,
    k9_cleared: bool,
    k9_forgotten: Vec<u32>,
}

impl Tracker {
    /// The bytes of its tables, from their capacities.
    pub fn heap_bytes(&self) -> usize {
        use std::mem::size_of;
        self.seen.capacity() * (size_of::<(i32, Arc<Tracked>)>() + 1)
            + self.events.capacity() * size_of::<TrackEvent>()
            + self.k9_forgotten.capacity() * size_of::<u32>()
    }
    pub fn is_tracking(&self, id: i32) -> bool {
        self.seen.contains_key(&id)
    }
    pub fn ids(&self) -> Vec<i32> {
        // ORDER-FREE: every caller removes each id from the client alike
        self.seen.keys().copied().collect()
    }
    /// Stop tracking everything without a packet: the caller removes them from the client.
    pub fn clear(&mut self) {
        let events = &mut self.events;
        // ORDER-FREE: each stop is its own event and the caller removes every entity alike
        events.extend(self.seen.drain().map(|(entity, tracked)| TrackEvent {
            start: false,
            entity,
            tracked,
            at: None,
            attachment_sync_from: None,
        }));
        self.k9_cleared = true;
        self.k9_forgotten.clear();
    }
    /// Stop tracking `id` without a packet so the next pass pairs it again if still in range.
    pub fn forget(&mut self, id: i32) -> bool {
        let Some(tracked) = self.seen.remove(&id) else {
            return false;
        };
        self.events.push(TrackEvent {
            start: false,
            entity: id,
            tracked,
            at: None,
            attachment_sync_from: None,
        });
        if !self.k9_cleared {
            self.k9_forgotten.push(id as u32);
        }
        true
    }
    pub fn len(&self) -> usize {
        self.seen.len()
    }
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
    }
    /// Whether a start or stop since the last call has a packet in the pass's output
    /// (`TrackEvent::at`): the output can be cut there for the mods.
    pub fn cut(&self) -> bool {
        self.events.iter().any(|e| e.at.is_some())
    }
    pub(in crate::lan) fn record_pair(
        &mut self,
        id: i32,
        tracked: Arc<Tracked>,
        at: Option<usize>,
        attachment_sync_from: Option<(AttachmentHolder, u64)>,
    ) -> bool {
        if self.seen.insert(id, Arc::clone(&tracked)).is_some() {
            return false;
        }
        self.events.push(TrackEvent {
            start: true,
            entity: id,
            tracked,
            at,
            attachment_sync_from,
        });
        true
    }
    pub(in crate::lan) fn record_unpair(&mut self, id: i32, at: Option<usize>) -> bool {
        let Some(tracked) = self.seen.remove(&id) else {
            return false;
        };
        self.events.push(TrackEvent {
            start: false,
            entity: id,
            tracked,
            at,
            attachment_sync_from: None,
        });
        true
    }
    /// The starts and stops since the last call, in order.
    pub fn take_events(&mut self) -> Vec<TrackEvent> {
        std::mem::take(&mut self.events)
    }
}

/// Who a level's entities are tracked by this tick: a client's position,
/// view distance and chunks.
pub struct Viewer<'a> {
    pub entity_id: i32,
    /// Its player is in spectator mode: it tracks the other spectators too.
    pub spectator: bool,
    /// Its player's permission level: players a native mod hid from lower
    /// levels are not tracked by it.
    pub permission: u8,
    /// Its client is Sunrise's (`Guest::is_sunrise`): it may be sent a native
    /// mod's particle.
    pub sunrise: bool,
    /// Its client reads `sunrise:general_entity` (`Guest::negotiated_general_entity`): only
    /// such a client is paired with a native mod's general row. Another never tracks one: no
    /// spawn, no move and no removal names it.
    pub general_entity: bool,
    /// Connection sender when the viewer is placed in this level and negotiated
    /// `sunrise:attachment_sync` (`Guest::negotiated_attachment_sync`): non-empty
    /// initial synced attachments are prepared against this sender's current epoch
    /// and included inside each entity's pairing bundle.
    pub attachment_sender: Option<super::conn::PlayerSender>,
    /// It accepted a move since the last tick (ChunkMap.move): every pair
    /// of it is checked again.
    pub moved: bool,
    pub position: [f64; 3],
    pub view_distance: i32,
    pub chunks: &'a crate::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
    /// A client that views this level from another (#3716): its areas here, centre and radius in
    /// chunks, which it tracks from in place of its position (`viewed_levels::entities`), and at
    /// most `MAX_ENTITIES` entities. None for a player in the level.
    pub sources: Option<&'a [((i32, i32), i32)]>,
    /// A player in the level whose client keeps areas of it past its view
    /// (`viewed_levels::own`): their centres and radii, which it also tracks
    /// from, as a viewing client does. Empty for any other.
    pub far: &'a [((i32, i32), i32)],
    pub tracker: &'a mut Tracker,
    /// What the tick sends it, in order.
    pub out: &'a mut Vec<super::Body>,
}

/// One entity as this tick's range checks read it: where it is
/// horizontally, its id, its tracking range in blocks (scaled by
/// `entity-broadcast-range-percentage`) and the chunk it is in (an index
/// into the tick's chunks).
#[derive(Clone, Copy)]
struct Probe {
    x: f64,
    z: f64,
    id: i32,
    range: i32,
    chunk: u32,
    spectator: bool,
    watching: bool,
    hidden: Option<u8>,
    /// A general row: seen only by a client that reads its spawn.
    general: bool,
}

/// `MinecraftServer.getScaledTrackingDistance` of a range in chunks, in blocks:
/// `entity-broadcast-range-percentage` (None: 100) applied in a wide integer, so
/// a general type's declared range keeps its share however far it reaches.
pub fn scaled_range(chunks: i32, percent: Option<i32>) -> i32 {
    let blocks = i64::from(chunks) * 16;
    let scaled = percent.map_or(blocks, |p| i64::from(p) * blocks / 100);
    scaled.clamp(0, i64::from(i32::MAX)) as i32
}

/// `ServerPlayer.broadcastToPlayer` (`Entity`'s is `true`): to a spectator,
/// a player is shown only while its camera is itself; to anyone else, a
/// spectator is hidden. A player a native mod hid is shown only to players
/// of at least its level.
fn broadcast_to_player(v: &Viewer, p: &Probe) -> bool {
    super::player_shown::player_shown(v.spectator, v.permission, p.spectator, p.watching, p.hidden)
}

/// TrackedEntity.updatePlayer: within the type's range (capped by the view
/// distance) horizontally, shown to the client (`Entity.broadcastToPlayer`:
/// `ServerPlayer`'s hides a spectator from players who are not spectators;
/// a guest's camera is always its own player, so a spectating client sees
/// every player) and in a chunk the client has. `held` remembers for
/// each of the tick's chunks whether the client has it (0: not looked up
/// yet, 1: no, 2: yes), so each chunk is looked up once per client.
fn sees(v: &Viewer, p: &Probe, chunks: &[(i32, i32)], held: &mut [u8]) -> bool {
    // A general row is introduced on `sunrise:general_entity` alone: a client
    // that cannot read it never sees the row, so the row never takes one of a
    // viewed level's starts or a pairing it could not use.
    if p.general && !v.general_entity {
        return false;
    }
    let near = match v.sources {
        None => {
            let range = f64::from(p.range.min(v.view_distance * 16));
            let (dx, dz) = (v.position[0] - p.x, v.position[2] - p.z);
            dx * dx + dz * dz <= range * range
                || (!v.far.is_empty()
                    && super::viewed_levels::entities::in_reach(
                        v.far,
                        chunks[p.chunk as usize],
                        p.range,
                    ))
        }
        Some(areas) => {
            super::viewed_levels::entities::in_reach(areas, chunks[p.chunk as usize], p.range)
        }
    };
    near && broadcast_to_player(v, p) && {
        let held = &mut held[p.chunk as usize];
        if *held == 0 {
            *held = 1 + u8::from(v.chunks.contains(&chunks[p.chunk as usize]));
        }
        *held == 2
    }
}

#[derive(Default)]
pub struct Entities {
    pub range_percent: Option<i32>,
    tick: u64,
    probes: Vec<Probe>,
    chunks: Vec<(i32, i32)>,
    chunk_index: crate::fast_hash::FxHashMap<(i32, i32), u32>, // LOOKUP
    chunk_members: Vec<Vec<u32>>,
    flags: Vec<Vec<u8>>,
    starts: Vec<Vec<usize>>,
    stops: Vec<Vec<usize>>,
    held: Vec<Vec<u8>>,
    pending_passengers: Vec<i32>,
    active: Vec<usize>,
    gone: Vec<u32>,
    /// Store entities a scheduled pass retired on moving into an inaccessible section, by admitted key and id, until the host re-parks them.
    inaccessible: Vec<(EntityKey, u32)>,
    transitions: Vec<bool>,
    viewer_moves: Vec<(bool, bool)>,
    moved: Vec<usize>,
    is_moved: Vec<bool>,
    section_changed: Vec<bool>,
    eligible: Vec<bool>,
    leash_changed: Vec<bool>,
    /// The pass's one read of each kept row, by probe index.
    row_reads: Vec<TrackProbe>,
    /// Each kept row's full facts in a sending pass, by probe index; empty otherwise.
    row_facts: Vec<TrackFacts>,
    /// Whether each kept row may carry a wired passenger ([`RidingLookup::carries`]), by probe index.
    carries: Vec<bool>,
    /// Indexes of the active rows with a viewer transition, in active order.
    transitioning: Vec<usize>,
    standalone_order: Option<TrackOrder<PlayerBody>>,
    standalone_stream: Vec<TrackOutput>,
    standalone_viewer_meta: Vec<(ConnIncarnation, ViewerCaps)>,
    standalone_present: crate::fast_hash::FxHashSet<u32>, // LOOKUP
    deliver_index: crate::fast_hash::FxHashMap<ConnIncarnation, usize>, // LOOKUP
    unpair_pending: Vec<Vec<i32>>,
    unpair_scratch: Vec<u32>,
    drained_dirty: Vec<i32>,
}

const SEES: u8 = 1;
const TRACKS: u8 = 2;
const STOPS: u8 = 4;

pub(in crate::lan) fn bundle_delimiter() -> super::Body {
    static DELIMITER: std::sync::OnceLock<super::Body> = std::sync::OnceLock::new();
    DELIMITER
        .get_or_init(|| {
            super::Body::shared(
                play::Clientbound::BundleDelimiter(sunrise_protocol::packets::Empty).encode(),
            )
        })
        .clone()
}

/// Lazy source of an entity's initial synced attachments by its `Tracked::holder`, read only when it pairs with an attachment-capable viewer.
pub type InitialAttachmentLookup<'a> = dyn Fn(
        sunrise_mod_runtime::attachments::Holder,
    ) -> Option<&'a sunrise_mod_runtime::attachments::Attachments>
    + Sync
    + 'a;

/// One entity's lazily encoded initial attachment sync payload, shared across
/// all attachment-capable viewers of the same pairing pass.
struct EncodedAttachmentSnapshot {
    holder: sunrise_mod_runtime::attachments::Holder,
    body: Result<Vec<u8>, String>,
}

pub fn report_attachment_sync_refusal(
    holder: sunrise_mod_runtime::attachments::Holder,
    error: impl std::fmt::Display,
) {
    log::warn!("Sunrise: attachment sync for {holder:?} not sent: {error}");
}

fn capture_attachment_projection(
    codec_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    initial: bool,
) -> impl Fn(
    AttachmentHolder,
    &mod_api::JavaString,
    &mod_api::JavaString,
    AttachmentSyncInput<'_>,
) -> Option<mod_api::Compound>
+ Sync {
    let project = mod_api::__private::attachment_sync_projection(codec_context, initial);
    move |holder, namespace, name, input| match project(namespace, name, input) {
        Ok(value) => value,
        Err(error) => {
            report_attachment_sync_refusal(
                holder,
                format_args!(
                    "{}:{}: {error}",
                    namespace.to_string_lossy(),
                    name.to_string_lossy()
                ),
            );
            None
        }
    }
}

pub fn project_attachment_sync(
    holder: AttachmentHolder,
    codec_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    initial: bool,
) -> impl FnMut(
    &mod_api::JavaString,
    &mod_api::JavaString,
    AttachmentSyncInput<'_>,
) -> Option<mod_api::Compound> {
    let project = capture_attachment_projection(codec_context, initial);
    move |namespace, name, input| project(holder, namespace, name, input)
}

fn encode_initial_attachment_snapshot(
    holder: AttachmentHolder,
    attachments: Option<&InitialAttachmentLookup<'_>>,
    project: &impl Fn(
        AttachmentHolder,
        &mod_api::JavaString,
        &mod_api::JavaString,
        AttachmentSyncInput<'_>,
    ) -> Option<mod_api::Compound>,
) -> Option<EncodedAttachmentSnapshot> {
    let map = attachments?(holder)?;
    let changes = map.synced(|namespace, name, input| project(holder, namespace, name, input));
    if changes.is_empty() {
        return None;
    }
    let message = sunrise_protocol::attachment_sync::Message {
        holder,
        replace: true,
        changes,
    };
    let body =
        match sunrise_protocol::attachment_sync::encode_retaining(&message, |change, error| {
            report_attachment_sync_refusal(
                holder,
                format_args!(
                    "{}:{}: {error}",
                    change.namespace.to_string_lossy(),
                    change.name.to_string_lossy()
                ),
            );
        }) {
            Ok(Some(body)) => Ok(body),
            Ok(None) => return None,
            Err(error) => Err(error.to_string()),
        };
    Some(EncodedAttachmentSnapshot { holder, body })
}

fn prepare_pairing_attachment_sync(
    sender: &super::conn::PlayerSender,
    snapshot: &EncodedAttachmentSnapshot,
) -> Option<super::Body> {
    use mod_api::{PayloadBytes, PayloadId, PayloadSendError};
    let epoch = sender.payload_transport().epoch()?;
    let result = match &snapshot.body {
        Ok(bytes) => crate::raw_payloads::HostedEndpoint::new(sender.clone())
            .prepare_pairing(
                &epoch,
                &PayloadId(sunrise_protocol::attachment_sync::CHANNEL.into()),
                PayloadBytes(bytes.clone()),
            )
            .map(super::Body::Prepared),
        Err(reason) => Err(PayloadSendError::EncodeFailed(reason.clone())),
    };
    match result {
        Ok(body) => Some(body),
        Err(error) => {
            let refused = !matches!(
                error,
                PayloadSendError::UnsupportedPeer(_)
                    | PayloadSendError::NotNegotiated
                    | PayloadSendError::WrongProtocol(_)
                    | PayloadSendError::StaleEpoch
                    | PayloadSendError::Disconnected
            );
            if refused {
                log::warn!(
                    "Sunrise: attachment sync for {:?} not sent: {error:?}",
                    snapshot.holder
                );
            }
            if matches!(error, PayloadSendError::Backpressure) {
                sender.close();
            }
            None
        }
    }
}

fn fill_standalone_viewer_meta(viewers: &[Viewer], out: &mut Vec<(ConnIncarnation, ViewerCaps)>) {
    out.clear();
    for (idx, v) in viewers.iter().enumerate() {
        let mut dup = 0u64;
        for prev in &viewers[..idx] {
            if prev.entity_id == v.entity_id && prev.sources.is_some() == v.sources.is_some() {
                dup += 1;
            }
        }
        let raw =
            ((v.entity_id as u32 as u64) << 16) | (u64::from(v.sources.is_some()) << 8) | (dup + 1);
        let conn = ConnIncarnation::from_u64(raw).expect("non-zero standalone conn");
        let caps = ViewerCaps {
            sunrise_mod_particles: v.sunrise,
        };
        out.push((conn, caps));
    }
}

fn flush_pending_unpairs(v_idx: usize, viewers: &mut [Viewer], unpair_pending: &mut [Vec<i32>]) {
    if unpair_pending[v_idx].is_empty() {
        return;
    }
    let ids = std::mem::take(&mut unpair_pending[v_idx]);
    let stops = ids.len();
    let v = &mut viewers[v_idx];
    v.out.push(
        play::Clientbound::RemoveEntities(play::RemoveEntities { ids })
            .encode()
            .into(),
    );
    let at = v.out.len();
    for e in v.tracker.events.iter_mut().rev().take(stops) {
        e.at = Some(at);
    }
}

/// Pairs `row` with every `selected` viewer whose flag starts it this pass, calling `before_sync` once before the payload is built.
#[allow(clippy::too_many_arguments)]
fn pair_new_viewers<S: TrackSource>(
    row: &mut TrackedRow<PlayerBody>,
    source: &mut S,
    rest: &LevelAtRest,
    stream: &mut Vec<TrackOutput>,
    index: usize,
    viewers: &[Viewer],
    flags: &[Vec<u8>],
    viewer_meta: &[(ConnIncarnation, ViewerCaps)],
    selected: impl Fn(usize) -> bool,
) {
    let kind = row.aux.spawn.kind();
    let mut cached_inputs: Option<Arc<PairingInputs>> = None;
    for (v_idx, ((v, v_flags), &(conn, caps))) in
        viewers.iter().zip(flags).zip(viewer_meta).enumerate()
    {
        let f = v_flags[index];
        if f & TRACKS != 0 || f & SEES == 0 || !v.pairs_with(kind) || !selected(v_idx) {
            continue;
        }
        let inputs = Arc::clone(cached_inputs.get_or_insert_with(|| {
            source.before_sync(row.key);
            let facts = source.facts(row.key);
            if let RowSpawn::General(general) = &mut row.aux.spawn {
                general.rotation = [facts.yaw, facts.pitch];
            }
            build_pairing_inputs(&*row, facts.id, &*source)
        }));
        if row.seen_by().contains(conn) {
            row.remove_viewer_at_rest(rest, conn, stream);
        }
        row.add_viewer_at_rest(rest, conn, caps, inputs, stream);
    }
}

/// Where a visibility transition is published against the scheduled sends (CM:1191-1213).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Publish {
    BeforeSends,
    AtRow,
    AfterSends,
}

/// `viewer` is (moved by `ChunkMap.move`, own row changed section this pass); `row` is (changed section, rechecked).
fn publish_at(viewer: (bool, bool), row: (bool, bool)) -> Publish {
    let ((viewer_moved, viewer_section), (row_section, row_rechecked)) = (viewer, row);
    if viewer_moved {
        Publish::BeforeSends
    } else if row_section {
        Publish::AtRow
    } else if viewer_section && !row_rechecked {
        Publish::AfterSends
    } else {
        Publish::BeforeSends
    }
}

/// Publishes `row`'s stops and then its new pairings whose transition falls at `when`.
#[allow(clippy::too_many_arguments)]
fn publish_transitions<S: TrackSource>(
    row: &mut TrackedRow<PlayerBody>,
    source: &mut S,
    rest: &LevelAtRest,
    stream: &mut Vec<TrackOutput>,
    viewers: &[Viewer],
    flags: &[Vec<u8>],
    viewer_meta: &[(ConnIncarnation, ViewerCaps)],
    viewer_moves: &[(bool, bool)],
    row_moves: (bool, bool),
    when: Publish,
) {
    let index = row.aux.index;
    let selected = |v_idx: usize| publish_at(viewer_moves[v_idx], row_moves) == when;
    for (v_idx, ((v, v_flags), &(conn, _))) in
        viewers.iter().zip(flags).zip(viewer_meta).enumerate()
    {
        if v_flags[index] & STOPS != 0 && !v.capped() && selected(v_idx) {
            row.remove_viewer_at_rest(rest, conn, stream);
        }
    }
    pair_new_viewers(
        row,
        source,
        rest,
        stream,
        index,
        viewers,
        flags,
        viewer_meta,
        selected,
    );
}

/// Publishes `row`'s stops for capped views ahead of every start of the pass, so a view at its cap frees a slot before a start takes it.
fn publish_capped_stops(
    row: &mut TrackedRow<PlayerBody>,
    rest: &LevelAtRest,
    stream: &mut Vec<TrackOutput>,
    viewers: &[Viewer],
    flags: &[Vec<u8>],
    viewer_meta: &[(ConnIncarnation, ViewerCaps)],
) {
    let index = row.aux.index;
    for ((v, v_flags), &(conn, _)) in viewers.iter().zip(flags).zip(viewer_meta) {
        if v.capped() && v_flags[index] & STOPS != 0 {
            row.remove_viewer_at_rest(rest, conn, stream);
        }
    }
}

/// Viewers per parallel visibility scan chunk; a pass with no more scans them in place, without allocating.
const VIEWER_SCAN_CHUNK: usize = 16;
/// Below this many viewer-probe pairs a parallel scan's pool wake and join cost more than it saves.
const PARALLEL_SCAN_PAIRS: usize = 4 * 1024;

/// What every viewer's visibility scan of one pass reads.
struct VisibilityScan<'p> {
    probes: &'p [Probe],
    chunks: &'p [(i32, i32)],
    members: &'p [Vec<u32>],
    is_moved: &'p [bool],
    moved: &'p [usize],
    order: &'p TrackOrder<PlayerBody>,
    now: u64,
}

/// `TrackedEntity.updatePlayer` for one viewer over the pass's probes: fills its flags, starts, stops and held chunks; a capped view's starts fit its room.
fn scan_viewer(
    scan: &VisibilityScan<'_>,
    v: &Viewer,
    v_conn: ConnIncarnation,
    flags: &mut Vec<u8>,
    starts: &mut Vec<usize>,
    stops: &mut Vec<usize>,
    held: &mut Vec<u8>,
) {
    let (probes, is_moved, now) = (scan.probes, scan.is_moved, scan.now);
    flags.clear();
    starts.clear();
    stops.clear();
    held.clear();
    held.resize(scan.chunks.len(), 0);
    let (chunks, held) = (scan.chunks, held.as_mut_slice());
    let mut kept = 0;
    let room = sunrise_protocol::viewed_levels::MAX_ENTITIES;
    let all = v.capped()
        || v.moved
        || scan
            .order
            .get(v.entity_id as u32)
            .is_none_or(|r| r.aux.seen != now || is_moved[r.aux.index]);
    if all {
        flags.resize(probes.len(), 0);
        let reach = v.view_distance + 1;
        let (vx, vz) = (
            (v.position[0].floor() as i32) >> 4,
            (v.position[2].floor() as i32) >> 4,
        );
        // ORDER-FREE: the chunk list is a slice and each member sets only its own flag.
        for (&(cx, cz), members) in chunks.iter().zip(scan.members) {
            if !v.capped()
                && ((cx - vx).abs() > reach || (cz - vz).abs() > reach)
                && !super::viewed_levels::view::covers(v.far, cx, cz)
            {
                continue;
            }
            for &index in members {
                let index = index as usize;
                let p = &probes[index];
                if p.id == v.entity_id || !sees(v, p, chunks, held) {
                    continue;
                }
                let row_tracks = scan
                    .order
                    .get(p.id as u32)
                    .is_some_and(|r| r.seen_by().contains(v_conn));
                if row_tracks {
                    flags[index] = SEES | TRACKS;
                    kept += 1;
                } else if !v.capped() || starts.len() + kept < room {
                    flags[index] = SEES;
                    starts.push(index);
                }
            }
        }
    } else if v.tracker.seen.len() * 4 > probes.len() {
        flags.reserve(probes.len());
        for (index, (p, &entity_moved)) in probes.iter().zip(is_moved).enumerate() {
            let tracks = scan
                .order
                .get(p.id as u32)
                .is_some_and(|r| r.seen_by().contains(v_conn));
            let flag = if p.id == v.entity_id || (entity_moved && !sees(v, p, chunks, held)) {
                0
            } else if tracks {
                kept += 1;
                SEES | TRACKS
            } else if entity_moved {
                starts.push(index);
                SEES
            } else {
                0
            };
            flags.push(flag);
        }
    } else {
        flags.resize(probes.len(), 0);
        // ORDER-FREE: each tracked entity sets only its own flag.
        for id in v.tracker.seen.keys() {
            if let Some(r) = scan
                .order
                .get(*id as u32)
                .filter(|r| r.aux.seen == now && r.seen_by().contains(v_conn))
            {
                flags[r.aux.index] = SEES | TRACKS;
                kept += 1;
            }
        }
        for &index in scan.moved {
            let p = &probes[index];
            let tracks = flags[index] & TRACKS != 0;
            if p.id != v.entity_id && sees(v, p, chunks, held) {
                if !tracks {
                    flags[index] = SEES;
                    starts.push(index);
                }
            } else if tracks {
                flags[index] = 0;
                kept -= 1;
            }
        }
    }
    if kept != v.tracker.seen.len() {
        // ORDER-FREE: removals coalesce into one RemoveEntities packet per viewer.
        for &id in v.tracker.seen.keys() {
            if let Some(r) = scan
                .order
                .get(id as u32)
                .filter(|r| r.aux.seen == now && r.seen_by().contains(v_conn))
                && flags[r.aux.index] & TRACKS == 0
            {
                flags[r.aux.index] |= STOPS;
                stops.push(r.aux.index);
            }
        }
    }
    if v.capped() {
        let room = room.saturating_sub(kept);
        for &index in starts.iter().skip(room) {
            flags[index] = 0;
        }
        starts.truncate(room);
    }
}

/// The base tracking range in chunks a row admits with: its general type's, else its kind's.
fn base_range(identity: &TrackIdentity<'_>, facts: &TrackFacts) -> i32 {
    match &identity.general {
        Some(general) => general.range,
        None => i32::from(track::settings_for_kind(facts.kind).0),
    }
}

impl Entities {
    /// `ChunkMap.addEntity`'s row at the completed logical transition, paired at once with `initial_viewers`.
    pub(in crate::lan) fn admit_k9<S: TrackSource>(
        &mut self,
        view: &mut TrackingView<'_, PlayerBody>,
        key: RowKey,
        delivery: Delivery,
        source: &mut S,
        initial_viewers: Audience,
        seen: u64,
        kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) -> bool {
        if view.order().contains(key.id()) {
            return false;
        }
        let Some(mut row) = build_row(key, delivery, source, kind) else {
            return false;
        };
        row.aux.seen = seen;
        if initial_viewers.is_empty() {
            view.insert_row(row);
            return true;
        }
        source.before_sync(key);
        let id = source.facts(key).id;
        let inputs = build_pairing_inputs(&row, id, &*source);
        view.admit(row, initial_viewers, inputs);
        true
    }

    pub(in crate::lan) fn retire_k9(
        &mut self,
        view: &mut TrackingView<'_, PlayerBody>,
        id: u32,
    ) -> bool {
        view.retire(id)
    }

    /// Moves the store entities scheduled passes retired into inaccessible sections onto `out`, for the host to park until their section is accessible again.
    pub fn take_inaccessible(&mut self, out: &mut Vec<(EntityKey, u32)>) {
        out.append(&mut self.inaccessible);
    }

    /// Admits each of `admitted` (in order) not yet tracked and pairs it with the uncapped viewers that see it now, then delivers the level stream; capped views start it in their next visibility pass.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::lan) fn admit_k9_batch<S: TrackSource>(
        &mut self,
        order: &mut TrackOrder<PlayerBody>,
        stream: &mut Vec<TrackOutput>,
        rest: &LevelAtRest,
        admitted: &[RowKey],
        source: &mut S,
        codec_context: &sunrise_mod_runtime::attachments::SharedCodecContext,
        viewers: &mut [Viewer],
        viewer_meta: &[(ConnIncarnation, ViewerCaps)],
        attachments: Option<&InitialAttachmentLookup<'_>>,
        consult_client_tracker: bool,
        kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        let mut view = TrackingView::at_rest(order, rest, stream);
        self.admit_k9_keys(
            &mut view,
            admitted,
            source,
            viewers,
            viewer_meta,
            consult_client_tracker,
            kind,
        );
        self.deliver_outputs_to_viewers(stream, codec_context, viewers, viewer_meta, attachments);
    }

    /// `ChunkMap.addEntity` for each of `admitted` (in order) not yet tracked: its row and its pairings with the uncapped viewers that see it now go to `view`'s sink, undelivered. `consult_client_tracker` also skips viewers whose client tracker still holds the id (standalone levels, which have no store order).
    #[allow(clippy::too_many_arguments)]
    pub(in crate::lan) fn admit_k9_keys<S: TrackSource>(
        &mut self,
        view: &mut TrackingView<'_, PlayerBody>,
        admitted: &[RowKey],
        source: &mut S,
        viewers: &[Viewer],
        viewer_meta: &[(ConnIncarnation, ViewerCaps)],
        consult_client_tracker: bool,
        mut kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        for &key in admitted {
            let id = key.id();
            if view.order().contains(id) {
                continue;
            }
            let identity = source.identity(key);
            let f = source.facts(key);
            let base = base_range(&identity, &f);
            if base == 0 {
                continue;
            }
            let general = identity.general.is_some();
            let mut range = base;
            let mut seats = SmallVec::new();
            source.riding().passengers(f.id, &mut seats);
            let mut pending = seats.to_vec();
            while let Some(passenger_id) = pending.pop() {
                if let Some(passenger) = view.order().get(passenger_id as u32) {
                    range = range.max(passenger.aux.range);
                } else if let Some(&passenger) =
                    admitted.iter().find(|k| k.id() == passenger_id as u32)
                {
                    let passenger_range =
                        base_range(&source.identity(passenger), &source.facts(passenger));
                    range = range.max(passenger_range);
                }
                source.riding().passengers(passenger_id, &mut seats);
                pending.extend_from_slice(&seats);
            }
            let probe = Probe {
                x: f.entity_position[0],
                z: f.entity_position[2],
                id: f.id,
                range: scaled_range(range, self.range_percent),
                chunk: 0,
                spectator: f.spectator,
                watching: f.watching,
                hidden: f.hidden,
                general,
            };
            let chunks = [chunk_of(f.entity_position)];
            let mut initial_viewers = Audience::new();
            let mut resolved_kind: Option<Option<Kind>> = None;
            for (v, &(conn, caps)) in viewers.iter().zip(viewer_meta) {
                if v.capped()
                    || v.entity_id == f.id
                    || (consult_client_tracker && v.tracker.is_tracking(f.id))
                    || !sees(v, &probe, &chunks, &mut [0])
                {
                    continue;
                }
                let k = *resolved_kind.get_or_insert_with(|| {
                    if general {
                        Some(Kind::General)
                    } else {
                        kind(f.kind, source.identity(key).custom_kind).map(Kind::Type)
                    }
                });
                if k.is_some_and(|k| v.pairs_with(k)) {
                    initial_viewers.push(conn, caps);
                }
            }
            self.admit_k9(
                view,
                key,
                Delivery::Trackers,
                source,
                initial_viewers,
                self.tick,
                |t, c| match resolved_kind {
                    Some(Some(Kind::Type(id))) => Some(id),
                    Some(None) => None,
                    _ => kind(t, c),
                },
            );
        }
    }

    /// `ChunkMap.addEntity` after this tick's tracking pass: pair now without advancing either clock.
    pub fn pair_after_tick<S: TrackSource>(
        &mut self,
        admitted: &[RowKey],
        source: &mut S,
        codec_context: &sunrise_mod_runtime::attachments::SharedCodecContext,
        viewers: &mut [Viewer],
        attachments: Option<&InitialAttachmentLookup<'_>>,
        kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        let mut order = self.standalone_order.take().unwrap_or_default();
        let mut stream = std::mem::take(&mut self.standalone_stream);
        let mut viewer_meta = std::mem::take(&mut self.standalone_viewer_meta);
        fill_standalone_viewer_meta(viewers, &mut viewer_meta);
        let rest = LevelAtRest::assert_at_rest(0).expect("standalone tracker at rest");
        self.admit_k9_batch(
            &mut order,
            &mut stream,
            &rest,
            admitted,
            source,
            codec_context,
            viewers,
            &viewer_meta,
            attachments,
            true,
            kind,
        );
        self.standalone_order = Some(order);
        self.standalone_stream = stream;
        self.standalone_viewer_meta = viewer_meta;
    }

    pub fn len(&self) -> usize {
        self.standalone_order.as_ref().map_or(0, TrackOrder::len)
    }

    pub fn is_empty(&self) -> bool {
        self.standalone_order
            .as_ref()
            .is_none_or(TrackOrder::is_empty)
    }

    /// How many passes the level's tracking has run.
    pub fn ticks(&self) -> u32 {
        self.tick as u32
    }

    pub fn drained_dirty(&self) -> &[i32] {
        &self.drained_dirty
    }

    pub fn take_drained_dirty(&mut self) -> Vec<i32> {
        std::mem::take(&mut self.drained_dirty)
    }

    #[cfg(test)]
    pub(in crate::lan) fn active_capacity(&self) -> usize {
        self.active.capacity()
    }

    /// The standalone level's tracked ids in its passes' (fastutil) order.
    #[cfg(test)]
    pub(in crate::lan) fn order_ids_for_test(&self) -> Vec<i32> {
        self.standalone_order
            .as_ref()
            .map_or_else(Vec::new, |o| o.iter().map(|(id, _)| id as i32).collect())
    }

    #[cfg(test)]
    pub(in crate::lan) fn reset_scratch_for_test(&mut self) {
        self.active = Vec::new();
        self.starts = Vec::new();
    }

    /// One scheduled tick of ChunkMap.tick for a standalone level: `present` lists its live rows in admission order.
    pub fn tick<S: TrackSource>(
        &mut self,
        present: &[RowKey],
        source: &mut S,
        viewers: &mut [Viewer],
        attachments: Option<&InitialAttachmentLookup<'_>>,
        kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        self.tick_with_context(
            present,
            source,
            &sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
            viewers,
            attachments,
            kind,
        );
    }

    /// [`Self::tick`] with `codec_context` for initial attachment sync.
    pub fn tick_with_context<S: TrackSource>(
        &mut self,
        present: &[RowKey],
        source: &mut S,
        codec_context: &sunrise_mod_runtime::attachments::SharedCodecContext,
        viewers: &mut [Viewer],
        attachments: Option<&InitialAttachmentLookup<'_>>,
        kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        let mut order = self.standalone_order.take().unwrap_or_default();
        let mut stream = std::mem::take(&mut self.standalone_stream);
        let mut viewer_meta = std::mem::take(&mut self.standalone_viewer_meta);
        fill_standalone_viewer_meta(viewers, &mut viewer_meta);
        let rest = LevelAtRest::assert_at_rest(0).expect("standalone tracker at rest");
        self.sync_standalone_transitions(
            &mut order,
            &mut stream,
            &rest,
            present,
            source,
            viewers,
            &viewer_meta,
            kind,
        );
        self.run_k9_pass(
            &mut order,
            &mut stream,
            &rest,
            source,
            TrackPhase::Scheduled,
            None,
            codec_context,
            viewers,
            &viewer_meta,
            attachments,
        );
        self.standalone_order = Some(order);
        self.standalone_stream = stream;
        self.standalone_viewer_meta = viewer_meta;
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_standalone_transitions<S: TrackSource>(
        &mut self,
        order: &mut TrackOrder<PlayerBody>,
        stream: &mut Vec<TrackOutput>,
        rest: &LevelAtRest,
        present: &[RowKey],
        source: &mut S,
        viewers: &[Viewer],
        viewer_meta: &[(ConnIncarnation, ViewerCaps)],
        mut kind: impl FnMut(EntityTypeKey, Option<&str>) -> Option<i32>,
    ) {
        self.standalone_present.clear();
        let mut view = TrackingView::at_rest(order, rest, stream);
        for &key in present {
            let id = key.id();
            self.standalone_present.insert(id);
            if !view.order().contains(id) {
                let f = source.facts(key);
                let delivery = if f.kind == entity_types::PLAYER {
                    viewers
                        .iter()
                        .zip(viewer_meta)
                        .find_map(|(v, &(conn, _))| {
                            (v.sources.is_none() && v.entity_id == f.id)
                                .then_some(Delivery::TrackersAndSelf(conn))
                        })
                        .unwrap_or(Delivery::Trackers)
                } else {
                    Delivery::Trackers
                };
                self.admit_k9(
                    &mut view,
                    key,
                    delivery,
                    source,
                    Audience::new(),
                    0,
                    &mut kind,
                );
            }
        }
        self.gone.clear();
        for (id, _) in view.order().iter() {
            if !self.standalone_present.contains(&id) {
                self.gone.push(id);
            }
        }
        let mut retired_idx = 0;
        while retired_idx < self.gone.len() {
            let id = self.gone[retired_idx];
            retired_idx += 1;
            self.retire_k9(&mut view, id);
        }
    }

    /// One K9 pass over every live row of `order` in fastutil order; only [`TrackPhase::Scheduled`] runs `sendChanges`, and with `chunks` it retires an entity row whose section changed into an inaccessible one.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::lan) fn run_k9_pass<S: TrackSource>(
        &mut self,
        order: &mut TrackOrder<PlayerBody>,
        stream: &mut Vec<TrackOutput>,
        rest: &LevelAtRest,
        source: &mut S,
        phase: TrackPhase,
        chunks: Option<&sunrise_level::chunk_map::ChunkMap>,
        codec_context: &sunrise_mod_runtime::attachments::SharedCodecContext,
        viewers: &mut [Viewer],
        viewer_meta: &[(ConnIncarnation, ViewerCaps)],
        attachments: Option<&InitialAttachmentLookup<'_>>,
    ) {
        let mut laps = crate::spans::laps();
        self.tick = self.tick.wrapping_add(1);
        let now = self.tick;
        let sends = phase.sends_changes();
        self.probes.clear();
        self.chunks.clear();
        self.chunk_index.clear();
        for members in &mut self.chunk_members {
            members.clear();
        }
        self.moved.clear();
        self.is_moved.clear();
        self.section_changed.clear();
        self.eligible.clear();
        self.leash_changed.clear();
        self.row_reads.clear();
        self.row_facts.clear();
        self.carries.clear();
        self.drained_dirty.clear();
        for (v, &(conn, _)) in viewers.iter_mut().zip(viewer_meta) {
            if v.tracker.k9_cleared {
                self.unpair_scratch.clear();
                for (id, row) in order.iter() {
                    if row.seen_by().contains(conn) {
                        self.unpair_scratch.push(id);
                    }
                }
                let mut view = TrackingView::at_rest(order, rest, stream);
                for &id in &self.unpair_scratch {
                    view.remove_viewer(id, conn);
                }
                v.tracker.k9_cleared = false;
                v.tracker.k9_forgotten.clear();
            } else if !v.tracker.k9_forgotten.is_empty() {
                let mut view = TrackingView::at_rest(order, rest, stream);
                for id in v.tracker.k9_forgotten.drain(..) {
                    view.remove_viewer(id, conn);
                }
            }
        }
        self.gone.clear();
        let mut stale_rows = 0usize;
        let mut chunk_run: Option<((i32, i32), u32)> = None;
        let riding = source.riding();
        for (id, row) in order.iter_mut() {
            let read = if sends {
                source
                    .current_facts(row.key, row.aux.admitted_key)
                    .map(|f| (f.probe(), Some(f)))
            } else {
                source
                    .current_probe(row.key, row.aux.admitted_key)
                    .map(|p| (p, None))
            };
            let Some((f, facts)) = read else {
                log::error!(
                    "Sunrise: tracked row {id} no longer names its admitted entity; retiring it"
                );
                self.gone.push(id);
                stale_rows += 1;
                continue;
            };
            let section_key = section_pack(f.entity_position);
            let section_changed = sends && row.last_section != section_key;
            // `PersistentEntitySectionManager.Callback.onMove`: leaving for an inaccessible section ends tracking.
            if section_changed
                && matches!(row.key, track::TrackKey::Entity(_))
                && chunks.is_some_and(|c| !entity_section_accessible(c, f.entity_position))
            {
                self.gone.push(id);
                if let Some(key) = row.aux.admitted_key {
                    self.inaccessible.push((key, id));
                }
                continue;
            }
            let index = self.probes.len();
            let first_pass = row.aux.seen == 0;
            row.aux.seen = now;
            row.aux.index = index;
            let probe_moved = row.aux.probe_section != section_key;
            row.aux.probe_section = section_key;
            if section_changed {
                row.last_section = section_key;
            }
            let recheck = first_pass
                || probe_moved
                || section_changed
                || f.spectator != row.aux.spectator
                || f.watching != row.aux.watching
                || f.hidden != row.aux.hidden;
            if recheck {
                row.aux.spectator = f.spectator;
                row.aux.watching = f.watching;
                row.aux.hidden = f.hidden;
                self.moved.push(index);
            }
            self.is_moved.push(recheck);
            self.section_changed.push(section_changed);
            self.eligible.push(facts.is_some_and(|facts| {
                section_changed || facts.sync.contains(SyncBits::NEEDS) || facts.in_ticking_range
            }));
            self.leash_changed
                .push(facts.is_some_and(|facts| facts.leash != row.aux.leash));
            self.row_reads.push(f);
            if let Some(facts) = facts {
                self.row_facts.push(facts);
            }
            self.carries
                .push(riding.carries(f.id, row.aux.admitted_key));
            let at = chunk_of(f.entity_position);
            let chunk = match chunk_run {
                Some((last, chunk)) if last == at => chunk,
                _ => {
                    let next = self.chunks.len() as u32;
                    let chunk = *self.chunk_index.entry(at).or_insert(next);
                    if chunk == next {
                        self.chunks.push(at);
                        if self.chunk_members.len() == chunk as usize {
                            self.chunk_members.push(Vec::new());
                        }
                    }
                    chunk_run = Some((at, chunk));
                    chunk
                }
            };
            self.chunk_members[chunk as usize].push(index as u32);
            self.probes.push(Probe {
                x: f.entity_position[0],
                z: f.entity_position[2],
                id: f.id,
                range: scaled_range(row.aux.range, self.range_percent),
                chunk,
                spectator: f.spectator,
                watching: f.watching,
                hidden: f.hidden,
                general: matches!(row.aux.spawn, RowSpawn::General(_)),
            });
        }
        if !self.gone.is_empty() {
            let mut view = TrackingView::at_rest(order, rest, stream);
            for &id in &self.gone {
                view.retire(id);
            }
        }
        let mut pending = std::mem::take(&mut self.pending_passengers);
        let mut seats = SmallVec::new();
        // Each vehicle takes its widest indirect passenger's range into its own probe.
        for index in 0..self.probes.len() {
            if !self.carries[index] {
                continue;
            }
            riding.passengers(self.probes[index].id, &mut seats);
            if seats.is_empty() {
                continue;
            }
            let Some(own) = order.get(self.probes[index].id as u32) else {
                continue;
            };
            let mut range = own.aux.range;
            pending.clear();
            pending.extend_from_slice(&seats);
            while let Some(id) = pending.pop() {
                if let Some(row) = order.get(id as u32).filter(|r| r.aux.seen == now) {
                    range = range.max(row.aux.range);
                }
                riding.passengers(id, &mut seats);
                pending.extend_from_slice(&seats);
            }
            self.probes[index].range = scaled_range(range, self.range_percent);
        }
        self.pending_passengers = pending;
        laps.lap("lan_track_index");
        let mut flags = std::mem::take(&mut self.flags);
        flags.resize_with(viewers.len(), Vec::new);
        let mut starts = std::mem::take(&mut self.starts);
        starts.resize_with(viewers.len(), Vec::new);
        let mut stops = std::mem::take(&mut self.stops);
        stops.resize_with(viewers.len(), Vec::new);
        let mut helds = std::mem::take(&mut self.held);
        helds.resize_with(viewers.len(), Vec::new);
        {
            let scan = VisibilityScan {
                probes: &self.probes,
                chunks: &self.chunks,
                members: &self.chunk_members,
                is_moved: &self.is_moved,
                moved: &self.moved,
                order: &*order,
                now,
            };
            let serial = viewers.len() <= VIEWER_SCAN_CHUNK
                || viewers.len() * self.probes.len() < PARALLEL_SCAN_PAIRS;
            let scans = viewers
                .iter()
                .zip(viewer_meta.iter().map(|&(conn, _)| conn))
                .zip(&mut flags)
                .zip(&mut starts)
                .zip(&mut stops)
                .zip(&mut helds)
                .map(|(((((viewer, conn), flags), starts), stops), held)| {
                    (viewer, conn, flags, starts, stops, held)
                });
            if serial {
                for (v, conn, flags, starts, stops, held) in scans {
                    scan_viewer(&scan, v, conn, flags, starts, stops, held);
                }
            } else {
                let mut players: Vec<_> = scans.collect();
                crate::parallel::par_chunks_mut(&mut players, VIEWER_SCAN_CHUNK, |players| {
                    for (v, conn, flags, starts, stops, held) in players {
                        scan_viewer(&scan, v, *conn, flags, starts, stops, held);
                    }
                });
            }
        }
        self.flags = flags;
        self.held = helds;
        self.transitions.clear();
        self.transitions.resize(self.probes.len(), false);
        for (viewer_starts, viewer_stops) in starts.iter().zip(&stops) {
            for &index in viewer_starts.iter().chain(viewer_stops) {
                self.transitions[index] = true;
            }
        }
        self.starts = starts;
        self.stops = stops;
        self.viewer_moves.clear();
        for v in viewers.iter() {
            let section_moved = order
                .get(v.entity_id as u32)
                .filter(|r| r.aux.seen == now)
                .is_some_and(|r| self.section_changed[r.aux.index]);
            self.viewer_moves.push((v.moved, section_moved));
        }
        let mut active = std::mem::take(&mut self.active);
        active.clear();
        let mut transitioning = std::mem::take(&mut self.transitioning);
        transitioning.clear();
        for (_, row) in order.iter() {
            let index = row.aux.index;
            let transitions = self.transitions[index];
            if self.eligible[index] || transitions || self.leash_changed[index] {
                active.push(index);
                if transitions {
                    transitioning.push(index);
                }
            }
        }
        laps.lap("lan_track_visibility");
        for &index in &transitioning {
            if let Some(row) = order.get_mut(self.probes[index].id as u32) {
                publish_capped_stops(row, rest, stream, viewers, &self.flags, viewer_meta);
            }
        }
        for &index in &transitioning {
            if let Some(row) = order.get_mut(self.probes[index].id as u32) {
                publish_transitions(
                    row,
                    source,
                    rest,
                    stream,
                    viewers,
                    &self.flags,
                    viewer_meta,
                    &self.viewer_moves,
                    (self.section_changed[index], self.is_moved[index]),
                    Publish::BeforeSends,
                );
            }
        }
        for &index in &active {
            let Some(row) = order.get_mut(self.probes[index].id as u32) else {
                continue;
            };
            let read = self.row_reads[index];
            let self_caps = if read.kind == entity_types::PLAYER {
                viewers
                    .iter()
                    .zip(viewer_meta)
                    .find_map(|(v, &(conn, caps))| {
                        (v.sources.is_none() && v.entity_id == read.id).then_some((conn, caps))
                    })
                    .map(|(conn, caps)| {
                        let target = Delivery::TrackersAndSelf(conn);
                        if row.delivery != target {
                            row.delivery = target;
                        }
                        caps
                    })
            } else {
                None
            };
            if self.transitions[index] {
                publish_transitions(
                    row,
                    source,
                    rest,
                    stream,
                    viewers,
                    &self.flags,
                    viewer_meta,
                    &self.viewer_moves,
                    (self.section_changed[index], self.is_moved[index]),
                    Publish::AtRow,
                );
                if sends {
                    self.row_facts[index].sync_hint = RowSyncHint::UNKNOWN;
                }
            }
            if !self.eligible[index] {
                if self.leash_changed[index] {
                    emit_k9_leash(row, &self.row_facts[index], stream);
                }
            } else if send_changes(
                row,
                source,
                &self.row_facts[index],
                self.carries[index],
                rest,
                self_caps,
                stream,
            ) {
                self.drained_dirty.push(read.id);
            }
        }
        for &index in &transitioning {
            if let Some(row) = order.get_mut(self.probes[index].id as u32) {
                publish_transitions(
                    row,
                    source,
                    rest,
                    stream,
                    viewers,
                    &self.flags,
                    viewer_meta,
                    &self.viewer_moves,
                    (self.section_changed[index], self.is_moved[index]),
                    Publish::AfterSends,
                );
            }
        }
        self.active = active;
        self.transitioning = transitioning;
        self.deliver_outputs_to_viewers(stream, codec_context, viewers, viewer_meta, attachments);
        laps.lap("lan_track_diff_encode_fanout");
        debug_assert_eq!(stale_rows, 0, "stale tracked rows reached a K9 pass");
    }

    pub(in crate::lan) fn deliver_outputs_to_viewers(
        &mut self,
        stream: &mut Vec<TrackOutput>,
        codec_context: &sunrise_mod_runtime::attachments::SharedCodecContext,
        viewers: &mut [Viewer],
        viewer_meta: &[(ConnIncarnation, ViewerCaps)],
        attachments: Option<&InitialAttachmentLookup<'_>>,
    ) {
        if stream.is_empty() {
            return;
        }
        self.deliver_index.clear();
        for (idx, &(conn, _)) in viewer_meta.iter().enumerate() {
            self.deliver_index.insert(conn, idx);
        }
        self.unpair_pending.resize_with(viewers.len(), Vec::new);
        for pending in &mut self.unpair_pending {
            pending.clear();
        }
        let want_attachments = attachments.is_some()
            && viewers.iter().any(|v| v.attachment_sender.is_some())
            && stream.iter().any(|o| matches!(o, TrackOutput::Pair { .. }));
        let project =
            want_attachments.then(|| capture_attachment_projection(codec_context.clone(), true));
        let mut delimiter_cache: Option<super::Body> = None;
        for output in stream.drain(..) {
            match &output {
                TrackOutput::Unpair { id, to } => {
                    for &(conn, _) in to.iter() {
                        let Some(&v_idx) = self.deliver_index.get(&conn) else {
                            continue;
                        };
                        if viewers[v_idx].tracker.record_unpair(*id as i32, None) {
                            self.unpair_pending[v_idx].push(*id as i32);
                        }
                    }
                }
                TrackOutput::Pair { id, to, inputs } => {
                    let id = *id;
                    let split = output.needs_capability_split();
                    let mut sunrise_bodies: Option<SmallVec<[super::Body; 8]>> = None;
                    let mut vanilla_bodies: Option<SmallVec<[super::Body; 8]>> = None;
                    let mut attachment_prepared: Option<
                        Option<((AttachmentHolder, u64), Option<EncodedAttachmentSnapshot>)>,
                    > = None;
                    let tracked = Arc::clone(&inputs.tracked);
                    for &(conn, caps) in to.iter() {
                        let Some(&v_idx) = self.deliver_index.get(&conn) else {
                            continue;
                        };
                        flush_pending_unpairs(v_idx, viewers, &mut self.unpair_pending);
                        let bodies = if !split || caps.sunrise_mod_particles {
                            sunrise_bodies.get_or_insert_with(|| {
                                let eff = if split { ViewerCaps::SUNRISE } else { caps };
                                encode_pair_for_caps(id, &output, eff)
                                    .into_iter()
                                    .map(super::Body::shared)
                                    .collect()
                            })
                        } else {
                            vanilla_bodies.get_or_insert_with(|| {
                                encode_pair_for_caps(id, &output, ViewerCaps::VANILLA)
                                    .into_iter()
                                    .map(super::Body::shared)
                                    .collect()
                            })
                        };
                        if bodies.is_empty() {
                            continue;
                        }
                        let v = &mut viewers[v_idx];
                        let mut attachment_sync_from = None;
                        let prepared_sync = v.attachment_sender.as_ref().and_then(|sender| {
                            let entry = attachment_prepared.get_or_insert_with(|| {
                                let project = project.as_ref()?;
                                let holder = tracked.holder;
                                let from =
                                    sunrise_mod_runtime::attachments::attachment_sync_watermark();
                                Some((
                                    (holder, from),
                                    encode_initial_attachment_snapshot(
                                        holder,
                                        attachments,
                                        project,
                                    ),
                                ))
                            });
                            let (from, snapshot) = entry.as_ref()?;
                            attachment_sync_from = Some(*from);
                            prepare_pairing_attachment_sync(sender, snapshot.as_ref()?)
                        });
                        let delimiter = delimiter_cache.get_or_insert_with(bundle_delimiter);
                        v.out.push(delimiter.clone());
                        v.out.extend(bodies.iter().cloned());
                        if let Some(sync) = prepared_sync {
                            v.out.push(sync);
                        }
                        v.out.push(delimiter.clone());
                        let at = v.out.len();
                        v.tracker.record_pair(
                            id as i32,
                            Arc::clone(&tracked),
                            Some(at),
                            attachment_sync_from,
                        );
                    }
                }
                _ => {
                    let split = output.needs_capability_split();
                    let mut sunrise_bodies: Option<SmallVec<[super::Body; 8]>> = None;
                    let mut vanilla_bodies: Option<SmallVec<[super::Body; 8]>> = None;
                    for &(conn, caps) in output.audience().iter() {
                        let Some(&v_idx) = self.deliver_index.get(&conn) else {
                            continue;
                        };
                        flush_pending_unpairs(v_idx, viewers, &mut self.unpair_pending);
                        let bodies = if !split || caps.sunrise_mod_particles {
                            sunrise_bodies.get_or_insert_with(|| {
                                let eff = if split { ViewerCaps::SUNRISE } else { caps };
                                encode_output_for_caps(&output, eff)
                                    .into_iter()
                                    .map(super::Body::shared)
                                    .collect()
                            })
                        } else {
                            vanilla_bodies.get_or_insert_with(|| {
                                encode_output_for_caps(&output, ViewerCaps::VANILLA)
                                    .into_iter()
                                    .map(super::Body::shared)
                                    .collect()
                            })
                        };
                        viewers[v_idx].out.extend(bodies.iter().cloned());
                    }
                }
            }
        }
        for v_idx in 0..viewers.len() {
            flush_pending_unpairs(v_idx, viewers, &mut self.unpair_pending);
        }
    }
}

#[cfg(test)]
mod general_pair_tests;
#[cfg(test)]
mod late_pair_tests;

#[cfg(test)]
#[path = "entity/send_bench.rs"]
mod send_bench;

#[cfg(test)]
pub(super) fn with_synced_tags(names: &'static [&'static str], run: impl FnOnce()) {
    with_synced_tags_codec(
        names,
        mod_api::AttachmentSyncCodec {
            encode: |value, _, _| Ok(Some(value.clone())),
            decode: |value, _| Ok(value.clone()),
        },
        run,
    );
}

#[cfg(test)]
fn with_synced_tags_codec(
    names: &'static [&'static str],
    codec: mod_api::AttachmentSyncCodec<mod_api::Compound>,
    run: impl FnOnce(),
) {
    struct Declare(
        &'static [&'static str],
        mod_api::AttachmentSyncCodec<mod_api::Compound>,
    );
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Declare {
        fn register(
            &self,
            registrar: &mut dyn mod_api::Registrar,
            _: &mod_api::RegistrationContext,
        ) {
            for &name in self.0 {
                registrar
                    .register_attachment_type(
                        mod_api::AttachmentDescriptor::new(name, mod_api::Compound::default)
                            .sync(self.1),
                    )
                    .unwrap();
            }
        }
    }
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "test",
        Box::new(Declare(names, codec)),
    )]
    .into();
    mod_platform::testing::with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        run();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan::track::{DataEntry, General, TrackKey, TrackTag};
    use sunrise_protocol::entity_data::{Value, serializer};
    use sunrise_protocol::item::Stack;

    const ID: i32 = 7;

    #[test]
    fn encode_rounds_ties_toward_positive_infinity() {
        assert_eq!(encode(-2.5 / 4096.0), -2);
        assert_eq!(encode(2.5 / 4096.0), 3);
    }

    fn key(id: i32) -> RowKey {
        TrackKey::Entity(TrackTag { id: id as u32 })
    }

    fn zombie_at(id: i32, x: f64) -> FixtureRow {
        let mut row = FixtureRow::new(id, id as u128, entity_types::ZOMBIE).at([x, 64.0, 0.0]);
        row.on_ground = true;
        row
    }

    fn zombie(x: f64) -> FixtureRow {
        zombie_at(ID, x)
    }

    fn cart() -> FixtureRow {
        let mut row = FixtureRow::new(ID, 1, entity_types::MINECART).at([0.5, 64.0, 0.5]);
        row.cart_steps = Some(Vec::new());
        row
    }

    fn cart_step() -> play::MinecartStep {
        play::MinecartStep {
            position: [0.5, 64.0, 0.75],
            movement: [0.0, 0.0, 0.25],
            yaw: 0,
            pitch: 0,
            weight: 1.0,
        }
    }

    fn one(row: FixtureRow) -> TrackFixture {
        TrackFixture::new().with(row)
    }

    fn row_of(fx: &mut TrackFixture, id: i32) -> &mut FixtureRow {
        fx.get_mut(id).expect("fixture row")
    }

    fn live(fx: &mut TrackFixture) -> &mut FixtureRow {
        row_of(fx, ID)
    }

    fn seen(fx: &TrackFixture, id: i32) -> &FixtureRow {
        fx.get(id).expect("fixture row")
    }

    fn facts_of(row: &FixtureRow) -> TrackFacts {
        TrackFixture::new().with(row.clone()).facts(row.key())
    }

    fn clock(level: &Entities, id: u32) -> u32 {
        level
            .standalone_order
            .as_ref()
            .expect("standalone order")
            .get(id)
            .expect("tracked row")
            .clock
            .tick_count
    }

    fn float_entry(index: u8, value: f32) -> DataEntry {
        DataEntry {
            index,
            serializer: serializer::FLOAT,
            value: Value::Float(value),
        }
    }

    fn int_entry(index: u8, value: i32) -> DataEntry {
        DataEntry {
            index,
            serializer: serializer::INT,
            value: Value::Int(value),
        }
    }

    fn speed(base: f64) -> play::AttributeSnapshot {
        play::AttributeSnapshot {
            attribute: 26,
            base,
            modifiers: Vec::new(),
        }
    }

    fn decode_bytes(bytes: &[u8]) -> play::Clientbound {
        let mut r = sunrise_protocol::buf::Reader::new(bytes);
        let id = r.varint().unwrap();
        play::Clientbound::decode(id, r.rest()).unwrap()
    }

    fn added(fx: &mut TrackFixture) -> TrackedRow<PlayerBody> {
        let mut row = build_row(key(ID), Delivery::Trackers, fx, |_, _| Some(100)).unwrap();
        let rest = LevelAtRest::assert_at_rest(0).expect("test at rest");
        let viewer = ConnIncarnation::from_u64(1).unwrap();
        let inputs = build_pairing_inputs(&row, ID, &*fx);
        let mut discard = Vec::new();
        row.add_viewer_at_rest(&rest, viewer, ViewerCaps::SUNRISE, inputs, &mut discard);
        row
    }

    fn pairing_packets(row: &TrackedRow<PlayerBody>, fx: &TrackFixture) -> Vec<play::Clientbound> {
        let inputs = build_pairing_inputs(row, row.key.id() as i32, fx);
        let output = TrackOutput::Pair {
            id: row.key.id(),
            to: Audience::single(ConnIncarnation::from_u64(1).unwrap(), ViewerCaps::SUNRISE),
            inputs,
        };
        encode_pair_for_caps(row.key.id(), &output, ViewerCaps::SUNRISE)
            .into_iter()
            .map(|bytes| decode_bytes(&bytes))
            .collect()
    }

    /// `send_changes` fed the facts and riding prefilter the K9 index loop reads for `row`.
    fn send_row(
        row: &mut TrackedRow<PlayerBody>,
        fx: &mut TrackFixture,
        rest: &LevelAtRest,
        stream: &mut Vec<TrackOutput>,
    ) -> bool {
        let f = fx.facts(row.key);
        let carries = fx.riding().carries(f.id, row.aux.admitted_key);
        send_changes(row, fx, &f, carries, rest, None, stream)
    }

    fn changes(row: &mut TrackedRow<PlayerBody>, fx: &mut TrackFixture) -> Vec<play::Clientbound> {
        let rest = LevelAtRest::assert_at_rest(0).expect("test at rest");
        let mut stream = Vec::new();
        send_row(row, fx, &rest, &mut stream);
        stream
            .iter()
            .flat_map(|output| encode_output_for_caps(output, ViewerCaps::SUNRISE))
            .map(|bytes| decode_bytes(&bytes))
            .collect()
    }

    fn data_packets(out: &[play::Clientbound]) -> Vec<&SetEntityData> {
        out.iter()
            .filter_map(|p| match p {
                play::Clientbound::SetEntityData(d) => Some(d),
                _ => None,
            })
            .collect()
    }

    fn decode_body(body: &super::super::Body) -> play::Clientbound {
        let mut r = sunrise_protocol::buf::Reader::new(body);
        let id = r.varint().unwrap();
        play::Clientbound::decode(id, r.rest()).unwrap()
    }

    fn test_viewer<'a>(
        id: i32,
        sunrise: bool,
        moved: bool,
        chunks: &'a crate::fast_hash::FxHashSet<(i32, i32)>,
        tracker: &'a mut Tracker,
        out: &'a mut Vec<super::super::Body>,
    ) -> Viewer<'a> {
        Viewer {
            entity_id: id,
            spectator: false,
            permission: 0,
            sunrise,
            general_entity: sunrise,
            attachment_sender: None,
            moved,
            position: [0.0, 64.0, 0.0],
            view_distance: 10,
            chunks,
            sources: None,
            far: &[],
            tracker,
            out,
        }
    }

    #[test]
    fn moves_go_out_every_update_interval() {
        let mut fx = one(zombie(0.0));
        let mut s = added(&mut fx);
        let spawn = pairing_packets(&s, &fx);
        assert!(matches!(spawn[..], [play::Clientbound::AddEntity(_)]));
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
        live(&mut fx).position[0] = 0.5;
        assert!(changes(&mut s, &mut fx).is_empty());
        assert!(changes(&mut s, &mut fx).is_empty());
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
        live(&mut fx).position[0] = 40.0;
        for _ in 0..2 {
            changes(&mut s, &mut fx);
        }
        let jump = changes(&mut s, &mut fx);
        assert!(matches!(jump[0], play::Clientbound::EntityPositionSync(_)));
    }

    #[test]
    fn a_knocked_back_mob_is_sent_at_once() {
        let mut fx = one(zombie(0.0));
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        let knocked = live(&mut fx);
        knocked.position[0] = 0.3;
        knocked.velocity = [0.2, 0.3, 0.0];
        knocked.sync = SyncBits::NEEDS;
        let out = changes(&mut s, &mut fx);
        assert!(
            matches!(
                out[..],
                [
                    play::Clientbound::SetEntityMotion(_),
                    play::Clientbound::MoveEntityPos(_)
                ]
            ),
            "{out:?}"
        );
        assert_eq!(seen(&fx, ID).acked, SyncBits::NEEDS);
        assert_eq!(seen(&fx, ID).sync, SyncBits::EMPTY);
    }

    #[test]
    fn a_projectile_marked_hurt_sends_its_motion_after_its_update() {
        let mut row = zombie(0.0);
        row.kind = entity_types::SNOWBALL;
        let mut fx = one(row);
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        let hurt = live(&mut fx);
        hurt.velocity = [0.0, -0.03, 0.0];
        hurt.sync = SyncBits::VELOCITY;
        let out = changes(&mut s, &mut fx);
        // The packet carries Vec3.LP_STREAM_CODEC's 15-bit quantization of -0.03.
        assert!(
            matches!(&out[..], [play::Clientbound::SetEntityMotion(m)] if m.velocity == [0.0, -0.029970090947933792, 0.0]),
            "{out:?}"
        );
        assert_eq!(seen(&fx, ID).sync, SyncBits::EMPTY);
        assert_eq!(seen(&fx, ID).acked, SyncBits::VELOCITY);
        assert!(changes(&mut s, &mut fx).is_empty());
    }

    #[test]
    fn fireballs_bundle_their_motion_with_their_power() {
        let mut row = zombie(0.0);
        row.kind = entity_types::FIREBALL;
        row.on_ground = false;
        row.acceleration = Some(0.1);
        let mut fx = one(row);
        let mut s = added(&mut fx);
        let fireball = live(&mut fx);
        fireball.acceleration = Some(0.05);
        fireball.velocity = [0.0, 0.0, 0.5];
        let out = changes(&mut s, &mut fx);
        assert!(matches!(
            out[..],
            [
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::SetEntityMotion(_),
                play::Clientbound::ProjectilePower(play::ProjectilePower { power, .. }),
                play::Clientbound::BundleDelimiter(_),
                play::Clientbound::MoveEntityPos(_),
            ] if power == 0.05
        ));
    }

    #[test]
    fn a_live_attribute_change_without_dirt_is_sent_only_once_it_is_drained() {
        let drinking = play::AttributeModifier {
            id: "minecraft:drinking".into(),
            amount: -0.25,
            operation: 0,
        };
        let slowed = play::AttributeSnapshot {
            attribute: 26,
            base: 0.23,
            modifiers: vec![drinking],
        };
        let mut row = zombie(0.0);
        row.attributes = vec![speed(0.23)];
        let mut fx = one(row);
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        live(&mut fx).attributes = vec![slowed.clone()];
        for _ in 0..5 {
            assert!(changes(&mut s, &mut fx).is_empty());
        }
        live(&mut fx).dirty_attributes = vec![slowed.clone()];
        let out = changes(&mut s, &mut fx);
        assert!(matches!(
            &out[..],
            [play::Clientbound::UpdateAttributes(p)] if p.values == vec![slowed.clone()]
        ));
        assert!(seen(&fx, ID).dirty_attributes.is_empty());
    }

    #[test]
    fn arrows_send_position_and_rotation_every_update() {
        let mut row = zombie(0.0);
        row.kind = entity_types::ARROW;
        let mut fx = one(row);
        let mut s = added(&mut fx);
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPosRot(_)]
        ));
    }

    #[test]
    fn an_item_stopped_by_a_block_needs_full_precision() {
        let mut item = FixtureRow::new(ID, 1, entity_types::ITEM).at([0.3, 64.0, 0.3]);
        let needs = |item: &FixtureRow, delta| full_precision_required(&facts_of(item), delta);
        assert!(!needs(&item, [1, 0, 0]));
        item.vertical_collision = true;
        assert!(needs(&item, [1, 0, 0]));
        item.vertical_collision = false;
        item.horizontal_collision = true;
        assert!(needs(&item, [1, 0, 0]));
        item.position[2] = 0.5;
        assert!(!needs(&item, [1, 0, 0]));
        item.position[2] = 0.3;
        assert!(!needs(&item, [0, 9, 0]));
        item.kind = entity_types::ZOMBIE;
        assert!(!needs(&item, [1, 0, 0]));
    }

    #[test]
    fn precise_entities_sync_their_position() {
        let mut row = zombie(0.0);
        row.kind = entity_types::TNT;
        row.precise = true;
        let mut fx = one(row);
        let mut s = added(&mut fx);
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::EntityPositionSync(_)]
        ));
    }

    #[test]
    fn dirty_data_refreshes_the_pairing_snapshot_and_attributes_send_on_their_own() {
        let mut row = zombie(0.0);
        row.attributes = vec![speed(0.23)];
        let mut fx = one(row);
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        live(&mut fx).dirty_attributes = vec![speed(0.3)];
        for _ in 0..2 {
            assert!(changes(&mut s, &mut fx).is_empty());
        }
        let out = changes(&mut s, &mut fx);
        assert!(data_packets(&out).is_empty());
        assert!(matches!(
            &out[..],
            [play::Clientbound::UpdateAttributes(p)] if p.values == vec![speed(0.3)]
        ));
        assert_eq!(seen(&fx, ID).drains, 2);
        let health = float_entry(9, 5.0);
        let dirty = live(&mut fx);
        dirty.dirty_attributes.clear();
        dirty.dirty_data = vec![health.clone()];
        dirty.non_default = vec![health.clone()];
        let out = changes(&mut s, &mut fx);
        assert!(matches!(
            &out[..],
            [play::Clientbound::SetEntityData(d)] if d.values == vec![health.to_wire()]
        ));
        assert_eq!(seen(&fx, ID).drains, 3);
        let spawn = pairing_packets(&s, &fx);
        assert_eq!(data_packets(&spawn).len(), 1);
    }

    #[test]
    fn an_item_frame_sends_its_dirty_data_every_ten_ticks_once() {
        let mut row = zombie(0.0);
        row.kind = entity_types::ITEM_FRAME;
        let mut fx = one(row);
        let mut s = added(&mut fx);
        live(&mut fx).dirty_data = vec![int_entry(10, 3)];
        let out = changes(&mut s, &mut fx);
        assert_eq!(data_packets(&out).len(), 1);
        assert_eq!(seen(&fx, ID).drains, 1);
        for _ in 1..10 {
            assert!(changes(&mut s, &mut fx).is_empty());
        }
        assert_eq!(seen(&fx, ID).drains, 1);
        live(&mut fx).dirty_data = vec![int_entry(10, 4)];
        let out = changes(&mut s, &mut fx);
        assert_eq!(data_packets(&out).len(), 1);
        assert_eq!(seen(&fx, ID).drains, 2);
    }

    fn framed_map(to: u64) -> FrameMapPacket {
        FrameMapPacket {
            to: ConnIncarnation::from_u64(to).unwrap(),
            caps: ViewerCaps::SUNRISE,
            packet: play::MapItemData {
                map_id: 4,
                scale: 0,
                locked: false,
                decorations: Some(Vec::new()),
                patch: None,
            },
        }
    }

    #[test]
    fn an_item_frame_ticks_its_map_every_ten_tracker_ticks_seen_or_not() {
        let mut row = zombie(0.0);
        row.kind = entity_types::ITEM_FRAME;
        row.frame_maps = vec![framed_map(10)];
        let mut fx = one(row);
        let mut seen_row = added(&mut fx);
        let mut unseen_row =
            build_row(key(ID), Delivery::Trackers, &mut fx, |_, _| Some(100)).unwrap();
        assert!(unseen_row.seen_by().is_empty());
        let rest = LevelAtRest::assert_at_rest(0).expect("test at rest");
        for row in [&mut seen_row, &mut unseen_row] {
            let mut ticked = Vec::new();
            for tick in 0..=20 {
                let mut stream = Vec::new();
                send_row(&mut *row, &mut fx, &rest, &mut stream);
                let maps: Vec<_> = stream
                    .iter()
                    .filter(|o| {
                        matches!(
                            o,
                            TrackOutput::Broadcast {
                                packet: play::Clientbound::MapItemData(_),
                                ..
                            }
                        )
                    })
                    .collect();
                if !maps.is_empty() {
                    assert_eq!(maps.len(), 1);
                    assert_eq!(
                        maps[0].audience(),
                        &Audience::single(framed_map(10).to, ViewerCaps::SUNRISE)
                    );
                    ticked.push(tick);
                }
            }
            assert_eq!(ticked, [0, 10, 20]);
        }
        assert_eq!(seen(&fx, ID).frame_map_calls, 6);
    }

    #[test]
    fn a_framed_map_reaches_the_viewer_before_the_frames_dirty_data_within_the_pass() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let mut row = zombie(0.5);
        row.kind = entity_types::ITEM_FRAME;
        row.frame_maps = vec![framed_map(10)];
        let mut fx = one(row);
        admit_one(&mut level, &mut order, &mut fx);
        pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::VisibilityOnly,
            &mut tracker,
            &mut out,
        );
        assert!(tracker.is_tracking(7));
        assert_eq!(seen(&fx, ID).frame_map_calls, 0);
        live(&mut fx).dirty_data = vec![int_entry(9, 1)];
        let sent = pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            &mut tracker,
            &mut out,
        );
        let at = |found: fn(&play::Clientbound) -> bool| {
            let hits: Vec<_> = (sent.iter().enumerate())
                .filter(|(_, p)| found(p))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(hits.len(), 1, "{sent:?}");
            hits[0]
        };
        let map = at(|p| matches!(p, play::Clientbound::MapItemData(m) if m.map_id == 4));
        let data = at(|p| matches!(p, play::Clientbound::SetEntityData(d) if d.id == ID));
        assert!(map < data, "{sent:?}");
        // The frame broken right after its pass owes no later lookup: its map packet already went out.
        assert!(fx.remove(ID).is_some());
        let delivered: Vec<_> = out.iter().map(decode_body).collect();
        assert!(
            delivered
                .iter()
                .any(|p| matches!(p, play::Clientbound::MapItemData(m) if m.map_id == 4))
        );
    }

    #[test]
    fn pair_uses_saved_data_and_live_equipment() {
        let saved = float_entry(9, 12.0);
        let mut row = zombie(0.0);
        row.non_default = vec![saved.clone()];
        row.attributes = vec![speed(0.23)];
        let mut fx = one(row);
        let built = build_row(key(ID), Delivery::Trackers, &mut fx, |_, _| Some(100)).unwrap();
        let live_row = live(&mut fx);
        live_row.non_default = vec![float_entry(9, 1.0)];
        live_row.attributes = vec![speed(0.3)];
        live_row.equipment = vec![(2, Some(Stack::new(7, 1))), (0, Some(Stack::new(5, 1)))];
        let out = pairing_packets(&built, &fx);
        let data = data_packets(&out);
        assert!(
            matches!(data.as_slice(), [d] if d.values == vec![saved.to_wire()]),
            "{out:?}"
        );
        assert!(out.iter().any(|p| matches!(
            p,
            play::Clientbound::UpdateAttributes(a) if a.values == vec![speed(0.3)]
        )));
        assert!(out.iter().any(|p| matches!(
            p,
            play::Clientbound::SetEquipment(e)
                if e.slots == vec![(0, Some(Stack::new(5, 1))), (2, Some(Stack::new(7, 1)))]
        )));
        assert_eq!(seen(&fx, ID).drains, 0);
    }

    #[test]
    fn before_sync_updates_effects_at_both_sites() {
        let (first, second) = (int_entry(11, 1), int_entry(12, 2));
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(zombie(0.0).idle());
        live(&mut fx).effects_on_sync = vec![first.clone()];
        c.tick(&mut level, &mut fx);
        assert!(c.tracker.is_tracking(7));
        let paired = seen(&fx, ID);
        assert_eq!(paired.before_sync_calls, 1);
        assert!(paired.effects_on_sync.is_empty());
        assert_eq!(paired.dirty_data, vec![first.clone()]);
        assert_eq!(paired.non_default, vec![first.clone()]);
        assert_eq!(paired.drains, 0);
        c.tick(&mut level, &mut fx);
        assert_eq!(seen(&fx, ID).before_sync_calls, 1);
        let eligible = live(&mut fx);
        eligible.in_ticking_range = true;
        eligible.effects_on_sync = vec![second.clone()];
        c.tick(&mut level, &mut fx);
        let sent: Vec<_> = c.sent.iter().map(decode_body).collect();
        let data = data_packets(&sent);
        assert!(
            matches!(data.as_slice(), [d] if d.values == vec![first.to_wire(), second.to_wire()]),
            "{sent:?}"
        );
        let sent_row = seen(&fx, ID);
        assert_eq!((sent_row.before_sync_calls, sent_row.drains), (2, 1));
        assert!(sent_row.dirty_data.is_empty());
        assert_eq!(sent_row.non_default, vec![first, second]);
    }

    #[test]
    fn skipped_row_keeps_all_dirt() {
        let health = float_entry(9, 5.0);
        let step = cart_step();
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(cart());
        let skipped = live(&mut fx);
        skipped.in_ticking_range = false;
        skipped.sync = SyncBits::VELOCITY;
        skipped.dirty_data = vec![health.clone()];
        skipped.dirty_attributes = vec![speed(0.3)];
        skipped.cart_steps = Some(vec![step.clone()]);
        for pass in 0..3 {
            c.tick(&mut level, &mut fx);
            assert!(c.tracker.is_tracking(7), "pass {pass}");
            let row = seen(&fx, ID);
            assert_eq!((row.drains, row.cart_takes), (0, 0), "pass {pass}");
            assert_eq!(row.acked, SyncBits::EMPTY);
            assert_eq!(row.sync, SyncBits::VELOCITY);
            assert_eq!(row.dirty_data, vec![health.clone()]);
            assert_eq!(row.dirty_attributes, vec![speed(0.3)]);
            assert_eq!(row.cart_steps.as_ref().map(Vec::len), Some(1));
            assert_eq!(clock(&level, 7), 0);
            assert!(c.sent.iter().map(decode_body).all(|p| !matches!(
                p,
                play::Clientbound::SetEntityData(_)
                    | play::Clientbound::UpdateAttributes(_)
                    | play::Clientbound::MoveMinecartAlongTrack(_)
                    | play::Clientbound::SetEntityMotion(_)
            )));
        }
        live(&mut fx).in_ticking_range = true;
        c.tick(&mut level, &mut fx);
        let row = seen(&fx, ID);
        assert_eq!((row.drains, row.cart_takes), (1, 1));
        assert_eq!(row.acked, SyncBits::VELOCITY);
        assert!(row.dirty_data.is_empty() && row.dirty_attributes.is_empty());
        assert!(row.cart_steps.as_ref().unwrap().is_empty());
        assert_eq!(clock(&level, 7), 1);
        let sent: Vec<_> = c.sent.iter().map(decode_body).collect();
        assert!(
            matches!(
                &sent[..],
                [
                    play::Clientbound::SetEntityData(d),
                    play::Clientbound::UpdateAttributes(a),
                    play::Clientbound::MoveMinecartAlongTrack(m),
                    play::Clientbound::SetEntityMotion(v),
                ] if d.values == vec![health.to_wire()]
                    && a.values == vec![speed(0.3)]
                    && m.steps == vec![step.clone()]
                    && v.velocity == [0.0; 3]
            ),
            "{sent:?}"
        );
    }

    #[test]
    fn an_ineligible_row_whose_leash_changed_emits_only_the_link() {
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(zombie(0.0).idle());
        c.tick(&mut level, &mut fx);
        assert!(c.tracker.is_tracking(7));
        let calls = seen(&fx, ID).before_sync_calls;
        for (leash, dest) in [(Some(9), 9), (None, 0)] {
            let row = live(&mut fx);
            row.leash = leash;
            row.dirty_data = vec![float_entry(9, 1.0)];
            c.tick(&mut level, &mut fx);
            let sent: Vec<_> = c.sent.iter().map(decode_body).collect();
            assert!(
                matches!(&sent[..], [play::Clientbound::SetEntityLink(l)] if l.source == 7 && l.dest == dest),
                "{sent:?}"
            );
            let row = seen(&fx, ID);
            assert_eq!((row.drains, row.cart_takes), (0, 0));
            assert_eq!(row.before_sync_calls, calls);
            assert_eq!(row.dirty_data.len(), 1);
            assert_eq!(clock(&level, 7), 0);
        }
        c.tick(&mut level, &mut fx);
        assert!(c.sent.is_empty());
    }

    #[test]
    fn already_sent_and_visibility_only_phases_never_send_changes() {
        let health = float_entry(9, 5.0);
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream: Vec<TrackOutput> = Vec::new();
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let codec_context = sunrise_mod_runtime::attachments::SharedCodecContext::empty();
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        let mut tracker = Tracker::default();
        let mut out = Vec::new();
        let viewer_meta = [(ConnIncarnation::from_u64(10).unwrap(), ViewerCaps::SUNRISE)];
        let mut fx = one(cart());
        let dirty = live(&mut fx);
        dirty.sync = SyncBits::NEEDS;
        dirty.dirty_data = vec![health.clone()];
        dirty.dirty_attributes = vec![speed(0.3)];
        dirty.cart_steps = Some(vec![cart_step()]);
        {
            let mut view = TrackingView::at_rest(&mut order, &rest, &mut stream);
            assert!(level.admit_k9(
                &mut view,
                key(ID),
                Delivery::Trackers,
                &mut fx,
                Audience::new(),
                0,
                |_, _| Some(99),
            ));
        }
        let phases = [
            TrackPhase::VisibilityOnly,
            TrackPhase::AlreadySent,
            TrackPhase::AlreadySent,
        ];
        for (pass, phase) in phases.into_iter().enumerate() {
            out.clear();
            if pass == 2 {
                live(&mut fx).leash = Some(3);
            }
            let mut viewers = [test_viewer(1, true, false, &chunks, &mut tracker, &mut out)];
            level.run_k9_pass(
                &mut order,
                &mut stream,
                &rest,
                &mut fx,
                phase,
                None,
                &codec_context,
                &mut viewers,
                &viewer_meta,
                None,
            );
            drop(viewers);
            assert!(tracker.is_tracking(7), "pass {pass}");
            let row = seen(&fx, ID);
            assert_eq!((row.drains, row.cart_takes), (0, 0), "pass {pass}");
            assert_eq!(row.acked, SyncBits::EMPTY);
            assert_eq!(row.sync, SyncBits::NEEDS);
            assert_eq!(row.dirty_data, vec![health.clone()]);
            assert_eq!(row.dirty_attributes, vec![speed(0.3)]);
            assert_eq!(row.cart_steps.as_ref().map(Vec::len), Some(1));
            assert_eq!(order.get(7).unwrap().clock.tick_count, 0);
            let sent: Vec<_> = out.iter().map(decode_body).collect();
            assert!(
                sent.iter().all(|p| matches!(
                    p,
                    play::Clientbound::BundleDelimiter(_) | play::Clientbound::AddEntity(_)
                )),
                "pass {pass}: {sent:?}"
            );
        }
        out.clear();
        let mut viewers = [test_viewer(1, true, false, &chunks, &mut tracker, &mut out)];
        level.run_k9_pass(
            &mut order,
            &mut stream,
            &rest,
            &mut fx,
            TrackPhase::Scheduled,
            None,
            &codec_context,
            &mut viewers,
            &viewer_meta,
            None,
        );
        drop(viewers);
        let row = seen(&fx, ID);
        assert_eq!((row.drains, row.cart_takes), (1, 1));
        assert_eq!(row.acked, SyncBits::NEEDS);
        assert_eq!(order.get(7).unwrap().clock.tick_count, 1);
        assert!(out.iter().map(decode_body).any(
            |p| matches!(p, play::Clientbound::SetEntityLink(l) if l.source == 7 && l.dest == 3)
        ));
    }

    fn still(interval: u32) -> FixtureRow {
        let mut row = FixtureRow::new(ID, 9, entity_types::MARKER)
            .at([0.5, 64.0, 0.5])
            .custom("mymod:still", Some(General { range: 8, interval }));
        row.on_ground = true;
        row
    }

    fn still_motion(interval: u32, upto: u32) -> Vec<&'static str> {
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(still(interval));
        let mut kinds = Vec::new();
        for count in 0..=upto {
            if count % 7 == 3 {
                live(&mut fx).in_ticking_range = false;
                c.tick(&mut level, &mut fx);
                assert!(c.sent.is_empty(), "skipped pass at count {count}");
                assert_eq!(clock(&level, 7), count);
                live(&mut fx).in_ticking_range = true;
            }
            c.tick(&mut level, &mut fx);
            assert_eq!(clock(&level, 7), count + 1);
            let motion: Vec<&'static str> = c
                .sent
                .iter()
                .map(decode_body)
                .filter_map(|p| match p {
                    play::Clientbound::MoveEntityPos(_) => Some("pos"),
                    play::Clientbound::EntityPositionSync(_) => Some("sync"),
                    _ => None,
                })
                .collect();
            kinds.push(match motion.as_slice() {
                [] => "none",
                [kind] => *kind,
                other => panic!("count {count}: {other:?}"),
            });
        }
        kinds
    }

    // Hand-derived: a due pass counts one teleport delay; the 401st syncs, else every 60th sends a position.
    fn expected_still(interval: u32, count: u32) -> &'static str {
        if !count.is_multiple_of(interval) {
            "none"
        } else if count / interval + 1 == 401 {
            "sync"
        } else if count.is_multiple_of(60) {
            "pos"
        } else {
            "none"
        }
    }

    #[test]
    fn idle_still_advances_only_eligible_updates() {
        let every = still_motion(1, 401);
        let third = still_motion(3, 1201);
        for (interval, kinds) in [(1, &every), (3, &third)] {
            for (count, kind) in kinds.iter().enumerate() {
                assert_eq!(
                    *kind,
                    expected_still(interval, count as u32),
                    "interval {interval} count {count}"
                );
            }
        }
        for (count, kind) in [
            (0, "pos"),
            (59, "none"),
            (60, "pos"),
            (399, "none"),
            (400, "sync"),
            (401, "none"),
        ] {
            assert_eq!(every[count], kind, "interval 1 count {count}");
        }
        for (count, kind) in [
            (0, "pos"),
            (59, "none"),
            (60, "pos"),
            (399, "none"),
            (400, "none"),
            (401, "none"),
            (1197, "none"),
            (1200, "sync"),
            (1201, "none"),
        ] {
            assert_eq!(third[count], kind, "interval 3 count {count}");
        }
    }

    #[test]
    fn a_lead_tied_and_untied_reaches_the_clients() {
        let link = |out: &[play::Clientbound]| {
            out.iter().find_map(|p| match p {
                play::Clientbound::SetEntityLink(l) => Some((l.source, l.dest)),
                _ => None,
            })
        };
        let mut fx = one(zombie(0.0));
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        live(&mut fx).leash = Some(7);
        assert_eq!(link(&changes(&mut s, &mut fx)), Some((ID, 7)));
        assert_eq!(link(&changes(&mut s, &mut fx)), None);
        live(&mut fx).leash = None;
        assert_eq!(link(&changes(&mut s, &mut fx)), Some((ID, 0)));
    }

    fn broadcasts(
        row: &mut TrackedRow<PlayerBody>,
        fx: &mut TrackFixture,
    ) -> Vec<play::Clientbound> {
        let rest = LevelAtRest::assert_at_rest(0).expect("test at rest");
        let mut stream = Vec::new();
        send_row(row, fx, &rest, &mut stream);
        stream
            .into_iter()
            .filter_map(|output| match output {
                TrackOutput::Broadcast { packet, .. } => Some(packet),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_stepped_bounce_waits_for_the_next_interval_with_its_steps() {
        let mut row = zombie(0.0);
        row.stepped = true;
        let mut fx = one(row);
        let mut s = added(&mut fx);
        assert!(matches!(
            broadcasts(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
        let bounced = live(&mut fx);
        bounced.position[0] = 0.5;
        bounced.sync = SyncBits::POSITION;
        assert!(broadcasts(&mut s, &mut fx).is_empty());
        assert_eq!(seen(&fx, ID).acked, SyncBits::POSITION);
        assert_eq!(s.clock.tick_count, 2);
        assert!(broadcasts(&mut s, &mut fx).is_empty());
        live(&mut fx).position[0] = 0.75;
        let out = broadcasts(&mut s, &mut fx);
        assert!(
            matches!(
                &out[..],
                [play::Clientbound::MoveEntityPos(MoveEntityPos(m))]
                    if m.delta == Some(VecDelta::Stepped(vec![([2048, 0, 0], 1), ([1024, 0, 0], 2)]))
            ),
            "{out:?}"
        );
    }

    #[test]
    fn a_ground_flip_syncs_the_position() {
        let mut fx = one(zombie(0.0));
        let mut s = added(&mut fx);
        changes(&mut s, &mut fx);
        let jumped = live(&mut fx);
        jumped.on_ground = false;
        jumped.position[1] = 64.25;
        jumped.sync = SyncBits::NEEDS;
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::EntityPositionSync(_)]
        ));
        let still = live(&mut fx);
        still.position[1] = 64.5;
        still.sync = SyncBits::NEEDS;
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
    }

    #[test]
    fn a_dismount_syncs_the_position_once() {
        let mut fx = one(zombie(0.0));
        fx.riding.add(99, ID);
        let mut s = added(&mut fx);
        assert!(changes(&mut s, &mut fx).is_empty());
        fx.riding.clear();
        let off = live(&mut fx);
        off.position[0] = 0.25;
        off.sync = SyncBits::NEEDS;
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::EntityPositionSync(_)]
        ));
        let on = live(&mut fx);
        on.position[0] = 0.5;
        on.sync = SyncBits::NEEDS;
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityPos(_)]
        ));
    }

    #[test]
    fn a_riding_arrow_sends_its_rotation_only_when_turned() {
        let mut row = zombie(0.0);
        row.kind = entity_types::ARROW;
        let mut fx = one(row);
        fx.riding.add(99, ID);
        let mut s = added(&mut fx);
        assert!(changes(&mut s, &mut fx).is_empty());
        let turned = live(&mut fx);
        turned.yaw = 90.0;
        turned.sync = SyncBits::NEEDS;
        assert!(matches!(
            changes(&mut s, &mut fx)[..],
            [play::Clientbound::MoveEntityRot(_)]
        ));
    }

    #[test]
    fn a_velocity_whose_square_underflows_is_sent_as_a_stop() {
        let mut fx = one(zombie(0.0).moving([1.0e-4, 0.0, 0.0]));
        let mut s = added(&mut fx);
        live(&mut fx).velocity = [1.0e-200, 0.0, 0.0];
        let out = broadcasts(&mut s, &mut fx);
        assert!(
            matches!(
                &out[..],
                [
                    play::Clientbound::SetEntityMotion(v),
                    play::Clientbound::MoveEntityPos(_),
                ] if v.velocity == [1.0e-200, 0.0, 0.0]
            ),
            "{out:?}"
        );
    }

    #[test]
    fn an_unencodable_kind_is_never_admitted() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream: Vec<TrackOutput> = Vec::new();
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let mut fx = one(zombie(0.0));
        let mut view = TrackingView::at_rest(&mut order, &rest, &mut stream);
        assert!(!level.admit_k9(
            &mut view,
            key(ID),
            Delivery::Trackers,
            &mut fx,
            Audience::new(),
            0,
            |_, _| None,
        ));
        assert!(!order.contains(7));
        assert!(stream.is_empty());
    }

    fn pass_once(
        level: &mut Entities,
        order: &mut TrackOrder<PlayerBody>,
        fx: &mut TrackFixture,
        phase: TrackPhase,
        tracker: &mut Tracker,
        out: &mut Vec<super::super::Body>,
    ) -> Vec<play::Clientbound> {
        pass_in(level, order, fx, phase, None, tracker, out)
    }

    fn pass_in(
        level: &mut Entities,
        order: &mut TrackOrder<PlayerBody>,
        fx: &mut TrackFixture,
        phase: TrackPhase,
        loaded: Option<&sunrise_level::chunk_map::ChunkMap>,
        tracker: &mut Tracker,
        out: &mut Vec<super::super::Body>,
    ) -> Vec<play::Clientbound> {
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let mut stream: Vec<TrackOutput> = Vec::new();
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
            (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
        let viewer_meta = [(ConnIncarnation::from_u64(10).unwrap(), ViewerCaps::SUNRISE)];
        out.clear();
        let mut viewers = [test_viewer(1, true, false, &chunks, tracker, out)];
        level.run_k9_pass(
            order,
            &mut stream,
            &rest,
            fx,
            phase,
            loaded,
            &sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
            &mut viewers,
            &viewer_meta,
            None,
        );
        drop(viewers);
        out.iter().map(decode_body).collect()
    }

    fn admit_one(level: &mut Entities, order: &mut TrackOrder<PlayerBody>, fx: &mut TrackFixture) {
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let mut stream: Vec<TrackOutput> = Vec::new();
        let mut view = TrackingView::at_rest(order, &rest, &mut stream);
        assert!(level.admit_k9(
            &mut view,
            key(ID),
            Delivery::Trackers,
            fx,
            Audience::new(),
            0,
            |_, _| Some(99),
        ));
    }

    #[test]
    fn a_visibility_refresh_leaves_the_section_change_to_the_scheduled_send() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let mut fx = one(zombie(0.5).idle());
        admit_one(&mut level, &mut order, &mut fx);
        pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            &mut tracker,
            &mut out,
        );
        assert!(tracker.is_tracking(7));
        assert_eq!(order.get(7).unwrap().clock.tick_count, 0);
        live(&mut fx).position[0] = 20.5;
        let refreshed = pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::VisibilityOnly,
            &mut tracker,
            &mut out,
        );
        assert!(refreshed.is_empty(), "{refreshed:?}");
        let sent = pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            &mut tracker,
            &mut out,
        );
        assert!(
            matches!(&sent[..], [play::Clientbound::EntityPositionSync(p)] if p.id == ID),
            "{sent:?}"
        );
        assert_eq!(order.get(7).unwrap().clock.tick_count, 1);
        assert_eq!(seen(&fx, ID).drains, 1);
        let next = pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            &mut tracker,
            &mut out,
        );
        assert!(next.is_empty(), "{next:?}");
    }

    #[test]
    fn a_row_moving_into_an_inaccessible_section_is_retired_unsent_and_handed_back_to_park() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let admitted = crate::store::key::EntityKey::from_parts(3, 1);
        let mut fx = one(zombie(0.5).admitted(admitted));
        let mut loaded = sunrise_level::chunk_map::ChunkMap::default();
        loaded.insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
        admit_one(&mut level, &mut order, &mut fx);
        pass_in(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            Some(&loaded),
            &mut tracker,
            &mut out,
        );
        assert!(tracker.is_tracking(7));
        let drains = seen(&fx, ID).drains;
        live(&mut fx).position[0] = 20.5;
        let sent = pass_in(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            Some(&loaded),
            &mut tracker,
            &mut out,
        );
        assert!(
            matches!(&sent[..], [play::Clientbound::RemoveEntities(r)] if r.ids == [7]),
            "{sent:?}"
        );
        assert!(!order.contains(7));
        assert!(!tracker.is_tracking(7));
        assert_eq!(seen(&fx, ID).drains, drains);
        let mut parked = Vec::new();
        level.take_inaccessible(&mut parked);
        assert_eq!(parked, [(admitted, 7)]);
    }

    #[test]
    fn a_stale_generation_is_retired_without_reading_the_source() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let admitted = crate::store::key::EntityKey::from_parts(3, 1);
        let mut fx = one(zombie(0.5).admitted(admitted));
        admit_one(&mut level, &mut order, &mut fx);
        pass_once(
            &mut level,
            &mut order,
            &mut fx,
            TrackPhase::Scheduled,
            &mut tracker,
            &mut out,
        );
        assert!(tracker.is_tracking(7));
        let reads = |fx: &TrackFixture| {
            let row = seen(fx, ID);
            (row.facts_reads.get(), row.before_sync_calls, row.drains)
        };
        let before = reads(&fx);
        live(&mut fx).entity_key = Some(crate::store::key::EntityKey::from_parts(3, 2));
        let retired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pass_once(
                &mut level,
                &mut order,
                &mut fx,
                TrackPhase::Scheduled,
                &mut tracker,
                &mut out,
            )
        }));
        match &retired {
            Ok(_) => {
                if cfg!(debug_assertions) {
                    panic!("a stale row must trip the debug check");
                }
            }
            Err(panic) => {
                let message = panic.downcast_ref::<String>().map_or("", String::as_str);
                if !cfg!(debug_assertions) {
                    panic!("release must not panic: {message}");
                }
                assert!(
                    message.contains("stale tracked rows reached a K9 pass"),
                    "{message}"
                );
            }
        }
        assert_eq!(reads(&fx), before);
        assert!(!order.contains(7));
        assert!(!tracker.is_tracking(7));
        let sent: Vec<_> = out.iter().map(decode_body).collect();
        assert!(
            matches!(&sent[..], [play::Clientbound::RemoveEntities(r)] if r.ids == [7]),
            "{sent:?}"
        );
    }

    fn tick_from(
        level: &mut Entities,
        fx: &mut TrackFixture,
        tracker: &mut Tracker,
        out: &mut Vec<super::super::Body>,
        at: [f64; 3],
    ) -> Vec<play::Clientbound> {
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
            (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
        out.clear();
        let mut viewer = test_viewer(1, true, false, &chunks, tracker, out);
        viewer.position = at;
        level.tick(&fx.keys(), fx, &mut [viewer], None, |_, _| Some(100));
        out.iter()
            .map(decode_body)
            .filter(|p| !matches!(p, play::Clientbound::BundleDelimiter(_)))
            .collect()
    }

    #[test]
    fn a_player_whose_section_changed_is_stopped_after_the_sends() {
        let mut level = Entities::default();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let home = [0.5, 64.0, 0.5];
        let mut fx = one(zombie(0.5)).with(FixtureRow::new(1, 1, entity_types::PLAYER).at(home));
        tick_from(&mut level, &mut fx, &mut tracker, &mut out, home);
        assert!(tracker.is_tracking(7));
        let mob = live(&mut fx);
        mob.position[0] = 0.75;
        mob.sync = SyncBits::NEEDS;
        let away = [500.5, 64.0, 0.5];
        row_of(&mut fx, 1).position = away;
        let sent = tick_from(&mut level, &mut fx, &mut tracker, &mut out, away);
        assert!(
            matches!(
                &sent[..],
                [
                    play::Clientbound::MoveEntityPos(m),
                    play::Clientbound::RemoveEntities(r),
                ] if m.0.id == ID && r.ids == [ID]
            ),
            "{sent:?}"
        );
        assert!(!tracker.is_tracking(7));
    }

    const AREA: &[((i32, i32), i32)] = &[((0, 0), 10)];

    fn area_chunks() -> crate::fast_hash::FxHashSet<(i32, i32)> {
        (-10..=10)
            .flat_map(|x| (-10..=10).map(move |z| (x, z)))
            .collect()
    }

    /// A client viewing the level from another, through an area at chunk (0, 0) of radius 10.
    fn capped_view<'a>(
        chunks: &'a crate::fast_hash::FxHashSet<(i32, i32)>,
        tracker: &'a mut Tracker,
        out: &'a mut Vec<super::super::Body>,
    ) -> Viewer<'a> {
        let mut v = test_viewer(-1, true, false, chunks, tracker, out);
        v.position = [1.0e6, 64.0, 1.0e6];
        v.sources = Some(AREA);
        v
    }

    /// `MAX_ENTITIES` idle zombies with ids from 1, all in chunk (0, 0).
    fn a_full_view() -> TrackFixture {
        let mut fx = TrackFixture::new();
        for id in 1..=sunrise_protocol::viewed_levels::MAX_ENTITIES as i32 {
            fx.push(zombie_at(id, 8.5).idle());
        }
        fx
    }

    /// The spawns (`true`) and removals (`false`) a client was sent, by entity, in order.
    fn spawns_and_removals(out: &[super::super::Body]) -> Vec<(bool, i32)> {
        let mut seen = Vec::new();
        for packet in out.iter().map(decode_body) {
            match packet {
                play::Clientbound::AddEntity(add) => seen.push((true, add.id)),
                play::Clientbound::RemoveEntities(r) => {
                    seen.extend(r.ids.iter().map(|&id| (false, id)));
                }
                _ => {}
            }
        }
        seen
    }

    #[test]
    fn a_late_arrival_waits_for_a_capped_views_pass_while_removals_reach_every_viewer() {
        let max = sunrise_protocol::viewed_levels::MAX_ENTITIES;
        let mut level = Entities::default();
        let (view_chunks, local_chunks) = (area_chunks(), area_chunks());
        let (mut view_tracker, mut view_out) = (Tracker::default(), Vec::new());
        let (mut local_tracker, mut local_out) = (Tracker::default(), Vec::new());
        let mut fx = a_full_view();
        let keys = fx.keys();
        level.tick(
            &keys,
            &mut fx,
            &mut [
                capped_view(&view_chunks, &mut view_tracker, &mut view_out),
                test_viewer(
                    -2,
                    true,
                    false,
                    &local_chunks,
                    &mut local_tracker,
                    &mut local_out,
                ),
            ],
            None,
            |_, _| Some(100),
        );
        assert_eq!((view_tracker.len(), local_tracker.len()), (max, max));
        let gone = max as i32;
        fx.remove(gone);
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let mut order = level.standalone_order.take().expect("standalone order");
        assert!(
            TrackingView::at_rest(&mut order, &rest, &mut level.standalone_stream)
                .retire(gone as u32)
        );
        level.standalone_order = Some(order);
        fx.push(zombie_at(9001, 8.5).idle());
        fx.push(zombie_at(9002, 8.5).idle());
        view_out.clear();
        local_out.clear();
        level.pair_after_tick(
            &[key(9001), key(9002)],
            &mut fx,
            &sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
            &mut [
                capped_view(&view_chunks, &mut view_tracker, &mut view_out),
                test_viewer(
                    -2,
                    true,
                    false,
                    &local_chunks,
                    &mut local_tracker,
                    &mut local_out,
                ),
            ],
            None,
            |_, _| Some(100),
        );
        assert_eq!(spawns_and_removals(&view_out), [(false, gone)]);
        assert_eq!(
            spawns_and_removals(&local_out),
            [(false, gone), (true, 9001), (true, 9002)]
        );
        assert_eq!(view_tracker.len(), max - 1);
        view_out.clear();
        local_out.clear();
        let keys = fx.keys();
        level.tick(
            &keys,
            &mut fx,
            &mut [
                capped_view(&view_chunks, &mut view_tracker, &mut view_out),
                test_viewer(
                    -2,
                    true,
                    false,
                    &local_chunks,
                    &mut local_tracker,
                    &mut local_out,
                ),
            ],
            None,
            |_, _| Some(100),
        );
        let started = spawns_and_removals(&view_out);
        assert!(matches!(&started[..], [(true, 9001 | 9002)]), "{started:?}");
        assert_eq!(view_tracker.len(), max);
        assert!(spawns_and_removals(&local_out).is_empty());
    }

    #[test]
    fn a_view_at_its_cap_frees_a_slot_before_a_start_takes_it() {
        let max = sunrise_protocol::viewed_levels::MAX_ENTITIES;
        let mut level = Entities::default();
        let chunks = area_chunks();
        let (mut tracker, mut out) = (Tracker::default(), Vec::new());
        let mut fx = a_full_view();
        fx.push(zombie_at(max as i32 + 1, 8.5).idle());
        let mut pass = |level: &mut Entities, fx: &mut TrackFixture, tracker: &mut Tracker| {
            out.clear();
            let keys = fx.keys();
            let mut viewers = [capped_view(&chunks, tracker, &mut out)];
            level.tick(&keys, fx, &mut viewers, None, |_, _| Some(100));
            spawns_and_removals(&out)
        };
        pass(&mut level, &mut fx, &mut tracker);
        assert_eq!(tracker.len(), max);
        let waiting = (1..=max as i32 + 1)
            .find(|&id| !tracker.is_tracking(id))
            .expect("one zombie past the cap");
        let leaving = if waiting == 1 { 2 } else { 1 };
        row_of(&mut fx, leaving).position[0] = 40.0 * 16.0 + 8.5;
        let sent = pass(&mut level, &mut fx, &mut tracker);
        assert_eq!(sent, [(false, leaving), (true, waiting)]);
        let mut count = max;
        for &(spawn, _) in &sent {
            count = if spawn { count + 1 } else { count - 1 };
            assert!(count <= max, "{sent:?}");
        }
        assert!(tracker.is_tracking(waiting) && !tracker.is_tracking(leaving));
        assert_eq!(tracker.len(), max);
    }

    struct Client {
        chunks: crate::fast_hash::FxHashSet<(i32, i32)>,
        tracker: Tracker,
        sent: Vec<super::super::Body>,
    }

    impl Client {
        fn new() -> Self {
            Self {
                chunks: (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect(),
                tracker: Tracker::default(),
                sent: Vec::new(),
            }
        }

        fn tick(&mut self, level: &mut Entities, fx: &mut TrackFixture) {
            self.sent.clear();
            let mut viewers = [test_viewer(
                1,
                true,
                false,
                &self.chunks,
                &mut self.tracker,
                &mut self.sent,
            )];
            level.tick(&fx.keys(), fx, &mut viewers, None, |_, _| Some(100));
        }
    }

    #[test]
    fn a_client_loses_what_leaves_range_or_the_level() {
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(zombie(0.0));
        c.tick(&mut level, &mut fx);
        assert!(c.tracker.is_tracking(7));
        live(&mut fx).position[0] = 200.0;
        c.tick(&mut level, &mut fx);
        assert!(!c.tracker.is_tracking(7));
        live(&mut fx).position[0] = 0.0;
        c.tick(&mut level, &mut fx);
        fx.remove(ID);
        c.tick(&mut level, &mut fx);
        assert!(!c.tracker.is_tracking(7));
        assert!(level.is_empty());
    }

    #[test]
    fn pairing_and_unpairing_are_kept_for_the_game() {
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(zombie(0.0));
        c.tick(&mut level, &mut fx);
        let events = c.tracker.take_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].start && events[0].entity == 7);
        assert_eq!(&*events[0].tracked.kind, "minecraft:zombie");
        fx.remove(ID);
        c.tick(&mut level, &mut fx);
        let events = c.tracker.take_events();
        assert!(
            matches!(&events[..], [e] if !e.start && e.entity == 7),
            "{events:?}"
        );
    }

    #[cfg(not(feature = "tracker-send-bench"))]
    #[test]
    fn a_quiet_pass_over_a_settled_fixture_allocates_nothing() {
        let mut level = Entities::default();
        let (mut sunrise, mut vanilla) = (Client::new(), Client::new());
        let mut fx = TrackFixture::new();
        for id in 10..34 {
            fx.push(zombie_at(id, f64::from(id % 6)).idle());
        }
        let keys = fx.keys();
        let mut pass = |level: &mut Entities, sunrise: &mut Client, vanilla: &mut Client| {
            sunrise.sent.clear();
            vanilla.sent.clear();
            let mut viewers = [
                test_viewer(
                    1,
                    true,
                    false,
                    &sunrise.chunks,
                    &mut sunrise.tracker,
                    &mut sunrise.sent,
                ),
                test_viewer(
                    2,
                    false,
                    false,
                    &vanilla.chunks,
                    &mut vanilla.tracker,
                    &mut vanilla.sent,
                ),
            ];
            level.tick(&keys, &mut fx, &mut viewers, None, |_, _| Some(100));
        };
        for _ in 0..4 {
            pass(&mut level, &mut sunrise, &mut vanilla);
        }
        assert_eq!((sunrise.tracker.len(), vanilla.tracker.len()), (24, 24));
        sunrise.tracker.take_events();
        vanilla.tracker.take_events();
        let ((), counts) = sunrise_threads::allocation_probe::measure(|| {
            for _ in 0..32 {
                pass(&mut level, &mut sunrise, &mut vanilla);
            }
        });
        assert_eq!(counts.calls, 0, "{counts:?}");
        assert!(sunrise.sent.is_empty() && vanilla.sent.is_empty());
        assert!(sunrise.tracker.take_events().is_empty());
        assert!(vanilla.tracker.take_events().is_empty());
        assert_eq!(
            (sunrise.tracker.len(), vanilla.tracker.len(), level.len()),
            (24, 24, 24)
        );
    }

    #[test]
    fn drained_dirty_tracks_only_entities_that_ran_send_dirty() {
        let mut level = Entities::default();
        let mut c = Client::new();
        let mut fx = one(zombie(0.0));
        live(&mut fx).dirty_data = vec![float_entry(9, 10.0)];
        c.tick(&mut level, &mut fx);
        assert_eq!(level.drained_dirty(), &[7]);
        let row = seen(&fx, ID);
        assert_eq!((row.drains, row.acked), (1, SyncBits::EMPTY));
        assert!(row.dirty_data.is_empty());

        let row = live(&mut fx);
        row.in_ticking_range = false;
        row.leash = Some(1);
        c.tick(&mut level, &mut fx);
        assert!(level.drained_dirty().is_empty());
        assert_eq!(seen(&fx, ID).drains, 1);
        assert!(c.sent.iter().map(decode_body).any(
            |p| matches!(p, play::Clientbound::SetEntityLink(l) if l.source == 7 && l.dest == 1)
        ));

        live(&mut fx).dirty_data = vec![float_entry(9, 10.0)];
        c.tick(&mut level, &mut fx);
        assert!(level.drained_dirty().is_empty());
        let row = seen(&fx, ID);
        assert_eq!((row.drains, row.dirty_data.len()), (1, 1));

        live(&mut fx).sync = SyncBits::NEEDS;
        c.tick(&mut level, &mut fx);
        assert_eq!(level.drained_dirty(), &[7]);
        assert_eq!(level.take_drained_dirty(), vec![7]);
        let row = seen(&fx, ID);
        assert_eq!((row.drains, row.acked), (2, SyncBits::NEEDS));
        assert_eq!(row.sync, SyncBits::EMPTY);
        assert!(row.dirty_data.is_empty());

        let row = live(&mut fx);
        row.in_ticking_range = true;
        row.dirty_data = vec![float_entry(9, 10.0)];
        c.tick(&mut level, &mut fx);
        assert_eq!(level.drained_dirty(), &[7]);
        assert_eq!(level.take_drained_dirty(), vec![7]);
        assert!(level.drained_dirty().is_empty());
        assert_eq!(seen(&fx, ID).drains, 3);

        c.tick(&mut level, &mut fx);
        assert!(level.drained_dirty().is_empty());
        assert_eq!(seen(&fx, ID).drains, 4);
    }

    #[test]
    fn vanilla_projection_omits_empty_entity_data_packet() {
        let mod_particle = DataEntry {
            index: 10,
            serializer: serializer::PARTICLE,
            value: Value::Particle(sunrise_protocol::entity_data::Particle {
                id: sunrise_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(sunrise_protocol::entity_data::ParticleData::Mod {
                    name: "test:spark".into(),
                    options: Vec::new(),
                }),
            }),
        };
        let only_mod = TrackOutput::DirtyData {
            id: 7,
            to: Audience::new(),
            entries: vec![mod_particle.clone()],
        };
        assert_eq!(
            encode_output_for_caps(&only_mod, ViewerCaps::SUNRISE).len(),
            1
        );
        assert!(encode_output_for_caps(&only_mod, ViewerCaps::VANILLA).is_empty());

        let health = float_entry(9, 12.0);
        let mixed = TrackOutput::DirtyData {
            id: 7,
            to: Audience::new(),
            entries: vec![health.clone(), mod_particle],
        };
        assert_eq!(encode_output_for_caps(&mixed, ViewerCaps::SUNRISE).len(), 1);
        let vanilla = encode_output_for_caps(&mixed, ViewerCaps::VANILLA);
        assert_eq!(vanilla.len(), 1);
        assert!(matches!(
            decode_bytes(&vanilla[0]),
            play::Clientbound::SetEntityData(d) if d.id == 7 && d.values == vec![health.to_wire()]
        ));
    }

    #[test]
    fn player_receives_own_dirty_data_and_buffered_attributes() {
        let mut level = Entities::default();
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> =
            (-4..4).flat_map(|x| (-4..4).map(move |z| (x, z))).collect();
        let mut own_tracker = Tracker::default();
        let mut other_tracker = Tracker::default();
        let mut remote_tracker = Tracker::default();
        let sources: &[((i32, i32), i32)] = &[((0, 0), 4)];
        let mut player = FixtureRow::new(1, 1, entity_types::PLAYER).at([0.0, 64.0, 0.0]);
        player.on_ground = true;
        let mut fx = one(player);
        let mut step = |level: &mut Entities,
                        fx: &mut TrackFixture|
         -> (
            Vec<play::Clientbound>,
            Vec<play::Clientbound>,
            Vec<play::Clientbound>,
        ) {
            let mut own_out = Vec::new();
            let mut other_out = Vec::new();
            let mut remote_out = Vec::new();
            let mut viewers = [
                test_viewer(1, true, false, &chunks, &mut own_tracker, &mut own_out),
                test_viewer(2, true, false, &chunks, &mut other_tracker, &mut other_out),
                Viewer {
                    sources: Some(sources),
                    ..test_viewer(
                        1,
                        true,
                        false,
                        &chunks,
                        &mut remote_tracker,
                        &mut remote_out,
                    )
                },
            ];
            level.tick(&fx.keys(), fx, &mut viewers, None, |_, _| Some(100));
            (
                own_out.iter().map(decode_body).collect(),
                other_out.iter().map(decode_body).collect(),
                remote_out.iter().map(decode_body).collect(),
            )
        };

        let (own, _, remote) = step(&mut level, &mut fx);
        assert!(own.is_empty());
        assert!(remote.is_empty());
        assert_eq!(seen(&fx, 1).drains, 1);

        let health = float_entry(9, 15.0);
        let moved = row_of(&mut fx, 1);
        moved.position[0] = 0.25;
        moved.head_yaw = 45.0;
        moved.dirty_data = vec![health.clone()];
        let (own, other, remote) = step(&mut level, &mut fx);
        assert!(matches!(
            &own[..],
            [play::Clientbound::SetEntityData(d)] if d.id == 1 && d.values == vec![health.to_wire()]
        ));
        assert!(
            other
                .iter()
                .any(|p| matches!(p, play::Clientbound::SetEntityData(d) if d.id == 1))
        );
        assert!(
            other
                .iter()
                .any(|p| matches!(p, play::Clientbound::MoveEntityPos(_)))
        );
        assert!(remote.is_empty());
        assert_eq!(level.drained_dirty(), &[1]);
        assert_eq!(seen(&fx, 1).drains, 2);

        let (own, other, _) = step(&mut level, &mut fx);
        assert!(own.is_empty());
        assert!(other.is_empty());
        assert_eq!(seen(&fx, 1).drains, 3);

        row_of(&mut fx, 1).dirty_attributes = vec![speed(0.15)];
        let (own, other, _) = step(&mut level, &mut fx);
        assert!(own.is_empty());
        assert!(other.is_empty());
        let pending = seen(&fx, 1);
        assert_eq!(pending.drains, 3);
        assert_eq!(pending.dirty_attributes, vec![speed(0.15)]);

        row_of(&mut fx, 1).dirty_attributes = vec![speed(0.2)];
        let (own, other, remote) = step(&mut level, &mut fx);
        assert!(matches!(
            &own[..],
            [play::Clientbound::UpdateAttributes(p)] if p.id == 1 && p.values == vec![speed(0.2)]
        ));
        assert!(matches!(
            &other[..],
            [play::Clientbound::UpdateAttributes(p)] if p.id == 1 && p.values == vec![speed(0.2)]
        ));
        assert!(remote.is_empty());
        let drained = seen(&fx, 1);
        assert_eq!(drained.drains, 4);
        assert!(drained.dirty_attributes.is_empty());
        assert!(level.drained_dirty().is_empty());

        let pushed = row_of(&mut fx, 1);
        pushed.velocity = [0.5, 0.25, 0.0];
        pushed.sync = SyncBits::VELOCITY;
        let (own, other, remote) = step(&mut level, &mut fx);
        // Vec3.LP_STREAM_CODEC quantizes [0.5, 0.25, 0.0] to 15 bits per axis on the wire.
        let wire = [0.5000305194408838, 0.2500152597204419, 0.0];
        assert!(matches!(
            &own[..],
            [play::Clientbound::SetEntityMotion(m)] if m.id == 1 && m.velocity == wire
        ));
        assert!(matches!(
            &other[..],
            [play::Clientbound::SetEntityMotion(m)] if m.id == 1 && m.velocity == wire
        ));
        assert!(remote.is_empty());
        let acked = seen(&fx, 1);
        assert_eq!(acked.acked, SyncBits::VELOCITY);
        assert_eq!(acked.sync, SyncBits::EMPTY);
        assert_eq!(acked.drains, 4);
    }

    #[test]
    fn k9_admit_dirty_mixed_caps_and_retire_flow_through_track_order() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream: Vec<TrackOutput> = Vec::new();
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let codec_context = sunrise_mod_runtime::attachments::SharedCodecContext::empty();
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        let mut sunrise_tracker = Tracker::default();
        let mut vanilla_tracker = Tracker::default();
        let mut sunrise_out = Vec::new();
        let mut vanilla_out = Vec::new();
        let viewer_meta = [
            (ConnIncarnation::from_u64(10).unwrap(), ViewerCaps::SUNRISE),
            (ConnIncarnation::from_u64(20).unwrap(), ViewerCaps::VANILLA),
        ];
        let mut fx = one(zombie_at(42, 0.0));
        {
            let mut view = TrackingView::at_rest(&mut order, &rest, &mut stream);
            assert!(level.admit_k9(
                &mut view,
                key(42),
                Delivery::Trackers,
                &mut fx,
                Audience::new(),
                0,
                |_, _| Some(99),
            ));
        }
        assert!(order.contains(42));
        {
            let mut viewers = [
                test_viewer(
                    1,
                    true,
                    true,
                    &chunks,
                    &mut sunrise_tracker,
                    &mut sunrise_out,
                ),
                test_viewer(
                    2,
                    false,
                    true,
                    &chunks,
                    &mut vanilla_tracker,
                    &mut vanilla_out,
                ),
            ];
            level.run_k9_pass(
                &mut order,
                &mut stream,
                &rest,
                &mut fx,
                TrackPhase::Scheduled,
                None,
                &codec_context,
                &mut viewers,
                &viewer_meta,
                None,
            );
        }
        assert!(sunrise_tracker.is_tracking(42));
        assert!(vanilla_tracker.is_tracking(42));
        assert_eq!(order.get(42).unwrap().seen_by().len(), 2);
        assert_eq!(seen(&fx, 42).drains, 1);
        sunrise_out.clear();
        vanilla_out.clear();
        let mod_particle = DataEntry {
            index: 12,
            serializer: serializer::PARTICLE,
            value: Value::Particle(sunrise_protocol::entity_data::Particle {
                id: sunrise_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(sunrise_protocol::entity_data::ParticleData::Mod {
                    name: "test:spark".into(),
                    options: Vec::new(),
                }),
            }),
        };
        let health = float_entry(9, 15.0);
        let dirty = row_of(&mut fx, 42);
        dirty.dirty_data = vec![mod_particle.clone(), health.clone()];
        dirty.non_default = vec![mod_particle, health.clone()];
        {
            let mut viewers = [
                test_viewer(
                    1,
                    true,
                    false,
                    &chunks,
                    &mut sunrise_tracker,
                    &mut sunrise_out,
                ),
                test_viewer(
                    2,
                    false,
                    false,
                    &chunks,
                    &mut vanilla_tracker,
                    &mut vanilla_out,
                ),
            ];
            level.run_k9_pass(
                &mut order,
                &mut stream,
                &rest,
                &mut fx,
                TrackPhase::Scheduled,
                None,
                &codec_context,
                &mut viewers,
                &viewer_meta,
                None,
            );
        }
        let decode_all = |bodies: &[super::super::Body]| -> Vec<play::Clientbound> {
            bodies.iter().map(decode_body).collect()
        };
        let sunrise_pkts = decode_all(&sunrise_out);
        let vanilla_pkts = decode_all(&vanilla_out);
        let sunrise_data = data_packets(&sunrise_pkts);
        let vanilla_data = data_packets(&vanilla_pkts);
        assert!(
            matches!(sunrise_data.as_slice(), [d] if d.id == 42 && d.values.len() == 2),
            "unexpected sunrise packets: {sunrise_pkts:?}"
        );
        assert!(
            matches!(vanilla_data.as_slice(), [d] if d.id == 42 && d.values == vec![health.to_wire()]),
            "unexpected vanilla packets: {vanilla_pkts:?}"
        );
        assert_eq!(level.drained_dirty(), &[42]);
        assert_eq!(seen(&fx, 42).drains, 2);
        sunrise_out.clear();
        vanilla_out.clear();
        {
            let mut view = TrackingView::at_rest(&mut order, &rest, &mut stream);
            assert!(level.retire_k9(&mut view, 42));
        }
        assert!(!order.contains(42));
        assert_eq!(order.drain_retired().collect::<Vec<_>>(), vec![42]);
        {
            let mut viewers = [
                test_viewer(
                    1,
                    true,
                    false,
                    &chunks,
                    &mut sunrise_tracker,
                    &mut sunrise_out,
                ),
                test_viewer(
                    2,
                    false,
                    false,
                    &chunks,
                    &mut vanilla_tracker,
                    &mut vanilla_out,
                ),
            ];
            level.deliver_outputs_to_viewers(
                &mut stream,
                &codec_context,
                &mut viewers,
                &viewer_meta,
                None,
            );
        }
        assert!(!sunrise_tracker.is_tracking(42));
        assert!(!vanilla_tracker.is_tracking(42));
        assert!(matches!(
            decode_all(&sunrise_out).as_slice(),
            [play::Clientbound::RemoveEntities(r)] if r.ids == [42]
        ));
        assert!(matches!(
            decode_all(&vanilla_out).as_slice(),
            [play::Clientbound::RemoveEntities(r)] if r.ids == [42]
        ));
    }

    #[test]
    fn retired_and_reused_id_delivers_captured_incarnation_without_map_lookup() {
        let mut level = Entities::default();
        let mut order: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream: Vec<TrackOutput> = Vec::new();
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let codec_context = sunrise_mod_runtime::attachments::SharedCodecContext::empty();
        let viewer_conn = ConnIncarnation::from_u64(10).unwrap();
        let audience = Audience::single(viewer_conn, ViewerCaps::SUNRISE);
        let mut first = FixtureRow::new(50, 1001, entity_types::MARKER)
            .at([1.5, 64.0, 2.5])
            .custom(
                "mymod:first",
                Some(General {
                    range: 8,
                    interval: 3,
                }),
            );
        first.yaw = 30.0;
        first.pitch = -15.0;
        let second = FixtureRow::new(50, 2002, entity_types::ZOMBIE).at([4.5, 64.0, 5.5]);
        let mut fx = one(first);
        {
            let mut view = TrackingView::at_rest(&mut order, &rest, &mut stream);
            assert!(level.admit_k9(
                &mut view,
                key(50),
                Delivery::Trackers,
                &mut fx,
                audience.clone(),
                0,
                |_, _| Some(99),
            ));
            assert!(level.retire_k9(&mut view, 50));
            fx.push(second);
            assert!(level.admit_k9(
                &mut view,
                key(50),
                Delivery::Trackers,
                &mut fx,
                audience,
                0,
                |_, _| Some(99),
            ));
        }
        let chunks: crate::fast_hash::FxHashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        let mut tracker = Tracker::default();
        let mut out = Vec::new();
        let viewer_meta = [(viewer_conn, ViewerCaps::SUNRISE)];
        let mut viewers = [test_viewer(1, true, false, &chunks, &mut tracker, &mut out)];
        level.deliver_outputs_to_viewers(
            &mut stream,
            &codec_context,
            &mut viewers,
            &viewer_meta,
            None,
        );
        drop(viewers);
        let events = tracker.take_events();
        assert_eq!(events.len(), 3, "{events:?}");
        assert!(events[0].start && events[0].tracked.uuid == 1001);
        assert_eq!(&*events[0].tracked.kind, "mymod:first");
        assert!(!events[1].start && events[1].tracked.uuid == 1001);
        assert!(events[2].start && events[2].tracked.uuid == 2002);
        assert_eq!(&*events[2].tracked.kind, "minecraft:zombie");
        let packets: Vec<_> = out.iter().map(decode_body).collect();
        assert!(packets.iter().any(|p| matches!(
            p,
            play::Clientbound::CustomPayload(c)
                if c.channel == general_entity::CHANNEL
                    && matches!(
                        general_entity::decode(&c.data).unwrap(),
                        general_entity::Message::Spawn {
                            id: 50,
                            uuid: 1001,
                            rotation,
                            ..
                        } if rotation == [30.0, -15.0]
                    )
        )));
        assert!(
            packets.iter().any(
                |p| matches!(p, play::Clientbound::AddEntity(a) if a.id == 50 && a.uuid == 2002)
            )
        );
    }

    #[test]
    fn transient_order_seed_and_write_back_preserves_fastutil_order_and_excluded_rows() {
        let mut level = Entities::default();
        let mut prior: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut stream: Vec<TrackOutput> = Vec::new();
        let rest = LevelAtRest::assert_at_rest(0).expect("at rest");
        let mut fx = TrackFixture::new();
        {
            let mut view = TrackingView::at_rest(&mut prior, &rest, &mut stream);
            for id in [10i32, 20, 30] {
                fx.push(zombie_at(id, f64::from(id)));
                assert!(level.admit_k9(
                    &mut view,
                    key(id),
                    Delivery::Trackers,
                    &mut fx,
                    Audience::new(),
                    0,
                    |_, _| Some(100),
                ));
            }
        }
        let before_order: Vec<u32> = prior.iter().map(|(id, _)| id).collect();
        let conn = ConnIncarnation::from_u64(5).unwrap();
        let mut transient: TrackOrder<PlayerBody> = TrackOrder::new();
        let mut perm = Vec::new();
        seed_transient_order(
            &prior,
            &mut transient,
            false,
            |id| {
                (id == 20).then_some((
                    TrackKey::Entity(TrackTag { id }),
                    Delivery::TrackersAndSelf(conn),
                ))
            },
            |_| Audience::new(),
            &mut perm,
        );
        assert_eq!(perm, vec![20]);
        assert_eq!(transient.len(), 1);
        transient.get_mut(20).unwrap().clock.tick_count = 7;
        fx.push(zombie_at(40, 40.0));
        {
            let mut view = TrackingView::at_rest(&mut transient, &rest, &mut stream);
            assert!(level.admit_k9(
                &mut view,
                key(40),
                Delivery::Trackers,
                &mut fx,
                Audience::new(),
                0,
                |_, _| Some(100),
            ));
        }
        write_back_transient_order(&mut prior, &mut transient, &perm);
        assert_eq!(prior.len(), 4);
        assert_eq!(prior.get(20).unwrap().clock.tick_count, 7);
        assert_eq!(
            prior.get(20).unwrap().delivery,
            Delivery::TrackersAndSelf(conn)
        );
        assert!(prior.contains(10) && prior.contains(30) && prior.contains(40));
        let kept_order: Vec<u32> = prior
            .iter()
            .map(|(id, _)| id)
            .filter(|id| *id != 40)
            .collect();
        assert_eq!(kept_order, before_order);
    }
}
