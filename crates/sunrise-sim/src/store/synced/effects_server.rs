use super::super::classes_generated::{EffectId, SlotSpec};
use super::super::key::Occupant;
use std::f32::consts::PI;
use sunrise_core::geometry::trig::Mth;
use sunrise_core::geometry::{Aabb, Vec3};

pub const EFFECT_LATCH_ARMADILLO_STATE: u32 = 1 << 3;
pub const EFFECT_LATCH_CAMEL_DASH: u32 = 1 << 4;
pub const EFFECT_LATCH_NAUTILUS_DASH: u32 = 1 << 5;
pub const EFFECT_LATCH_FROG_POSE: u32 = 1 << 6;
pub const EFFECT_LATCH_SNIFFER_STATE: u32 = 1 << 7;
pub const EFFECT_LATCH_ARMOR_STAND_FLAGS: u32 = 1 << 8;
pub const EFFECT_LATCH_ITEM_FRAME_ITEM: u32 = 1 << 9;
pub const EFFECT_LATCH_GUARDIAN_TARGET: u32 = 1 << 10;
pub const EFFECT_LATCH_SULFUR_FUSE: u32 = 1 << 11;
pub const EFFECT_LATCH_WARDEN_POSE: u32 = 1 << 12;
pub const EFFECT_LATCH_HOOK_ENTITY: u32 = 1 << 13;
pub const EFFECT_LATCH_HOOK_BITING: u32 = 1 << 14;
pub const EFFECT_LATCH_ARROW_SHAKE: u32 = 1 << 15;
pub const EFFECT_LATCH_CMD_CART_OUTPUT: u32 = 1 << 16;
pub const EFFECT_LATCH_CMD_CART_CMD: u32 = 1 << 17;
pub const EFFECT_LATCH_MOB_DIMENSIONS: u32 = 1 << 18;

/// Bitmask of every non-display server effect latch (bits 3..=18), excluding display latches (0..=2).
pub const EFFECT_LATCH_ALL_MASK: u32 = EFFECT_LATCH_ARMADILLO_STATE
    | EFFECT_LATCH_CAMEL_DASH
    | EFFECT_LATCH_NAUTILUS_DASH
    | EFFECT_LATCH_FROG_POSE
    | EFFECT_LATCH_SNIFFER_STATE
    | EFFECT_LATCH_ARMOR_STAND_FLAGS
    | EFFECT_LATCH_ITEM_FRAME_ITEM
    | EFFECT_LATCH_GUARDIAN_TARGET
    | EFFECT_LATCH_SULFUR_FUSE
    | EFFECT_LATCH_WARDEN_POSE
    | EFFECT_LATCH_HOOK_ENTITY
    | EFFECT_LATCH_HOOK_BITING
    | EFFECT_LATCH_ARROW_SHAKE
    | EFFECT_LATCH_CMD_CART_OUTPUT
    | EFFECT_LATCH_CMD_CART_CMD
    | EFFECT_LATCH_MOB_DIMENSIONS;

const _: () = assert!(EFFECT_LATCH_ALL_MASK == 0x0007_FFF8);

/// Side marker for the dispatcher that runs `on_set` effects inside a server `Edit`.
pub enum Server {}

/// Runs one generated `EffectId` on side `S` through the edit that wrote the slot.
pub trait SyncedEffects<S, O: Occupant> {
    fn run_effect(&mut self, at: O, effect: EffectId);
}

/// The server bodies of every `onSyncedDataUpdated` override the generator places in an `on_set` list.
pub trait ServerEffectBodies<O: Occupant> {
    fn refresh_dimensions(&mut self, at: O);
    fn display_update_culling(&mut self, at: O);
    fn display_latch_start_tick(&mut self, at: O);
    fn display_latch_interpolation_duration(&mut self, at: O);
    fn display_latch_render_state(&mut self, at: O);
    fn armadillo_reset_state_ticks(&mut self, at: O);
    fn camel_sync_dash_cooldown(&mut self, at: O);
    fn nautilus_sync_dash_cooldown(&mut self, at: O);
    fn frog_pose_animations(&mut self, at: O);
    fn sniffer_sync_state_and_dimensions(&mut self, at: O);
    fn armor_stand_sync_client_flags(&mut self, at: O);
    fn hanging_set_direction(&mut self, at: O);
    fn item_frame_on_item_changed(&mut self, at: O);
    fn hanging_recalculate_bounding_box(&mut self, at: O);
    fn guardian_reset_attack_target(&mut self, at: O);
    fn phantom_update_size_info(&mut self, at: O);
    fn shulker_rebuild_bounding_box(&mut self, at: O);
    fn cube_mob_sync_size(&mut self, at: O);
    fn sulfur_cube_sync_fuse(&mut self, at: O);
    fn warden_pose_animations(&mut self, at: O);
    fn fishing_hook_sync_hooked_entity(&mut self, at: O);
    fn fishing_hook_sync_biting(&mut self, at: O);
    fn arrow_sync_in_ground_shake(&mut self, at: O);
    fn command_cart_sync_last_output(&mut self, at: O);
    fn command_cart_sync_command(&mut self, at: O);
}

