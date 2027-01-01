//! Vehicles with nothing of their own to steer or seat with: armor stands, displays, interactions and the other kept entities; `RideCommand.mount` forces a rider onto any of them.
use super::Keys;
use super::actors::ActorRef;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::native_entity_refs_common::store_family;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
use sunrise_gameplay_common::game::seats_common::Seat;
use sunrise_sim::store::{
    family::Family,
    occupant::ServerOccupant,
    riding_authority::{accepts_passenger_kind, can_serialize_vehicle_kind},
};

/// `EntityType.canSerialize`, which `Entity.startRiding` requires of a vehicle on the server and which a save requires of a root.
pub(in crate::game::server_side) fn saves_with_chunk(kind: mod_api::EntityTypeKey) -> bool {
    can_serialize_vehicle_kind(kind)
}

/// The families Sunrise keeps as a compound with no seats of their own.
pub(in crate::game) const fn has_static_seat(family: Family) -> bool {
    matches!(
        family,
        Family::ArmorStand | Family::General | Family::Other | Family::Cloud
    )
}

impl crate::game::ServerGame<'_> {
    /// A non-steerable general row, armor stand or kept entity as a vehicle.
    pub(in crate::game) fn seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
    ) -> Option<Seat> {
        self.store_seat(lp, id, has_static_seat)
    }

    #[allow(dead_code)]
    pub(in crate::game) fn general_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        _previous: bool,
    ) -> Option<Seat> {
        self.store_seat(lp, id, |family| family == Family::General)
    }

    fn store_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        id: u32,
        admits: impl FnOnce(Family) -> bool,
    ) -> Option<Seat> {
        let ServerOccupant::Entity(key) = self.level_occupant(lp, id)? else {
            return None;
        };
        self.static_seat(lp, key, admits)
    }

    /// The seat of the entity at `key` when its family is one `admits` takes and its type accepts passengers.
    pub(in crate::game) fn static_seat(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        key: sunrise_sim::store::key::EntityKey,
        admits: impl FnOnce(Family) -> bool,
    ) -> Option<Seat> {
        let lv = &lp.common.lv;
        let view = lv.store.view();
        let base = view.base(key).filter(|b| !b.is_removed())?;
        let family = store_family(base.kind)?;
        if !admits(family) || !accepts_passenger_kind(base.kind) {
            return None;
        }
        if family == Family::General {
            let row = lv.bodies.general.get(key)?;
            return Some(Seat::general(row.type_slot, base.position(), base.yaw));
        }
        // `Entity.getDefaultPassengerAttachmentPoint`: the top center of the vehicle's current box.
        let size = view.bounds(key)?.size();
        Some(Seat {
            position: base.position(),
            height: size.y,
            width: size.x as f32,
            attachment: [0.0, size.y, 0.0],
            yaw: 0.0,
        })
    }

    /// Seats the player in place on such a vehicle; `start_riding` tells its client (`ServerPlayer.startRiding`: at once, as a teleport).
    #[allow(dead_code)]
    pub(in crate::game::server_side) fn board_seat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        id: u32,
        seat: Seat,
    ) {
        let at = seat.player_seat();
        let guest = self.server.players.actor_conn().is_some();
        if let Some(player) = lp.common.pl.player.as_mut() {
            // A guest keeps the origin until the hub samples its ticket chunk and teleports it to the seat.
            if !guest {
                player.position = at;
            }
            player.velocity = Vec3::ZERO;
            player.fall_distance = 0.0;
        }
        self.common.previous_position = at;
        self.start_riding(lp, id);
    }

    /// `LivingEntity.stopRiding` off such a vehicle: `dismountVehicle` on top of it; a vehicle that is gone lets the rider go where it is.
    pub(in crate::game::server_side) fn get_off_seat(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some(ActorRef::Player(body)) = self.acting_player_actor(lp) else {
            return;
        };
        let Some(vehicle) = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(ServerOccupant::Player(body))
        else {
            return;
        };
        let Some(id) = self.occupant_wire(lp, vehicle) else {
            return;
        };
        if self.stop_riding_actor(lp, ActorRef::Player(body), false) != Ok(true) {
            return;
        }
        let Some(seat) = self.seat(lp, id) else {
            return;
        };
        let at = seat.dismount();
        if let Some(p) = lp.common.pl.player.as_mut() {
            self.common.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
    }

    /// `Player.rideTick` on such a vehicle: keep the seat (the vehicle may have been moved), get off on sneak; the seat, or None once off.
    pub(in crate::game::server_side) fn tick_seat_riding(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        keys: Keys,
    ) -> Option<Vec3> {
        let ActorRef::Player(body) = self.acting_player_actor(lp)? else {
            return None;
        };
        let vehicle_at = lp
            .common
            .lv
            .store
            .riding()
            .vehicle_of(ServerOccupant::Player(body))?;
        let vehicle = self.occupant_wire(lp, vehicle_at)?;
        let seat = self.seat(lp, vehicle)?;
        if keys.shift {
            self.get_off_seat(lp);
            return None;
        }
        use sunrise_gameplay_common::game::native_hooks::rider_position::GameHooks as _;
        let overridden = vehicle_at.entity_key().and_then(|key| {
            let slot = self.general_type_slot(lp, key)?;
            self.rider_position_override(lp, slot, vehicle, self.own_entity_id(lp) as u32)
        });
        let at = overridden.unwrap_or_else(|| seat.player_seat());
        if let Some(p) = lp.common.pl.player.as_mut() {
            self.common.previous_position = p.position;
            p.position = at;
            p.velocity = Vec3::ZERO;
            p.fall_distance = 0.0;
        }
        Some(at)
    }

    /// `Entity.positionRider` for the mobs riding such a vehicle; a server sends no position for a passenger, so every client seats it here.
    #[allow(dead_code)]
    pub(in crate::game) fn seat_static_mobs(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        vehicle: ServerOccupant,
    ) {
        let Some(id) = self.occupant_wire(lp, vehicle) else {
            return;
        };
        if self.seat(lp, id).is_none() {
            return;
        }
        self.server_position_riders(lp, vehicle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_player_sits_on_the_passenger_point_and_gets_off_on_top() {
        // A display: sized(0, 0), its passenger point at its position.
        let display = Seat {
            position: Vec3::new(1.5, 64.0, -2.5),
            height: 0.0,
            width: 0.0,
            attachment: [0.0; 3],
            yaw: 0.0,
        };
        assert_eq!(display.player_seat(), Vec3::new(1.5, 63.4, -2.5));
        assert_eq!(display.dismount(), Vec3::new(1.5, 64.0, -2.5));
        // An armor stand: its passenger point on top of its 1.975 box.
        let stand = Seat {
            position: Vec3::new(0.5, 64.0, 0.5),
            height: 1.975,
            width: 0.5,
            attachment: [0.0, 1.975, 0.0],
            yaw: 0.0,
        };
        assert!((stand.player_seat().y - 65.375).abs() < 1e-9);
        assert!((stand.dismount().y - 65.975).abs() < 1e-9);
    }

    /// `Entity.positionRider`: position plus the yaw-turned passenger attachment less the rider's own attachment, with hand-written expected values.
    #[test]
    fn a_rider_sits_on_the_passenger_attachment_less_its_own() {
        let seat = Seat {
            position: Vec3::new(10.0, 64.0, -3.0),
            height: 2.0,
            width: 0.5,
            attachment: [1.0, 2.0, 0.5],
            yaw: 0.0,
        };
        // Facing yaw 0 the attachment is not turned: x 10 + 1, y 64 + 2 - 0.5, z -3 + 0.5.
        assert_eq!(seat.passenger_position(0.5), Vec3::new(11.0, 65.5, -2.5));
        // A rider with no vehicle attachment of its own sits on the point itself.
        assert_eq!(seat.passenger_position(0.0), Vec3::new(11.0, 66.0, -2.5));
        // The default attachment is the top centre of the box, whatever the position.
        let top = Seat {
            attachment: [0.0, 2.0, 0.0],
            ..seat
        };
        assert_eq!(top.passenger_position(0.0), Vec3::new(10.0, 66.0, -3.0));
    }
}
