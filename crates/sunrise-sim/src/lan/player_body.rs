//! A guest's body state beside its record: the body cell, what a body-less record holds, and the groups the rows no longer carry.
use super::{
    GuestView, ModePartsRef, PlayerKey, PlayerParts, PlayerPartsRef, PlayerProgress, PlayerRecords,
    ProgressPartsRef,
    guest::Guest,
    player_record::{BodyGuard, PlayerBody},
};
use crate::{
    motion::PlayerMotion,
    pose::{Dimensions, Pose},
    store::{
        base::{
            BASE_SLOT_AIR_SUPPLY, BASE_SLOT_POSE, BASE_SLOT_SHARED_FLAGS, BASE_SLOT_TICKS_FROZEN,
            DEFAULT_MAX_AIR, EntityBase, EntityPose, SHARED_FLAG_FALL_FLYING, SHARED_FLAG_GLOWING,
            SHARED_FLAG_INVISIBLE, SHARED_FLAG_ON_FIRE, SHARED_FLAG_SHIFT_KEY_DOWN,
            SHARED_FLAG_SPRINTING, SHARED_FLAG_SWIMMING, SyncedBase,
        },
        classes_generated::{AvatarSlots, LivingSlots, PlayerSlots, PlayerSyncedSlots},
        cold::ColdBase,
        entity_store::{
            BoundPlayerBody, cold_restore_tags, cold_tags_mut, default_player_synced_slots,
        },
        synced::types::{
            Identified, SlotHumanoidArm, SlotParticle, SlotParticles, SlotValue, SyncedHeader,
        },
        tags::{BodyUndoTags, LiveTagsMut, TagAuthority, TagSet, TagUndoSlot},
    },
};
use mod_api::{__private::entity_types as vt, EntityId, EntityTags};
use sunrise_core::geometry::{Aabb, Vec3};
use sunrise_protocol::entity_data::Particles;
use sunrise_world::{collision_exclusions::CollisionExclusions, native_load_context::LoopContext};

/// What a record keeps of its body's values while it has no body, or while a new body waits for them.
#[derive(Clone, Debug, PartialEq)]
pub struct Bodyless {
    pub position: [f64; 3],
    pub on_ground: bool,
    pub sprinting: bool,
    pub fall_flying: bool,
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    /// `None` leaves the body's own exhaustion alone at settle, as `impulse_grace` does.
    pub exhaustion: Option<f32>,
    /// The body's scoreboard tags in their set order; written through `TagAuthority` only.
    tags: TagSet,
    /// `Level.player_impulse_grace`: the body's `impulse.reset_grace_time` as of its last settle.
    pub impulse_grace: Option<i32>,
    /// `Level.player_fall_particles`: the body's `spawn_extra_particles_on_fall` as of its last settle.
    pub fall_particles: Option<bool>,
    /// A mod's boxes in which the level's blocks don't stop it (#3717); a removed body leaves none. Not saved.
    pub collision_exclusions: CollisionExclusions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthApply {
    /// `apply_loaded_motion`: `set_loaded_health` always.
    Always,
    /// Turn entry: `set_loaded_health` only when the bits differ.
    IfChanged,
}

impl Bodyless {
    /// Health 20, food 20, saturation 5, flags false.
    pub fn at(position: [f64; 3]) -> Self {
        Self {
            position,
            on_ground: false,
            sprinting: false,
            fall_flying: false,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            exhaustion: None,
            tags: TagSet::default(),
            impulse_grace: None,
            fall_particles: None,
            collision_exclusions: CollisionExclusions::default(),
        }
    }

    /// The values a body holds now, with no tags (a bare motion has none).
    pub fn of(body: &PlayerMotion) -> Self {
        let p = body.position;
        Self {
            position: [p.x, p.y, p.z],
            on_ground: body.ground.on_ground,
            sprinting: body.sprinting,
            fall_flying: body.fall_flying,
            health: body.health.health(),
            food: body.health.food.food,
            saturation: body.health.food.saturation,
            exhaustion: Some(body.health.food.exhaustion),
            tags: TagSet::default(),
            impulse_grace: Some(body.impulse.reset_grace_time),
            fall_particles: Some(body.spawn_extra_particles_on_fall),
            collision_exclusions: body.collision_exclusions.clone(),
        }
    }

    /// The values a body holds now, with its tag set cloned bucket history included.
    pub fn of_entity(entity: &PlayerEntity) -> Self {
        let mut held = Self::of(&entity.motion);
        held.tags = entity.cold.tags().clone();
        held
    }

    /// What a removed body leaves on its record: its values and tags, without the collision exclusions a new body starts without.
    fn left_by(entity: &PlayerEntity) -> Self {
        let mut left = Self::of_entity(entity);
        left.collision_exclusions.clear();
        left
    }

