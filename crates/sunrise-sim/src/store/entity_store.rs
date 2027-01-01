use std::{
    cmp::Ordering,
    fmt,
    ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, Sub, SubAssign},
    sync::Arc,
};

use mod_api::{__private::entity_types as vt, EntityId, EntityTypeKey};
use smallvec::SmallVec;
use sunrise_core::{
    LevelKey,
    geometry::{Aabb, Vec3},
    nbt::Tag,
    random::EntityRandom,
};
use sunrise_world::entity_move::MoverType;

use super::{
    barrier::{BarrierActive, StoreBarrier},
    base::{BaseFlags, EntityBase, RemovalReason, SyncedBase},
    classes_generated::{
        AreaEffectCloudSlots, AreaEffectCloudSyncedSlots, BlockDisplaySlots, ClassId, ClassSpec,
        DisplaySlots, DragonSyncedSlots, EnderDragonSlots, ItemDisplaySlots, ItemEntitySlots,
        ItemEntitySyncedSlots, KindSpec, LivingSlots, MobBaseSyncedSlots, MobSlots, PlayerSlots,
        PlayerSyncedSlots, SlotSpec, TextDisplaySlots, VehicleEntitySlots, class_spec, kind_spec,
    },
    codec::RetainedBranch,
    cold::ColdBase,
    column::{OccupantKey, SlotColumn},
    departures::{DepartureEvent, Departures, LiveRecord},
    journal::{
        CaptureKey, CommitOutcome, DerivedUndo, Inverse, LevelJournal, UnsyncedBaseSnapshot,
        UnsyncedBodySnapshot, UnsyncedPlayerSnapshot,
    },
    key::{EntityKey, Occupant},
    level_lifetime::{LevelInstance, LevelLifetime, LevelPin},
    move_gate::{MoveGate, MoveOutcome, MoveRecord},
    occupant::{ClientOccupant, ServerOccupant},
    owner::{
        DirectoryClash, DirectoryEntry, DirectoryRow, EntityDirectory, PartAlias, RouteClash,
        ServerClash, ServerDirectory, ServerTarget,
    },
    query::{DragonPartBox, QueryControl, QueryHit, QueryRoute, visit_store},
    riding::{RideRefusal, RideRules, RideUndo, RidingGraph},
    section_index::{SectionIndex, SectionSeat, section_for_position},
    synced::{
        effects_server::{
            self, EFFECT_LATCH_ALL_MASK, EFFECT_LATCH_ARMADILLO_STATE,
            EFFECT_LATCH_ARMOR_STAND_FLAGS, EFFECT_LATCH_ARROW_SHAKE, EFFECT_LATCH_CAMEL_DASH,
            EFFECT_LATCH_CMD_CART_CMD, EFFECT_LATCH_CMD_CART_OUTPUT, EFFECT_LATCH_FROG_POSE,
            EFFECT_LATCH_GUARDIAN_TARGET, EFFECT_LATCH_HOOK_BITING, EFFECT_LATCH_HOOK_ENTITY,
            EFFECT_LATCH_ITEM_FRAME_ITEM, EFFECT_LATCH_MOB_DIMENSIONS, EFFECT_LATCH_NAUTILUS_DASH,
            EFFECT_LATCH_SNIFFER_STATE, EFFECT_LATCH_SULFUR_FUSE, EFFECT_LATCH_WARDEN_POSE,
            ServerEffectBodies, armor_stand_dimensions, centered_aabb, item_frame_aabb,
            painting_aabb,
        },
        family_slots::{
            default_avatar_slots, default_living_slots, read_avatar_plain, read_living_for_pack,
            read_living_plain, write_avatar_plain, write_living_plain,
        },
        identity::{IdentifiedSlotMut, IdentifiedSlotRef, IdentitySlotValue},
        receive::SyncedWireValue,
        types::{
            Identified, SlotBlockState, SlotComponent, SlotDirection, SlotDyeColor,
            SlotHumanoidArm, SlotItemStack, SlotPaintingVariant, SlotParticle, SlotParticles,
            SlotResolvableProfile, SlotValue, SyncedHeader,
        },
        write::{
            SyncedHost, SyncedJournalSink, SyncedMut, SyncedSnapshotValue, read_base_slot,
            read_plain_slot, restore_synced_slot, write_base_slot, write_plain_slot,
        },
    },
    tags::{BodyUndoTags, LiveTagsMut, TagUndoSlot},
    tick_list::{TickList, TickWalk},
};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lan::{
        PlayerEntity,
        player_record::PlayerBody,
        track::{
            Audience, ConnIncarnation, DataEntry, LevelAtRest, SeenBy, TrackKey, TrackOrder,
            TrackOutput, TrackedRow, TrackerMapUndo, TrackerUndo, TrackingView, ViewerCaps,
        },
    },
    turn_changes::{
        ChangeDomain, ChangeReason, ChangeSet, CheckedRevision, ConsumerId, RevisionStamp,
        Revisions, TurnChanges,
    },
};
use sunrise_items::items::ItemStack;
use sunrise_protocol::{
    entity_data::{PaintingHolder, Value},
    packets::play::Clientbound,
};

pub use super::synced::family_slots::{
    ArmorStandBody, ArrowBody, BoatBody, CushionBody, DisplayKindSlots, EndCrystalBody,
    ExperienceOrbBody, EyeOfEnderBody, FallingBlockBody, FireworkBody, HookBody, InteractionBody,
    ItemFrameBody, MannequinBody, MinecartBody, MinecartExtraSlots, MobSpeciesSlots,
    OminousSpawnerBody, PaintingBody, ProjectileBody, ProjectileSlots, TntBody, TridentBody,
};

pub const DISPLAY_LATCH_START_TICK: u32 = 1 << 0;
pub const DISPLAY_LATCH_INTERP_DURATION: u32 = 1 << 1;
pub const DISPLAY_LATCH_RENDER_STATE: u32 = 1 << 2;

/// Per-entity K9 network synchronization requests cleared selectively at rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct SyncBits(pub u8);

impl SyncBits {
    pub const EMPTY: Self = Self(0);
    pub const NEEDS: Self = Self(1 << 0);
    pub const POSITION: Self = Self(1 << 1);
    pub const VELOCITY: Self = Self(1 << 2);
    pub const ALL: Self = Self(Self::NEEDS.0 | Self::POSITION.0 | Self::VELOCITY.0);

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl BitOr for SyncBits {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for SyncBits {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for SyncBits {
    type Output = Self;

    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

impl BitAndAssign for SyncBits {
    #[inline]
    fn bitand_assign(&mut self, rhs: Self) {
        self.0 &= rhs.0;
    }
}

impl Sub for SyncBits {
    type Output = Self;

    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 & !rhs.0)
    }
}

impl SubAssign for SyncBits {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 &= !rhs.0;
    }
}

/// Key-owned runtime synchronization and lifecycle flags stored beside `EntityBase`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RuntimeBits {
    pub sync: SyncBits,
    pub life: u16,
}

impl RuntimeBits {
    pub const TRANSIENT: u16 = 1 << 0;
    pub const SCORE_DESTROYED: u16 = 1 << 1;
    pub const VEHICLE_NOTIFIED: u16 = 1 << 2;
    pub const PREPARING: u16 = 1 << 3;
    pub const DESTROYING: u16 = 1 << 4;
    pub const REMOVAL_PENDING: u16 = 1 << 5;
    pub const RAW_PRESENT: u16 = 1 << 6;
    pub const LIVE_SEEN: u16 = 1 << 7;

    #[inline]
    pub const fn has_life(self, bits: u16) -> bool {
        (self.life & bits) == bits
    }

    #[inline]
    pub const fn any_life(self, bits: u16) -> bool {
        (self.life & bits) != 0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.sync.is_empty() && self.life == 0
    }
}

#[inline]
fn aabb_bits_eq(a: Aabb, b: Aabb) -> bool {
    let (amin, amax) = (a.min_position(), a.max_position());
    let (bmin, bmax) = (b.min_position(), b.max_position());
    amin.x.to_bits() == bmin.x.to_bits()
        && amin.y.to_bits() == bmin.y.to_bits()
        && amin.z.to_bits() == bmin.z.to_bits()
        && amax.x.to_bits() == bmax.x.to_bits()
        && amax.y.to_bits() == bmax.y.to_bits()
        && amax.z.to_bits() == bmax.z.to_bits()
}

fn directory_clash_to_server_clash(level: LevelInstance, clash: DirectoryClash) -> ServerClash {
    match clash {
        DirectoryClash::Id(occupant) => ServerClash::Id(DirectoryEntry { level, occupant }),
        DirectoryClash::Uuid(occupant) => ServerClash::Uuid(occupant),
    }
}

fn classify_route_clash(
    store: &EntityStore<ServerOccupant>,
    level: LevelInstance,
    clash: RouteClash,
) -> ServerClash {
    if clash.level == level
        && let Some(target) = store.resolve_reserved_in(level, clash.id)
    {
        return match target {
            ServerTarget::Entity(entry) => ServerClash::Id(entry),
            ServerTarget::Part(alias) => ServerClash::Part(alias),
        };
    }
    ServerClash::Routed {
        id: clash.id,
        level: clash.level,
    }
}

const DISPLAY_KIND_FIRST_INDEX: u8 = DisplaySlots::FIRST_INDEX + DisplaySlots::SLOT_COUNT;

/// Moves a detached working base (a borrowed or not yet admitted entity); live bases move through `ServerEdit::set_position`.
pub fn set_working_base_position(base: &mut EntityBase, position: Vec3) {
    base.set_position_raw(position);
}

impl EntityBase {
    /// Moves an unpublished or detached base before store admission; live bases move through `ServerEdit::set_position`.
    pub fn set_unpublished_position(&mut self, position: Vec3) {
        self.set_position_raw(position);
    }
}

fn clear_synced_header(header: &mut SyncedHeader) {
    for bit in 0..SyncedHeader::BITS {
        header.clear_dirty(bit);
    }
}

fn default_mob_slots() -> MobSlots {
    MobSlots {
        data_mob_flags_id: 0,
    }
}

fn default_dragon_slots() -> EnderDragonSlots {
    EnderDragonSlots { data_phase: 10 }
}

fn default_item_slots() -> ItemEntitySlots {
    ItemEntitySlots {
        data_item: Identified::canonical(),
    }
}

fn default_display_slots() -> DisplaySlots {
    DisplaySlots {
        data_transformation_interpolation_start_delta_ticks_id: 0,
        data_transformation_interpolation_duration_id: 0,
        data_pos_rot_interpolation_duration_id: 0,
        data_translation_id: [0.0, 0.0, 0.0],
        data_scale_id: [1.0, 1.0, 1.0],
        data_left_rotation_id: [0.0, 0.0, 0.0, 1.0],
        data_right_rotation_id: [0.0, 0.0, 0.0, 1.0],
        data_billboard_render_constraints_id: 0,
        data_brightness_override_id: -1,
        data_view_range_id: 1.0,
        data_shadow_radius_id: 0.0,
        data_shadow_strength_id: 1.0,
        data_width_id: 0.0,
        data_height_id: 0.0,
        data_glow_color_override_id: -1,
    }
}

fn default_cloud_slots() -> AreaEffectCloudSlots {
    AreaEffectCloudSlots {
        data_radius: 3.0,
        data_waiting: false,
        data_particle: Identified::canonical(),
    }
}

fn default_player_slots() -> PlayerSlots {
    PlayerSlots {
        data_player_absorption_id: 0.0,
        data_score_id: 0,
        data_shoulder_parrot_left: None,
        data_shoulder_parrot_right: None,
    }
}

/// The synced slots of a player nobody has touched: what a record's inline K4 body and the store's table both start from.
pub(crate) fn default_player_synced_slots() -> PlayerSyncedSlots {
    PlayerSyncedSlots {
        header: SyncedHeader::default(),
        living: default_living_slots(),
        avatar: default_avatar_slots(),
        player: default_player_slots(),
    }
}

fn read_player_plain(synced: &PlayerSyncedSlots, index: u8) -> Option<SyncedWireValue> {
    match index {
        8..=14 => read_living_plain(&synced.living, index),
        15 | 16 => read_avatar_plain(&synced.avatar, index),
        17 => Some(read_plain_slot(&synced.player.data_player_absorption_id)),
        18 => Some(read_plain_slot(&synced.player.data_score_id)),
        19 => Some(read_plain_slot(&synced.player.data_shoulder_parrot_left)),
        20 => Some(read_plain_slot(&synced.player.data_shoulder_parrot_right)),
        _ => None,
    }
}

fn write_player_plain(
    synced: &mut PlayerSyncedSlots,
    index: u8,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    match index {
        8..=14 => write_living_plain(&mut synced.living, index, value),
        15 | 16 => write_avatar_plain(&mut synced.avatar, index, value),
        17 => write_plain_slot(&mut synced.player.data_player_absorption_id, value),
        18 => write_plain_slot(&mut synced.player.data_score_id, value),
        19 => write_plain_slot(&mut synced.player.data_shoulder_parrot_left, value),
        20 => write_plain_slot(&mut synced.player.data_shoulder_parrot_right, value),
        _ => None,
    }
}

fn player_particles_mut(
    synced: &mut PlayerSyncedSlots,
    index: u8,
) -> Option<IdentifiedSlotMut<'_>> {
    match index {
        10 => Some(IdentifiedSlotMut::Particles(
            &mut synced.living.data_effect_particles,
        )),
        _ => None,
    }
}

fn player_particles(synced: &PlayerSyncedSlots, index: u8) -> Option<IdentifiedSlotRef<'_>> {
    match index {
        10 => Some(IdentifiedSlotRef::Particles(
            &synced.living.data_effect_particles,
        )),
        _ => None,
    }
}

/// The tag write borrow of a record-owned cold body, outside any journal frame unless `undo` names one.
pub(crate) fn cold_tags_mut<'a>(
    cold: &'a mut ColdBase,
    undo: Option<TagUndoSlot<'a>>,
) -> LiveTagsMut<'a> {
    LiveTagsMut::new(cold.tags_mut_raw(), undo)
}

/// Puts an exact pre-frame tag set back on a record-owned cold body.
pub(crate) fn cold_restore_tags(cold: &mut ColdBase, undo: BodyUndoTags) {
    cold.restore_tags_raw(undo.0);
}

fn read_display_plain(display: &DisplaySlots, index: u8) -> Option<SyncedWireValue> {
    match index {
        8 => Some(read_plain_slot(
            &display.data_transformation_interpolation_start_delta_ticks_id,
        )),
        9 => Some(read_plain_slot(
            &display.data_transformation_interpolation_duration_id,
        )),
        10 => Some(read_plain_slot(
            &display.data_pos_rot_interpolation_duration_id,
        )),
        11 => Some(read_plain_slot(&display.data_translation_id)),
        12 => Some(read_plain_slot(&display.data_scale_id)),
        13 => Some(read_plain_slot(&display.data_left_rotation_id)),
        14 => Some(read_plain_slot(&display.data_right_rotation_id)),
        15 => Some(read_plain_slot(
            &display.data_billboard_render_constraints_id,
        )),
        16 => Some(read_plain_slot(&display.data_brightness_override_id)),
        17 => Some(read_plain_slot(&display.data_view_range_id)),
        18 => Some(read_plain_slot(&display.data_shadow_radius_id)),
        19 => Some(read_plain_slot(&display.data_shadow_strength_id)),
        20 => Some(read_plain_slot(&display.data_width_id)),
        21 => Some(read_plain_slot(&display.data_height_id)),
        22 => Some(read_plain_slot(&display.data_glow_color_override_id)),
        _ => None,
    }
}

fn write_display_plain(
    display: &mut DisplaySlots,
    index: u8,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    match index {
        8 => write_plain_slot(
            &mut display.data_transformation_interpolation_start_delta_ticks_id,
            value,
        ),
        9 => write_plain_slot(
            &mut display.data_transformation_interpolation_duration_id,
            value,
        ),
        10 => write_plain_slot(&mut display.data_pos_rot_interpolation_duration_id, value),
        11 => write_plain_slot(&mut display.data_translation_id, value),
        12 => write_plain_slot(&mut display.data_scale_id, value),
        13 => write_plain_slot(&mut display.data_left_rotation_id, value),
        14 => write_plain_slot(&mut display.data_right_rotation_id, value),
        15 => write_plain_slot(&mut display.data_billboard_render_constraints_id, value),
        16 => write_plain_slot(&mut display.data_brightness_override_id, value),
        17 => write_plain_slot(&mut display.data_view_range_id, value),
        18 => write_plain_slot(&mut display.data_shadow_radius_id, value),
        19 => write_plain_slot(&mut display.data_shadow_strength_id, value),
        20 => write_plain_slot(&mut display.data_width_id, value),
        21 => write_plain_slot(&mut display.data_height_id, value),
        22 => write_plain_slot(&mut display.data_glow_color_override_id, value),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct MobBody {
    synced: MobBaseSyncedSlots,
    species: Option<Arc<MobSpeciesSlots>>,
    pub ai_cooldown: u32,
    pub latch_flags: u32,
}

impl Default for MobBody {
    fn default() -> Self {
        Self::new()
    }
}

impl MobBody {
    pub fn new() -> Self {
        Self {
            synced: MobBaseSyncedSlots {
                header: SyncedHeader::default(),
                living: default_living_slots(),
                mob: default_mob_slots(),
            },
            species: None,
            ai_cooldown: 0,
            latch_flags: 0,
        }
    }

    /// The mob body of `kind` with its species slots (index 16 onward) at their vanilla defaults.
    pub fn for_kind(kind: EntityTypeKey) -> Self {
        Self {
            species: MobSpeciesSlots::for_kind(kind).map(Arc::new),
            ..Self::new()
        }
    }

    pub fn with_health(health: f32) -> Self {
        let mut body = Self::new();
        body.synced.living.data_health_id = health;
        body
    }

    pub fn synced(&self) -> &MobBaseSyncedSlots {
        &self.synced
    }

    pub fn living(&self) -> &LivingSlots {
        &self.synced.living
    }

    pub fn mob(&self) -> &MobSlots {
        &self.synced.mob
    }

    pub fn species(&self) -> Option<&MobSpeciesSlots> {
        self.species.as_deref()
    }

    pub fn species_mut(&mut self) -> Option<&mut MobSpeciesSlots> {
        self.species.as_mut().map(Arc::make_mut)
    }

    pub fn species_arc(&self) -> Option<&Arc<MobSpeciesSlots>> {
        self.species.as_ref()
    }

    pub fn set_species_arc(&mut self, species: Option<Arc<MobSpeciesSlots>>) {
        self.species = species;
    }

    pub fn health(&self) -> f32 {
        self.synced.living.data_health_id
    }

    pub fn living_flags(&self) -> i8 {
        self.synced.living.data_living_entity_flags
    }

    pub fn effect_particles(&self) -> &SlotParticles {
        self.synced.living.data_effect_particles.value()
    }

    pub fn effect_ambient(&self) -> bool {
        self.synced.living.data_effect_ambience_id
    }

    pub fn arrow_count(&self) -> i32 {
        self.synced.living.data_arrow_count_id
    }

    pub fn stinger_count(&self) -> i32 {
        self.synced.living.data_stinger_count_id
    }

    pub fn sleeping_pos(&self) -> Option<[i32; 3]> {
        self.synced.living.sleeping_pos_id
    }

    pub fn mob_flags(&self) -> i8 {
        self.synced.mob.data_mob_flags_id
    }

    pub fn no_ai(&self) -> bool {
        (self.synced.mob.data_mob_flags_id & 1) != 0
    }

    pub fn left_handed(&self) -> bool {
        (self.synced.mob.data_mob_flags_id & 2) != 0
    }

    pub fn aggressive(&self) -> bool {
        (self.synced.mob.data_mob_flags_id & 4) != 0
    }

    pub fn init_health(mut self, health: f32) -> Self {
        self.synced.living.data_health_id = health;
        self
    }

    pub fn init_living_flags(mut self, flags: i8) -> Self {
        self.synced.living.data_living_entity_flags = flags;
        self
    }

    pub fn init_effect_particles(
        mut self,
        particles: Identified<SlotParticles>,
        ambient: bool,
    ) -> Self {
        self.synced.living.data_effect_particles = particles;
        self.synced.living.data_effect_ambience_id = ambient;
        self
    }

    pub fn init_arrow_count(mut self, count: i32) -> Self {
        self.synced.living.data_arrow_count_id = count;
        self
    }

    pub fn init_stinger_count(mut self, count: i32) -> Self {
        self.synced.living.data_stinger_count_id = count;
        self
    }

    pub fn init_sleeping_pos(mut self, pos: Option<[i32; 3]>) -> Self {
        self.synced.living.sleeping_pos_id = pos;
        self
    }

    pub fn init_mob_flags(mut self, flags: i8) -> Self {
        self.synced.mob.data_mob_flags_id = flags;
        self
    }

    pub fn with_species(mut self, f: impl FnOnce(&mut MobSpeciesSlots)) -> Self {
        if let Some(species) = self.species_mut() {
            f(species);
        }
        self
    }

    fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=14 => read_living_plain(&self.synced.living, index),
            15 => Some(read_plain_slot(&self.synced.mob.data_mob_flags_id)),
            _ => self.species.as_deref()?.read_plain(index),
        }
    }

    fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=14 => write_living_plain(&mut self.synced.living, index, value),
            15 => write_plain_slot(&mut self.synced.mob.data_mob_flags_id, value),
            _ => self.species_mut()?.write_plain(index, value),
        }
    }

    fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8..=14 => read_living_for_pack(&self.synced.living, index),
            15 => Some(read_plain_slot(&self.synced.mob.data_mob_flags_id)),
            _ => self.species.as_deref()?.read_for_pack(index),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DragonBody {
    synced: DragonSyncedSlots,
    pub ai_cooldown: u32,
    pub latch_flags: u32,
}

impl Default for DragonBody {
    fn default() -> Self {
        Self::new()
    }
}

impl DragonBody {
    pub fn new() -> Self {
        Self {
            synced: DragonSyncedSlots {
                header: SyncedHeader::default(),
                living: default_living_slots(),
                mob: default_mob_slots(),
                dragon: default_dragon_slots(),
            },
            ai_cooldown: 0,
            latch_flags: 0,
        }
    }

    pub fn with_health(health: f32) -> Self {
        let mut body = Self::new();
        body.synced.living.data_health_id = health;
        body
    }

    pub fn synced(&self) -> &DragonSyncedSlots {
        &self.synced
    }

    pub fn living(&self) -> &LivingSlots {
        &self.synced.living
    }

    pub fn mob(&self) -> &MobSlots {
        &self.synced.mob
    }

    pub fn dragon(&self) -> &EnderDragonSlots {
        &self.synced.dragon
    }

    pub fn health(&self) -> f32 {
        self.synced.living.data_health_id
    }

    pub fn mob_flags(&self) -> i8 {
        self.synced.mob.data_mob_flags_id
    }

    pub fn phase(&self) -> i32 {
        self.synced.dragon.data_phase
    }

    pub fn init_health(mut self, health: f32) -> Self {
        self.synced.living.data_health_id = health;
        self
    }

    pub fn init_mob_flags(mut self, flags: i8) -> Self {
        self.synced.mob.data_mob_flags_id = flags;
        self
    }

    pub fn with_phase(mut self, phase: i32) -> Self {
        self.synced.dragon.data_phase = phase;
        self
    }
}

#[derive(Clone, Debug)]
pub struct ItemBody {
    synced: ItemEntitySyncedSlots,
    pub pickup_delay: i16,
}

impl Default for ItemBody {
    fn default() -> Self {
        Self::new()
    }
}

impl ItemBody {
    pub fn new() -> Self {
        Self {
            synced: ItemEntitySyncedSlots {
                header: SyncedHeader::default(),
                item: default_item_slots(),
            },
            pickup_delay: 0,
        }
    }

    pub fn with_item(item: Identified<SlotItemStack>) -> Self {
        Self {
            synced: ItemEntitySyncedSlots {
                header: SyncedHeader::default(),
                item: ItemEntitySlots { data_item: item },
            },
            pickup_delay: 0,
        }
    }

    pub fn synced(&self) -> &ItemEntitySyncedSlots {
        &self.synced
    }

    pub fn item(&self) -> &SlotItemStack {
        self.synced.item.data_item.value()
    }

    pub fn item_identified(&self) -> &Identified<SlotItemStack> {
        &self.synced.item.data_item
    }

    pub fn init_item(mut self, item: Identified<SlotItemStack>) -> Self {
        self.synced.item.data_item = item;
        self
    }

    pub fn with_pickup_delay(mut self, ticks: i16) -> Self {
        self.pickup_delay = ticks;
        self
    }
}

#[derive(Clone, Debug)]
pub struct DisplayBody {
    header: SyncedHeader,
    display: DisplaySlots,
    kind: DisplayKindSlots,
    pub latch_flags: u32,
    pub interpolation_ticks: i32,
}

impl Default for DisplayBody {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayBody {
    pub fn new() -> Self {
        Self::with_kind(DisplayKindSlots::None)
    }

    pub fn with_block() -> Self {
        Self::with_kind(DisplayKindSlots::new_block())
    }

    pub fn with_item() -> Self {
        Self::with_kind(DisplayKindSlots::new_item())
    }

    pub fn with_text() -> Self {
        Self::with_kind(DisplayKindSlots::new_text())
    }

    fn with_kind(kind: DisplayKindSlots) -> Self {
        Self {
            header: SyncedHeader::default(),
            display: default_display_slots(),
            kind,
            latch_flags: 0,
            interpolation_ticks: 0,
        }
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.header
    }

    pub fn display(&self) -> &DisplaySlots {
        &self.display
    }

    pub fn kind_slots(&self) -> &DisplayKindSlots {
        &self.kind
    }

    /// The `BlockDisplay` slots; `None` for item, text and bare displays.
    pub fn block(&self) -> Option<&BlockDisplaySlots> {
        self.kind.block()
    }

    /// The `ItemDisplay` slots; `None` for block, text and bare displays.
    pub fn item(&self) -> Option<&ItemDisplaySlots> {
        self.kind.item()
    }

    /// The server-side stack an `ItemDisplay` shows; `None` when empty or not an item display.
    pub fn item_stack(&self) -> Option<&ItemStack> {
        self.kind.item_stack()
    }

    /// Replaces an `ItemDisplay`'s server-side stack; false when this is not an item display.
    pub fn set_item_stack(&mut self, stack: Option<ItemStack>) -> bool {
        self.kind.set_item_stack(stack)
    }

    /// The `TextDisplay` slots; `None` for block, item and bare displays.
    pub fn text(&self) -> Option<&TextDisplaySlots> {
        self.kind.text()
    }

    fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        if index < DISPLAY_KIND_FIRST_INDEX {
            read_display_plain(&self.display, index)
        } else {
            self.kind.read_plain(index)
        }
    }

    fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        if index < DISPLAY_KIND_FIRST_INDEX {
            write_display_plain(&mut self.display, index, value)
        } else {
            self.kind.write_plain(index, value)
        }
    }

    fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        self.kind.identified_slot(index)
    }

    fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        self.kind.identified_slot_mut(index)
    }

    fn read_for_pack(&self, index: u8) -> Option<Value> {
        if index < DISPLAY_KIND_FIRST_INDEX {
            read_display_plain(&self.display, index)
        } else {
            self.kind.read_for_pack(index)
        }
    }
}

#[derive(Clone, Debug)]
pub struct CloudBody {
    synced: AreaEffectCloudSyncedSlots,
    pub wait_time: i32,
}

impl Default for CloudBody {
    fn default() -> Self {
        Self::new()
    }
}

impl CloudBody {
    pub fn new() -> Self {
        Self {
            synced: AreaEffectCloudSyncedSlots {
                header: SyncedHeader::default(),
                cloud: default_cloud_slots(),
            },
            wait_time: 0,
        }
    }

    pub fn synced(&self) -> &AreaEffectCloudSyncedSlots {
        &self.synced
    }

    pub fn cloud(&self) -> &AreaEffectCloudSlots {
        &self.synced.cloud
    }

    pub fn radius(&self) -> f32 {
        self.synced.cloud.data_radius
    }

    pub fn waiting(&self) -> bool {
        self.synced.cloud.data_waiting
    }

    pub fn particle(&self) -> &SlotParticle {
        self.synced.cloud.data_particle.value()
    }

    pub fn particle_identified(&self) -> &Identified<SlotParticle> {
        &self.synced.cloud.data_particle
    }

    pub fn with_radius(mut self, radius: f32) -> Self {
        self.synced.cloud.data_radius = radius;
        self
    }

    pub fn with_waiting(mut self, waiting: bool) -> Self {
        self.synced.cloud.data_waiting = waiting;
        self
    }

    pub fn with_particle(mut self, particle: Identified<SlotParticle>) -> Self {
        self.synced.cloud.data_particle = particle;
        self
    }

    pub fn with_wait_time(mut self, ticks: i32) -> Self {
        self.wait_time = ticks;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct EmptyBody {
    header: SyncedHeader,
}

impl EmptyBody {
    pub const fn new() -> Self {
        Self {
            header: SyncedHeader { dirty: 0 },
        }
    }

    pub const fn header(&self) -> &SyncedHeader {
        &self.header
    }
}

/// Client-side player replica synced slots (`LivingEntity` + `Avatar` + `Player`).
#[derive(Clone, Debug)]
pub struct PlayerReplicaBody {
    synced: PlayerSyncedSlots,
    pub latch_flags: u32,
}

impl Default for PlayerReplicaBody {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerReplicaBody {
    pub fn new() -> Self {
        Self {
            synced: default_player_synced_slots(),
            latch_flags: 0,
        }
    }

    pub fn living(&self) -> &LivingSlots {
        &self.synced.living
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_player_plain(&self.synced, index)
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_player_plain(&mut self.synced, index, value)
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        player_particles(&self.synced, index)
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        player_particles_mut(&mut self.synced, index)
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8..=14 => read_living_for_pack(&self.synced.living, index),
            _ => read_player_plain(&self.synced, index),
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match index {
            10 => Some(
                self.synced
                    .living
                    .data_effect_particles
                    .is_set_to_default(&SlotParticles::canonical_default()),
            ),
            _ => None,
        }
    }
}

/// Dispatches one expression over the 20 non-mob family bodies; `$rest` holds the remaining arms.
macro_rules! family_extra {
    ($value:expr, $b:ident => $body:expr, $($rest:tt)*) => {
        match $value {
            FamilyBody::ArmorStand($b) => $body,
            FamilyBody::ItemFrame($b) => $body,
            FamilyBody::Painting($b) => $body,
            FamilyBody::FallingBlock($b) => $body,
            FamilyBody::Tnt($b) => $body,
            FamilyBody::Boat($b) => $body,
            FamilyBody::Minecart($b) => $body,
            FamilyBody::Arrow($b) => $body,
            FamilyBody::Trident($b) => $body,
            FamilyBody::Projectile($b) => $body,
            FamilyBody::Hook($b) => $body,
            FamilyBody::EndCrystal($b) => $body,
            FamilyBody::ExperienceOrb($b) => $body,
            FamilyBody::Firework($b) => $body,
            FamilyBody::EyeOfEnder($b) => $body,
            FamilyBody::Cushion($b) => $body,
            FamilyBody::Interaction($b) => $body,
            FamilyBody::OminousSpawner($b) => $body,
            FamilyBody::Mannequin($b) => $body,
            FamilyBody::PlayerReplica($b) => $body,
            $($rest)*
        }
    };
}

/// The vanilla class whose hierarchy an unregistered kind's synced slots follow, chosen by its stored body.
fn unregistered_class(body: Option<&FamilyBody>) -> ClassId {
    match body {
        Some(FamilyBody::Mob(_)) => ClassId::Mob,
        Some(FamilyBody::Projectile(_)) => ClassId::ThrowableItemProjectile,
        _ => ClassId::Entity,
    }
}

fn class_lineage(leaf: ClassId) -> impl Iterator<Item = &'static ClassSpec> {
    std::iter::successors(Some(class_spec(leaf)), |spec| spec.parent.map(class_spec))
}

/// The vanilla kind whose layout is exactly `unregistered_class(body)`'s hierarchy.
fn unregistered_layout_spec(body: Option<&FamilyBody>) -> &'static KindSpec {
    let stand_in = match unregistered_class(body) {
        ClassId::Mob => vt::GIANT,
        ClassId::ThrowableItemProjectile => vt::SNOWBALL,
        _ => vt::MARKER,
    };
    kind_spec(stand_in).expect("layout stand-in kinds are vanilla")
}

/// The spec whose layout carries `kind`'s synced slots; an unregistered kind borrows the vanilla kind laid out as its body's class.
pub fn layout_kind_spec(kind: EntityTypeKey, body: Option<&FamilyBody>) -> &'static KindSpec {
    kind_spec(kind).unwrap_or_else(|| {
        if crate::projectiles::arrow_type_by_key(kind).is_some() {
            kind_spec(vt::ARROW).expect("arrow is a vanilla kind")
        } else {
            unregistered_layout_spec(body)
        }
    })
}

/// The synced slot `index` of `kind`, resolved through `layout_kind_spec`.
pub fn layout_slot(
    kind: EntityTypeKey,
    body: Option<&FamilyBody>,
    index: u8,
) -> Option<&'static SlotSpec> {
    layout_kind_spec(kind, body)
        .layout
        .slots
        .iter()
        .find(|slot| slot.index == index)
}

/// Typed per-family entity body owned by `EntityStore` alongside `EntityBase` and `ColdBase`.
#[derive(Clone, Debug)]
pub enum FamilyBody {
    Mob(MobBody),
    Dragon(DragonBody),
    Item(ItemBody),
    Display(DisplayBody),
    Cloud(CloudBody),
    Empty(EmptyBody),
    ArmorStand(Box<ArmorStandBody>),
    ItemFrame(Box<ItemFrameBody>),
    Painting(Box<PaintingBody>),
    FallingBlock(FallingBlockBody),
    Tnt(TntBody),
    Boat(BoatBody),
    Minecart(Box<MinecartBody>),
    Arrow(ArrowBody),
    Trident(TridentBody),
    Projectile(Box<ProjectileBody>),
    Hook(HookBody),
    EndCrystal(EndCrystalBody),
    ExperienceOrb(ExperienceOrbBody),
    Firework(Box<FireworkBody>),
    EyeOfEnder(Box<EyeOfEnderBody>),
    Cushion(CushionBody),
    Interaction(InteractionBody),
    OminousSpawner(Box<OminousSpawnerBody>),
    Mannequin(Box<MannequinBody>),
    PlayerReplica(Box<PlayerReplicaBody>),
}

impl FamilyBody {
    pub fn for_kind(kind: EntityTypeKey) -> Self {
        let Some(spec) = kind_spec(kind) else {
            return Self::Empty(EmptyBody::new());
        };
        let has = |class| spec.has_class(class);
        if has(ClassId::EnderDragon) {
            Self::Dragon(DragonBody::new())
        } else if has(ClassId::Mob) {
            Self::Mob(MobBody::for_kind(kind))
        } else if has(ClassId::ItemEntity) {
            Self::Item(ItemBody::new())
        } else if has(ClassId::BlockDisplay) {
            Self::Display(DisplayBody::with_block())
        } else if has(ClassId::ItemDisplay) {
            Self::Display(DisplayBody::with_item())
        } else if has(ClassId::TextDisplay) {
            Self::Display(DisplayBody::with_text())
        } else if has(ClassId::Display) {
            Self::Display(DisplayBody::new())
        } else if has(ClassId::AreaEffectCloud) {
            Self::Cloud(CloudBody::new())
        } else if has(ClassId::ArmorStand) {
            Self::ArmorStand(Box::default())
        } else if has(ClassId::ItemFrame) {
            Self::ItemFrame(Box::default())
        } else if has(ClassId::Painting) {
            Self::Painting(Box::default())
        } else if has(ClassId::FallingBlockEntity) {
            Self::FallingBlock(FallingBlockBody::new())
        } else if has(ClassId::PrimedTnt) {
            Self::Tnt(TntBody::new())
        } else if has(ClassId::AbstractBoat) {
            Self::Boat(BoatBody::new())
        } else if has(ClassId::AbstractMinecart) {
            Self::Minecart(Box::new(MinecartBody::for_kind(kind)))
        } else if has(ClassId::ThrownTrident) {
            Self::Trident(TridentBody::new())
        } else if has(ClassId::AbstractArrow) {
            Self::Arrow(ArrowBody::for_kind(kind))
        } else if has(ClassId::Fireball)
            || has(ClassId::WitherSkull)
            || has(ClassId::ThrowableItemProjectile)
        {
            Self::Projectile(Box::new(ProjectileBody::for_kind(kind).expect(
                "projectile kind with class slots must map in ProjectileBody::for_kind",
            )))
        } else if has(ClassId::FishingHook) {
            Self::Hook(HookBody::new())
        } else if has(ClassId::EndCrystal) {
            Self::EndCrystal(EndCrystalBody::new())
        } else if has(ClassId::ExperienceOrb) {
            Self::ExperienceOrb(ExperienceOrbBody::new())
        } else if has(ClassId::FireworkRocketEntity) {
            Self::Firework(Box::default())
        } else if has(ClassId::EyeOfEnder) {
            Self::EyeOfEnder(Box::default())
        } else if has(ClassId::Cushion) {
            Self::Cushion(CushionBody::new())
        } else if has(ClassId::Interaction) {
            Self::Interaction(InteractionBody::new())
        } else if has(ClassId::OminousItemSpawner) {
            Self::OminousSpawner(Box::default())
        } else if has(ClassId::Mannequin) {
            Self::Mannequin(Box::default())
        } else if has(ClassId::Player) {
            Self::PlayerReplica(Box::default())
        } else {
            Self::Empty(EmptyBody::new())
        }
    }