impl<O: Occupant, H: ServerEffectBodies<O>> SyncedEffects<Server, O> for H {
    fn run_effect(&mut self, at: O, effect: EffectId) {
        match effect {
            EffectId::RefreshDimensions => self.refresh_dimensions(at),
            EffectId::DisplayUpdateCulling => self.display_update_culling(at),
            EffectId::DisplayLatchStartTick => self.display_latch_start_tick(at),
            EffectId::DisplayLatchInterpolationDuration => {
                self.display_latch_interpolation_duration(at)
            }
            EffectId::DisplayLatchRenderState => self.display_latch_render_state(at),
            EffectId::ArmadilloResetStateTicks => self.armadillo_reset_state_ticks(at),
            EffectId::CamelSyncDashCooldown => self.camel_sync_dash_cooldown(at),
            EffectId::NautilusSyncDashCooldown => self.nautilus_sync_dash_cooldown(at),
            EffectId::FrogPoseAnimations => self.frog_pose_animations(at),
            EffectId::SnifferSyncStateAndDimensions => self.sniffer_sync_state_and_dimensions(at),
            EffectId::ArmorStandSyncClientFlags => self.armor_stand_sync_client_flags(at),
            EffectId::HangingSetDirection => self.hanging_set_direction(at),
            EffectId::ItemFrameOnItemChanged => self.item_frame_on_item_changed(at),
            EffectId::HangingRecalculateBoundingBox => self.hanging_recalculate_bounding_box(at),
            EffectId::GuardianResetAttackTarget => self.guardian_reset_attack_target(at),
            EffectId::PhantomUpdateSizeInfo => self.phantom_update_size_info(at),
            EffectId::ShulkerRebuildBoundingBox => self.shulker_rebuild_bounding_box(at),
            EffectId::CubeMobSyncSize => self.cube_mob_sync_size(at),
            EffectId::SulfurCubeSyncFuse => self.sulfur_cube_sync_fuse(at),
            EffectId::WardenPoseAnimations => self.warden_pose_animations(at),
            EffectId::FishingHookSyncHookedEntity => self.fishing_hook_sync_hooked_entity(at),
            EffectId::FishingHookSyncBiting => self.fishing_hook_sync_biting(at),
            EffectId::ArrowSyncInGroundShake => self.arrow_sync_in_ground_shake(at),
            EffectId::CommandCartSyncLastOutput => self.command_cart_sync_last_output(at),
            EffectId::CommandCartSyncCommand => self.command_cart_sync_command(at),
            EffectId::LivingSetPosToBed
            | EffectId::LivingSyncUseItem
            | EffectId::LocalPlayerSyncUseItem
            | EffectId::LocalPlayerElytraSound
            | EffectId::MannequinUpdateSkin
            | EffectId::DisplaySetPosRotInterpLength
            | EffectId::SteeringOnSynced
            | EffectId::EnderDragonSyncPhase
            | EffectId::EndermanPlayStareSound
            | EffectId::BreezePoseAnimations => {
                unreachable!("client-only synced effect {effect:?} in a server on_set list")
            }
        }
    }
}

/// Vanilla `SynchedEntityData.set` step 4: runs the slot's `on_set` effects in generated order.
pub fn run_on_set<O: Occupant, H: SyncedEffects<Server, O> + ?Sized>(
    host: &mut H,
    at: O,
    slot: &SlotSpec,
) {
    for &effect in slot.on_set {
        host.run_effect(at, effect);
    }
}

fn direction_step(direction_id: i32) -> [f64; 3] {
    match direction_id {
        0 => [0.0, -1.0, 0.0],
        1 => [0.0, 1.0, 0.0],
        2 => [0.0, 0.0, -1.0],
        3 => [0.0, 0.0, 1.0],
        4 => [-1.0, 0.0, 0.0],
        _ => [1.0, 0.0, 0.0],
    }
}

fn direction_ccw_horizontal(direction_id: i32) -> [f64; 3] {
    match direction_id {
        2 => [-1.0, 0.0, 0.0],
        4 => [0.0, 0.0, 1.0],
        5 => [0.0, 0.0, -1.0],
        _ => [1.0, 0.0, 0.0],
    }
}

pub fn centered_aabb(pos: Vec3, width: f32, height: f32) -> Aabb {
    let half = f64::from(width / 2.0);
    Aabb::new(
        Vec3::new(pos.x - half, pos.y, pos.z - half),
        Vec3::new(pos.x + half, pos.y + f64::from(height), pos.z + half),
    )
}