    /// In this order: health (per `HealthApply`), then food, saturation, exhaustion, position, `ground.on_ground`, `fall_flying`, `sprinting`, then the collision exclusions.
    pub fn apply_to(&self, body: &mut PlayerMotion, health: HealthApply) {
        if health == HealthApply::Always || body.health.health().to_bits() != self.health.to_bits()
        {
            body.set_loaded_health(self.health);
        }
        body.health.food.food = self.food;
        body.health.food.saturation = self.saturation;
        if let Some(exhaustion) = self.exhaustion {
            body.health.food.exhaustion = exhaustion;
        }
        let [x, y, z] = self.position;
        body.position = Vec3::new(x, y, z);
        body.ground.on_ground = self.on_ground;
        body.fall_flying = self.fall_flying;
        body.sprinting = self.sprinting;
        if let Some(grace) = self.impulse_grace {
            body.impulse.reset_grace_time = grace;
        }
        if let Some(fall_particles) = self.fall_particles {
            body.spawn_extra_particles_on_fall = fall_particles;
        }
        body.collision_exclusions
            .clone_from(&self.collision_exclusions);
    }
}

/// What the entity data and the tickets read of a guest, apart from its body.
#[derive(Clone, Debug, Default)]
pub struct PlayerPresence {
    pub previous_position: [f64; 3],
    pub head_yaw: f32,
    pub sneaking: bool,
    /// `LivingEntity.DATA_LIVING_ENTITY_FLAGS`: 1 while using an item, 2 if it is in the off hand.
    pub living_flags: i8,
    /// `LivingEntity.DATA_ARROW_COUNT_ID` and `DATA_STINGER_COUNT_ID`.
    pub stuck: (i32, i32),
    /// `Player.DATA_SHOULDER_PARROT_LEFT` and `_RIGHT`: the parrots' variants.
    pub shoulders: [Option<i32>; 2],
    /// `ServerPlayer.getCamera() != this`.
    pub watching: bool,
}

/// What a body hands to the next one, and what its file says of the first.
#[derive(Clone, Default)]
pub struct BodyCarry {
    /// What the player's file says of the body, for the first body it gets.
    pub loaded_body: Option<super::guest::SavedBody>,
    /// The player's own random as loading its saved data left it, for its first body.
    pub loaded_random: Option<sunrise_core::random::EntityRandom>,
    /// The attribute list the last body hands to its next one (`ServerPlayer.restoreFrom`).
    pub carried_attributes: Option<sunrise_core::nbt::Tag>,
    /// `Entity.tickCount` carried while the same player is between bodies.
    pub carried_tick_count: Option<i32>,
    /// The same player keeps its body yaw across level travel.
    pub carried_body_yaw: Option<f32>,
    /// The accepted hit follows the same living body through a full teleport restore.
    pub carried_hit: Option<std::sync::Arc<crate::health::AcceptedHit>>,
    pub carried_last_hurt_mob: Option<(u32, i32)>,
    /// The vehicle the player's file names (`ServerPlayer.saveParentVehicle`'s "RootVehicle").
    pub saved_vehicle: Option<[i32; 4]>,
    /// The hurt and attack logs of the body it had before it respawned.
    pub logs_kept: Option<(
        Vec<crate::health::HurtRecord>,
        Vec<crate::health::AttackRecord>,
    )>,
    /// The saved `AbsorptionAmount`, until the player's first body takes it.
    pub saved_absorption: Option<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeathState {
    pub dead: bool,
    /// A cancelled die at non-positive health belongs to this body, across full restores.
    pub death_canceled: bool,
    /// `LivingEntity.deathTime`: ticks since the guest died.
    pub death_time: u32,
}

/// One player body: its motion and the K4 entity state it carries inline (base, synced slots, cold state).
pub struct PlayerEntity {
    pub motion: PlayerMotion,
    pub base: EntityBase,
    pub synced: PlayerSyncedSlots,
    cold: ColdBase,
}

impl PlayerEntity {
    /// A body with default K4 state around `motion`; the store's admission assigns the published identity.
    pub fn new(motion: PlayerMotion) -> Self {
        let p = motion.position;
        let id = EntityId::new(motion.entity_id as u32)
            .or_else(|| EntityId::new(1))
            .expect("a nonzero fallback entity id");
        Self {
            base: EntityBase::new(id, vt::PLAYER, [0; 4], p, DEFAULT_MAX_AIR),
            synced: default_player_synced_slots(),
            cold: ColdBase::for_player(),
            motion,
        }
    }

    pub fn synced_base(&self) -> &SyncedBase {
        self.base.synced()
    }

    pub fn synced_slots(&self) -> &PlayerSyncedSlots {
        &self.synced
    }

    pub fn cold(&self) -> &ColdBase {
        &self.cold
    }

    pub(crate) fn synced_base_and_cold_mut(&mut self) -> (&mut SyncedBase, &mut ColdBase) {
        (self.base.synced_mut(), &mut self.cold)
    }

    /// The one write borrow of this body's tags, outside any journal frame.
    pub fn tag_authority(&mut self) -> LiveTagsMut<'_> {
        cold_tags_mut(&mut self.cold, None)
    }

    /// The tag write borrow of a record's frame: its first write hands the pre-frame set to `undo`.
    pub(crate) fn tag_authority_in_frame<'a>(
        &'a mut self,
        undo: TagUndoSlot<'a>,
    ) -> LiveTagsMut<'a> {
        cold_tags_mut(&mut self.cold, Some(undo))
    }

    /// Puts back an exact pre-frame tag set, bucket history included.
    pub(crate) fn restore_tags(&mut self, undo: BodyUndoTags) {
        cold_restore_tags(&mut self.cold, undo);
    }

    /// The level is at rest: the tracker has read this body's dirty slots.
    pub fn clear_synced_dirty_at_rest(&mut self, _rest: &crate::lan::track::LevelAtRest) {
        self.base.synced_mut().clear_dirty();
        self.synced.header.dirty = 0;
    }

    /// Writes every live synced slot of the player, marking a slot's dirty bit only when its value changed.
    pub fn sync_live_metadata(&mut self, input: &LivePlayerSyncedInput<'_>) {
        let motion = &self.motion;
        let base = self.base.synced_mut();
        let flags = [
            (motion.is_on_fire(), SHARED_FLAG_ON_FIRE),
            (input.sneaking, SHARED_FLAG_SHIFT_KEY_DOWN),
            (motion.sprinting, SHARED_FLAG_SPRINTING),
            (motion.swimming, SHARED_FLAG_SWIMMING),
            (input.invisible, SHARED_FLAG_INVISIBLE),
            (input.glowing, SHARED_FLAG_GLOWING),
            (motion.fall_flying, SHARED_FLAG_FALL_FLYING),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(0, |bits, (_, mask)| bits | mask);
        if base.shared_flags != flags {
            base.shared_flags = flags;
            base.mark_dirty(BASE_SLOT_SHARED_FLAGS);
        }
        if base.air != motion.air {
            base.air = motion.air;
            base.mark_dirty(BASE_SLOT_AIR_SUPPLY);
        }
        let pose = EntityPose::from_id(input.pose.id());
        if base.pose != pose {
            base.pose = pose;
            base.mark_dirty(BASE_SLOT_POSE);
        }
        if base.ticks_frozen != motion.ticks_frozen {
            base.ticks_frozen = motion.ticks_frozen;
            base.mark_dirty(BASE_SLOT_TICKS_FROZEN);
        }
        let SyncedSlotsMut {
            header,
            living,
            avatar,
            player,
        } = SyncedSlotsMut::of(&mut self.synced);
        let living_flags = input.living_flags;
        store_slot(
            &mut living.data_living_entity_flags,
            living_flags,
            header,
            8,
        );
        store_slot(
            &mut living.data_health_id,
            motion.health.health(),
            header,
            9,
        );
        store_particles(living, input.effect_particles, header);
        store_slot(
            &mut living.data_effect_ambience_id,
            input.ambient,
            header,
            11,
        );
        store_slot(&mut living.data_arrow_count_id, input.stuck.0, header, 12);
        store_slot(&mut living.data_stinger_count_id, input.stuck.1, header, 13);
        store_slot(&mut living.sleeping_pos_id, input.sleeping, header, 14);
        let main_hand = SlotHumanoidArm(input.main_hand);
        store_slot(&mut avatar.data_player_main_hand, main_hand, header, 15);
        let skin_parts = input.skin_parts as i8;
        store_slot(
            &mut avatar.data_player_mode_customisation,
            skin_parts,
            header,
            16,
        );
        let absorption = motion.health.absorption();
        store_slot(
            &mut player.data_player_absorption_id,
            absorption,
            header,
            17,
        );
        store_slot(&mut player.data_score_id, input.score, header, 18);
        let [left, right] = input.shoulders.map(|variant| variant.map(|v| v as u32));
        store_slot(&mut player.data_shoulder_parrot_left, left, header, 19);
        store_slot(&mut player.data_shoulder_parrot_right, right, header, 20);
    }

    /// Sets main-hand and skin-layer slots on a fresh body without dirtying them: the first pairing carries them.
    pub fn init_client_info(&mut self, main_hand: i32, skin_parts: u8) {
        let SyncedSlotsMut { avatar, .. } = SyncedSlotsMut::of(&mut self.synced);
        avatar.data_player_main_hand = SlotHumanoidArm(main_hand);
        avatar.data_player_mode_customisation = skin_parts as i8;
    }

    /// Applies `ClientInformation` slots and forces dirty bits for fields that changed.
    pub fn apply_client_info(
        &mut self,
        main_hand: i32,
        main_hand_changed: bool,
        skin_parts: u8,
        skin_parts_changed: bool,
    ) {
        let SyncedSlotsMut { header, avatar, .. } = SyncedSlotsMut::of(&mut self.synced);
        store_slot(
            &mut avatar.data_player_main_hand,
            SlotHumanoidArm(main_hand),
            header,
            15,
        );
        if main_hand_changed {
            header.mark_dirty(SyncedHeader::bit_of(15));
        }
        store_slot(
            &mut avatar.data_player_mode_customisation,
            skin_parts as i8,
            header,
            16,
        );
        if skin_parts_changed {
            header.mark_dirty(SyncedHeader::bit_of(16));
        }
    }
}