    /// The body of `kind`: its vanilla family, or for a kind with no generated spec the family its flags select.
    pub fn for_entity(kind: EntityTypeKey, is_mob: bool, is_thrown_projectile: bool) -> Self {
        if kind_spec(kind).is_some() {
            Self::for_kind(kind)
        } else if crate::projectiles::arrow_type_by_key(kind).is_some() {
            Self::for_kind(vt::ARROW)
        } else {
            Self::for_unregistered(is_mob, is_thrown_projectile)
        }
    }

    /// The body of a kind with no generated spec: a mob, a thrown item projectile, or a bare entity.
    pub fn for_unregistered(is_mob: bool, is_thrown_projectile: bool) -> Self {
        if is_mob {
            Self::Mob(MobBody::new())
        } else if is_thrown_projectile {
            Self::Projectile(Box::new(
                ProjectileBody::for_kind(vt::SNOWBALL)
                    .expect("snowball maps in ProjectileBody::for_kind"),
            ))
        } else {
            Self::Empty(EmptyBody::new())
        }
    }

    pub fn header(&self) -> &SyncedHeader {
        family_extra!(self, b => b.header(),
            Self::Mob(b) => &b.synced.header,
            Self::Dragon(b) => &b.synced.header,
            Self::Item(b) => &b.synced.header,
            Self::Display(b) => &b.header,
            Self::Cloud(b) => &b.synced.header,
            Self::Empty(b) => &b.header,
        )
    }

    fn header_mut(&mut self) -> &mut SyncedHeader {
        family_extra!(self, b => b.header_mut(),
            Self::Mob(b) => &mut b.synced.header,
            Self::Dragon(b) => &mut b.synced.header,
            Self::Item(b) => &mut b.synced.header,
            Self::Display(b) => &mut b.header,
            Self::Cloud(b) => &mut b.synced.header,
            Self::Empty(b) => &mut b.header,
        )
    }

    pub fn living(&self) -> Option<&LivingSlots> {
        match self {
            Self::Mob(b) => Some(&b.synced.living),
            Self::Dragon(b) => Some(&b.synced.living),
            Self::ArmorStand(b) => Some(b.living()),
            Self::Mannequin(b) => Some(b.living()),
            Self::PlayerReplica(b) => Some(b.living()),
            _ => None,
        }
    }

    pub fn mob(&self) -> Option<&MobSlots> {
        match self {
            Self::Mob(b) => Some(&b.synced.mob),
            Self::Dragon(b) => Some(&b.synced.mob),
            _ => None,
        }
    }

    pub fn dragon(&self) -> Option<&EnderDragonSlots> {
        match self {
            Self::Dragon(b) => Some(&b.synced.dragon),
            _ => None,
        }
    }

    pub fn item(&self) -> Option<&ItemEntitySlots> {
        match self {
            Self::Item(b) => Some(&b.synced.item),
            _ => None,
        }
    }

    pub fn display(&self) -> Option<&DisplaySlots> {
        match self {
            Self::Display(b) => Some(&b.display),
            _ => None,
        }
    }

    pub fn display_body(&self) -> Option<&DisplayBody> {
        match self {
            Self::Display(b) => Some(b),
            _ => None,
        }
    }

    pub fn cloud(&self) -> Option<&AreaEffectCloudSlots> {
        match self {
            Self::Cloud(b) => Some(&b.synced.cloud),
            _ => None,
        }
    }

    pub fn mob_species(&self) -> Option<&MobSpeciesSlots> {
        match self {
            Self::Mob(b) => b.species(),
            _ => None,
        }
    }

    pub fn mob_species_arc(&self) -> Option<&Arc<MobSpeciesSlots>> {
        match self {
            Self::Mob(b) => b.species_arc(),
            _ => None,
        }
    }

    pub fn health(&self) -> Option<f32> {
        self.living().map(|living| living.data_health_id)
    }

    pub fn is_dead_or_dying(&self) -> bool {
        self.health().is_some_and(|health| health <= 0.0)
    }

    pub fn no_ai(&self) -> bool {
        self.mob()
            .is_some_and(|mob| (mob.data_mob_flags_id & 1) != 0)
    }

    pub fn left_handed(&self) -> bool {
        self.mob()
            .is_some_and(|mob| (mob.data_mob_flags_id & 2) != 0)
    }

    pub fn aggressive(&self) -> bool {
        self.mob()
            .is_some_and(|mob| (mob.data_mob_flags_id & 4) != 0)
    }

    pub fn mob_flags(&self) -> Option<i8> {
        self.mob().map(|mob| mob.data_mob_flags_id)
    }

    pub fn living_flags(&self) -> Option<i8> {
        self.living().map(|living| living.data_living_entity_flags)
    }

    pub fn sleeping_pos(&self) -> Option<[i32; 3]> {
        self.living().and_then(|living| living.sleeping_pos_id)
    }

    pub fn arrow_count(&self) -> Option<i32> {
        self.living().map(|living| living.data_arrow_count_id)
    }

    pub fn stinger_count(&self) -> Option<i32> {
        self.living().map(|living| living.data_stinger_count_id)
    }

    pub fn effect_particles(&self) -> Option<&SlotParticles> {
        self.living()
            .map(|living| living.data_effect_particles.value())
    }

    pub fn effect_ambient(&self) -> Option<bool> {
        self.living().map(|living| living.data_effect_ambience_id)
    }

    pub fn vehicle(&self) -> Option<&VehicleEntitySlots> {
        match self {
            Self::Boat(b) => Some(b.vehicle()),
            Self::Minecart(b) => Some(b.vehicle()),
            _ => None,
        }
    }

    pub fn mob_body(&self) -> Option<&MobBody> {
        match self {
            Self::Mob(b) => Some(b),
            _ => None,
        }
    }

    pub fn dragon_body(&self) -> Option<&DragonBody> {
        match self {
            Self::Dragon(b) => Some(b),
            _ => None,
        }
    }

    pub fn item_body(&self) -> Option<&ItemBody> {
        match self {
            Self::Item(b) => Some(b),
            _ => None,
        }
    }

    pub fn cloud_body(&self) -> Option<&CloudBody> {
        match self {
            Self::Cloud(b) => Some(b),
            _ => None,
        }
    }

    pub fn armor_stand_body(&self) -> Option<&ArmorStandBody> {
        match self {
            Self::ArmorStand(b) => Some(b),
            _ => None,
        }
    }

    pub fn item_frame_body(&self) -> Option<&ItemFrameBody> {
        match self {
            Self::ItemFrame(b) => Some(b),
            _ => None,
        }
    }

    pub fn painting_body(&self) -> Option<&PaintingBody> {
        match self {
            Self::Painting(b) => Some(b),
            _ => None,
        }
    }

    pub fn falling_block_body(&self) -> Option<&FallingBlockBody> {
        match self {
            Self::FallingBlock(b) => Some(b),
            _ => None,
        }
    }

    pub fn tnt_body(&self) -> Option<&TntBody> {
        match self {
            Self::Tnt(b) => Some(b),
            _ => None,
        }
    }

    pub fn boat_body(&self) -> Option<&BoatBody> {
        match self {
            Self::Boat(b) => Some(b),
            _ => None,
        }
    }

    pub fn minecart_body(&self) -> Option<&MinecartBody> {
        match self {
            Self::Minecart(b) => Some(b),
            _ => None,
        }
    }

    pub fn arrow_body(&self) -> Option<&ArrowBody> {
        match self {
            Self::Arrow(b) => Some(b),
            _ => None,
        }
    }

    pub fn trident_body(&self) -> Option<&TridentBody> {
        match self {
            Self::Trident(b) => Some(b),
            _ => None,
        }
    }

    pub fn projectile_body(&self) -> Option<&ProjectileBody> {
        match self {
            Self::Projectile(b) => Some(b),
            _ => None,
        }
    }

    pub fn hook_body(&self) -> Option<&HookBody> {
        match self {
            Self::Hook(b) => Some(b),
            _ => None,
        }
    }

    pub fn end_crystal_body(&self) -> Option<&EndCrystalBody> {
        match self {
            Self::EndCrystal(b) => Some(b),
            _ => None,
        }
    }

    pub fn experience_orb_body(&self) -> Option<&ExperienceOrbBody> {
        match self {
            Self::ExperienceOrb(b) => Some(b),
            _ => None,
        }
    }

    pub fn firework_body(&self) -> Option<&FireworkBody> {
        match self {
            Self::Firework(b) => Some(b),
            _ => None,
        }
    }

    pub fn eye_of_ender_body(&self) -> Option<&EyeOfEnderBody> {
        match self {
            Self::EyeOfEnder(b) => Some(b),
            _ => None,
        }
    }

    pub fn cushion_body(&self) -> Option<&CushionBody> {
        match self {
            Self::Cushion(b) => Some(b),
            _ => None,
        }
    }

    pub fn interaction_body(&self) -> Option<&InteractionBody> {
        match self {
            Self::Interaction(b) => Some(b),
            _ => None,
        }
    }

    pub fn ominous_spawner_body(&self) -> Option<&OminousSpawnerBody> {
        match self {
            Self::OminousSpawner(b) => Some(b),
            _ => None,
        }
    }

    pub fn mannequin_body(&self) -> Option<&MannequinBody> {
        match self {
            Self::Mannequin(b) => Some(b),
            _ => None,
        }
    }

    pub fn item_slot(&self) -> Option<&SlotItemStack> {
        self.item_body().map(ItemBody::item)
    }

    pub fn orb_value(&self) -> Option<i32> {
        self.experience_orb_body().map(ExperienceOrbBody::value)
    }

    pub fn painting_facing(&self) -> Option<SlotDirection> {
        self.painting_body().map(PaintingBody::facing)
    }

    pub fn painting_variant(&self) -> Option<&SlotPaintingVariant> {
        self.painting_body().map(PaintingBody::variant)
    }

    pub fn cushion_color(&self) -> Option<SlotDyeColor> {
        self.cushion_body().map(CushionBody::color)
    }

    pub fn item_frame_facing(&self) -> Option<SlotDirection> {
        self.item_frame_body().map(ItemFrameBody::facing)
    }

    pub fn item_frame_rotation(&self) -> Option<i32> {
        self.item_frame_body().map(ItemFrameBody::rotation)
    }

    pub fn item_frame_item(&self) -> Option<&SlotItemStack> {
        self.item_frame_body().map(ItemFrameBody::item)
    }

    pub fn armor_stand_client_flags(&self) -> Option<i8> {
        self.armor_stand_body().map(ArmorStandBody::client_flags)
    }

    pub fn armor_stand_poses(&self) -> Option<[[f32; 3]; 6]> {
        self.armor_stand_body().map(ArmorStandBody::poses)
    }

    pub fn projectile_item(&self) -> Option<&SlotItemStack> {
        self.projectile_body().and_then(ProjectileBody::item)
    }

    pub fn wither_dangerous(&self) -> Option<bool> {
        self.projectile_body()
            .and_then(ProjectileBody::wither_dangerous)
    }

    pub fn arrow_flags(&self) -> Option<i8> {
        match self {
            Self::Arrow(b) => Some(b.flags()),
            Self::Trident(b) => Some(b.flags()),
            _ => None,
        }
    }

    pub fn arrow_pierce(&self) -> Option<i8> {
        match self {
            Self::Arrow(b) => Some(b.pierce_level()),
            Self::Trident(b) => Some(b.pierce_level()),
            _ => None,
        }
    }

    pub fn arrow_in_ground(&self) -> Option<bool> {
        match self {
            Self::Arrow(b) => Some(b.in_ground()),
            Self::Trident(b) => Some(b.in_ground()),
            _ => None,
        }
    }

    pub fn arrow_effect_color(&self) -> Option<i32> {
        self.arrow_body().and_then(ArrowBody::effect_color)
    }

    pub fn trident_loyalty(&self) -> Option<i8> {
        self.trident_body().map(TridentBody::loyalty)
    }

    pub fn trident_foil(&self) -> Option<bool> {
        self.trident_body().map(TridentBody::foil)
    }

    pub fn falling_start_pos(&self) -> Option<[i32; 3]> {
        self.falling_block_body().map(FallingBlockBody::start_pos)
    }

    pub fn tnt_fuse(&self) -> Option<i32> {
        self.tnt_body().map(TntBody::fuse)
    }

    pub fn tnt_block_state(&self) -> Option<SlotBlockState> {
        self.tnt_body().map(TntBody::block_state)
    }

    pub fn boat_hurt(&self) -> Option<(i32, i32)> {
        self.boat_body().map(|b| (b.hurt_time(), b.hurt_dir()))
    }

    pub fn boat_damage(&self) -> Option<f32> {
        self.boat_body().map(BoatBody::damage)
    }

    pub fn boat_bubble_time(&self) -> Option<i32> {
        self.boat_body().map(BoatBody::bubble_time)
    }

    pub fn boat_paddling(&self) -> Option<[bool; 2]> {
        self.boat_body().map(BoatBody::paddling)
    }

    pub fn minecart_hurt(&self) -> Option<(i32, i32)> {
        self.minecart_body().map(|b| (b.hurt_time(), b.hurt_dir()))
    }

    pub fn minecart_damage(&self) -> Option<f32> {
        self.minecart_body().map(MinecartBody::damage)
    }

    pub fn minecart_fuel(&self) -> Option<bool> {
        self.minecart_body().and_then(MinecartBody::fuel)
    }

    pub fn minecart_custom_display(&self) -> Option<SlotBlockState> {
        self.minecart_body().and_then(MinecartBody::custom_display)
    }

    pub fn minecart_display_offset(&self) -> Option<i32> {
        self.minecart_body().map(MinecartBody::display_offset)
    }

    pub fn minecart_command(&self) -> Option<&str> {
        self.minecart_body().and_then(MinecartBody::command)
    }

    pub fn minecart_output(&self) -> Option<&SlotComponent> {
        self.minecart_body().and_then(MinecartBody::last_output)
    }

    pub fn firework_item(&self) -> Option<&SlotItemStack> {
        self.firework_body().map(FireworkBody::item)
    }

    pub fn firework_attached_to(&self) -> Option<u32> {
        self.firework_body().and_then(FireworkBody::attached_to)
    }

    pub fn firework_angled(&self) -> Option<bool> {
        self.firework_body().map(FireworkBody::shot_at_angle)
    }

    pub fn hook_hooked_in(&self) -> Option<u32> {
        self.hook_body().and_then(HookBody::hooked_in)
    }

    pub fn hook_hooked_entity_raw(&self) -> Option<i32> {
        self.hook_body().map(HookBody::hooked_entity_raw)
    }

    pub fn hook_biting(&self) -> Option<bool> {
        self.hook_body().map(HookBody::biting)
    }

    pub fn ominous_item(&self) -> Option<&SlotItemStack> {
        self.ominous_spawner_body().map(OminousSpawnerBody::item)
    }

    pub fn interaction_dims(&self) -> Option<(f32, f32)> {
        self.interaction_body().map(InteractionBody::dims)
    }

    pub fn interaction_response(&self) -> Option<bool> {
        self.interaction_body().map(InteractionBody::response)
    }

    pub fn dragon_phase(&self) -> Option<i32> {
        self.dragon_body().map(DragonBody::phase)
    }

    pub fn crystal_beam(&self) -> Option<[i32; 3]> {
        self.end_crystal_body()
            .and_then(EndCrystalBody::beam_target)
    }

    pub fn crystal_show_bottom(&self) -> Option<bool> {
        self.end_crystal_body().map(EndCrystalBody::show_bottom)
    }

    pub fn cloud_radius(&self) -> Option<f32> {
        self.cloud_body().map(CloudBody::radius)
    }

    pub fn cloud_waiting(&self) -> Option<bool> {
        self.cloud_body().map(CloudBody::waiting)
    }

    pub fn cloud_particle(&self) -> Option<&SlotParticle> {
        self.cloud_body().map(CloudBody::particle)
    }

    pub fn eye_item(&self) -> Option<&SlotItemStack> {
        self.eye_of_ender_body().map(EyeOfEnderBody::item)
    }

    pub fn mannequin_profile(&self) -> Option<&SlotResolvableProfile> {
        self.mannequin_body().map(MannequinBody::profile)
    }

    pub fn mannequin_immovable(&self) -> Option<bool> {
        self.mannequin_body().map(MannequinBody::immovable)
    }

    pub fn mannequin_description(&self) -> Option<&SlotComponent> {
        self.mannequin_body().and_then(MannequinBody::description)
    }

    pub fn mannequin_main_hand(&self) -> Option<SlotHumanoidArm> {
        self.mannequin_body().map(MannequinBody::main_hand)
    }

    pub fn mannequin_model_customisation(&self) -> Option<i8> {
        self.mannequin_body()
            .map(MannequinBody::model_customisation)
    }

    /// The server-side `on_set` latches this body has raised since the tracker last consumed them.
    pub fn latch_flags(&self) -> u32 {
        self.latch_flags_ref().copied().unwrap_or(0)
    }

    fn set_latch_flags(&mut self, flags: u32) {
        if let Some(latch) = self.latch_flags_mut() {
            *latch = flags;
        }
    }

    fn latch_flags_ref(&self) -> Option<&u32> {
        family_extra!(self, b => Some(&b.latch_flags),
            Self::Mob(b) => Some(&b.latch_flags),
            Self::Dragon(b) => Some(&b.latch_flags),
            Self::Display(b) => Some(&b.latch_flags),
            Self::Item(_) | Self::Cloud(_) | Self::Empty(_) => None,
        )
    }

    fn latch_flags_mut(&mut self) -> Option<&mut u32> {
        family_extra!(self, b => Some(&mut b.latch_flags),
            Self::Mob(b) => Some(&mut b.latch_flags),
            Self::Dragon(b) => Some(&mut b.latch_flags),
            Self::Display(b) => Some(&mut b.latch_flags),
            Self::Item(_) | Self::Cloud(_) | Self::Empty(_) => None,
        )
    }

    fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        family_extra!(self, b => b.read_plain(index),
            Self::Mob(b) => b.read_plain(index),
            Self::Dragon(b) => match index {
                8..=14 => read_living_plain(&b.synced.living, index),
                15 => Some(read_plain_slot(&b.synced.mob.data_mob_flags_id)),
                16 => Some(read_plain_slot(&b.synced.dragon.data_phase)),
                _ => None,
            },
            Self::Display(b) => b.read_plain(index),
            Self::Cloud(b) => match index {
                8 => Some(read_plain_slot(&b.synced.cloud.data_radius)),
                9 => Some(read_plain_slot(&b.synced.cloud.data_waiting)),
                _ => None,
            },
            Self::Item(_) | Self::Empty(_) => None,
        )
    }

    fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        family_extra!(self, b => b.write_plain(index, value),
            Self::Mob(b) => b.write_plain(index, value),
            Self::Dragon(b) => match index {
                8..=14 => write_living_plain(&mut b.synced.living, index, value),
                15 => write_plain_slot(&mut b.synced.mob.data_mob_flags_id, value),
                16 => write_plain_slot(&mut b.synced.dragon.data_phase, value),
                _ => None,
            },
            Self::Display(b) => b.write_plain(index, value),
            Self::Cloud(b) => match index {
                8 => write_plain_slot(&mut b.synced.cloud.data_radius, value),
                9 => write_plain_slot(&mut b.synced.cloud.data_waiting, value),
                _ => None,
            },
            Self::Item(_) | Self::Empty(_) => None,
        )
    }

    /// The wire value of class slot `index` (8 onward, plain or identity) as the tracker packs it.
    pub fn read_slot_for_pack(&self, index: u8) -> Option<Value> {
        family_extra!(self, b => b.read_for_pack(index),
            Self::Mob(b) => b.read_for_pack(index),
            Self::Dragon(b) => match index {
                8..=14 => read_living_for_pack(&b.synced.living, index),
                _ => self.read_plain(index),
            },
            Self::Item(b) => match index {
                8 => Some(b.synced.item.data_item.value().to_wire()),
                _ => None,
            },
            Self::Display(b) => b.read_for_pack(index),
            Self::Cloud(b) => match index {
                10 => Some(b.synced.cloud.data_particle.value().to_wire()),
                _ => self.read_plain(index),
            },
            Self::Empty(_) => None,
        )
    }

    /// `Some(true)` iff identity slot `index` still holds its initial default object; `None` for any other slot.
    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        family_extra!(self, b => b.is_default_identified(index),
            Self::Mob(_) | Self::Dragon(_) => match index {
                10 => Some(
                    self.living()?
                        .data_effect_particles
                        .is_set_to_default(&SlotParticles::canonical_default()),
                ),
                _ => None,
            },
            Self::Item(b) => match index {
                8 => Some(
                    b.synced
                        .item
                        .data_item
                        .is_set_to_default(&SlotItemStack::canonical_default()),
                ),
                _ => None,
            },
            Self::Display(b) => b.kind.is_default_identified(index),
            Self::Cloud(b) => match index {
                10 => Some(
                    b.synced
                        .cloud
                        .data_particle
                        .is_set_to_default(&SlotParticle::canonical_default()),
                ),
                _ => None,
            },
            Self::Empty(_) => None,
        )
    }

    fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        family_extra!(self, b => b.identified_slot(index),
            Self::Mob(b) => match index {
                10 => Some(IdentifiedSlotRef::Particles(&b.synced.living.data_effect_particles)),
                _ => None,
            },
            Self::Dragon(b) => match index {
                10 => Some(IdentifiedSlotRef::Particles(&b.synced.living.data_effect_particles)),
                _ => None,
            },
            Self::Item(b) => match index {
                8 => Some(IdentifiedSlotRef::ItemStack(&b.synced.item.data_item)),
                _ => None,
            },
            Self::Display(b) => b.identified_slot(index),
            Self::Cloud(b) => match index {
                10 => Some(IdentifiedSlotRef::Particle(&b.synced.cloud.data_particle)),
                _ => None,
            },
            Self::Empty(_) => None,
        )
    }

    fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        family_extra!(self, b => b.identified_slot_mut(index),
            Self::Mob(b) => match index {
                10 => Some(IdentifiedSlotMut::Particles(
                    &mut b.synced.living.data_effect_particles,
                )),
                _ => None,
            },
            Self::Dragon(b) => match index {
                10 => Some(IdentifiedSlotMut::Particles(
                    &mut b.synced.living.data_effect_particles,
                )),
                _ => None,
            },
            Self::Item(b) => match index {
                8 => Some(IdentifiedSlotMut::ItemStack(&mut b.synced.item.data_item)),
                _ => None,
            },
            Self::Display(b) => b.identified_slot_mut(index),
            Self::Cloud(b) => match index {
                10 => Some(IdentifiedSlotMut::Particle(&mut b.synced.cloud.data_particle)),
                _ => None,
            },
            Self::Empty(_) => None,
        )
    }

    fn unsynced_snapshot(&self) -> UnsyncedBodySnapshot {
        match self {
            Self::Mob(b) => UnsyncedBodySnapshot::Mob {
                ai_cooldown: b.ai_cooldown,
            },
            Self::Dragon(b) => UnsyncedBodySnapshot::Dragon {
                ai_cooldown: b.ai_cooldown,
            },
            Self::Item(b) => UnsyncedBodySnapshot::Item {
                pickup_delay: b.pickup_delay,
            },
            Self::Display(b) => UnsyncedBodySnapshot::Display {
                interpolation_ticks: b.interpolation_ticks,
            },
            Self::Cloud(b) => UnsyncedBodySnapshot::Cloud {
                wait_time: b.wait_time,
            },
            _ => UnsyncedBodySnapshot::Empty,
        }
    }

    fn restore_unsynced_snapshot(&mut self, before: UnsyncedBodySnapshot) {
        match (self, before) {
            (Self::Mob(b), UnsyncedBodySnapshot::Mob { ai_cooldown }) => {
                b.ai_cooldown = ai_cooldown;
            }
            (Self::Dragon(b), UnsyncedBodySnapshot::Dragon { ai_cooldown }) => {
                b.ai_cooldown = ai_cooldown;
            }
            (Self::Item(b), UnsyncedBodySnapshot::Item { pickup_delay }) => {
                b.pickup_delay = pickup_delay;
            }
            (
                Self::Display(b),
                UnsyncedBodySnapshot::Display {
                    interpolation_ticks,
                },
            ) => {
                b.interpolation_ticks = interpolation_ticks;
            }
            (Self::Cloud(b), UnsyncedBodySnapshot::Cloud { wait_time }) => {
                b.wait_time = wait_time;
            }
            _ => {}
        }
    }
}

/// Level-bound player synced body cell owned by `EntityStore` for `ServerOccupant::Player`.
#[derive(Debug)]
pub struct PlayerSyncedBody {
    base: SyncedBase,
    cold: ColdBase,
    synced: PlayerSyncedSlots,
    position: Vec3,
    yaw: f32,
    pitch: f32,
    portal_cooldown: i32,
}

impl Default for PlayerSyncedBody {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerSyncedBody {
    pub fn new() -> Self {
        Self::with_cold(ColdBase::new())
    }

    pub fn with_health(health: f32) -> Self {
        Self::with_health_and_cold(health, ColdBase::new())
    }

    /// Constructs an unpublished player body holding an initial cold state before store admission.
    pub fn with_cold(cold: ColdBase) -> Self {
        Self {
            base: SyncedBase::default(),
            cold,
            synced: default_player_synced_slots(),
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            portal_cooldown: 0,
        }
    }

    /// Constructs an unpublished player body with initial health and cold state before store admission.
    pub fn with_health_and_cold(health: f32, cold: ColdBase) -> Self {
        let mut body = Self::with_cold(cold);
        body.synced.living.data_health_id = health;
        body
    }

    pub fn with_pose(mut self, position: Vec3, yaw: f32, pitch: f32) -> Self {
        self.position = position;
        self.yaw = yaw;
        self.pitch = pitch;
        self
    }

    pub fn synced_base(&self) -> &SyncedBase {
        &self.base
    }

    pub fn cold(&self) -> &ColdBase {
        &self.cold
    }

    pub fn synced_slots(&self) -> &PlayerSyncedSlots {
        &self.synced
    }

    pub fn health(&self) -> f32 {
        self.synced.living.data_health_id
    }

    pub fn score(&self) -> i32 {
        self.synced.player.data_score_id
    }

    pub fn is_dead_or_dying(&self) -> bool {
        self.synced.living.data_health_id <= 0.0
    }

    pub const fn position(&self) -> Vec3 {
        self.position
    }

    pub const fn yaw(&self) -> f32 {
        self.yaw
    }

    pub const fn pitch(&self) -> f32 {
        self.pitch
    }

    pub const fn portal_cooldown(&self) -> i32 {
        self.portal_cooldown
    }

    fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_player_plain(&self.synced, index)
    }

    fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_player_plain(&mut self.synced, index, value)
    }

    fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        player_particles(&self.synced, index)
    }

    fn unsynced_snapshot(&self) -> UnsyncedPlayerSnapshot {
        UnsyncedPlayerSnapshot {
            position: self.position,
            yaw: self.yaw,
            pitch: self.pitch,
            portal_cooldown: self.portal_cooldown,
        }
    }

    fn restore_unsynced_snapshot(&mut self, before: UnsyncedPlayerSnapshot) {
        self.position = before.position;
        self.yaw = before.yaw;
        self.pitch = before.pitch;
        self.portal_cooldown = before.portal_cooldown;
    }

    fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        player_particles_mut(&mut self.synced, index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Notice<O: Occupant> {
    Joined {
        at: O,
        id: EntityId,
        kind: EntityTypeKey,
    },
    Left {
        at: O,
        id: EntityId,
        reason: RemovalReason,
    },
    Moved {
        at: O,
        from: Vec3,
        to: Vec3,
        section_changed: bool,
    },
    Rode {
        rider: O,
        vehicle: Option<O>,
    },
    Ticking {
        at: O,
        active: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Notices<O: Occupant> {
    staged: Vec<Notice<O>>,
    released: Vec<Notice<O>>,
}

impl<O: Occupant> Default for Notices<O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: Occupant> Notices<O> {
    pub const fn new() -> Self {
        Self {
            staged: Vec::new(),
            released: Vec::new(),
        }
    }

    #[inline]
    pub fn mark(&self) -> usize {
        self.staged.len()
    }

    pub fn push_staged(&mut self, notice: Notice<O>) {
        self.staged.push(notice);
    }

    pub fn push_released(&mut self, notice: Notice<O>) {
        self.released.push(notice);
    }

    pub fn abort_to(&mut self, mark: usize) {
        self.staged.truncate(mark);
    }

    pub fn release_at_root_commit(&mut self) {
        self.released.append(&mut self.staged);
    }

    #[inline]
    pub fn staged(&self) -> &[Notice<O>] {
        &self.staged
    }

    #[inline]
    pub fn released(&self) -> &[Notice<O>] {
        &self.released
    }

    pub fn drain_released(&mut self) -> std::vec::Drain<'_, Notice<O>> {
        self.released.drain(..)
    }

    fn take_staged_from(&mut self, mark: usize) -> Vec<Notice<O>> {
        self.staged.split_off(mark)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CompactionReport {
    pub base_slots: usize,
    pub runtime_slots: usize,
    pub cold_slots: usize,
    pub bounds_slots: usize,
    pub body_slots: usize,
    pub section_tombstones: usize,
    pub tick_entries: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemovedEntity {
    pub key: EntityKey,
    pub id: EntityId,
    pub kind: EntityTypeKey,
    pub reason: RemovalReason,
    pub seat: Option<SectionSeat>,
    pub tick: Option<u32>,
}

/// Why player-body admission or retirement was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerBodyError {
    AlreadyRegistered(PlayerBody),
    NotRegistered(PlayerBody),
}

impl fmt::Display for PlayerBodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRegistered(body) => write!(f, "player body {body:?} already registered"),
            Self::NotRegistered(body) => write!(f, "player body {body:?} is not registered"),
        }
    }
}

impl std::error::Error for PlayerBodyError {}

#[derive(Clone, Debug)]
struct PendingRemoval {
    key: EntityKey,
    directory: Option<DirectoryRow>,
    part_ids: Vec<EntityId>,
}

const NOT_DENSE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SparseState {
    Vacant,
    Occupied(u32),
    PendingFree,
}

#[derive(Clone, Copy, Debug)]
struct SparseSlot {
    r#gen: u32,
    state: SparseState,
}

#[derive(Clone, Debug)]
struct SplitColumn<T> {
    sparse: Vec<SparseSlot>,
    values: Vec<T>,
    dense_keys: Vec<EntityKey>,
    free_list: Vec<u32>,
    pending_free: Vec<u32>,
    len: usize,
}

impl<T> SplitColumn<T> {
    const fn new() -> Self {
        Self {
            sparse: Vec::new(),
            values: Vec::new(),
            dense_keys: Vec::new(),
            free_list: Vec::new(),
            pending_free: Vec::new(),
            len: 0,
        }
    }

    #[inline]
    const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn alloc(&mut self, value: T) -> EntityKey {
        let dense_idx = u32::try_from(self.values.len()).expect("SplitColumn dense index overflow");
        if let Some(slot_idx) = self.free_list.pop() {
            let slot = &mut self.sparse[slot_idx as usize];
            debug_assert_eq!(slot.state, SparseState::Vacant);
            let key = EntityKey::from_parts(slot_idx, slot.r#gen);
            slot.state = SparseState::Occupied(dense_idx);
            self.values.push(value);
            self.dense_keys.push(key);
            self.len += 1;
            return key;
        }
        let slot_idx = u32::try_from(self.sparse.len()).expect("SplitColumn slot index overflow");
        let r#gen = 1;
        let key = EntityKey::from_parts(slot_idx, r#gen);
        self.sparse.push(SparseSlot {
            r#gen,
            state: SparseState::Occupied(dense_idx),
        });
        self.values.push(value);
        self.dense_keys.push(key);
        self.len += 1;
        key
    }

    #[inline]
    fn dense_index(&self, key: EntityKey) -> Option<usize> {
        let slot = self.sparse.get(key.slot() as usize)?;
        if slot.r#gen != key.r#gen() {
            return None;
        }
        match slot.state {
            SparseState::Occupied(dense_idx) => Some(dense_idx as usize),
            SparseState::Vacant | SparseState::PendingFree => None,
        }
    }

    #[inline]
    fn get(&self, key: EntityKey) -> Option<&T> {
        let dense_idx = self.dense_index(key)?;
        self.values.get(dense_idx)
    }

    #[inline]
    fn get_mut(&mut self, key: EntityKey) -> Option<&mut T> {
        let dense_idx = self.dense_index(key)?;
        self.values.get_mut(dense_idx)
    }

    fn split_around_mut(&mut self, key: EntityKey) -> Option<(&mut T, SplitColumnView<'_, T>)> {
        let active_dense = self.dense_index(key)?;
        let (before, rest) = self.values.split_at_mut(active_dense);
        let (active, after) = rest.split_first_mut()?;
        Some((
            active,
            SplitColumnView {
                sparse: &self.sparse,
                dense_keys: &self.dense_keys,
                before,
                after,
                active_dense,
            },
        ))
    }

    fn remove(&mut self, key: EntityKey, barrier: &StoreBarrier) -> Option<T> {
        let idx = key.slot() as usize;
        let slot = self.sparse.get(idx)?;
        if slot.r#gen != key.r#gen() {
            return None;
        }
        let SparseState::Occupied(dense_idx) = slot.state else {
            return None;
        };
        let pos = dense_idx as usize;
        let removed = self.values.swap_remove(pos);
        self.dense_keys.swap_remove(pos);
        if pos < self.dense_keys.len() {
            let moved_key = self.dense_keys[pos];
            self.sparse[moved_key.slot() as usize].state = SparseState::Occupied(dense_idx);
        }
        let can_compact = barrier.can_compact();
        let slot = &mut self.sparse[idx];
        slot.state = if can_compact {
            SparseState::Vacant
        } else {
            SparseState::PendingFree
        };
        self.len -= 1;
        if can_compact {
            if let Some(next_gen) = slot.r#gen.checked_add(1) {
                slot.r#gen = next_gen;
                self.free_list.push(key.slot());
            }
        } else {
            self.pending_free.push(key.slot());
        }
        Some(removed)
    }

    #[inline]
    fn needs_compact(&self) -> bool {
        !self.pending_free.is_empty()
    }

    fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        let mut reclaimed = 0;
        for slot_idx in self.pending_free.drain(..) {
            let slot = &mut self.sparse[slot_idx as usize];
            if slot.state == SparseState::PendingFree {
                slot.state = SparseState::Vacant;
                if let Some(next_gen) = slot.r#gen.checked_add(1) {
                    slot.r#gen = next_gen;
                    self.free_list.push(slot_idx);
                }
                reclaimed += 1;
            }
        }
        Ok(reclaimed)
    }

    fn iter(&self) -> impl ExactSizeIterator<Item = (EntityKey, &T)> {
        self.dense_keys.iter().copied().zip(self.values.iter())
    }
}

struct SplitColumnView<'a, T> {
    sparse: &'a [SparseSlot],
    dense_keys: &'a [EntityKey],
    before: &'a [T],
    after: &'a [T],
    active_dense: usize,
}

impl<'a, T> SplitColumnView<'a, T> {
    #[inline]
    fn get(&self, key: EntityKey) -> Option<&'a T> {
        let slot = self.sparse.get(key.slot() as usize)?;
        if slot.r#gen != key.r#gen() {
            return None;
        }
        let SparseState::Occupied(dense_idx) = slot.state else {
            return None;
        };
        let pos = dense_idx as usize;
        match pos.cmp(&self.active_dense) {
            Ordering::Less => self.before.get(pos),
            Ordering::Equal => None,
            Ordering::Greater => self.after.get(pos - self.active_dense - 1),
        }
    }
}

#[derive(Clone, Debug)]
struct SplitSlotColumn<T> {
    sparse_dense: Vec<u32>,
    sparse_gen: Vec<u32>,
    values: Vec<T>,
    dense_keys: Vec<EntityKey>,
}

impl<T> SplitSlotColumn<T> {
    const fn new() -> Self {
        Self {
            sparse_dense: Vec::new(),
            sparse_gen: Vec::new(),
            values: Vec::new(),
            dense_keys: Vec::new(),
        }
    }

