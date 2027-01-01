//! Boats, minecarts, armor stands, item frames and paintings on a server's client: placed where it says and interpolated like a mob.
#[cfg(feature = "client")]
use super::replicas::{ReplicaColumn, ReplicaId};
use crate::game::ClientGame;
#[cfg(feature = "client")]
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
#[cfg(feature = "client")]
use std::sync::Arc;
use sunrise_core::by_id::ById;
#[cfg(feature = "client")]
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_core::random::RandomSource;
use sunrise_level::particle_options::{ParticleOptions, ParticleType};
use sunrise_protocol::entity_data::{PaintingHolder, Value};
use sunrise_sim::entities::{ArmorStand, Cushion, ItemFrame, Painting};
use sunrise_sim::mobs::leash::Holder;
use sunrise_sim::store::classes_generated::{ArmorStandC, EntityC, LivingEntityC};
#[cfg(feature = "client")]
use sunrise_sim::store::{
    base::{DEFAULT_MAX_AIR, EntityBase},
    classes_generated::{
        AbstractBoatC, AbstractMinecartC, CushionC, HangingEntityC, InteractionC, ItemFrameC,
        MinecartCommandBlockC, MinecartFurnaceC, OminousItemSpawnerC, PaintingC, VehicleEntityC,
    },
    cold::ColdBase,
    entity_store::FamilyBody,
    family::Family,
    key::EntityKey,
    occupant::ClientOccupant,
};

/// `Direction.BY_ID`: the 3D data value, wrapped.
fn direction_id(id: i32) -> u8 {
    ById::Wrap.index(id, 6).unwrap_or_default() as u8
}

pub(in crate::game) fn apply_stand_data(a: &mut ArmorStand, index: u8, value: &Value) {
    const POSES: [u8; 6] = [
        ArmorStandC::DATA_HEAD_POSE.index(),
        ArmorStandC::DATA_BODY_POSE.index(),
        ArmorStandC::DATA_LEFT_ARM_POSE.index(),
        ArmorStandC::DATA_RIGHT_ARM_POSE.index(),
        ArmorStandC::DATA_LEFT_LEG_POSE.index(),
        ArmorStandC::DATA_RIGHT_LEG_POSE.index(),
    ];
    match value {
        Value::Byte(flags) if index == EntityC::DATA_SHARED_FLAGS_ID.index() => {
            a.invisible = flags & 0x20 != 0;
        }
        Value::Int(air) if index == EntityC::DATA_AIR_SUPPLY_ID.index() => a.air = *air,
        // Entity.DATA_CUSTOM_NAME and DATA_CUSTOM_NAME_VISIBLE.
        Value::OptText(name) if index == EntityC::DATA_CUSTOM_NAME.index() => {
            a.custom_name = name.as_ref().map(sunrise_sim::entity_nbt::name_text);
        }
        Value::Text(name) if index == EntityC::DATA_CUSTOM_NAME.index() => {
            a.custom_name = Some(sunrise_sim::entity_nbt::name_text(name));
        }
        Value::Bool(visible) if index == EntityC::DATA_CUSTOM_NAME_VISIBLE.index() => {
            a.name_visible = *visible;
        }
        Value::Bool(no_gravity) if index == EntityC::DATA_NO_GRAVITY.index() => {
            a.no_gravity = *no_gravity;
        }
        Value::Float(health) if index == LivingEntityC::DATA_HEALTH_ID.index() => {
            a.health = *health;
        }
        // ArmorStand.DATA_HEAD_POSE to DATA_RIGHT_LEG_POSE.
        Value::Floats(r) if r.len() == 3 => {
            if let Some(part) = POSES.iter().position(|&pose| pose == index) {
                a.pose[part] = [r[0], r[1], r[2]];
            }
        }
        // ArmorStand.DATA_CLIENT_FLAGS.
        Value::Byte(flags) if index == ArmorStandC::DATA_CLIENT_FLAGS.index() => {
            a.small = flags & 1 != 0;
            a.show_arms = flags & 4 != 0;
            a.no_base_plate = flags & 8 != 0;
            a.marker = flags & 16 != 0;
        }
        _ => {}
    }
}

#[cfg(feature = "client")]
fn aabb_of((lo, hi): ([f64; 3], [f64; 3])) -> Aabb {
    Aabb::new(
        Vec3::new(lo[0], lo[1], lo[2]),
        Vec3::new(hi[0], hi[1], hi[2]),
    )
}

#[cfg(feature = "client")]
fn is_object_family(family: Family) -> bool {
    matches!(
        family,
        Family::Boat
            | Family::Cart
            | Family::ArmorStand
            | Family::ItemFrame
            | Family::Painting
            | Family::Cushion
            | Family::Bolt
            | Family::OminousSpawner
            | Family::Knot
    )
}

#[cfg(feature = "client")]
fn is_remote_object_kind(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:leash_knot"
            | "minecraft:ominous_item_spawner"
            | "minecraft:interaction"
            | "minecraft:armor_stand"
            | "minecraft:item_frame"
            | "minecraft:glow_item_frame"
            | "minecraft:cushion"
            | "minecraft:lightning_bolt"
            | "minecraft:painting"
    ) || super::text_displays::Shows::from_kind(kind).is_some()
        || super::minecarts::CartKind::from_id(kind).is_some()
        || sunrise_gameplay_common::game::boats_common::any_boat_wood(kind).is_some()
}

/// The replica a family places its body on.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Slot {
    /// The replica `AddEntity` admitted: refined in place, never retired.
    Added(ReplicaId, EntityKey),
    /// A fresh admission that retires the wire id's previous occupant.
    Fresh,
}

/// What a family placer did with an entity.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum Placement {
    Placed,
    /// The kind is not one of this placer's families.
    NotFamily,
    /// The family discards the entity, as `recreateFromPacket` does an ownerless hook (see `fishing_client.rs`).
    Refused,
}

impl ClientGame<'_> {
    /// The UUID the replica store holds for wire `id`, else the one the server announced for it.
    pub fn client_entity_uuid(&self, id: u32) -> Option<[i32; 4]> {
        self.client
            .replicas
            .key_by_wire_i32(id as i32)
            .and_then(|key| self.client.replica_store.base(key))
            .map(|base| base.uuid)
            .filter(|uuid| *uuid != [0; 4])
            .or_else(|| {
                self.client
                    .remote
                    .as_ref()
                    .and_then(|r| r.level_entity_uuids.get(&(id as i32)))
                    .copied()
                    .map(sunrise_sim::lan::playerdata::uuid_ints)
            })
    }
}