/// What a player's synced slots say beyond what its own body holds: the input of `PlayerEntity::sync_live_metadata`.
#[derive(Clone, Copy, Debug)]
pub struct LivePlayerSyncedInput<'a> {
    /// `Entity.isShiftKeyDown`.
    pub sneaking: bool,
    pub invisible: bool,
    pub glowing: bool,
    pub pose: Pose,
    pub living_flags: i8,
    /// The visible effects' particles in order, as `DATA_EFFECT_PARTICLES` carries them.
    pub effect_particles: &'a Particles,
    pub ambient: bool,
    /// `DATA_ARROW_COUNT_ID` and `DATA_STINGER_COUNT_ID`.
    pub stuck: (i32, i32),
    pub sleeping: Option<[i32; 3]>,
    /// `HumanoidArm` id.
    pub main_hand: i32,
    /// `PlayerModelPart` bits.
    pub skin_parts: u8,
    pub score: i32,
    pub shoulders: [Option<i32>; 2],
}

/// The class slots of a player's synced storage, borrowed apart.
struct SyncedSlotsMut<'a> {
    header: &'a mut SyncedHeader,
    living: &'a mut LivingSlots,
    avatar: &'a mut AvatarSlots,
    player: &'a mut PlayerSlots,
}

impl<'a> SyncedSlotsMut<'a> {
    fn of(slots: &'a mut PlayerSyncedSlots) -> Self {
        Self {
            header: &mut slots.header,
            living: &mut slots.living,
            avatar: &mut slots.avatar,
            player: &mut slots.player,
        }
    }
}

/// Stores `new` when it differs by the slot type's Java equality and marks its header bit.
fn store_slot<T: SlotValue>(slot: &mut T, new: T, header: &mut SyncedHeader, index: u8) {
    if !T::java_eq(slot, &new) {
        *slot = new;
        header.mark_dirty(SyncedHeader::bit_of(index));
    }
}

/// A new list is a new object only when the effects' particles changed, as vanilla recomputes them only then.
fn store_particles(living: &mut LivingSlots, particles: &Particles, header: &mut SyncedHeader) {
    let held = &living.data_effect_particles.value().0;
    let same = held.len() == particles.len()
        && held
            .iter()
            .zip(particles.iter())
            .all(|(held, new)| held.value().0 == *new);
    if same {
        return;
    }
    living.data_effect_particles = if particles.is_empty() {
        Identified::canonical()
    } else {
        Identified::fresh(SlotParticles(
            particles
                .iter()
                .map(|p| Identified::fresh(SlotParticle(p.into_owned())))
                .collect(),
        ))
    };
    header.mark_dirty(SyncedHeader::bit_of(10));
}

enum BodyStateInner {
    Bodyless(Bodyless),
    Staging {
        body: Box<PlayerEntity>,
        pending: Bodyless,
        guard: Option<BodyGuard>,
    },
    Live {
        entity: Box<PlayerEntity>,
        guard: BodyGuard,
    },
}