    #[inline]
    fn dense_index(&self, key: EntityKey) -> Option<usize> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let &dense = self.sparse_dense.get(idx)?;
        (dense != NOT_DENSE).then_some(dense as usize)
    }

    fn insert(&mut self, key: EntityKey, value: T) -> Option<T> {
        let idx = key.slot() as usize;
        if idx >= self.sparse_dense.len() {
            self.sparse_dense.resize(idx + 1, NOT_DENSE);
            self.sparse_gen.resize(idx + 1, 0);
        }
        let existing_dense = self.sparse_dense[idx];
        if existing_dense != NOT_DENSE {
            let pos = existing_dense as usize;
            let prev_same_gen = self.sparse_gen[idx] == key.r#gen();
            self.sparse_gen[idx] = key.r#gen();
            self.dense_keys[pos] = key;
            let prev = std::mem::replace(&mut self.values[pos], value);
            if prev_same_gen { Some(prev) } else { None }
        } else {
            let dense_idx =
                u32::try_from(self.values.len()).expect("SplitSlotColumn dense index overflow");
            self.sparse_dense[idx] = dense_idx;
            self.sparse_gen[idx] = key.r#gen();
            self.values.push(value);
            self.dense_keys.push(key);
            None
        }
    }

    #[inline]
    fn get(&self, key: EntityKey) -> Option<&T> {
        let pos = self.dense_index(key)?;
        self.values.get(pos)
    }

    #[inline]
    fn get_mut(&mut self, key: EntityKey) -> Option<&mut T> {
        let pos = self.dense_index(key)?;
        self.values.get_mut(pos)
    }

    fn get_pair_mut(&mut self, a: EntityKey, b: EntityKey) -> Option<(&mut T, &mut T)> {
        if a.slot() == b.slot() {
            return None;
        }
        let da = self.dense_index(a)?;
        let db = self.dense_index(b)?;
        match da.cmp(&db) {
            Ordering::Less => {
                let (left, right) = self.values.split_at_mut(db);
                Some((&mut left[da], &mut right[0]))
            }
            Ordering::Greater => {
                let (left, right) = self.values.split_at_mut(da);
                Some((&mut right[0], &mut left[db]))
            }
            Ordering::Equal => None,
        }
    }

    fn split_around_mut(&mut self, key: EntityKey) -> Option<(&mut T, SplitSlotView<'_, T>)> {
        let active_dense = self.dense_index(key)?;
        let (before, rest) = self.values.split_at_mut(active_dense);
        let (active, after) = rest.split_first_mut()?;
        Some((
            active,
            SplitSlotView {
                sparse_dense: &self.sparse_dense,
                sparse_gen: &self.sparse_gen,
                before,
                after,
                active_dense,
            },
        ))
    }

    fn remove(&mut self, key: EntityKey) -> Option<T> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let dense = *self.sparse_dense.get(idx)?;
        if dense == NOT_DENSE {
            return None;
        }
        let pos = dense as usize;
        let removed = self.values.swap_remove(pos);
        self.dense_keys.swap_remove(pos);
        if pos < self.dense_keys.len() {
            let moved_key = self.dense_keys[pos];
            self.sparse_dense[moved_key.slot() as usize] = dense;
        }
        self.sparse_dense[idx] = NOT_DENSE;
        Some(removed)
    }

    #[inline]
    fn needs_compact(&self) -> bool {
        self.sparse_dense.last() == Some(&NOT_DENSE)
    }

    fn compact(&mut self, barrier: &StoreBarrier) -> Result<usize, BarrierActive> {
        barrier.check_compact()?;
        let before = self.sparse_dense.len();
        while self.sparse_dense.last() == Some(&NOT_DENSE) {
            self.sparse_dense.pop();
            self.sparse_gen.pop();
        }
        Ok(before - self.sparse_dense.len())
    }
}

struct SplitSlotView<'a, T> {
    sparse_dense: &'a [u32],
    sparse_gen: &'a [u32],
    before: &'a [T],
    after: &'a [T],
    active_dense: usize,
}

impl<'a, T> SplitSlotView<'a, T> {
    #[inline]
    fn get(&self, key: EntityKey) -> Option<&'a T> {
        let idx = key.slot() as usize;
        if self.sparse_gen.get(idx) != Some(&key.r#gen()) {
            return None;
        }
        let &dense = self.sparse_dense.get(idx)?;
        if dense == NOT_DENSE {
            return None;
        }
        let pos = dense as usize;
        match pos.cmp(&self.active_dense) {
            Ordering::Less => self.before.get(pos),
            Ordering::Equal => None,
            Ordering::Greater => self.after.get(pos - self.active_dense - 1),
        }
    }
}

#[derive(Debug, Default)]
struct PlayerTable {
    dense: Vec<(PlayerBody, PlayerSyncedBody)>,
    // LOOKUP
    index: FxHashMap<PlayerBody, usize>,
}

impl PlayerTable {
    #[inline]
    fn contains(&self, body: PlayerBody) -> bool {
        self.index.contains_key(&body)
    }

    #[inline]
    fn get(&self, body: PlayerBody) -> Option<&PlayerSyncedBody> {
        let &idx = self.index.get(&body)?;
        self.dense.get(idx).map(|(_, state)| state)
    }

    #[inline]
    fn get_mut(&mut self, body: PlayerBody) -> Option<&mut PlayerSyncedBody> {
        let &idx = self.index.get(&body)?;
        self.dense.get_mut(idx).map(|(_, state)| state)
    }

    fn insert_new(
        &mut self,
        body: PlayerBody,
        state: PlayerSyncedBody,
    ) -> Result<(), PlayerBodyError> {
        if self.index.contains_key(&body) {
            return Err(PlayerBodyError::AlreadyRegistered(body));
        }
        let idx = self.dense.len();
        self.dense.push((body, state));
        self.index.insert(body, idx);
        Ok(())
    }

    fn remove(&mut self, body: PlayerBody) -> Option<PlayerSyncedBody> {
        let idx = self.index.remove(&body)?;
        let (_, removed) = self.dense.swap_remove(idx);
        if let Some((moved_body, _)) = self.dense.get(idx) {
            self.index.insert(*moved_body, idx);
        }
        Some(removed)
    }

    fn split_around_mut(
        &mut self,
        body: PlayerBody,
    ) -> Option<(&mut PlayerSyncedBody, SplitPlayerView<'_>)> {
        let &active_dense = self.index.get(&body)?;
        let (before, rest) = self.dense.split_at_mut(active_dense);
        let ((_, active), after) = rest.split_first_mut()?;
        Some((
            active,
            SplitPlayerView {
                index: &self.index,
                before,
                after,
                active_dense,
            },
        ))
    }
}

struct SplitPlayerView<'a> {
    // LOOKUP
    index: &'a FxHashMap<PlayerBody, usize>,
    before: &'a [(PlayerBody, PlayerSyncedBody)],
    after: &'a [(PlayerBody, PlayerSyncedBody)],
    active_dense: usize,
}

impl<'a> SplitPlayerView<'a> {
    #[inline]
    fn get(&self, body: PlayerBody) -> Option<&'a PlayerSyncedBody> {
        let &pos = self.index.get(&body)?;
        match pos.cmp(&self.active_dense) {
            Ordering::Less => self.before.get(pos).map(|(_, state)| state),
            Ordering::Equal => None,
            Ordering::Greater => self
                .after
                .get(pos - self.active_dense - 1)
                .map(|(_, state)| state),
        }
    }
}

enum BaseQueryRef<'a> {
    Whole(&'a SplitColumn<EntityBase>),
    Split(SplitColumnView<'a, EntityBase>),
}

impl<'a> BaseQueryRef<'a> {
    #[inline]
    fn get(&self, key: EntityKey) -> Option<&'a EntityBase> {
        let base = match self {
            Self::Whole(col) => col.get(key)?,
            Self::Split(view) => view.get(key)?,
        };
        (!base.is_removed()).then_some(base)
    }

    #[inline]
    fn slices(
        &self,
    ) -> (
        &'a [EntityKey],
        &'a [EntityBase],
        &'a [EntityKey],
        &'a [EntityBase],
    ) {
        match self {
            Self::Whole(col) => (&col.dense_keys, &col.values, &[], &[]),
            Self::Split(view) => (
                &view.dense_keys[..view.active_dense],
                view.before,
                &view.dense_keys[view.active_dense + 1..],
                view.after,
            ),
        }
    }
}

enum BodyQueryRef<'a> {
    Whole(&'a SplitSlotColumn<FamilyBody>),
    Split(SplitSlotView<'a, FamilyBody>),
}

impl<'a> BodyQueryRef<'a> {
    #[inline]
    fn get(&self, key: EntityKey) -> Option<&'a FamilyBody> {
        match self {
            Self::Whole(col) => col.get(key),
            Self::Split(view) => view.get(key),
        }
    }
}

enum PlayerQueryRef<'a> {
    Whole(&'a PlayerTable),
    Split(SplitPlayerView<'a>),
}

impl<'a> PlayerQueryRef<'a> {
    #[inline]
    fn get(&self, body: PlayerBody) -> Option<&'a PlayerSyncedBody> {
        match self {
            Self::Whole(table) => table.get(body),
            Self::Split(view) => view.get(body),
        }
    }
}

#[inline]
fn unsynced_base_snapshot(base: &EntityBase) -> UnsyncedBaseSnapshot {
    UnsyncedBaseSnapshot {
        velocity: base.velocity,
        yaw: base.yaw,
        pitch: base.pitch,
        fall_distance: base.fall_distance,
        fire_ticks: base.fire_ticks,
        portal_cooldown: base.portal_cooldown,
        tick_count: base.tick_count,
        flags: base.flags,
    }
}

#[inline]
fn restore_unsynced_base(base: &mut EntityBase, before: UnsyncedBaseSnapshot) {
    base.velocity = before.velocity;
    base.yaw = before.yaw;
    base.pitch = before.pitch;
    base.fall_distance = before.fall_distance;
    base.fire_ticks = before.fire_ticks;
    base.portal_cooldown = before.portal_cooldown;
    base.tick_count = before.tick_count;
    base.flags = before.flags;
}

/// Restricted live entity body borrow: hides all synced slots behind `synced` and journals first writes.
pub struct LiveBodyMut<'a, O: Occupant> {
    key: EntityKey,
    body: &'a mut FamilyBody,
    journal: Option<&'a mut LevelJournal<O>>,
}

impl<O: Occupant> LiveBodyMut<'_, O> {
    fn capture(&mut self) {
        if let Some(journal) = self.journal.as_deref_mut() {
            journal.record_body_snapshot(self.key, self.body.unsynced_snapshot());
        }
    }

    pub fn body(&self) -> &FamilyBody {
        self.body
    }

    pub fn health(&self) -> Option<f32> {
        self.body.health()
    }

    pub fn is_dead_or_dying(&self) -> bool {
        self.body.is_dead_or_dying()
    }

    pub fn no_ai(&self) -> bool {
        self.body.no_ai()
    }

    pub fn ai_cooldown(&self) -> Option<u32> {
        match &*self.body {
            FamilyBody::Mob(b) => Some(b.ai_cooldown),
            FamilyBody::Dragon(b) => Some(b.ai_cooldown),
            _ => None,
        }
    }

    pub fn set_ai_cooldown(&mut self, ticks: u32) -> bool {
        if !matches!(self.body, FamilyBody::Mob(_) | FamilyBody::Dragon(_)) {
            return false;
        }
        self.capture();
        match self.body {
            FamilyBody::Mob(b) => b.ai_cooldown = ticks,
            FamilyBody::Dragon(b) => b.ai_cooldown = ticks,
            _ => unreachable!(),
        }
        true
    }

    pub fn pickup_delay(&self) -> Option<i16> {
        match &*self.body {
            FamilyBody::Item(b) => Some(b.pickup_delay),
            _ => None,
        }
    }

    pub fn set_pickup_delay(&mut self, ticks: i16) -> bool {
        if !matches!(self.body, FamilyBody::Item(_)) {
            return false;
        }
        self.capture();
        if let FamilyBody::Item(b) = self.body {
            b.pickup_delay = ticks;
        }
        true
    }

    pub fn display_latch_flags(&self) -> Option<u32> {
        match &*self.body {
            FamilyBody::Display(b) => Some(b.latch_flags),
            _ => None,
        }
    }

    /// Replaces an `ItemDisplay`'s server-side stack; false when this body is not an item display.
    pub fn set_display_item_stack(&mut self, stack: Option<ItemStack>) -> bool {
        if !matches!(&*self.body, FamilyBody::Display(b) if b.item().is_some()) {
            return false;
        }
        self.capture();
        match self.body {
            FamilyBody::Display(b) => b.set_item_stack(stack),
            _ => false,
        }
    }

    pub fn interpolation_ticks(&self) -> Option<i32> {
        match &*self.body {
            FamilyBody::Display(b) => Some(b.interpolation_ticks),
            _ => None,
        }
    }

    pub fn set_interpolation_ticks(&mut self, ticks: i32) -> bool {
        if !matches!(self.body, FamilyBody::Display(_)) {
            return false;
        }
        self.capture();
        if let FamilyBody::Display(b) = self.body {
            b.interpolation_ticks = ticks;
        }
        true
    }

    pub fn cloud_wait_time(&self) -> Option<i32> {
        match &*self.body {
            FamilyBody::Cloud(b) => Some(b.wait_time),
            _ => None,
        }
    }

    pub fn set_cloud_wait_time(&mut self, ticks: i32) -> bool {
        if !matches!(self.body, FamilyBody::Cloud(_)) {
            return false;
        }
        self.capture();
        if let FamilyBody::Cloud(b) = self.body {
            b.wait_time = ticks;
        }
        true
    }
}

/// Restricted live player borrow: hides tags and synced slots behind `tags`/`synced` and journals first writes.
pub struct LivePlayerMut<'a, O: Occupant> {
    player: PlayerBody,
    body: &'a mut PlayerSyncedBody,
    journal: &'a mut LevelJournal<O>,
}

impl<O: Occupant> LivePlayerMut<'_, O> {
    fn capture(&mut self) {
        self.journal
            .record_player_base_snapshot(self.player, self.body.unsynced_snapshot());
    }

    pub fn cold(&self) -> &ColdBase {
        self.body.cold()
    }

    pub fn synced_base(&self) -> &SyncedBase {
        self.body.synced_base()
    }

    pub fn synced_slots(&self) -> &PlayerSyncedSlots {
        self.body.synced_slots()
    }

    pub fn health(&self) -> f32 {
        self.body.health()
    }

    pub fn score(&self) -> i32 {
        self.body.score()
    }

    pub fn is_dead_or_dying(&self) -> bool {
        self.body.is_dead_or_dying()
    }

    pub fn position(&self) -> Vec3 {
        self.body.position()
    }

    pub fn yaw(&self) -> f32 {
        self.body.yaw()
    }

    pub fn pitch(&self) -> f32 {
        self.body.pitch()
    }

    pub fn portal_cooldown(&self) -> i32 {
        self.body.portal_cooldown()
    }

    pub fn set_pose(&mut self, position: Vec3, yaw: f32, pitch: f32) {
        self.capture();
        self.body.position = position;
        self.body.yaw = yaw;
        self.body.pitch = pitch;
    }

    pub fn set_pos(&mut self, position: Vec3) {
        self.capture();
        self.body.position = position;
    }

    pub fn set_rotation(&mut self, yaw: f32, pitch: f32) {
        self.capture();
        self.body.yaw = yaw;
        self.body.pitch = pitch;
    }

    pub fn set_portal_cooldown(&mut self, ticks: i32) {
        self.capture();
        self.body.portal_cooldown = ticks;
    }

    pub fn set_unknown_nbt(&mut self, unknown_nbt: Vec<(String, Tag)>) {
        let prev = std::mem::replace(&mut self.body.cold.unknown_nbt, unknown_nbt);
        self.journal.record_player_unknown_nbt(self.player, prev);
    }

    pub fn set_retained(&mut self, retained: Vec<RetainedBranch<EntityId>>) {
        let prev = std::mem::replace(&mut self.body.cold.retained, retained);
        self.journal.record_player_retained(self.player, prev);
    }
}

/// One record's settled body with the exact `(key, guard)` its owner minted it for: one operand, so A's identity never pairs with B's entity.
pub struct BoundPlayerBody<'a> {
    player: PlayerBody,
    entity: &'a mut PlayerEntity,
}

impl<'a> BoundPlayerBody<'a> {
    /// Only the record owner mints this (`PlayerBodies::bind_player_body`), from the body of `player.key`'s own record.
    pub(crate) fn mint(player: PlayerBody, entity: &'a mut PlayerEntity) -> Self {
        Self { player, entity }
    }

    pub const fn player(&self) -> PlayerBody {
        self.player
    }
}

/// The synced host of one bound player: slots live on the record's `PlayerEntity`, mirrored onto the store's table that a store abort restores.
struct BoundPlayerSyncedHost<'s, 'b, 'e> {
    store: &'s mut EntityStore<ServerOccupant>,
    bound: &'b mut BoundPlayerBody<'e>,
}

impl BoundPlayerSyncedHost<'_, '_, '_> {
    fn owns(&self, occupant: ServerOccupant) -> bool {
        occupant == ServerOccupant::Player(self.bound.player)
    }

    fn mirror(&mut self) -> Option<&mut PlayerSyncedBody> {
        self.store.players.get_mut(self.bound.player)
    }

    fn mirror_identified(&mut self, index: u8) {
        let Some(IdentifiedSlotRef::Particles(src)) =
            player_particles(&self.bound.entity.synced, index)
        else {
            return;
        };
        if let Some(player) = self.store.players.get_mut(self.bound.player)
            && let Some(IdentifiedSlotMut::Particles(dst)) =
                player_particles_mut(&mut player.synced, index)
        {
            dst.restore(src.value().clone(), src.identity());
        }
    }
}

impl SyncedHost<ServerOccupant> for BoundPlayerSyncedHost<'_, '_, '_> {
    fn has_class(&self, occupant: ServerOccupant, class: ClassId) -> Option<bool> {
        if !self.owns(occupant) {
            return None;
        }
        Some(kind_spec(vt::PLAYER).is_some_and(|spec| spec.has_class(class)))
    }

    fn read_plain(&self, occupant: ServerOccupant, index: u8) -> Option<SyncedWireValue> {
        if !self.owns(occupant) {
            return None;
        }
        let entity = &*self.bound.entity;
        if index < 8 {
            read_base_slot(entity.base.synced(), Some(entity.cold()), index)
        } else {
            read_player_plain(&entity.synced, index)
        }
    }

    fn write_plain(
        &mut self,
        occupant: ServerOccupant,
        index: u8,
        value: SyncedWireValue,
    ) -> Option<SyncedWireValue> {
        if !self.owns(occupant) {
            return None;
        }
        let entity = &mut *self.bound.entity;
        let prev = if index < 8 {
            let (base, cold) = entity.synced_base_and_cold_mut();
            write_base_slot(base, Some(cold), index, value.clone())
        } else {
            write_player_plain(&mut entity.synced, index, value.clone())
        }?;
        if let Some(player) = self.mirror() {
            if index < 8 {
                write_base_slot(&mut player.base, Some(&mut player.cold), index, value);
            } else {
                write_player_plain(&mut player.synced, index, value);
            }
        }
        Some(prev)
    }

    fn identified_slot(
        &self,
        occupant: ServerOccupant,
        index: u8,
    ) -> Option<IdentifiedSlotRef<'_>> {
        if !self.owns(occupant) {
            return None;
        }
        player_particles(&self.bound.entity.synced, index)
    }

    fn identified_slot_mut(
        &mut self,
        occupant: ServerOccupant,
        index: u8,
    ) -> Option<IdentifiedSlotMut<'_>> {
        if !self.owns(occupant) {
            return None;
        }
        player_particles_mut(&mut self.bound.entity.synced, index)
    }

    fn is_dirty(&self, occupant: ServerOccupant, index: u8) -> bool {
        if !self.owns(occupant) {
            return false;
        }
        let entity = &*self.bound.entity;
        if index < 8 {
            entity.base.synced().is_slot_dirty(index)
        } else {
            entity.synced.header.is_dirty(SyncedHeader::bit_of(index))
        }
    }

    fn set_dirty(&mut self, occupant: ServerOccupant, index: u8, dirty: bool) {
        if !self.owns(occupant) {
            return;
        }
        let entity = &mut *self.bound.entity;
        if index < 8 {
            entity.base.synced_mut().set_slot_dirty(index, dirty);
        } else {
            entity
                .synced
                .header
                .set_dirty_bit(SyncedHeader::bit_of(index), dirty);
        }
        if let Some(player) = self.mirror() {
            if index < 8 {
                player.base.set_slot_dirty(index, dirty);
            } else {
                player
                    .synced
                    .header
                    .set_dirty_bit(SyncedHeader::bit_of(index), dirty);
            }
        }
    }

    fn journal(&mut self) -> Option<&mut dyn SyncedJournalSink<ServerOccupant>> {
        if self.store.players.contains(self.bound.player) {
            Some(&mut self.store.journal)
        } else {
            None
        }
    }

    fn observe_write(&mut self, occupant: ServerOccupant, index: u8, bypass: bool) {
        if self.owns(occupant) && self.store.players.contains(self.bound.player) {
            SyncedHost::observe_write(&mut *self.store, occupant, index, bypass);
        }
    }

    fn run_on_set(&mut self, occupant: ServerOccupant, index: u8) {
        self.mirror_identified(index);
        if let Some(slot) = self.store.slot_spec(occupant, index) {
            effects_server::run_on_set(&mut StoreEffects(&mut *self.store), occupant, slot);
        }
    }
}

/// A registered player body resolved onto its record's inline K4 state: reads, and the tag write with the once-per-frame snapshot the record's frame applies on abort.
pub struct RecordPlayerMut<'a> {
    player: PlayerBody,
    entity: &'a mut PlayerEntity,
    tag_snapshot: Option<BodyUndoTags>,
}

impl RecordPlayerMut<'_> {
    pub const fn player(&self) -> PlayerBody {
        self.player
    }

    pub fn entity(&self) -> &PlayerEntity {
        self.entity
    }

    pub fn cold(&self) -> &ColdBase {
        self.entity.cold()
    }

    pub fn synced_base(&self) -> &SyncedBase {
        self.entity.synced_base()
    }

    pub fn synced_slots(&self) -> &PlayerSyncedSlots {
        self.entity.synced_slots()
    }

    /// Runs `f` on the record's tag set; the first write in this handle's frame keeps the exact pre-frame set.
    pub fn with_tags<R>(&mut self, f: impl FnOnce(&mut LiveTagsMut<'_>) -> R) -> R {
        let mut taken = self.tag_snapshot.is_some();
        let mut saved = None;
        let mut sink = |undo: BodyUndoTags| saved = Some(undo);
        let out = {
            let slot = TagUndoSlot::new(&mut taken, &mut sink);
            let mut live = self.entity.tag_authority_in_frame(slot);
            f(&mut live)
        };
        if let Some(undo) = saved {
            self.tag_snapshot = Some(undo);
        }
        out
    }

    /// The pre-frame tag set the first write kept, for the record's frame to restore on abort.
    pub fn take_tag_snapshot(&mut self) -> Option<BodyUndoTags> {
        self.tag_snapshot.take()
    }

    /// Puts back an exact pre-frame tag set, bucket history included.
    pub fn restore_tags(&mut self, undo: BodyUndoTags) {
        self.entity.restore_tags(undo);
    }
}

/// Restricted mutable turn borrow of the active actor's unsynced base and body state with first-write capture.
pub struct LiveActorMut<'a, O: Occupant> {
    key: EntityKey,
    base: &'a mut EntityBase,
    body: &'a mut FamilyBody,
    journal: &'a mut LevelJournal<O>,
}

impl<O: Occupant> LiveActorMut<'_, O> {
    fn capture_base(&mut self) {
        self.journal
            .record_base_snapshot(self.key, unsynced_base_snapshot(self.base));
    }

    pub const fn key(&self) -> EntityKey {
        self.key
    }

    pub fn base(&self) -> &EntityBase {
        self.base
    }

    pub fn body(&self) -> &FamilyBody {
        self.body
    }

    pub fn body_mut(&mut self) -> LiveBodyMut<'_, O> {
        LiveBodyMut {
            key: self.key,
            body: self.body,
            journal: Some(&mut *self.journal),
        }
    }

    pub fn set_pickup_delay(&mut self, ticks: i16) -> bool {
        self.body_mut().set_pickup_delay(ticks)
    }

    pub fn set_ai_cooldown(&mut self, ticks: u32) -> bool {
        self.body_mut().set_ai_cooldown(ticks)
    }

    pub fn set_velocity(&mut self, velocity: Vec3) {
        self.capture_base();
        self.base.velocity = velocity;
    }

    pub fn velocity_mut(&mut self) -> &mut Vec3 {
        self.capture_base();
        &mut self.base.velocity
    }

    pub fn set_rotation(&mut self, yaw: f32, pitch: f32) {
        self.capture_base();
        self.base.yaw = yaw;
        self.base.pitch = pitch;
    }

    pub fn set_fall_distance(&mut self, fall_distance: f64) {
        self.capture_base();
        self.base.fall_distance = fall_distance;
    }

    pub fn set_on_ground(&mut self, on_ground: bool) {
        self.capture_base();
        self.base.flags.set(BaseFlags::ON_GROUND, on_ground);
    }

    pub fn set_in_water(&mut self, value: bool) {
        self.capture_base();
        self.base.flags.set(BaseFlags::IN_WATER, value);
    }

    pub fn set_in_lava(&mut self, value: bool) {
        self.capture_base();
        self.base.flags.set(BaseFlags::IN_LAVA, value);
    }

    pub fn set_no_physics(&mut self, value: bool) {
        self.capture_base();
        self.base.flags.set(BaseFlags::NO_PHYSICS, value);
    }

    pub fn set_fire_ticks(&mut self, fire_ticks: i32) {
        self.capture_base();
        self.base.fire_ticks = fire_ticks;
    }

    pub fn set_portal_cooldown(&mut self, portal_cooldown: i32) {
        self.capture_base();
        self.base.portal_cooldown = portal_cooldown;
    }

    pub fn tick_count_mut(&mut self) -> &mut u32 {
        self.capture_base();
        &mut self.base.tick_count
    }

    pub fn flags_mut(&mut self) -> &mut BaseFlags {
        self.capture_base();
        &mut self.base.flags
    }
}

/// Zero-allocation O(1) neighbour-query view split disjointly from the active turn borrow.
pub struct StoreQueryView<'a, O: OccupantKey> {
    lifetime: LevelLifetime,
    actor: O,
    bases: BaseQueryRef<'a>,
    runtime: &'a SlotColumn<RuntimeBits>,
    bodies: BodyQueryRef<'a>,
    cold: &'a SlotColumn<ColdBase>,
    bounds: &'a SlotColumn<Aabb>,
    players: PlayerQueryRef<'a>,
    riding: &'a RidingGraph<O>,
    sections: &'a SectionIndex<O>,
    tick_list: &'a TickList<O>,
    directory: &'a EntityDirectory,
}

impl<'a, O: OccupantKey> StoreQueryView<'a, O> {
    pub const fn lifetime(&self) -> LevelLifetime {
        self.lifetime
    }

    pub const fn actor(&self) -> O {
        self.actor
    }

    pub fn base(&self, key: EntityKey) -> Option<&'a EntityBase> {
        self.bases.get(key)
    }

    pub fn cold(&self, key: EntityKey) -> Option<&'a ColdBase> {
        if self.actor.entity_key() != Some(key) && self.base(key).is_none() {
            return None;
        }
        self.cold.get(key)
    }

    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        if self.actor.entity_key() != Some(key) && self.base(key).is_none() {
            return None;
        }
        self.runtime.get(key).copied()
    }

    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.runtime(key).map(|bits| bits.sync)
    }

    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.runtime(key).map(|bits| bits.life)
    }

    pub fn raw(&self, key: EntityKey) -> Option<&'a Tag> {
        if !self
            .runtime(key)
            .is_some_and(|bits| bits.has_life(RuntimeBits::RAW_PRESENT))
        {
            return None;
        }
        self.cold
            .get(key)
            .and_then(|cold| cold.unknown_nbt.first().map(|(_, tag)| tag))
    }

    pub fn bounds(&self, key: EntityKey) -> Option<Aabb> {
        if self.actor.entity_key() != Some(key) && self.base(key).is_none() {
            return None;
        }
        self.bounds.get(key).copied()
    }

    pub fn body(&self, key: EntityKey) -> Option<&'a FamilyBody> {
        self.base(key)?;
        self.bodies.get(key)
    }

    pub fn player_body(&self, body: PlayerBody) -> Option<&'a PlayerSyncedBody> {
        self.players.get(body)
    }

    pub fn section_of(&self, o: O) -> Option<SectionSeat> {
        self.sections.section_of(o)
    }

    pub fn riding(&self) -> &'a RidingGraph<O> {
        self.riding
    }

    pub fn sections(&self) -> &'a SectionIndex<O> {
        self.sections
    }

    pub fn iter_section(&self, section: u64) -> impl Iterator<Item = O> + '_ {
        self.sections.iter_section(section)
    }

    pub fn iter_bases(&self) -> impl Iterator<Item = (EntityKey, &'a EntityBase)> + '_ {
        let (ka, va, kb, vb) = self.bases.slices();
        ka.iter()
            .copied()
            .zip(va.iter())
            .chain(kb.iter().copied().zip(vb.iter()))
            .filter(|(_, base)| !base.is_removed())
    }

    pub fn is_ticking(&self, o: O) -> bool {
        self.tick_list.contains(o)
    }

    pub fn directory(&self) -> &'a EntityDirectory {
        self.directory
    }
}

/// At-rest I/O split from `EntityStore`'s tracker for one K9 pass: short reborrows only, never held across a drain.
pub struct StoreTrackIo<'a> {
    bases: &'a mut SplitColumn<EntityBase>,
    runtime: &'a mut SlotColumn<RuntimeBits>,
    cold: &'a mut SlotColumn<ColdBase>,
    bodies: &'a mut SplitSlotColumn<FamilyBody>,
    players: &'a mut PlayerTable,
    directory: &'a EntityDirectory,
    riding: &'a RidingGraph<ServerOccupant>,
    changes: &'a mut StoreChangeLog,
}

impl<'a> StoreTrackIo<'a> {
    pub fn riding(&self) -> &'a RidingGraph<ServerOccupant> {
        self.riding
    }

    pub fn directory(&self) -> &'a EntityDirectory {
        self.directory
    }

    pub fn by_id(&self, id: EntityId) -> Option<ServerOccupant> {
        self.directory.by_id(id)
    }

    pub fn base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.bases.get(key)
    }

    pub fn cold(&self, key: EntityKey) -> Option<&ColdBase> {
        self.cold.get(key)
    }

    pub fn body(&self, key: EntityKey) -> Option<&FamilyBody> {
        self.bases.get(key)?;
        self.bodies.get(key)
    }

    pub fn player_body(&self, body: PlayerBody) -> Option<&PlayerSyncedBody> {
        self.players.get(body)
    }

    #[inline]
    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.runtime.get(key).copied()
    }

    #[inline]
    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.runtime.get(key).map(|bits| bits.sync)
    }

    #[inline]
    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.runtime.get(key).map(|bits| bits.life)
    }

    /// Clears only `consumed` sync request bits at rest; returns false when `key` is absent.
    pub fn ack_sync(&mut self, key: EntityKey, consumed: SyncBits) -> bool {
        let Some(slot) = self.runtime.get_mut(key) else {
            return false;
        };
        slot.sync.remove(consumed);
        true
    }

    /// `SynchedEntityData.isDirty` of `occupant`'s synched slots.
    pub fn has_dirty_data(&self, occupant: ServerOccupant) -> bool {
        match occupant {
            ServerOccupant::Entity(key) => {
                self.bases
                    .get(key)
                    .is_some_and(|base| base.synced().dirty != 0)
                    || self.body(key).is_some_and(|body| body.header().any_dirty())
            }
            ServerOccupant::Player(body) => self.players.get(body).is_some_and(|player| {
                player.synced_base().dirty != 0 || player.synced_slots().header.any_dirty()
            }),
        }
    }

    /// `packDirty` (see `lan/track/pack.rs`): appends `occupant`'s dirty slots in slot order and clears the latches it packed.
    pub fn drain_dirty_data(&mut self, occupant: ServerOccupant, out: &mut Vec<DataEntry>) {
        match occupant {
            ServerOccupant::Entity(key) => {
                let (Some(base), Some(body)) = (self.bases.get_mut(key), self.bodies.get_mut(key))
                else {
                    return;
                };
                crate::lan::track::pack::pack_entity_dirty_parts(
                    base.kind,
                    base.synced(),
                    self.cold.get(key),
                    body,
                    out,
                );
                base.synced_mut().clear_dirty();
                clear_synced_header(body.header_mut());
            }
            ServerOccupant::Player(body) => {
                let Some(player) = self.players.get_mut(body) else {
                    return;
                };
                crate::lan::track::pack::pack_player_parts_dirty(
                    &player.base,
                    &player.cold,
                    &player.synced,
                    out,
                );
                player.base.clear_dirty();
                clear_synced_header(&mut player.synced.header);
            }
        }
    }

    /// Clears exactly the consumed dirty latches (`base` slot bits, `header` bits) of player `body`'s store copy at rest, leaving newer dirt.
    pub fn clear_player_dirty_slots(&mut self, body: PlayerBody, base: u8, header: u64) {
        if let Some(player) = self.players.get_mut(body) {
            player.base.dirty &= !base;
            player.synced.header.dirty &= !header;
        }
    }

    /// Appends `occupant`'s non-default synched values (`getNonDefaultValues`); false when absent.
    pub fn pack_non_default(&self, occupant: ServerOccupant, out: &mut Vec<DataEntry>) -> bool {
        match occupant {
            ServerOccupant::Entity(key) => {
                let (Some(base), Some(body)) = (self.bases.get(key), self.bodies.get(key)) else {
                    return false;
                };
                crate::lan::track::pack::pack_entity_non_default_parts(
                    base.kind,
                    base.synced(),
                    self.cold.get(key),
                    body,
                    out,
                );
                true
            }
            ServerOccupant::Player(body) => {
                let Some(player) = self.players.get(body) else {
                    return false;
                };
                crate::lan::track::pack::pack_player_parts_non_default(
                    player.synced_base(),
                    player.cold(),
                    player.synced_slots(),
                    out,
                );
                true
            }
        }
    }
}

const NOT_LINKED: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct LookupNode {
    key: EntityKey,
    prev: u32,
    next: u32,
    linked: bool,
}

impl Default for LookupNode {
    fn default() -> Self {
        Self {
            key: EntityKey::from_parts(0, 0),
            prev: NOT_LINKED,
            next: NOT_LINKED,
            linked: false,
        }
    }
}

/// Intrusive doubly-linked list indexed by `EntityKey::slot()` preserving vanilla `EntityLookup` insertion order.
#[derive(Clone, Debug)]
struct LookupOrder {
    nodes: Vec<LookupNode>,
    head: u32,
    tail: u32,
}

impl LookupOrder {
    const fn new() -> Self {
        Self {
            nodes: Vec::new(),
            head: NOT_LINKED,
            tail: NOT_LINKED,
        }
    }

    fn push_back(&mut self, key: EntityKey) {
        let slot = key.slot();
        debug_assert_ne!(slot, NOT_LINKED);
        let idx = slot as usize;
        if idx >= self.nodes.len() {
            self.nodes.resize(idx + 1, LookupNode::default());
        }
        debug_assert!(!self.nodes[idx].linked);
        let prev = self.tail;
        self.nodes[idx] = LookupNode {
            key,
            prev,
            next: NOT_LINKED,
            linked: true,
        };
        if prev != NOT_LINKED {
            self.nodes[prev as usize].next = slot;
        } else {
            self.head = slot;
        }
        self.tail = slot;
    }

    fn remove(&mut self, key: EntityKey) {
        let idx = key.slot() as usize;
        let Some(node) = self.nodes.get(idx).copied() else {
            return;
        };
        if !node.linked || node.key != key {
            return;
        }
        if node.prev != NOT_LINKED {
            self.nodes[node.prev as usize].next = node.next;
        } else {
            self.head = node.next;
        }
        if node.next != NOT_LINKED {
            self.nodes[node.next as usize].prev = node.prev;
        } else {
            self.tail = node.prev;
        }
        self.nodes[idx] = LookupNode::default();
    }

    fn iter(&self) -> LookupOrderIter<'_> {
        LookupOrderIter {
            nodes: &self.nodes,
            next: self.head,
        }
    }
}

struct LookupOrderIter<'a> {
    nodes: &'a [LookupNode],
    next: u32,
}

