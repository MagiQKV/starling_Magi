use crate::game::ClientGame;
use indexmap::IndexMap;
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_gameplay_common::game::minecarts::cart_seat;
use sunrise_gameplay_common::game::native_hooks::rider_position::GameHooks as _;
use sunrise_gameplay_common::game::passengers_common::{
    boat_seat_facing, player_box_top, seat_position_on_cushion, seat_position_on_tnt,
    vehicle_box_width,
};
use sunrise_gameplay_common::game::seats_common::Seat;
use sunrise_gameplay_common::minecart_seat::cart_seat_offset;
use sunrise_level::camera_math::wrap_degrees;
use sunrise_level::fast_hash::FxHashMap;
use sunrise_sim::mobs::MobRides as _;
use sunrise_sim::mobs::drops::is_animal;
use sunrise_sim::mobs::riders;
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

/// The mobs riding each vehicle, vehicles in the mob store's order.
type Riding = IndexMap<EntityKey, Vec<EntityKey>>;

/// `EntityType.CUSHION`'s `PASSENGER` attachment height.
const CUSHION_PASSENGER_Y: f32 = 0.25;

/// A rider's index among `order` and the passenger count (`getPassengers().indexOf` and `size`), the first seat of one for a rider not aboard.
fn passenger_place(order: &[u32], rider: Option<u32>) -> (usize, usize) {
    let index = rider
        .and_then(|rider| order.iter().position(|&id| id == rider))
        .unwrap_or(0);
    (index, order.len().max(1))
}