static NEXT_BODY_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_body_owner() -> u64 {
    NEXT_BODY_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// An opaque detached body bound to the record and guard that minted it.
pub struct TakenBody {
    owner_id: u64,
    guard: BodyGuard,
    entity: Box<PlayerEntity>,
}

impl TakenBody {
    pub fn entity(&self) -> &PlayerEntity {
        &self.entity
    }

    pub fn motion(&self) -> &PlayerMotion {
        &self.entity.motion
    }

    pub fn motion_mut(&mut self) -> &mut PlayerMotion {
        &mut self.entity.motion
    }

    pub fn guard(&self) -> BodyGuard {
        self.guard
    }

    pub fn into_entity(self) -> Box<PlayerEntity> {
        self.entity
    }

    pub fn into_motion(self) -> PlayerMotion {
        self.entity.motion
    }
}

struct SavedScopedBody {
    previous: BodyStateInner,
    previous_taken_guard: Option<BodyGuard>,
}

impl BodyStateInner {
    fn empty() -> Self {
        Self::Bodyless(Bodyless::at([0.0; 3]))
    }

    fn collision_exclusions_mut(&mut self) -> &mut CollisionExclusions {
        match self {
            BodyStateInner::Live { entity, .. } => &mut entity.motion.collision_exclusions,
            BodyStateInner::Staging { pending, .. } | BodyStateInner::Bodyless(pending) => {
                &mut pending.collision_exclusions
            }
        }
    }
}

/// A record's opaque body state and current live guard; `Bodyless` and `Staging` route effective reads and writes to held values until `settle`.
pub struct BodyState {
    owner_id: u64,
    inner: BodyStateInner,
    next_guard: Option<BodyGuard>,
    taken_guard: Option<BodyGuard>,
    scoped_saved: Option<Box<SavedScopedBody>>,
}

impl Default for BodyState {
    fn default() -> Self {
        Self::bodyless(Bodyless::at([0.0; 3]))
    }
}

impl BodyState {
    pub fn bodyless(held: Bodyless) -> Self {
        Self {
            owner_id: next_body_owner(),
            inner: BodyStateInner::Bodyless(held),
            next_guard: Some(BodyGuard::FIRST),
            taken_guard: None,
            scoped_saved: None,
        }
    }

    pub fn live(motion: PlayerMotion) -> Self {
        Self::from_entity(Box::new(PlayerEntity::new(motion)))
    }

    pub fn live_boxed(motion: Box<PlayerMotion>) -> Self {
        Self::live(*motion)
    }

    pub fn from_entity(entity: Box<PlayerEntity>) -> Self {
        Self {
            owner_id: next_body_owner(),
            inner: BodyStateInner::Live {
                entity,
                guard: BodyGuard::FIRST,
            },
            next_guard: BodyGuard::FIRST.next(),
            taken_guard: None,
            scoped_saved: None,
        }
    }

    fn allocate_guard(&mut self) -> BodyGuard {
        let guard = self
            .next_guard
            .expect("a record's body guard serial exhausted");
        self.next_guard = guard.next();
        guard
    }

    /// The guard of the record's currently settled body, or `None` while bodyless or staging.
    pub fn current_guard(&self) -> Option<BodyGuard> {
        match &self.inner {
            BodyStateInner::Live { guard, .. } => Some(*guard),
            _ => None,
        }
    }

    /// The held values of a record with no settled body.
    fn held(&self) -> Option<&Bodyless> {
        match &self.inner {
            BodyStateInner::Bodyless(held) | BodyStateInner::Staging { pending: held, .. } => {
                Some(held)
            }
            BodyStateInner::Live { .. } => None,
        }
    }

    fn held_mut(&mut self) -> Option<&mut Bodyless> {
        match &mut self.inner {
            BodyStateInner::Bodyless(held) | BodyStateInner::Staging { pending: held, .. } => {
                Some(held)
            }
            BodyStateInner::Live { .. } => None,
        }
    }

    /// The effective collision exclusions for this state without exposing internal variants.
    pub fn collision_exclusions_mut(&mut self) -> &mut CollisionExclusions {
        self.inner.collision_exclusions_mut()
    }

    /// The settled body's motion; none for `Bodyless` and `Staging`, whose defaults never leak.
    pub fn as_ref(&self) -> Option<&PlayerMotion> {
        self.entity().map(|entity| &entity.motion)
    }

    pub fn as_mut(&mut self) -> Option<&mut PlayerMotion> {
        self.entity_mut().map(|entity| &mut entity.motion)
    }

    pub fn as_deref(&self) -> Option<&PlayerMotion> {
        self.as_ref()
    }

    pub fn as_deref_mut(&mut self) -> Option<&mut PlayerMotion> {
        self.as_mut()
    }

    pub fn is_some(&self) -> bool {
        matches!(self.inner, BodyStateInner::Live { .. })
    }

    pub fn is_none(&self) -> bool {
        !self.is_some()
    }

    pub fn iter(&self) -> std::option::IntoIter<&PlayerMotion> {
        self.as_ref().into_iter()
    }

    pub fn entity(&self) -> Option<&PlayerEntity> {
        match &self.inner {
            BodyStateInner::Live { entity, .. } => Some(&**entity),
            _ => None,
        }
    }

    fn entity_mut(&mut self) -> Option<&mut PlayerEntity> {
        match &mut self.inner {
            BodyStateInner::Live { entity, .. } => Some(&mut **entity),
            _ => None,
        }
    }

    /// Clears the settled body's dirty synced slots once the tracker has read them.
    pub fn clear_synced_dirty_at_rest(&mut self, rest: &crate::lan::track::LevelAtRest) {
        if let Some(entity) = self.entity_mut() {
            entity.clear_synced_dirty_at_rest(rest);
        }
    }

    pub fn staging_entity(&self) -> Option<&PlayerEntity> {
        match &self.inner {
            BodyStateInner::Staging { body, .. } => Some(&**body),
            _ => None,
        }
    }

    fn staging_entity_mut(&mut self) -> Option<&mut PlayerEntity> {
        match &mut self.inner {
            BodyStateInner::Staging { body, .. } => Some(&mut **body),
            _ => None,
        }
    }

    /// Whether a body is installed and its held values are not applied yet.
    pub fn is_staging(&self) -> bool {
        matches!(self.inner, BodyStateInner::Staging { .. })
    }

    /// Installs a new live body with a fresh guard; panics unless bodyless so a live body and its tags are never silently replaced.
    pub fn set_live(&mut self, motion: PlayerMotion) {
        assert!(
            matches!(self.inner, BodyStateInner::Bodyless(_)),
            "a guest record gets one body at a time"
        );
        let guard = self.allocate_guard();
        self.taken_guard = None;
        self.inner = BodyStateInner::Live {
            entity: Box::new(PlayerEntity::new(motion)),
            guard,
        };
    }

    pub fn set_live_boxed(&mut self, motion: Box<PlayerMotion>) {
        self.set_live(*motion);
    }

    /// Puts back the exact detached body `take_live` minted for this record; panics on owner or guard mismatch.
    pub fn restore_taken(&mut self, taken: TakenBody) {
        assert!(
            matches!(self.inner, BodyStateInner::Bodyless(_)),
            "a guest record gets one body at a time"
        );
        assert_eq!(
            taken.owner_id, self.owner_id,
            "restore_taken requires a body removed from this record"
        );
        let guard = self
            .taken_guard
            .take()
            .expect("restore_taken requires a body removed by take_live");
        assert_eq!(
            taken.guard, guard,
            "restore_taken guard does not match the detached body"
        );
        self.inner = BodyStateInner::Live {
            entity: taken.entity,
            guard,
        };
    }

    /// Goes bodyless with the last values (and tags) the body held, or keeps the held ones; a bodyless state stays as it is.
    pub fn clear(&mut self) {
        self.taken_guard = None;
        match std::mem::replace(&mut self.inner, BodyStateInner::empty()) {
            BodyStateInner::Live { entity, .. } => {
                self.inner = BodyStateInner::Bodyless(Bodyless::left_by(&entity));
            }
            BodyStateInner::Staging { pending, .. } => {
                self.inner = BodyStateInner::Bodyless(pending);
            }
            bodyless @ BodyStateInner::Bodyless(_) => self.inner = bodyless,
        }
    }

    /// Removes a settled body as an opaque record-bound capability while leaving `Bodyless::left_by` on the record.
    pub fn take_live(&mut self) -> Option<TakenBody> {
        if !self.is_some() {
            return None;
        }
        match std::mem::replace(&mut self.inner, BodyStateInner::empty()) {
            BodyStateInner::Live { entity, guard } => {
                self.taken_guard = Some(guard);
                self.inner = BodyStateInner::Bodyless(Bodyless::left_by(&entity));
                Some(TakenBody {
                    owner_id: self.owner_id,
                    guard,
                    entity,
                })
            }
            _ => unreachable!("checked live above"),
        }
    }

    /// Installs a temporary live body with a fresh guard from this record's issuer while saving the prior state.
    pub fn enter_scoped_temporary(&mut self, mut motion: PlayerMotion) {
        assert!(
            self.scoped_saved.is_none(),
            "nested scoped temporary body on the same record"
        );
        std::mem::swap(
            self.inner.collision_exclusions_mut(),
            &mut motion.collision_exclusions,
        );
        let guard = self.allocate_guard();
        let previous = std::mem::replace(
            &mut self.inner,
            BodyStateInner::Live {
                entity: Box::new(PlayerEntity::new(motion)),
                guard,
            },
        );
        let previous_taken_guard = self.taken_guard.take();
        self.scoped_saved = Some(Box::new(SavedScopedBody {
            previous,
            previous_taken_guard,
        }));
    }

    /// Restores the state saved by `enter_scoped_temporary` without rewinding the record's guard issuer.
    pub fn exit_scoped_temporary(&mut self) {
        let mut saved = self
            .scoped_saved
            .take()
            .expect("exit_scoped_temporary requires an active scoped temporary body");
        std::mem::swap(
            self.inner.collision_exclusions_mut(),
            saved.previous.collision_exclusions_mut(),
        );
        self.inner = saved.previous;
        self.taken_guard = saved.previous_taken_guard;
    }

    /// Installs a new body beside the held values; they stay pending until `settle`. Panics unless the state is `Bodyless`.
    pub fn stage(&mut self, entity: Box<PlayerEntity>) {
        assert!(
            matches!(self.inner, BodyStateInner::Bodyless(_)),
            "a guest record gets one body at a time"
        );
        let BodyStateInner::Bodyless(pending) =
            std::mem::replace(&mut self.inner, BodyStateInner::empty())
        else {
            unreachable!("checked bodyless above");
        };
        self.taken_guard = None;
        self.inner = BodyStateInner::Staging {
            body: entity,
            pending,
            guard: None,
        };
    }

    /// Captures a settled body's values as pending (the loader and import); a no-op unless live.
    pub fn restage(&mut self) {
        if matches!(self.inner, BodyStateInner::Live { .. }) {
            let BodyStateInner::Live { entity, guard } =
                std::mem::replace(&mut self.inner, BodyStateInner::empty())
            else {
                unreachable!("checked live above");
            };
            let pending = Bodyless::of_entity(&entity);
            self.inner = BodyStateInner::Staging {
                body: entity,
                pending,
                guard: Some(guard),
            };
        }
    }

    /// Applies the pending values to the staged body and goes live; returns the body's food as `food_heard`. A no-op unless staging.
    pub fn settle_with(&mut self, health: HealthApply) -> Option<(i32, f32)> {
        if !self.is_staging() {
            return None;
        }
        let BodyStateInner::Staging {
            mut body,
            pending,
            guard,
        } = std::mem::replace(&mut self.inner, BodyStateInner::empty())
        else {
            unreachable!("checked staging above");
        };
        pending.apply_to(&mut body.motion, health);
        body.cold.set_initial_tags(pending.tags);
        let food = &body.motion.health.food;
        let heard = (food.food, food.saturation);
        let guard = guard.unwrap_or_else(|| self.allocate_guard());
        self.taken_guard = None;
        self.inner = BodyStateInner::Live {
            entity: body,
            guard,
        };
        Some(heard)
    }

    pub fn settle(&mut self) {
        self.settle_with(HealthApply::Always);
    }
}

/// The body of one record and the values it holds while it has none or a new one is not settled.
pub struct BodyCell<'a> {
    state: &'a mut BodyState,
    food_heard: &'a mut (i32, f32),
}