impl Iterator for LookupOrderIter<'_> {
    type Item = EntityKey;

    #[inline]
    fn next(&mut self) -> Option<EntityKey> {
        if self.next == NOT_LINKED {
            return None;
        }
        let node = self.nodes[self.next as usize];
        self.next = node.next;
        Some(node.key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct StagedChange {
    at: Option<ServerOccupant>,
    domain: ChangeDomain,
    reason: ChangeReason,
}

/// Where a journal frame opened: the staged length and whether the log was already lossy.
#[derive(Clone, Copy, Debug)]
struct FrameMark {
    staged: usize,
    lossy: bool,
}

/// The store's committed change feed, what its open journal frames hold back until the root commits, and their speculative line.
#[derive(Debug)]
struct StoreChangeLog {
    feed: TurnChanges,
    staged: Vec<StagedChange>,
    marks: Vec<FrameMark>,
    lossy: bool,
    speculative: CheckedRevision,
    seen: FxHashSet<StagedChange>, // LOOKUP
}

impl StoreChangeLog {
    const MAX_STAGED: usize = ChangeSet::DEFAULT_MAX_EVENTS;

    fn new(level: LevelInstance) -> Self {
        Self {
            feed: TurnChanges::new(Some(level)),
            staged: Vec::new(),
            marks: Vec::new(),
            lossy: false,
            speculative: CheckedRevision::new(),
            seen: FxHashSet::default(),
        }
    }

    fn in_frame(&self) -> bool {
        !self.marks.is_empty()
    }

    const CONSUMERS: [ConsumerId; ConsumerId::COUNT] = [
        ConsumerId::Seen,
        ConsumerId::Species,
        ConsumerId::CapIndex,
        ConsumerId::PlayerGrid,
        ConsumerId::WorldInputs,
        ConsumerId::IslandPlanner,
    ];

    /// An ack skips every earlier event, so events matter only once some consumer has caught up.
    fn has_reader(&self) -> bool {
        Self::CONSUMERS
            .iter()
            .any(|&consumer| !self.feed.consumer_needs_rebuild(consumer))
    }

    fn publish(&mut self, at: Option<ServerOccupant>, domain: ChangeDomain, reason: ChangeReason) {
        match at {
            Some(at) if self.has_reader() => {
                self.feed.record_occupant(at, domain, domain, reason);
            }
            _ => {
                self.feed.record_domain(domain, reason);
            }
        }
    }

    /// A write or mutable grant: in a frame it advances the speculative line and waits for the root commit, at rest it publishes.
    fn note(&mut self, at: Option<ServerOccupant>, domain: ChangeDomain, reason: ChangeReason) {
        if self.in_frame() {
            self.stage(at, domain, reason);
        } else {
            self.publish(at, domain, reason);
        }
    }

    fn stage(&mut self, at: Option<ServerOccupant>, domain: ChangeDomain, reason: ChangeReason) {
        self.speculative.bump();
        if self.lossy {
            return;
        }
        let change = StagedChange { at, domain, reason };
        if self.staged.last() == Some(&change) {
            return;
        }
        if self.staged.len() >= Self::MAX_STAGED {
            self.lossy = true;
            return;
        }
        self.staged.push(change);
    }

    /// Pairs each membership change of kind `from` in the open frames with a transfer change of kind `reason`.
    fn tag_transfer(&mut self, from: ChangeReason, reason: ChangeReason) {
        let Some(start) = self.marks.first().map(|mark| mark.staged) else {
            return;
        };
        for index in start..self.staged.len() {
            let change = self.staged[index];
            if change.domain == ChangeDomain::StoreMembership && change.reason == from {
                self.stage(change.at, ChangeDomain::StoreTransfer, reason);
            }
        }
    }

    /// Too many changes to name one by one: at rest every derivation rebuilds, in a frame the frame's settle does.
    fn overflow(&mut self) {
        if self.in_frame() {
            self.lossy = true;
        } else {
            self.feed.invalidate_all(ChangeReason::Discontinuity);
        }
    }

    fn open_frame(&mut self) {
        self.marks.push(FrameMark {
            staged: self.staged.len(),
            lossy: self.lossy,
        });
    }

    /// A nested commit leaves its changes to the parent frame; the root commit publishes them once each.
    fn commit_frame(&mut self) {
        if self.marks.pop().is_none() || self.in_frame() {
            return;
        }
        let mut staged = std::mem::take(&mut self.staged);
        if std::mem::take(&mut self.lossy) {
            self.feed.invalidate_all(ChangeReason::Discontinuity);
        } else {
            let mut seen = std::mem::take(&mut self.seen);
            for &change in &staged {
                if seen.insert(change) {
                    self.publish(change.at, change.domain, change.reason);
                }
            }
            seen.clear();
            self.seen = seen;
        }
        staged.clear();
        self.staged = staged;
    }

    /// An aborted frame drops what it staged and leaves the committed feed untouched; only the speculative line advances.
    fn abort_frame(&mut self) {
        let Some(mark) = self.marks.pop() else {
            return;
        };
        self.staged.truncate(mark.staged);
        self.lossy = mark.lossy;
        self.speculative.bump();
    }
}

#[derive(Debug)]
pub struct EntityStore<O: OccupantKey> {
    lifetime: LevelLifetime,
    bases: SplitColumn<EntityBase>,
    runtime: SlotColumn<RuntimeBits>,
    lookup_order: LookupOrder,
    cold: SlotColumn<ColdBase>,
    bounds: SlotColumn<Aabb>,
    bodies: SplitSlotColumn<FamilyBody>,
    players: PlayerTable,
    player_directory: FxHashMap<PlayerBody, DirectoryRow>, // LOOKUP
    riding: RidingGraph<O>,
    sections: SectionIndex<O>,
    tick_list: TickList<O>,
    directory: EntityDirectory,
    departures: Departures,
    notices: Notices<O>,
    journal: LevelJournal<O>,
    barrier: StoreBarrier,
    pending_removals: Vec<PendingRemoval>,
    tracker: TrackOrder<PlayerBody>,
    dragon_parts: Vec<DragonPartBox>,
    changes: StoreChangeLog,
}

/// `EntityStore::pairing_scopes`' backward membership of one row's current viewers: `present[i]` is whether viewer `i` is still paired at the walk's point, `gone` the viewers unpaired since the last scope boundary.
struct PairingWalk {
    index: SmallVec<[(ConnIncarnation, usize); 4]>,
    present: SmallVec<[bool; 4]>,
    gone: SmallVec<[usize; 4]>,
    unassigned: usize,
}

impl PairingWalk {
    fn new(viewers: &[(ConnIncarnation, ViewerCaps)]) -> Self {
        let mut index: SmallVec<[(ConnIncarnation, usize); 4]> = viewers
            .iter()
            .enumerate()
            .map(|(i, &(conn, _))| (conn, i))
            .collect();
        index.sort_unstable();
        Self {
            index,
            present: smallvec::smallvec![true; viewers.len()],
            gone: SmallVec::new(),
            unassigned: viewers.len(),
        }
    }

    fn slot(&self, conn: ConnIncarnation) -> Option<usize> {
        let at = self.index.binary_search_by_key(&conn, |&(c, _)| c).ok()?;
        Some(self.index[at].1)
    }

    fn set(&mut self, conn: ConnIncarnation, paired: bool) {
        let Some(i) = self.slot(conn) else {
            return;
        };
        if self.present[i] && !paired {
            self.gone.push(i);
        }
        self.present[i] = paired;
    }

    fn reset(&mut self, to: Option<&SeenBy>) {
        for (i, present) in self.present.iter_mut().enumerate() {
            if *present {
                *present = false;
                self.gone.push(i);
            }
        }
        for &(conn, _) in to.into_iter().flat_map(SeenBy::iter) {
            if let Some(i) = self.slot(conn) {
                self.present[i] = true;
            }
        }
    }

    fn close_scope(&mut self, owners: &mut [u32], depth: usize) {
        let depth = u32::try_from(depth).expect("scope depth fits in u32");
        for i in self.gone.drain(..) {
            if !self.present[i] && owners[i] == 0 {
                owners[i] = depth;
                self.unassigned -= 1;
            }
        }
    }
}

impl<O: OccupantKey> EntityStore<O> {
    pub fn new(lifetime: LevelLifetime) -> Self {
        Self {
            lifetime,
            bases: SplitColumn::new(),
            runtime: SlotColumn::new(),
            lookup_order: LookupOrder::new(),
            cold: SlotColumn::new(),
            bounds: SlotColumn::new(),
            bodies: SplitSlotColumn::new(),
            players: PlayerTable::default(),
            player_directory: FxHashMap::default(),
            riding: RidingGraph::new(),
            sections: SectionIndex::new(),
            tick_list: TickList::new(),
            directory: EntityDirectory::default(),
            departures: Departures::default(),
            notices: Notices::new(),
            journal: LevelJournal::new(lifetime),
            barrier: StoreBarrier::new(),
            pending_removals: Vec::new(),
            tracker: TrackOrder::new(),
            dragon_parts: Vec::new(),
            changes: StoreChangeLog::new(lifetime.instance),
        }
    }

    /// This level's committed change feed: at-rest writes and root commits only, never an open or aborted frame.
    #[inline]
    pub fn turn_changes(&self) -> &TurnChanges {
        &self.changes.feed
    }

    /// Advances on every change staged inside an open frame and on every abort; never on a committed change.
    #[inline]
    pub fn speculative_revision(&self) -> RevisionStamp {
        self.changes.speculative.stamp()
    }

    #[inline]
    pub fn turn_changes_mut(&mut self) -> &mut TurnChanges {
        &mut self.changes.feed
    }

    #[inline]
    pub fn revisions(&self) -> &Revisions {
        self.changes.feed.revisions()
    }

    #[inline]
    pub fn store_revision(&self) -> RevisionStamp {
        self.changes.feed.revisions().overall()
    }

    /// Stages a change in any open frame, or publishes it directly to the committed feed at rest.
    #[inline]
    pub fn note_change(
        &mut self,
        domain: ChangeDomain,
        reason: ChangeReason,
        occupant: Option<ServerOccupant>,
    ) {
        self.changes.note(occupant, domain, reason);
    }

    fn observe(&mut self, o: O, domain: ChangeDomain, reason: ChangeReason) {
        self.changes.note(o.as_server_occupant(), domain, reason);
    }

    fn observe_grant(&mut self, o: O, domain: ChangeDomain) {
        self.changes
            .note(o.as_server_occupant(), domain, ChangeReason::MutGrant);
    }

    /// Moves the riding graph's pending changes into the log under this frame's rules.
    fn observe_riding(&mut self) {
        let changes = &mut self.changes;
        let overflowed = self.riding.drain_changes(|change| {
            changes.note(
                change.occupant.as_server_occupant(),
                ChangeDomain::Riding,
                change.reason,
            );
        });
        if overflowed {
            changes.overflow();
        }
    }

    #[inline]
    pub const fn lifetime(&self) -> LevelLifetime {
        self.lifetime
    }

    #[inline]
    pub const fn instance(&self) -> LevelInstance {
        self.lifetime.instance
    }

    #[inline]
    pub const fn level(&self) -> LevelKey {
        self.lifetime.key
    }

    #[inline]
    pub fn view(&self) -> StoreView<'_, O> {
        StoreView { store: self }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.bases.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.bases.is_empty()
    }

    #[inline]
    pub fn base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.bases.get(key)
    }

    #[inline]
    pub fn is_live(&self, key: EntityKey) -> bool {
        self.bases.get(key).is_some_and(|b| !b.is_removed())
    }

    #[inline]
    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.runtime.get(key).copied()
    }

    #[inline]
    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.runtime.get(key).map(|bits| bits.sync)
    }

    #[inline]
    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.runtime.get(key).map(|bits| bits.life)
    }

    /// The preserved raw NBT image for a raw-backed entity row, discriminated exclusively by `RuntimeBits::RAW_PRESENT`.
    pub fn raw(&self, key: EntityKey) -> Option<&Tag> {
        if !self
            .runtime
            .get(key)
            .is_some_and(|bits| bits.has_life(RuntimeBits::RAW_PRESENT))
        {
            return None;
        }
        self.cold
            .get(key)
            .and_then(|cold| cold.unknown_nbt.first().map(|(_, tag)| tag))
    }

    #[inline]
    pub fn cold(&self, key: EntityKey) -> Option<&ColdBase> {
        self.cold.get(key)
    }

    /// The entity's own random (`Entity.random`); `None` when it is gone or was stored without one.
    pub fn random_mut(&mut self, key: EntityKey) -> Option<&mut EntityRandom> {
        self.cold.get_mut(key)?.random.as_mut()
    }

    /// The branches retained under a live entity (`Anchor::Live`), which its saves emit among its seats.
    pub fn retained_mut(
        &mut self,
        key: EntityKey,
    ) -> Option<&mut Vec<super::codec::RetainedBranch<EntityId>>> {
        self.cold.get(key)?;
        self.observe_grant(O::from_entity_key(key), ChangeDomain::StoreBase);
        Some(&mut self.cold.get_mut(key)?.retained)
    }

    /// Clears `occupant`'s synced dirty bits once the tracker has packed them; at rest nothing journals.
    pub fn clear_synced_dirty_at_rest(&mut self, occupant: O, _rest: &LevelAtRest) {
        if let Some(key) = occupant.entity_key() {
            if let Some(base) = self.bases.get_mut(key) {
                base.synced_mut().clear_dirty();
            }
            if let Some(body) = self.bodies.get_mut(key) {
                clear_synced_header(body.header_mut());
            }
        } else if let Some(body) = occupant.player_body()
            && let Some(player) = self.players.get_mut(body)
        {
            player.base.clear_dirty();
            clear_synced_header(&mut player.synced.header);
        }
    }

    #[inline]
    pub fn bounds(&self, key: EntityKey) -> Option<Aabb> {
        self.bounds.get(key).copied()
    }

    #[inline]
    pub fn body(&self, key: EntityKey) -> Option<&FamilyBody> {
        self.bodies.get(key)
    }

    /// Resolves one live dragon part box by its wire id from the ordered level part slice.
    pub fn part(&self, id: EntityId) -> Option<&DragonPartBox> {
        self.dragon_parts
            .iter()
            .find(|part| part.part_id == id && self.is_live(part.dragon))
    }

    /// Iterates one live dragon's part boxes in insertion-then-part order.
    pub fn parts_of(&self, key: EntityKey) -> impl Iterator<Item = &DragonPartBox> + '_ {
        let live = self.is_live(key);
        self.dragon_parts
            .iter()
            .filter(move |part| live && part.dragon == key)
    }

    #[inline]
    pub fn player_body(&self, body: PlayerBody) -> Option<&PlayerSyncedBody> {
        self.players.get(body)
    }

    #[inline]
    pub fn player_directory_row(&self, body: PlayerBody) -> Option<DirectoryRow> {
        self.player_directory.get(&body).copied()
    }

    /// Every dragon part box of the level, in part-table order.
    #[inline]
    pub fn dragon_parts(&self) -> &[DragonPartBox] {
        &self.dragon_parts
    }

    /// Runs one route-owned query over `bounds` (`query::visit_store`).
    pub fn visit(
        &self,
        bounds: Aabb,
        route: QueryRoute<'_, O>,
        visitor: impl FnMut(QueryHit<O>) -> QueryControl,
    ) {
        visit_store(self.view(), bounds, route, visitor);
    }

    pub fn iter_live_bases(&self) -> impl Iterator<Item = (EntityKey, &EntityBase)> {
        self.bases.iter().filter(|(_, b)| !b.is_removed())
    }

    /// Live entities in vanilla `EntityLookup` insertion order, preserved across removals.
    pub fn iter_live_lookup_order(&self) -> impl Iterator<Item = (EntityKey, &EntityBase)> {
        let bases = &self.bases;
        self.lookup_order
            .iter()
            .filter_map(move |key| bases.get(key).filter(|b| !b.is_removed()).map(|b| (key, b)))
    }

    pub fn iter_live_keys(&self) -> impl Iterator<Item = EntityKey> + '_ {
        self.iter_live_bases().map(|(key, _)| key)
    }

    /// The number of entities not yet flagged removed.
    pub fn live_count(&self) -> usize {
        self.iter_live_bases().count()
    }

    #[inline]
    pub fn by_id(&self, id: EntityId) -> Option<ServerOccupant> {
        self.directory.by_id(id)
    }

    #[inline]
    pub fn by_uuid(&self, uuid: u128) -> Option<ServerOccupant> {
        self.directory.by_uuid(uuid)
    }

    fn remove_columns_unseated(&mut self, key: EntityKey) {
        self.bases.remove(key, &self.barrier);
        self.lookup_order.remove(key);
        self.runtime.remove(key);
        self.cold.remove(key);
        self.bounds.remove(key);
        self.bodies.remove(key);
    }

    fn retire_entity_records<A: MembershipAuthority<O>>(
        &mut self,
        authority: &mut A,
        key: EntityKey,
        directory: Option<DirectoryRow>,
        part_ids: &[EntityId],
    ) {
        if let Some(row) = directory
            && self.directory.remove_exact(row)
        {
            authority.on_routes_release(row.id, part_ids);
        }
        if !part_ids.is_empty() {
            self.dragon_parts.retain(|part| part.dragon != key);
        }
        self.remove_columns_unseated(key);
    }

    #[inline]
    pub fn riding(&self) -> &RidingGraph<O> {
        &self.riding
    }

    #[inline]
    pub fn sections(&self) -> &SectionIndex<O> {
        &self.sections
    }

    #[inline]
    pub fn tick_list(&self) -> &TickList<O> {
        &self.tick_list
    }

    #[inline]
    pub fn directory(&self) -> &EntityDirectory {
        &self.directory
    }

    #[inline]
    pub fn departures(&self) -> &Departures {
        &self.departures
    }

    #[inline]
    pub fn departures_mut(&mut self) -> &mut Departures {
        &mut self.departures
    }

    #[inline]
    pub fn notices(&self) -> &Notices<O> {
        &self.notices
    }

    #[inline]
    pub fn notices_mut(&mut self) -> &mut Notices<O> {
        &mut self.notices
    }

    #[inline]
    pub fn journal(&self) -> &LevelJournal<O> {
        &self.journal
    }

    #[inline]
    pub fn barrier(&self) -> &StoreBarrier {
        &self.barrier
    }

    #[inline]
    pub fn tracker(&self) -> &TrackOrder<PlayerBody> {
        &self.tracker
    }

    #[inline]
    pub fn level_at_rest(&self) -> Option<LevelAtRest> {
        self.journal.level_at_rest()
    }

    /// Returns an at-rest tracking view only when no journal scope is open.
    pub fn at_rest_tracking(&mut self) -> Option<TrackingView<'_, PlayerBody>> {
        let rest = self.journal.level_at_rest()?;
        Some(TrackingView::at_rest(
            &mut self.tracker,
            &rest,
            self.journal.track_stream_at_rest(),
        ))
    }

    #[inline]
    pub fn tracking_with_rest(&mut self, rest: &LevelAtRest) -> TrackingView<'_, PlayerBody> {
        TrackingView::at_rest(&mut self.tracker, rest, self.journal.track_stream_at_rest())
    }

    #[inline]
    pub fn tracker_mut_at_rest(&mut self, _rest: &LevelAtRest) -> &mut TrackOrder<PlayerBody> {
        &mut self.tracker
    }

    #[inline]
    pub fn split_tracker_at_rest(
        &mut self,
        _rest: &LevelAtRest,
    ) -> (&mut TrackOrder<PlayerBody>, &mut Vec<TrackOutput>) {
        (&mut self.tracker, self.journal.track_stream_at_rest())
    }

    pub fn remove_viewer_from_tracker_at_rest(
        &mut self,
        conn: ConnIncarnation,
        rest: &LevelAtRest,
    ) {
        let ids: Vec<u32> = self
            .tracker
            .iter()
            .filter_map(|(id, row)| row.seen_by().contains(conn).then_some(id))
            .collect();
        if ids.is_empty() {
            return;
        }
        let mut discard = Vec::new();
        let mut view = TrackingView::at_rest(&mut self.tracker, rest, &mut discard);
        for id in ids {
            view.remove_viewer(id, conn);
        }
    }

    #[inline]
    pub fn tracker_stream(&self) -> &[TrackOutput] {
        self.journal.track_stream()
    }

    pub fn drain_tracker_stream(&mut self) -> std::vec::Drain<'_, TrackOutput> {
        self.journal.drain_track_stream()
    }

    pub fn begin_tick_walk(&mut self) -> TickWalk {
        self.barrier.acquire_walk();
        self.tick_list.begin_walk_raw()
    }

    pub fn next_tick_occupant(&self, walk: &mut TickWalk) -> Option<O> {
        self.tick_list.next_in_walk(walk)
    }

    pub fn end_tick_walk(&mut self, _walk: TickWalk) {
        self.barrier.release_walk();
    }

    #[inline]
    pub fn section_of(&self, o: O) -> Option<SectionSeat> {
        self.sections.section_of(o)
    }

    fn begin_scope_pinned(&mut self, pin: LevelPin) -> usize {
        self.barrier.acquire_journal();
        let notices_start = self.notices.mark();
        let departures_mark = self.departures.mark();
        let removals_start = self.pending_removals.len();
        let depth =
            self.journal
                .begin_scope_pinned(notices_start, departures_mark, removals_start, pin);
        self.changes.open_frame();
        self.riding.open_frame();
        depth
    }

    fn begin_nested_scope(&mut self) -> usize {
        self.barrier.acquire_journal();
        let notices_start = self.notices.mark();
        let departures_mark = self.departures.mark();
        let removals_start = self.pending_removals.len();
        let depth = self
            .journal
            .begin_nested_scope(notices_start, departures_mark, removals_start);
        self.changes.open_frame();
        self.riding.open_frame();
        depth
    }

    fn commit_scope_with<A: MembershipAuthority<O>>(
        &mut self,
        authority: &mut A,
    ) -> Option<(CommitOutcome, Option<LevelPin>)> {
        let (outcome, released_pin) = self.journal.commit_scope_keep_pin()?;
        self.barrier.release_journal();
        self.observe_riding();
        self.changes.commit_frame();
        self.riding.commit_frame();
        if let CommitOutcome::Root = outcome {
            let pending: Vec<PendingRemoval> = std::mem::take(&mut self.pending_removals);
            for item in pending {
                self.retire_entity_records(authority, item.key, item.directory, &item.part_ids);
            }
            self.departures.release_at_root_commit();
            self.notices.release_at_root_commit();
        }
        Some((outcome, released_pin))
    }

    fn abort_scope_with<A: MembershipAuthority<O>>(
        &mut self,
        authority: &mut A,
    ) -> (bool, Option<LevelPin>) {
        let Some(aborted) = self.journal.abort_scope() else {
            return (false, None);
        };
        self.notices.abort_to(aborted.frame.notices_start);
        self.departures.abort_to(aborted.frame.departures_mark);
        self.pending_removals.truncate(aborted.frame.removals_start);
        for inv in aborted.reversed {
            match inv {
                Inverse::Spawned {
                    key,
                    directory,
                    part_ids,
                    seat,
                    ticked,
                } => {
                    let o = O::from_entity_key(key);
                    if ticked {
                        self.tick_list.undo_add(o);
                    }
                    if let Some(s) = seat {
                        self.sections.undo_insert(o, s);
                    }
                    self.retire_entity_records(authority, key, directory, &part_ids);
                }
                Inverse::Removed {
                    key,
                    was_reason,
                    seat,
                    tick,
                    ..
                } => {
                    let o = O::from_entity_key(key);
                    if let Some(base) = self.bases.get_mut(key) {
                        base.set_removal_raw(was_reason);
                    }
                    if let Some(s) = seat {
                        self.sections.undo_remove(o, s);
                    }
                    if let Some(t) = tick {
                        self.tick_list.undo_remove(o, t);
                    }
                }
                Inverse::Moved {
                    at,
                    from_pos,
                    from_seat,
                    to_seat,
                } => {
                    if let Some(key) = at.entity_key()
                        && let Some(base) = self.bases.get_mut(key)
                    {
                        base.set_position_raw(from_pos);
                    }
                    if let (Some(from), Some(to)) = (from_seat, to_seat) {
                        self.sections.undo_move(at, from, to);
                    }
                }
                Inverse::Rode(undo) => {
                    self.riding.undo(undo);
                }
                Inverse::RideState { vehicle, was } => {
                    self.riding.restore_ride_state(vehicle, was);
                }
                Inverse::Ticking { o, was } => {
                    self.tick_list.undo_tick(o, was);
                }
                Inverse::Synced {
                    at,
                    slot,
                    was,
                    was_dirty,
                } => {
                    restore_synced_slot(self, at, slot, was, was_dirty);
                }
                Inverse::Tracker(undo) => {
                    self.tracker.apply_undo(undo);
                }
                Inverse::BodyTags { at, was } => {
                    if let Some(key) = at.entity_key() {
                        if let Some(cold) = self.cold.get_mut(key) {
                            cold.restore_tags_raw(was.0);
                        }
                    } else if let Some(body) = at.player_body()
                        && let Some(player) = self.players.get_mut(body)
                    {
                        player.cold.restore_tags_raw(was.0);
                    }
                }
                Inverse::RemovalFlag { key, was } => {
                    if let Some(base) = self.bases.get_mut(key) {
                        base.set_removal_raw(was);
                    }
                }
                Inverse::BaseSnapshot { key, before } => {
                    if let Some(base) = self.bases.get_mut(key) {
                        restore_unsynced_base(base, before);
                    }
                }
                Inverse::BodySnapshot { key, before } => {
                    if let Some(body) = self.bodies.get_mut(key) {
                        body.restore_unsynced_snapshot(before);
                    }
                }
                Inverse::PlayerBaseSnapshot { body, before } => {
                    if let Some(player) = self.players.get_mut(body) {
                        player.restore_unsynced_snapshot(before);
                    }
                }
                Inverse::PlayerUnknownNbt { body, before } => {
                    if let Some(player) = self.players.get_mut(body) {
                        player.cold.unknown_nbt = before;
                    }
                }
                Inverse::PlayerRetained { body, before } => {
                    if let Some(player) = self.players.get_mut(body) {
                        player.cold.retained = before;
                    }
                }
                Inverse::PlayerBodyRegistered { body } => {
                    self.players.remove(body);
                }
                Inverse::PlayerBodyUnregistered { body, data } => {
                    self.players
                        .insert_new(body, *data)
                        .expect("unwound player body slot must be vacant");
                }
                Inverse::PlayerDirectoryBound { row } => {
                    if self.directory.remove_exact(row) {
                        authority.on_route_release(row.id);
                        if let ServerOccupant::Player(body) = row.at
                            && self.player_directory.get(&body) == Some(&row)
                        {
                            self.player_directory.remove(&body);
                        }
                    }
                }
                Inverse::PlayerDirectoryUnbound { row } => {
                    self.directory
                        .restore(row)
                        .expect("unwound player directory row must be vacant");
                    authority.on_route_restore(row.id);
                    if let ServerOccupant::Player(body) = row.at {
                        self.player_directory.insert(body, row);
                    }
                }
                Inverse::Runtime { key, was } => {
                    if let Some(slot) = self.runtime.get_mut(key) {
                        *slot = was;
                    }
                }
                Inverse::UnknownNbt { key, was } => {
                    if let Some(cold) = self.cold.get_mut(key) {
                        cold.unknown_nbt = was;
                    }
                }
                Inverse::Derived { at, undo } => match undo {
                    DerivedUndo::Bounds { aabb, .. } => {
                        if let Some(key) = at.entity_key() {
                            self.bounds.insert(key, aabb);
                        }
                    }
                    DerivedUndo::Position(pos) => {
                        if let Some(key) = at.entity_key()
                            && let Some(base) = self.bases.get_mut(key)
                        {
                            base.set_position_raw(pos);
                        }
                    }
                    DerivedUndo::LatchFlags(was) => {
                        if let Some(key) = at.entity_key()
                            && let Some(body) = self.bodies.get_mut(key)
                        {
                            body.set_latch_flags(was);
                        }
                    }
                    DerivedUndo::PositionCodecBase(_) => {}
                    DerivedUndo::ArmorStandBoundsFlags(was) => {
                        if let Some(key) = at.entity_key()
                            && let Some(FamilyBody::ArmorStand(stand)) = self.bodies.get_mut(key)
                        {
                            stand.set_bounds_flags(was);
                        }
                    }
                    DerivedUndo::DragonPartBounds { part, aabb } => {
                        if let Some(key) = at.entity_key()
                            && let Some(entry) = self
                                .dragon_parts
                                .iter_mut()
                                .find(|p| p.dragon == key && p.part == part)
                        {
                            entry.bounds = aabb;
                        }
                    }
                },
            }
        }
        self.observe_riding();
        self.changes.abort_frame();
        self.riding.abort_frame();
        self.barrier.release_journal();
        (true, aborted.released_pin)
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        self.bases.needs_compact()
            || self.runtime.needs_compact()
            || self.cold.needs_compact()
            || self.bounds.needs_compact()
            || self.bodies.needs_compact()
            || self.sections.needs_compact()
            || self.tick_list.needs_compact()
    }

    pub fn compact(&mut self) -> Result<CompactionReport, BarrierActive> {
        self.barrier.check_compact()?;
        if !self.needs_compact() {
            return Ok(CompactionReport::default());
        }
        let base_slots = self.bases.compact(&self.barrier)?;
        let runtime_slots = self.runtime.compact(&self.barrier)?;
        let cold_slots = self.cold.compact(&self.barrier)?;
        let bounds_slots = self.bounds.compact(&self.barrier)?;
        let body_slots = self.bodies.compact(&self.barrier)?;
        let section_tombstones = self.sections.compact(&self.barrier)?;
        let tick_entries = self.tick_list.compact(&self.barrier)?;
        Ok(CompactionReport {
            base_slots,
            runtime_slots,
            cold_slots,
            bounds_slots,
            body_slots,
            section_tombstones,
            tick_entries,
        })
    }

    fn tags_inner(&mut self, o: O) -> Option<LiveTagsMut<'_>> {
        if let Some(key) = o.entity_key() {
            if !self.bases.get(key).is_some_and(|b| !b.is_removed()) || self.cold.get(key).is_none()
            {
                return None;
            }
            self.observe_grant(o, ChangeDomain::StoreBase);
            let undo = self.journal.prepare_tag_slot(o);
            let cold = self.cold.get_mut(key)?;
            return Some(LiveTagsMut::new(cold.tags_mut_raw(), undo));
        }
        if let Some(body) = o.player_body() {
            if !self.players.contains(body) {
                return None;
            }
            self.observe_grant(o, ChangeDomain::StoreBase);
            let undo = self.journal.prepare_tag_slot(o);
            let player = self.players.get_mut(body)?;
            return Some(LiveTagsMut::new(player.cold.tags_mut_raw(), undo));
        }
        None
    }

    fn synced_inner(&mut self, o: O) -> Option<SyncedMut<'_, O>> {
        self.journal.flush_pending_tag_undo();
        SyncedMut::new(self, o)
    }

    fn tracking_inner(&mut self) -> TrackingView<'_, PlayerBody> {
        self.journal.flush_pending_tag_undo();
        if self.journal.is_open() {
            TrackingView::with_sink(&mut self.tracker, &mut self.journal)
        } else {
            TrackingView::unscoped(&mut self.tracker, self.journal.track_stream_at_rest())
        }
    }

    fn body_live_inner(&mut self, key: EntityKey) -> Option<LiveBodyMut<'_, O>> {
        self.journal.flush_pending_tag_undo();
        if !self.bases.get(key).is_some_and(|b| !b.is_removed()) || self.bodies.get(key).is_none() {
            return None;
        }
        self.observe_grant(O::from_entity_key(key), ChangeDomain::StoreBase);
        let body = self.bodies.get_mut(key)?;
        Some(LiveBodyMut {
            key,
            body,
            journal: Some(&mut self.journal),
        })
    }

    fn body_pair_live_inner(
        &mut self,
        a: EntityKey,
        b: EntityKey,
    ) -> Option<(LiveBodyMut<'_, O>, LiveBodyMut<'_, O>)> {
        self.journal.flush_pending_tag_undo();
        if !self.bases.get(a).is_some_and(|base| !base.is_removed())
            || !self.bases.get(b).is_some_and(|base| !base.is_removed())
        {
            return None;
        }
        if a.slot() == b.slot() || self.bodies.get(a).is_none() || self.bodies.get(b).is_none() {
            return None;
        }
        self.observe_grant(O::from_entity_key(a), ChangeDomain::StoreBase);
        self.observe_grant(O::from_entity_key(b), ChangeDomain::StoreBase);
        let (ba, bb) = self.bodies.get_pair_mut(a, b)?;
        if self.journal.is_open() {
            self.journal.record_body_snapshot(a, ba.unsynced_snapshot());
            self.journal.record_body_snapshot(b, bb.unsynced_snapshot());
        }
        Some((
            LiveBodyMut {
                key: a,
                body: ba,
                journal: None,
            },
            LiveBodyMut {
                key: b,
                body: bb,
                journal: None,
            },
        ))
    }

    fn player_live_inner(&mut self, body: PlayerBody) -> Option<LivePlayerMut<'_, O>> {
        self.journal.flush_pending_tag_undo();
        if !self.players.contains(body) {
            return None;
        }
        self.changes.note(
            Some(ServerOccupant::Player(body)),
            ChangeDomain::StoreBase,
            ChangeReason::MutGrant,
        );
        let state = self.players.get_mut(body)?;
        Some(LivePlayerMut {
            player: body,
            body: state,
            journal: &mut self.journal,
        })
    }

    fn turn_view_inner(
        &mut self,
        actor: EntityKey,
    ) -> Option<(LiveActorMut<'_, O>, StoreQueryView<'_, O>)> {
        self.journal.flush_pending_tag_undo();
        if !self.bases.get(actor).is_some_and(|b| !b.is_removed())
            || self.bodies.get(actor).is_none()
        {
            return None;
        }
        self.observe_grant(O::from_entity_key(actor), ChangeDomain::StoreBase);
        self.observe_grant(O::from_entity_key(actor), ChangeDomain::StoreFlags);
        let (base, other_bases) = self.bases.split_around_mut(actor)?;
        let (body, other_bodies) = self.bodies.split_around_mut(actor)?;
        Some((
            LiveActorMut {
                key: actor,
                base,
                body,
                journal: &mut self.journal,
            },
            StoreQueryView {
                lifetime: self.lifetime,
                actor: O::from_entity_key(actor),
                bases: BaseQueryRef::Split(other_bases),
                runtime: &self.runtime,
                bodies: BodyQueryRef::Split(other_bodies),
                cold: &self.cold,
                bounds: &self.bounds,
                players: PlayerQueryRef::Whole(&self.players),
                riding: &self.riding,
                sections: &self.sections,
                tick_list: &self.tick_list,
                directory: &self.directory,
            },
        ))
    }

    fn remove_inner<A: MembershipAuthority<O>>(
        &mut self,
        key: EntityKey,
        reason: RemovalReason,
        persistent: bool,
        authority: &mut A,
    ) -> Option<RemovedEntity> {
        self.journal.flush_pending_tag_undo();
        let (id, kind, uuid, was_reason) = {
            let base = self.bases.get(key)?;
            if base.is_removed() {
                return None;
            }
            (base.id, base.kind, base.uuid_u128(), base.removal())
        };
        let o = O::from_entity_key(key);
        self.observe(o, ChangeDomain::StoreMembership, ChangeReason::Remove);
        if reason == RemovalReason::ChangedDimension {
            self.observe(o, ChangeDomain::StoreTransfer, ChangeReason::TransferOut);
        }
        let ride_undos = self.riding.detach_all(o);
        for undo in ride_undos {
            let rider = undo.rider;
            if self.journal.is_open() {
                self.journal.record_rode(undo);
                self.notices.push_staged(Notice::Rode {
                    rider,
                    vehicle: None,
                });
            } else {
                self.notices.push_released(Notice::Rode {
                    rider,
                    vehicle: None,
                });
            }
        }
        self.observe_riding();
        let dir_row = o
            .as_server_occupant()
            .map(|at| DirectoryRow { id, uuid, at });
        let part_ids: Vec<EntityId> = if self.dragon_parts.is_empty() {
            Vec::new()
        } else {
            self.dragon_parts
                .iter()
                .filter(|part| part.dragon == key)
                .map(|part| part.part_id)
                .collect()
        };
        if let Some(base) = self.bases.get_mut(key) {
            base.set_removal_raw(Some(reason));
        }
        let seat = self.sections.remove(o, &self.barrier);
        let tick = self.tick_list.remove(o);
        self.observe(o, ChangeDomain::StoreBounds, ChangeReason::Remove);
        if tick.is_some() {
            self.observe(o, ChangeDomain::StoreFlags, ChangeReason::Remove);
        }
        if self.tracker.contains(id.get()) {
            self.tracking_inner().retire(id.get());
        }
        let record = LiveRecord {
            id,
            kind,
            persistent,
        };
        let departure = if reason == RemovalReason::ChangedDimension {
            DepartureEvent::Transferred(record)
        } else {
            DepartureEvent::Removed(record)
        };
        let notice = Notice::Left { at: o, id, reason };
        if self.journal.is_open() {
            self.departures.stage(departure);
            self.notices.push_staged(notice);
            self.pending_removals.push(PendingRemoval {
                key,
                directory: dir_row,
                part_ids,
            });
            self.journal.push_inverse(Inverse::Removed {
                key,
                was_reason,
                directory: dir_row,
                seat,
                tick,
            });
        } else {
            self.retire_entity_records(authority, key, dir_row, &part_ids);
            self.departures.stage(departure);
            self.departures.release_at_root_commit();
            self.notices.push_released(notice);
        }
        Some(RemovedEntity {
            key,
            id,
            kind,
            reason,
            seat,
            tick,
        })
    }
}

/// Entities whose store-side spawn or removal was unwound by `abort_host_scope`.
#[derive(Debug, Default)]
pub struct AbortedHostScope {
    pub unwound_spawns: Vec<(EntityKey, EntityTypeKey, u32)>,
    pub restored_removals: Vec<EntityKey>,
}

impl EntityStore<ServerOccupant> {
    /// Resolves `id` inside this shard only when `self.lifetime.instance == level`: live ordinary id first, else live dragon part.
    pub fn resolve_in(&self, level: LevelInstance, id: EntityId) -> Option<ServerTarget> {
        if self.lifetime.instance != level {
            return None;
        }
        if let Some(occupant) = self.directory.by_id(id) {
            let live = match occupant {
                ServerOccupant::Entity(key) => self.is_live(key),
                ServerOccupant::Player(body) => self.players.get(body).is_some(),
            };
            return live.then_some(ServerTarget::Entity(DirectoryEntry { level, occupant }));
        }
        self.dragon_parts.iter().find_map(|part| {
            if part.part_id != id || !self.is_live(part.dragon) {
                return None;
            }
            let occupant = ServerOccupant::Entity(part.dragon);
            (self.directory.by_id(part.dragon_id) == Some(occupant)).then_some(ServerTarget::Part(
                PartAlias {
                    level,
                    dragon: part.dragon_id,
                    dragon_occupant: occupant,
                    part: part.part,
                },
            ))
        })
    }

