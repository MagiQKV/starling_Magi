//! A native mod's general rows as a Sunrise client sees them (#792, stage 5): the server's
//! `sunrise:general_entity` spawn adds one immediately, the vanilla packets keyed by its network
//! id move and remove it as they do any tracked entity, and its declared fields are its synced
//! attachments (`Remote::attachments`). Initial non-empty synced attachments arrive atomically
//! with the spawn inside a `BundleDelimiter` pairing bundle (`ServerEntity.addPairing` +
//! `ClientPacketListener.handleBundlePacket`, matching NeoForge `AttachmentSync`). Render
//! extraction retains the published generation, not the live synced holder. The row's behaviour
//! is the server's.
use super::Remote;
#[cfg(feature = "client")]
use crate::game::client_side::replicas::ReplicaColumn;
use indexmap::IndexMap;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_game_data::text::Text;
use sunrise_gameplay_common::game::general::general_type_catalog;
use sunrise_gameplay_common::game::side_ops::mobs_rest::MobsRestSideGameExt as _;
use sunrise_mod_runtime::attachments::{Attachments, Holder};
use sunrise_protocol::general_entity::{self, Message};
use sunrise_sim::store::occupant::ClientOccupant;
use sunrise_world::stepped_interpolation::PosRot;

/// One general row the server shows the window.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteGeneral {
    /// The client's frozen catalog slot for the row's type.
    pub type_slot: usize,
    pub uuid: u128,
    pub position: [f64; 3],
    /// Where it was when the last client tick began, for a frame's partial tick.
    pub previous: [f64; 3],
    /// Yaw, then pitch, in degrees.
    pub rotation: [f32; 2],
    pub previous_rotation: [f32; 2],
    /// Client ticks since the spawn: `Entity.tickCount`, which wraps as Java's `int` does
    /// (read as `i32`).
    pub age: u32,
    /// `Entity.DATA_CUSTOM_NAME`, as `SetEntityData` entry 2 last set it.
    pub custom_name: Option<Text>,
    /// `Entity.DATA_CUSTOM_NAME_VISIBLE`, as `SetEntityData` entry 3 last set it.
    pub custom_name_visible: bool,
    /// `Entity.DATA_NO_GRAVITY`, as `SetEntityData` entry 5 last set it.
    pub no_gravity: bool,
    /// Frozen synced fields, initialized on spawn and rebuilt at each attachment sync boundary.
    pub render_attachments: mod_api::EntityRenderAttachments,
}

impl RemoteGeneral {
    pub(in crate::game) fn bounds(&self) -> Aabb {
        let [x, y, z] = self.position;
        general_type_catalog().bounds(self.type_slot, Vec3::new(x, y, z))
    }

    pub(in crate::game) fn kind(&self) -> &'static str {
        general_type_catalog().key(self.type_slot)
    }
}

/// The rows the server shows the window, by network id, and the warnings already given.
#[derive(Default)]
pub struct RemoteGenerals {
    /// Client entity lookup order: inserts append; removing one keeps the others in order.
    pub rows: IndexMap<i32, RemoteGeneral>,
    /// Type keys this client's catalog does not hold, each warned about once.
    pub(in crate::game) unknown: sunrise_core::fast_hash::FxHashSet<String>, // LOOKUP
    /// Whether a spawn for an id already held was refused before, warned about once.
    pub(in crate::game) duplicate: bool,
    // Reuse the parent-before-child placement order while the window ticks.
    pub(in crate::game) riders: Vec<(usize, i32, u32, usize)>,
}

impl Remote {
    /// Discard the synced attachment mirror.
    pub(in crate::game) fn clear_attachments(&mut self) {
        self.attachments.clear();
    }
}

