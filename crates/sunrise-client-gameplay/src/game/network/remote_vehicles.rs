//! Riding on a server's client: the passenger graph, vehicle ingress and the authority over vehicles this client moves.
#[cfg(feature = "client")]
use super::replicas::ReplicaRegistry;
#[cfg(feature = "client")]
use super::{Keys, replica_facts::ReplicaFacts};
#[cfg(feature = "client")]
use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
#[cfg(feature = "client")]
use sunrise_client::keybinds;
use sunrise_core::geometry::Vec3;
#[cfg(feature = "client")]
use sunrise_game_data::text::Text;
#[cfg(feature = "client")]
use sunrise_gameplay_common::game::{
    boats_common::{BoatStatusGameExt as _, BoatsCommonGameExt1 as _},
    creatures::ModGameExt1 as _,
    entity_sections::EntitySectionsGameExt1 as _,
    minecarts::{CartKind, MinecartRailGameExt as _, player_cart_seat},
    mounts_common::charge_mount_jump_state,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    native_hooks::can_start_swimming::SprintGameExt as _,
    passengers_common::is_minecart_kind,
    remote::wrap_degrees,
};
use sunrise_protocol::packets::play::{self, Serverbound as S};
#[cfg(feature = "client")]
use sunrise_sim::mobs::{Mob, OldLiving, Species, equine, riders};
use sunrise_sim::store::base::{BaseFlags, EntityBase};
#[cfg(feature = "client")]
use sunrise_sim::store::{
    key::EntityKey,
    occupant::ClientOccupant,
    riding::{RideRefusal, RideRules, RidingGraph},
    riding_authority::{
        ControlFacts, Side, accepts_passenger_kind, client_jump_vehicle, client_move_vehicle_root,
        is_boat_kind, is_local_instance_authoritative,
    },
};

/// `LivingEntity.getViewYRot(0)` / `getViewXRot(0)`; a previous `-0.0` keeps its sign when the turn is negative.
#[cfg(feature = "client")]
fn view_rotation(m: &Mob, base: &EntityBase, old: OldLiving) -> (f32, f32) {
    let yaw = old.head_yaw + 0.0 * wrap_degrees(m.head_yaw - old.head_yaw);
    let pitch = old.pitch + 0.0 * (base.pitch - old.pitch);
    (yaw, pitch)
}

/// `Entity.absSnapRotationTo` target with non-finite axes discarded so riders keep their prior angle.
#[cfg(feature = "client")]
#[derive(Clone, Copy)]
struct SnapTo {
    yaw: Option<f32>,
    pitch: Option<f32>,
}

#[cfg(feature = "client")]
impl SnapTo {
    fn new(yaw: f32, pitch: f32) -> Self {
        Self {
            yaw: Some(yaw % 360.0).filter(|v| v.is_finite()),
            // fallback: Entity.absSnapRotationTo clamps a pitch, it is not a wire id
            pitch: Some(pitch.clamp(-90.0, 90.0)).filter(|v| v.is_finite()),
        }
    }

    fn yaw(self, current: f32) -> f32 {
        self.yaw.unwrap_or(current)
    }

    fn pitch(self, current: f32) -> f32 {
        self.pitch.unwrap_or(current)
    }

    fn rotation(self, [yaw, pitch]: [f32; 2]) -> [f32; 2] {
        [self.yaw(yaw), self.pitch(pitch)]
    }
}

/// An object under the crosshair: its entity id, how far along the view it was hit, and where (the interact packet's location).
pub(in crate::game) struct ObjectHit {
    pub id: i32,
    pub distance: f64,
    pub location: [f64; 3],
}

/// `startRiding(vehicle, true)` of `handleSetEntityPassengersPacket`: always forced, still asking `couldAcceptPassenger`.
#[cfg(feature = "client")]
struct ClientRideRules {
    seats: Vec<RideSeat>,
}

/// An admitted replica a `startRiding` names, read before the store edit that holds the store exclusively.
#[cfg(feature = "client")]
struct RideSeat {
    key: EntityKey,
    is_player: bool,
    kind: EntityTypeKey,
}

#[cfg(feature = "client")]
impl ClientRideRules {
    fn read(facts: &ReplicaFacts<'_>, keys: impl IntoIterator<Item = EntityKey>) -> Self {
        let seats = keys
            .into_iter()
            .filter(|&key| facts.is_admitted(key))
            .map(|key| RideSeat {
                key,
                is_player: facts.is_player(key),
                kind: facts.kind(key),
            })
            .collect();
        Self { seats }
    }

    fn seat(&self, o: ClientOccupant) -> Option<&RideSeat> {
        self.seats.iter().find(|seat| seat.key == o.key())
    }
}

#[cfg(feature = "client")]
impl RideRules<ClientOccupant> for ClientRideRules {
    fn side(&self) -> Side {
        Side::Client
    }

    fn is_player(&self, o: ClientOccupant) -> bool {
        self.seat(o).is_some_and(|seat| seat.is_player)
    }

    fn same_level(&self, rider: ClientOccupant, vehicle: ClientOccupant) -> bool {
        self.seat(rider).is_some() && self.seat(vehicle).is_some()
    }

    fn accepts_passengers(&self, vehicle: ClientOccupant) -> bool {
        self.seat(vehicle)
            .is_some_and(|seat| accepts_passenger_kind(seat.kind))
    }

    fn can_ride(&self, _rider: ClientOccupant, _vehicle: ClientOccupant) -> bool {
        true
    }

    fn can_add_passenger(
        &self,
        _graph: &RidingGraph<ClientOccupant>,
        _vehicle: ClientOccupant,
        _rider: ClientOccupant,
    ) -> bool {
        true
    }
}

/// `Piglin.getTopPassenger`: down the first passengers from `vehicle`, to the last of the hoglin's stack of baby piglins.
#[cfg(feature = "client")]
fn piglin_stack_top(
    graph: &RidingGraph<ClientOccupant>,
    vehicle: ClientOccupant,
) -> ClientOccupant {
    let mut top = vehicle;
    for _ in 1..riders::MAX_PASSENGERS_ON_ONE_HOGLIN {
        let Some(first) = graph.first_passenger(top) else {
            break;
        };
        top = first;
    }
    top
}