    pub fn resolve_reserved_in(&self, level: LevelInstance, id: EntityId) -> Option<ServerTarget> {
        if self.lifetime.instance != level {
            return None;
        }
        if let Some(occupant) = self.directory.by_id(id) {
            return Some(ServerTarget::Entity(DirectoryEntry { level, occupant }));
        }
        self.dragon_parts.iter().find_map(|part| {
            if part.part_id != id {
                return None;
            }
            Some(ServerTarget::Part(PartAlias {
                level,
                dragon: part.dragon_id,
                dragon_occupant: ServerOccupant::Entity(part.dragon),
                part: part.part,
            }))
        })
    }

    /// Clears only `consumed` sync request bits at rest; returns false when `key` is absent.
    pub fn ack_sync(&mut self, _rest: &LevelAtRest, key: EntityKey, consumed: SyncBits) -> bool {
        assert!(
            !self.journal.is_open(),
            "ack_sync requires the store to be at rest"
        );
        let Some(slot) = self.runtime.get_mut(key) else {
            return false;
        };
        slot.sync.remove(consumed);
        true
    }

    pub fn split_for_k9_pass(
        &mut self,
        _rest: &LevelAtRest,
    ) -> (
        &mut TrackOrder<PlayerBody>,
        &mut Vec<TrackOutput>,
        StoreTrackIo<'_>,
    ) {
        assert!(
            !self.journal.is_open(),
            "split_for_k9_pass requires the store to be at rest"
        );
        let Self {
            bases,
            runtime,
            cold,
            bodies,
            players,
            directory,
            riding,
            tracker,
            journal,
            changes,
            ..
        } = self;
        (
            tracker,
            journal.track_stream_at_rest(),
            StoreTrackIo {
                bases,
                runtime,
                cold,
                bodies,
                players,
                directory,
                riding,
                changes,
            },
        )
    }

    /// The tracker and its I/O for `addEntity` at an add point: an at-rest view onto the level stream, or, inside a scope, one journaling into it; the flag is true when scoped.
    pub fn split_for_join(&mut self) -> (TrackingView<'_, PlayerBody>, StoreTrackIo<'_>, bool) {
        self.journal.flush_pending_tag_undo();
        let Self {
            bases,
            runtime,
            cold,
            bodies,
            players,
            directory,
            riding,
            tracker,
            changes,
            journal,
            ..
        } = self;
        let scoped = journal.is_open();
        let view = if scoped {
            TrackingView::with_sink(tracker, journal)
        } else {
            TrackingView::unscoped(tracker, journal.track_stream_at_rest())
        };
        (
            view,
            StoreTrackIo {
                bases,
                runtime,
                cold,
                bodies,
                players,
                directory,
                riding,
                changes,
            },
            scoped,
        )
    }

    /// `sendToTrackingPlayers` for live entity `key`: `packet` to the viewers its row has paired by now, in tracker order (the stream at rest, the open scope's journal inside one); false when it has no row.
    pub fn broadcast_to_trackers(&mut self, key: EntityKey, packet: Clientbound) -> bool {
        let Some((id, row)) = self.admitted_row(key) else {
            return false;
        };
        let to = row.seen_by().to_audience();
        if to.is_empty() {
            return true;
        }
        self.tracking_inner()
            .emit(TrackOutput::Broadcast { id, to, packet });
        true
    }

    /// `sendToTrackingPlayers` for an unjournaled write to live entity `key`: each viewer gets `packet` at its emission position, rolled back only with the scope that owns that viewer's pairing (never for viewers paired at rest, as the write itself survives every abort); false when it has no row.
    pub fn broadcast_unjournaled_to_trackers(
        &mut self,
        key: EntityKey,
        packet: Clientbound,
    ) -> bool {
        self.journal.flush_pending_tag_undo();
        let Some((id, row)) = self.admitted_row(key) else {
            return false;
        };
        let viewers = row.seen_by().iter().as_slice();
        if viewers.is_empty() {
            return true;
        }
        let owners = self.pairing_scopes(key, id, viewers);
        let mut by_scope: SmallVec<[usize; 4]> = (0..viewers.len()).collect();
        by_scope.sort_by_key(|&i| owners[i]);
        let mut groups: SmallVec<[(u32, Audience); 2]> = SmallVec::new();
        for i in by_scope {
            let (conn, caps) = viewers[i];
            match groups.last_mut() {
                Some((scope, to)) if *scope == owners[i] => to.push(conn, caps),
                _ => {
                    let mut to = Audience::new();
                    to.push(conn, caps);
                    groups.push((owners[i], to));
                }
            }
        }
        for (scope, to) in groups {
            let output = TrackOutput::Broadcast {
                id,
                to,
                packet: packet.clone(),
            };
            self.journal.emit_track_output_in(output, scope);
        }
        true
    }

    /// For each of `viewers` (row `id` of `key`, in order), the depth of the open scope whose abort would unpair it, or 0 when it was paired at rest; one backward walk of the tracker undos as nested aborts would, with membership by binary search.
    fn pairing_scopes(
        &self,
        key: EntityKey,
        id: u32,
        viewers: &[(ConnIncarnation, ViewerCaps)],
    ) -> SmallVec<[u32; 4]> {
        let mut owners: SmallVec<[u32; 4]> = smallvec::smallvec![0; viewers.len()];
        let scopes = self.journal.scopes();
        if scopes.is_empty() {
            return owners;
        }
        let mut walk = PairingWalk::new(viewers);
        let mut depth = scopes.len();
        for (at, inverse) in self.journal.inverse().iter().enumerate().rev() {
            while depth > 0 && at < scopes[depth - 1].inverse_start {
                walk.close_scope(&mut owners, depth);
                depth -= 1;
            }
            if walk.unassigned == 0 {
                return owners;
            }
            let Inverse::Tracker(undo) = inverse else {
                continue;
            };
            match undo {
                TrackerUndo::Map(
                    TrackerMapUndo::Inserted { key: row_id, .. }
                    | TrackerMapUndo::InsertedWithGrow { key: row_id, .. },
                ) if *row_id == id => walk.reset(None),
                TrackerUndo::Map(
                    TrackerMapUndo::Replaced {
                        key: row_id,
                        old_value: was,
                        ..
                    }
                    | TrackerMapUndo::Removed {
                        key: row_id,
                        value: was,
                        ..
                    }
                    | TrackerMapUndo::RemovedWithShrink {
                        key: row_id,
                        value: was,
                        ..
                    },
                ) if *row_id == id => {
                    walk.reset((was.admitted_key() == Some(key)).then(|| was.seen_by()));
                }
                TrackerUndo::Row { id: row_id, was } if *row_id == id => {
                    walk.reset(Some(was.seen_by()));
                }
                TrackerUndo::SeenBy {
                    id: row_id,
                    conn,
                    was,
                } if *row_id == id => walk.set(*conn, was.is_some()),
                _ => {}
            }
        }
        while depth > 0 {
            walk.close_scope(&mut owners, depth);
            depth -= 1;
        }
        owners
    }

    fn admitted_row(&self, key: EntityKey) -> Option<(u32, &TrackedRow<PlayerBody>)> {
        let base = self.bases.get(key).filter(|b| !b.is_removed())?;
        let id = base.id.get();
        let row = self.tracker.get(id)?;
        (row.admitted_key() == Some(key)).then_some((id, row))
    }

    /// Opens a pinned transactional server root scope bound to the shared `ServerDirectory`.
    pub fn edit_server<'a>(
        &'a mut self,
        directory: &'a mut ServerDirectory,
        pin: LevelPin,
    ) -> ServerEdit<'a> {
        let level = self.lifetime.instance;
        self.begin_scope_pinned(pin);
        ServerEdit {
            core: EditCore {
                store: self,
                authority: ServerMembership { directory, level },
                opened_scopes: 1,
            },
            pin: None,
            root_depth: 1,
        }
    }

    /// Opens a pinned direct server edit bound to the shared `ServerDirectory` for immediate root commits.
    pub fn edit_server_direct<'a>(
        &'a mut self,
        directory: &'a mut ServerDirectory,
        pin: LevelPin,
    ) -> ServerEdit<'a> {
        assert_eq!(
            pin.lifetime(),
            self.lifetime,
            "server edit pin must match exact level lifetime"
        );
        let level = self.lifetime.instance;
        ServerEdit {
            core: EditCore {
                store: self,
                authority: ServerMembership { directory, level },
                opened_scopes: 0,
            },
            pin: Some(pin),
            root_depth: 0,
        }
    }

    /// Opens one atomic two-level transfer boundary sharing `ServerDirectory` across source and destination.
    pub fn edit_server_transfer<'a>(
        source: &'a mut Self,
        dest: &'a mut Self,
        directory: &'a mut ServerDirectory,
        from_pin: LevelPin,
        to_pin: LevelPin,
    ) -> ServerTransferEdit<'a> {
        ServerTransferEdit::open(source, dest, directory, from_pin, to_pin)
    }

    /// Opens a host-transaction journal scope pinned to this level's lifetime, nesting if already open.
    pub fn begin_host_scope_pinned(&mut self, pin: LevelPin) -> usize {
        if self.journal.is_open() {
            assert_eq!(
                pin.lifetime(),
                self.lifetime,
                "host scope pin must match exact level lifetime"
            );
            drop(pin);
            self.begin_nested_scope()
        } else {
            self.begin_scope_pinned(pin)
        }
    }

    /// Commits one host-transaction journal scope, retiring pending removals and pin at the root.
    pub fn commit_host_scope(&mut self, directory: &mut ServerDirectory) -> Option<CommitOutcome> {
        let mut authority = ServerMembership {
            directory,
            level: self.lifetime.instance,
        };
        let (outcome, released_pin) = self.commit_scope_with(&mut authority)?;
        drop(released_pin);
        Some(outcome)
    }

    /// Aborts one host-transaction journal scope and returns unwound spawns and restored removals for body sync.
    pub fn abort_host_scope(
        &mut self,
        directory: &mut ServerDirectory,
    ) -> Option<AbortedHostScope> {
        self.journal.flush_pending_tag_undo();
        let start = self.journal.current_frame()?.inverse_start;
        let mut report = AbortedHostScope::default();
        for inv in self.journal.inverse()[start..].iter().rev() {
            match inv {
                Inverse::Spawned { key, directory, .. } => {
                    if let Some(base) = self.bases.get(*key) {
                        let id = directory.map_or(base.id.get(), |row| row.id.get());
                        report.unwound_spawns.push((*key, base.kind, id));
                    }
                }
                Inverse::Removed {
                    key, was_reason, ..
                } if was_reason.is_none() => {
                    report.restored_removals.push(*key);
                }
                _ => {}
            }
        }
        let mut authority = ServerMembership {
            directory,
            level: self.lifetime.instance,
        };
        let (ok, released_pin) = self.abort_scope_with(&mut authority);
        drop(released_pin);
        ok.then_some(report)
    }

    fn player_turn_view_inner(
        &mut self,
        body: PlayerBody,
    ) -> Option<(
        LivePlayerMut<'_, ServerOccupant>,
        StoreQueryView<'_, ServerOccupant>,
    )> {
        self.journal.flush_pending_tag_undo();
        if !self.players.contains(body) {
            return None;
        }
        self.changes.note(
            Some(ServerOccupant::Player(body)),
            ChangeDomain::StoreBase,
            ChangeReason::MutGrant,
        );
        let (active_player, other_players) = self.players.split_around_mut(body)?;
        Some((
            LivePlayerMut {
                player: body,
                body: active_player,
                journal: &mut self.journal,
            },
            StoreQueryView {
                lifetime: self.lifetime,
                actor: ServerOccupant::Player(body),
                bases: BaseQueryRef::Whole(&self.bases),
                runtime: &self.runtime,
                bodies: BodyQueryRef::Whole(&self.bodies),
                cold: &self.cold,
                bounds: &self.bounds,
                players: PlayerQueryRef::Split(other_players),
                riding: &self.riding,
                sections: &self.sections,
                tick_list: &self.tick_list,
                directory: &self.directory,
            },
        ))
    }
}

impl EntityStore<ClientOccupant> {
    /// Opens a direct local client edit capability over this replica store.
    pub fn edit(&mut self) -> ClientEdit<'_> {
        ClientEdit {
            core: EditCore {
                store: self,
                authority: ClientMembership,
                opened_scopes: 0,
            },
        }
    }

    /// Opens a pinned transactional client edit scope that auto-aborts on drop unless committed.
    pub fn edit_scoped(&mut self, pin: LevelPin) -> ClientEdit<'_> {
        self.begin_scope_pinned(pin);
        ClientEdit {
            core: EditCore {
                store: self,
                authority: ClientMembership,
                opened_scopes: 1,
            },
        }
    }
}

/// Read borrows of the columns that hold synced slots, shared by every store-backed `SyncedHost`.
#[derive(Clone, Copy)]
struct SyncedCols<'a> {
    bases: &'a SplitColumn<EntityBase>,
    cold: &'a SlotColumn<ColdBase>,
    bodies: &'a SplitSlotColumn<FamilyBody>,
    players: &'a PlayerTable,
}

/// Mutable borrows of the same columns as [`SyncedCols`].
struct SyncedColsMut<'a> {
    bases: &'a mut SplitColumn<EntityBase>,
    cold: &'a mut SlotColumn<ColdBase>,
    bodies: &'a mut SplitSlotColumn<FamilyBody>,
    players: &'a mut PlayerTable,
}

impl<'a> SyncedCols<'a> {
    fn has_class<O: OccupantKey>(&self, occupant: O, class: ClassId) -> Option<bool> {
        if let Some(key) = occupant.entity_key() {
            let base = self.bases.get(key)?;
            if base.is_removed() {
                return None;
            }
            return Some(match kind_spec(base.kind) {
                Some(spec) => spec.has_class(class),
                None if crate::projectiles::arrow_type_by_key(base.kind).is_some() => {
                    kind_spec(vt::ARROW).is_some_and(|spec| spec.has_class(class))
                }
                None => class_lineage(unregistered_class(self.bodies.get(key)))
                    .any(|spec| spec.id == class),
            });
        }
        if let Some(body) = occupant.player_body() {
            if !self.players.contains(body) {
                return None;
            }
            return Some(kind_spec(vt::PLAYER).is_some_and(|spec| spec.has_class(class)));
        }
        None
    }

    fn read_plain<O: OccupantKey>(&self, occupant: O, index: u8) -> Option<SyncedWireValue> {
        if let Some(key) = occupant.entity_key() {
            let base = self.bases.get(key)?;
            return if index < 8 {
                read_base_slot(base.synced(), self.cold.get(key), index)
            } else {
                self.bodies.get(key)?.read_plain(index)
            };
        }
        if let Some(body) = occupant.player_body() {
            let player = self.players.get(body)?;
            return if index < 8 {
                read_base_slot(&player.base, Some(&player.cold), index)
            } else {
                player.read_plain(index)
            };
        }
        None
    }

    fn identified_slot<O: OccupantKey>(
        self,
        occupant: O,
        index: u8,
    ) -> Option<IdentifiedSlotRef<'a>> {
        if let Some(key) = occupant.entity_key() {
            return self.bodies.get(key)?.identified_slot(index);
        }
        if let Some(body) = occupant.player_body() {
            return self.players.get(body)?.identified_slot(index);
        }
        None
    }

    fn is_dirty<O: OccupantKey>(&self, occupant: O, index: u8) -> bool {
        if let Some(key) = occupant.entity_key() {
            return if index < 8 {
                self.bases
                    .get(key)
                    .is_some_and(|b| b.synced().is_slot_dirty(index))
            } else {
                self.bodies
                    .get(key)
                    .is_some_and(|b| b.header().is_dirty(SyncedHeader::bit_of(index)))
            };
        }
        if let Some(body) = occupant.player_body() {
            return if index < 8 {
                self.players
                    .get(body)
                    .is_some_and(|p| p.base.is_slot_dirty(index))
            } else {
                self.players
                    .get(body)
                    .is_some_and(|p| p.synced.header.is_dirty(SyncedHeader::bit_of(index)))
            };
        }
        false
    }

    fn slot_spec<O: OccupantKey>(&self, occupant: O, index: u8) -> Option<&'static SlotSpec> {
        let spec = match occupant.entity_key() {
            Some(key) => layout_kind_spec(self.bases.get(key)?.kind, self.bodies.get(key)),
            None => kind_spec(vt::PLAYER)?,
        };
        spec.layout.slots.get(usize::from(index))
    }
}

impl<'a> SyncedColsMut<'a> {
    fn write_plain<O: OccupantKey>(
        self,
        occupant: O,
        index: u8,
        value: SyncedWireValue,
    ) -> Option<SyncedWireValue> {
        if let Some(key) = occupant.entity_key() {
            return if index < 8 {
                let base = self.bases.get_mut(key)?;
                let cold = self.cold.get_mut(key);
                write_base_slot(base.synced_mut(), cold, index, value)
            } else {
                self.bodies.get_mut(key)?.write_plain(index, value)
            };
        }
        if let Some(body) = occupant.player_body() {
            let player = self.players.get_mut(body)?;
            return if index < 8 {
                write_base_slot(&mut player.base, Some(&mut player.cold), index, value)
            } else {
                player.write_plain(index, value)
            };
        }
        None
    }

    fn identified_slot_mut<O: OccupantKey>(
        self,
        occupant: O,
        index: u8,
    ) -> Option<IdentifiedSlotMut<'a>> {
        if let Some(key) = occupant.entity_key() {
            return self.bodies.get_mut(key)?.identified_slot_mut(index);
        }
        if let Some(body) = occupant.player_body() {
            return self.players.get_mut(body)?.identified_slot_mut(index);
        }
        None
    }

    fn set_dirty<O: OccupantKey>(self, occupant: O, index: u8, dirty: bool) {
        if let Some(key) = occupant.entity_key() {
            if index < 8 {
                if let Some(base) = self.bases.get_mut(key) {
                    base.synced_mut().set_slot_dirty(index, dirty);
                }
            } else if let Some(body) = self.bodies.get_mut(key) {
                body.header_mut()
                    .set_dirty_bit(SyncedHeader::bit_of(index), dirty);
            }
            return;
        }
        if let Some(body) = occupant.player_body()
            && let Some(player) = self.players.get_mut(body)
        {
            if index < 8 {
                player.base.set_slot_dirty(index, dirty);
            } else {
                player
                    .synced
                    .header
                    .set_dirty_bit(SyncedHeader::bit_of(index), dirty);
            }
        }
    }
}

/// The change reason a synced write records: a held-value grant or an ordinary write.
const fn synced_write_reason(bypass: bool) -> ChangeReason {
    if bypass {
        ChangeReason::SyncedBypass
    } else {
        ChangeReason::SyncedWrite
    }
}

impl<O: OccupantKey> EntityStore<O> {
    fn synced_cols(&self) -> SyncedCols<'_> {
        SyncedCols {
            bases: &self.bases,
            cold: &self.cold,
            bodies: &self.bodies,
            players: &self.players,
        }
    }

    fn synced_cols_mut(&mut self) -> SyncedColsMut<'_> {
        SyncedColsMut {
            bases: &mut self.bases,
            cold: &mut self.cold,
            bodies: &mut self.bodies,
            players: &mut self.players,
        }
    }
}

impl<O: OccupantKey> SyncedHost<O> for EntityStore<O> {
    fn has_class(&self, occupant: O, class: ClassId) -> Option<bool> {
        self.synced_cols().has_class(occupant, class)
    }

    fn read_plain(&self, occupant: O, index: u8) -> Option<SyncedWireValue> {
        self.synced_cols().read_plain(occupant, index)
    }

    fn write_plain(
        &mut self,
        occupant: O,
        index: u8,
        value: SyncedWireValue,
    ) -> Option<SyncedWireValue> {
        self.synced_cols_mut().write_plain(occupant, index, value)
    }

    fn identified_slot(&self, occupant: O, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        self.synced_cols().identified_slot(occupant, index)
    }

    fn identified_slot_mut(&mut self, occupant: O, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        self.synced_cols_mut().identified_slot_mut(occupant, index)
    }

    fn is_dirty(&self, occupant: O, index: u8) -> bool {
        self.synced_cols().is_dirty(occupant, index)
    }

    fn set_dirty(&mut self, occupant: O, index: u8, dirty: bool) {
        self.synced_cols_mut().set_dirty(occupant, index, dirty);
    }

    fn journal(&mut self) -> Option<&mut dyn SyncedJournalSink<O>> {
        Some(&mut self.journal)
    }

    fn run_on_set(&mut self, occupant: O, index: u8) {
        if let Some(slot) = self.slot_spec(occupant, index) {
            effects_server::run_on_set(&mut StoreEffects(self), occupant, slot);
        }
    }

    fn observe_write(&mut self, occupant: O, _index: u8, bypass: bool) {
        self.observe(
            occupant,
            ChangeDomain::StoreSynced,
            synced_write_reason(bypass),
        );
    }
}

impl StoreTrackIo<'_> {
    fn synced_cols(&self) -> SyncedCols<'_> {
        SyncedCols {
            bases: &*self.bases,
            cold: &*self.cold,
            bodies: &*self.bodies,
            players: &*self.players,
        }
    }

    fn synced_cols_mut(&mut self) -> SyncedColsMut<'_> {
        SyncedColsMut {
            bases: &mut *self.bases,
            cold: &mut *self.cold,
            bodies: &mut *self.bodies,
            players: &mut *self.players,
        }
    }

    /// Mutable synced-slot access for `updateDataBeforeSync`; the store is at rest, so nothing journals.
    pub fn synced(&mut self, o: ServerOccupant) -> Option<SyncedMut<'_, ServerOccupant>> {
        SyncedMut::new(self, o)
    }
}

impl SyncedHost<ServerOccupant> for StoreTrackIo<'_> {
    fn has_class(&self, occupant: ServerOccupant, class: ClassId) -> Option<bool> {
        self.synced_cols().has_class(occupant, class)
    }

    fn read_plain(&self, occupant: ServerOccupant, index: u8) -> Option<SyncedWireValue> {
        self.synced_cols().read_plain(occupant, index)
    }

    fn write_plain(
        &mut self,
        occupant: ServerOccupant,
        index: u8,
        value: SyncedWireValue,
    ) -> Option<SyncedWireValue> {
        self.synced_cols_mut().write_plain(occupant, index, value)
    }

    fn identified_slot(
        &self,
        occupant: ServerOccupant,
        index: u8,
    ) -> Option<IdentifiedSlotRef<'_>> {
        self.synced_cols().identified_slot(occupant, index)
    }

    fn identified_slot_mut(
        &mut self,
        occupant: ServerOccupant,
        index: u8,
    ) -> Option<IdentifiedSlotMut<'_>> {
        self.synced_cols_mut().identified_slot_mut(occupant, index)
    }

    fn is_dirty(&self, occupant: ServerOccupant, index: u8) -> bool {
        self.synced_cols().is_dirty(occupant, index)
    }

    fn set_dirty(&mut self, occupant: ServerOccupant, index: u8, dirty: bool) {
        self.synced_cols_mut().set_dirty(occupant, index, dirty);
    }

    fn journal(&mut self) -> Option<&mut dyn SyncedJournalSink<ServerOccupant>> {
        None
    }

    fn run_on_set(&mut self, occupant: ServerOccupant, index: u8) {
        // `StoreEffects` needs the whole store, which the K9 split has lent out.
        assert!(
            self.synced_cols()
                .slot_spec(occupant, index)
                .is_none_or(|slot| slot.on_set.is_empty()),
            "synced slot {index} has on_set effects the K9 split cannot run"
        );
    }

    fn observe_write(&mut self, occupant: ServerOccupant, _index: u8, bypass: bool) {
        self.changes.note(
            Some(occupant),
            ChangeDomain::StoreSynced,
            synced_write_reason(bypass),
        );
    }
}

impl<O: OccupantKey> EntityStore<O> {
    fn insert_columns(
        &mut self,
        base: EntityBase,
        cold: ColdBase,
        bounds: Aabb,
        body: FamilyBody,
    ) -> EntityKey {
        let key = self.bases.alloc(base);
        if let Some(slot) = self.bases.get_mut(key) {
            slot.set_key(key);
        }
        self.lookup_order.push_back(key);
        self.runtime.insert(key, RuntimeBits::default());
        self.cold.insert(key, cold);
        self.bounds.insert(key, bounds);
        self.bodies.insert(key, body);
        key
    }

    fn seat_and_announce_spawn(
        &mut self,
        o: O,
        key: EntityKey,
        ticking: bool,
        directory: Option<DirectoryRow>,
        part_ids: Vec<EntityId>,
    ) {
        let base = self.bases.get(key).expect("spawned entity is live");
        let (id, kind, pos) = (base.id, base.kind, base.position());
        let seat = self.sections.insert(o, section_for_position(pos));
        let added_tick = ticking && self.tick_list.add(o);
        let notice = Notice::Joined { at: o, id, kind };
        self.observe(o, ChangeDomain::StoreMembership, ChangeReason::Insert);
        self.observe(o, ChangeDomain::StoreBounds, ChangeReason::Insert);
        if added_tick {
            self.observe(o, ChangeDomain::StoreFlags, ChangeReason::Insert);
        }
        if self.journal.is_open() {
            self.journal.push_inverse(Inverse::Spawned {
                key,
                directory,
                part_ids,
                seat: Some(seat),
                ticked: added_tick,
            });
            self.notices.push_staged(notice);
        } else {
            self.notices.push_released(notice);
        }
    }

    fn slot_spec(&self, occupant: O, index: u8) -> Option<&'static SlotSpec> {
        self.synced_cols().slot_spec(occupant, index)
    }

    /// The latches `key`'s body has raised; zero for a gone entity or a body that carries none.
    pub fn derived_latch_flags(&self, key: EntityKey) -> u32 {
        self.bodies.get(key).map_or(0, FamilyBody::latch_flags)
    }

    /// Raises `bit` on the occupant's body latches, journaling the previous flags when a scope is open.
    fn latch_body(&mut self, occupant: O, bit: u32) {
        let Some(key) = occupant.entity_key() else {
            return;
        };
        let Some(body) = self.bodies.get_mut(key) else {
            return;
        };
        let Some(latch) = body.latch_flags_mut() else {
            return;
        };
        let was = *latch;
        if (was & bit) != 0 {
            return;
        }
        *latch = was | bit;
        if self.journal.is_open() {
            self.journal
                .record_derived(occupant, DerivedUndo::LatchFlags(was));
        }
        self.observe(occupant, ChangeDomain::StoreFlags, ChangeReason::FlagsWrite);
    }

    /// Reads and clears non-display `EFFECT_LATCH_*` bits on `occupant`, journaling previous flags when scoped.
    fn take_effect_latches(&mut self, occupant: O) -> u32 {
        self.journal.flush_pending_tag_undo();
        let Some(key) = occupant.entity_key() else {
            return 0;
        };
        let Some(body) = self.bodies.get_mut(key) else {
            return 0;
        };
        let Some(latch) = body.latch_flags_mut() else {
            return 0;
        };
        let was = *latch;
        let taken = was & EFFECT_LATCH_ALL_MASK;
        if taken == 0 {
            return 0;
        }
        *latch = was & !EFFECT_LATCH_ALL_MASK;
        if self.journal.is_open() {
            self.journal
                .record_derived(occupant, DerivedUndo::LatchFlags(was));
        }
        self.observe(occupant, ChangeDomain::StoreFlags, ChangeReason::FlagsWrite);
        taken
    }

    /// Replaces `key`'s box with one an `on_set` effect derived, journaling the previous box when a scope is open.
    fn set_derived_bounds(
        &mut self,
        occupant: O,
        key: EntityKey,
        new_aabb: Aabb,
        width: f32,
        height: f32,
    ) {
        let prev = self.bounds.insert(key, new_aabb);
        if prev != Some(new_aabb) {
            self.observe(
                occupant,
                ChangeDomain::StoreBounds,
                ChangeReason::BoundsOrSection,
            );
        }
        if self.journal.is_open()
            && let Some(aabb) = prev
            && aabb != new_aabb
        {
            self.journal.record_derived(
                occupant,
                DerivedUndo::Bounds {
                    width,
                    height,
                    eye_height: 0.0,
                    aabb,
                },
            );
        }
    }

    /// `Entity.refreshDimensions` for the store-owned bodies whose size follows a synced slot.
    fn refresh_dimensions(&mut self, occupant: O) {
        let Some(key) = occupant.entity_key() else {
            return;
        };
        let (Some(base), Some(body)) = (self.bases.get(key), self.bodies.get(key)) else {
            return;
        };
        let pos = base.position();
        let sized =
            |(width, height): (f32, f32)| (centered_aabb(pos, width, height), width, height);
        let mut defer_mob = false;
        let mut stand_size = None;
        let derived = match body {
            FamilyBody::Cloud(b) => Some(sized((b.radius() * 2.0, 0.5))),
            FamilyBody::Interaction(b) => Some(sized(b.dims())),
            FamilyBody::ArmorStand(b) => {
                let size_flags = b.size_flags();
                if size_flags == b.bounds_flags() {
                    return;
                }
                stand_size = Some(size_flags);
                Some(sized(armor_stand_dimensions(size_flags)))
            }
            FamilyBody::Mob(_) | FamilyBody::Mannequin(_) | FamilyBody::PlayerReplica(_) => {
                defer_mob = true;
                None
            }
            _ => None,
        };
        if let Some(size_flags) = stand_size {
            self.set_stand_bounds_flags(occupant, key, size_flags);
        }
        if let Some((aabb, width, height)) = derived {
            self.set_derived_bounds(occupant, key, aabb, width, height);
        } else if defer_mob {
            self.latch_body(occupant, EFFECT_LATCH_MOB_DIMENSIONS);
        }
    }

    /// Records the size flags a stand's bounds now follow, journaling the previous ones when a scope is open.
    fn set_stand_bounds_flags(&mut self, occupant: O, key: EntityKey, size_flags: i8) {
        let Some(FamilyBody::ArmorStand(stand)) = self.bodies.get_mut(key) else {
            return;
        };
        let was = stand.bounds_flags();
        stand.set_bounds_flags(size_flags);
        if was != size_flags {
            self.observe(
                occupant,
                ChangeDomain::StoreBounds,
                ChangeReason::BoundsOrSection,
            );
        }
        if self.journal.is_open() {
            self.journal
                .record_derived(occupant, DerivedUndo::ArmorStandBoundsFlags(was));
        }
    }

    /// `HangingEntity.recalculateBoundingBox` for item frames and paintings.
    fn recalculate_hanging_box(&mut self, occupant: O) {
        let Some(key) = occupant.entity_key() else {
            return;
        };
        let Some(pos) = self.bases.get(key).map(EntityBase::position) else {
            return;
        };
        let aabb = match self.bodies.get(key) {
            Some(FamilyBody::ItemFrame(b)) => item_frame_aabb(pos, b.hanging().data_direction.0),
            Some(FamilyBody::Painting(b)) => {
                let (width, height) = match &b.painting().data_painting_variant_id.0 {
                    PaintingHolder::Direct(variant) | PaintingHolder::Reference { variant, .. } => {
                        (variant.width, variant.height)
                    }
                };
                painting_aabb(pos, b.hanging().data_direction.0, width, height)
            }
            _ => return,
        };
        let size = aabb.size();
        self.set_derived_bounds(occupant, key, aabb, size.x as f32, size.y as f32);
    }

    /// `Display.updateCulling`: the box spans the display's width and height from its position.
    fn update_display_culling(&mut self, occupant: O) {
        let Some(key) = occupant.entity_key() else {
            return;
        };
        let Some(FamilyBody::Display(display)) = self.bodies.get(key) else {
            return;
        };
        let Some(pos) = self.bases.get(key).map(EntityBase::position) else {
            return;
        };
        let width = display.display.data_width_id;
        let height = display.display.data_height_id;
        let new_aabb = if width > 0.0 && height > 0.0 {
            let half = f64::from(width) * 0.5;
            Aabb::new(
                Vec3::new(pos.x - half, pos.y, pos.z - half),
                Vec3::new(pos.x + half, pos.y + f64::from(height), pos.z + half),
            )
        } else {
            Aabb::new(pos, pos)
        };
        self.set_derived_bounds(occupant, key, new_aabb, width, height);
    }
}

/// The server `on_set` bodies, each writing only store-owned derived state through the store's journal.
struct StoreEffects<'a, O: OccupantKey>(&'a mut EntityStore<O>);

impl<O: OccupantKey> ServerEffectBodies<O> for StoreEffects<'_, O> {
    fn refresh_dimensions(&mut self, at: O) {
        self.0.refresh_dimensions(at);
    }
    fn display_update_culling(&mut self, at: O) {
        self.0.update_display_culling(at);
    }
    fn display_latch_start_tick(&mut self, at: O) {
        self.0.latch_body(at, DISPLAY_LATCH_START_TICK);
    }
    fn display_latch_interpolation_duration(&mut self, at: O) {
        self.0.latch_body(at, DISPLAY_LATCH_INTERP_DURATION);
    }
    fn display_latch_render_state(&mut self, at: O) {
        self.0.latch_body(at, DISPLAY_LATCH_RENDER_STATE);
    }
    fn armadillo_reset_state_ticks(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_ARMADILLO_STATE);
    }
    fn camel_sync_dash_cooldown(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_CAMEL_DASH);
    }
    fn nautilus_sync_dash_cooldown(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_NAUTILUS_DASH);
    }
    fn frog_pose_animations(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_FROG_POSE);
    }
    fn sniffer_sync_state_and_dimensions(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_SNIFFER_STATE);
        self.0.refresh_dimensions(at);
    }
    fn armor_stand_sync_client_flags(&mut self, at: O) {
        self.0.refresh_dimensions(at);
        self.0.latch_body(at, EFFECT_LATCH_ARMOR_STAND_FLAGS);
    }
    fn hanging_set_direction(&mut self, at: O) {
        self.0.recalculate_hanging_box(at);
    }
    fn item_frame_on_item_changed(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_ITEM_FRAME_ITEM);
    }
    fn hanging_recalculate_bounding_box(&mut self, at: O) {
        self.0.recalculate_hanging_box(at);
    }
    fn guardian_reset_attack_target(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_GUARDIAN_TARGET);
    }
    fn phantom_update_size_info(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_MOB_DIMENSIONS);
    }
    fn shulker_rebuild_bounding_box(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_MOB_DIMENSIONS);
    }
    fn cube_mob_sync_size(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_MOB_DIMENSIONS);
    }
    fn sulfur_cube_sync_fuse(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_SULFUR_FUSE);
    }
    fn warden_pose_animations(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_WARDEN_POSE);
    }
    fn fishing_hook_sync_hooked_entity(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_HOOK_ENTITY);
    }
    fn fishing_hook_sync_biting(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_HOOK_BITING);
    }
    fn arrow_sync_in_ground_shake(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_ARROW_SHAKE);
    }
    fn command_cart_sync_last_output(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_CMD_CART_OUTPUT);
    }
    fn command_cart_sync_command(&mut self, at: O) {
        self.0.latch_body(at, EFFECT_LATCH_CMD_CART_CMD);
    }
}

#[derive(Debug)]
pub struct StoreView<'a, O: OccupantKey> {
    store: &'a EntityStore<O>,
}

impl<O: OccupantKey> Copy for StoreView<'_, O> {}

impl<O: OccupantKey> Clone for StoreView<'_, O> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, O: OccupantKey> StoreView<'a, O> {
    #[inline]
    pub const fn lifetime(&self) -> LevelLifetime {
        self.store.lifetime
    }

    #[inline]
    pub const fn instance(&self) -> LevelInstance {
        self.store.lifetime.instance
    }

    #[inline]
    pub const fn level(&self) -> LevelKey {
        self.store.lifetime.key
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.store.bases.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.store.bases.is_empty()
    }