/// One client tick of the rows: `setOldPosAndRot`, then a step of `InterpolationHandler`.
pub(in crate::game) fn tick_remote_general_in_store(
    rows: &mut IndexMap<i32, RemoteGeneral>,
    replicas: &mut crate::game::client_side::replicas::ReplicaRegistry,
    mut replica_store: Option<&mut sunrise_sim::store::entity_store::EntityStore<ClientOccupant>>,
    mut moved: impl FnMut(u32, [f64; 3]),
) {
    for (&id, row) in rows.iter_mut() {
        row.previous = row.position;
        row.previous_rotation = row.rotation;
        row.age = row.age.wrapping_add(1);
        let Some(key) = replicas.key_by_wire_i32(id) else {
            continue;
        };
        let Some(linear) = replicas
            .live_pose_mut(key)
            .and_then(|pose| pose.linear.as_mut())
        else {
            continue;
        };
        let entity = PosRot {
            position: row.position,
            yaw: row.rotation[0],
            pitch: row.rotation[1],
        };
        if let Some(at) = linear.step(entity, |_| true) {
            let yaw = at.yaw % 360.0;
            let pitch = super::motion::clamp_pitch(at.pitch);
            row.position = at.position;
            row.rotation = [yaw, pitch];
            moved(id as u32, at.position);
            if let Some(store) = replica_store.as_deref_mut() {
                let mut edit = store.edit();
                edit.set_position(
                    ClientOccupant(key),
                    Vec3::new(at.position[0], at.position[1], at.position[2]),
                );
                if let Some((mut live, _)) = edit.turn_view(key) {
                    live.set_rotation(yaw, pitch);
                }
            }
        }
    }
}

