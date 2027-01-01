use std::mem::{align_of, offset_of, size_of};

use mod_api::{EntityId, EntityTypeKey};
use sunrise_core::geometry::Vec3;

use super::key::EntityKey;
use crate::save::ownership::Uuid;

pub const DEFAULT_MAX_AIR: i32 = 300;

pub const SHARED_FLAG_ON_FIRE: u8 = 1 << 0;
pub const SHARED_FLAG_SHIFT_KEY_DOWN: u8 = 1 << 1;
pub const SHARED_FLAG_SPRINTING: u8 = 1 << 3;
pub const SHARED_FLAG_SWIMMING: u8 = 1 << 4;
pub const SHARED_FLAG_INVISIBLE: u8 = 1 << 5;
pub const SHARED_FLAG_GLOWING: u8 = 1 << 6;
pub const SHARED_FLAG_FALL_FLYING: u8 = 1 << 7;

pub const SYNCED_BIT_CUSTOM_NAME_VISIBLE: u8 = 1 << 0;
pub const SYNCED_BIT_SILENT: u8 = 1 << 1;
pub const SYNCED_BIT_NO_GRAVITY: u8 = 1 << 2;

pub const BASE_SLOT_SHARED_FLAGS: u8 = 0;
pub const BASE_SLOT_AIR_SUPPLY: u8 = 1;
pub const BASE_SLOT_CUSTOM_NAME: u8 = 2;
pub const BASE_SLOT_CUSTOM_NAME_VISIBLE: u8 = 3;
pub const BASE_SLOT_SILENT: u8 = 4;
pub const BASE_SLOT_NO_GRAVITY: u8 = 5;
pub const BASE_SLOT_POSE: u8 = 6;
pub const BASE_SLOT_TICKS_FROZEN: u8 = 7;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EntityPose {
    #[default]
    Standing = 0,
    FallFlying = 1,
    Sleeping = 2,
    Swimming = 3,
    SpinAttack = 4,
    Crouching = 5,
    LongJumping = 6,
    Dying = 7,
    Croaking = 8,
    UsingTongue = 9,
    Sitting = 10,
    Roaring = 11,
    Sniffing = 12,
    Emerging = 13,
    Digging = 14,
    Sliding = 15,
    Shooting = 16,
    Inhaling = 17,
}

impl EntityPose {
    pub const fn from_id(id: i32) -> Self {
        match id {
            1 => Self::FallFlying,
            2 => Self::Sleeping,
            3 => Self::Swimming,
            4 => Self::SpinAttack,
            5 => Self::Crouching,
            6 => Self::LongJumping,
            7 => Self::Dying,
            8 => Self::Croaking,
            9 => Self::UsingTongue,
            10 => Self::Sitting,
            11 => Self::Roaring,
            12 => Self::Sniffing,
            13 => Self::Emerging,
            14 => Self::Digging,
            15 => Self::Sliding,
            16 => Self::Shooting,
            17 => Self::Inhaling,
            _ => Self::Standing,
        }
    }

    pub const fn id(self) -> i32 {
        self as u8 as i32
    }
}

impl From<mod_api::Pose> for EntityPose {
    fn from(pose: mod_api::Pose) -> Self {
        match pose {
            mod_api::Pose::Standing => Self::Standing,
            mod_api::Pose::FallFlying => Self::FallFlying,
            mod_api::Pose::Sleeping => Self::Sleeping,
            mod_api::Pose::Swimming => Self::Swimming,
            mod_api::Pose::SpinAttack => Self::SpinAttack,
            mod_api::Pose::Crouching => Self::Crouching,
            mod_api::Pose::LongJumping => Self::LongJumping,
            mod_api::Pose::Dying => Self::Dying,
            mod_api::Pose::Croaking => Self::Croaking,
            mod_api::Pose::UsingTongue => Self::UsingTongue,
            mod_api::Pose::Sitting => Self::Sitting,
            mod_api::Pose::Roaring => Self::Roaring,
            mod_api::Pose::Sniffing => Self::Sniffing,
            mod_api::Pose::Emerging => Self::Emerging,
            mod_api::Pose::Digging => Self::Digging,
            mod_api::Pose::Sliding => Self::Sliding,
            mod_api::Pose::Shooting => Self::Shooting,
            mod_api::Pose::Inhaling => Self::Inhaling,
        }
    }
}