    #[inline]
    pub fn base(&self, key: EntityKey) -> Option<&'a EntityBase> {
        self.store.bases.get(key)
    }

    #[inline]
    pub fn is_live(&self, key: EntityKey) -> bool {
        self.store.is_live(key)
    }

    #[inline]
    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.store.runtime(key)
    }

    #[inline]
    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.store.sync(key)
    }

    #[inline]
    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.store.life(key)
    }

    #[inline]
    pub fn raw(&self, key: EntityKey) -> Option<&'a Tag> {
        self.store.raw(key)
    }

    #[inline]
    pub fn cold(&self, key: EntityKey) -> Option<&'a ColdBase> {
        self.store.cold.get(key)
    }

    #[inline]
    pub fn bounds(&self, key: EntityKey) -> Option<Aabb> {
        self.store.bounds.get(key).copied()
    }

    #[inline]
    pub fn body(&self, key: EntityKey) -> Option<&'a FamilyBody> {
        self.store.bodies.get(key)
    }

    #[inline]
    pub fn player_body(&self, body: PlayerBody) -> Option<&'a PlayerSyncedBody> {
        self.store.players.get(body)
    }

    #[inline]
    pub fn riding(&self) -> &'a RidingGraph<O> {
        &self.store.riding
    }

    #[inline]
    pub fn tracker(&self) -> &'a TrackOrder<PlayerBody> {
        &self.store.tracker
    }

    #[inline]
    pub fn is_ticking(&self, o: O) -> bool {
        self.store.tick_list.contains(o)
    }

    #[inline]
    pub fn sections(&self) -> &'a SectionIndex<O> {
        &self.store.sections
    }

    #[inline]
    pub fn tick_list(&self) -> &'a TickList<O> {
        &self.store.tick_list
    }

    #[inline]
    pub fn directory(&self) -> &'a EntityDirectory {
        &self.store.directory
    }

    #[inline]
    pub fn barrier(&self) -> &'a StoreBarrier {
        &self.store.barrier
    }

    #[inline]
    pub fn section_of(&self, o: O) -> Option<SectionSeat> {
        self.store.sections.section_of(o)
    }

    #[inline]
    pub fn iter_bases(&self) -> impl ExactSizeIterator<Item = (EntityKey, &'a EntityBase)> {
        self.store.bases.iter()
    }

    #[inline]
    pub fn part(&self, id: EntityId) -> Option<&'a DragonPartBox> {
        self.store.part(id)
    }

    #[inline]
    pub fn parts_of(&self, key: EntityKey) -> impl Iterator<Item = &'a DragonPartBox> + use<'a, O> {
        self.store.parts_of(key)
    }

    #[inline]
    pub fn player_directory_row(&self, body: PlayerBody) -> Option<DirectoryRow> {
        self.store.player_directory_row(body)
    }

    #[inline]
    pub fn dragon_parts(&self) -> &'a [DragonPartBox] {
        &self.store.dragon_parts
    }

    /// Runs one route-owned query over `bounds` (`query::visit_store`).
    pub fn visit(
        &self,
        bounds: Aabb,
        route: QueryRoute<'_, O>,
        visitor: impl FnMut(QueryHit<O>) -> QueryControl,
    ) {
        visit_store(*self, bounds, route, visitor);
    }

    pub fn iter_live_bases(
        &self,
    ) -> impl Iterator<Item = (EntityKey, &'a EntityBase)> + use<'a, O> {
        self.store.iter_live_bases()
    }

    pub fn iter_live_lookup_order(
        &self,
    ) -> impl Iterator<Item = (EntityKey, &'a EntityBase)> + use<'a, O> {
        self.store.iter_live_lookup_order()
    }

    pub fn iter_live_keys(&self) -> impl Iterator<Item = EntityKey> + use<'a, O> {
        self.store.iter_live_keys()
    }

    pub fn live_count(&self) -> usize {
        self.store.live_count()
    }

    #[inline]
    pub fn by_id(&self, id: EntityId) -> Option<ServerOccupant> {
        self.store.by_id(id)
    }

    #[inline]
    pub fn by_uuid(&self, uuid: u128) -> Option<ServerOccupant> {
        self.store.by_uuid(uuid)
    }

    #[inline]
    pub fn turn_changes(&self) -> &'a TurnChanges {
        &self.store.changes.feed
    }

    #[inline]
    pub fn revisions(&self) -> &'a Revisions {
        self.store.changes.feed.revisions()
    }
}

impl StoreView<'_, ServerOccupant> {
    #[inline]
    pub fn resolve_in(&self, level: LevelInstance, id: EntityId) -> Option<ServerTarget> {
        self.store.resolve_in(level, id)
    }
}

trait MembershipAuthority<O: OccupantKey> {
    fn on_routes_release(&mut self, id: EntityId, part_ids: &[EntityId]);

    fn on_route_release(&mut self, id: EntityId);

    fn on_route_restore(&mut self, id: EntityId);
}

struct ServerMembership<'a> {
    directory: &'a mut ServerDirectory,
    level: LevelInstance,
}

impl MembershipAuthority<ServerOccupant> for ServerMembership<'_> {
    fn on_routes_release(&mut self, id: EntityId, part_ids: &[EntityId]) {
        for &part_id in part_ids {
            self.directory.remove_route_exact(part_id, self.level);
        }
        self.directory.remove_route_exact(id, self.level);
    }

    fn on_route_release(&mut self, id: EntityId) {
        self.directory.remove_route_exact(id, self.level);
    }

    fn on_route_restore(&mut self, id: EntityId) {
        self.directory
            .insert_route(id, self.level)
            .expect("unwound route must be vacant");
    }
}

struct ClientMembership;

impl MembershipAuthority<ClientOccupant> for ClientMembership {
    fn on_routes_release(&mut self, _id: EntityId, _part_ids: &[EntityId]) {}

    fn on_route_release(&mut self, _id: EntityId) {}

    fn on_route_restore(&mut self, _id: EntityId) {}
}

struct EditCore<'a, O: OccupantKey, A: MembershipAuthority<O>> {
    store: &'a mut EntityStore<O>,
    authority: A,
    opened_scopes: usize,
}

impl<'a, O: OccupantKey, A: MembershipAuthority<O>> EditCore<'a, O, A> {
    #[inline]
    fn view(&self) -> StoreView<'_, O> {
        StoreView { store: self.store }
    }

    #[inline]
    const fn lifetime(&self) -> LevelLifetime {
        self.store.lifetime
    }

    #[inline]
    fn is_journal_open(&self) -> bool {
        self.store.journal.is_open()
    }

    #[inline]
    fn journal_depth(&self) -> usize {
        self.store.journal.depth()
    }

    fn commit_scope_keep_pin(&mut self) -> Option<(CommitOutcome, Option<LevelPin>)> {
        if self.opened_scopes == 0 {
            return None;
        }
        let result = self.store.commit_scope_with(&mut self.authority)?;
        self.opened_scopes -= 1;
        Some(result)
    }

    fn abort_scope_keep_pin(&mut self) -> (bool, Option<LevelPin>) {
        if self.opened_scopes == 0 {
            return (false, None);
        }
        let (ok, pin) = self.store.abort_scope_with(&mut self.authority);
        if ok {
            self.opened_scopes -= 1;
        }
        (ok, pin)
    }

    fn remove(&mut self, key: EntityKey, reason: RemovalReason) -> Option<RemovedEntity> {
        self.remove_with_persistence(key, reason, reason.should_save())
    }

    fn remove_with_persistence(
        &mut self,
        key: EntityKey,
        reason: RemovalReason,
        persistent: bool,
    ) -> Option<RemovedEntity> {
        self.store
            .remove_inner(key, reason, persistent, &mut self.authority)
    }

    fn set_position(&mut self, at: O, to: Vec3) -> MoveOutcome {
        if !MoveGate::is_finite(to) {
            return MoveOutcome::Skipped;
        }
        let Some(key) = at.entity_key() else {
            return MoveOutcome::Missing;
        };
        let Some(from_pos) = self
            .store
            .bases
            .get(key)
            .filter(|b| !b.is_removed())
            .map(EntityBase::position)
        else {
            return MoveOutcome::Missing;
        };
        let delta = from_pos.vector_to(to);
        let mut gate = MoveGate::arm(MoverType::SelfMovement, delta);
        let moved_bounds = self
            .store
            .bounds
            .get(key)
            .copied()
            .map(|aabb| aabb.move_by(delta));
        gate.resolve(delta, moved_bounds);
        self.apply_entity_move(at, key, from_pos, to, &gate)
    }

    fn move_entity(&mut self, at: O, gate: &MoveGate) -> MoveOutcome {
        if gate.skipped() {
            return MoveOutcome::Skipped;
        }
        let Some(key) = at.entity_key() else {
            return MoveOutcome::Missing;
        };
        let Some(from_pos) = self
            .store
            .bases
            .get(key)
            .filter(|b| !b.is_removed())
            .map(EntityBase::position)
        else {
            return MoveOutcome::Missing;
        };
        let to_pos = from_pos.add_vector(gate.resolved());
        if !MoveGate::is_finite(to_pos) {
            return MoveOutcome::Skipped;
        }
        self.apply_entity_move(at, key, from_pos, to_pos, gate)
    }

    fn apply_entity_move(
        &mut self,
        at: O,
        key: EntityKey,
        from_pos: Vec3,
        to_pos: Vec3,
        gate: &MoveGate,
    ) -> MoveOutcome {
        self.store.journal.flush_pending_tag_undo();
        if let Some(base) = self.store.bases.get_mut(key) {
            base.set_position_raw(to_pos);
        }
        let old_bounds = self.store.bounds.get(key).copied();
        if let Some(new_bounds) = gate.bounds() {
            self.store.bounds.insert(key, new_bounds);
            if self.store.journal.is_open()
                && let Some(was_aabb) = old_bounds
            {
                self.store.journal.record_derived(
                    at,
                    DerivedUndo::Bounds {
                        width: 0.0,
                        height: 0.0,
                        eye_height: 0.0,
                        aabb: was_aabb,
                    },
                );
            }
        }
        let from_seat = self.store.sections.section_of(at);
        let to_section = section_for_position(to_pos);
        let moved_seats = match from_seat {
            Some(from) if from.section != to_section => {
                self.store.sections.move_section(at, to_section)
            }
            _ => None,
        };
        let (record_from, record_to) = match moved_seats {
            Some((from, to)) => (Some(from), Some(to)),
            None => (from_seat, from_seat),
        };
        let section_changed = moved_seats.is_some();
        self.store
            .observe(at, ChangeDomain::StoreBase, ChangeReason::BaseWrite);
        if section_changed || gate.bounds().is_some_and(|aabb| old_bounds != Some(aabb)) {
            self.store
                .observe(at, ChangeDomain::StoreBounds, ChangeReason::BoundsOrSection);
        }
        let notice = Notice::Moved {
            at,
            from: from_pos,
            to: to_pos,
            section_changed,
        };
        if self.store.journal.is_open() {
            let (undo_from, undo_to) = match moved_seats {
                Some((from, to)) => (Some(from), Some(to)),
                None => (None, None),
            };
            self.store.journal.push_inverse(Inverse::Moved {
                at,
                from_pos,
                from_seat: undo_from,
                to_seat: undo_to,
            });
            self.store.notices.push_staged(notice);
        } else {
            self.store.notices.push_released(notice);
        }
        MoveOutcome::Moved(MoveRecord {
            cause: gate.cause(),
            requested: gate.requested(),
            applied: gate.resolved(),
            from_pos,
            to_pos,
            from_section: record_from,
            to_section: record_to,
            bounds: gate.bounds().or(old_bounds),
            overridden: gate.overridden(),
        })
    }

    fn move_occupant_section(
        &mut self,
        at: O,
        from_pos: Vec3,
        to_pos: Vec3,
    ) -> Option<(SectionSeat, SectionSeat)> {
        self.store.journal.flush_pending_tag_undo();
        let to_section = section_for_position(to_pos);
        let moved = self.store.sections.move_section(at, to_section);
        let section_changed = moved.is_some();
        if section_changed {
            self.store
                .observe(at, ChangeDomain::StoreBounds, ChangeReason::BoundsOrSection);
        }
        let notice = Notice::Moved {
            at,
            from: from_pos,
            to: to_pos,
            section_changed,
        };
        if self.store.journal.is_open() {
            let (undo_from, undo_to) = match moved {
                Some((from, to)) => (Some(from), Some(to)),
                None => (None, None),
            };
            self.store.journal.push_inverse(Inverse::Moved {
                at,
                from_pos,
                from_seat: undo_from,
                to_seat: undo_to,
            });
            self.store.notices.push_staged(notice);
        } else {
            self.store.notices.push_released(notice);
        }
        moved
    }

    fn set_ticking(&mut self, o: O, on: bool) -> bool {
        self.store.journal.flush_pending_tag_undo();
        let changed = if on {
            let added = self.store.tick_list.add(o);
            if added && self.store.journal.is_open() {
                self.store
                    .journal
                    .push_inverse(Inverse::Ticking { o, was: None });
            }
            added
        } else {
            let removed = self.store.tick_list.remove(o);
            if let Some(idx) = removed
                && self.store.journal.is_open()
            {
                self.store
                    .journal
                    .push_inverse(Inverse::Ticking { o, was: Some(idx) });
            }
            removed.is_some()
        };
        if changed {
            self.store
                .observe(o, ChangeDomain::StoreFlags, ChangeReason::FlagsWrite);
            let notice = Notice::Ticking { at: o, active: on };
            if self.store.journal.is_open() {
                self.store.notices.push_staged(notice);
            } else {
                self.store.notices.push_released(notice);
            }
        }
        changed
    }

    fn start_riding(
        &mut self,
        rider: O,
        vehicle: O,
        force: bool,
        rules: &dyn RideRules<O>,
    ) -> Result<(), RideRefusal> {
        self.store.journal.flush_pending_tag_undo();
        let undo = self
            .store
            .riding
            .start_riding(rider, vehicle, force, rules)?;
        self.store.observe_riding();
        let notice = Notice::Rode {
            rider,
            vehicle: Some(vehicle),
        };
        if self.store.journal.is_open() {
            self.store.journal.record_rode(undo);
            self.store.notices.push_staged(notice);
        } else {
            self.store.notices.push_released(notice);
        }
        Ok(())
    }

    fn stop_riding(&mut self, rider: O) -> bool {
        self.store.journal.flush_pending_tag_undo();
        let Some(undo) = self.store.riding.stop_riding(rider) else {
            return false;
        };
        self.store.observe_riding();
        let notice = Notice::Rode {
            rider,
            vehicle: None,
        };
        if self.store.journal.is_open() {
            self.store.journal.record_rode(undo);
            self.store.notices.push_staged(notice);
        } else {
            self.store.notices.push_released(notice);
        }
        true
    }

    fn eject_passengers(&mut self, vehicle: O) -> usize {
        self.store.journal.flush_pending_tag_undo();
        let undos = self.store.riding.eject_passengers(vehicle);
        self.store.observe_riding();
        let count = undos.len();
        for undo in undos {
            let notice = Notice::Rode {
                rider: undo.rider,
                vehicle: None,
            };
            if self.store.journal.is_open() {
                self.store.journal.record_rode(undo);
                self.store.notices.push_staged(notice);
            } else {
                self.store.notices.push_released(notice);
            }
        }
        count
    }

    fn latch_jump(&mut self, vehicle: O, power: u8) -> bool {
        self.store.journal.flush_pending_tag_undo();
        let was = self.store.riding.ride_state_raw(vehicle);
        if !self.store.riding.latch_jump(vehicle, power) {
            return false;
        }
        self.store.observe_riding();
        if self.store.journal.is_open() {
            self.store.journal.record_ride_state(vehicle, was);
        }
        true
    }

    fn take_jump(&mut self, vehicle: O) -> Option<u8> {
        self.store.journal.flush_pending_tag_undo();
        let was = self.store.riding.ride_state_raw(vehicle);
        let power = self.store.riding.take_jump(vehicle);
        self.store.observe_riding();
        let power = power?;
        if self.store.journal.is_open() {
            self.store.journal.record_ride_state(vehicle, was);
        }
        Some(power)
    }

    fn tags(&mut self, o: O) -> Option<LiveTagsMut<'_>> {
        self.store.tags_inner(o)
    }

    fn synced(&mut self, o: O) -> Option<SyncedMut<'_, O>> {
        self.store.synced_inner(o)
    }

    fn tracking(&mut self) -> TrackingView<'_, PlayerBody> {
        self.store.tracking_inner()
    }

    #[inline]
    fn base(&self, key: EntityKey) -> Option<&EntityBase> {
        let base = self.store.bases.get(key)?;
        (!base.is_removed()).then_some(base)
    }

    #[inline]
    fn cold(&self, key: EntityKey) -> Option<&ColdBase> {
        if !self.store.bases.get(key).is_some_and(|b| !b.is_removed()) {
            return None;
        }
        self.store.cold.get(key)
    }

    #[inline]
    fn body(&self, key: EntityKey) -> Option<&FamilyBody> {
        if !self.store.bases.get(key).is_some_and(|b| !b.is_removed()) {
            return None;
        }
        self.store.bodies.get(key)
    }

    #[inline]
    fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.store.runtime(key)
    }

    #[inline]
    fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.store.sync(key)
    }

    #[inline]
    fn life(&self, key: EntityKey) -> Option<u16> {
        self.store.life(key)
    }

    #[inline]
    fn raw(&self, key: EntityKey) -> Option<&Tag> {
        self.store.raw(key)
    }

    #[inline]
    fn part(&self, id: EntityId) -> Option<&DragonPartBox> {
        self.store.part(id)
    }

    #[inline]
    fn parts_of(&self, key: EntityKey) -> impl Iterator<Item = &DragonPartBox> + '_ {
        self.store.parts_of(key)
    }

    fn request_sync(&mut self, key: EntityKey, bits: SyncBits) -> bool {
        self.store.journal.flush_pending_tag_undo();
        if !self.store.is_live(key) {
            return false;
        }
        let Some(&was) = self.store.runtime.get(key) else {
            return false;
        };
        let next = was.sync.union(bits);
        if next == was.sync {
            return true;
        }
        if self.store.journal.is_open() {
            self.store.journal.record_runtime(key, was);
        }
        if let Some(slot) = self.store.runtime.get_mut(key) {
            slot.sync = next;
        }
        true
    }

    fn set_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        let bits = bits & !RuntimeBits::RAW_PRESENT;
        self.store.journal.flush_pending_tag_undo();
        let Some(&was) = self.store.runtime.get(key) else {
            return false;
        };
        let next = was.life | bits;
        if next == was.life {
            return true;
        }
        if self.store.journal.is_open() {
            self.store.journal.record_runtime(key, was);
        }
        if let Some(slot) = self.store.runtime.get_mut(key) {
            slot.life = next;
        }
        true
    }

    fn clear_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        let bits = bits & !RuntimeBits::RAW_PRESENT;
        self.store.journal.flush_pending_tag_undo();
        let Some(&was) = self.store.runtime.get(key) else {
            return false;
        };
        let next = was.life & !bits;
        if next == was.life {
            return true;
        }
        if self.store.journal.is_open() {
            self.store.journal.record_runtime(key, was);
        }
        if let Some(slot) = self.store.runtime.get_mut(key) {
            slot.life = next;
        }
        true
    }

    fn capture_raw_undo(&mut self, key: EntityKey, was_runtime: RuntimeBits) {
        if !self.store.journal.is_open() {
            return;
        }
        self.store.journal.record_runtime(key, was_runtime);
        if !self
            .store
            .journal
            .is_captured_in_current(CaptureKey::UnknownNbt { key })
        {
            let was_nbt = self
                .store
                .cold
                .get(key)
                .map(|cold| cold.unknown_nbt.clone())
                .unwrap_or_default();
            self.store.journal.record_unknown_nbt(key, was_nbt);
        }
    }

    fn write_raw_slot(&mut self, key: EntityKey, had_raw: bool, value: Option<Tag>) {
        match value {
            Some(tag) => {
                if let Some(cold) = self.store.cold.get_mut(key) {
                    cold.unknown_nbt.clear();
                    cold.unknown_nbt.push((String::new(), tag));
                }
                if let Some(runtime) = self.store.runtime.get_mut(key) {
                    runtime.life |= RuntimeBits::RAW_PRESENT;
                }
            }
            None => {
                if had_raw && let Some(cold) = self.store.cold.get_mut(key) {
                    cold.unknown_nbt.clear();
                }
                if let Some(runtime) = self.store.runtime.get_mut(key) {
                    runtime.life &= !RuntimeBits::RAW_PRESENT;
                }
            }
        }
    }

    fn replace_raw(&mut self, key: EntityKey, value: Option<Tag>) -> Option<Tag> {
        self.store.journal.flush_pending_tag_undo();
        let was_runtime = *self.store.runtime.get(key)?;
        self.store.cold.get(key)?;
        let had_raw = was_runtime.has_life(RuntimeBits::RAW_PRESENT);
        if !had_raw && value.is_none() {
            return None;
        }
        self.capture_raw_undo(key, was_runtime);
        let prev = if had_raw {
            self.store
                .cold
                .get_mut(key)
                .and_then(|cold| cold.unknown_nbt.drain(..).next().map(|(_, tag)| tag))
        } else {
            None
        };
        self.write_raw_slot(key, had_raw, value);
        self.store.observe(
            O::from_entity_key(key),
            ChangeDomain::StoreBase,
            ChangeReason::BaseWrite,
        );
        prev
    }

    fn mutate_raw<R>(
        &mut self,
        key: EntityKey,
        f: impl FnOnce(&mut Option<Tag>) -> R,
    ) -> Option<R> {
        self.store.journal.flush_pending_tag_undo();
        let was_runtime = *self.store.runtime.get(key)?;
        let had_raw = was_runtime.has_life(RuntimeBits::RAW_PRESENT);
        let mut slot = if had_raw {
            self.store
                .cold
                .get(key)?
                .unknown_nbt
                .first()
                .map(|(_, tag)| tag.clone())
        } else {
            self.store.cold.get(key)?;
            None
        };
        let result = f(&mut slot);
        if !had_raw && slot.is_none() {
            return Some(result);
        }
        self.capture_raw_undo(key, was_runtime);
        self.write_raw_slot(key, had_raw, slot);
        self.store.observe(
            O::from_entity_key(key),
            ChangeDomain::StoreBase,
            ChangeReason::BaseWrite,
        );
        Some(result)
    }

    fn body_live(&mut self, key: EntityKey) -> Option<LiveBodyMut<'_, O>> {
        self.store.body_live_inner(key)
    }

    fn body_pair_live(
        &mut self,
        a: EntityKey,
        b: EntityKey,
    ) -> Option<(LiveBodyMut<'_, O>, LiveBodyMut<'_, O>)> {
        self.store.body_pair_live_inner(a, b)
    }

    fn turn_view(
        &mut self,
        actor: EntityKey,
    ) -> Option<(LiveActorMut<'_, O>, StoreQueryView<'_, O>)> {
        self.store.turn_view_inner(actor)
    }

    fn synced_base(&self, key: EntityKey) -> Option<&SyncedBase> {
        self.store.bases.get(key).map(EntityBase::synced)
    }

    fn is_synced_captured(&mut self, at: O, slot: u8) -> bool {
        self.store
            .journal
            .is_captured_in_current(CaptureKey::Synced { at, slot })
    }

    fn record_synced_inverse(
        &mut self,
        at: O,
        slot: u8,
        was: SyncedSnapshotValue,
        was_dirty: bool,
    ) -> bool {
        self.store.journal.record_synced(at, slot, was, was_dirty)
    }

    fn record_derived_inverse(&mut self, at: O, undo: DerivedUndo) {
        self.store.journal.record_derived(at, undo);
    }

    fn record_rode_inverse(&mut self, undo: RideUndo<O>) {
        self.store.journal.record_rode(undo);
    }

    fn record_tracker_undo(&mut self, undo: TrackerUndo<PlayerBody>) {
        self.store.journal.record_tracker(undo);
    }

    fn emit_track_output(&mut self, output: TrackOutput) {
        self.store.journal.emit_track_output(output);
    }

    fn push_notice(&mut self, notice: Notice<O>) {
        if self.store.journal.is_open() {
            self.store.notices.push_staged(notice);
        } else {
            self.store.notices.push_released(notice);
        }
    }

    fn set_bounds(
        &mut self,
        at: O,
        width: f32,
        height: f32,
        eye_height: f32,
        new_aabb: Aabb,
    ) -> Option<Aabb> {
        let key = at.entity_key()?;
        let prev = self.store.bounds.insert(key, new_aabb);
        if prev != Some(new_aabb) {
            self.store
                .observe(at, ChangeDomain::StoreBounds, ChangeReason::BoundsOrSection);
        }
        if self.store.journal.is_open()
            && let Some(aabb) = prev
        {
            self.store.journal.record_derived(
                at,
                DerivedUndo::Bounds {
                    width,
                    height,
                    eye_height,
                    aabb,
                },
            );
        }
        prev
    }

    fn flush(&mut self) {
        self.store.journal.flush_pending_tag_undo();
    }
}

impl<O: OccupantKey, A: MembershipAuthority<O>> Drop for EditCore<'_, O, A> {
    fn drop(&mut self) {
        self.store.journal.flush_pending_tag_undo();
        while self.opened_scopes > 0 {
            let (_, pin) = self.store.abort_scope_with(&mut self.authority);
            drop(pin);
            self.opened_scopes -= 1;
        }
    }
}

/// Client-only local membership edit capability sharing `EditCore` with `ServerEdit`.
pub struct ClientEdit<'a> {
    core: EditCore<'a, ClientOccupant, ClientMembership>,
}

impl ClientEdit<'_> {
    #[inline]
    pub fn view(&self) -> StoreView<'_, ClientOccupant> {
        self.core.view()
    }

    #[inline]
    pub const fn lifetime(&self) -> LevelLifetime {
        self.core.lifetime()
    }

    #[inline]
    pub fn is_journal_open(&self) -> bool {
        self.core.is_journal_open()
    }

    #[inline]
    pub fn journal_depth(&self) -> usize {
        self.core.journal_depth()
    }

    pub fn begin_scope_pinned(&mut self, pin: LevelPin) -> usize {
        let depth = self.core.store.begin_scope_pinned(pin);
        self.core.opened_scopes += 1;
        depth
    }

    pub fn nested(&mut self) -> ClientEdit<'_> {
        self.core.store.begin_nested_scope();
        ClientEdit {
            core: EditCore {
                store: self.core.store,
                authority: ClientMembership,
                opened_scopes: 1,
            },
        }
    }

    pub fn commit_scope(&mut self) -> Option<CommitOutcome> {
        let (outcome, pin) = self.core.commit_scope_keep_pin()?;
        drop(pin);
        Some(outcome)
    }

    pub fn commit(mut self) -> Option<CommitOutcome> {
        self.commit_scope()
    }

    pub fn abort_scope(&mut self) -> bool {
        let (ok, pin) = self.core.abort_scope_keep_pin();
        drop(pin);
        ok
    }

    pub fn abort(mut self) -> bool {
        self.abort_scope()
    }

    pub fn spawn(
        &mut self,
        base: EntityBase,
        cold: ColdBase,
        bounds: Aabb,
        ticking: bool,
    ) -> Result<EntityKey, DirectoryClash> {
        let body = FamilyBody::for_kind(base.kind);
        self.spawn_with_body(base, cold, bounds, body, ticking)
    }

    pub fn spawn_with_body(
        &mut self,
        base: EntityBase,
        cold: ColdBase,
        bounds: Aabb,
        body: FamilyBody,
        ticking: bool,
    ) -> Result<EntityKey, DirectoryClash> {
        self.core.store.journal.flush_pending_tag_undo();
        let key = self.core.store.insert_columns(base, cold, bounds, body);
        self.core.store.seat_and_announce_spawn(
            ClientOccupant(key),
            key,
            ticking,
            None,
            Vec::new(),
        );
        Ok(key)
    }

    pub fn remove(&mut self, key: EntityKey, reason: RemovalReason) -> Option<RemovedEntity> {
        self.core.remove(key, reason)
    }

    pub fn remove_with_persistence(
        &mut self,
        key: EntityKey,
        reason: RemovalReason,
        persistent: bool,
    ) -> Option<RemovedEntity> {
        self.core.remove_with_persistence(key, reason, persistent)
    }

    pub fn set_position(&mut self, at: ClientOccupant, to: Vec3) -> MoveOutcome {
        self.core.set_position(at, to)
    }

    pub fn move_entity(&mut self, at: ClientOccupant, gate: &MoveGate) -> MoveOutcome {
        self.core.move_entity(at, gate)
    }

    pub fn move_occupant_section(
        &mut self,
        at: ClientOccupant,
        from_pos: Vec3,
        to_pos: Vec3,
    ) -> Option<(SectionSeat, SectionSeat)> {
        self.core.move_occupant_section(at, from_pos, to_pos)
    }

    pub fn set_ticking(&mut self, o: ClientOccupant, on: bool) -> bool {
        self.core.set_ticking(o, on)
    }

    pub fn start_riding(
        &mut self,
        rider: ClientOccupant,
        vehicle: ClientOccupant,
        force: bool,
        rules: &dyn RideRules<ClientOccupant>,
    ) -> Result<(), RideRefusal> {
        self.core.start_riding(rider, vehicle, force, rules)
    }

    pub fn stop_riding(&mut self, rider: ClientOccupant) -> bool {
        self.core.stop_riding(rider)
    }

    pub fn eject_passengers(&mut self, vehicle: ClientOccupant) -> usize {
        self.core.eject_passengers(vehicle)
    }

    pub fn latch_jump(&mut self, vehicle: ClientOccupant, power: u8) -> bool {
        self.core.latch_jump(vehicle, power)
    }

    pub fn take_jump(&mut self, vehicle: ClientOccupant) -> Option<u8> {
        self.core.take_jump(vehicle)
    }

    pub fn tags(&mut self, o: ClientOccupant) -> Option<LiveTagsMut<'_>> {
        self.core.tags(o)
    }

    pub fn synced(&mut self, o: ClientOccupant) -> Option<SyncedMut<'_, ClientOccupant>> {
        self.core.synced(o)
    }

    pub fn tracking(&mut self) -> TrackingView<'_, PlayerBody> {
        self.core.tracking()
    }

    #[inline]
    pub fn base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.core.base(key)
    }

    #[inline]
    pub fn cold(&self, key: EntityKey) -> Option<&ColdBase> {
        self.core.cold(key)
    }

    #[inline]
    pub fn body(&self, key: EntityKey) -> Option<&FamilyBody> {
        self.core.body(key)
    }

    #[inline]
    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.core.runtime(key)
    }

    #[inline]
    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.core.sync(key)
    }

    #[inline]
    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.core.life(key)
    }

    #[inline]
    pub fn raw(&self, key: EntityKey) -> Option<&Tag> {
        self.core.raw(key)
    }

    #[inline]
    pub fn part(&self, id: EntityId) -> Option<&DragonPartBox> {
        self.core.part(id)
    }

    #[inline]
    pub fn parts_of(&self, key: EntityKey) -> impl Iterator<Item = &DragonPartBox> + '_ {
        self.core.parts_of(key)
    }

    pub fn set_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        self.core.set_life_bits(key, bits)
    }

    pub fn clear_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        self.core.clear_life_bits(key, bits)
    }

    pub fn replace_raw(&mut self, key: EntityKey, value: Option<Tag>) -> Option<Tag> {
        self.core.replace_raw(key, value)
    }

    pub fn mutate_raw<R>(
        &mut self,
        key: EntityKey,
        f: impl FnOnce(&mut Option<Tag>) -> R,
    ) -> Option<R> {
        self.core.mutate_raw(key, f)
    }

    pub fn body_live(&mut self, key: EntityKey) -> Option<LiveBodyMut<'_, ClientOccupant>> {
        self.core.body_live(key)
    }

    pub fn body_pair_live(
        &mut self,
        a: EntityKey,
        b: EntityKey,
    ) -> Option<(
        LiveBodyMut<'_, ClientOccupant>,
        LiveBodyMut<'_, ClientOccupant>,
    )> {
        self.core.body_pair_live(a, b)
    }

    pub fn turn_view(
        &mut self,
        actor: EntityKey,
    ) -> Option<(
        LiveActorMut<'_, ClientOccupant>,
        StoreQueryView<'_, ClientOccupant>,
    )> {
        self.core.turn_view(actor)
    }

    pub fn set_bounds(
        &mut self,
        at: ClientOccupant,
        width: f32,
        height: f32,
        eye_height: f32,
        new_aabb: Aabb,
    ) -> Option<Aabb> {
        self.core
            .set_bounds(at, width, height, eye_height, new_aabb)
    }

    pub fn flush(&mut self) {
        self.core.flush();
    }
}

/// Sole pinned server membership authority holding `&mut ServerDirectory` across every mutation and unwind.
pub struct ServerEdit<'a> {
    core: EditCore<'a, ServerOccupant, ServerMembership<'a>>,
    pin: Option<LevelPin>,
    root_depth: usize,
}

impl<'a> ServerEdit<'a> {
    pub fn open(
        store: &'a mut EntityStore<ServerOccupant>,
        directory: &'a mut ServerDirectory,
        pin: LevelPin,
    ) -> Self {
        store.edit_server(directory, pin)
    }