#[cfg(test)]
pub(in crate::game) fn tick_remote_general(
    rows: &mut IndexMap<i32, RemoteGeneral>,
    replicas: &mut crate::game::client_side::replicas::ReplicaRegistry,
) {
    tick_remote_general_in_store(rows, replicas, None, |_, _| {});
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// One client tick of a mod's general rows; a row that moved is refiled in its pick section.
    pub(in crate::game) fn tick_remote_general_rows(&mut self) {
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        let sections = &self.client.client_pick.sections;
        tick_remote_general_in_store(
            &mut r.general.rows,
            &mut self.client.replicas,
            Some(&mut self.client.replica_store),
            |id, to| sections.borrow_mut().move_id(id, to),
        );
    }
    /// The server removed general row `id` from the window.
    pub(in crate::game::client_side) fn forget_remote_general(r: &mut Remote, id: i32) {
        r.general.rows.shift_remove(&id);
    }
    /// A `sunrise:general_entity` payload the server sent the window.
    pub(in crate::game) fn remote_general_entity(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        data: &[u8],
    ) {
        let message = match general_entity::decode(data) {
            Ok(message) => message,
            Err(e) => return log::debug!("Sunrise: a bad general entity spawn: {e}"),
        };
        let Message::Spawn {
            id,
            uuid,
            type_key,
            position,
            rotation,
            velocity: _,
        } = message;
        // Both sides froze the same declarations (general types come from both-side
        // packages): a key this client lacks comes from a server that does not match it.
        let Some(type_slot) = general_type_catalog().slot(&type_key) else {
            if let Some(r) = self.client.remote.as_mut()
                && r.general.unknown.insert(type_key.clone())
            {
                log::warn!(
                    "Sunrise: the server sent general entity type {type_key}, not installed here"
                );
            }
            return;
        };
        let codec_context =
            sunrise_gameplay_common::game::side_ops::modapi::ModapiSideGameExt::side_attachment_codec_context(
                self, lp,
            );
        let Some(r) = self.client.remote.as_mut() else {
            return;
        };
        if r.general.rows.contains_key(&id) {
            if !std::mem::replace(&mut r.general.duplicate, true) {
                log::warn!("Sunrise: the server sent general entity {id} twice; the first stays");
            }
            return;
        }
        let render_attachments = match u32::try_from(id)
            .ok()
            .and_then(|id| r.attachments.get(&Holder::Entity(id)))
        {
            Some(existing) => {
                mod_api::__private::game::capture_entity_render_attachments_with_context(
                    existing,
                    codec_context,
                )
            }
            None => mod_api::__private::game::capture_entity_render_attachments_with_context(
                &Attachments::default(),
                codec_context,
            ),
        };
        let row = RemoteGeneral::new(type_slot, uuid, position, rotation, render_attachments);
        // Tracked: the id-keyed move, position sync, teleport and removal handlers apply.
        // Snapshot any old emitter body before publishing this new row.
        let key = self.spawn_entity_with_uuid(
            lp,
            id,
            sunrise_sim::lan::playerdata::uuid_ints(uuid),
            &type_key,
            position,
            [rotation[0], rotation[1], rotation[0]],
        );
        if let Some(r) = self.client.remote.as_mut() {
            if let Some(key) = key {
                if let Err(err) = self
                    .client
                    .replicas
                    .finish_placement(key, ReplicaColumn::General)
                {
                    log::warn!(
                        "Sunrise: failed to finish placement for general entity {id} ({type_key}): {err}"
                    );
                    return;
                }
                r.general.rows.insert(id, row);
                if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                    pose.linear = None;
                }
            } else {
                r.general.rows.insert(id, row);
            }
        }
        self.pick_section_sync_id(lp, id as u32);
    }

    /// `ClientLevel.tickPassenger` for general rows, seating a nested general vehicle before its passengers.
    pub(in crate::game) fn position_remote_general_passengers(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mob_backed: bool,
    ) {
        let Some(remote) = self.client.remote.as_mut() else {
            return;
        };
        if remote.general.rows.is_empty() {
            return;
        }
        let mut riders = std::mem::take(&mut remote.general.riders);
        riders.clear();
        let client = &self.client;
        let graph = client.replica_store.view().riding();
        let mobs = &lp.common.lv.bodies.mobs;
        if let Some(remote) = client.remote.as_ref() {
            riders.extend(remote.general.rows.keys().filter_map(|&id| {
                let entity = client.replicas.key_by_wire_i32(id)?;
                if client.local_chain_seated.contains(&entity) {
                    return None;
                }
                let key = ClientOccupant(entity);
                let vehicle = graph.vehicle_of(key)?;
                let vehicle_wire = client.replicas.wire_of_key(vehicle.key())?.get();
                let seat = graph.seat_of(key)?;
                let (depth, has_mob_ancestor) =
                    std::iter::successors(Some(vehicle), |&v| graph.vehicle_of(v)).fold(
                        (0usize, false),
                        |(depth, has_mob), ancestor| {
                            (depth + 1, has_mob || mobs.contains(ancestor.key()))
                        },
                    );
                (has_mob_ancestor == mob_backed).then_some((
                    depth,
                    id,
                    vehicle_wire,
                    usize::from(seat),
                ))
            }));
        }
        riders.sort_unstable();
        for &(_, id, vehicle, _) in &riders {
            if let Some(at) = self.side_general_passenger_position(lp, vehicle, id as u32)
                && let Some(remote) = self.client.remote.as_mut()
                && let Some(row) = remote.general.rows.get_mut(&id)
            {
                row.position = [at.x, at.y, at.z];
                if let Some(key) = self.client.replicas.key_by_wire_i32(id) {
                    let mut edit = self.client.replica_store.edit();
                    edit.set_position(ClientOccupant(key), at);
                    edit.commit();
                }
            }
        }
        if let Some(remote) = self.client.remote.as_mut() {
            remote.general.riders = riders;
        }
    }
}

impl RemoteGeneral {
    pub(in crate::game) fn new(
        type_slot: usize,
        uuid: u128,
        position: [f64; 3],
        rotation: [f32; 2],
        render_attachments: mod_api::EntityRenderAttachments,
    ) -> Self {
        Self {
            type_slot,
            uuid,
            position,
            previous: position,
            rotation,
            previous_rotation: rotation,
            age: 0,
            custom_name: None,
            custom_name_visible: false,
            no_gravity: false,
            render_attachments,
        }
    }
    pub(in crate::game::client_side) fn publish_attachments(
        &mut self,
        attachments: &Attachments,
        decode_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    ) {
        self.render_attachments =
            mod_api::__private::game::capture_entity_render_attachments_with_context(
                attachments,
                decode_context,
            );
    }
}

impl RemoteGenerals {
    /// Publish after the complete message has been applied.
    pub fn attachments_arrived(
        &mut self,
        id: i32,
        attachments: &Attachments,
        decode_context: sunrise_mod_runtime::attachments::SharedCodecContext,
    ) {
        if let Some(row) = self.rows.get_mut(&id) {
            row.publish_attachments(attachments, decode_context);
        }
    }
    /// Forget every row: a world change or a respawn into another dimension.
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}