impl ClientGame<'_> {
    /// The replica's base, copied out of the client store.
    fn client_replica_base(&self, key: EntityKey) -> Option<EntityBase> {
        self.client.replica_store.view().base(key).copied()
    }

    /// Client-side seat for a remote general entity row, at its base (its old pose when `previous`).
    pub(in crate::game) fn client_general_seat(&self, id: u32, previous: bool) -> Option<Seat> {
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let type_slot = self
            .client
            .remote
            .as_ref()?
            .general
            .rows
            .get(&(id as i32))?
            .type_slot;
        let (at, yaw) = if previous {
            let pose = self.client.replicas.live_pose(key)?;
            (pose.old_pos, pose.old_yaw)
        } else {
            let base = self.client_replica_base(key)?;
            (base.position(), base.yaw)
        };
        Some(Seat::general(type_slot, at, yaw))
    }

    pub(in crate::game) fn remote_rider_position_override(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        let slot = self
            .client
            .remote
            .as_ref()?
            .general
            .rows
            .get(&(vehicle as i32))?
            .type_slot;
        self.rider_position_override(lp, slot, vehicle, rider)
    }

    /// Client-side non-steerable seat lookup (remote general row, armor stand, or kept entity).
    pub(in crate::game::client_side) fn client_seat(
        &self,
        lp: &crate::game::ClientTurn,
        id: u32,
    ) -> Option<Seat> {
        if let Some(seat) = self.client_general_seat(id, false) {
            return Some(seat);
        }
        let key = self.client.replicas.key_by_wire_i32(id as i32)?;
        let a = lp.common.lv.bodies.armor_stands.get(key)?;
        let (height, width) = if a.marker {
            (0.0, 0.0)
        } else if a.small {
            (f64::from(0.9875_f32), 0.25)
        } else {
            (f64::from(1.975_f32), 0.5)
        };
        let position = self.client_replica_base(key)?.position();
        Some(Seat {
            position,
            height,
            width,
            attachment: [0.0, height, 0.0],
            yaw: 0.0,
        })
    }

    /// Client-side passenger order: the riding graph's seat order.
    pub(in crate::game::client_side) fn client_passenger_order(&self, vehicle: u32) -> Vec<u32> {
        let Some(key) = self.client.replicas.key_by_wire_i32(vehicle as i32) else {
            return Vec::new();
        };
        self.client
            .replica_store
            .view()
            .riding()
            .passengers_of(ClientOccupant(key))
            .iter()
            .filter_map(|&rider| self.client.replicas.wire_of_key(rider.key()))
            .map(|id| id.get())
            .collect()
    }

    /// Client-side seat index and passenger count on `vehicle`.
    pub(in crate::game::client_side) fn client_passenger_place(
        &self,
        vehicle: u32,
        rider: u32,
    ) -> (usize, usize) {
        passenger_place(&self.client_passenger_order(vehicle), Some(rider))
    }

    /// The mobs riding each vehicle in the riding graph, in the mobs' order.
    fn client_riding_mobs(&self, lp: &crate::game::ClientTurn) -> Riding {
        let mut riding = Riding::new();
        let graph = self.client.replica_store.view().riding();
        for (key, _) in lp.common.lv.bodies.mobs.iter() {
            if let Some(vehicle) = graph.vehicle_of(ClientOccupant(key)) {
                riding.entry(vehicle.key()).or_default().push(key);
            }
        }
        riding
    }

    /// Places the mob riders of a boat, minecart, primed TNT or cushion, which seat their own riders.
    fn client_seat_vehicle_mobs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        riders: &[EntityKey],
    ) {
        let Some(base) = self.client_replica_base(vehicle) else {
            return;
        };
        let Some(width) = vehicle_box_width(base.kind) else {
            return;
        };
        let Some(pose) = self.client.replicas.live_pose(vehicle) else {
            return;
        };
        let (old, old_yaw) = (pose.old_pos, pose.old_yaw);
        let bodies = &lp.common.lv.bodies;
        if bodies.boats.contains(vehicle) {
            self.client_seat_boat_mobs(lp, vehicle, riders, (base, old, old_yaw), width);
        } else if bodies.carts.contains(vehicle) {
            self.client_seat_cart_mobs(lp, vehicle, riders, (base, old), width);
        } else if bodies.tnts.contains(vehicle) {
            self.client_seat_tnt_mobs(lp, vehicle, riders, (base, old), width);
        } else if bodies.cushions.contains(vehicle) {
            self.client_seat_cushion_mobs(lp, riders, base.position(), width);
        }
    }

    fn client_seat_boat_mobs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        riders: &[EntityKey],
        (base, old, old_yaw): (EntityBase, Vec3, f32),
        width: f32,
    ) {
        let mobs: Vec<EntityKey> = riders
            .iter()
            .copied()
            .filter(|&key| {
                lp.common.lv.bodies.mobs.get(key).is_some()
                    && self
                        .client_replica_base(key)
                        .is_some_and(|b| !b.is_removed())
                    && sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, key)
                        .is_some_and(|s| s.alive())
            })
            .collect();
        if mobs.is_empty() {
            return;
        }
        let wire = base.id.get();
        let order = self.client_passenger_order(wire);
        let count = order.len().max(mobs.len());
        let Some(b) = lp.common.lv.bodies.boats.get_mut(vehicle) else {
            return;
        };
        b.yaw = base.yaw;
        b.previous = old;
        b.previous_yaw = old_yaw;
        let b = &*b;
        let full = count == b.max_passengers();
        let delta = b.delta_rotation;
        let boat_box = b.bounds_at(base.position());
        let ridden = sunrise_sim::motion::RiddenBoat {
            under_water: b.under_water(),
            max_y: boat_box.max_position().y,
        };
        let mut seats = Vec::with_capacity(mobs.len());
        for (n, &key) in mobs.iter().enumerate() {
            let Some(rider) = self.client.replicas.wire_of_key(key).map(|id| id.get()) else {
                continue;
            };
            let Some(m) = lp.common.lv.bodies.mobs.get(key) else {
                continue;
            };
            let animal = is_animal(m.species());
            let offset = riders::vehicle_attachment(m, width);
            let index = order.iter().position(|&id| id == rider).unwrap_or(n);
            let turns = !self.items().entity_type_tags.has_bit(
                m.kind.flags.entity_tag_slot,
                sunrise_items::items::EntityTypeTags::CAN_TURN_IN_BOATS,
            );
            seats.push((
                key,
                offset,
                b.seat(base.position(), index, count, animal, offset, false),
                b.seat(base.position(), index, count, animal, offset, true),
                turns.then(|| boat_seat_facing(base.yaw, old_yaw, animal, full, rider)),
            ));
        }
        for (key, offset, at, previous, facing) in seats {
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            m.seated(wire, offset, boat_box);
            m.fluids.boat = Some((wire, ridden));
            m.extra.passenger = true;
            self.place_replica(key, at, previous);
            self.unground_replica(key);
            m.ai.nav.stop();
            let Some((body, previous_body)) = facing else {
                continue;
            };
            m.head_yaw += delta;
            m.body_yaw = body;
            self.turn_replica(key, body, previous_body);
            self.set_old_body_yaw(key, previous_body);
            let limit = m.kind.max_head_y_rot;
            let d = wrap_degrees(body - m.head_yaw);
            m.head_yaw += d - d.clamp(-limit, limit);
            if let Some(pose) = self.client.replicas.live_pose_mut(key) {
                pose.head_yaw = m.head_yaw;
            }
        }
    }

    fn client_seat_cart_mobs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        riders: &[EntityKey],
        (base, old): (EntityBase, Vec3),
        width: f32,
    ) {
        let Some(cart) = lp.common.lv.bodies.carts.get(vehicle) else {
            return;
        };
        let cart_box = cart.bounds_at(base.position());
        for &key in riders {
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let attachment = riders::vehicle_attachment(m, width);
            let offset = cart_seat_offset(m.species(), attachment);
            m.seated(base.id.get(), attachment, cart_box);
            m.extra.passenger = true;
            self.place_replica(
                key,
                cart_seat(base.position(), offset),
                cart_seat(old, offset),
            );
            self.unground_replica(key);
            m.ai.nav.stop();
        }
    }

    fn client_seat_tnt_mobs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        vehicle: EntityKey,
        riders: &[EntityKey],
        (base, old): (EntityBase, Vec3),
        width: f32,
    ) {
        let Some(tnt) = lp.common.lv.bodies.tnts.get(vehicle) else {
            return;
        };
        let tnt_box = tnt.bounds_at(base.position());
        for &key in riders {
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let offset = riders::vehicle_attachment(m, width);
            m.seated(base.id.get(), offset, tnt_box);
            m.extra.passenger = true;
            self.place_replica(
                key,
                seat_position_on_tnt(base.position(), offset),
                seat_position_on_tnt(old, offset),
            );
            self.unground_replica(key);
            m.ai.nav.stop();
        }
    }

    fn client_seat_cushion_mobs(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        riders: &[EntityKey],
        cushion: Vec3,
        width: f32,
    ) {
        for &key in riders {
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                continue;
            };
            let at = seat_position_on_cushion(cushion, riders::vehicle_attachment(m, width));
            m.extra.passenger = true;
            self.place_replica(key, at, at);
            self.unground_replica(key);
            m.ai.nav.stop();
        }
    }

    /// Whether the vehicle's own seating pass places its mob riders.
    fn client_seats_own_riders(lp: &crate::game::ClientTurn, vehicle: EntityKey) -> bool {
        let bodies = &lp.common.lv.bodies;
        bodies.boats.contains(vehicle)
            || bodies.carts.contains(vehicle)
            || bodies.cushions.contains(vehicle)
            || bodies.tnts.contains(vehicle)
    }

    fn client_seat_static_mobs(&mut self, lp: &mut crate::game::ClientTurn, riding: &Riding) {
        for (&vehicle_key, keys) in riding {
            let Some(vehicle) = self
                .client
                .replicas
                .wire_of_key(vehicle_key)
                .map(|id| id.get())
            else {
                continue;
            };
            let Some(seat) = self.client_seat(lp, vehicle) else {
                continue;
            };
            for &key in keys {
                if self.client.local_chain_seated.contains(&key) {
                    continue;
                }
                let Some(rider) = self.client.replicas.wire_of_key(key) else {
                    continue;
                };
                let position = self.remote_rider_position_override(lp, vehicle, rider.get());
                let Some(mob) = lp.common.lv.bodies.mobs.get_mut(key) else {
                    continue;
                };
                let at = match position {
                    Some(at) => at,
                    None => seat.passenger_position(riders::vehicle_attachment(mob, seat.width)),
                };
                mob.extra.passenger = true;
                self.place_replica(key, at, at);
                self.unground_replica(key);
                mob.ai.nav.stop();
            }
        }
    }

    /// Client-side `Entity.positionRider` for a general passenger, whose own vehicle attachment is zero.
    pub(in crate::game) fn client_general_passenger_position(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: u32,
        rider: u32,
    ) -> Option<Vec3> {
        if let Some(seat) = self.client_seat(lp, vehicle) {
            return Some(
                self.remote_rider_position_override(lp, vehicle, rider)
                    .unwrap_or_else(|| seat.passenger_position(0.0)),
            );
        }
        let key = self.client.replicas.key_by_wire_i32(vehicle as i32);
        if let Some(k) = key
            && let Some(b) = lp.common.lv.bodies.boats.get(k)
        {
            let base = self.client_replica_base(k)?;
            let (index, count) = self.client_passenger_place(vehicle, rider);
            return Some(crate::game::client_side::boats_client::boat_seat_at(
                b,
                base.position(),
                base.yaw,
                index,
                count,
                false,
                0.0,
            ));
        }
        if let Some(k) = key
            && lp.common.lv.bodies.carts.contains(k)
        {
            let position = self.client_replica_base(k)?.position();
            return Some(super::minecarts::cart_general_seat(position));
        }
        if let Some(k) = key
            && vehicle != 0
            && lp.common.lv.bodies.tnts.contains(k)
        {
            let position = self.client_replica_base(k)?.position();
            return Some(sunrise_gameplay_common::game::tnt_common::tnt_general_seat(
                position,
            ));
        }
        if let Some(k) = key
            && let Some(v) = lp.common.lv.bodies.mobs.get(k)
            && let Some(base) = self.client_replica_base(k).filter(|b| !b.is_removed())
        {
            let (index, count) = self.client_passenger_place(vehicle, rider);
            let attachment = sunrise_gameplay_common::game::CommonGame::mob_passenger_attachment(
                v, &base, false, index, count,
            );
            return Some(riders::seat(attachment, 0.0, base.position(), base.yaw));
        }
        let at = self.client_passenger_riding_position_for(
            lp,
            vehicle,
            Some(rider),
            None,
            None,
            &FxHashMap::default(),
        )?;
        Some(Vec3::new(at.x, at.y, at.z))
    }

    /// `EntityAttachment.PASSENGER`'s fallback for a type that declares none: the top of its box.
    fn box_top_attachment(&self, lp: &crate::game::ClientTurn, key: EntityKey) -> Option<f64> {
        let bodies = &lp.common.lv.bodies;
        let height = if bodies.falling.contains(key) || bodies.tnts.contains(key) {
            0.98_f32
        } else if bodies.items.contains(key) {
            0.25
        } else if bodies.crystals.contains(key) {
            2.0
        } else if bodies.dragons.contains(key) {
            3.0
        } else if bodies.cushions.contains(key) {
            CUSHION_PASSENGER_Y
        } else {
            return None;
        };
        Some(f64::from(height))
    }

    /// Client-side `Entity.getPassengerRidingPosition` for the local player as the rider.
    pub(in crate::game) fn client_passenger_riding_position(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: u32,
        me: Option<u32>,
        own_seat: Option<Vec3>,
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
    ) -> Option<glam::DVec3> {
        let rider = self.client.replicas.local_id().map(|id| id.wire.get());
        self.client_passenger_riding_position_for(lp, vehicle, rider, me, own_seat, index)
    }

    /// Client-side `Entity.getPassengerRidingPosition` of `vehicle` for the passenger with wire id `rider`.
    pub(in crate::game) fn client_passenger_riding_position_for(
        &self,
        lp: &crate::game::ClientTurn,
        vehicle: u32,
        rider: Option<u32>,
        me: Option<u32>,
        own_seat: Option<Vec3>,
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
    ) -> Option<glam::DVec3> {
        self.client_passenger_riding_position_inner(
            lp,
            (vehicle, rider),
            me,
            own_seat,
            index,
            &mut Vec::new(),
        )
    }

    pub(in crate::game::client_side) fn client_passenger_riding_position_inner(
        &self,
        lp: &crate::game::ClientTurn,
        (vehicle, rider): (u32, Option<u32>),
        me: Option<u32>,
        own_seat: Option<Vec3>,
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
        path: &mut Vec<u32>,
    ) -> Option<glam::DVec3> {
        if path.len() >= 64 || path.contains(&vehicle) {
            return None;
        }
        path.push(vehicle);
        if Some(vehicle) == me {
            let at = own_seat?;
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        let wire_key = self.client.replicas.key_by_wire_i32(vehicle as i32);
        if let Some(k) = index.get(&vehicle).copied().or(wire_key)
            && let Some(v) = lp.common.lv.bodies.mobs.get(k)
        {
            let base = self.client_replica_base(k)?;
            // Another player: the top of its box for the pose its server synced.
            let attachment = if &*v.kind.id == "minecraft:player" {
                [
                    0.0,
                    player_box_top(v.extra.synced_pose, riders::scale(v)),
                    0.0,
                ]
            } else {
                let (seat, count) = passenger_place(&self.client_passenger_order(vehicle), rider);
                sunrise_gameplay_common::game::CommonGame::mob_passenger_attachment(
                    v, &base, false, seat, count,
                )
            };
            let at = riders::seat(attachment, 0.0, base.position(), base.yaw);
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(d) = self.display(vehicle as i32) {
            return if let Some(parent) = self.client_entity_vehicle(vehicle) {
                self.client_passenger_riding_position_inner(
                    lp,
                    (parent, Some(vehicle)),
                    me,
                    own_seat,
                    index,
                    path,
                )
            } else {
                Some(d.position())
            };
        }
        if let Some(i) = self.client.interactions.get(&(vehicle as i32)) {
            if let Some(parent) = i.vehicle {
                return self.client_passenger_riding_position_inner(
                    lp,
                    (parent, Some(vehicle)),
                    me,
                    own_seat,
                    index,
                    path,
                );
            }
            let at = i.position;
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(k) = wire_key
            && let Some(b) = lp.common.lv.bodies.boats.get(k)
        {
            let base = self.client_replica_base(k)?;
            let (seat, count) = passenger_place(&self.client_passenger_order(vehicle), rider);
            let at = crate::game::client_side::boats_client::boat_seat_at(
                b,
                base.position(),
                base.yaw,
                seat,
                count,
                false,
                0.0,
            );
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(k) = wire_key
            && lp.common.lv.bodies.carts.contains(k)
        {
            let position = self.client_replica_base(k)?.position();
            let at = sunrise_gameplay_common::game::minecarts::player_cart_seat(position);
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        if let Some(k) = wire_key
            && let Some(a) = lp.common.lv.bodies.armor_stands.get(k)
        {
            let height = if a.marker {
                0.0
            } else if a.small {
                f64::from(0.9875_f32)
            } else {
                f64::from(1.975_f32)
            };
            let parent = self
                .client
                .replica_store
                .view()
                .riding()
                .vehicle_of(ClientOccupant(k))
                .and_then(|v| self.client.replicas.wire_of_key(v.key()))
                .map(|id| id.get());
            let at = if let Some(parent) = parent {
                self.client_passenger_riding_position_inner(
                    lp,
                    (parent, Some(vehicle)),
                    me,
                    own_seat,
                    index,
                    path,
                )?
            } else {
                let p = self.client_replica_base(k)?.position();
                glam::DVec3::new(p.x, p.y, p.z)
            };
            return Some(at + glam::DVec3::Y * height);
        }
        if let Some(seat) = self.client_general_seat(vehicle, false) {
            let at = seat.passenger_position(0.0);
            return Some(glam::DVec3::new(at.x, at.y, at.z));
        }
        // Any other tracked entity sits on its feet; an area effect cloud is
        // 0.5 tall, and ModelEngine parks a model's pivot half a block below
        // its feet for exactly that.
        let key = wire_key?;
        let base = self.client_replica_base(key)?;
        let kind = sunrise_sim::store::classes_generated::kind_spec(base.kind)?.id;
        let position = if let Some(parent) = self
            .client
            .replica_store
            .view()
            .riding()
            .vehicle_of(ClientOccupant(key))
            .map(ClientOccupant::key)
        {
            let parent_wire = self.client.replicas.wire_of_key(parent)?.get();
            let at = self.client_passenger_riding_position_inner(
                lp,
                (parent_wire, Some(vehicle)),
                me,
                own_seat,
                index,
                path,
            )?;
            [at.x, at.y, at.z]
        } else {
            let p = base.position();
            [p.x, p.y, p.z]
        };
        let lift = if kind == "minecraft:area_effect_cloud" {
            0.5
        } else if kind == "minecraft:player" {
            // A player this client has no copy of yet, so no synced pose: standing.
            player_box_top(0, 1.0)
        } else {
            self.box_top_attachment(lp, key).unwrap_or(0.0)
        };
        Some(glam::DVec3::new(
            position[0],
            position[1] + lift,
            position[2],
        ))
    }

    /// Places one mob on the vehicle it rides: a mob in `index`, else any other tracked entity.
    fn client_seat_mounted_mob(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        (key, vehicle_key, v): (EntityKey, EntityKey, u32),
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
    ) {
        let Some(&j) = index.get(&v) else {
            if Self::client_seats_own_riders(lp, vehicle_key)
                || self.client_general_seat(v, false).is_some()
            {
                return;
            }
            let me = self.client.replicas.local_id().map(|id| id.wire.get());
            let own_seat = lp.common.pl.player.as_ref().map(|p| {
                p.position
                    .add_vector(Vec3::new(0.0, f64::from(p.dimensions.height), 0.0))
            });
            let rider_wire = self.client.replicas.wire_of_key(key).map(|id| id.get());
            let Some(at) =
                self.client_passenger_riding_position_for(lp, v, rider_wire, me, own_seat, index)
            else {
                return;
            };
            let Some(old) = self.client.replicas.live_pose(key).map(|p| p.old_pos) else {
                return;
            };
            let Some(rider) = lp.common.lv.bodies.mobs.get(key) else {
                return;
            };
            let offset = riders::vehicle_attachment(rider, 0.0);
            let before = self
                .display(v as i32)
                .map(|d| d.previous_position())
                .unwrap_or_else(|| glam::DVec3::new(old.x, old.y + offset, old.z));
            let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
                return;
            };
            let seat = Vec3::new(at.x, at.y, at.z);
            m.seated(v, offset, Aabb::new(seat, seat));
            m.extra.passenger = true;
            self.place_replica(
                key,
                Vec3::new(at.x, at.y - offset, at.z),
                Vec3::new(before.x, before.y - offset, before.z),
            );
            self.unground_replica(key);
            m.ai.nav.stop();
            return;
        };
        let Some(vehicle) = lp.common.lv.bodies.mobs.get(j) else {
            return;
        };
        let Some(rider) = lp.common.lv.bodies.mobs.get(key) else {
            return;
        };
        let Some(rider_wire) = self.client.replicas.wire_of_key(key) else {
            return;
        };
        let place = if sunrise_sim::mobs::camel::is_camel(vehicle.species())
            || vehicle.species() == sunrise_sim::mobs::Species::HappyGhast
            || vehicle.kind.passenger_attachments.len() > 1
        {
            self.client_passenger_place(v, rider_wire.get())
        } else {
            (0, 1)
        };
        let Some(vehicle_base) = self.client_replica_base(j) else {
            return;
        };
        let attach = sunrise_gameplay_common::game::CommonGame::mob_passenger_attachment(
            vehicle,
            &vehicle_base,
            sunrise_sim::mobs::drops::is_animal(rider.species()),
            place.0,
            place.1,
        );
        let Some(vehicle_pose) = self.client.replicas.live_pose(j) else {
            return;
        };
        let old = vehicle_pose.old_living();
        let (pos, prev) = (vehicle_base.position(), old.pos);
        let (yaw, prev_yaw) = (vehicle_base.yaw, old.yaw);
        let (body, prev_body) = (vehicle.body_yaw, old.body_yaw);
        let Some(rider_base) = self.client_replica_base(key) else {
            return;
        };
        let Some(vehicle_synced) = sunrise_sim::mobs::mob_synced_ref(&self.client.replica_store, j)
        else {
            return;
        };
        let controlling = riders::controls_vehicle(
            vehicle_synced,
            &rider_base,
            vehicle.rider.is_some() || self.local_vehicle() == Some(v),
            self.items().entity_type_tags.has_bit(
                rider.kind.flags.entity_tag_slot,
                sunrise_items::items::EntityTypeTags::NON_CONTROLLING_RIDER,
            ),
            self.mob_rides().first_passenger(v),
        );
        let takes_body = riders::takes_vehicle_body(vehicle, rider, controlling);
        let vehicle_width = vehicle.width();
        let vehicle_box = vehicle.bounds(&vehicle_base);
        let offset = riders::vehicle_attachment(rider, vehicle_width);
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        m.seated(v, offset, vehicle_box);
        m.extra.passenger = true;
        self.place_replica(
            key,
            riders::seat(attach, offset, pos, yaw),
            riders::seat(attach, offset, prev, prev_yaw),
        );
        self.unground_replica(key);
        if takes_body {
            m.body_yaw = body;
            self.set_old_body_yaw(key, prev_body);
        }
        m.extra.vehicle_body = Some((v, prev_body, body));
        m.ai.nav.stop();
    }

    /// Client-side `Entity.positionRider` for mobs, displays, interactions, and stands.
    pub fn client_position_riders(&mut self, lp: &mut crate::game::ClientTurn) {
        {
            let graph = self.client.replica_store.view().riding();
            for (key, m) in lp.common.lv.bodies.mobs.iter_mut() {
                if !graph.is_passenger(ClientOccupant(key)) {
                    m.extra.passenger = false;
                }
            }
        }
        let riding = self.client_riding_mobs(lp);
        for (&vehicle, riders) in &riding {
            self.client_seat_vehicle_mobs(lp, vehicle, riders);
        }
        // LOOKUP: a mob by wire id
        let index: FxHashMap<u32, EntityKey> = lp
            .common
            .lv
            .bodies
            .mobs
            .iter()
            .filter_map(|(key, _)| Some((self.client.replicas.wire_of_key(key)?.get(), key)))
            .collect();
        let mounted: Vec<(EntityKey, EntityKey, u32)> = riding
            .iter()
            .flat_map(|(&vehicle, riders)| {
                let wire = self.client.replicas.wire_of_key(vehicle).map(|id| id.get());
                riders
                    .iter()
                    .filter_map(move |&key| Some((key, vehicle, wire?)))
            })
            .collect();
        // Seat non-mob-backed rows before mobs use them as vehicles.
        self.position_remote_general_passengers(lp, false);
        self.client_seat_static_mobs(lp, &riding);
        // Riders of riders settle over a few passes.
        for _ in 0..3 {
            for &mounted_mob in &mounted {
                self.client_seat_mounted_mob(lp, mounted_mob, &index);
            }
        }
        // Seat mob-backed rows only after the mobs have reached their seats.
        self.position_remote_general_passengers(lp, true);
        let me = self.client.replicas.local_id().map(|id| id.wire.get());
        let own_seat = lp.common.pl.player.as_ref().map(|p| {
            p.position
                .add_vector(Vec3::new(0.0, f64::from(p.dimensions.height), 0.0))
        });
        for _ in 0..3 {
            let mut places: Vec<(u32, u32)> = self
                .displays()
                .filter_map(|d| Some((d.wire as u32, self.client_entity_vehicle(d.wire as u32)?)))
                .chain(
                    self.client
                        .interactions
                        .iter()
                        .filter_map(|(&id, i)| Some((id as u32, i.vehicle?))),
                )
                .collect();
            places.sort_unstable();
            places.dedup();
            // LOOKUP: a passenger's seat by its wire id and its vehicle's
            let seat_at: FxHashMap<(u32, u32), glam::DVec3> = places
                .into_iter()
                .filter_map(|(rider, v)| {
                    self.client_passenger_riding_position_for(
                        lp,
                        v,
                        Some(rider),
                        me,
                        own_seat,
                        &index,
                    )
                    .map(|at| ((rider, v), at))
                })
                .collect();
            let seated: Vec<(EntityKey, i32, glam::DVec3)> = self
                .displays()
                .filter_map(|d| {
                    let vehicle = self.client_entity_vehicle(d.wire as u32)?;
                    Some((d.key, d.wire, *seat_at.get(&(d.wire as u32, vehicle))?))
                })
                .collect();
            for (key, id, at) in seated {
                self.client_seat_display(key, id, at);
            }
            let seated_interactions: Vec<(i32, glam::DVec3)> = self
                .client
                .interactions
                .iter()
                .filter_map(|(&id, i)| Some((id, *seat_at.get(&(id as u32, i.vehicle?))?)))
                .collect();
            for (id, at) in seated_interactions {
                self.client_seat_interaction(id, at);
            }
        }
        let stands: Vec<(EntityKey, u32)> = {
            let graph = self.client.replica_store.view().riding();
            lp.common
                .lv
                .bodies
                .armor_stands
                .iter()
                .filter_map(|(key, _)| {
                    let vehicle = graph.vehicle_of(ClientOccupant(key))?;
                    let wire = self.client.replicas.wire_of_key(vehicle.key())?.get();
                    Some((key, wire))
                })
                .collect()
        };
        for (key, vehicle) in stands {
            self.client_seat_stand(lp, key, vehicle, (me, own_seat), &index);
        }
        self.sync_seated_pick_sections(lp);
        self.client.local_chain_seated.clear();
    }

    /// Seats a display on its vehicle's passenger point and files it in its pick section.
    fn client_seat_display(&mut self, key: EntityKey, id: i32, at: glam::DVec3) {
        self.ride_display(key, at);
        self.client
            .client_pick
            .sections
            .get_mut()
            .move_id(id as u32, at.to_array());
    }

    /// Seats an interaction on its vehicle's passenger point, syncing pick sections and replica base.
    fn client_seat_interaction(&mut self, id: i32, at: glam::DVec3) {
        let Some(interaction) = self.client.interactions.get_mut(&id) else {
            return;
        };
        crate::game::client_side::interactions::ride_to(interaction, at);
        let pos = Vec3::new(at.x, at.y, at.z);
        self.pick_section_move(id as u32, pos.components());
        if let Some(key) = self.client.replicas.key_by_wire_i32(id) {
            let mut edit = self.client.replica_store.edit();
            edit.set_position(ClientOccupant(key), pos);
            edit.commit();
        }
    }

    /// Seats an armor stand on the passenger point of `vehicle`.
    fn client_seat_stand(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        key: EntityKey,
        vehicle: u32,
        (me, own_seat): (Option<u32>, Option<Vec3>),
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
    ) {
        let stand = self.client.replicas.wire_of_key(key).map(|id| id.get());
        let Some(at) =
            self.client_passenger_riding_position_for(lp, vehicle, stand, me, own_seat, index)
        else {
            return;
        };
        let Some(old) = self.client.replicas.live_pose(key).map(|p| p.old_pos) else {
            return;
        };
        let before = index
            .get(&vehicle)
            .and_then(|&j| {
                let v = lp.common.lv.bodies.mobs.get(j)?;
                let pose = self.client.replicas.live_pose(j)?;
                let vehicle_base = self.client_replica_base(j)?;
                let (seat, count) = passenger_place(&self.client_passenger_order(vehicle), stand);
                let attachment =
                    sunrise_gameplay_common::game::CommonGame::mob_passenger_attachment(
                        v,
                        &vehicle_base,
                        false,
                        seat,
                        count,
                    );
                Some(riders::seat(attachment, 0.0, pose.old_pos, pose.old_yaw))
            })
            .unwrap_or(old);
        let at = Vec3::new(at.x, at.y, at.z);
        if let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) {
            a.previous = before;
        }
        self.place_replica(key, at, before);
    }

    /// The vehicles the local player rides, each with the vehicle carrying it, the root's rider first.
    fn local_vehicle_chain(&self) -> Vec<(EntityKey, EntityKey)> {
        let graph = self.client.replica_store.view().riding();
        let mut chain = Vec::new();
        let mut rider = self.local_vehicle_key();
        while let Some(key) = rider
            && chain.len() < 64
        {
            rider = graph
                .vehicle_of(ClientOccupant(key))
                .map(ClientOccupant::key);
            if let Some(vehicle) = rider {
                chain.push((key, vehicle));
            }
        }
        chain.reverse();
        chain
    }

    /// `Entity.positionRider` for the vehicles the local player rides alone, root first; every other rider waits for `client_position_riders`, which skips the mobs and general rows seated here.
    pub(in crate::game) fn client_position_local_chain(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        self.client.local_chain_seated.clear();
        let chain = self.local_vehicle_chain();
        // LOOKUP: a mob vehicle of the chain by wire id
        let index: FxHashMap<u32, EntityKey> = chain
            .iter()
            .filter(|(_, vehicle)| lp.common.lv.bodies.mobs.contains(*vehicle))
            .filter_map(|&(_, vehicle)| {
                Some((self.client.replicas.wire_of_key(vehicle)?.get(), vehicle))
            })
            .collect();
        for (rider, vehicle) in chain {
            self.client_seat_chain_rider(lp, rider, vehicle, &index);
        }
    }

    /// Seats one rider of the local player's chain on `vehicle` as `client_position_riders` seats its kind.
    fn client_seat_chain_rider(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        rider: EntityKey,
        vehicle: EntityKey,
        index: &FxHashMap<u32, EntityKey>, // LOOKUP
    ) {
        let (Some(vehicle_wire), Some(rider_wire)) = (
            self.client.replicas.wire_of_key(vehicle).map(|id| id.get()),
            self.client.replicas.wire_of_key(rider).map(|id| id.get()),
        ) else {
            return;
        };
        if lp.common.lv.bodies.mobs.contains(rider) {
            let mut riding = Riding::new();
            riding.insert(vehicle, vec![rider]);
            self.client_seat_vehicle_mobs(lp, vehicle, &riding[&vehicle]);
            self.client_seat_static_mobs(lp, &riding);
            self.client_seat_mounted_mob(lp, (rider, vehicle, vehicle_wire), index);
            self.client.local_chain_seated.push(rider);
        } else if self
            .client
            .remote
            .as_ref()
            .is_some_and(|r| r.general.rows.contains_key(&(rider_wire as i32)))
        {
            self.client.local_chain_seated.push(rider);
            self.client_seat_general_row(lp, rider, rider_wire, vehicle_wire);
        } else if self.display_key(rider_wire as i32).is_some() {
            if let Some(at) = self.client_passenger_riding_position_for(
                lp,
                vehicle_wire,
                Some(rider_wire),
                None,
                None,
                index,
            ) {
                self.client_seat_display(rider, rider_wire as i32, at);
            }
        } else if self.client.interactions.contains_key(&(rider_wire as i32)) {
            if let Some(at) = self.client_passenger_riding_position_for(
                lp,
                vehicle_wire,
                Some(rider_wire),
                None,
                None,
                index,
            ) {
                self.client_seat_interaction(rider_wire as i32, at);
            }
        } else if lp.common.lv.bodies.armor_stands.contains(rider) {
            self.client_seat_stand(lp, rider, vehicle_wire, (None, None), index);
        }
    }

    /// Seats one general row on `vehicle` as `position_remote_general_passengers` seats it.
    fn client_seat_general_row(
        &mut self,
        lp: &crate::game::ClientTurn,
        key: EntityKey,
        id: u32,
        vehicle: u32,
    ) {
        let Some(at) = self.client_general_passenger_position(lp, vehicle, id) else {
            return;
        };
        let Some(row) = self
            .client
            .remote
            .as_mut()
            .and_then(|remote| remote.general.rows.get_mut(&(id as i32)))
        else {
            return;
        };
        row.position = [at.x, at.y, at.z];
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), at);
        edit.commit();
    }

    /// Armor stands riding the local player, on the top of its box.
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn seat_own_stands(
        &mut self,
        lp: &mut crate::game::ClientTurn,
    ) {
        let (Some(me), Some(p)) = (
            self.client.replicas.local().map(|(key, _)| key),
            lp.common.pl.player.as_ref(),
        ) else {
            return;
        };
        let up = Vec3::new(0.0, f64::from(p.dimensions.height), 0.0);
        let (at, before) = (
            p.position.add_vector(up),
            self.common.previous_position.add_vector(up),
        );
        let stands: Vec<EntityKey> = {
            let graph = self.client.replica_store.view().riding();
            lp.common
                .lv
                .bodies
                .armor_stands
                .iter()
                .filter(|&(key, _)| {
                    graph.vehicle_of(ClientOccupant(key)) == Some(ClientOccupant(me))
                })
                .map(|(key, _)| key)
                .collect()
        };
        for key in stands {
            if let Some(a) = lp.common.lv.bodies.armor_stands.get_mut(key) {
                a.previous = before;
            }
            self.place_replica(key, at, before);
        }
    }

    /// Places a replica at `at` with its old pose at `old` and its velocity stopped.
    fn place_replica(&mut self, key: EntityKey, at: Vec3, old: Vec3) {
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.old_pos = old;
        }
        let mut edit = self.client.replica_store.edit();
        edit.set_position(ClientOccupant(key), at);
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_velocity(Vec3::ZERO);
        }
        edit.commit();
    }

    /// Turns a replica to `yaw`, its old pose at `old_yaw`, keeping its pitch.
    fn turn_replica(&mut self, key: EntityKey, yaw: f32, old_yaw: f32) {
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.old_yaw = old_yaw;
        }
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            let pitch = live.base().pitch;
            live.set_rotation(yaw, pitch);
        }
        edit.commit();
    }

    /// Sets a seated mob replica's old body yaw to the value its seat supplied.
    fn set_old_body_yaw(&mut self, key: EntityKey, old_body: f32) {
        if let Some(pose) = self.client.replicas.live_pose_mut(key) {
            pose.old_body_yaw = old_body;
        }
    }

    /// Clears a seated mob's fall distance and grounding in the replica store.
    fn unground_replica(&mut self, key: EntityKey) {
        let mut edit = self.client.replica_store.edit();
        if let Some((mut live, _)) = edit.turn_view(key) {
            live.set_fall_distance(0.0);
            live.set_on_ground(false);
        }
        edit.commit();
    }
}

