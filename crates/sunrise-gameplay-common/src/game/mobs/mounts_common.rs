//! Role-neutral mount helpers shared by server riding, client HUD/guide, and remote vehicles.
use mod_api::EntityTypeKey;
use sunrise_core::geometry::Vec3;
use sunrise_sim::{
    mobs::{Species, equine},
    sprint::Keys,
    store::riding_authority::is_jumpable_mount_kind,
};

pub fn steering_item(species: Species, main: Option<&str>, offhand: Option<&str>) -> bool {
    let item = match species {
        Species::Pig => "minecraft:carrot_on_a_stick",
        Species::Strider => "minecraft:warped_fungus_on_a_stick",
        _ => return false,
    };
    main == Some(item) || offhand == Some(item)
}

#[derive(Default)]
pub struct MountState {
    /// `jumpRidingTicks`: -10 cooling down after a jump, >= 0 charging.
    pub jump_ticks: i32,
    /// `jumpRidingScale` (0..1).
    pub jump_scale: f32,
    pub(in crate::game) was_jumping: bool,
}
impl MountState {
    pub fn reset_jump(&mut self) {
        self.jump_ticks = 0;
        self.jump_scale = 0.0;
    }
}

/// `EntityAttachments.transformPoint`: an attachment point turned with the vehicle (`Vec3.yRot(-yRot * (float) (Math.PI / 180.0))`).
pub(in crate::game) fn turned(a: [f64; 3], yaw: f32) -> Vec3 {
    Vec3::new(a[0], a[1], a[2]).rotate_y(-yaw * (std::f64::consts::PI / 180.0) as f32)
}

/// `Entity.getPassengerRidingPosition` less the rider's own vehicle attachment (`Avatar.DEFAULT_VEHICLE_ATTACHMENT` is `rider_offset` high).
pub fn seat_position_from(
    vehicle_pos: Vec3,
    vehicle_yaw: f32,
    attachment: [f64; 3],
    rider_offset: f64,
) -> Vec3 {
    let at = turned(attachment, vehicle_yaw);
    Vec3::new(
        vehicle_pos.x + at.x,
        vehicle_pos.y + at.y - rider_offset,
        vehicle_pos.z + at.z,
    )
}

/// `PlayerRideableJumping` by species: horses, camels and nautili (the dash).
pub fn jumps(species: Species) -> bool {
    equine::is_equine(species) || sunrise_sim::mobs::nautilus::is_nautilus(species)
}

/// `PlayerRideableJumping` by entity kind: the vehicle kinds whose jump bar the client drives.
pub const fn jumps_kind(kind: EntityTypeKey) -> bool {
    is_jumpable_mount_kind(kind)
}

/// `LocalPlayer.aiStep`'s jump bar: charges while jump is held and returns the pending scale on release.
pub fn charge_mount_jump_state(st: &mut MountState, saddled_jumpable: bool, keys: Keys) -> f32 {
    let mut jump = 0.0;
    if saddled_jumpable {
        if st.jump_ticks < 0 {
            st.jump_ticks += 1;
            if st.jump_ticks == 0 {
                st.jump_scale = 0.0;
            }
        }
        if st.was_jumping && !keys.jump {
            st.jump_ticks = -10;
            let amount = (st.jump_scale * 100.0).floor() as i32;
            jump = equine::jump_pending_scale(amount);
        } else if !st.was_jumping && keys.jump {
            st.jump_ticks = 0;
            st.jump_scale = 0.0;
        } else if st.was_jumping {
            st.jump_ticks += 1;
            st.jump_scale = if st.jump_ticks < 10 {
                st.jump_ticks as f32 * 0.1
            } else {
                0.8 + 2.0 / (st.jump_ticks - 9) as f32 * 0.1
            };
        }
        st.was_jumping = keys.jump;
    } else {
        st.jump_scale = 0.0;
    }
    jump
}