#[derive(Clone, Copy)]
pub struct BodyRef<'a> {
    state: &'a BodyState,
}

impl<'a> BodyCell<'a> {
    pub fn new(state: &'a mut BodyState, food_heard: &'a mut (i32, f32)) -> Self {
        Self { state, food_heard }
    }

    pub fn reborrow(&mut self) -> BodyCell<'_> {
        BodyCell {
            state: &mut *self.state,
            food_heard: &mut *self.food_heard,
        }
    }

    pub fn view(&self) -> BodyRef<'_> {
        BodyRef { state: self.state }
    }

    pub fn state(&self) -> &BodyState {
        self.state
    }

    pub fn current_guard(&self) -> Option<BodyGuard> {
        self.state.current_guard()
    }

    /// The settled body only: a staging body's defaults are not its values.
    pub fn motion(&self) -> Option<&PlayerMotion> {
        self.state.entity().map(|entity| &entity.motion)
    }

    pub fn motion_mut(&mut self) -> Option<&mut PlayerMotion> {
        self.state.entity_mut().map(|entity| &mut entity.motion)
    }

    /// The settled body's entity: the one live player whose synced slots the tracker reads.
    pub fn entity_mut(&mut self) -> Option<&mut PlayerEntity> {
        self.state.entity_mut()
    }

    pub fn clear_synced_dirty_at_rest(&mut self, rest: &crate::lan::track::LevelAtRest) {
        self.state.clear_synced_dirty_at_rest(rest);
    }

    /// The settled body for as long as the borrow of the record lasts.
    pub fn into_motion_mut(self) -> Option<&'a mut PlayerMotion> {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => Some(&mut entity.motion),
            _ => None,
        }
    }

    /// Mints the record's settled body only when `player.guard` matches the record's own live guard.
    fn into_bound(self, player: PlayerBody) -> Option<BoundPlayerBody<'a>> {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, guard } if *guard == player.guard => {
                Some(BoundPlayerBody::mint(player, entity))
            }
            _ => None,
        }
    }

    /// The loader's body, settled or staged, never a body-less record's held values.
    pub fn loading_motion_mut(&mut self) -> Option<&mut PlayerMotion> {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } | BodyStateInner::Staging { body: entity, .. } => {
                Some(&mut entity.motion)
            }
            BodyStateInner::Bodyless(_) => None,
        }
    }

    /// A body is installed and its Bodyless values are not applied yet.
    pub fn pending(&self) -> bool {
        self.state.is_staging()
    }

    pub fn set_position(&mut self, at: [f64; 3]) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                let [x, y, z] = at;
                entity.motion.position = Vec3::new(x, y, z);
            }
            _ => self.state.held_mut().expect("not live").position = at,
        }
    }

    pub fn set_on_ground(&mut self, on_ground: bool) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.ground.on_ground = on_ground,
            _ => self.state.held_mut().expect("not live").on_ground = on_ground,
        }
    }

    pub fn set_sprinting(&mut self, sprinting: bool) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.sprinting = sprinting,
            _ => self.state.held_mut().expect("not live").sprinting = sprinting,
        }
    }

    pub fn set_fall_flying(&mut self, fall_flying: bool) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.fall_flying = fall_flying,
            _ => self.state.held_mut().expect("not live").fall_flying = fall_flying,
        }
    }

    /// Writes the held values unless live; on a settled body, `set_loaded_health` only when the bits differ.
    pub fn set_health(&mut self, health: f32) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                if entity.motion.health.health().to_bits() != health.to_bits() {
                    entity.motion.set_loaded_health(health);
                }
            }
            _ => self.state.held_mut().expect("not live").health = health,
        }
    }

    /// Also sets `food_heard = (food, saturation)`: a setter's change is not heard by the mods.
    pub fn set_food(&mut self, food: i32, saturation: f32) {
        *self.food_heard = (food, saturation);
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                let eaten = &mut entity.motion.health.food;
                (eaten.food, eaten.saturation) = (food, saturation);
            }
            _ => {
                let held = self.state.held_mut().expect("not live");
                (held.food, held.saturation) = (food, saturation);
            }
        }
    }

    /// Writes the food level alone, saturation kept; `food_heard` follows as `set_food` does.
    pub fn set_food_level(&mut self, food: i32) {
        let saturation = self.view().saturation();
        self.set_food(food, saturation);
    }

    /// Writes the saturation alone, food level kept; `food_heard` follows as `set_food` does.
    pub fn set_saturation(&mut self, saturation: f32) {
        let food = self.view().food();
        self.set_food(food, saturation);
    }

    pub fn set_exhaustion(&mut self, exhaustion: f32) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                entity.motion.health.food.exhaustion = exhaustion
            }
            _ => self.state.held_mut().expect("not live").exhaustion = Some(exhaustion),
        }
    }

    /// Runs a vanilla food-data mutation (`eat`, exhaustion, ...) on the effective food values: a settled body's own, else the held ones, which `settle` keeps verbatim.
    pub fn edit_food(&mut self, write: impl FnOnce(&mut sunrise_world::food::FoodData)) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => write(&mut entity.motion.health.food),
            _ => {
                let held = self.state.held_mut().expect("not live");
                let mut food = sunrise_world::food::FoodData {
                    food: held.food,
                    saturation: held.saturation,
                    exhaustion: held.exhaustion.unwrap_or(0.0),
                    timer: 0,
                };
                write(&mut food);
                held.food = food.food;
                held.saturation = food.saturation;
                held.exhaustion = Some(food.exhaustion);
            }
        }
    }

    /// `Player.causeFoodExhaustion`: a settled body's abilities gate it; held values have none to consult.
    pub fn cause_food_exhaustion(&mut self, amount: f32) {
        if let Some(entity) = self.state.entity_mut() {
            entity.motion.cause_food_exhaustion(amount);
        } else {
            self.edit_food(|food| food.add_exhaustion(amount));
        }
    }

    pub fn set_impulse_grace(&mut self, grace: Option<i32>) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                if let Some(grace) = grace {
                    entity.motion.impulse.reset_grace_time = grace;
                }
            }
            _ => self.state.held_mut().expect("not live").impulse_grace = grace,
        }
    }

    pub fn set_fall_particles(&mut self, fall_particles: Option<bool>) {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                if let Some(fall_particles) = fall_particles {
                    entity.motion.spawn_extra_particles_on_fall = fall_particles;
                }
            }
            _ => {
                self.state.held_mut().expect("not live").fall_particles = fall_particles;
            }
        }
    }

    pub fn collision_exclusions(&self) -> &CollisionExclusions {
        self.view().collision_exclusions()
    }

    /// The set a staging or body-less record holds, else the body's: the one value movement and the mods read.
    pub fn collision_exclusions_mut(&mut self) -> &mut CollisionExclusions {
        self.state.collision_exclusions_mut()
    }

    /// The tags a mod or command reads, in set traversal order.
    pub fn tags(&self) -> EntityTags<'_> {
        self.view().tags()
    }

    /// The one write borrow of the effective tag set: the body's cold set when live, else the held set.
    pub fn tags_mut(&mut self) -> LiveTagsMut<'_> {
        match &mut self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.tag_authority(),
            BodyStateInner::Bodyless(held) | BodyStateInner::Staging { pending: held, .. } => {
                LiveTagsMut::new(&mut held.tags, None)
            }
        }
    }

    /// The loader and import: values written next stay pending until `settle` (keeps attributes-before-health).
    pub fn stage(&mut self) {
        self.state.restage();
    }

    /// Panics if a body exists. Keeps the Bodyless as pending; the caller settles.
    pub fn install(
        &mut self,
        make: impl FnOnce(&Bodyless) -> Box<PlayerMotion>,
    ) -> &mut PlayerMotion {
        let made = match &self.state.inner {
            BodyStateInner::Bodyless(held) => make(held),
            _ => panic!("a guest record gets one body at a time"),
        };
        self.state.stage(Box::new(PlayerEntity::new(*made)));
        &mut self.state.staging_entity_mut().expect("just staged").motion
    }

    /// Applies a pending Bodyless with `apply_to`, drops it, sets `food_heard`. A no-op if nothing is pending.
    pub fn settle(&mut self, health: HealthApply) {
        if let Some(heard) = self.state.settle_with(health) {
            *self.food_heard = heard;
        }
    }

    /// Removes the body, staged or settled, and leaves `Bodyless::left_by` unless values are pending.
    pub fn take_entity(&mut self) -> Option<Box<PlayerEntity>> {
        self.state.taken_guard = None;
        match std::mem::replace(&mut self.state.inner, BodyStateInner::empty()) {
            BodyStateInner::Live { entity, .. } => {
                self.state.inner = BodyStateInner::Bodyless(Bodyless::left_by(&entity));
                Some(entity)
            }
            BodyStateInner::Staging { body, pending, .. } => {
                self.state.inner = BodyStateInner::Bodyless(pending);
                Some(body)
            }
            bodyless @ BodyStateInner::Bodyless(_) => {
                self.state.inner = bodyless;
                None
            }
        }
    }

    /// `take_entity`'s motion alone.
    pub fn take(&mut self) -> Option<Box<PlayerMotion>> {
        self.take_entity().map(|entity| Box::new(entity.motion))
    }

    /// Installs a temporary live body with a fresh guard from this record's issuer while saving the prior state.
    pub fn enter_scoped_temporary(&mut self, motion: PlayerMotion) {
        self.state.enter_scoped_temporary(motion);
    }

    /// Restores the state saved by `enter_scoped_temporary` without rewinding the record's guard issuer.
    pub fn exit_scoped_temporary(&mut self) {
        self.state.exit_scoped_temporary();
    }
}