#[cfg(feature = "client")]
impl ClientGame<'_> {
    fn finish_object_placement(
        &mut self,
        replica: ReplicaId,
        key: EntityKey,
        col: ReplicaColumn,
    ) -> bool {
        match self.client.replicas.finish_placement_for(replica, key, col) {
            Ok(()) => true,
            Err(err) => {
                log::warn!("Sunrise: remote object placement failed for {col:?}: {err}");
                false
            }
        }
    }

    pub(in crate::game) fn is_constructing_replica(
        &self,
        replica: ReplicaId,
        key: EntityKey,
    ) -> bool {
        self.client.replicas.resolve_exact(replica) == Some(key)
            && self.client.replicas.is_constructing(key)
    }

    fn object_key(&self, id: u32) -> Option<EntityKey> {
        self.client.replicas.key_by_wire_i32(id as i32)
    }

    /// The pose the store holds for `key`: position, yaw and pitch.
    fn object_pose(&self, key: EntityKey) -> Option<(Vec3, f32, f32)> {
        let view = self.client.replica_store.view();
        let base = view.base(key)?;
        Some((base.position(), base.yaw, base.pitch))
    }

    /// Makes the current pose the previous tick's and returns it.
    fn begin_object_tick(&mut self, key: EntityKey) -> Option<(Vec3, f32)> {
        let (at, yaw, pitch) = self.object_pose(key)?;
        let pose = self.client.replicas.live_pose_mut(key)?;
        (pose.old_pos, pose.old_yaw, pose.old_pitch) = (at, yaw, pitch);
        Some((at, yaw))
    }

    fn move_object(&mut self, key: EntityKey, to: Vec3) {
        let _ = self
            .client
            .replica_store
            .edit()
            .set_position(ClientOccupant(key), to);
    }

    fn turn_object(&mut self, key: EntityKey, yaw: f32) {
        let Some((_, _, pitch)) = self.object_pose(key) else {
            return;
        };
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
    }

    /// The boat the player drives, which moves here and not where the server says.
    fn driven_boat_key(&self) -> Option<EntityKey> {
        let (local, _) = self.client.replicas.local()?;
        let vehicle = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(local))
            .map(ClientOccupant::key)?;
        self.controls_boat(vehicle).then_some(vehicle)
    }

    /// The UUID the server announced for wire `id`, or zero before it did.
    fn announced_entity_uuid(&self, id: i32) -> [i32; 4] {
        self.client
            .remote
            .as_ref()
            .and_then(|r| r.level_entity_uuids.get(&id))
            .copied()
            .map(sunrise_sim::lan::playerdata::uuid_ints)
            .unwrap_or_default()
    }

    /// Admits the replica of an object under wire `id` with its live pose; the caller stores the family body under the key.
    pub fn admit_object_replica(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        kind: EntityTypeKey,
        at: Vec3,
        [yaw, pitch]: [f32; 2],
        bounds: Aabb,
    ) -> EntityKey {
        let uuid = self.announced_entity_uuid(id as i32);
        self.admit_object_replica_with_uuid(lp, id, uuid, kind, at, [yaw, pitch], bounds)
            .1
    }

    /// `admit_object_replica` with the UUID given, so the store carries it from the first tick.
    #[allow(clippy::too_many_arguments)]
    fn admit_object_replica_with_uuid(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
        uuid: [i32; 4],
        kind: EntityTypeKey,
        at: Vec3,
        [yaw, pitch]: [f32; 2],
        bounds: Aabb,
    ) -> (ReplicaId, EntityKey) {
        let wire = EntityId::from_wire(id as i32).expect("object wire id");
        self.retire_replica(lp, id as i32);
        let mut base = EntityBase::new(wire, kind, uuid, at, DEFAULT_MAX_AIR);
        base.yaw = yaw;
        base.pitch = pitch;
        let is_thrown = sunrise_sim::projectiles::thrown_types()
            .iter()
            .any(|thrown| thrown.key == kind);
        let body = FamilyBody::for_entity(kind, false, is_thrown);
        let key = self
            .client
            .replica_store
            .edit()
            .spawn_with_body(base, ColdBase::new(), bounds, body, true)
            .expect("client spawn");
        let (replica, _) = self
            .client
            .replicas
            .attach(&mut self.client.replica_serials, wire, key);
        self.client
            .replicas
            .set_live_pose(key, super::replicas::LivePose::new(at, yaw, pitch));
        self.client.endpoint_facts.insert(
            replica,
            key,
            super::replica_facts::EndpointFact::new(kind),
        );
        (replica, key)
    }

    /// `slot_replica_with_uuid` with the UUID the server announced for `id`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn slot_replica(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        id: u32,
        kind: EntityTypeKey,
        at: Vec3,
        rotation: [f32; 2],
        bounds: Aabb,
    ) -> Option<(ReplicaId, EntityKey)> {
        let uuid = self.announced_entity_uuid(id as i32);
        self.slot_replica_with_uuid(lp, slot, id, uuid, kind, at, rotation, bounds)
    }

    /// The replica a family places on: a live constructing added one with its base refined, or a fresh admission.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn slot_replica_with_uuid(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        id: u32,
        uuid: [i32; 4],
        kind: EntityTypeKey,
        at: Vec3,
        rotation: [f32; 2],
        bounds: Aabb,
    ) -> Option<(ReplicaId, EntityKey)> {
        match slot {
            Slot::Added(replica, key) => {
                if !self.is_constructing_replica(replica, key) {
                    return None;
                }
                self.refine_added_base(key, at, rotation, bounds);
                Some((replica, key))
            }
            Slot::Fresh => {
                Some(self.admit_object_replica_with_uuid(lp, id, uuid, kind, at, rotation, bounds))
            }
        }
    }

    /// Validates a constructing added replica without touching its stage-1 pose, or admits a fresh one.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn constructing_slot_replica(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        id: u32,
        uuid: [i32; 4],
        kind: EntityTypeKey,
        at: Vec3,
        rotation: [f32; 2],
    ) -> Option<(ReplicaId, EntityKey)> {
        match slot {
            Slot::Added(replica, key) => self
                .is_constructing_replica(replica, key)
                .then_some((replica, key)),
            Slot::Fresh => {
                if let Some(wire) = EntityId::from_wire(id as i32)
                    && let Some(replica) = self.client.replicas.mint_by_wire(wire)
                    && let Some(key) = self.client.replicas.resolve_exact(replica)
                    && self.client.replicas.is_constructing(key)
                    && self
                        .client
                        .replica_store
                        .base(key)
                        .is_some_and(|base| base.kind == kind)
                {
                    return Some((replica, key));
                }
                Some(self.admit_object_replica_with_uuid(
                    lp,
                    id,
                    uuid,
                    kind,
                    at,
                    rotation,
                    Aabb::new(at, at),
                ))
            }
        }
    }

    /// Writes a family's base position, rotation and box onto the added replica; its live pose and endpoint facts stay stage 1's.
    fn refine_added_base(
        &mut self,
        key: EntityKey,
        at: Vec3,
        [yaw, pitch]: [f32; 2],
        bounds: Aabb,
    ) {
        let size = bounds.size();
        let (width, height) = (size.x.max(size.z) as f32, size.y as f32);
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), at);
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
        edit.set_bounds(ClientOccupant(key), width, height, height * 0.85, bounds);
    }

    /// A fresh object replica and body under `id`, retiring any object there first (hanging ones carry `Direction.from3DDataValue` as data); false when `kind` isn't one.
    pub fn spawn_remote_object(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        kind: &str,
        position: [f64; 3],
        rotation: [f32; 3],
        data: i32,
    ) -> bool {
        let uuid = self.announced_entity_uuid(id);
        self.spawn_remote_object_with_uuid(lp, id, uuid, kind, position, rotation, data)
    }

    /// `spawn_remote_object` with the UUID given, so the store carries it from the first tick.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_remote_object_with_uuid(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        uuid: [i32; 4],
        kind: &str,
        position: [f64; 3],
        rotation: [f32; 3],
        data: i32,
    ) -> bool {
        if !is_remote_object_kind(kind) {
            return false;
        }
        self.remove_remote_object(lp, id as u32);
        let slot = Slot::Fresh;
        let placed = self.place_remote_object(lp, slot, id, uuid, kind, position, rotation, data);
        placed != Placement::NotFamily
    }

    /// `recreateFromPacket` for an object type on `slot`'s replica; `NotFamily` when `kind` isn't one.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn place_remote_object(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: Slot,
        id: i32,
        uuid: [i32; 4],
        kind: &str,
        position: [f64; 3],
        [yaw, pitch, head_yaw]: [f32; 3],
        data: i32,
    ) -> Placement {
        let id = id as u32;
        let at = Vec3::new(position[0], position[1], position[2]);
        let block = position.map(|v| v.floor() as i32);
        if kind == "minecraft:leash_knot" {
            // A lead that came before its knot waits as a mob holder with the knot's id.
            let knot = sunrise_sim::mobs::leash::knot_state(block);
            let half = knot.width * 0.5;
            let knot_bounds = Aabb::new(
                Vec3::new(
                    knot.position.x - half,
                    knot.position.y,
                    knot.position.z - half,
                ),
                Vec3::new(
                    knot.position.x + half,
                    knot.position.y + knot.height,
                    knot.position.z + half,
                ),
            );
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                vt::LEASH_KNOT,
                knot.position,
                [0.0, 0.0],
                knot_bounds,
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.knots.insert(
                key,
                sunrise_gameplay_common::leash_knot::Knot {
                    attachment_lifetime: Default::default(),
                    fence: block,
                    check_interval: 0,
                    fire_ticks: 0,
                    invulnerable: false,
                    no_gravity: false,
                    silent: false,
                    glowing: false,
                },
            );
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::Knot)) {
                lp.common.lv.bodies.knots.remove(key);
                return Placement::Refused;
            }
            for (_, m) in lp.common.lv.bodies.mobs.iter_mut() {
                if m.extra.leash == Some(Holder::Mob(id)) {
                    m.extra.leash = Some(Holder::Knot(block));
                }
            }
            for (_, b) in lp.common.lv.bodies.boats.iter_mut() {
                if b.leash == Some(Holder::Mob(id)) {
                    b.leash = Some(Holder::Knot(block));
                }
            }
        } else if let Some(shows) = super::text_displays::Shows::from_kind(kind) {
            let display_kind = match shows {
                super::text_displays::Shows::Block => vt::BLOCK_DISPLAY,
                super::text_displays::Shows::Item => vt::ITEM_DISPLAY,
                super::text_displays::Shows::Text => vt::TEXT_DISPLAY,
            };
            let Some((replica, key)) =
                self.constructing_slot_replica(lp, slot, id, uuid, display_kind, at, [yaw, pitch])
            else {
                return Placement::Refused;
            };
            if !self.admit_display_for(replica, key, shows) {
                return Placement::Refused;
            }
        } else if kind == "minecraft:ominous_item_spawner" {
            let Some((replica, key)) = self.constructing_slot_replica(
                lp,
                slot,
                id,
                uuid,
                vt::OMINOUS_ITEM_SPAWNER,
                at,
                [yaw, pitch],
            ) else {
                return Placement::Refused;
            };
            self.common
                .add_remote_ominous_item_spawner(&mut lp.common, key);
            if !self.finish_object_placement(
                replica,
                key,
                ReplicaColumn::Body(Family::OminousSpawner),
            ) {
                lp.common.lv.bodies.ominous_spawners.remove(key);
                return Placement::Refused;
            }
        } else if kind == "minecraft:interaction" {
            // The width, height and response follow in SetEntityData.
            let Some((replica, key)) = self.constructing_slot_replica(
                lp,
                slot,
                id,
                uuid,
                vt::INTERACTION,
                at,
                [yaw, pitch],
            ) else {
                return Placement::Refused;
            };
            self.client.interactions.insert(
                id as i32,
                sunrise_gameplay_common::game::interactions_common::RemoteInteraction::new_with_rotation(
                    position, yaw, pitch,
                ),
            );
            if !self.finish_object_placement(replica, key, ReplicaColumn::Interaction) {
                self.client.interactions.remove(&(id as i32));
                return Placement::Refused;
            }
        } else if let Some(cart) = super::minecarts::CartKind::from_id(kind) {
            let c = super::minecarts::Minecart::new(cart, at);
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                super::minecarts::cart_key(cart),
                at,
                [yaw, pitch],
                c.bounds_at(at),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.carts.insert(key, c);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::Cart)) {
                lp.common.lv.bodies.carts.remove(key);
                return Placement::Refused;
            }
        } else if let Some((wood, chest)) =
            sunrise_gameplay_common::game::boats_common::any_boat_wood(kind)
        {
            let yaw = if yaw.is_finite() { yaw } else { 0.0 };
            let mut b =
                sunrise_gameplay_common::game::boats_common::Boat::new(Arc::from(wood), at, yaw);
            if chest {
                b = b.with_chest();
            }
            let boat_kind = sunrise_gameplay_common::game::boats_common::boat_keys(wood)
                .expect("boat wood from any_boat_wood")[usize::from(chest)];
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                boat_kind,
                at,
                [yaw, pitch],
                b.bounds_at(at),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.boats.insert(key, b);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::Boat)) {
                lp.common.lv.bodies.boats.remove(key);
                return Placement::Refused;
            }
        } else if kind == "minecraft:armor_stand" {
            // LivingEntity.recreateFromPacket seeds the body and head from the packet's head yaw.
            let mut stand = ArmorStand::new(at, yaw);
            stand.body_yaw = head_yaw;
            stand.previous_body_yaw = head_yaw;
            stand.head_yaw = head_yaw;
            stand.previous_head_yaw = head_yaw;
            // fallback: Entity.setXRot clamps the rotation to the vertical range
            let clamped = (pitch % 360.0).clamp(-90.0, 90.0);
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                vt::ARMOR_STAND,
                at,
                [yaw, clamped],
                stand.bounds_at(at),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.armor_stands.insert(key, stand);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::ArmorStand))
            {
                lp.common.lv.bodies.armor_stands.remove(key);
                return Placement::Refused;
            }
            if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                (pose.head_yaw, pose.old_head_yaw) = (head_yaw, head_yaw);
            }
        } else if kind == "minecraft:item_frame" || kind == "minecraft:glow_item_frame" {
            let glow = kind == "minecraft:glow_item_frame";
            let frame = ItemFrame {
                attachment_lifetime: Default::default(),
                pos: block,
                facing: direction_id(data),
                glow,
                item: None,
                rotation: 0,
                drop_chance: 1.0,
                fixed: false,
                invisible: false,
                check_interval: 0,
                ticks: 0,
                custom_name: None,
            };
            let kind_key = if glow {
                vt::GLOW_ITEM_FRAME
            } else {
                vt::ITEM_FRAME
            };
            let [yaw, pitch] = frame.entity_rotation();
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                kind_key,
                at,
                [yaw, pitch],
                aabb_of(frame.bounds()),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.item_frames.insert(key, frame);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::ItemFrame)) {
                lp.common.lv.bodies.item_frames.remove(key);
                return Placement::Refused;
            }
            // `ItemFrame.setDirection`: the previous rotation is the facing's too.
            self.face_hanging(key, yaw, Some(pitch));
        } else if kind == "minecraft:cushion" {
            // BlockAttachedEntity.pos: `BlockPos.containing` of the spawn.
            let yaw = sunrise_gameplay_common::game::cushions_common::snap_yaw(yaw);
            let cushion = Cushion {
                attachment_lifetime: Default::default(),
                pos: block,
                yaw,
                color: 0,
                check_interval: 0,
                custom_name: None,
            };
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                vt::CUSHION,
                at,
                [yaw, pitch],
                aabb_of(cushion.bounds_at(at)),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.cushions.insert(key, cushion);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::Cushion)) {
                lp.common.lv.bodies.cushions.remove(key);
                return Placement::Refused;
            }
        } else if kind == "minecraft:lightning_bolt" {
            match slot {
                Slot::Added(replica, key) => {
                    if !self.is_constructing_replica(replica, key)
                        || !self.place_remote_bolt(lp, key)
                    {
                        return Placement::Refused;
                    }
                }
                Slot::Fresh => {
                    if !self.spawn_remote_bolt(lp, id, position) {
                        return Placement::Refused;
                    }
                }
            }
        } else if kind == "minecraft:painting" {
            // The variant comes with the entity data; until then the registry's first one.
            let (variant, asset, width, height) = self
                .remote_painting_variant(0)
                .map_or((Arc::from("minecraft:kebab"), None, 1, 1), |v| {
                    (v.id, Some(Arc::from(v.asset)), v.width, v.height)
                });
            // Direction 3D data value (north 2, south 3, west 4, east 5) to 2D.
            let facing = match data {
                2 => 2,
                4 => 1,
                5 => 3,
                _ => 0,
            };
            let painting = Painting {
                attachment_lifetime: Default::default(),
                pos: block,
                facing,
                variant: Some(variant),
                asset,
                width,
                height,
                check_interval: 0,
                ticks: 0,
            };
            let Some((replica, key)) = self.slot_replica_with_uuid(
                lp,
                slot,
                id,
                uuid,
                vt::PAINTING,
                at,
                [f32::from(facing) * 90.0, pitch],
                aabb_of(painting.bounds()),
            ) else {
                return Placement::Refused;
            };
            lp.common.lv.bodies.paintings.insert(key, painting);
            if !self.finish_object_placement(replica, key, ReplicaColumn::Body(Family::Painting)) {
                lp.common.lv.bodies.paintings.remove(key);
                return Placement::Refused;
            }
            // `HangingEntity.setDirection`: the previous yaw is the facing's too.
            self.face_hanging(key, f32::from(facing) * 90.0, None);
        } else {
            return Placement::NotFamily;
        }
        Placement::Placed
    }

    /// Writes `HangingEntity.setDirection` (and `ItemFrame`'s pitch) into the tracked entity pose.
    fn face_hanging(&mut self, key: EntityKey, yaw: f32, pitch: Option<f32>) {
        let Some((_, _, current)) = self.object_pose(key) else {
            return;
        };
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch.unwrap_or(current));
        }
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.old_yaw = yaw;
            if let Some(pitch) = pitch {
                pose.old_pitch = pitch;
            }
        }
    }

    /// A `painting_variant` by its network id, preferring the synced registry entry over local resources.
    fn remote_painting_variant(
        &self,
        id: i32,
    ) -> Option<sunrise_gameplay_common::painting_variants::Variant> {
        let r = self.client.remote.as_ref()?;
        let (name, tag) = r.registries.entry("minecraft:painting_variant", id)?;
        if let Some(tag) = tag {
            let json = sunrise_game_data::scoreboard::tag_to_json(tag);
            return sunrise_gameplay_common::painting_variants::Variant::decode(name, &json).ok();
        }
        world_paintings!(self).get(name).cloned()
    }

    /// `handleSetEntityData` for an object: what changes how it looks.
    pub fn remote_object_data(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        values: &[(u8, i32, Value)],
    ) {
        if self.remote_interaction_data(id, values) {
            if let Some(key) = self.object_key(id as u32)
                && values.iter().any(|(index, _, _)| {
                    *index == EntityC::DATA_POSE.index()
                        || *index == InteractionC::DATA_WIDTH_ID.index()
                        || *index == InteractionC::DATA_HEIGHT_ID.index()
                })
            {
                self.refresh_client_replica_bounds(lp, key);
            }
            return;
        }
        let Some(key) = self.object_key(id as u32) else {
            return;
        };
        let mut bounds_changed = false;
        for (index, _, value) in values {
            if let Value::Item(stack) = value
                && *index == OminousItemSpawnerC::DATA_ITEM.index()
                && lp.common.lv.bodies.ominous_spawners.contains(key)
            {
                // OminousItemSpawner.DATA_ITEM.
                if let (Some(item), Some(s)) = (
                    self.to_stack(stack),
                    lp.common.lv.bodies.ominous_spawners.get_mut(key),
                ) {
                    s.item = item;
                }
            } else if lp.common.lv.bodies.item_frames.contains(key) {
                // HangingEntity.DATA_DIRECTION, ItemFrame.DATA_ITEM and DATA_ROTATION.
                let item = match value {
                    Value::Item(stack) if *index == ItemFrameC::DATA_ITEM.index() => {
                        Some(self.to_stack(stack))
                    }
                    _ => None,
                };
                let Some(f) = lp.common.lv.bodies.item_frames.get_mut(key) else {
                    continue;
                };
                let mut faced = None;
                match value {
                    Value::Byte(flags) if *index == EntityC::DATA_SHARED_FLAGS_ID.index() => {
                        f.invisible = (*flags as u8 & 0x20) != 0;
                    }
                    Value::Id(d) if *index == HangingEntityC::DATA_DIRECTION.index() => {
                        f.facing = direction_id(*d);
                        faced = Some(f.entity_rotation());
                    }
                    Value::Int(r) if *index == ItemFrameC::DATA_ROTATION.index() => {
                        f.rotation = r.rem_euclid(8) as i8;
                    }
                    _ => {}
                }
                if let Some(item) = item {
                    f.item = item;
                }
                // `HangingEntity.onSyncedDataUpdated` runs `setDirection` again.
                if let Some([yaw, pitch]) = faced {
                    self.face_hanging(key, yaw, Some(pitch));
                    bounds_changed = true;
                }
            } else if let Some(p) = lp.common.lv.bodies.paintings.get_mut(key) {
                match value {
                    // HangingEntity.DATA_DIRECTION, kept as the painting's 2D value.
                    Value::Id(direction) if *index == HangingEntityC::DATA_DIRECTION.index() => {
                        if let Some(facing) = painting_facing(*direction) {
                            p.facing = facing;
                            self.face_hanging(key, f32::from(facing) * 90.0, None);
                            bounds_changed = true;
                        }
                    }
                    // Painting.DATA_PAINTING_VARIANT_ID: the packet decoder resolved the holder.
                    Value::PaintingVariant(holder)
                        if *index == PaintingC::DATA_PAINTING_VARIANT_ID.index() =>
                    {
                        let (name, v) = match holder {
                            PaintingHolder::Reference { name, variant, .. } => {
                                (Some(Arc::from(name.as_str())), variant)
                            }
                            PaintingHolder::Direct(v) => (None, v),
                        };
                        p.variant = name;
                        p.asset = Some(Arc::from(
                            v.asset_id.strip_prefix("minecraft:").unwrap_or(&v.asset_id),
                        ));
                        (p.width, p.height) = (v.width, v.height);
                        bounds_changed = true;
                    }
                    _ => {}
                }
            } else if let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                apply_stand_data(a, *index, value);
                if *index == ArmorStandC::DATA_CLIENT_FLAGS.index() {
                    bounds_changed = true;
                }
            } else if let Some(c) = lp.common.lv.bodies.cushions.get_mut(key) {
                // Cushion.DATA_COLOR (DyeColor, a byte-backed id).
                if let Value::Id(color) = value
                    && *index == CushionC::DATA_COLOR.index()
                {
                    c.color = ById::Zero.index(*color, 16).unwrap_or_default() as u8;
                }
            } else if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                // VehicleEntity's hurt, direction and damage; the paddles and the bubble time.
                match value {
                    Value::Bool(v) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        b.no_gravity = *v;
                    }
                    Value::Int(v) if *index == EntityC::DATA_TICKS_FROZEN.index() => {
                        b.ticks_frozen = *v;
                    }
                    Value::Int(v) if *index == VehicleEntityC::DATA_ID_HURT.index() => {
                        b.hurt_time = *v;
                    }
                    Value::Int(v) if *index == VehicleEntityC::DATA_ID_HURTDIR.index() => {
                        b.hurt_dir = *v;
                    }
                    Value::Float(v) if *index == VehicleEntityC::DATA_ID_DAMAGE.index() => {
                        b.damage = *v;
                    }
                    Value::Bool(v) if *index == AbstractBoatC::DATA_ID_PADDLE_LEFT.index() => {
                        b.paddling[0] = *v;
                    }
                    Value::Bool(v) if *index == AbstractBoatC::DATA_ID_PADDLE_RIGHT.index() => {
                        b.paddling[1] = *v;
                    }
                    // AbstractBoat.DATA_ID_BUBBLE_TIME.
                    Value::Int(v) if *index == AbstractBoatC::DATA_ID_BUBBLE_TIME.index() => {
                        b.bubble_time = *v;
                    }
                    _ => {}
                }
            } else if let Some(c) = lp.common.lv.bodies.carts.get_mut(key) {
                match value {
                    Value::Bool(v) if *index == EntityC::DATA_NO_GRAVITY.index() => {
                        c.no_gravity = *v;
                    }
                    Value::Int(v) if *index == EntityC::DATA_TICKS_FROZEN.index() => {
                        c.ticks_frozen = *v;
                    }
                    Value::Int(v) if *index == VehicleEntityC::DATA_ID_HURT.index() => {
                        c.hurt_time = *v;
                    }
                    Value::Int(v) if *index == VehicleEntityC::DATA_ID_HURTDIR.index() => {
                        c.hurt_dir = *v;
                    }
                    Value::Float(v) if *index == VehicleEntityC::DATA_ID_DAMAGE.index() => {
                        c.damage = *v;
                    }
                    // AbstractMinecart.DATA_ID_CUSTOM_DISPLAY_BLOCK (0 for none) and DATA_ID_DISPLAY_OFFSET.
                    Value::Id(state)
                        if *index == AbstractMinecartC::DATA_ID_CUSTOM_DISPLAY_BLOCK.index() =>
                    {
                        c.custom_display = (*state > 0).then(|| {
                            sunrise_sim::entity_nbt::state_to_nbt(
                                self.common.pack.assets.registry,
                                sunrise_world::registry::BlockStateId(*state as u32),
                            )
                        });
                    }
                    Value::Int(offset)
                        if *index == AbstractMinecartC::DATA_ID_DISPLAY_OFFSET.index() =>
                    {
                        c.custom_offset = Some(*offset);
                    }
                    Value::Bool(lit)
                        if *index == MinecartFurnaceC::DATA_ID_FUEL.index()
                            && c.kind == super::minecarts::CartKind::Furnace =>
                    {
                        c.fuel = i32::from(*lit);
                    }
                    // MinecartCommandBlock.onSyncedDataUpdated: setCommand (resets the success count) and setLastOutput.
                    Value::String(command)
                        if *index == MinecartCommandBlockC::DATA_ID_COMMAND_NAME.index()
                            && c.kind == super::minecarts::CartKind::CommandBlock =>
                    {
                        c.command.set_command(command);
                    }
                    Value::Text(output)
                        if *index == MinecartCommandBlockC::DATA_ID_LAST_OUTPUT.index()
                            && c.kind == super::minecarts::CartKind::CommandBlock =>
                    {
                        c.command.last_output = Some(sunrise_game_data::scoreboard::comp_text(
                            &sunrise_game_data::scoreboard::tag_to_json(output),
                        ));
                    }
                    _ => {}
                }
            }
        }
        if bounds_changed {
            self.refresh_client_replica_bounds(lp, key);
        }
    }

    /// `handleSetEquipment` for an armor stand (`EquipmentSlot` ordinals, its storage order).
    pub(in crate::game::client_side) fn remote_object_equipment(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        slots: &[(u8, Option<sunrise_protocol::item::Stack>)],
    ) {
        let Some(key) = self.object_key(id as u32) else {
            return;
        };
        if !lp.common.lv.bodies.armor_stands.contains(key) {
            return;
        }
        let items: Vec<_> = slots
            .iter()
            .map(|(slot, stack)| (usize::from(*slot), self.to_stack(stack)))
            .collect();
        if let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) {
            for (slot, item) in items {
                a.equipment.set(slot, item);
            }
        }
    }

    /// A move's rotation and ground state for an object.
    pub(in crate::game) fn turn_remote_object(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        yaw: Option<f32>,
        on_ground: bool,
    ) {
        let Some(key) = self.object_key(id as u32) else {
            return;
        };
        let driven = self.driven_boat_key();
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
            // The yaw is the target of the three-tick lerp in `tick_remote_objects`; only the ground state is taken here.
            if Some(key) != driven {
                b.ground.on_ground = on_ground;
            }
        } else if lp.common.lv.bodies.carts.contains(key)
            && let Some(yaw) = yaw
        {
            self.turn_object(key, yaw);
        }
    }

    /// `MinecartTNT.handleEntityEvent(70)`: the client's fuse starts at 80.
    pub(in crate::game::client_side) fn remote_cart_primed(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: u32,
    ) {
        if let Some(key) = self.object_key(id)
            && let Some(c) = lp.common.lv.bodies.carts.get_mut(key)
            && c.kind == super::minecarts::CartKind::Tnt
        {
            c.fuse = 80;
        }
    }

    /// One interpolation tick of the objects `ticks` lets tick (`isEntityFrozen`, see `text_displays.rs`): `step` and `turn` ease a pose toward the last sent one; `lerp_cart` moves a `NewMinecartBehavior` cart (true when it did).
    pub fn tick_remote_objects(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        mut step: impl FnMut(u32, Vec3) -> Vec3,
        mut turn: impl FnMut(u32, f32) -> f32,
        mut lerp_cart: impl FnMut(EntityKey, &mut super::minecarts::Minecart) -> bool,
        ticks: impl Fn(EntityKey) -> bool + Copy,
    ) {
        let improved = self.minecart_improvements();
        let carts: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .carts
            .iter()
            .map(|(k, _)| k)
            .filter(|&k| ticks(k))
            .collect();
        for key in carts {
            let Some(id) = self.client.replicas.wire_of_key(key).map(EntityId::get) else {
                continue;
            };
            let lerped = {
                let Some(c) = lp.common.lv.bodies.carts.get_mut(key) else {
                    continue;
                };
                lerp_cart(key, c)
            };
            let from = if lerped {
                let Some(pose) = self.client.replicas.live_pose(key) else {
                    continue;
                };
                pose.old_pos
            } else {
                let Some((from, _)) = self.begin_object_tick(key) else {
                    continue;
                };
                from
            };
            let Some(c) = lp.common.lv.bodies.carts.get_mut(key) else {
                continue;
            };
            // MinecartTNT.tick on the client: the fuse counts down in smoke.
            let fuse = c.kind == super::minecarts::CartKind::Tnt && c.fuse > 0;
            if fuse {
                c.fuse -= 1;
            }
            let (kind, fuel) = (c.kind, c.fuel);
            let to = if lerped {
                self.object_pose(key).map_or(from, |(at, ..)| at)
            } else {
                let to = step(id, from);
                self.move_object(key, to);
                to
            };
            if let (Some(base), Some(pose), Some(c)) = (
                self.client.replica_store.view().base(key),
                self.client.replicas.live_pose(key),
                lp.common.lv.bodies.carts.get_mut(key),
            ) {
                crate::game::client_side::minecarts_client::accumulate_rotation(c, base, pose);
            }
            // NewMinecartBehavior.tick: sample the rail at the interpolated position, even without new movement.
            if improved {
                let [x, y, z] = self.rail_block(lp, to, true);
                let on_rails = self.is_rail(lp.common.lv.world.block(x, y, z));
                if let Some(c) = lp.common.lv.bodies.carts.get_mut(key)
                    && c.on_rails != on_rails
                {
                    c.on_rails = on_rails;
                }
            }
            self.tick_cart_lava(lp, key, to);
            if kind == super::minecarts::CartKind::Furnace
                && fuel > 0
                && lp
                    .common
                    .lv
                    .world
                    .random
                    .get_mut()
                    .next_int_bound(4)
                    .unwrap_or(1)
                    == 0
            {
                self.client.particles.0.add(
                    &ParticleOptions::simple(ParticleType::LargeSmoke),
                    [to.x, to.y + 0.8, to.z],
                    [0.0; 3],
                );
            }
            // MinecartTNT.tick: a primed cart counts its fuse down and sheds smoke.
            if kind == super::minecarts::CartKind::Tnt && fuse {
                self.client.particles.0.add(
                    &ParticleOptions::simple(ParticleType::Smoke),
                    [to.x, to.y + 0.5, to.z],
                    [0.0; 3],
                );
            }
            if from != to {
                self.entity_section_step(lp, id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
        }
        let driven = self.driven_boat_key();
        let boats: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .boats
            .iter()
            .map(|(k, _)| k)
            .filter(|&k| ticks(k))
            .collect();
        for key in boats {
            if Some(key) == driven {
                continue;
            }
            let Some(id) = self.client.replicas.wire_of_key(key).map(EntityId::get) else {
                continue;
            };
            let Some((from, yaw)) = self.begin_object_tick(key) else {
                continue;
            };
            // `LinearInterpolationHandler.interpolate` retains the last valid yaw when non-finite.
            let next_yaw = turn(id, yaw);
            if next_yaw.is_finite() {
                self.turn_object(key, next_yaw);
            }
            let to = step(id, from);
            self.move_object(key, to);
            if from != to {
                self.entity_section_step(lp, id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
        }
        // `Entity.tickCount` on the client: the lived ticks a painting's and an item frame's renderers read as the age.
        for (key, painting) in lp.common.lv.bodies.paintings.iter_mut() {
            if ticks(key) {
                painting.ticks = painting.ticks.saturating_add(1);
            }
        }
        for (key, frame) in lp.common.lv.bodies.item_frames.iter_mut() {
            if ticks(key) {
                frame.ticks = frame.ticks.saturating_add(1);
            }
        }
        self.tick_remote_boat_bubbles(lp, ticks);
    }

    /// The boats, minecarts, armor stands, item frames and paintings in the level, for `status`.
    pub(in crate::game::client_side) fn objects_status(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Vec<serde_json::Value> {
        use serde_json::json;
        let at = |p: Vec3| [p.x, p.y, p.z];
        let bodies = &lp.common.lv.bodies;
        let wire = |key| self.client.replicas.wire_of_key(key).map(EntityId::get);
        let mut out = Vec::new();
        for (key, b) in bodies.boats.iter() {
            if let (Some(id), Some((p, yaw, _))) = (wire(key), self.object_pose(key)) {
                out.push(json!({"id": id, "kind": b.entity_type(), "position": at(p), "yaw": yaw}));
            }
        }
        for (key, c) in bodies.carts.iter() {
            if let (Some(id), Some((p, yaw, _))) = (wire(key), self.object_pose(key)) {
                out.push(json!({"id": id, "kind": c.kind.id(), "position": at(p), "yaw": yaw}));
            }
        }
        for (key, a) in bodies.armor_stands.iter() {
            if let (Some(id), Some((p, yaw, _))) = (wire(key), self.object_pose(key)) {
                let items: Vec<_> = a
                    .equipment
                    .iter()
                    .map(|i| i.as_ref().map(|i| &*i.item))
                    .collect();
                out.push(json!({"id": id, "kind": "minecraft:armor_stand", "position": at(p), "yaw": yaw,
                    "small": a.small, "arms": a.show_arms, "no_base_plate": a.no_base_plate, "equipment": items}));
            }
        }
        for (key, c) in bodies.cushions.iter() {
            if let (Some(id), Some((p, yaw, _))) = (wire(key), self.object_pose(key)) {
                out.push(
                    json!({"id": id, "kind": "minecraft:cushion", "position": at(p),
                    "yaw": yaw, "color": c.color_name()}),
                );
            }
        }
        for (&id, i) in &self.client.interactions {
            out.push(json!({"id": id, "kind": "minecraft:interaction",
                "position": at(i.position), "width": i.width, "height": i.height,
                "response": i.response}));
        }
        for (key, f) in bodies.item_frames.iter() {
            if let Some(id) = wire(key) {
                out.push(
                    json!({"id": id, "kind": f.kind(), "position": f.pos, "facing": f.facing,
                    "item": f.item.as_ref().map(|i| &*i.item), "rotation": f.rotation}),
                );
            }
        }
        for (key, p) in bodies.paintings.iter() {
            if let Some(id) = wire(key) {
                out.push(json!({"id": id, "kind": "minecraft:painting", "position": p.pos, "facing": p.facing,
                    "variant": p.variant.as_deref()}));
            }
        }
        out
    }

    /// Every object a server sent, experience orbs too: `handleRespawn` replaces the `ClientLevel`, so no old orb may follow the player.
    pub(in crate::game) fn clear_remote_objects(&mut self, lp: &mut crate::game::ClientTurn) {
        self.client.display_render.0 = Default::default();
        self.client.interactions.clear();
        let bodies = &mut lp.common.lv.bodies;
        bodies.ominous_spawners = Default::default();
        bodies.knots = Default::default();
        bodies.carts = Default::default();
        bodies.boats = Default::default();
        bodies.armor_stands = Default::default();
        bodies.cushions = Default::default();
        bodies.item_frames = Default::default();
        bodies.paintings = Default::default();
        bodies.orbs = Default::default();
        self.pick_section_clear();
    }

    pub fn remove_remote_object(&mut self, lp: &mut crate::game::ClientTurn, id: u32) {
        let Some(key) = self.object_key(id) else {
            self.client.interactions.remove(&(id as i32));
            return;
        };
        let retire = match self.client.replicas.column_of(key) {
            Some(ReplicaColumn::Display | ReplicaColumn::Interaction) => true,
            Some(ReplicaColumn::Body(family)) => is_object_family(family),
            _ => false,
        };
        if retire {
            // `Entity.setRemoved`: the cushion's rider gets off where it sat, not inside the block below.
            let rides = self.client.replicas.local().is_some_and(|(local, _)| {
                self.client
                    .replica_store
                    .view()
                    .riding()
                    .vehicle_of(ClientOccupant(local))
                    == Some(ClientOccupant(key))
            });
            if rides
                && lp.common.lv.bodies.cushions.contains(key)
                && let Some((at, ..)) = self.object_pose(key)
            {
                self.common.dismount_removed_vehicle(&mut lp.common, at.y);
            }
            self.retire_replica(lp, id as i32);
        }
        self.pick_section_remove(lp, id);
    }
}

/// `Direction.get2DDataValue` of a 3D data value (south 3 to 0, west 4 to 1, north 2 to 2, east 5 to 3); None for up, down and anything else.
fn painting_facing(direction: i32) -> Option<u8> {
    match direction {
        3 => Some(0),
        4 => Some(1),
        2 => Some(2),
        5 => Some(3),
        _ => None,
    }
}

use sunrise_gameplay_common::game::cart_rails::CartRailsGameExt1 as _;

use sunrise_gameplay_common::game::entity_sections::EntitySectionsGameExt1 as _;

use sunrise_gameplay_common::game::minecarts::MinecartRailGameExt as _;

#[cfg(feature = "client")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn painting_metadata_saves_only_registry_keys() {
        use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role_client};
        use sunrise_core::{
            nbt::Tag,
            prepared_test_support::{SERVER_INPUTS, STREAMING_INPUTS, WORLDGEN_INPUTS},
        };
        use sunrise_gameplay_common::game::execution_role::ExecutionRole;
        use sunrise_protocol::{
            connection::Pipe,
            entity_data::{PaintingVariant, serializer},
            packets::play::{AddEntity, SetEntityData},
        };
        use sunrise_sim::entity_nbt::painting_to_nbt;

        if run_fresh_cases(
            "game::client_side::remote_objects::tests::painting_metadata_saves_only_registry_keys",
            "SUNRISE_PAINTING_METADATA_SAVE_CHILD",
            &["save"],
        ) {
            return;
        }
        let root = crate::prepared_test_root::prepared_root(&[
            SERVER_INPUTS,
            STREAMING_INPUTS,
            WORLDGEN_INPUTS,
        ]);
        with_game_role_client(root, ExecutionRole::Client, |game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "PaintingMetadata").unwrap();
                let remote = game.client.remote.as_mut().unwrap();
                remote.logged_in = true;
                let kind = remote
                    .builtin
                    .get("minecraft:entity_type")
                    .unwrap()
                    .id("minecraft:painting")
                    .unwrap();
                let id = 2001;
                game.apply_add_entity_packet(
                    lp,
                    AddEntity {
                        id,
                        uuid: 2001,
                        kind,
                        position: [2.0, 65.0, 2.0],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 2,
                    },
                );
                let key = game
                    .client
                    .replicas
                    .key_by_wire_i32(id)
                    .expect("the painting's replica");

                let name = "test:registered_mural";
                let reference = PaintingHolder::Reference {
                    id: 1,
                    name: name.into(),
                    variant: PaintingVariant {
                        width: 2,
                        height: 3,
                        asset_id: "test:mural_texture".into(),
                        title: None,
                        author: None,
                    },
                };
                let direct = PaintingHolder::Direct(PaintingVariant {
                    width: 4,
                    height: 1,
                    asset_id: "minecraft:inline_texture".into(),
                    title: None,
                    author: None,
                });
                let mut saved = None;
                for (holder, name, asset, size) in [
                    (reference, Some(name), "test:mural_texture", (2, 3)),
                    (direct, None, "inline_texture", (4, 1)),
                ] {
                    game.apply_set_entity_data_packet(
                        lp,
                        SetEntityData {
                            id,
                            values: vec![(
                                9,
                                serializer::PAINTING_VARIANT,
                                Value::PaintingVariant(holder),
                            )],
                        },
                    )
                    .unwrap();
                    let p = lp.common.lv.bodies.paintings.get(key).unwrap();
                    assert_eq!(p.variant.as_deref(), name);
                    assert_eq!(p.asset.as_deref(), Some(asset));
                    assert_eq!((p.width, p.height), size);

                    // Pass the keyed save as raw NBT for the inline save, too.
                    let tag = painting_to_nbt(p, [0, 0, 0, 2001], saved.as_ref());
                    assert_eq!(
                        tag.get("variant"),
                        name.map(|name| Tag::String(name.into())).as_ref()
                    );
                    saved = Some(tag);
                }
            });
        });
    }

    /// `MinecartTNT.tick` on the client (#6011): a primed cart counts its fuse down and adds one smoke particle a tick.
    #[test]
    #[ignore = "daily"]
    fn a_primed_tnt_minecart_adds_one_smoke_particle_a_tick() {
        use sunrise_gameplay_common::game::minecarts::{CartKind, Minecart, cart_key};
        use sunrise_sim::motion::PlayerMotion;
        super::super::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                let at = Vec3::new(0.5, 64.0, 0.5);
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.common.motion, at));
                let cart_at = Vec3::new(2.5, 64.0, 0.5);
                let mut cart = Minecart::new(CartKind::Tnt, cart_at);
                cart.fuse = 3;
                let key = game.admit_object_replica(
                    lp,
                    71,
                    cart_key(CartKind::Tnt),
                    cart_at,
                    [0.0; 2],
                    cart.bounds_at(cart_at),
                );
                lp.common.lv.bodies.carts.insert(key, cart);
                game.client
                    .replicas
                    .finish_placement(key, ReplicaColumn::Body(Family::Cart))
                    .unwrap();
                // Capture what the level is asked for, ahead of the camera-distance limiter.
                game.client.particles.0.requested = Some(Vec::new());
                let mut smoke = || {
                    game.tick_remote_objects(lp, |_, p| p, |_, yaw| yaw, |_, _| false, |_| true);
                    let asked = game
                        .client
                        .particles
                        .0
                        .requested
                        .replace(Vec::new())
                        .unwrap();
                    asked
                        .iter()
                        .filter(|(options, ..)| options.ty == ParticleType::Smoke)
                        .count()
                };
                for tick in 0..3 {
                    assert_eq!(smoke(), 1, "smoke on tick {tick}");
                }
                assert_eq!(smoke(), 0, "no smoke once the fuse is out");
            });
        });
    }

    #[test]
    fn rot_lerp_takes_the_short_way_round() {
        // 350 to 10 is 20 degrees by the short arc, not -340.
        use sunrise_core::mth::rot_lerp_f32;
        assert!((rot_lerp_f32(0.5, 350.0, 10.0) - 360.0).abs() < 1e-4);
        assert!((rot_lerp_f32(0.5, 10.0, 350.0) - 0.0).abs() < 1e-4);
        assert!((rot_lerp_f32(0.25, -90.0, 80.0) - -47.5).abs() < 1e-4);
        assert_eq!(rot_lerp_f32(0.0, 33.0, 200.0), 33.0);
    }
}