#[cfg(feature = "client")]
fn resolve_wire(replicas: &ReplicaRegistry, wire: i32) -> Option<EntityKey> {
    let replica = replicas.mint_by_wire(EntityId::from_wire(wire)?)?;
    replicas.resolve_exact(replica)
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    fn local_key(&self) -> Option<EntityKey> {
        self.client.replicas.local().map(|(key, _)| key)
    }

    fn replica_key(&self, wire: i32) -> Option<EntityKey> {
        resolve_wire(&self.client.replicas, wire)
    }

    /// Whether the client's own player rides `vehicle` directly or through any number of vehicles.
    pub fn has_indirect_passenger(&self, vehicle: EntityKey, candidate: EntityKey) -> bool {
        self.client
            .replica_store
            .view()
            .riding()
            .has_indirect_passenger(ClientOccupant(vehicle), ClientOccupant(candidate))
    }

    /// Whether the local player rides anything.
    pub fn remote_riding(&self) -> bool {
        self.local_vehicle_key().is_some()
    }

    /// The replica the local player rides directly (`LocalPlayer.getVehicle`).
    pub fn local_vehicle_key(&self) -> Option<EntityKey> {
        let local = self.local_key()?;
        self.client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(local))
            .map(ClientOccupant::key)
    }

    /// The wire id of the replica the local player rides directly.
    pub fn local_vehicle(&self) -> Option<u32> {
        let vehicle = self.local_vehicle_key()?;
        self.client.replicas.wire_of_key(vehicle).map(EntityId::get)
    }

    /// `startRiding(vehicle, true)` for the local player alone, without the boarding message: true when it now rides `vehicle`.
    pub fn seat_local(&mut self, vehicle: EntityKey) -> bool {
        let Some(local) = self.local_key().map(ClientOccupant) else {
            return false;
        };
        let vehicle = ClientOccupant(vehicle);
        let rules = {
            let source = self.live_fact_source(false);
            let facts = ReplicaFacts::new(&self.client.replicas, &source);
            ClientRideRules::read(&facts, [local.key(), vehicle.key()])
        };
        match self
            .client
            .replica_store
            .view()
            .riding()
            .preflight_start_riding(local, vehicle, true, &rules)
        {
            Ok(()) => {}
            Err(RideRefusal::AlreadyRiding) => return true,
            Err(_) => return false,
        }
        let mut edit = self.client.replica_store.edit();
        edit.stop_riding(local);
        let seated = edit.start_riding(local, vehicle, true, &rules).is_ok();
        edit.commit();
        seated
    }

    /// `stopRiding` for the local player alone: false when it rode nothing.
    pub fn unseat_local(&mut self) -> bool {
        let Some(local) = self.local_key() else {
            return false;
        };
        let mut edit = self.client.replica_store.edit();
        let left = edit.stop_riding(ClientOccupant(local));
        edit.commit();
        left
    }

    /// Seats the local player on the replica with wire id `vehicle`; both replicas must be admitted.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seat_local_on(&mut self, vehicle: u32) {
        let key = self
            .replica_key(vehicle as i32)
            .expect("the vehicle replica is admitted");
        assert!(
            self.seat_local(key),
            "the local player takes a seat on {vehicle}"
        );
    }

    /// Whether a use starts on an entity (`Minecraft.hitResult` is an `EntityHitResult`).
    pub fn remote_use_targets_entity(&self, lp: &mut crate::game::ClientTurn) -> bool {
        self.entity_targeted(lp)
    }

    fn pick_object_origin(&self, lp: &crate::game::ClientTurn, id: u32) -> Option<[f64; 3]> {
        if let Some((_, _, origin)) = self.client_object_target(id as i32) {
            return Some(origin);
        }
        if let Some(row) = self
            .client
            .remote
            .as_ref()
            .and_then(|r| r.general.rows.get(&(id as i32)))
        {
            return Some(row.position);
        }
        let replica = self.replica_key(id as i32);
        if let Some(k) = replica.and_then(|key| lp.common.lv.bodies.knots.get(key)) {
            let p = sunrise_sim::mobs::leash::knot_state(k.fence).position;
            return Some([p.x, p.y, p.z]);
        }
        if let Some(key) = replica.filter(|&key| lp.common.lv.bodies.crystals.contains(key))
            && let Some(base) = self.client.replica_store.view().base(key)
        {
            let p = base.position();
            return Some([p.x, p.y, p.z]);
        }
        for (key, d) in lp.common.lv.bodies.dragons.iter() {
            let Some(dragon_id) = self.client.replicas.wire_of_key(key).map(EntityId::get) else {
                continue;
            };
            if let Some(part) =
                sunrise_gameplay_common::game::dragon_common::dragon_part_index(dragon_id, id)
            {
                let p = d.parts[part].0;
                return Some([p.x, p.y, p.z]);
            }
        }
        None
    }

    fn is_mob_or_projectile_replica(&self, id: u32) -> bool {
        self.replica_key(id as i32)
            .is_some_and(|key| self.replica_is_mob_or_projectile(key))
    }

    /// The nearest pickable non-mob object the view hits within reach.
    pub(in crate::game::client_side) fn remote_object_hit(
        &self,
        lp: &mut crate::game::ClientTurn,
    ) -> Option<ObjectHit> {
        if let Some(hit) = self.cached_entity_pick(lp) {
            let (entity, distance, point) = hit?;
            let id = entity.id().get();
            if self.is_mob_or_projectile_replica(id) {
                return None;
            }
            let origin = self
                .pick_object_origin(lp, id)
                .or_else(|| self.entity_position(lp, entity))?;
            return Some(ObjectHit {
                id: id as i32,
                distance,
                location: std::array::from_fn(|i| point[i] - origin[i]),
            });
        }
        let hit = self.pick_entity_hit_unified(lp)?;
        if self.is_mob_or_projectile_replica(hit.id) {
            return None;
        }
        let origin = self.pick_object_origin(lp, hit.id)?;
        Some(ObjectHit {
            id: hit.id as i32,
            distance: hit.distance_sq.sqrt(),
            location: std::array::from_fn(|i| hit.point[i] - origin[i]),
        })
    }

    /// `ClientPacketListener.handleSetEntityPassengersPacket`: who rides `vehicle` now, in packet order.
    pub fn remote_set_passengers(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: i32,
        passengers: Vec<i32>,
    ) {
        let Some(vehicle_key) = self.replica_key(vehicle) else {
            log::warn!("Sunrise: ignoring passenger list for unknown vehicle {vehicle}");
            return;
        };
        let local = self.local_key();
        let kind = {
            let source = self.live_fact_source(false);
            let facts = ReplicaFacts::new(&self.client.replicas, &source);
            if !facts.is_admitted(vehicle_key) {
                log::warn!("Sunrise: ignoring passenger list for unadmitted vehicle {vehicle}");
                return;
            }
            let kind = facts.kind(vehicle_key);
            if !accepts_passenger_kind(kind) {
                return;
            }
            kind
        };
        let was_aboard = local.is_some_and(|me| self.has_indirect_passenger(vehicle_key, me));
        let previous_passengers: Vec<EntityKey> = self
            .client
            .replica_store
            .view()
            .riding()
            .passengers_of(ClientOccupant(vehicle_key))
            .iter()
            .map(|p| p.key())
            .collect();
        let mut seated = Vec::with_capacity(passengers.len());
        {
            let rules = {
                let source = self.live_fact_source(false);
                let facts = ReplicaFacts::new(&self.client.replicas, &source);
                let riders = passengers
                    .iter()
                    .filter_map(|&wire| resolve_wire(&self.client.replicas, wire));
                ClientRideRules::read(&facts, std::iter::once(vehicle_key).chain(riders))
            };
            let mobs = &lp.common.lv.bodies.mobs;
            let on_hoglin = mobs
                .get(vehicle_key)
                .is_some_and(|m| m.species() == Species::Hoglin);
            let mut edit = self.client.replica_store.edit();
            edit.eject_passengers(ClientOccupant(vehicle_key));
            for passenger in passengers {
                let Some(rider) = resolve_wire(&self.client.replicas, passenger) else {
                    continue;
                };
                edit.stop_riding(ClientOccupant(rider));
                let baby_piglin = mobs
                    .get(rider)
                    .is_some_and(|m| m.species() == Species::Piglin && m.is_baby());
                let target = if on_hoglin && baby_piglin {
                    piglin_stack_top(edit.view().riding(), ClientOccupant(vehicle_key))
                } else {
                    ClientOccupant(vehicle_key)
                };
                if edit
                    .start_riding(ClientOccupant(rider), target, true, &rules)
                    .is_ok()
                    && target.key() == vehicle_key
                {
                    seated.push(passenger);
                }
            }
            edit.commit();
        }
        let riding = self.client.replica_store.view().riding();
        for key in previous_passengers {
            if riding.vehicle_of(ClientOccupant(key)).is_none()
                && let Some(m) = lp.common.lv.bodies.mobs.get_mut(key)
            {
                m.extra.passenger = false;
            }
        }
        self.sync_passenger_caches(vehicle as u32, &seated);
        self.snap_admitted_riders(lp, vehicle_key, &seated, was_aboard);
        if !was_aboard && local.is_some_and(|me| self.has_indirect_passenger(vehicle_key, me)) {
            self.board_local_player(lp, kind);
        }
        let own = self.client.remote.as_ref().map(|r| r.entity_id);
        if own.is_some_and(|me| seated.contains(&me)) {
            self.start_ridden_sound(lp, vehicle_key);
        }
    }

    /// Boarding says how to get off, on the overlay and to the narrator, and the player stops where it sat.
    fn board_local_player(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle_kind: mod_api::EntityTypeKey,
    ) {
        let key = if vehicle_kind == vt::CUSHION {
            "mount.sit"
        } else {
            "mount.onboard"
        };
        let message = Text::translate(
            key,
            &[keybinds::display_name(
                self.client.settings.keys.get("key.sneak"),
            )],
        );
        self.say_system_now(&message);
        self.client.titles.set_overlay(message, false);
        if let Some(p) = lp.common.pl.player.as_mut() {
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
    }

    /// `AbstractHorse.addPassenger` snaps each listed rider to the mount's view; a first boarding of a boat turns the local player to its yaw.
    fn snap_admitted_riders(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        passengers: &[i32],
        was_aboard: bool,
    ) {
        let me = self.client.remote.as_ref().map(|r| r.entity_id);
        let old = self.client.replicas.old_living(vehicle);
        let view = lp
            .common
            .lv
            .bodies
            .mobs
            .get(vehicle)
            .filter(|m| equine::is_equine(m.species()))
            .and_then(|m| {
                let base = self.client.replica_store.view().base(vehicle)?;
                Some(view_rotation(m, base, old?))
            });
        if let Some((yaw, pitch)) = view {
            let to = SnapTo::new(yaw, pitch);
            for &passenger in passengers {
                if Some(passenger) == me {
                    let (own_yaw, own_pitch) = (lp.common.pl.yaw, lp.common.pl.pitch);
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (to.yaw(own_yaw), to.pitch(own_pitch));
                    self.client.rope_rot_old = (lp.common.pl.yaw, lp.common.pl.pitch);
                    self.snap_player_model_pitch(lp);
                } else {
                    self.snap_rider_rotation(lp, passenger, to);
                }
            }
        } else if let Some(me) = me
            && !was_aboard
            && passengers.contains(&me)
            && lp.common.lv.bodies.boats.contains(vehicle)
            && let Some(boat_yaw) = self
                .client
                .replica_store
                .view()
                .base(vehicle)
                .map(|b| b.yaw)
                .filter(|y| y.is_finite())
        {
            // The boat branch writes yaw only, as the boat reports it (no pitch, no wrap), into yRotO, yRot and yHeadRot.
            lp.common.pl.yaw = boat_yaw;
            self.client.rope_rot_old.0 = boat_yaw;
            if let Some(player) = lp.common.pl.player.as_mut() {
                player.head_yaw = boat_yaw;
            }
        }
    }

    /// `Entity.absSnapRotationTo` on a rider that is not the local player: its replica and whichever body keeps its angles.
    fn snap_rider_rotation(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        passenger: i32,
        to: SnapTo,
    ) {
        use crate::game::client_side::interactions;
        if let Some(i) = self.client.interactions.get_mut(&passenger) {
            interactions::set_rot(i, to.yaw(i.yaw), to.pitch(i.pitch));
            (i.previous_yaw, i.previous_pitch) = (i.yaw, i.pitch);
        }
        let Some(key) = self.replica_key(passenger) else {
            return;
        };
        let Some((base_yaw, base_pitch)) = self
            .client
            .replica_store
            .view()
            .base(key)
            .map(|base| (base.yaw, base.pitch))
        else {
            return;
        };
        let (yaw, pitch) = (to.yaw(base_yaw), to.pitch(base_pitch));
        let bodies = &mut lp.common.lv.bodies;
        if let Some(d) = bodies.dragons.get_mut(key) {
            d.yaw = to.yaw(d.yaw);
            d.previous_yaw = d.yaw;
            d.pitch = to.pitch(d.pitch);
        } else if bodies.mobs.contains(key) {
            // A mob's old rotation is its LivePose, written below.
        } else if let Some(a) = bodies.armor_stands.get_mut(key) {
            (a.previous_yaw, a.previous_pitch) = (yaw, pitch);
        } else if let Some(b) = bodies.boats.get_mut(key) {
            b.yaw = yaw;
            b.previous_yaw = yaw;
            b.pitch = pitch;
        } else if let Some(c) = bodies.carts.get_mut(key) {
            c.yaw = to.yaw(c.yaw);
            c.previous_yaw = c.yaw;
            c.pitch = to.pitch(c.pitch);
            c.previous_pitch = c.pitch;
        } else if let Some(p) = bodies.projectiles.get_mut(key) {
            p.yaw = to.yaw(p.yaw);
            p.previous_yaw = p.yaw;
            p.pitch = to.pitch(p.pitch);
            p.previous_pitch = p.pitch;
        } else if let Some(t) = bodies.tridents.get_mut(key) {
            t.yaw = to.yaw(t.yaw);
            t.previous_yaw = t.yaw;
            t.pitch = to.pitch(t.pitch);
            t.previous_pitch = t.pitch;
        } else if let Some(r) = bodies.rockets.get_mut(key) {
            r.rotation = to.rotation(r.rotation);
            r.previous_rotation = r.rotation;
        } else if let Some(f) = bodies.falling.get_mut(key) {
            f.rotation = to.rotation(f.rotation);
        } else if let Some(t) = bodies.tnts.get_mut(key) {
            t.rotation = to.rotation(t.rotation);
        } else if let Some(row) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.general.rows.get_mut(&passenger))
        {
            row.rotation = [yaw, pitch];
            row.previous_rotation = [yaw, pitch];
        }
        self.snap_replica_rotation(key, yaw, pitch);
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            (pose.old_yaw, pose.old_pitch) = (yaw, pitch);
        }
    }

    fn snap_replica_rotation(&mut self, key: EntityKey, yaw: f32, pitch: f32) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(yaw, pitch);
        }
        edit.commit();
    }

    fn sync_passenger_caches(&mut self, vehicle: u32, passengers: &[i32]) {
        for (&id, i) in &mut self.client.interactions {
            if passengers.contains(&id) {
                i.vehicle = Some(vehicle);
            } else if i.vehicle == Some(vehicle) {
                i.vehicle = None;
            }
        }
    }

    /// Removing a vehicle ejects its passengers even without a final packet.
    pub(in crate::game::client_side) fn remote_clear_passengers(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: i32,
    ) {
        if let Some(vehicle_key) = self.replica_key(vehicle) {
            let ejected: Vec<EntityKey> = self
                .client
                .replica_store
                .view()
                .riding()
                .passengers_of(ClientOccupant(vehicle_key))
                .iter()
                .map(|o| o.key())
                .collect();
            let mut edit = self.client.replica_store.edit();
            edit.eject_passengers(ClientOccupant(vehicle_key));
            edit.commit();
            for rider_key in ejected {
                if let Some(mob) = lp.common.lv.bodies.mobs.get_mut(rider_key) {
                    mob.extra.passenger = false;
                }
            }
        }
        self.sync_passenger_caches(vehicle as u32, &[]);
    }

    /// A death respawn replaces the local entity even if its level and wire id stay; the old body is gone, not dismounting.
    pub(in crate::game::client_side) fn reset_remote_player_riding(&mut self) {
        if let Some(old) = self.local_key() {
            let mut edit = self.client.replica_store.edit();
            edit.stop_riding(ClientOccupant(old));
            edit.eject_passengers(ClientOccupant(old));
            edit.commit();
        }
        if let Some(player) = self.client.remote.as_ref().map(|r| r.entity_id) {
            self.sync_passenger_caches(player as u32, &[]);
        }
    }

    /// `Camera.alignWithEntity`'s `NewMinecartBehavior` branch: the vehicle's curved path at `partial` plus the seat offset.
    pub(in crate::game::client_side) fn remote_minecart_camera_position(
        &self,
        subject: &super::remote_camera::ResolvedCameraEntity,
        partial: f32,
    ) -> Option<[f64; 3]> {
        if !self.minecart_improvements() {
            return None;
        }
        let rider = if subject.is_local_player {
            self.local_key()?
        } else if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.detached_camera.is_none())
        {
            self.replica_key(subject.entity_id as i32)?
        } else {
            return None;
        };
        let view = self.client.replica_store.view();
        let cart = view.riding().vehicle_of(ClientOccupant(rider))?.key();
        let base = view.base(cart)?;
        if !is_minecart_kind(base.kind) {
            return None;
        }
        let (mut position, _, _) = self.remote_minecart_lerp(base.id.get(), partial)?;
        let seat_offset = if subject.is_local_player {
            let scale = f64::from(subject.camera.living.map_or(1.0, |l| l.scale));
            sunrise_gameplay_common::minecart_seat::PASSENGER_Y - 0.6 * scale
        } else {
            sunrise_gameplay_common::minecart_seat::PASSENGER_Y
        };
        position[1] += seat_offset;
        Some(position)
    }

    /// Whether this client moves `vehicle` (`isLocalInstanceAuthoritative` on the client side).
    pub fn controls_vehicle(&self, vehicle: EntityKey) -> bool {
        let source = self.live_fact_source(false);
        let facts = ReplicaFacts::new(&self.client.replicas, &source);
        facts.is_admitted(vehicle)
            && is_local_instance_authoritative(
                self.client.replica_store.view().riding(),
                ClientOccupant(vehicle),
                Side::Client,
                &facts,
            )
    }

    /// `AbstractBoat.getControllingPassenger`: `vehicle` is a boat whose first passenger is this client's player.
    pub fn controls_boat(&self, vehicle: EntityKey) -> bool {
        self.controls_vehicle(vehicle)
            && self
                .client
                .replica_store
                .view()
                .base(vehicle)
                .is_some_and(|base| is_boat_kind(base.kind))
    }

    /// The root vehicle the local player sends `MoveVehicle` for (`LocalPlayer.tick`).
    fn driven_root(&self) -> Option<EntityKey> {
        let local = self.local_key()?;
        let source = self.live_fact_source(false);
        let facts = ReplicaFacts::new(&self.client.replicas, &source);
        let riding = self.client.replica_store.view().riding();
        if !facts.is_admitted(riding.root_of(ClientOccupant(local)).key()) {
            return None;
        }
        client_move_vehicle_root(riding, ClientOccupant(local), &facts).map(ClientOccupant::key)
    }

    /// `LocalPlayer.aiStep`'s jump bar on the directly controlled jumpable mount, never the root: charges, latches and sends `START_RIDING_JUMP`; returns the released jump.
    fn charge_jump(&mut self, lp: &mut crate::game::ClientTurn, keys: Keys) -> f32 {
        let Some(local) = self.local_key() else {
            return 0.0;
        };
        let jump_vehicle = {
            let source = self.live_fact_source(false);
            let facts = ReplicaFacts::new(&self.client.replicas, &source);
            let riding = self.client.replica_store.view().riding();
            riding
                .vehicle_of(ClientOccupant(local))
                .filter(|&vehicle| facts.is_admitted(vehicle.key()))
                .and_then(|_| client_jump_vehicle(riding, ClientOccupant(local), &facts))
                .map(ClientOccupant::key)
        };
        let jump = charge_mount_jump_state(&mut lp.common.pl.mount, jump_vehicle.is_some(), keys);
        if jump <= 0.0 {
            return jump;
        }
        let scale = lp.common.pl.mount.jump_scale;
        if let Some(vehicle) = jump_vehicle {
            let mut edit = self.client.replica_store.edit();
            edit.latch_jump(ClientOccupant(vehicle), (scale * 100.0).floor() as u8);
            edit.commit();
        }
        if let Some(id) = self.client.remote.as_ref().map(|r| r.entity_id) {
            self.send(lp, riding_jump(id, scale));
        }
        jump
    }

    /// The jump bar alone, without ticking the vehicle.
    pub fn remote_charge_jump(&mut self, lp: &mut crate::game::ClientTurn, keys: Keys) {
        self.charge_jump(lp, keys);
    }

    /// Whether the held item steers `m` (a carrot or a warped fungus on a stick).
    fn steers_mount(&self, lp: &crate::game::ClientTurn, m: &sunrise_sim::mobs::Mob) -> bool {
        sunrise_gameplay_common::game::mounts_common::steering_item(
            m.species(),
            self.common.held(&lp.common).map(|s| s.item.as_ref()),
            lp.common.pl.offhand.as_ref().map(|s| s.item.as_ref()),
        )
    }

    /// Ticks the vehicle the local player rides before the player tick: false when it rides nothing.
    #[sunrise_mod_api_macros::replaceable]
    pub fn remote_ride(&mut self, lp: &mut crate::game::ClientTurn, keys: Keys) -> bool {
        let Some(vehicle) = self.local_vehicle_key() else {
            return false;
        };
        // Settle an invisible seat riding a moving avatar before reading it.
        self.client_position_local_chain(lp);
        let jump = self.charge_jump(lp, keys);
        if lp.common.lv.bodies.boats.contains(vehicle) {
            self.ride_boat(lp, vehicle, keys);
            self.seat_local_on_boat(lp, vehicle, false);
            return true;
        }
        if lp.common.lv.bodies.mobs.contains(vehicle) && self.controls_vehicle(vehicle) {
            self.drive_mount(lp, vehicle, keys, jump);
        }
        self.seat_local_rider(lp, vehicle, false);
        true
    }

    /// Puts the local player on the seat of the vehicle it rides after that vehicle was snapped, with no previous seat or old pose to ease from.
    fn snap_local_rider(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some(vehicle) = self.local_vehicle_key() else {
            return;
        };
        self.client_position_local_chain(lp);
        if lp.common.lv.bodies.boats.contains(vehicle) {
            self.seat_local_on_boat(lp, vehicle, true);
        } else {
            self.seat_local_rider(lp, vehicle, true);
        }
        let seat = lp.common.pl.player.as_ref().map(|p| p.position);
        if let (Some(seat), Some(local)) = (seat, self.local_key())
            && let Some(pose) = self.client.replicas.live_pose_mut(local)
        {
            pose.old_pos = seat;
        }
    }

    /// `positionRider` (see `boat_passengers.rs`) for the local player: the seat of its place among the boat's passengers, a `teleport` leaving no previous seat.
    fn seat_local_on_boat(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        teleport: bool,
    ) {
        let Some(wire) = self.client.replicas.wire_of_key(vehicle).map(EntityId::get) else {
            return;
        };
        let seat = self.client_player_boat_seat(lp, vehicle);
        self.place_local_rider(lp, wire, seat, None, teleport);
    }

    /// Seat the local player on a vehicle this client does not move, or whose move just ran: a minecart's seat, else the vehicle's passenger point; a `teleport` leaves no previous seat.
    fn seat_local_rider(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        teleport: bool,
    ) {
        let Some(wire) = self.client.replicas.wire_of_key(vehicle).map(EntityId::get) else {
            return;
        };
        if lp.common.lv.bodies.carts.contains(vehicle) {
            let rotate = self.minecart_improvements()
                && self.client.settings.file.bool("rotateWithMinecart");
            if let Some(cart) = lp.common.lv.bodies.carts.get_mut(vehicle) {
                cart.passenger_yaw_delta = 0.0;
                if rotate && cart.kind == CartKind::Rideable {
                    crate::game::client_side::minecarts_client::rotate_passenger(
                        cart,
                        &mut lp.common.pl.yaw,
                    );
                }
            }
            if let Some(at) = self
                .client
                .replica_store
                .view()
                .base(vehicle)
                .map(EntityBase::position)
            {
                self.place_local_rider(lp, wire, player_cart_seat(at), None, teleport);
            }
            return;
        }
        let lag = if teleport {
            None
        } else {
            self.vehicle_seat_lag(lp, vehicle, wire)
        };
        self.seat_local_on_vehicle(lp, wire, lag, teleport);
    }

    /// How far a display's or armor stand's passenger point trailed last tick: where it sat then, less where it sits now.
    fn vehicle_seat_lag(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: EntityKey,
        wire: u32,
    ) -> Option<glam::DVec3> {
        if let Some(display) = self.display(wire as i32) {
            return Some(display.previous_position() - display.position());
        }
        lp.common.lv.bodies.armor_stands.get(vehicle)?;
        let old = self.client.replicas.live_pose(vehicle)?.old_pos;
        let now = self.client.replica_store.view().base(vehicle)?.position();
        let delta = old.subtract(now);
        Some(glam::DVec3::new(delta.x, delta.y, delta.z))
    }

    fn ride_boat(&mut self, lp: &mut crate::game::ClientTurn, vehicle: EntityKey, keys: Keys) {
        if !self.controls_boat(vehicle) {
            let Some(boat) = lp.common.lv.bodies.boats.get(vehicle) else {
                return;
            };
            let Some(boat_yaw) = self
                .client
                .replica_store
                .view()
                .base(vehicle)
                .map(|b| b.yaw)
            else {
                return;
            };
            lp.common.pl.yaw += boat.delta_rotation;
            lp.common.pl.yaw =
                sunrise_level::camera_math::clamp_boat_rotation(lp.common.pl.yaw, boat_yaw).0;
            return;
        }
        let Some(base) = self.client.replica_store.view().base(vehicle).copied() else {
            return;
        };
        let (id, mut pos, mut vel) = (base.id.get(), base.position(), base.velocity);
        let from = pos;
        let Some(mut boat) = lp.common.lv.bodies.boats.remove(vehicle) else {
            return;
        };
        boat.yaw = base.yaw;
        boat.pitch = base.pitch;
        if let Some(mut linear) = self
            .client
            .replicas
            .live_pose_mut(vehicle)
            .and_then(|pose| pose.linear.take())
        {
            if let Some(target) = linear.target() {
                boat.go_on_easing(
                    pos,
                    Vec3::new(target.position[0], target.position[1], target.position[2]),
                    (target.yaw, target.pitch),
                    linear.remaining(),
                );
            }
            linear.cancel();
        }
        self.tick_boat(lp, vehicle, &mut boat, &mut pos, &mut vel, true);
        boat.input = [keys.left, keys.right, keys.forward, keys.backward];
        lp.common.pl.yaw += boat.delta_rotation;
        lp.common.pl.yaw =
            sunrise_level::camera_math::clamp_boat_rotation(lp.common.pl.yaw, boat.yaw).0;
        let (yaw, pitch, on_ground) = (boat.yaw, boat.pitch, boat.ground.on_ground);
        self.common
            .store_boat_back(&mut lp.common, vehicle, id, boat);
        self.write_vehicle_state(
            vehicle,
            Some((pos, (yaw, pitch))),
            Some(vel),
            Some(on_ground),
            None,
        );
        if pos != from {
            self.entity_section_step(lp, id, from.components(), pos.components());
        }
    }

    /// What a passenger's client sends for its vehicles: the root vehicle move, then the paddles of the boat it controls (`AbstractBoat.tick`).
    pub fn remote_vehicle_packets(&self, lp: &crate::game::ClientTurn) -> Vec<S> {
        let mut out: Vec<S> = self.driven_move_vehicle(lp).into_iter().collect();
        if let Some(boat) = self
            .local_vehicle_key()
            .filter(|&vehicle| self.controls_boat(vehicle))
            .and_then(|vehicle| lp.common.lv.bodies.boats.get(vehicle))
        {
            out.push(S::PaddleBoat(play::PaddleBoat {
                left: boat.paddling[0],
                right: boat.paddling[1],
            }));
        }
        out
    }

    /// `ServerboundMoveVehiclePacket.fromEntity` of the root vehicle this client moves.
    pub(in crate::game::client_side) fn driven_move_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<S> {
        let root = self.driven_root()?;
        let (at, yaw, pitch) = self.driven_heading(lp, root)?;
        let on_ground = self
            .client
            .replica_store
            .view()
            .base(root)?
            .flags
            .contains(BaseFlags::ON_GROUND);
        Some(move_vehicle(at, yaw, pitch, on_ground))
    }

    /// The vehicle this client moves, as `PositionMoveRotation.of` sees it: where its interpolation is headed with its known movement, which is the local player's.
    pub(in crate::game::client_side) fn driven_vehicle(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: EntityKey,
    ) -> Option<(Vec3, f32, f32, Vec3)> {
        if self.local_key() == Some(vehicle) || !self.controls_vehicle(vehicle) {
            return None;
        }
        let (at, yaw, pitch) = self.driven_heading(lp, vehicle)?;
        let known = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or(Vec3::ZERO, |p| p.velocity);
        Some((at, yaw, pitch, known))
    }

    /// `Entity.getClientPosition` of the root vehicle this client moves.
    pub(in crate::game::client_side) fn driven_client_position(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> Option<Vec3> {
        let root = self.driven_root()?;
        self.driven_heading(lp, root).map(|(at, _, _)| at)
    }

    /// `getClientPositionAndRotation` (see `text_displays.rs`) of a vehicle this client moves: where its interpolation is headed, else where it is.
    fn driven_heading(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: EntityKey,
    ) -> Option<(Vec3, f32, f32)> {
        if let Some(boat) = lp
            .common
            .lv
            .bodies
            .boats
            .get(vehicle)
            .filter(|boat| boat.lerp.is_some())
        {
            let at = self.client.replica_store.view().base(vehicle)?.position();
            return Some(boat.client_position(at));
        }
        let heading = self.driven_mount_heading(vehicle)?;
        let [x, y, z] = heading.position;
        Some((Vec3::new(x, y, z), heading.yaw, heading.pitch))
    }

    fn write_vehicle_state(
        &mut self,
        vehicle: EntityKey,
        pose: Option<(Vec3, (f32, f32))>,
        velocity: Option<Vec3>,
        on_ground: Option<bool>,
        fluids: Option<(bool, bool)>,
    ) {
        let mut edit = self.client.replica_store.edit();
        if let Some((at, _)) = pose {
            edit.set_position(ClientOccupant(vehicle), at);
        }
        if let Some((mut actor, _)) = edit.turn_view(vehicle) {
            if let Some((_, (yaw, pitch))) = pose {
                actor.set_rotation(yaw, pitch);
            }
            if let Some(velocity) = velocity {
                actor.set_velocity(velocity);
            }
            if let Some(on_ground) = on_ground {
                actor.set_on_ground(on_ground);
            }
            if let Some((water, lava)) = fluids {
                actor.set_in_water(water);
                actor.set_in_lava(lava);
            }
        }
        edit.commit();
    }

    /// Cancels interpolation, snaps old pose and body fields, and files section crossing for a driven vehicle.
    pub(in crate::game::client_side) fn snap_driven_vehicle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        at: Vec3,
        (yaw, pitch): (f32, f32),
        on_ground: Option<bool>,
    ) {
        if let Some(wire) = self.client.replicas.wire_of_key(vehicle).map(EntityId::get) {
            self.cancel_driven_mount_interpolation(wire);
        }
        if let Some(pose) = self.client.replicas.live_pose_mut(vehicle) {
            if let Some(linear) = pose.linear.as_mut() {
                linear.cancel();
            }
            if let Some(head) = pose.head_step.as_mut() {
                head.cancel();
            }
            pose.old_pos = at;
            pose.old_yaw = yaw;
            pose.old_pitch = pitch;
            pose.head_yaw = yaw;
            pose.old_head_yaw = yaw;
        }
        if let Some(b) = lp.common.lv.bodies.boats.get_mut(vehicle) {
            b.lerp = None;
            b.yaw = yaw;
            b.previous_yaw = yaw;
            b.pitch = pitch;
            b.previous = at;
            if let Some(on_ground) = on_ground {
                b.ground.on_ground = on_ground;
            }
        }
        if let Some(wire) = self.client.replicas.wire_of_key(vehicle).map(EntityId::get) {
            self.entity_section_moved_id(lp, wire);
        }
    }

    /// `handleTeleportEntity` of the vehicle this client moves: true when it was put there and reported (over 64 blocks), false when it eases there.
    pub(in crate::game::client_side) fn teleport_driven_vehicle(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        to: [f64; 3],
        rotation: (f32, f32),
        velocity: Vec3,
        on_ground: bool,
    ) -> bool {
        let at = Vec3::new(to[0], to[1], to[2]);
        let Some(base) = self.client.replica_store.view().base(vehicle).copied() else {
            return false;
        };
        let Some((client_at, _, _)) = self.driven_heading(lp, vehicle) else {
            return false;
        };
        let far = client_at.distance_squared(at) > 4096.0;
        self.write_vehicle_state(
            vehicle,
            far.then_some((at, rotation)),
            Some(velocity),
            Some(on_ground),
            None,
        );
        if far {
            self.snap_driven_vehicle(lp, vehicle, at, rotation, Some(on_ground));
            self.snap_local_rider(lp);
            if let Some(report) = self.driven_move_vehicle(lp) {
                self.send(lp, report);
            }
        } else if let Some(b) = lp.common.lv.bodies.boats.get_mut(vehicle) {
            b.yaw = base.yaw;
            b.pitch = base.pitch;
            b.interpolate_to(base.position(), at, rotation.0, rotation.1);
            if let Some(linear) = self
                .client
                .replicas
                .live_pose_mut(vehicle)
                .and_then(|pose| pose.linear.as_mut())
            {
                linear.cancel();
            }
        } else if lp.common.lv.bodies.mobs.contains(vehicle) {
            self.interpolate_driven_mount_to(
                lp,
                vehicle,
                sunrise_world::stepped_interpolation::PosRot {
                    position: to,
                    yaw: rotation.0,
                    pitch: rotation.1,
                },
            );
        }
        far
    }

    /// `ClientPacketListener.handleMoveVehicle`: the server put the root vehicle the player moves back (`absSnapTo`); returns it so its interpolation can be cancelled.
    pub(in crate::game::client_side) fn remote_move_vehicle(
        &mut self,
        position: [f64; 3],
        (yaw, pitch): (f32, f32),
    ) -> Option<EntityKey> {
        let root = self.driven_root()?;
        let at = Vec3::new(position[0], position[1], position[2]);
        // fallback: Entity.absSnapRotationTo clamps a pitch, it is not a wire id
        let rotation = (yaw % 360.0, pitch.clamp(-90.0, 90.0) % 360.0);
        self.write_vehicle_state(root, Some((at, rotation)), None, None, None);
        Some(root)
    }

    /// Writes `vel` as the motion of the boat `key` through one store edit.
    fn write_boat_velocity(&mut self, key: EntityKey, vel: Vec3) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_velocity(vel);
        }
        edit.commit();
    }

    /// `AbstractBoat.handleEntityEvent`: 71 and 72, a bubble column dragging the boat down or throwing it up.
    pub(in crate::game::client_side) fn remote_boat_event(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        event: i8,
    ) {
        let drag_down = event == sunrise_gameplay_common::game::boats_common::BUBBLE_DOWN_EVENT;
        if !drag_down && event != sunrise_gameplay_common::game::boats_common::BUBBLE_UP_EVENT {
            return;
        }
        let Some(key) = self
            .replica_key(id)
            .filter(|&key| lp.common.lv.bodies.boats.contains(key))
        else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key) else {
            return;
        };
        let mut vel = base.velocity;
        self.handle_bubble_column_effect(lp, key, drag_down, &mut vel);
        self.write_boat_velocity(key, vel);
    }

    /// `AbstractBoat.tick`: bubble columns, wobble and oars for every boat on this client.
    pub(in crate::game) fn tick_remote_boat_bubbles(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        ticks: impl Fn(EntityKey) -> bool,
    ) {
        let keys: Vec<EntityKey> = lp
            .common
            .lv
            .bodies
            .boats
            .iter()
            .map(|(key, _)| key)
            .filter(|&key| ticks(key))
            .collect();
        for key in keys {
            let driven = self.controls_vehicle(key);
            if !driven {
                // The non-authoritative copy keeps no motion for the next time this player steers it.
                self.write_boat_velocity(key, Vec3::ZERO);
                if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                    b.delta_rotation = 0.0;
                }
                self.refresh_boat_status(lp, key);
            }
            let Some(base) = self.client.replica_store.view().base(key) else {
                continue;
            };
            let (pos, mut vel, yaw) = (base.position(), base.velocity, base.yaw);
            let Some(boat) = lp.common.lv.bodies.boats.get(key) else {
                continue;
            };
            let touches = self.common.boat_bubble_columns(&lp.common, boat, pos);
            for pass in 0..2 {
                if pass == 1 && driven {
                    self.boat_second_step(lp, key, &mut vel);
                }
                for &column in &touches {
                    if column.surface {
                        if self.common.boat_splash_roll(&mut lp.common, key) {
                            self.boat_bubble_splash(lp, key);
                        }
                    } else if driven {
                        self.boat_inside_bubble_column(lp, key, column, &mut vel);
                    }
                }
            }
            self.write_boat_velocity(key, vel);
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                b.tick_bubble_wobble();
            }
            if let Some(b) = lp.common.lv.bodies.boats.get_mut(key) {
                let random = self
                    .client
                    .replica_store
                    .random_mut(key)
                    .expect("boat key is a live replica");
                Self::tick_boat_paddles(b, pos, yaw, random, &mut self.client.audio.0);
            }
        }
    }

    /// `LocalPlayer.aiStep` decides sprint after the rider's base tick sampled fluids.
    pub(in crate::game::client_side) fn remote_rider_sprint(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        keys: Keys,
        window: i32,
    ) -> sunrise_game_data::Result<()> {
        let mount = self.local_key().and_then(|local| {
            let source = self.live_fact_source(false);
            let facts = ReplicaFacts::new(&self.client.replicas, &source);
            let riding = self.client.replica_store.view().riding();
            riding
                .vehicle_of(ClientOccupant(local))
                .filter(|&vehicle| facts.is_admitted(vehicle.key()))
                .and_then(|_| riding.direct_controlled_vehicle(ClientOccupant(local), &facts))
                .map(ClientOccupant::key)
                .filter(|&vehicle| facts.is_mob(vehicle))
                .map(|vehicle| facts.kind(vehicle))
        });
        let can_sprint = mount.is_some_and(|kind| matches!(kind, vt::CAMEL | vt::CAMEL_HUSK));
        self.player_sprint_tick(lp, keys, window, Some((can_sprint, mount.is_some())))
    }

    /// `LivingEntity.travelRidden` on the controlling client: the mount moves on what the rider's previous tick latched, then the keys of this tick are latched for the next one.
    pub fn drive_mount(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        keys: Keys,
        jump: f32,
    ) {
        use sunrise_sim::mobs::equine;
        let old_pose = self.interpolate_driven_mount(lp, key);
        let Some(steer) = lp
            .common
            .lv
            .bodies
            .mobs
            .get(key)
            .map(|m| self.steers_mount(lp, m))
        else {
            return;
        };
        let (yaw, pitch) = (lp.common.pl.yaw, lp.common.pl.pitch);
        let walked = lp
            .common
            .pl
            .player
            .as_ref()
            .map_or([0.0; 2], |p| p.applied_input);
        let sprint = lp.common.pl.player.as_ref().is_some_and(|p| p.sprinting);
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        let last = m.rider.unwrap_or(equine::Rider {
            strafe: walked[0],
            forward: walked[1],
            ..Default::default()
        });
        m.rider = Some(equine::Rider {
            yaw,
            pitch,
            steer,
            sprint,
            client: false,
            ..last
        });
        let Some(mut base) = self.client.replica_store.view().base(key).copied() else {
            return;
        };
        let Some(mut synced) = self
            .client
            .replica_store
            .cold(key)
            .zip(self.client.replica_store.body(key))
            .and_then(|(cold, body)| sunrise_sim::mobs::MobSyncedWork::lend(&base, cold, body))
        else {
            return;
        };
        let Some(tick_old) = self.client.replicas.old_living(key) else {
            return;
        };
        let Some(mut mob) = lp.common.lv.bodies.mobs.remove(key) else {
            return;
        };
        mob.extra.client_side = true;
        let started = OldLiving {
            pos: base.position(),
            yaw: base.yaw,
            pitch: base.pitch,
            head_yaw: mob.head_yaw,
            body_yaw: mob.body_yaw,
        };
        let old = old_pose.map_or(started, |(pos, yaw, pitch)| OldLiving {
            pos,
            yaw,
            pitch,
            ..started
        });
        let mut lent = match sunrise_sim::health::LentLevel::take(&mut lp.common.lv.world) {
            Ok(lent) => lent,
            Err(refusal) => {
                log::warn!("Sunrise: driven mount tick skipped, level random is lent: {refusal:?}");
                lp.common.lv.bodies.mobs.insert(key, mob);
                return;
            }
        };
        let from = base.position();
        let mut events = Vec::new();
        let hooks = self.common.damage_hooks.client_side();
        {
            let side = self.client_mob_side(lp);
            let actors = crate::game::client_side::scoreboard_client::ClientActors::new(
                &self.client,
                &lp.common.lv,
            );
            let world = self.client_mob_world_base(lp, &[], &side, &actors);
            let mut level = self.predicting_damage_level(lp, &mut lent, &hooks);
            let _ = mob.drive_tick(
                tick_old.pos,
                old,
                &mut base,
                &mut synced,
                &world,
                &mut level,
                &mut events,
            );
        }
        if let Err(refusal) = lent.give_back(&mut lp.common.lv.world) {
            log::error!("Sunrise: driven mount could not settle the level random: {refusal:?}");
        }
        let on_ground = base.flags.contains(BaseFlags::ON_GROUND);
        let head_yaw = mob.head_yaw;
        let mut slots = self.client.replica_store.edit();
        if let Some(mut stored) = slots.synced(ClientOccupant(key)) {
            synced.write_back(&mob, &base, &mut stored);
        }
        slots.commit();
        lp.common.lv.bodies.mobs.insert(key, mob);
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.old_pos = old.pos;
            pose.old_yaw = old.yaw;
            pose.old_pitch = old.pitch;
            pose.head_yaw = head_yaw;
            pose.old_head_yaw = old.head_yaw;
            pose.old_body_yaw = old.body_yaw;
        }
        let to = base.position();
        self.write_vehicle_state(
            key,
            Some((to, (base.yaw, base.pitch))),
            Some(base.velocity),
            Some(on_ground),
            Some((
                base.flags.contains(BaseFlags::IN_WATER),
                base.flags.contains(BaseFlags::IN_LAVA),
            )),
        );
        if to != from
            && let Some(wire) = self.client.replicas.wire_of_key(key)
        {
            self.entity_section_step(lp, wire.get(), from.components(), to.components());
        }
        let [strafe, forward] =
            sunrise_game_data::move_input::modify_input(keys.direction(), None, None);
        if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
            if jump > 0.0 && equine::is_equine(m.species()) {
                equine::on_player_jump(m);
            }
            let pending = m.rider.map_or(0.0, |r| r.jump);
            m.rider = Some(equine::Rider {
                strafe,
                forward,
                yaw,
                pitch,
                jump: if jump > 0.0 { jump } else { pending },
                steer,
                sprint,
                jumping: keys.jump,
                sneak: keys.shift,
                client: false,
            });
        }
        let _ = self.handle_mob_events(lp, events);
    }

    /// The level a mount this client predicts is hurt in, with the client's hooks and the tags its server sent.
    pub fn predicting_damage_level<'a>(
        &'a self,
        lp: &'a crate::game::ClientTurn,
        lent: &'a mut sunrise_sim::health::LentLevel,
        hooks: &'a sunrise_sim::health::DamageHooks,
    ) -> sunrise_sim::health::DamageLevel<'a> {
        sunrise_sim::health::DamageLevel::lent(
            &lp.common.lv.world,
            self.common.level_data.game_time,
            self.common.pack.assets.registry,
            lent,
            self.client.remote.as_ref().and_then(|r| r.tags.as_ref()),
            None,
            hooks,
            self.client
                .remote
                .as_ref()
                .and_then(|r| r.tag_generation())
                .expect("a predicted mount's world has synced tags"),
            self,
        )
        .on_client(true)
    }
}