impl<'a> BodyRef<'a> {
    pub fn new(state: &'a BodyState) -> Self {
        Self { state }
    }

    pub fn state(&self) -> &'a BodyState {
        self.state
    }

    pub fn current_guard(&self) -> Option<BodyGuard> {
        self.state.current_guard()
    }

    /// The settled body only: a staging body's defaults are not its values.
    pub fn motion(&self) -> Option<&'a PlayerMotion> {
        self.state.entity().map(|entity| &entity.motion)
    }

    pub fn pending(&self) -> bool {
        self.state.is_staging()
    }

    pub fn position(&self) -> [f64; 3] {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                let p = entity.motion.position;
                [p.x, p.y, p.z]
            }
            _ => self.state.held().expect("not live").position,
        }
    }

    pub fn on_ground(&self) -> bool {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.ground.on_ground,
            _ => self.state.held().expect("not live").on_ground,
        }
    }

    pub fn sprinting(&self) -> bool {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.sprinting,
            _ => self.state.held().expect("not live").sprinting,
        }
    }

    pub fn fall_flying(&self) -> bool {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.fall_flying,
            _ => self.state.held().expect("not live").fall_flying,
        }
    }

    pub fn health(&self) -> f32 {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.health.health(),
            _ => self.state.held().expect("not live").health,
        }
    }

    pub fn food(&self) -> i32 {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.health.food.food,
            _ => self.state.held().expect("not live").food,
        }
    }

    pub fn saturation(&self) -> f32 {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.health.food.saturation,
            _ => self.state.held().expect("not live").saturation,
        }
    }

    /// A staged exhaustion wins; else the staging body's own, else a body-less record's zero.
    pub fn exhaustion(&self) -> f32 {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.motion.health.food.exhaustion,
            BodyStateInner::Staging { body, pending, .. } => pending
                .exhaustion
                .unwrap_or(body.motion.health.food.exhaustion),
            BodyStateInner::Bodyless(held) => held.exhaustion.unwrap_or(0.0),
        }
    }

    /// What the record holds for `impulse.reset_grace_time` (a pending value wins at settle), else the body's.
    pub fn impulse_grace(&self) -> Option<i32> {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => Some(entity.motion.impulse.reset_grace_time),
            BodyStateInner::Staging { body, pending, .. } => pending
                .impulse_grace
                .or(Some(body.motion.impulse.reset_grace_time)),
            BodyStateInner::Bodyless(held) => held.impulse_grace,
        }
    }

    /// What the record holds for `spawn_extra_particles_on_fall` (a pending value wins at settle), else the body's.
    pub fn fall_particles(&self) -> Option<bool> {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => {
                Some(entity.motion.spawn_extra_particles_on_fall)
            }
            BodyStateInner::Staging { body, pending, .. } => pending
                .fall_particles
                .or(Some(body.motion.spawn_extra_particles_on_fall)),
            BodyStateInner::Bodyless(held) => held.fall_particles,
        }
    }

    pub fn collision_exclusions(&self) -> &'a CollisionExclusions {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => &entity.motion.collision_exclusions,
            _ => &self.state.held().expect("not live").collision_exclusions,
        }
    }

    /// The effective tags: the held set until `settle`, else the body's cold set.
    pub fn tags(&self) -> EntityTags<'a> {
        TagAuthority::view(self.tags_set())
    }

    /// The one tag set of this player: the body's cold set when live, else the held set.
    pub fn tags_set(&self) -> &'a TagSet {
        match &self.state.inner {
            BodyStateInner::Live { entity, .. } => entity.cold.tags(),
            _ => &self.state.held().expect("not live").tags,
        }
    }
}