impl From<EntityPose> for mod_api::Pose {
    fn from(pose: EntityPose) -> Self {
        match pose {
            EntityPose::Standing => Self::Standing,
            EntityPose::FallFlying => Self::FallFlying,
            EntityPose::Sleeping => Self::Sleeping,
            EntityPose::Swimming => Self::Swimming,
            EntityPose::SpinAttack => Self::SpinAttack,
            EntityPose::Crouching => Self::Crouching,
            EntityPose::LongJumping => Self::LongJumping,
            EntityPose::Dying => Self::Dying,
            EntityPose::Croaking => Self::Croaking,
            EntityPose::UsingTongue => Self::UsingTongue,
            EntityPose::Sitting => Self::Sitting,
            EntityPose::Roaring => Self::Roaring,
            EntityPose::Sniffing => Self::Sniffing,
            EntityPose::Emerging => Self::Emerging,
            EntityPose::Digging => Self::Digging,
            EntityPose::Sliding => Self::Sliding,
            EntityPose::Shooting => Self::Shooting,
            EntityPose::Inhaling => Self::Inhaling,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncedBase {
    pub air: i32,
    pub ticks_frozen: i32,
    pub shared_flags: u8,
    pub pose: EntityPose,
    pub bits: u8,
    pub dirty: u8,
}

impl Default for SyncedBase {
    fn default() -> Self {
        Self::with_max_air(DEFAULT_MAX_AIR)
    }
}

impl SyncedBase {
    pub const fn with_max_air(air: i32) -> Self {
        Self {
            air,
            ticks_frozen: 0,
            shared_flags: 0,
            pose: EntityPose::Standing,
            bits: 0,
            dirty: 0,
        }
    }

    #[inline]
    pub const fn is_dirty(&self) -> bool {
        self.dirty != 0
    }

    #[inline]
    pub const fn is_slot_dirty(&self, slot: u8) -> bool {
        slot < 8 && (self.dirty & (1u8 << slot)) != 0
    }

    #[inline]
    pub fn mark_dirty(&mut self, slot: u8) {
        if slot < 8 {
            self.dirty |= 1u8 << slot;
        }
    }

    #[inline]
    pub fn set_slot_dirty(&mut self, slot: u8, dirty: bool) {
        if slot < 8 {
            if dirty {
                self.dirty |= 1u8 << slot;
            } else {
                self.dirty &= !(1u8 << slot);
            }
        }
    }

    #[inline]
    pub fn clear_dirty(&mut self) {
        self.dirty = 0;
    }

    #[inline]
    pub const fn custom_name_visible(&self) -> bool {
        (self.bits & SYNCED_BIT_CUSTOM_NAME_VISIBLE) != 0
    }

    #[inline]
    pub const fn silent(&self) -> bool {
        (self.bits & SYNCED_BIT_SILENT) != 0
    }

    #[inline]
    pub const fn no_gravity(&self) -> bool {
        (self.bits & SYNCED_BIT_NO_GRAVITY) != 0
    }

    #[inline]
    pub fn set_bit_raw(&mut self, mask: u8, value: bool) {
        if value {
            self.bits |= mask;
        } else {
            self.bits &= !mask;
        }
    }

    #[inline]
    pub const fn shared_flag(&self, mask: u8) -> bool {
        (self.shared_flags & mask) != 0
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BaseFlags(u16);

impl BaseFlags {
    pub const EMPTY: Self = Self(0);
    pub const ON_GROUND: Self = Self(1 << 0);
    pub const HORIZONTAL_COLLISION: Self = Self(1 << 1);
    pub const VERTICAL_COLLISION: Self = Self(1 << 2);
    pub const VERTICAL_COLLISION_BELOW: Self = Self(1 << 3);
    pub const MINOR_HORIZONTAL_COLLISION: Self = Self(1 << 4);
    pub const IN_WATER: Self = Self(1 << 5);
    pub const UNDER_WATER: Self = Self(1 << 6);
    pub const IN_LAVA: Self = Self(1 << 7);
    pub const IN_POWDER_SNOW: Self = Self(1 << 8);
    pub const WAS_IN_POWDER_SNOW: Self = Self(1 << 9);
    pub const INVULNERABLE: Self = Self(1 << 10);
    pub const HAS_VISUAL_FIRE: Self = Self(1 << 11);
    pub const NO_PHYSICS: Self = Self(1 << 12);
    pub const HAS_IMPULSE: Self = Self(1 << 13);
    pub const HURT_MARKED: Self = Self(1 << 14);

    #[inline]
    pub const fn from_bits(bits: u16) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }

    #[inline]
    pub fn set(&mut self, flag: Self, on: bool) {
        if on {
            self.insert(flag);
        } else {
            self.remove(flag);
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RemovalReason {
    Killed = 0,
    Discarded = 1,
    UnloadedToChunk = 2,
    UnloadedWithPlayer = 3,
    ChangedDimension = 4,
}

impl RemovalReason {
    #[inline]
    pub const fn should_destroy(self) -> bool {
        matches!(self, Self::Killed | Self::Discarded)
    }

    #[inline]
    pub const fn should_save(self) -> bool {
        matches!(self, Self::UnloadedToChunk)
    }
}

impl From<mod_api::RemovalReason> for RemovalReason {
    fn from(reason: mod_api::RemovalReason) -> Self {
        match reason {
            mod_api::RemovalReason::Killed => Self::Killed,
            mod_api::RemovalReason::Discarded => Self::Discarded,
            _ => Self::Discarded,
        }
    }
}

#[inline]
pub const fn uuid_to_u128(uuid: Uuid) -> u128 {
    ((uuid[0] as u32 as u128) << 96)
        | ((uuid[1] as u32 as u128) << 64)
        | ((uuid[2] as u32 as u128) << 32)
        | (uuid[3] as u32 as u128)
}

#[inline]
pub const fn u128_to_uuid(uuid: u128) -> Uuid {
    [
        (uuid >> 96) as u32 as i32,
        (uuid >> 64) as u32 as i32,
        (uuid >> 32) as u32 as i32,
        uuid as u32 as i32,
    ]
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityBase {
    pub id: EntityId,
    pub kind: EntityTypeKey,
    key: EntityKey,
    position: Vec3,
    pub velocity: Vec3,
    pub uuid: Uuid,
    pub yaw: f32,
    pub pitch: f32,
    pub fall_distance: f64,
    pub fire_ticks: i32,
    pub portal_cooldown: i32,
    pub tick_count: u32,
    synced: SyncedBase,
    pub flags: BaseFlags,
    removal: Option<RemovalReason>,
}

impl EntityBase {
    pub const fn new(
        id: EntityId,
        kind: EntityTypeKey,
        uuid: Uuid,
        position: Vec3,
        max_air: i32,
    ) -> Self {
        Self {
            id,
            kind,
            key: EntityKey::from_parts(0, 0),
            position,
            velocity: Vec3::ZERO,
            uuid,
            yaw: 0.0,
            pitch: 0.0,
            fall_distance: 0.0,
            fire_ticks: 0,
            portal_cooldown: 0,
            tick_count: 0,
            synced: SyncedBase::with_max_air(max_air),
            flags: BaseFlags::EMPTY,
            removal: None,
        }
    }

    #[inline]
    pub const fn key(&self) -> EntityKey {
        self.key
    }

    #[inline]
    pub(super) fn set_key(&mut self, key: EntityKey) {
        self.key = key;
    }

    #[inline]
    pub const fn position(&self) -> Vec3 {
        self.position
    }

    #[inline]
    pub const fn with_position(mut self, position: Vec3) -> Self {
        self.position = position;
        self
    }

    #[inline]
    pub(super) fn set_position_raw(&mut self, position: Vec3) {
        self.position = position;
    }

    #[inline]
    pub const fn synced(&self) -> &SyncedBase {
        &self.synced
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn synced_mut(&mut self) -> &mut SyncedBase {
        &mut self.synced
    }

    #[inline]
    pub const fn removal(&self) -> Option<RemovalReason> {
        self.removal
    }

    #[inline]
    pub const fn is_removed(&self) -> bool {
        self.removal.is_some()
    }

    #[inline]
    pub(super) fn set_removal_raw(&mut self, removal: Option<RemovalReason>) {
        self.removal = removal;
    }

    #[inline]
    pub const fn uuid_u128(&self) -> u128 {
        uuid_to_u128(self.uuid)
    }
}

const _: () = assert!(size_of::<EntityPose>() == 1 && align_of::<EntityPose>() == 1);
const _: () =
    assert!(size_of::<Option<RemovalReason>>() == 1 && align_of::<Option<RemovalReason>>() == 1);
const _: () = assert!(size_of::<BaseFlags>() == 2 && align_of::<BaseFlags>() == 2);
const _: () = assert!(size_of::<SyncedBase>() == 12 && align_of::<SyncedBase>() == 4);
// Starling: 32-bit x86 aligns `u64` and `f64` to 4 bytes, so the record is laid out otherwise there.
const _: () = assert!(
    cfg!(target_arch = "x86")
        || size_of::<EntityBase>() == 128
            && align_of::<EntityBase>() == 8
            && offset_of!(EntityBase, uuid) == 64
            && offset_of!(EntityBase, synced) == 108
);