    #[inline]
    pub fn view(&self) -> StoreView<'_, ServerOccupant> {
        self.core.view()
    }

    #[inline]
    pub fn store(&self) -> &EntityStore<ServerOccupant> {
        self.core.store
    }

    #[inline]
    pub fn needs_compact(&self) -> bool {
        self.core.store.needs_compact()
    }

    pub fn compact(&mut self) -> Result<CompactionReport, BarrierActive> {
        self.core.store.compact()
    }

    #[inline]
    pub fn directory(&self) -> &ServerDirectory {
        self.core.authority.directory
    }

    #[inline]
    pub const fn lifetime(&self) -> LevelLifetime {
        self.core.lifetime()
    }

    #[inline]
    pub fn is_journal_open(&self) -> bool {
        self.core.is_journal_open()
    }

    #[inline]
    pub fn journal_depth(&self) -> usize {
        self.core.journal_depth()
    }

    /// Opens a root scope (moving a direct edit's pin into the journal) or a nested scope when one is open.
    pub fn begin_scope(&mut self) -> usize {
        let depth = if self.core.store.journal.is_open() {
            self.core.store.begin_nested_scope()
        } else {
            let pin = self.pin.take().expect("direct server edit holds level pin");
            self.core.store.begin_scope_pinned(pin)
        };
        self.core.opened_scopes += 1;
        depth
    }

    pub fn nested(&mut self) -> ServerEdit<'_> {
        self.core.store.begin_nested_scope();
        ServerEdit {
            core: EditCore {
                store: self.core.store,
                authority: ServerMembership {
                    directory: self.core.authority.directory,
                    level: self.core.authority.level,
                },
                opened_scopes: 1,
            },
            pin: None,
            root_depth: 1,
        }
    }

    /// Settles one nested scope while keeping the edit's root scope and level pin held for the full borrow.
    pub fn commit_scope(&mut self) -> Option<CommitOutcome> {
        if self.core.opened_scopes <= self.root_depth {
            return None;
        }
        let (outcome, released_pin) = self.core.commit_scope_keep_pin()?;
        if let Some(pin) = released_pin {
            self.pin = Some(pin);
        }
        Some(outcome)
    }

    /// Consumes this edit, settling its active scope and releasing its level pin on return.
    pub fn commit(mut self) -> Option<CommitOutcome> {
        let (outcome, released_pin) = self.core.commit_scope_keep_pin()?;
        drop(released_pin);
        Some(outcome)
    }

    /// Aborts one nested scope while keeping the edit's root scope and level pin held for the full borrow.
    pub fn abort_scope(&mut self) -> bool {
        if self.core.opened_scopes <= self.root_depth {
            return false;
        }
        let (ok, released_pin) = self.core.abort_scope_keep_pin();
        if let Some(pin) = released_pin {
            self.pin = Some(pin);
        }
        ok
    }

    /// Consumes this edit, aborting its active scope and releasing its level pin on return.
    pub fn abort(mut self) -> bool {
        let (ok, released_pin) = self.core.abort_scope_keep_pin();
        drop(released_pin);
        ok
    }

    pub fn spawn(
        &mut self,
        base: EntityBase,
        cold: ColdBase,
        bounds: Aabb,
        ticking: bool,
    ) -> Result<EntityKey, ServerClash> {
        let body = FamilyBody::for_kind(base.kind);
        self.spawn_with_body_and_parts(base, cold, bounds, body, &[], ticking)
    }

    pub fn spawn_with_body(
        &mut self,
        base: EntityBase,
        cold: ColdBase,
        bounds: Aabb,
        body: FamilyBody,
        ticking: bool,
    ) -> Result<EntityKey, ServerClash> {
        self.spawn_with_body_and_parts(base, cold, bounds, body, &[], ticking)
    }

    /// Spawns an entity and any dragon part routes atomically across the store and `ServerDirectory`.
    pub fn spawn_with_body_and_parts(
        &mut self,
        base: EntityBase,
        mut cold: ColdBase,
        bounds: Aabb,
        body: FamilyBody,
        part_ids: &[EntityId],
        ticking: bool,
    ) -> Result<EntityKey, ServerClash> {
        // A server mob, mannequin or dragon owns its one random on its body.
        if matches!(
            body,
            FamilyBody::Mob(_) | FamilyBody::Mannequin(_) | FamilyBody::Dragon(_)
        ) {
            cold.random = None;
        }
        let store = &mut *self.core.store;
        let authority = &mut self.core.authority;
        store.journal.flush_pending_tag_undo();
        let level = authority.level;
        let id = base.id;
        let uuid = base.uuid_u128();
        let pos = base.position();
        if part_ids.len() > usize::from(u8::MAX) + 1 {
            return Err(ServerClash::TooManyParts);
        }
        for (index, &part_id) in part_ids.iter().enumerate() {
            if part_id == id || part_ids[..index].contains(&part_id) {
                return Err(ServerClash::DuplicateId(part_id));
            }
        }
        if let Some(target) = store.resolve_reserved_in(level, id) {
            return Err(match target {
                ServerTarget::Entity(entry) => ServerClash::Id(entry),
                ServerTarget::Part(alias) => ServerClash::Part(alias),
            });
        }
        if let Some(held) = store.directory.by_uuid(uuid) {
            return Err(ServerClash::Uuid(held));
        }
        for &part_id in part_ids {
            if let Some(target) = store.resolve_reserved_in(level, part_id) {
                return Err(match target {
                    ServerTarget::Entity(entry) => ServerClash::Id(entry),
                    ServerTarget::Part(alias) => ServerClash::Part(alias),
                });
            }
        }
        let reservation = match authority.directory.reserve_group(level, id, part_ids) {
            Ok(reservation) => reservation,
            Err(clash) => return Err(classify_route_clash(store, level, clash)),
        };
        let key = store.insert_columns(base, cold, bounds, body);
        let o = ServerOccupant::Entity(key);
        let row = DirectoryRow { id, uuid, at: o };
        if let Err(clash) = store.directory.insert(row) {
            store.remove_columns_unseated(key);
            return Err(directory_clash_to_server_clash(level, clash));
        }
        if !part_ids.is_empty() {
            let at_spawn = Aabb::new(pos, pos);
            store
                .dragon_parts
                .extend(
                    (0u8..=u8::MAX)
                        .zip(part_ids.iter().copied())
                        .map(|(part, part_id)| DragonPartBox {
                            dragon: key,
                            dragon_id: id,
                            part_id,
                            part,
                            bounds: at_spawn,
                        }),
                );
        }
        store.seat_and_announce_spawn(o, key, ticking, Some(row), part_ids.to_vec());
        reservation.commit();
        Ok(key)
    }

    pub fn remove(&mut self, key: EntityKey, reason: RemovalReason) -> Option<RemovedEntity> {
        self.core.remove(key, reason)
    }

    pub fn remove_with_persistence(
        &mut self,
        key: EntityKey,
        reason: RemovalReason,
        persistent: bool,
    ) -> Option<RemovedEntity> {
        self.core.remove_with_persistence(key, reason, persistent)
    }

    pub fn set_position(&mut self, at: ServerOccupant, to: Vec3) -> MoveOutcome {
        self.core.set_position(at, to)
    }

    pub fn move_entity(&mut self, at: ServerOccupant, gate: &MoveGate) -> MoveOutcome {
        self.core.move_entity(at, gate)
    }

    pub fn move_occupant_section(
        &mut self,
        at: ServerOccupant,
        from_pos: Vec3,
        to_pos: Vec3,
    ) -> Option<(SectionSeat, SectionSeat)> {
        self.core.move_occupant_section(at, from_pos, to_pos)
    }

    pub fn set_ticking(&mut self, o: ServerOccupant, on: bool) -> bool {
        self.core.set_ticking(o, on)
    }

    pub fn start_riding(
        &mut self,
        rider: ServerOccupant,
        vehicle: ServerOccupant,
        force: bool,
        rules: &dyn RideRules<ServerOccupant>,
    ) -> Result<(), RideRefusal> {
        self.core.start_riding(rider, vehicle, force, rules)
    }

    pub fn stop_riding(&mut self, rider: ServerOccupant) -> bool {
        self.core.stop_riding(rider)
    }

    pub fn eject_passengers(&mut self, vehicle: ServerOccupant) -> usize {
        self.core.eject_passengers(vehicle)
    }

    pub fn latch_jump(&mut self, vehicle: ServerOccupant, power: u8) -> bool {
        self.core.latch_jump(vehicle, power)
    }

    pub fn take_jump(&mut self, vehicle: ServerOccupant) -> Option<u8> {
        self.core.take_jump(vehicle)
    }

    pub fn tags(&mut self, o: ServerOccupant) -> Option<LiveTagsMut<'_>> {
        self.core.tags(o)
    }

    pub fn synced(&mut self, o: ServerOccupant) -> Option<SyncedMut<'_, ServerOccupant>> {
        self.core.synced(o)
    }

    /// Reads and clears non-display `EFFECT_LATCH_*` bits on `at`, preserving display latches and recording undo if scoped.
    pub fn take_effect_latches(&mut self, at: ServerOccupant) -> u32 {
        self.core.store.take_effect_latches(at)
    }

    pub fn tracking(&mut self) -> TrackingView<'_, PlayerBody> {
        self.core.tracking()
    }

    #[inline]
    pub fn base(&self, key: EntityKey) -> Option<&EntityBase> {
        self.core.base(key)
    }

    #[inline]
    pub fn cold(&self, key: EntityKey) -> Option<&ColdBase> {
        self.core.cold(key)
    }

    #[inline]
    pub fn body(&self, key: EntityKey) -> Option<&FamilyBody> {
        self.core.body(key)
    }

    #[inline]
    pub fn runtime(&self, key: EntityKey) -> Option<RuntimeBits> {
        self.core.runtime(key)
    }

    #[inline]
    pub fn sync(&self, key: EntityKey) -> Option<SyncBits> {
        self.core.sync(key)
    }

    #[inline]
    pub fn life(&self, key: EntityKey) -> Option<u16> {
        self.core.life(key)
    }

    #[inline]
    pub fn raw(&self, key: EntityKey) -> Option<&Tag> {
        self.core.raw(key)
    }

    #[inline]
    pub fn part(&self, id: EntityId) -> Option<&DragonPartBox> {
        self.core.part(id)
    }

    #[inline]
    pub fn parts_of(&self, key: EntityKey) -> impl Iterator<Item = &DragonPartBox> + '_ {
        self.core.parts_of(key)
    }

    #[inline]
    pub fn resolve_in(&self, level: LevelInstance, id: EntityId) -> Option<ServerTarget> {
        self.core.store.resolve_in(level, id)
    }

    #[inline]
    pub fn player_directory_row(&self, body: PlayerBody) -> Option<DirectoryRow> {
        self.core.store.player_directory_row(body)
    }

    pub fn request_sync(&mut self, key: EntityKey, bits: SyncBits) -> bool {
        self.core.request_sync(key, bits)
    }

    pub fn set_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        self.core.set_life_bits(key, bits)
    }

    pub fn clear_life_bits(&mut self, key: EntityKey, bits: u16) -> bool {
        self.core.clear_life_bits(key, bits)
    }

    pub fn replace_raw(&mut self, key: EntityKey, value: Option<Tag>) -> Option<Tag> {
        self.core.replace_raw(key, value)
    }

    pub fn mutate_raw<R>(
        &mut self,
        key: EntityKey,
        f: impl FnOnce(&mut Option<Tag>) -> R,
    ) -> Option<R> {
        self.core.mutate_raw(key, f)
    }

    /// Moves one live dragon part's box (vanilla `EnderDragon.tickPart`); false when the dragon is gone or lacks that part.
    pub fn set_dragon_part_bounds(&mut self, dragon: EntityKey, part: u8, bounds: Aabb) -> bool {
        let store = &mut *self.core.store;
        store.journal.flush_pending_tag_undo();
        if !store.is_live(dragon) {
            return false;
        }
        let Some(entry) = store
            .dragon_parts
            .iter_mut()
            .find(|p| p.dragon == dragon && p.part == part)
        else {
            return false;
        };
        let was = std::mem::replace(&mut entry.bounds, bounds);
        let changed = !aabb_bits_eq(was, bounds);
        if changed {
            store.observe(
                ServerOccupant::Entity(dragon),
                ChangeDomain::StoreBounds,
                ChangeReason::BoundsOrSection,
            );
        }
        if store.journal.is_open() && changed {
            store.journal.record_derived(
                ServerOccupant::Entity(dragon),
                DerivedUndo::DragonPartBounds { part, aabb: was },
            );
        }
        true
    }

    pub fn body_live(&mut self, key: EntityKey) -> Option<LiveBodyMut<'_, ServerOccupant>> {
        self.core.body_live(key)
    }

    pub fn body_pair_live(
        &mut self,
        a: EntityKey,
        b: EntityKey,
    ) -> Option<(
        LiveBodyMut<'_, ServerOccupant>,
        LiveBodyMut<'_, ServerOccupant>,
    )> {
        self.core.body_pair_live(a, b)
    }

    pub fn turn_view(
        &mut self,
        actor: EntityKey,
    ) -> Option<(
        LiveActorMut<'_, ServerOccupant>,
        StoreQueryView<'_, ServerOccupant>,
    )> {
        self.core.turn_view(actor)
    }

    /// `Entity.setRemainingFireTicks` through the journal; false for a player or a gone entity.
    pub fn set_fire_ticks(&mut self, at: ServerOccupant, ticks: i32) -> bool {
        let Some((mut actor, _)) = at.entity_key().and_then(|key| self.turn_view(key)) else {
            return false;
        };
        actor.set_fire_ticks(ticks);
        true
    }

    pub fn player_turn_view(
        &mut self,
        body: PlayerBody,
    ) -> Option<(
        LivePlayerMut<'_, ServerOccupant>,
        StoreQueryView<'_, ServerOccupant>,
    )> {
        self.core.store.player_turn_view_inner(body)
    }

    pub fn player_body(&self, body: PlayerBody) -> Option<&PlayerSyncedBody> {
        self.core.store.players.get(body)
    }

    pub fn player_live(&mut self, body: PlayerBody) -> Option<LivePlayerMut<'_, ServerOccupant>> {
        self.core.store.player_live_inner(body)
    }

    /// Resolves the record's bound body onto its inline K4 state for this edit's scope; none when the body is not admitted.
    pub fn record_player<'e>(
        &'e mut self,
        bound: &'e mut BoundPlayerBody<'_>,
    ) -> Option<RecordPlayerMut<'e>> {
        self.core.store.journal.flush_pending_tag_undo();
        let player = bound.player;
        if !self.core.store.players.contains(player) {
            return None;
        }
        Some(RecordPlayerMut {
            player,
            entity: &mut *bound.entity,
            tag_snapshot: None,
        })
    }

    /// Runs `f` on the bound record's synced slots: `PlayerEntity` is the live writer, mirrored and journaled on the store when admitted.
    pub fn with_synced_bound_player<R>(
        &mut self,
        bound: &mut BoundPlayerBody<'_>,
        f: impl FnOnce(SyncedMut<'_, ServerOccupant>) -> R,
    ) -> Option<R> {
        let store = &mut *self.core.store;
        store.journal.flush_pending_tag_undo();
        let at = ServerOccupant::Player(bound.player);
        let mut host = BoundPlayerSyncedHost { store, bound };
        let synced = SyncedMut::new(&mut host, at)?;
        Some(f(synced))
    }

    /// Admits one unpublished player body; refuses duplicate identity and journals admission when scoped.
    pub fn register_player_body(
        &mut self,
        body: PlayerBody,
        state: PlayerSyncedBody,
    ) -> Result<(), PlayerBodyError> {
        self.core.store.journal.flush_pending_tag_undo();
        self.core.store.players.insert_new(body, state)?;
        self.core.store.observe(
            ServerOccupant::Player(body),
            ChangeDomain::StoreMembership,
            ChangeReason::Insert,
        );
        if self.core.store.journal.is_open() {
            self.core
                .store
                .journal
                .push_inverse(Inverse::PlayerBodyRegistered { body });
        }
        Ok(())
    }

    /// Binds one player's wire id and UUID atomically across the shard `EntityDirectory` and shared `ServerDirectory`.
    pub fn bind_player_directory(
        &mut self,
        body: PlayerBody,
        id: EntityId,
        uuid: u128,
    ) -> Result<(), ServerClash> {
        let store = &mut *self.core.store;
        let authority = &mut self.core.authority;
        let level = authority.level;
        store.journal.flush_pending_tag_undo();
        if store.players.get(body).is_none() {
            return Err(ServerClash::PlayerAbsent);
        }
        if let Some(&existing) = store.player_directory.get(&body) {
            return Err(ServerClash::Id(DirectoryEntry {
                level,
                occupant: existing.at,
            }));
        }
        if let Some(target) = store.resolve_reserved_in(level, id) {
            return Err(match target {
                ServerTarget::Entity(entry) => ServerClash::Id(entry),
                ServerTarget::Part(alias) => ServerClash::Part(alias),
            });
        }
        if let Some(held) = store.directory.by_uuid(uuid) {
            return Err(ServerClash::Uuid(held));
        }
        let reservation = match authority.directory.reserve_group(level, id, &[]) {
            Ok(reservation) => reservation,
            Err(clash) => return Err(classify_route_clash(store, level, clash)),
        };
        let row = DirectoryRow {
            id,
            uuid,
            at: ServerOccupant::Player(body),
        };
        if let Err(clash) = store.directory.insert(row) {
            return Err(directory_clash_to_server_clash(level, clash));
        }
        store.player_directory.insert(body, row);
        if store.journal.is_open() {
            store
                .journal
                .push_inverse(Inverse::PlayerDirectoryBound { row });
        }
        reservation.commit();
        Ok(())
    }

    /// Releases one player's exact shard `EntityDirectory` row and shared `ServerDirectory` route, journaling restore when scoped.
    pub fn unbind_player_directory(&mut self, body: PlayerBody, id: EntityId, uuid: u128) -> bool {
        let store = &mut *self.core.store;
        let authority = &mut self.core.authority;
        store.journal.flush_pending_tag_undo();
        let row = DirectoryRow {
            id,
            uuid,
            at: ServerOccupant::Player(body),
        };
        if !store.directory.remove_exact(row) {
            return false;
        }
        authority.directory.remove_route_exact(id, authority.level);
        if store.player_directory.get(&body) == Some(&row) {
            store.player_directory.remove(&body);
        }
        if store.journal.is_open() {
            store
                .journal
                .push_inverse(Inverse::PlayerDirectoryUnbound { row });
        }
        true
    }

    /// Retires one registered player body, moving its exact prior state into the journal when scoped.
    pub fn unregister_player_body(&mut self, body: PlayerBody) -> Result<(), PlayerBodyError> {
        self.core.store.journal.flush_pending_tag_undo();
        if !self.core.store.players.contains(body) {
            return Err(PlayerBodyError::NotRegistered(body));
        }
        if let Some(row) = self.core.store.player_directory.get(&body).copied() {
            self.unbind_player_directory(body, row.id, row.uuid);
        }
        let removed = self
            .core
            .store
            .players
            .remove(body)
            .ok_or(PlayerBodyError::NotRegistered(body))?;
        self.core.store.observe(
            ServerOccupant::Player(body),
            ChangeDomain::StoreMembership,
            ChangeReason::Remove,
        );
        let tracked_id = self
            .core
            .store
            .tracker
            .iter()
            .find_map(|(id, row)| match row.key {
                TrackKey::Player(player) if player.body == body => Some(id),
                _ => None,
            });
        if let Some(id) = tracked_id {
            self.core.store.tracking_inner().retire(id);
        }
        if self.core.store.journal.is_open() {
            self.core
                .store
                .journal
                .push_inverse(Inverse::PlayerBodyUnregistered {
                    body,
                    data: Box::new(removed),
                });
        }
        Ok(())
    }

    pub fn synced_base(&self, key: EntityKey) -> Option<&SyncedBase> {
        self.core.synced_base(key)
    }

    pub fn is_synced_captured(&mut self, at: ServerOccupant, slot: u8) -> bool {
        self.core.is_synced_captured(at, slot)
    }

    pub fn record_synced_inverse(
        &mut self,
        at: ServerOccupant,
        slot: u8,
        was: SyncedSnapshotValue,
        was_dirty: bool,
    ) -> bool {
        self.core.record_synced_inverse(at, slot, was, was_dirty)
    }

    pub fn record_derived_inverse(&mut self, at: ServerOccupant, undo: DerivedUndo) {
        self.core.record_derived_inverse(at, undo);
    }

    pub fn record_rode_inverse(&mut self, undo: RideUndo<ServerOccupant>) {
        self.core.record_rode_inverse(undo);
    }

    pub fn record_tracker_undo(&mut self, undo: TrackerUndo<PlayerBody>) {
        self.core.record_tracker_undo(undo);
    }

    pub fn emit_track_output(&mut self, output: TrackOutput) {
        self.core.emit_track_output(output);
    }

    pub fn push_notice(&mut self, notice: Notice<ServerOccupant>) {
        self.core.push_notice(notice);
    }

    pub fn set_bounds(
        &mut self,
        at: ServerOccupant,
        width: f32,
        height: f32,
        eye_height: f32,
        new_aabb: Aabb,
    ) -> Option<Aabb> {
        self.core
            .set_bounds(at, width, height, eye_height, new_aabb)
    }

    pub fn flush(&mut self) {
        self.core.flush();
    }
}

/// Notices and departures moved out together by one atomic two-level `ServerTransferEdit::commit`.
#[derive(Clone, Debug, PartialEq)]
pub struct TransferCommitEffects {
    pub source_notices: Vec<Notice<ServerOccupant>>,
    pub dest_notices: Vec<Notice<ServerOccupant>>,
    pub departures: Vec<DepartureEvent>,
}

/// Atomic two-level transfer edit holding pinned root scopes on both stores over one `ServerDirectory`.
pub struct ServerTransferEdit<'a> {
    source: &'a mut EntityStore<ServerOccupant>,
    dest: &'a mut EntityStore<ServerOccupant>,
    directory: &'a mut ServerDirectory,
    opened: bool,
}

impl<'a> ServerTransferEdit<'a> {
    pub fn open(
        source: &'a mut EntityStore<ServerOccupant>,
        dest: &'a mut EntityStore<ServerOccupant>,
        directory: &'a mut ServerDirectory,
        from_pin: LevelPin,
        to_pin: LevelPin,
    ) -> Self {
        assert_ne!(
            source.instance(),
            dest.instance(),
            "transfer edit requires two distinct level instances"
        );
        assert!(
            !source.journal.is_open() && !dest.journal.is_open(),
            "transfer edit requires both stores at rest"
        );
        source.begin_scope_pinned(from_pin);
        dest.begin_scope_pinned(to_pin);
        Self {
            source,
            dest,
            directory,
            opened: true,
        }
    }

    pub fn source_edit(&mut self) -> ServerEdit<'_> {
        let level = self.source.lifetime.instance;
        ServerEdit {
            core: EditCore {
                store: self.source,
                authority: ServerMembership {
                    directory: self.directory,
                    level,
                },
                opened_scopes: 0,
            },
            pin: None,
            root_depth: 0,
        }
    }

    pub fn dest_edit(&mut self) -> ServerEdit<'_> {
        let level = self.dest.lifetime.instance;
        ServerEdit {
            core: EditCore {
                store: self.dest,
                authority: ServerMembership {
                    directory: self.directory,
                    level,
                },
                opened_scopes: 0,
            },
            pin: None,
            root_depth: 0,
        }
    }

    pub fn commit(mut self) -> TransferCommitEffects {
        self.opened = false;
        assert_eq!(
            self.source.journal.depth(),
            1,
            "transfer source must be at root scope depth"
        );
        assert_eq!(
            self.dest.journal.depth(),
            1,
            "transfer dest must be at root scope depth"
        );
        let src_frame = *self
            .source
            .journal
            .current_frame()
            .expect("transfer source root scope open");
        let source_notices = self
            .source
            .notices
            .take_staged_from(src_frame.notices_start);
        let mut departures = self.source.departures.staged().to_vec();
        self.source.departures.abort_to(src_frame.departures_mark);
        self.source
            .changes
            .tag_transfer(ChangeReason::Remove, ChangeReason::TransferOut);
        let mut src_auth = ServerMembership {
            directory: self.directory,
            level: self.source.lifetime.instance,
        };
        let (_, src_pin) = self
            .source
            .commit_scope_with(&mut src_auth)
            .expect("transfer source root scope commits");
        drop(src_pin);

        let dst_frame = *self
            .dest
            .journal
            .current_frame()
            .expect("transfer dest root scope open");
        let dest_notices = self.dest.notices.take_staged_from(dst_frame.notices_start);
        departures.extend_from_slice(self.dest.departures.staged());
        self.dest.departures.abort_to(dst_frame.departures_mark);
        self.dest
            .changes
            .tag_transfer(ChangeReason::Insert, ChangeReason::TransferIn);
        let mut dst_auth = ServerMembership {
            directory: self.directory,
            level: self.dest.lifetime.instance,
        };
        let (_, dst_pin) = self
            .dest
            .commit_scope_with(&mut dst_auth)
            .expect("transfer dest root scope commits");
        drop(dst_pin);

        TransferCommitEffects {
            source_notices,
            dest_notices,
            departures,
        }
    }
}

impl Drop for ServerTransferEdit<'_> {
    fn drop(&mut self) {
        if !self.opened {
            return;
        }
        self.opened = false;
        self.dest.journal.flush_pending_tag_undo();
        let mut dst_auth = ServerMembership {
            directory: self.directory,
            level: self.dest.lifetime.instance,
        };
        let (_, dst_pin) = self.dest.abort_scope_with(&mut dst_auth);
        drop(dst_pin);
        self.source.journal.flush_pending_tag_undo();
        let mut src_auth = ServerMembership {
            directory: self.directory,
            level: self.source.lifetime.instance,
        };
        let (_, src_pin) = self.source.abort_scope_with(&mut src_auth);
        drop(src_pin);
    }
}

#[cfg(test)]
mod family_body_coverage_tests {
    use super::*;
    use crate::store::classes_generated::{EqRule, KINDS};

    #[test]
    fn every_vanilla_kind_family_body_covers_all_declared_class_slots() {
        for spec in KINDS {
            let mut body = FamilyBody::for_kind(spec.kind);
            for slot in spec.layout.slots {
                if slot.index < 8 {
                    continue;
                }
                match slot.eq {
                    EqRule::Equals => {
                        let current = body.read_plain(slot.index).unwrap_or_else(|| {
                            panic!("{} missing plain slot {}", spec.id, slot.index)
                        });
                        assert!(
                            body.write_plain(slot.index, current).is_some(),
                            "{} failed to write plain slot {}",
                            spec.id,
                            slot.index
                        );
                    }
                    EqRule::Identity => {
                        assert!(
                            body.identified_slot(slot.index).is_some(),
                            "{} missing identity slot {}",
                            spec.id,
                            slot.index
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn unregistered_bodies_carry_their_class_hierarchy_layout() {
        for (body, class) in [
            (FamilyBody::for_unregistered(true, false), ClassId::Mob),
            (
                FamilyBody::for_unregistered(false, true),
                ClassId::ThrowableItemProjectile,
            ),
            (FamilyBody::for_unregistered(false, false), ClassId::Entity),
        ] {
            let mut hierarchy: Vec<SlotSpec> = class_lineage(class)
                .flat_map(|spec| spec.slots.iter().copied())
                .collect();
            hierarchy.sort_by_key(|slot| slot.index);
            let layout = unregistered_layout_spec(Some(&body)).layout;
            assert_eq!(layout.slots, hierarchy.as_slice(), "{class:?}");
            for slot in layout.slots.iter().filter(|slot| slot.index >= 8) {
                let held = match slot.eq {
                    EqRule::Equals => body.read_plain(slot.index).is_some(),
                    EqRule::Identity => body.identified_slot(slot.index).is_some(),
                };
                assert!(held, "{class:?} body lacks slot {}", slot.index);
            }
        }
    }

    #[test]
    fn armor_stand_bounds_refresh_only_when_size_flags_change() {
        use crate::store::{
            base::DEFAULT_MAX_AIR,
            classes_generated::ArmorStandC,
            level_lifetime::{LevelLives, LevelRegistryPin as _},
        };

        fn set_flags(edit: &mut ClientEdit<'_>, key: EntityKey, flags: i8) {
            let mut synced = edit.synced(ClientOccupant(key)).expect("live stand");
            let mut view = synced.view::<ArmorStandC>().expect("armor stand class");
            let _ = view.set(ArmorStandC::DATA_CLIENT_FLAGS, flags);
        }

        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ClientOccupant>::new(lifetime);
        let pos = Vec3::new(1.5, 64.0, 2.5);
        let held = Aabb::new(pos, pos.add_vector(Vec3::new(3.0, 3.0, 3.0)));
        let key = {
            let mut edit = store.edit();
            let id = EntityId::new(1).unwrap();
            let base = EntityBase::new(id, vt::ARMOR_STAND, [0, 0, 0, 1], pos, DEFAULT_MAX_AIR);
            edit.spawn(base, ColdBase::new(), held, true).unwrap()
        };

        set_flags(&mut store.edit(), key, 0x04 | 0x08);
        assert_eq!(store.bounds(key), Some(held));

        let small = Aabb::new(
            Vec3::new(pos.x - 0.125, pos.y, pos.z - 0.125),
            Vec3::new(pos.x + 0.125, pos.y + f64::from(0.9875_f32), pos.z + 0.125),
        );
        {
            let pin = lives.pin(lifetime).unwrap();
            let mut edit = store.edit_scoped(pin);
            set_flags(&mut edit, key, 0x04 | 0x01);
            assert_eq!(edit.view().bounds(key), Some(small));
            assert!(edit.abort());
        }
        assert_eq!(store.bounds(key), Some(held));

        set_flags(&mut store.edit(), key, 0x01);
        assert_eq!(store.bounds(key), Some(small));

        let stand_flags = |store: &EntityStore<ClientOccupant>| match store.body(key) {
            Some(FamilyBody::ArmorStand(stand)) => (stand.size_flags(), stand.bounds_flags()),
            _ => panic!("live armor stand body"),
        };
        let marker_box = Aabb::new(pos, pos);
        set_flags(&mut store.edit(), key, 0x10);
        assert_eq!(store.bounds(key), Some(marker_box));
        assert_eq!(stand_flags(&store), (16, 16));

        set_flags(&mut store.edit(), key, 0x10 | 0x01);
        assert_eq!(store.bounds(key), Some(marker_box));
        assert_eq!(stand_flags(&store), (16, 16));

        set_flags(&mut store.edit(), key, 0x01);
        assert_eq!(store.bounds(key), Some(small));
        assert_eq!(stand_flags(&store), (1, 1));
    }

    #[test]
    fn marker_armor_stand_size_flags_ignore_small() {
        for flags in [0x10, 0x10 | 0x01, 0x10 | 0x04 | 0x08] {
            let stand = ArmorStandBody::new().with_client_flags(flags);
            assert_eq!(
                (stand.size_flags(), stand.bounds_flags()),
                (16, 16),
                "{flags}"
            );
        }
        let small = ArmorStandBody::new().with_client_flags(0x01 | 0x04);
        assert_eq!((small.size_flags(), small.bounds_flags()), (1, 1));
        let plain = ArmorStandBody::new().with_client_flags(0x04 | 0x08);
        assert_eq!((plain.size_flags(), plain.bounds_flags()), (0, 0));
    }

    #[test]
    fn for_entity_follows_the_vanilla_family_of_a_registered_kind() {
        assert!(matches!(
            FamilyBody::for_entity(vt::PIG, false, false),
            FamilyBody::Mob(_)
        ));
        assert!(matches!(
            FamilyBody::for_entity(vt::SNOWBALL, true, false),
            FamilyBody::Projectile(_)
        ));
        assert!(matches!(
            FamilyBody::for_entity(vt::MARKER, true, true),
            FamilyBody::Empty(_)
        ));
    }

    #[test]
    fn layout_slot_resolves_registered_kinds_and_unregistered_stand_ins() {
        let pig = FamilyBody::for_kind(vt::PIG);
        for index in [8, 9, 15] {
            let slot = layout_slot(vt::PIG, Some(&pig), index).expect("pig slot");
            assert_eq!(slot.index, index);
        }
        assert!(layout_slot(vt::MARKER, None, 7).is_some());
        assert!(layout_slot(vt::MARKER, None, 8).is_none());

        let find = |body: &FamilyBody, index: u8| {
            unregistered_layout_spec(Some(body))
                .layout
                .slots
                .iter()
                .find(|slot| slot.index == index)
        };
        let mob = FamilyBody::for_unregistered(true, false);
        for index in [8, 9, 15] {
            assert_eq!(find(&mob, index).map(|slot| slot.index), Some(index));
        }
        let projectile = FamilyBody::for_unregistered(false, true);
        assert_eq!(find(&projectile, 8).map(|slot| slot.index), Some(8));
        let bare = FamilyBody::for_unregistered(false, false);
        for index in 0..8 {
            assert_eq!(find(&bare, index).map(|slot| slot.index), Some(index));
        }
        assert!(find(&bare, 8).is_none());
    }

    #[test]
    fn lookup_order_preserves_insertion_order_across_removals_and_journal_rollbacks() {
        use crate::store::{
            base::DEFAULT_MAX_AIR,
            level_lifetime::{LevelLives, LevelRegistryPin as _},
        };

        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ClientOccupant>::new(lifetime);
        let make_base = |id: u32| {
            EntityBase::new(
                EntityId::new(id).unwrap(),
                vt::PIG,
                [0, 0, 0, id as i32],
                Vec3::ZERO,
                DEFAULT_MAX_AIR,
            )
        };
        let bounds = Aabb::new(Vec3::ZERO, Vec3::ZERO);
        let ids = |store: &EntityStore<ClientOccupant>| -> Vec<u32> {
            store
                .iter_live_lookup_order()
                .map(|(_, base)| base.id.get())
                .collect()
        };

        let mut keys = Vec::new();
        {
            let mut edit = store.edit();
            for id in 1..=5 {
                let key = edit
                    .spawn(make_base(id), ColdBase::new(), bounds, true)
                    .unwrap();
                keys.push(key);
            }
        }
        assert_eq!(ids(&store), vec![1, 2, 3, 4, 5]);

        {
            let mut edit = store.edit();
            assert!(edit.remove(keys[0], RemovalReason::Discarded).is_some());
            assert!(edit.remove(keys[2], RemovalReason::Discarded).is_some());
            assert!(edit.remove(keys[4], RemovalReason::Discarded).is_some());
        }
        assert_eq!(ids(&store), vec![2, 4]);

        {
            let mut edit = store.edit();
            let k6 = edit
                .spawn(make_base(6), ColdBase::new(), bounds, true)
                .unwrap();
            let k7 = edit
                .spawn(make_base(7), ColdBase::new(), bounds, true)
                .unwrap();
            keys.push(k6);
            keys.push(k7);
        }
        assert_eq!(ids(&store), vec![2, 4, 6, 7]);

        // Journaled remove + spawn abort restores the removed entity at its original slot in lookup order.
        {
            let pin = lives.pin(lifetime).unwrap();
            let mut edit = store.edit_scoped(pin);
            assert!(edit.remove(keys[1], RemovalReason::Discarded).is_some());
            let _ = edit
                .spawn(make_base(8), ColdBase::new(), bounds, true)
                .unwrap();
            assert_eq!(
                edit.view()
                    .iter_live_lookup_order()
                    .map(|(_, b)| b.id.get())
                    .collect::<Vec<_>>(),
                vec![4, 6, 7, 8]
            );
            assert!(edit.abort());
        }
        assert_eq!(ids(&store), vec![2, 4, 6, 7]);

        // Journaled remove commit unlinks the removed entity while preserving remaining order.
        {
            let pin = lives.pin(lifetime).unwrap();
            let mut edit = store.edit_scoped(pin);
            assert!(edit.remove(keys[1], RemovalReason::Discarded).is_some());
            let _ = edit
                .spawn(make_base(9), ColdBase::new(), bounds, true)
                .unwrap();
            assert!(edit.commit().is_some());
        }
        assert_eq!(ids(&store), vec![4, 6, 7, 9]);
    }

    #[test]
    fn optional_random_cold_takes_no_seed_and_server_dragon_spawn_drops_its_cold_random() {
        use crate::store::{
            base::DEFAULT_MAX_AIR,
            level_lifetime::{LevelLives, LevelRegistryPin as _},
        };
        use sunrise_core::java_hash_set::JavaHashSet;
        use sunrise_level::random_source::{fresh_entity_random, record_seeds};

        let (cold, tape) =
            record_seeds(|| ColdBase::with_optional_random_and_tags(None, JavaHashSet::default()));
        assert!(cold.random.is_none());
        assert!(tape.complete(), "no seed may be drawn for a None random");
        let (cold, tape) = record_seeds(|| {
            ColdBase::with_optional_random_and_tags(
                Some(fresh_entity_random()),
                JavaHashSet::default(),
            )
        });
        assert!(cold.random.is_some());
        assert!(!tape.complete(), "a supplied random took exactly one seed");

        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut directory = ServerDirectory::default();
        let pin = lives.pin(lifetime).unwrap();
        let mut edit = store.edit_server_direct(&mut directory, pin);
        let base = EntityBase::new(
            EntityId::new(1).unwrap(),
            vt::ENDER_DRAGON,
            [0, 0, 0, 1],
            Vec3::ZERO,
            DEFAULT_MAX_AIR,
        );
        let bounds = Aabb::new(Vec3::ZERO, Vec3::ZERO);
        let dragon = edit.spawn(base, ColdBase::new(), bounds, true).unwrap();
        assert!(matches!(edit.body(dragon), Some(FamilyBody::Dragon(_))));
        assert!(edit.cold(dragon).expect("live dragon").random.is_none());
    }

    #[test]
    fn mob_dimension_synced_effects_latch_without_clobbering_scaled_bounds() {
        use crate::store::{
            base::DEFAULT_MAX_AIR,
            classes_generated::{AbstractCubeMobC, PhantomC, PufferfishC, SalmonC, ShulkerC},
            level_lifetime::{LevelLives, LevelRegistryPin as _},
        };

        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut directory = ServerDirectory::default();
        let scaled_bounds = Aabb::new(Vec3::new(-5.0, 10.0, -5.0), Vec3::new(5.0, 20.0, 5.0));

        let make_base = |id: u32, kind: EntityTypeKey| {
            EntityBase::new(
                EntityId::new(id).unwrap(),
                kind,
                [0, 0, 0, id as i32],
                Vec3::new(0.0, 10.0, 0.0),
                DEFAULT_MAX_AIR,
            )
        };

        let pin = lives.pin(lifetime).unwrap();
        let mut edit = store.edit_server_direct(&mut directory, pin);
        let puffer = edit
            .spawn(
                make_base(1, vt::PUFFERFISH),
                ColdBase::new(),
                scaled_bounds,
                true,
            )
            .unwrap();
        let salmon = edit
            .spawn(
                make_base(2, vt::SALMON),
                ColdBase::new(),
                scaled_bounds,
                true,
            )
            .unwrap();
        let phantom = edit
            .spawn(
                make_base(3, vt::PHANTOM),
                ColdBase::new(),
                scaled_bounds,
                true,
            )
            .unwrap();
        let shulker = edit
            .spawn(
                make_base(4, vt::SHULKER),
                ColdBase::new(),
                scaled_bounds,
                true,
            )
            .unwrap();
        let slime = edit
            .spawn(
                make_base(5, vt::SLIME),
                ColdBase::new(),
                scaled_bounds,
                true,
            )
            .unwrap();

        edit.synced(ServerOccupant::Entity(puffer))
            .unwrap()
            .view::<PufferfishC>()
            .unwrap()
            .set(PufferfishC::PUFF_STATE, 2);
        edit.synced(ServerOccupant::Entity(salmon))
            .unwrap()
            .view::<SalmonC>()
            .unwrap()
            .set(SalmonC::DATA_TYPE, 2);
        edit.synced(ServerOccupant::Entity(phantom))
            .unwrap()
            .view::<PhantomC>()
            .unwrap()
            .set(PhantomC::ID_SIZE, 3);
        edit.synced(ServerOccupant::Entity(shulker))
            .unwrap()
            .view::<ShulkerC>()
            .unwrap()
            .set(ShulkerC::DATA_ATTACH_FACE_ID, SlotDirection(1));
        edit.synced(ServerOccupant::Entity(slime))
            .unwrap()
            .view::<AbstractCubeMobC>()
            .unwrap()
            .set(AbstractCubeMobC::ID_SIZE, 4);

        for key in [puffer, salmon, phantom, shulker, slime] {
            let latches = edit.take_effect_latches(ServerOccupant::Entity(key));
            assert_ne!(
                latches & EFFECT_LATCH_MOB_DIMENSIONS,
                0,
                "expected EFFECT_LATCH_MOB_DIMENSIONS for {key:?}"
            );
        }
        drop(edit);

        for key in [puffer, salmon, phantom, shulker, slime] {
            assert_eq!(store.bounds(key), Some(scaled_bounds));
        }
    }
}

#[cfg(test)]
mod turn_change_tests {
    use super::*;
    use crate::store::{
        base::DEFAULT_MAX_AIR,
        classes_generated::{EntityC, ItemEntityC},
        level_lifetime::{LevelLives, LevelRegistryPin as _},
        riding_authority::Side,
    };
    use crate::turn_changes::{ChangeDomain as D, ChangeReason as R, ConsumerId, OccupantChange};

    const CONSUMERS: [ConsumerId; ConsumerId::COUNT] = [
        ConsumerId::Seen,
        ConsumerId::Species,
        ConsumerId::CapIndex,
        ConsumerId::PlayerGrid,
        ConsumerId::WorldInputs,
        ConsumerId::IslandPlanner,
    ];

    struct Open;

    impl RideRules<ServerOccupant> for Open {
        fn side(&self) -> Side {
            Side::Server
        }

        fn is_player(&self, o: ServerOccupant) -> bool {
            o.player().is_some()
        }

        fn same_level(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn accepts_passengers(&self, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn can_ride(&self, _rider: ServerOccupant, _vehicle: ServerOccupant) -> bool {
            true
        }

        fn can_add_passenger(
            &self,
            _graph: &RidingGraph<ServerOccupant>,
            _vehicle: ServerOccupant,
            _rider: ServerOccupant,
        ) -> bool {
            true
        }
    }

    fn base(id: u32, kind: EntityTypeKey) -> EntityBase {
        EntityBase::new(
            EntityId::new(id).unwrap(),
            kind,
            [0, 0, 0, id as i32],
            Vec3::new(0.5, 64.0, 0.5),
            DEFAULT_MAX_AIR,
        )
    }

    fn at_rest_box() -> Aabb {
        let pos = Vec3::new(0.5, 64.0, 0.5);
        Aabb::new(pos, pos)
    }

    fn entity(key: EntityKey) -> ServerOccupant {
        ServerOccupant::Entity(key)
    }

    fn caught_up(store: &mut EntityStore<ServerOccupant>) {
        for consumer in CONSUMERS {
            store.turn_changes_mut().ack_consumer(consumer);
        }
    }

    fn pending(store: &EntityStore<ServerOccupant>) -> Vec<OccupantChange> {
        assert!(
            !store
                .turn_changes()
                .consumer_needs_rebuild(ConsumerId::Seen)
        );
        store.turn_changes().pending_for(ConsumerId::Seen).to_vec()
    }

    const DOMAINS: [D; 12] = [
        D::StoreBase,
        D::StoreBounds,
        D::StoreFlags,
        D::StoreSynced,
        D::StoreMembership,
        D::StoreTransfer,
        D::Riding,
        D::Boat,
        D::MobColumn,
        D::Players,
        D::Scoreboard,
        D::World,
    ];

    #[derive(Debug, PartialEq, Eq)]
    struct Committed {
        overall: RevisionStamp,
        stamps: Vec<RevisionStamp>,
        consumer_dirty: Vec<bool>,
        events: usize,
        discontinuities: u64,
        riding: RevisionStamp,
    }

    fn snapshot(store: &EntityStore<ServerOccupant>) -> Committed {
        let feed = store.turn_changes();
        Committed {
            overall: store.store_revision(),
            stamps: DOMAINS
                .iter()
                .map(|&d| store.revisions().stamp(d))
                .collect(),
            consumer_dirty: CONSUMERS
                .iter()
                .flat_map(|&c| DOMAINS.iter().map(move |&d| feed.is_consumer_dirty(c, d)))
                .collect(),
            events: feed.changes().events().len(),
            discontinuities: feed.discontinuity_count(),
            riding: store.riding().revision(),
        }
    }

    fn has(changes: &[OccupantChange], at: ServerOccupant, domain: D, reason: R) -> bool {
        changes
            .iter()
            .any(|c| c.occupant == at && c.new_domain == domain && c.reason == reason)
    }

    fn any_reason(changes: &[OccupantChange], reason: R) -> bool {
        changes.iter().any(|c| c.reason == reason)
    }

    fn level() -> (LevelLives, LevelLifetime, EntityStore<ServerOccupant>) {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let store = EntityStore::<ServerOccupant>::new(lifetime);
        (lives, lifetime, store)
    }

    fn spawn(
        lives: &LevelLives,
        lifetime: LevelLifetime,
        store: &mut EntityStore<ServerOccupant>,
        directory: &mut ServerDirectory,
        id: u32,
        kind: EntityTypeKey,
    ) -> EntityKey {
        let mut edit = store.edit_server_direct(directory, lives.pin(lifetime).unwrap());
        edit.spawn(base(id, kind), ColdBase::new(), at_rest_box(), true)
            .unwrap()
    }

    #[test]
    fn lookup_iteration_preserves_insertion_order_not_id_or_family_order() {
        let mut lives = LevelLives::default();
        let home_life = lives.open(LevelKey::OVERWORLD);
        let away_life = lives.open(LevelKey::NETHER);
        let mut home = EntityStore::<ServerOccupant>::new(home_life);
        let mut away = EntityStore::<ServerOccupant>::new(away_life);
        let mut directory = ServerDirectory::default();
        let order = |store: &EntityStore<ServerOccupant>| -> Vec<u32> {
            let ids: Vec<u32> = store
                .iter_live_lookup_order()
                .map(|(_, base)| base.id.get())
                .collect();
            println!("lookup-order: {ids:?}");
            ids
        };

        let first = spawn(&lives, home_life, &mut home, &mut directory, 90, vt::PIG);
        spawn(
            &lives,
            home_life,
            &mut home,
            &mut directory,
            3,
            vt::OAK_BOAT,
        );
        spawn(&lives, home_life, &mut home, &mut directory, 40, vt::ITEM);
        spawn(&lives, away_life, &mut away, &mut directory, 1, vt::PIG);
        assert_eq!(order(&home), [90, 3, 40]);

        {
            let mut edit = home.edit_server(&mut directory, lives.pin(home_life).unwrap());
            assert!(edit.remove(first, RemovalReason::Discarded).is_some());
            assert!(edit.abort());
        }
        assert_eq!(order(&home), [90, 3, 40]);

        {
            let mut edit = home.edit_server_direct(&mut directory, lives.pin(home_life).unwrap());
            assert!(edit.remove(first, RemovalReason::Discarded).is_some());
        }
        spawn(&lives, home_life, &mut home, &mut directory, 90, vt::PIG);
        assert_eq!(order(&home), [3, 40, 90]);

        let back = home
            .iter_live_lookup_order()
            .find(|(_, base)| base.id.get() == 90)
            .map(|(key, _)| key)
            .unwrap();
        {
            let mut edit = home.edit_server_direct(&mut directory, lives.pin(home_life).unwrap());
            assert!(edit.remove(back, RemovalReason::Discarded).is_some());
        }
        let moved = spawn(&lives, away_life, &mut away, &mut directory, 90, vt::PIG);
        assert_eq!(order(&home), [3, 40]);
        assert_eq!(order(&away), [1, 90]);

        {
            let mut edit = away.edit_server_direct(&mut directory, lives.pin(away_life).unwrap());
            assert!(edit.remove(moved, RemovalReason::Discarded).is_some());
        }
        spawn(&lives, home_life, &mut home, &mut directory, 90, vt::PIG);
        assert_eq!(order(&home), [3, 40, 90]);
    }

    #[test]
    fn a_direct_spawn_publishes_at_once_and_a_scoped_move_only_at_commit() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        assert_eq!(store.turn_changes().level(), Some(store.instance()));
        caught_up(&mut store);
        let before = store.store_revision();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        assert!(store.store_revision() > before);
        assert_eq!(store.view().revisions().overall(), store.store_revision());
        assert!(has(
            &pending(&store),
            entity(pig),
            D::StoreMembership,
            R::Insert
        ));
        caught_up(&mut store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            let moved = edit.set_position(entity(pig), Vec3::new(40.5, 64.0, 0.5));
            assert!(matches!(moved, MoveOutcome::Moved(_)));
            assert!(
                edit.view()
                    .turn_changes()
                    .pending_for(ConsumerId::Seen)
                    .is_empty()
            );
            assert!(edit.commit().is_some());
        }
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreBase, R::BaseWrite));
        assert!(has(
            &changes,
            entity(pig),
            D::StoreBounds,
            R::BoundsOrSection
        ));
    }

    #[test]
    fn an_inner_abort_publishes_nothing_while_the_outer_commit_publishes_its_own_changes() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        let cow = spawn(&lives, lifetime, &mut store, &mut directory, 2, vt::COW);
        caught_up(&mut store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.set_ticking(entity(pig), false));
            {
                let mut inner = edit.nested();
                assert!(inner.remove(cow, RemovalReason::Discarded).is_some());
                assert!(inner.abort());
            }
            let mid = edit.store().turn_changes().pending_for(ConsumerId::Seen);
            assert!(mid.is_empty());
            assert!(edit.commit().is_some());
        }
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreFlags, R::FlagsWrite));
        assert!(!changes.iter().any(|c| c.occupant == entity(cow)));
        assert!(!any_reason(&changes, R::Rollback));
        assert!(store.view().is_live(cow));
    }

    #[test]
    fn an_unwound_root_scope_publishes_nothing() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        caught_up(&mut store);
        let before = snapshot(&store);
        let speculative = store.speculative_revision();
        let ghost = {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            let ghost = edit
                .spawn(base(1, vt::PIG), ColdBase::new(), at_rest_box(), true)
                .unwrap();
            drop(edit);
            ghost
        };
        assert!(store.base(ghost).is_none());
        assert!(pending(&store).is_empty());
        assert_eq!(snapshot(&store), before);
        assert!(store.speculative_revision() > speculative);
    }