/// One guest's body state, wherever its record lives (slot or turn boxes).
pub struct BodyParts<'a> {
    pub body: BodyCell<'a>,
    pub yaw: &'a mut f32,
    pub pitch: &'a mut f32,
    pub known_movement: &'a mut Vec3,
    pub presence: &'a mut PlayerPresence,
    pub carry: &'a mut BodyCarry,
    pub death: &'a mut DeathState,
}

#[derive(Clone, Copy)]
pub struct BodyPartsRef<'a> {
    pub body: BodyRef<'a>,
    pub yaw: f32,
    pub pitch: f32,
    pub known_movement: Vec3,
    pub presence: &'a PlayerPresence,
    pub carry: &'a BodyCarry,
    pub death: DeathState,
}

impl<'a> BodyParts<'a> {
    pub fn reborrow(&mut self) -> BodyParts<'_> {
        BodyParts {
            body: self.body.reborrow(),
            yaw: &mut *self.yaw,
            pitch: &mut *self.pitch,
            known_movement: &mut *self.known_movement,
            presence: &mut *self.presence,
            carry: &mut *self.carry,
            death: &mut *self.death,
        }
    }

    pub fn view(&self) -> BodyPartsRef<'_> {
        BodyPartsRef {
            body: self.body.view(),
            yaw: *self.yaw,
            pitch: *self.pitch,
            known_movement: *self.known_movement,
            presence: &*self.presence,
            carry: &*self.carry,
            death: *self.death,
        }
    }

    /// `ServerPlayer.restoreFrom`: the next body starts from the old one's attributes (all with `restore_all`, else base values).
    pub fn take_body(&mut self, restore_all: bool) -> Option<Box<PlayerMotion>> {
        if !restore_all {
            self.carry.carried_tick_count = None;
            self.carry.carried_body_yaw = Some(0.0);
            self.carry.carried_hit = None;
            self.carry.carried_last_hurt_mob = None;
            self.death.death_canceled = false;
            self.death.death_time = 0;
        }
        let mut m = self.body.take()?;
        self.carry.carried_attributes = Some(m.carried_attributes(restore_all));
        if restore_all {
            self.carry.carried_tick_count = Some(m.health.tick_count);
            self.carry.carried_body_yaw = Some(m.body_yaw);
            self.carry.carried_hit = m.health.accepted_hit.take();
            self.carry.carried_last_hurt_mob = m.health.last_hurt_mob.take();
        } else {
            self.carry.carried_tick_count = None;
        }
        Some(m)
    }

    /// A fresh record's place: `set_position(at)`, `presence.previous_position = at`.
    pub fn seed(&mut self, at: [f64; 3]) {
        self.body.set_position(at);
        self.presence.previous_position = at;
    }
}