/// `LocalPlayer.sendRidingJump`: START_RIDING_JUMP with `floor(getJumpRidingScale() * 100)`.
pub fn riding_jump(player: i32, scale: f32) -> S {
    S::PlayerCommand(play::PlayerCommand {
        id: player,
        action: 3,
        data: (scale * 100.0).floor() as i32,
    })
}

/// `ServerboundMoveVehiclePacket.fromEntity`: where the vehicle this client moves is and how it is turned.
pub fn mount_move(base: &EntityBase) -> S {
    move_vehicle(
        base.position(),
        base.yaw,
        base.pitch,
        base.flags.contains(BaseFlags::ON_GROUND),
    )
}

fn move_vehicle(at: Vec3, yaw: f32, pitch: f32, on_ground: bool) -> S {
    S::MoveVehicle(play::MoveVehicleRequest {
        position: [at.x, at.y, at.z],
        yaw,
        pitch,
        on_ground,
    })
}

/// Avatar's VEHICLE attachment scales independently of the vehicle's seat.
pub fn generic_player_seat(at: glam::DVec3, before: glam::DVec3, scale: f32) -> (Vec3, Vec3) {
    let offset = 0.6 * f64::from(scale);
    (
        Vec3::new(at.x, at.y - offset, at.z),
        Vec3::new(before.x, before.y - offset, before.z),
    )
}