    #[test]
    fn bounds_and_flag_writes_stamp_their_domains_and_an_aborted_turn_grant_publishes_nothing() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        caught_up(&mut store);
        let bounds_before = store.revisions().stamp(D::StoreBounds);
        {
            let mut edit = store.edit_server_direct(&mut directory, lives.pin(lifetime).unwrap());
            let grown = Aabb::new(Vec3::new(0.0, 64.0, 0.0), Vec3::new(1.0, 65.0, 1.0));
            assert_eq!(
                edit.set_bounds(entity(pig), 1.0, 1.0, 0.5, grown),
                Some(at_rest_box())
            );
        }
        assert!(store.revisions().stamp(D::StoreBounds) > bounds_before);
        assert!(has(
            &pending(&store),
            entity(pig),
            D::StoreBounds,
            R::BoundsOrSection
        ));
        caught_up(&mut store);
        let before = snapshot(&store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            let speculative = edit.store().speculative_revision();
            {
                let (mut actor, _) = edit.turn_view(pig).unwrap();
                actor.set_on_ground(true);
            }
            assert!(edit.store().speculative_revision() > speculative);
            assert!(
                edit.store()
                    .turn_changes()
                    .pending_for(ConsumerId::Seen)
                    .is_empty()
            );
            assert!(edit.abort());
        }
        assert_eq!(snapshot(&store), before);
        assert!(pending(&store).is_empty());
        assert!(
            !store
                .base(pig)
                .unwrap()
                .flags
                .contains(BaseFlags::ON_GROUND)
        );
    }

    #[test]
    fn a_synced_write_and_a_held_value_bypass_stamp_the_synced_domain() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let item = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::ITEM);
        caught_up(&mut store);
        let synced_before = store.revisions().stamp(D::StoreSynced);
        {
            let mut edit = store.edit_server_direct(&mut directory, lives.pin(lifetime).unwrap());
            let mut synced = edit.synced(entity(item)).unwrap();
            assert!(!synced.observed_write());
            let mut view = synced.view::<EntityC>().unwrap();
            let _ = view.set(EntityC::DATA_SILENT, true);
            assert!(view.observed_write() && !view.observed_bypass());
        }
        assert!(store.revisions().stamp(D::StoreSynced) > synced_before);
        assert!(has(
            &pending(&store),
            entity(item),
            D::StoreSynced,
            R::SyncedWrite
        ));
        caught_up(&mut store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            {
                let mut synced = edit.synced(entity(item)).unwrap();
                synced
                    .view::<ItemEntityC>()
                    .unwrap()
                    .mutate_held(ItemEntityC::DATA_ITEM, |_| ());
                assert!(synced.observed_bypass());
            }
            let seen = edit.store().turn_changes().pending_for(ConsumerId::Seen);
            assert!(seen.is_empty());
            assert!(edit.commit().is_some());
        }
        assert!(has(
            &pending(&store),
            entity(item),
            D::StoreSynced,
            R::SyncedBypass
        ));
    }

    #[test]
    fn riding_through_an_edit_stamps_rider_and_vehicle_and_an_abort_leaves_no_trace() {
        use crate::lan::{PlayerKey, player_record::BodyGuard};
        use std::num::NonZeroU32;

        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let horse = entity(spawn(
            &lives,
            lifetime,
            &mut store,
            &mut directory,
            1,
            vt::HORSE,
        ));
        let body = PlayerBody {
            key: PlayerKey::from_parts(0, NonZeroU32::MIN),
            guard: BodyGuard::FIRST,
        };
        let rider = ServerOccupant::Player(body);
        caught_up(&mut store);
        {
            let mut edit = store.edit_server_direct(&mut directory, lives.pin(lifetime).unwrap());
            edit.register_player_body(body, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            edit.start_riding(rider, horse, false, &Open).unwrap();
        }
        let changes = pending(&store);
        assert!(has(&changes, rider, D::StoreMembership, R::Insert));
        assert!(has(&changes, rider, D::Riding, R::RideAttach));
        assert!(has(&changes, horse, D::Riding, R::RideAttach));
        caught_up(&mut store);
        let before = snapshot(&store);
        let speculative = store.riding().speculative_revision();
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.stop_riding(rider));
            assert_eq!(edit.store().riding().revision(), before.riding);
            assert!(edit.abort());
        }
        assert_eq!(store.riding().vehicle_of(rider), Some(horse));
        assert_eq!(snapshot(&store), before);
        assert!(pending(&store).is_empty());
        assert!(store.riding().speculative_revision() > speculative);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.stop_riding(rider));
            assert!(edit.commit().is_some());
        }
        assert!(store.riding().revision() > before.riding);
        let changes = pending(&store);
        assert!(has(&changes, rider, D::Riding, R::RideDetach));
        assert!(has(&changes, horse, D::Riding, R::RideDetach));
    }

    #[test]
    fn a_transfer_records_both_levels_on_commit_and_rolls_both_back_on_unwind() {
        let mut lives = LevelLives::default();
        let from = lives.open(LevelKey::OVERWORLD);
        let to = lives.open(LevelKey::NETHER);
        let mut source = EntityStore::<ServerOccupant>::new(from);
        let mut dest = EntityStore::<ServerOccupant>::new(to);
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, from, &mut source, &mut directory, 1, vt::PIG);
        let cow = spawn(&lives, from, &mut source, &mut directory, 2, vt::COW);
        caught_up(&mut source);
        caught_up(&mut dest);
        let arrived = {
            let mut transfer = EntityStore::edit_server_transfer(
                &mut source,
                &mut dest,
                &mut directory,
                lives.pin(from).unwrap(),
                lives.pin(to).unwrap(),
            );
            assert!(
                transfer
                    .source_edit()
                    .remove(pig, RemovalReason::ChangedDimension)
                    .is_some()
            );
            let arrived = transfer
                .dest_edit()
                .spawn(base(3, vt::PIG), ColdBase::new(), at_rest_box(), true)
                .unwrap();
            transfer.commit();
            arrived
        };
        let out = pending(&source);
        assert!(has(&out, entity(pig), D::StoreMembership, R::Remove));
        assert!(has(&out, entity(pig), D::StoreTransfer, R::TransferOut));
        assert!(has(&out, entity(pig), D::StoreBounds, R::Remove));
        assert!(has(&out, entity(pig), D::StoreFlags, R::Remove));
        let inn = pending(&dest);
        assert!(has(&inn, entity(arrived), D::StoreMembership, R::Insert));
        assert!(has(&inn, entity(arrived), D::StoreTransfer, R::TransferIn));
        assert!(has(&inn, entity(arrived), D::StoreBounds, R::Insert));
        assert!(has(&inn, entity(arrived), D::StoreFlags, R::Insert));
        caught_up(&mut source);
        caught_up(&mut dest);
        let source_before = snapshot(&source);
        let dest_before = snapshot(&dest);
        let unwound = {
            let mut transfer = EntityStore::edit_server_transfer(
                &mut source,
                &mut dest,
                &mut directory,
                lives.pin(from).unwrap(),
                lives.pin(to).unwrap(),
            );
            assert!(
                transfer
                    .source_edit()
                    .remove(cow, RemovalReason::ChangedDimension)
                    .is_some()
            );
            transfer
                .dest_edit()
                .spawn(base(4, vt::COW), ColdBase::new(), at_rest_box(), true)
                .unwrap()
        };
        assert!(source.view().is_live(cow));
        assert!(dest.base(unwound).is_none());
        assert_eq!(snapshot(&source), source_before);
        assert_eq!(snapshot(&dest), dest_before);
        assert!(pending(&source).is_empty());
        assert!(pending(&dest).is_empty());
    }

    fn speculate(edit: &mut ServerEdit<'_>, pig: EntityKey, cow: EntityKey, item: EntityKey) {
        {
            let (mut actor, _) = edit.turn_view(pig).unwrap();
            actor.set_on_ground(true);
        }
        assert!(edit.body_live(cow).is_some());
        let mut synced = edit.synced(entity(item)).unwrap();
        let _ = synced
            .view::<EntityC>()
            .unwrap()
            .set(EntityC::DATA_SILENT, true);
        synced
            .view::<ItemEntityC>()
            .unwrap()
            .mutate_held(ItemEntityC::DATA_ITEM, |_| ());
        edit.start_riding(entity(pig), entity(cow), false, &Open)
            .unwrap();
    }

    fn synced_dirt(store: &EntityStore<ServerOccupant>, item: EntityKey) -> [bool; 2] {
        [EntityC::DATA_SILENT.index(), ItemEntityC::DATA_ITEM.index()]
            .map(|slot| SyncedHost::is_dirty(store, entity(item), slot))
    }

    #[test]
    fn root_and_nested_aborts_keep_committed_stamps_and_dirt_exact() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        let cow = spawn(&lives, lifetime, &mut store, &mut directory, 2, vt::COW);
        let item = spawn(&lives, lifetime, &mut store, &mut directory, 3, vt::ITEM);
        caught_up(&mut store);
        let before = snapshot(&store);
        let dirt = synced_dirt(&store, item);
        let speculative = store.speculative_revision();
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            speculate(&mut edit, pig, cow, item);
            assert_eq!(snapshot(edit.store()), before);
            assert!(edit.abort());
        }
        assert_eq!(snapshot(&store), before);
        assert_eq!(synced_dirt(&store, item), dirt);
        assert!(pending(&store).is_empty());
        let after_root = store.speculative_revision();
        assert!(after_root > speculative);
        assert_eq!(store.riding().vehicle_of(entity(pig)), None);
        assert!(
            !store
                .base(pig)
                .unwrap()
                .flags
                .contains(BaseFlags::ON_GROUND)
        );
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            {
                let mut inner = edit.nested();
                speculate(&mut inner, pig, cow, item);
                assert!(inner.abort());
            }
            assert_eq!(snapshot(edit.store()), before);
            assert!(edit.commit().is_some());
        }
        assert_eq!(snapshot(&store), before);
        assert_eq!(synced_dirt(&store, item), dirt);
        assert!(pending(&store).is_empty());
        assert!(store.speculative_revision() > after_root);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            speculate(&mut edit, pig, cow, item);
            assert!(edit.commit().is_some());
        }
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreFlags, R::MutGrant));
        assert!(has(&changes, entity(cow), D::StoreBase, R::MutGrant));
        assert!(has(&changes, entity(item), D::StoreSynced, R::SyncedWrite));
        assert!(has(&changes, entity(item), D::StoreSynced, R::SyncedBypass));
        assert!(has(&changes, entity(pig), D::Riding, R::RideAttach));
        assert!(store.riding().revision() > before.riding);
        assert!(store.revisions().stamp(D::StoreSynced) > before.stamps[3]);
        assert_eq!(synced_dirt(&store, item), [true, dirt[1]]);
    }

    fn flood(edit: &mut ServerEdit<'_>, a: EntityKey, b: EntityKey) {
        for _ in 0..=StoreChangeLog::MAX_STAGED / 2 {
            assert!(edit.body_live(a).is_some());
            assert!(edit.body_live(b).is_some());
        }
    }

    #[test]
    fn a_nested_abort_after_an_overflow_restores_the_parents_precise_log() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        let cow = spawn(&lives, lifetime, &mut store, &mut directory, 2, vt::COW);
        caught_up(&mut store);
        let discontinuities = store.turn_changes().discontinuity_count();
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.set_ticking(entity(pig), false));
            {
                let mut inner = edit.nested();
                flood(&mut inner, pig, cow);
                assert!(inner.abort());
            }
            assert!(edit.commit().is_some());
        }
        assert_eq!(store.turn_changes().discontinuity_count(), discontinuities);
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreFlags, R::FlagsWrite));
        assert!(!any_reason(&changes, R::MutGrant));
        caught_up(&mut store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            {
                let mut inner = edit.nested();
                flood(&mut inner, pig, cow);
                assert!(inner.commit().is_some());
            }
            assert!(edit.commit().is_some());
        }
        assert_eq!(
            store.turn_changes().discontinuity_count(),
            discontinuities + 1
        );
    }

    #[test]
    fn admission_and_removal_stamp_bounds_and_ticking_flags_only_when_settled() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        caught_up(&mut store);
        let before = snapshot(&store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            edit.spawn(base(9, vt::PIG), ColdBase::new(), at_rest_box(), true)
                .unwrap();
            assert!(edit.abort());
        }
        assert_eq!(snapshot(&store), before);
        let pig = {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            let pig = edit
                .spawn(base(1, vt::PIG), ColdBase::new(), at_rest_box(), true)
                .unwrap();
            assert_eq!(snapshot(edit.store()), before);
            assert!(edit.commit().is_some());
            pig
        };
        assert!(store.revisions().stamp(D::StoreBounds) > before.stamps[1]);
        assert!(store.revisions().stamp(D::StoreFlags) > before.stamps[2]);
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreBounds, R::Insert));
        assert!(has(&changes, entity(pig), D::StoreFlags, R::Insert));
        caught_up(&mut store);
        let flags = store.revisions().stamp(D::StoreFlags);
        let bounds = store.revisions().stamp(D::StoreBounds);
        let still = store
            .edit_server_direct(&mut directory, lives.pin(lifetime).unwrap())
            .spawn(base(2, vt::COW), ColdBase::new(), at_rest_box(), false)
            .unwrap();
        assert_eq!(store.revisions().stamp(D::StoreFlags), flags);
        assert!(store.revisions().stamp(D::StoreBounds) > bounds);
        assert!(has(
            &pending(&store),
            entity(still),
            D::StoreBounds,
            R::Insert
        ));
        caught_up(&mut store);
        let before = snapshot(&store);
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.remove(pig, RemovalReason::Discarded).is_some());
            assert!(edit.abort());
        }
        assert_eq!(snapshot(&store), before);
        assert!(store.view().is_live(pig));
        {
            let mut edit = store.edit_server(&mut directory, lives.pin(lifetime).unwrap());
            assert!(edit.remove(pig, RemovalReason::Discarded).is_some());
            assert!(edit.commit().is_some());
        }
        let changes = pending(&store);
        assert!(has(&changes, entity(pig), D::StoreBounds, R::Remove));
        assert!(has(&changes, entity(pig), D::StoreFlags, R::Remove));
        caught_up(&mut store);
        let flags = store.revisions().stamp(D::StoreFlags);
        assert!(
            store
                .edit_server_direct(&mut directory, lives.pin(lifetime).unwrap())
                .remove(still, RemovalReason::Discarded)
                .is_some()
        );
        assert_eq!(store.revisions().stamp(D::StoreFlags), flags);
        assert!(has(
            &pending(&store),
            entity(still),
            D::StoreBounds,
            R::Remove
        ));
    }

    #[test]
    fn note_change_stages_in_frames_discards_on_abort_and_publishes_on_commit_or_rest() {
        let (lives, lifetime, mut store) = level();
        let mut directory = ServerDirectory::default();
        let pig = spawn(&lives, lifetime, &mut store, &mut directory, 1, vt::PIG);
        caught_up(&mut store);
        let before = snapshot(&store);
        let mob_before = store.revisions().stamp(D::MobColumn);
        let spec_before = store.speculative_revision();
        store.begin_host_scope_pinned(lives.pin(lifetime).unwrap());
        store.note_change(D::MobColumn, R::MutGrant, Some(entity(pig)));
        assert_eq!(snapshot(&store), before);
        assert!(pending(&store).is_empty());
        let spec_staged = store.speculative_revision();
        assert!(spec_staged > spec_before);
        assert!(store.abort_host_scope(&mut directory).is_some());
        assert_eq!(snapshot(&store), before);
        assert!(pending(&store).is_empty());
        assert!(store.speculative_revision() > spec_staged);
        store.begin_host_scope_pinned(lives.pin(lifetime).unwrap());
        store.note_change(D::MobColumn, R::MutGrant, Some(entity(pig)));
        assert_eq!(snapshot(&store), before);
        assert!(store.commit_host_scope(&mut directory).is_some());
        assert!(store.store_revision() > before.overall);
        assert!(store.revisions().stamp(D::MobColumn) > mob_before);
        assert!(has(
            &pending(&store),
            entity(pig),
            D::MobColumn,
            R::MutGrant
        ));
        caught_up(&mut store);
        let rest_before = store.store_revision();
        let world_before = store.revisions().stamp(D::World);
        let spec_rest = store.speculative_revision();
        store.note_change(D::StoreBase, R::BaseWrite, Some(entity(pig)));
        assert!(store.store_revision() > rest_before);
        assert_eq!(store.speculative_revision(), spec_rest);
        assert!(has(
            &pending(&store),
            entity(pig),
            D::StoreBase,
            R::BaseWrite
        ));
        store.note_change(D::World, R::BaseWrite, None);
        assert!(store.revisions().stamp(D::World) > world_before);
    }
}

#[cfg(test)]
mod store_core_seam_tests {
    use super::*;
    use crate::lan::{PlayerKey, player_record::BodyGuard};
    use crate::store::{
        base::DEFAULT_MAX_AIR,
        level_lifetime::{LevelLives, LevelRegistryPin as _},
    };
    use std::num::NonZeroU32;

    fn eid(raw: u32) -> EntityId {
        EntityId::new(raw).expect("nonzero entity id")
    }

    fn make_base(id: u32, uuid: i32, kind: EntityTypeKey, pos: Vec3) -> EntityBase {
        EntityBase::new(eid(id), kind, [0, 0, 0, uuid], pos, DEFAULT_MAX_AIR)
    }

    fn unit_box(pos: Vec3) -> Aabb {
        Aabb::new(pos, pos.add_vector(Vec3::new(1.0, 1.0, 1.0)))
    }

    #[test]
    fn dragon_part_order_after_middle_remove_and_abort() {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let level = lifetime.instance;
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut dir = ServerDirectory::default();
        let pos = Vec3::new(0.0, 80.0, 0.0);

        let (d1, d2, d3) = {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            let d1 = edit
                .spawn_with_body_and_parts(
                    make_base(100, 1, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(101), eid(102)],
                    true,
                )
                .unwrap();
            let d2 = edit
                .spawn_with_body_and_parts(
                    make_base(200, 2, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(201), eid(202)],
                    true,
                )
                .unwrap();
            let d3 = edit
                .spawn_with_body_and_parts(
                    make_base(300, 3, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(301), eid(302)],
                    true,
                )
                .unwrap();
            (d1, d2, d3)
        };

        let part_ids = |s: &EntityStore<ServerOccupant>| -> Vec<u32> {
            s.dragon_parts().iter().map(|p| p.part_id.get()).collect()
        };
        assert_eq!(part_ids(&store), vec![101, 102, 201, 202, 301, 302]);

        let moved_box = Aabb::new(Vec3::new(1.0, 81.0, 1.0), Vec3::new(3.0, 83.0, 3.0));
        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert!(edit.set_dragon_part_bounds(d2, 0, moved_box));
            assert_eq!(edit.part(eid(201)).map(|p| p.bounds), Some(moved_box));
            assert!(edit.remove(d2, RemovalReason::Killed).is_some());
            assert!(edit.part(eid(201)).is_none());
            assert_eq!(edit.parts_of(d2).count(), 0);
            assert_eq!(edit.resolve_in(level, eid(201)), None);
            assert!(!edit.set_dragon_part_bounds(d2, 1, moved_box));
            assert_eq!(edit.directory().route(eid(201)), Some(level));
            let clash = edit.spawn(
                make_base(201, 99, vt::ZOMBIE, pos),
                ColdBase::new(),
                unit_box(pos),
                false,
            );
            assert_eq!(
                clash,
                Err(ServerClash::Part(PartAlias {
                    level,
                    dragon: eid(200),
                    dragon_occupant: ServerOccupant::Entity(d2),
                    part: 0,
                }))
            );
            assert!(edit.abort());
        }

        assert_eq!(part_ids(&store), vec![101, 102, 201, 202, 301, 302]);
        assert_eq!(
            store.part(eid(201)).map(|p| p.bounds),
            Some(Aabb::new(pos, pos))
        );
        assert_eq!(
            store.resolve_in(level, eid(201)),
            Some(ServerTarget::Part(PartAlias {
                level,
                dragon: eid(200),
                dragon_occupant: ServerOccupant::Entity(d2),
                part: 0,
            }))
        );

        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert!(edit.remove(d2, RemovalReason::Killed).is_some());
            assert!(edit.commit().is_some());
        }
        assert_eq!(part_ids(&store), vec![101, 102, 301, 302]);
        assert_eq!(dir.route(eid(200)), None);
        assert_eq!(dir.route(eid(201)), None);
        assert_eq!(dir.route(eid(202)), None);
        assert_eq!(
            store
                .parts_of(d1)
                .map(|p| p.part_id.get())
                .collect::<Vec<_>>(),
            vec![101, 102]
        );
        assert_eq!(
            store
                .parts_of(d3)
                .map(|p| p.part_id.get())
                .collect::<Vec<_>>(),
            vec![301, 302]
        );
    }

    #[test]
    fn spawn_atomicity_clashes_leave_directory_and_store_untouched() {
        let mut lives = LevelLives::default();
        let overworld = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let mut ow = EntityStore::<ServerOccupant>::new(overworld);
        let mut ne = EntityStore::<ServerOccupant>::new(nether);
        let mut dir = ServerDirectory::default();
        let pos = Vec3::ZERO;

        let pig = {
            let mut edit = ow.edit_server_direct(&mut dir, lives.pin(overworld).unwrap());
            edit.spawn(
                make_base(50, 50, vt::PIG, pos),
                ColdBase::new(),
                unit_box(pos),
                true,
            )
            .unwrap()
        };

        let too_many: Vec<EntityId> = (1000..1257).map(eid).collect();
        {
            let mut edit = ne.edit_server_direct(&mut dir, lives.pin(nether).unwrap());
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    make_base(999, 999, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &too_many,
                    true,
                ),
                Err(ServerClash::TooManyParts)
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    make_base(10, 10, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(11), eid(10)],
                    true,
                ),
                Err(ServerClash::DuplicateId(eid(10)))
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    make_base(10, 10, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(11), eid(12), eid(11)],
                    true,
                ),
                Err(ServerClash::DuplicateId(eid(11)))
            );
            assert_eq!(
                edit.spawn_with_body_and_parts(
                    make_base(10, 10, vt::ENDER_DRAGON, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    FamilyBody::for_kind(vt::ENDER_DRAGON),
                    &[eid(11), eid(50)],
                    true,
                ),
                Err(ServerClash::Routed {
                    id: eid(50),
                    level: overworld.instance,
                })
            );
        }
        assert!(ne.is_empty());
        assert_eq!(dir.len(), 1);
        assert_eq!(dir.route(eid(10)), None);
        assert_eq!(dir.route(eid(11)), None);
        assert_eq!(dir.route(eid(50)), Some(overworld.instance));
        assert_eq!(
            ow.resolve_in(overworld.instance, eid(50)),
            Some(ServerTarget::Entity(DirectoryEntry {
                level: overworld.instance,
                occupant: ServerOccupant::Entity(pig),
            }))
        );
    }

    #[test]
    fn player_directory_bind_unbind_and_transfer_rollback() {
        let mut lives = LevelLives::default();
        let overworld = lives.open(LevelKey::OVERWORLD);
        let nether = lives.open(LevelKey::NETHER);
        let mut src = EntityStore::<ServerOccupant>::new(overworld);
        let mut dst = EntityStore::<ServerOccupant>::new(nether);
        let mut dir = ServerDirectory::default();
        let key = PlayerKey::from_parts(0, NonZeroU32::MIN);
        let src_body = PlayerBody {
            key,
            guard: BodyGuard::FIRST,
        };
        let dst_body = PlayerBody {
            key,
            guard: BodyGuard::FIRST.next().unwrap(),
        };

        {
            let mut edit = src.edit_server_direct(&mut dir, lives.pin(overworld).unwrap());
            edit.register_player_body(src_body, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            edit.bind_player_directory(src_body, eid(7), 77).unwrap();
        }
        assert_eq!(dir.route(eid(7)), Some(overworld.instance));
        assert_eq!(src.by_uuid(77), Some(ServerOccupant::Player(src_body)));

        {
            let mut tx = EntityStore::edit_server_transfer(
                &mut src,
                &mut dst,
                &mut dir,
                lives.pin(overworld).unwrap(),
                lives.pin(nether).unwrap(),
            );
            tx.source_edit().unregister_player_body(src_body).unwrap();
            let mut dest_edit = tx.dest_edit();
            dest_edit
                .register_player_body(dst_body, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            dest_edit
                .bind_player_directory(dst_body, eid(7), 77)
                .unwrap();
            drop(dest_edit);
            drop(tx);
        }
        assert_eq!(dir.route(eid(7)), Some(overworld.instance));
        assert_eq!(src.by_id(eid(7)), Some(ServerOccupant::Player(src_body)));
        assert!(dst.by_id(eid(7)).is_none());

        {
            let mut tx = EntityStore::edit_server_transfer(
                &mut src,
                &mut dst,
                &mut dir,
                lives.pin(overworld).unwrap(),
                lives.pin(nether).unwrap(),
            );
            tx.source_edit().unregister_player_body(src_body).unwrap();
            let mut dest_edit = tx.dest_edit();
            dest_edit
                .register_player_body(dst_body, PlayerSyncedBody::with_health(20.0))
                .unwrap();
            dest_edit
                .bind_player_directory(dst_body, eid(7), 77)
                .unwrap();
            drop(dest_edit);
            tx.commit();
        }
        assert_eq!(dir.route(eid(7)), Some(nether.instance));
        assert!(src.by_id(eid(7)).is_none());
        assert_eq!(dst.by_id(eid(7)), Some(ServerOccupant::Player(dst_body)));
        assert_eq!(dst.by_uuid(77), Some(ServerOccupant::Player(dst_body)));
    }

    #[test]
    fn runtime_sync_bits_and_at_rest_ack_preserve_unconsumed_and_unwind_on_abort() {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut dir = ServerDirectory::default();
        let pos = Vec3::ZERO;

        let pig = {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            let k = edit
                .spawn(
                    make_base(1, 1, vt::PIG, pos),
                    ColdBase::new(),
                    unit_box(pos),
                    true,
                )
                .unwrap();
            assert!(edit.request_sync(k, SyncBits::NEEDS));
            assert!(edit.set_life_bits(k, RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN));
            k
        };
        assert_eq!(store.sync(pig), Some(SyncBits::NEEDS));
        assert_eq!(
            store.life(pig),
            Some(RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN)
        );

        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert!(edit.request_sync(pig, SyncBits::POSITION | SyncBits::VELOCITY));
            assert!(edit.clear_life_bits(pig, RuntimeBits::TRANSIENT));
            assert!(edit.set_life_bits(pig, RuntimeBits::PREPARING));
            assert_eq!(edit.sync(pig), Some(SyncBits::ALL));
            assert!(edit.remove(pig, RemovalReason::Discarded).is_some());
            assert!(!edit.request_sync(pig, SyncBits::NEEDS));
            assert!(edit.set_life_bits(pig, RuntimeBits::REMOVAL_PENDING));
            assert!(edit.abort());
        }
        assert_eq!(store.sync(pig), Some(SyncBits::NEEDS));
        assert_eq!(
            store.life(pig),
            Some(RuntimeBits::TRANSIENT | RuntimeBits::LIVE_SEEN)
        );

        {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            assert!(edit.request_sync(pig, SyncBits::POSITION | SyncBits::VELOCITY));
        }
        let rest = store.level_at_rest().expect("store at rest");
        {
            let (_, _, mut read) = store.split_for_k9_pass(&rest);
            assert_eq!(read.sync(pig), Some(SyncBits::ALL));
            assert!(read.ack_sync(pig, SyncBits::NEEDS | SyncBits::POSITION));
            assert_eq!(read.sync(pig), Some(SyncBits::VELOCITY));
        }
        assert!(store.ack_sync(&rest, pig, SyncBits::VELOCITY));
        assert_eq!(store.sync(pig), Some(SyncBits::EMPTY));

        {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            assert!(edit.remove(pig, RemovalReason::Discarded).is_some());
        }
        let report = store.compact().expect("compacts at rest");
        assert!(report.runtime_slots >= 1);
    }

    #[test]
    fn raw_nbt_discriminator_uses_only_raw_present_and_unwinds_cleanly() {
        let mut lives = LevelLives::default();
        let lifetime = lives.open(LevelKey::OVERWORLD);
        let mut store = EntityStore::<ServerOccupant>::new(lifetime);
        let mut dir = ServerDirectory::default();
        let pos = Vec3::ZERO;

        let mut filtered_cold = ColdBase::new();
        filtered_cold
            .unknown_nbt
            .push((String::new(), Tag::Int(42)));
        let pig = {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            edit.spawn(
                make_base(2, 2, vt::PIG, pos),
                filtered_cold,
                unit_box(pos),
                true,
            )
            .unwrap()
        };

        assert_eq!(store.raw(pig), None);
        {
            let mut edit = store.edit_server_direct(&mut dir, lives.pin(lifetime).unwrap());
            assert_eq!(edit.replace_raw(pig, None), None);
            assert_eq!(edit.mutate_raw(pig, |slot| slot.is_some()), Some(false));
        }
        assert_eq!(
            store.cold(pig).unwrap().unknown_nbt,
            vec![(String::new(), Tag::Int(42))]
        );

        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert_eq!(edit.replace_raw(pig, Some(Tag::Int(100))), None);
            assert_eq!(edit.raw(pig), Some(&Tag::Int(100)));
            assert!(
                edit.runtime(pig)
                    .unwrap()
                    .has_life(RuntimeBits::RAW_PRESENT)
            );
            assert_eq!(
                edit.mutate_raw(pig, |slot| slot.replace(Tag::Int(200))),
                Some(Some(Tag::Int(100)))
            );
            assert_eq!(edit.raw(pig), Some(&Tag::Int(200)));
            assert!(edit.abort());
        }
        assert_eq!(store.raw(pig), None);
        assert!(
            !store
                .runtime(pig)
                .unwrap()
                .has_life(RuntimeBits::RAW_PRESENT)
        );
        assert_eq!(
            store.cold(pig).unwrap().unknown_nbt,
            vec![(String::new(), Tag::Int(42))]
        );

        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert_eq!(edit.replace_raw(pig, Some(Tag::Int(300))), None);
            assert!(edit.commit().is_some());
        }
        assert_eq!(store.raw(pig), Some(&Tag::Int(300)));
        {
            let mut edit = store.edit_server(&mut dir, lives.pin(lifetime).unwrap());
            assert_eq!(edit.replace_raw(pig, None), Some(Tag::Int(300)));
            assert_eq!(edit.raw(pig), None);
            assert!(edit.abort());
        }
        assert_eq!(store.raw(pig), Some(&Tag::Int(300)));
    }
}