pub fn armor_stand_dimensions(client_flags: i8) -> (f32, f32) {
    if (client_flags & 16) != 0 {
        (0.0, 0.0)
    } else if (client_flags & 1) != 0 {
        (0.25, 0.9875)
    } else {
        (0.5, 1.975)
    }
}

pub fn cube_mob_dimensions(size: i32) -> (f32, f32) {
    let side = 0.52 * size.clamp(1, 127) as f32;
    (side, side)
}

pub fn phantom_dimensions(size: i32) -> (f32, f32) {
    let scale = 1.0 + 0.15 * size.max(0) as f32;
    (0.9 * scale, 0.5 * scale)
}

pub fn pufferfish_dimensions(puff_state: i32) -> (f32, f32) {
    let scale = match puff_state {
        0 => 0.5,
        1 => 0.7,
        _ => 1.0,
    };
    let side = 0.7 * scale;
    (side, side)
}

pub fn salmon_dimensions(variant: i32) -> (f32, f32) {
    let scale = match variant {
        0 => 0.5,
        2 => 1.5,
        _ => 1.0,
    };
    (0.7 * scale, 0.4 * scale)
}

pub fn shulker_aabb(pos: Vec3, attach_face_id: i32, peek_raw: i8) -> Aabb {
    let open_dir = attach_face_id.clamp(0, 5) ^ 1;
    let step = direction_step(open_dir);
    let peek_amount = (f32::from(peek_raw.max(0)) * 0.01).clamp(0.0, 1.0);
    let phys_peek = 0.5 - ((0.5 + peek_amount) * PI).msin() * 0.5;
    let lift = f64::from(phys_peek);
    let max_move = lift.max(-1.0);
    let min_move = lift.min(-1.0);
    Aabb::new(Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 1.0, 0.5))
        .expand_towards(Vec3::new(
            step[0] * max_move,
            step[1] * max_move,
            step[2] * max_move,
        ))
        .contract(Vec3::new(
            -step[0] * (1.0 + min_move),
            -step[1] * (1.0 + min_move),
            -step[2] * (1.0 + min_move),
        ))
        .move_by(pos)
}

pub fn item_frame_aabb(pos: Vec3, direction_id: i32) -> Aabb {
    let dir = direction_id.clamp(0, 5);
    let step = direction_step(dir);
    let center = Vec3::new(
        pos.x.floor() + 0.5 - step[0] * 0.46875,
        pos.y.floor() + 0.5 - step[1] * 0.46875,
        pos.z.floor() + 0.5 - step[2] * 0.46875,
    );
    let size = match dir {
        0 | 1 => Vec3::new(0.75, 0.0625, 0.75),
        2 | 3 => Vec3::new(0.75, 0.75, 0.0625),
        _ => Vec3::new(0.0625, 0.75, 0.75),
    };
    Aabb::of_size(center, size)
}

pub fn painting_aabb(pos: Vec3, direction_id: i32, width_blocks: i32, height_blocks: i32) -> Aabb {
    let dir = match direction_id {
        2..=5 => direction_id,
        _ => 3,
    };
    let step = direction_step(dir);
    let left = direction_ccw_horizontal(dir);
    let w = width_blocks.max(1);
    let h = height_blocks.max(1);
    let h_off = if w % 2 == 0 { 0.5 } else { 0.0 };
    let v_off = if h % 2 == 0 { 0.5 } else { 0.0 };
    let center = Vec3::new(
        pos.x.floor() + 0.5 - step[0] * 0.46875 + left[0] * h_off,
        pos.y.floor() + 0.5 + v_off,
        pos.z.floor() + 0.5 - step[2] * 0.46875 + left[2] * h_off,
    );
    let wf = f64::from(w);
    let hf = f64::from(h);
    let size = match dir {
        4 | 5 => Vec3::new(0.0625, hf, wf),
        _ => Vec3::new(wf, hf, 0.0625),
    };
    Aabb::of_size(center, size)
}

#[cfg(test)]
mod tests {
    use super::super::super::classes_generated::{CLASSES, EffectId};

    const CLIENT_ONLY: [EffectId; 10] = [
        EffectId::LivingSetPosToBed,
        EffectId::LivingSyncUseItem,
        EffectId::LocalPlayerSyncUseItem,
        EffectId::LocalPlayerElytraSound,
        EffectId::MannequinUpdateSkin,
        EffectId::DisplaySetPosRotInterpLength,
        EffectId::SteeringOnSynced,
        EffectId::EnderDragonSyncPhase,
        EffectId::EndermanPlayStareSound,
        EffectId::BreezePoseAnimations,
    ];

    #[test]
    fn no_generated_on_set_list_names_a_client_only_effect() {
        for class in &CLASSES {
            for slot in class.slots {
                for effect in slot.on_set {
                    assert!(
                        !CLIENT_ONLY.contains(effect),
                        "{}[{}] on_set names client-only {effect:?}",
                        class.java,
                        slot.index
                    );
                }
            }
        }
    }
}