use sunrise_gameplay_common::game::tables::GameItems as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::client_side::remote_vehicles::generic_player_seat;
    use sunrise_gameplay_common::game::CommonGame;
    use sunrise_sim::entities::Cushion;
    use sunrise_sim::mobs::{Mob, Species, equine};

    fn mob(species: Species) -> Mob {
        let mut kind = sunrise_client::mobs::sensor_scan_tests::kind();
        std::sync::Arc::make_mut(&mut kind).species = species;
        Mob::new(kind, 0.0)
    }

    fn rider_attachment(vehicle: &Mob, order: &[u32], rider: u32) -> [f64; 3] {
        let (seat, count) = passenger_place(order, Some(rider));
        let base = sunrise_sim::store::base::EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            vehicle.kind.type_key,
            [0; 4],
            Vec3::ZERO,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        );
        CommonGame::mob_passenger_attachment(vehicle, &base, false, seat, count)
    }

    /// `getPassengers().indexOf(rider)` and `size()`; a rider not aboard sits in the first seat.
    #[test]
    fn a_rider_takes_its_place_in_the_passenger_order() {
        assert_eq!(passenger_place(&[7, 9, 4], Some(4)), (2, 3));
        assert_eq!(passenger_place(&[7, 9, 4], Some(1)), (0, 3));
        assert_eq!(passenger_place(&[7, 9, 4], None), (0, 3));
        assert_eq!(passenger_place(&[], Some(1)), (0, 1));
    }

    /// `Camel.getPassengerAttachmentPoint`: with two aboard the second rider sits 0.7 behind the middle, the driver 0.5 ahead of it.
    #[test]
    fn the_second_camel_rider_sits_behind_the_driver() {
        let camel = mob(Species::Camel);
        assert_eq!(rider_attachment(&camel, &[10, 20], 10)[2], 0.5);
        assert_eq!(
            rider_attachment(&camel, &[10, 20], 20)[2],
            f64::from(-0.7_f32)
        );
    }

    /// `EntityType.HAPPY_GHAST`: four seats at the corners of its back, picked by the rider's place in `getPassengers`.
    #[test]
    fn each_happy_ghast_rider_takes_its_own_corner() {
        let ghast = mob(Species::HappyGhast);
        let order = [1, 2, 3, 4];
        let corners = [
            [0.0, 4.0, 1.7],
            [-1.7, 4.0, 0.0],
            [0.0, 4.0, -1.7],
            [1.7, 4.0, 0.0],
        ];
        for (rider, corner) in order.into_iter().zip(corners) {
            assert_eq!(rider_attachment(&ghast, &order, rider), corner);
        }
    }

    /// `AbstractHorse.getPassengerAttachmentPoint`: a horse up on its hind legs slides its rider 0.15 up and 0.7 back, and the player sits 0.6 below that point.
    #[test]
    fn a_rearing_horse_lifts_and_slides_its_rider() {
        let mut horse = mob(Species::Horse);
        let level = rider_attachment(&horse, &[5], 5);
        horse.anim.vo[equine::STAND] = 1.0;
        let rearing = rider_attachment(&horse, &[5], 5);
        assert!((rearing[1] - level[1] - 0.15).abs() < 1e-9);
        assert!((rearing[2] - level[2] + 0.7).abs() < 1e-9);
        let at = Vec3::new(0.0, 64.0, 0.0);
        let seat = sunrise_sim::mobs::riders::seat(rearing, 0.0, at, 0.0);
        let point = glam::DVec3::new(seat.x, seat.y, seat.z);
        let (player, _) = generic_player_seat(point, point, 1.0);
        assert!((player.y - (64.0 + rearing[1] - 0.6)).abs() < 1e-9);
    }

    /// `Cushion.interact`'s seat: its `(0, 0.25, 0)` passenger point less the player's 0.6.
    #[test]
    fn a_cushion_lifts_its_rider_by_its_passenger_point() {
        let cushion = Cushion {
            attachment_lifetime: Default::default(),
            pos: [1, 64, 2],
            yaw: 0.0,
            color: 0,
            check_interval: 0,
            custom_name: None,
        };
        let at = Vec3::new(1.5, 64.0, 2.5);
        let point = glam::DVec3::new(at.x, at.y + f64::from(CUSHION_PASSENGER_Y), at.z);
        let (seat, _) = generic_player_seat(point, point, 1.0);
        assert_eq!(seat, cushion.seat_at(at));
    }
}