/// Lends player bodies by key; `None` = stale key, or a record this store cannot reach (as `PlayerRecords`).
pub trait PlayerBodies: PlayerRecords {
    fn body_parts(&mut self, key: PlayerKey) -> Option<BodyParts<'_>>;
    fn body_view(&self, key: PlayerKey) -> Option<BodyPartsRef<'_>>;
    /// Items and body of one record at once (disjoint borrows).
    fn both(&mut self, key: PlayerKey) -> Option<(PlayerParts<'_>, BodyParts<'_>)>;

    /// The exact identity of `key`'s current settled body, minted from the record's own live guard.
    fn current_player_body(&self, key: PlayerKey) -> Option<PlayerBody> {
        let guard = self.body_view(key)?.body.current_guard()?;
        Some(PlayerBody { key, guard })
    }

    /// The one mint of `BoundPlayerBody`: `player.key` picks the record and refuses any guard that does not match its current settled body.
    fn bind_player_body(&mut self, player: PlayerBody) -> Option<BoundPlayerBody<'_>> {
        self.body_parts(player.key)?.body.into_bound(player)
    }
}

/// A guest row, its record's items, body, progression and mode: the read shape for reach, projection, hits and mod reads.
#[derive(Clone, Copy)]
pub struct GuestRead<'a> {
    pub row: &'a Guest,
    pub player: PlayerPartsRef<'a>,
    pub body: BodyPartsRef<'a>,
    pub progress: ProgressPartsRef<'a>,
    pub mode: ModePartsRef<'a>,
}

impl std::ops::Deref for GuestRead<'_> {
    type Target = Guest;

    fn deref(&self) -> &Guest {
        self.row
    }
}

impl<'a> GuestRead<'a> {
    pub fn of(row: &'a Guest, players: &'a impl PlayerProgress) -> Option<Self> {
        let (player, body, progress, mode) = players.all_view(row.player)?;
        Some(Self {
            row,
            player,
            body,
            progress,
            mode,
        })
    }

    pub fn spectator(&self) -> bool {
        self.mode.spectator()
    }

    pub fn creative(&self) -> bool {
        self.mode.creative()
    }

    pub fn game_mode(&self) -> i32 {
        self.mode.game_mode()
    }

    pub fn view(&self) -> GuestView<'a> {
        GuestView {
            row: self.row,
            player: self.player,
        }
    }

    pub fn position(&self) -> [f64; 3] {
        self.body.body.position()
    }

    pub fn eye(&self) -> [f64; 3] {
        self.row.eye(self.body, self.mode)
    }

    pub fn eye_height(&self) -> f64 {
        self.row.eye_height(self.body, self.mode)
    }

    pub fn bounds(&self) -> Aabb {
        self.row.bounds(self.body, self.mode)
    }

    pub fn pose(&self) -> Pose {
        self.row.pose(self.body, self.mode)
    }

    pub fn dimensions(&self) -> Dimensions {
        self.row.dimensions(self.body, self.mode)
    }

    pub fn chunk(&self) -> (i32, i32) {
        self.row.chunk(self.body)
    }

    pub fn ticket_chunk(&self) -> (i32, i32) {
        self.row.ticket_chunk(self.body)
    }

    pub fn client_loaded(&self) -> bool {
        self.row.client_loaded(self.body)
    }

    pub fn body_present(&self) -> bool {
        self.row.body_present(self.body)
    }

    pub fn blocks_building(&self) -> bool {
        self.row.blocks_building(self.body, self.mode)
    }

    pub fn within_block_range(&self, pos: [i32; 3], buffer: f64) -> bool {
        self.row
            .within_block_range(self.body, self.mode, pos, buffer)
    }

    pub fn within_interaction_range(
        &self,
        context: &LoopContext,
        pos: [i32; 3],
        buffer: f64,
    ) -> bool {
        self.row
            .within_interaction_range(context, self.body, self.mode, pos, buffer)
    }
}
