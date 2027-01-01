//! Common passenger attachment and seating helpers shared by server and client.
use crate::game::tnt_common::tnt_seat;
use mod_api::{__private::entity_types as vt, EntityTypeKey};
use sunrise_core::geometry::Vec3;
use sunrise_sim::{mobs::riders, store::riding_authority::is_boat_kind};

/// Primed TNT's box is 0.98 wide.
const TNT_BOX_WIDTH: f32 = 0.98;
/// A cushion's box is 1 wide.
const CUSHION_BOX_WIDTH: f32 = 1.0;
/// `AbstractBoat`'s box is 1.375 wide.
const BOAT_BOX_WIDTH: f32 = 1.375;
/// A cushion seats its rider a quarter block above its base.
const CUSHION_SEAT_HEIGHT: f64 = 0.25;

impl crate::game::CommonGame<'_> {
    /// The vehicle's attachment for this passenger's actual place in `getPassengers`.
    pub fn mob_passenger_attachment(
        vehicle: &sunrise_sim::mobs::Mob,
        vehicle_base: &sunrise_sim::store::base::EntityBase,
        rider_is_animal: bool,
        seat: usize,
        count: usize,
    ) -> [f64; 3] {
        if sunrise_sim::mobs::camel::is_camel(vehicle.species()) {
            sunrise_sim::mobs::camel::passenger_attachment_at(
                vehicle,
                vehicle_base,
                seat,
                count,
                rider_is_animal,
            )
        } else {
            riders::passenger_attachment_at(vehicle, vehicle_base, seat)
        }
    }
}

/// Whether `kind` is one of the minecart entity types.
pub const fn is_minecart_kind(kind: EntityTypeKey) -> bool {
    matches!(
        kind,
        vt::MINECART
            | vt::CHEST_MINECART
            | vt::COMMAND_BLOCK_MINECART
            | vt::FURNACE_MINECART
            | vt::HOPPER_MINECART
            | vt::SPAWNER_MINECART
            | vt::TNT_MINECART
    )
}

/// Whether the vehicle's own turn places its riders: boats, minecarts, cushions and primed TNT.
pub const fn is_self_seating_vehicle_kind(kind: EntityTypeKey) -> bool {
    is_boat_kind(kind) || is_minecart_kind(kind) || matches!(kind, vt::CUSHION | vt::TNT)
}

/// The vehicle box width a rider's vehicle attachment is taken against, for the vehicles that seat their own riders.
pub const fn vehicle_box_width(kind: EntityTypeKey) -> Option<f32> {
    if is_boat_kind(kind) {
        Some(BOAT_BOX_WIDTH)
    } else if is_minecart_kind(kind) || matches!(kind, vt::TNT) {
        Some(TNT_BOX_WIDTH)
    } else if matches!(kind, vt::CUSHION) {
        Some(CUSHION_BOX_WIDTH)
    } else {
        None
    }
}

/// Where a rider sits on a vehicle whose seat depends only on its position: a cushion or primed TNT.
pub fn seat_offset_for_vehicle(
    kind: EntityTypeKey,
    vehicle_pos: Vec3,
    rider_offset: f64,
) -> Option<Vec3> {
    match kind {
        vt::CUSHION => Some(seat_position_on_cushion(vehicle_pos, rider_offset)),
        vt::TNT => Some(seat_position_on_tnt(vehicle_pos, rider_offset)),
        _ => None,
    }
}

/// `Entity.positionRider` for a rider on primed TNT.
pub fn seat_position_on_tnt(tnt: Vec3, rider_offset: f64) -> Vec3 {
    tnt_seat(tnt, rider_offset)
}

/// `Entity.positionRider` for a rider on a cushion.
pub fn seat_position_on_cushion(cushion: Vec3, rider_offset: f64) -> Vec3 {
    Vec3::new(
        cushion.x,
        cushion.y + CUSHION_SEAT_HEIGHT - rider_offset,
        cushion.z,
    )
}

/// A mob rider's body and previous body yaw in a boat: turned a quarter when an animal fills the boat, by its id's parity.
pub fn boat_seat_facing(
    boat_yaw: f32,
    boat_previous_yaw: f32,
    animal: bool,
    boat_full: bool,
    rider_id: u32,
) -> (f32, f32) {
    let turn = match (animal && boat_full, rider_id.is_multiple_of(2)) {
        (false, _) => 0.0,
        (true, true) => 90.0,
        (true, false) => 270.0,
    };
    (boat_yaw + turn, boat_previous_yaw + turn)
}

/// `Player`'s passenger attachment for synced pose `pose` (the `Pose` id): the top of its box in `Player.POSES`, at the player's scale.
pub fn player_box_top(pose: u8, scale: f64) -> f64 {
    let height: f32 = match pose {
        // FALL_FLYING, SWIMMING, SPIN_ATTACK: 0.6 x 0.6.
        1 | 3 | 4 => 0.6,
        // SLEEPING and DYING: 0.2 x 0.2.
        2 | 7 => 0.2,
        // CROUCHING: 0.6 x 1.5.
        5 => 1.5,
        _ => 1.8,
    };
    f64::from(height * scale as f32)
}
