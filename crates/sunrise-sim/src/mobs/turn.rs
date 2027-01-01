//! A mob's synced class slots lent for one turn ([`MobSyncedWork`]) and the views pairing them with its row.

use super::variants::{
    CatSoundVariant, CatVariant, ChickenSoundVariant, ChickenVariant, CowSoundVariant, CowVariant,
    FrogVariant, PigSoundVariant, PigVariant, VariantTables, WolfSoundVariant, WolfVariant,
    ZombieNautilusVariant,
};
use super::{MannequinDescription, Mob, Species, spear_use, sync, villager};
use crate::lan::data::RegistryRef;
use crate::store::base::{
    BaseFlags, DEFAULT_MAX_AIR, EntityBase, EntityPose, RemovalReason, SHARED_FLAG_FALL_FLYING,
    SHARED_FLAG_GLOWING, SHARED_FLAG_INVISIBLE, SHARED_FLAG_ON_FIRE, SHARED_FLAG_SHIFT_KEY_DOWN,
    SHARED_FLAG_SPRINTING, SHARED_FLAG_SWIMMING, SYNCED_BIT_CUSTOM_NAME_VISIBLE,
    SYNCED_BIT_NO_GRAVITY, SYNCED_BIT_SILENT,
};
use crate::store::classes_generated::{
    AbstractChestedHorseC, AbstractFishC, AgeableMobC, AvatarC, AxolotlC, BatC, BoggedC, CatC,
    ChickenC, CowC, EndermanC, EntityC, FoxC, FrogC, GoatC, IronGolemC, LivingEntityC, LivingSlots,
    MannequinC, MannequinSlots, MobC, OcelotC, PigC, SheepC, SnowGolemC, TadpoleC, WardenC, WolfC,
    ZombieNautilusC,
};
use crate::store::cold::{ColdBase, CustomName};
use crate::store::entity_store::{FamilyBody, MobSpeciesSlots, SyncBits};
use crate::store::key::Occupant;
use crate::store::synced::family_slots::default_living_slots;
use crate::store::synced::types::{
    SlotBlockState, SlotComponent, SlotHumanoidArm, SlotPose, SlotResolvableProfile, SlotValue,
    SlotVariantId,
};
use crate::store::synced::write::SyncedMut;
use mod_api::EntityTypeKey;
use std::sync::Arc;
use sunrise_core::nbt::Tag;
use sunrise_protocol::entity_data::{Particle, Profile};

/// The shared-flag bits vanilla `set`s directly; on-fire, swimming and glowing are derived at write-back.
const HELD_SHARED: u8 = SHARED_FLAG_SHIFT_KEY_DOWN
    | SHARED_FLAG_SPRINTING
    | SHARED_FLAG_INVISIBLE
    | SHARED_FLAG_FALL_FLYING;
const LIVING_USING_ITEM: u8 = 1;
const LIVING_OFF_HAND: u8 = 2;
const LIVING_SPIN_ATTACK: u8 = 4;
const HELD_LIVING: u8 = LIVING_OFF_HAND | LIVING_SPIN_ATTACK;
const MOB_NO_AI: u8 = 1;
const MOB_LEFT_HANDED: u8 = 2;
const MOB_AGGRESSIVE: u8 = 4;
const ARM_LEFT: SlotHumanoidArm = SlotHumanoidArm(0);
const ARM_RIGHT: SlotHumanoidArm = SlotHumanoidArm(1);

const D_SHARED: u16 = 1 << 0;
const D_AIR: u16 = 1 << 1;
const D_NAME: u16 = 1 << 2;
const D_NAME_VISIBLE: u16 = 1 << 3;
const D_SILENT: u16 = 1 << 4;
const D_NO_GRAVITY: u16 = 1 << 5;
const D_FROZEN: u16 = 1 << 6;
const D_LIVING: u16 = 1 << 7;
const D_HEALTH: u16 = 1 << 8;
const D_ARROWS: u16 = 1 << 9;
const D_STINGERS: u16 = 1 << 10;
const D_SLEEPING: u16 = 1 << 11;
const D_MOB: u16 = 1 << 12;
const D_SPECIES: u16 = 1 << 13;
const D_AVATAR: u16 = 1 << 14;
const D_ALL: u16 = (1 << 15) - 1;
const D_ENTITY: u16 =
    D_SHARED | D_AIR | D_NAME | D_NAME_VISIBLE | D_SILENT | D_NO_GRAVITY | D_FROZEN;

/// The `Avatar` and `Mannequin` class slots of a mannequin (or a client's player replica).
#[derive(Clone, Debug)]
struct AvatarWork {
    main_hand: SlotHumanoidArm,
    customisation: i8,
    mannequin: Option<MannequinSlots>,
}

/// The mob's synced class slots lent for one turn; [`Self::write_back`] sets only the slots its setters changed.
#[derive(Clone, Debug)]
pub struct MobSyncedWork {
    shared_flags: u8,
    air: i32,
    custom_name: Option<Arc<CustomName>>,
    base_bits: u8,
    ticks_frozen: i32,
    pose: EntityPose,
    living_flags: u8,
    health: f32,
    arrows: i32,
    stingers: i32,
    sleeping_pos: Option<[i32; 3]>,
    mob_flags: u8,
    species: Option<Arc<MobSpeciesSlots>>,
    avatar: Option<Box<AvatarWork>>,
    dirty: u16,
    sync_requests: SyncBits,
    pending_removal: Option<RemovalReason>,
}

fn avatar_parts(body: &FamilyBody) -> Option<(SlotHumanoidArm, i8)> {
    match body {
        FamilyBody::Mannequin(b) => Some((b.main_hand(), b.model_customisation())),
        FamilyBody::PlayerReplica(b) => Some((
            SlotHumanoidArm::from_wire(b.read_plain(AvatarC::DATA_PLAYER_MAIN_HAND.index())?)?,
            i8::from_wire(b.read_plain(AvatarC::DATA_PLAYER_MODE_CUSTOMISATION.index())?)?,
        )),
        _ => None,
    }
}

fn mannequin_of(body: &FamilyBody) -> Option<&MannequinSlots> {
    match body {
        FamilyBody::Mannequin(b) => Some(b.mannequin()),
        _ => None,
    }
}

fn avatar_of(body: &FamilyBody) -> Option<Box<AvatarWork>> {
    let (main_hand, customisation) = avatar_parts(body)?;
    Some(Box::new(AvatarWork {
        main_hand,
        customisation,
        mannequin: mannequin_of(body).cloned(),
    }))
}

fn set_bit(byte: &mut u8, mask: u8, on: bool) -> bool {
    let old = *byte;
    if on {
        *byte |= mask;
    } else {
        *byte &= !mask;
    }
    old != *byte
}

impl MobSyncedWork {
    /// Lends the stored slots of a mob (`None` when `body` has no `LivingEntity` slots).
    pub fn lend(base: &EntityBase, cold: &ColdBase, body: &FamilyBody) -> Option<Self> {
        let living = body.living()?;
        let synced = base.synced();
        Some(Self {
            shared_flags: synced.shared_flags,
            air: synced.air,
            custom_name: cold.custom_name_arc().cloned(),
            base_bits: synced.bits,
            ticks_frozen: synced.ticks_frozen,
            pose: synced.pose,
            living_flags: living.data_living_entity_flags as u8,
            health: living.data_health_id,
            arrows: living.data_arrow_count_id,
            stingers: living.data_stinger_count_id,
            sleeping_pos: living.sleeping_pos_id,
            mob_flags: body.mob().map_or(0, |m| m.data_mob_flags_id as u8),
            species: body.mob_species_arc().cloned(),
            avatar: avatar_of(body),
            dirty: 0,
            sync_requests: SyncBits::EMPTY,
            pending_removal: None,
        })
    }

    /// The slots of `kind` at their `defineSynchedData` defaults, every slot pending write-back.
    pub fn for_kind(kind: EntityTypeKey) -> Self {
        let body = FamilyBody::for_kind(kind);
        let living = default_living_slots();
        Self {
            shared_flags: 0,
            air: DEFAULT_MAX_AIR,
            custom_name: None,
            base_bits: 0,
            ticks_frozen: 0,
            pose: EntityPose::Standing,
            living_flags: 0,
            health: body.health().unwrap_or(living.data_health_id),
            arrows: 0,
            stingers: 0,
            sleeping_pos: None,
            mob_flags: 0,
            species: body.mob_species_arc().cloned(),
            avatar: avatar_of(&body),
            dirty: D_ALL,
            sync_requests: SyncBits::EMPTY,
            pending_removal: None,
        }
    }

    /// The slots `Mob::new` used to start with (full health, 300 air) and the default variant holders.
    pub fn for_mob(m: &Mob, variants: Option<&VariantTables>) -> Self {
        let kind = if m.kind.type_key == mod_api::__private::entity_types::COW
            && m.kind.id != "minecraft:cow"
        {
            mod_api::__private::entity_types::vanilla_key(&m.kind.id).unwrap_or(m.kind.type_key)
        } else {
            m.kind.type_key
        };
        let mut work = Self::for_kind(kind);
        work.health = m.attrs.max_health;
        work.air = m.max_air_supply();
        if m.species() == Species::Shulker {
            work.set_no_gravity(true);
        }
        if let (Some(tables), Some(species)) = (variants, work.species.as_mut()) {
            Arc::make_mut(species).init_default_variants(tables);
        }
        work
    }

    /// Whether [`Self::write_back`] with a clean work set would change a derived slot of `m`'s stored body.
    pub fn derived_needs_sync(
        m: &Mob,
        working: &EntityBase,
        stored: &EntityBase,
        body: &FamilyBody,
    ) -> bool {
        let synced = stored.synced();
        if (synced.shared_flags & !HELD_SHARED) != derived_shared(m, working)
            || synced.pose != EntityPose::from_id(pose_id(m))
        {
            return true;
        }
        if let Some(living) = body.living() {
            if (living.data_living_entity_flags as u8) & !HELD_LIVING != using_item(m) {
                return true;
            }
            if m.species() == Species::Villager
                && living.sleeping_pos_id != villager::sleeping_pos(m)
            {
                return true;
            }
        }
        body.mob_species()
            .and_then(MobSpeciesSlots::ageable)
            .is_some_and(|a| a.data_baby_id != m.is_baby())
    }

    /// Whether [`Self::write_back`] would change any stored slot: a setter ran or a derived slot moved.
    pub fn needs_sync(
        &self,
        m: &Mob,
        working: &EntityBase,
        stored: &EntityBase,
        body: &FamilyBody,
    ) -> bool {
        self.is_dirty() || Self::derived_needs_sync(m, working, stored, body)
    }

    /// A read view of the working slots.
    #[inline]
    pub fn read(&self) -> MobSyncedRef<'_> {
        MobSyncedRef::Working(self)
    }

    /// Whether any setter changed a slot since the lend.
    #[inline]
    pub fn is_dirty(&self) -> bool {
        self.dirty != 0
    }

    #[inline]
    pub const fn sync_requests(&self) -> SyncBits {
        self.sync_requests
    }

    #[inline]
    pub fn request_sync(&mut self, bits: SyncBits) {
        self.sync_requests.insert(bits);
    }

    #[inline]
    pub fn take_sync_requests(&mut self) -> SyncBits {
        std::mem::replace(&mut self.sync_requests, SyncBits::EMPTY)
    }

    #[inline]
    pub const fn pending_removal(&self) -> Option<RemovalReason> {
        self.pending_removal
    }

    #[inline]
    pub fn set_pending_removal(&mut self, reason: Option<RemovalReason>) {
        self.pending_removal = reason;
    }

    #[inline]
    pub fn mark_removed(&mut self, reason: RemovalReason) {
        if self.pending_removal.is_none() {
            self.pending_removal = Some(reason);
        }
    }

    fn mark(&mut self, bit: u16, changed: bool) {
        if changed {
            self.dirty |= bit;
        }
    }

    fn set_shared(&mut self, mask: u8, on: bool) {
        let changed = set_bit(&mut self.shared_flags, mask, on);
        self.mark(D_SHARED, changed);
    }

    fn set_living(&mut self, mask: u8, on: bool) {
        let changed = set_bit(&mut self.living_flags, mask, on);
        self.mark(D_LIVING, changed);
    }

    fn set_mob(&mut self, mask: u8, on: bool) {
        let changed = set_bit(&mut self.mob_flags, mask, on);
        self.mark(D_MOB, changed);
    }

    fn set_base_bit(&mut self, mask: u8, dirty: u16, on: bool) {
        let changed = set_bit(&mut self.base_bits, mask, on);
        self.mark(dirty, changed);
    }

    /// Sets shared flag 1 (crouching).
    pub fn set_crouching(&mut self, v: bool) {
        self.set_shared(SHARED_FLAG_SHIFT_KEY_DOWN, v);
    }
    /// Sets shared flag 3 (sprinting; the speed modifier is `Mob::movement_speed`'s).
    pub fn set_sprinting(&mut self, v: bool) {
        self.set_shared(SHARED_FLAG_SPRINTING, v);
    }
    /// Sets shared flag 5 (invisible).
    pub fn set_invisible(&mut self, v: bool) {
        self.set_shared(SHARED_FLAG_INVISIBLE, v);
    }
    /// Sets shared flag 7 (fall-flying).
    pub fn set_fall_flying(&mut self, v: bool) {
        self.set_shared(SHARED_FLAG_FALL_FLYING, v);
    }
    /// Sets the air supply slot.
    pub fn set_air(&mut self, v: i32) {
        let changed = self.air != v;
        self.air = v;
        self.mark(D_AIR, changed);
    }
    /// Sets the custom-name component slot (`name_component` builds a plain name's).
    pub fn set_custom_name(&mut self, v: Option<SlotComponent>) {
        if self.custom_name.as_deref() != v.as_ref().map(|c| &c.0) {
            self.custom_name = v.map(|c| Arc::new(c.0));
            self.mark(D_NAME, true);
        }
    }
    /// Sets the custom-name-visible slot.
    pub fn set_name_visible(&mut self, v: bool) {
        self.set_base_bit(SYNCED_BIT_CUSTOM_NAME_VISIBLE, D_NAME_VISIBLE, v);
    }
    /// Sets the silent slot.
    pub fn set_silent(&mut self, v: bool) {
        self.set_base_bit(SYNCED_BIT_SILENT, D_SILENT, v);
    }
    /// Sets the no-gravity slot.
    pub fn set_no_gravity(&mut self, v: bool) {
        self.set_base_bit(SYNCED_BIT_NO_GRAVITY, D_NO_GRAVITY, v);
    }
    /// Sets the ticks-frozen slot.
    pub fn set_ticks_frozen(&mut self, v: i32) {
        let changed = self.ticks_frozen != v;
        self.ticks_frozen = v;
        self.mark(D_FROZEN, changed);
    }
    /// `LivingEntity.setLivingEntityFlag(2, ..)`: the item in use is in the off hand.
    pub fn set_using_off_hand(&mut self, v: bool) {
        self.set_living(LIVING_OFF_HAND, v);
    }
    /// `LivingEntity.setLivingEntityFlag(4, ..)`: a Riptide spin attack.
    pub fn set_auto_spin_attack(&mut self, v: bool) {
        self.set_living(LIVING_SPIN_ATTACK, v);
    }
    /// Sets the health slot before its clamp: write-back sends at least 0, as the old projection did.
    pub fn set_health(&mut self, v: f32) {
        let changed = self.health.to_bits() != v.to_bits();
        self.health = v;
        self.mark(D_HEALTH, changed);
    }
    /// Sets the stuck-arrow count slot.
    pub fn set_arrows(&mut self, v: i32) {
        let changed = self.arrows != v;
        self.arrows = v;
        self.mark(D_ARROWS, changed);
    }
    /// Sets the stuck-stinger count slot.
    pub fn set_stingers(&mut self, v: i32) {
        let changed = self.stingers != v;
        self.stingers = v;
        self.mark(D_STINGERS, changed);
    }
    /// Sets or clears the sleeping-position slot (a villager's bed is published from its own state).
    pub fn set_sleeping_pos(&mut self, v: Option<[i32; 3]>) {
        let changed = self.sleeping_pos != v;
        self.sleeping_pos = v;
        self.mark(D_SLEEPING, changed);
    }
    /// Sets mob flag 1 (no AI).
    pub fn set_no_ai(&mut self, v: bool) {
        self.set_mob(MOB_NO_AI, v);
    }
    /// Sets mob flag 2 (left-handed).
    pub fn set_left_handed(&mut self, v: bool) {
        self.set_mob(MOB_LEFT_HANDED, v);
    }
    /// Sets mob flag 4 (aggressive).
    pub fn set_aggressive(&mut self, v: bool) {
        self.set_mob(MOB_AGGRESSIVE, v);
    }
    /// Sets the age-locked slot on an ageable mob or tadpole; false when the kind has no such slot.
    pub fn set_age_locked(&mut self, v: bool) -> bool {
        let Some(had) = self
            .species
            .as_deref()
            .and_then(MobSpeciesSlots::age_locked)
        else {
            return false;
        };
        if had == v {
            return true;
        }
        let set = self
            .species
            .as_mut()
            .is_some_and(|species| Arc::make_mut(species).set_age_locked(v));
        self.mark(D_SPECIES, set);
        set
    }
    /// The species class slots (S-pure fields through the `MobSpeciesSlots` helpers); marks them for write-back.
    pub fn species_mut(&mut self) -> Option<&mut MobSpeciesSlots> {
        self.dirty |= D_SPECIES;
        self.species.as_mut().map(Arc::make_mut)
    }

    fn avatar_mut(&mut self) -> Option<&mut AvatarWork> {
        self.avatar.as_deref_mut()
    }

    /// `Avatar.setMainArm`; false for a kind without avatar slots.
    pub fn set_main_hand_left(&mut self, left: bool) -> bool {
        let arm = if left { ARM_LEFT } else { ARM_RIGHT };
        let Some(avatar) = self.avatar_mut() else {
            return false;
        };
        let changed = avatar.main_hand != arm;
        avatar.main_hand = arm;
        self.mark(D_AVATAR, changed);
        true
    }
    /// The hidden `PlayerModelPart` bits, set inverted as `DATA_PLAYER_MODE_CUSTOMISATION`; false without avatar slots.
    pub fn set_hidden_model_parts(&mut self, hidden: u8) -> bool {
        let shown = (!hidden & 0x7F) as i8;
        let Some(avatar) = self.avatar_mut() else {
            return false;
        };
        let changed = avatar.customisation != shown;
        avatar.customisation = shown;
        self.mark(D_AVATAR, changed);
        true
    }

    fn mannequin_mut(&mut self) -> Option<&mut MannequinSlots> {
        self.avatar.as_deref_mut()?.mannequin.as_mut()
    }

    /// `Mannequin.setProfile`; false for anything but a mannequin.
    pub fn set_profile(&mut self, profile: Profile) -> bool {
        let Some(mannequin) = self.mannequin_mut() else {
            return false;
        };
        let changed = mannequin.data_profile.0 != profile;
        mannequin.data_profile = SlotResolvableProfile(profile);
        self.mark(D_AVATAR, changed);
        true
    }
    /// `Mannequin.setImmovable`; false for anything but a mannequin.
    pub fn set_immovable(&mut self, v: bool) -> bool {
        let Some(mannequin) = self.mannequin_mut() else {
            return false;
        };
        let changed = mannequin.data_immovable != v;
        mannequin.data_immovable = v;
        self.mark(D_AVATAR, changed);
        true
    }
    /// `Mannequin.setDescription` / `setHideDescription`; false for anything but a mannequin.
    pub fn set_description(&mut self, description: &MannequinDescription) -> bool {
        let component = description.component().map(SlotComponent);
        let Some(mannequin) = self.mannequin_mut() else {
            return false;
        };
        let changed = mannequin.data_description != component;
        mannequin.data_description = component;
        self.mark(D_AVATAR, changed);
        true
    }

    /// Sets the changed slots and every derived base slot of `m` through `synced` (vanilla `set`: unchanged values stay clean).
    pub fn write_back<O: Occupant>(
        &self,
        m: &Mob,
        base: &EntityBase,
        synced: &mut SyncedMut<'_, O>,
    ) {
        write_mob(Some(self), m, base, synced);
    }

    /// Writes these slots into an unpublished body before admission, with `m`'s derived bits.
    pub fn install(
        &self,
        m: &Mob,
        base: &mut EntityBase,
        cold: &mut ColdBase,
        body: &mut FamilyBody,
    ) {
        let derived = derived_shared(m, base);
        let synced = base.synced_mut();
        synced.shared_flags = (self.shared_flags & HELD_SHARED) | derived;
        synced.air = self.air;
        synced.bits = self.base_bits;
        synced.ticks_frozen = self.ticks_frozen;
        synced.pose = EntityPose::from_id(pose_id(m));
        cold.set_custom_name_arc(self.custom_name.clone());
        let living_flags = ((self.living_flags & HELD_LIVING) | using_item(m)) as i8;
        match body {
            FamilyBody::Mob(b) => {
                let mut built = std::mem::take(b)
                    .init_health(self.health.max(0.0))
                    .init_living_flags(living_flags)
                    .init_arrow_count(self.arrows)
                    .init_stinger_count(self.stingers)
                    .init_sleeping_pos(villager::sleeping_pos(m).or(self.sleeping_pos))
                    .init_mob_flags(self.mob_flags as i8);
                if built.species().is_some()
                    && let Some(from) = &self.species
                {
                    built.set_species_arc(Some(Arc::clone(from)));
                }
                if built
                    .species()
                    .and_then(MobSpeciesSlots::is_baby)
                    .is_some_and(|baby| baby != m.is_baby())
                    && let Some(species) = built.species_mut()
                {
                    let _ = species.set_baby(m.is_baby());
                }
                *b = built;
            }
            FamilyBody::Mannequin(b) => {
                let mut built = std::mem::take(&mut **b).with_health(self.health.max(0.0));
                if let Some(avatar) = self.avatar.as_deref() {
                    built = built
                        .with_main_hand(avatar.main_hand)
                        .with_model_customisation(avatar.customisation);
                    if let Some(mannequin) = &avatar.mannequin {
                        built = built
                            .with_profile(mannequin.data_profile.clone())
                            .with_immovable(mannequin.data_immovable)
                            .with_description(mannequin.data_description.clone());
                    }
                }
                **b = built;
            }
            // Only mob and mannequin bodies carry a `Mob` row.
            _ => {}
        }
    }
}

macro_rules! work_reads {
    ($($name:ident -> $ty:ty),* $(,)?) => {
        impl MobSyncedWork {
            $(
                #[inline]
                pub fn $name(&self) -> $ty {
                    self.read().$name()
                }
            )*
        }
    };
}

work_reads!(
    crouching -> bool,
    sprinting -> bool,
    invisible -> bool,
    fall_flying -> bool,
    on_fire_flag -> bool,
    swimming_flag -> bool,
    glowing_flag -> bool,
    air -> i32,
    custom_name -> Option<&Tag>,
    name_visible -> bool,
    silent -> bool,
    no_gravity -> bool,
    ticks_frozen -> i32,
    is_fully_frozen -> bool,
    pose -> EntityPose,
    using_item_flag -> bool,
    using_off_hand -> bool,
    auto_spin_attack -> bool,
    health -> f32,
    alive -> bool,
    arrows -> i32,
    stingers -> i32,
    sleeping_pos -> Option<[i32; 3]>,
    no_ai -> bool,
    left_handed -> bool,
    aggressive -> bool,
    age_locked -> bool,
    species -> Option<&MobSpeciesSlots>,
    main_hand_left -> bool,
    main_arm_left -> bool,
    hidden_model_parts -> u8,
    profile -> Option<&Profile>,
    immovable -> bool,
    description -> Option<MannequinDescription>,
);

/// A mob's synced slots read from the store, or from the working set its turn holds.
#[derive(Clone, Copy)]
pub enum MobSyncedRef<'a> {
    Stored {
        base: &'a EntityBase,
        cold: &'a ColdBase,
        living: &'a LivingSlots,
        body: &'a FamilyBody,
    },
    Working(&'a MobSyncedWork),
}

impl<'a> MobSyncedRef<'a> {
    /// The stored slots of a mob (`None` when `body` has no `LivingEntity` slots).
    pub fn stored(base: &'a EntityBase, cold: &'a ColdBase, body: &'a FamilyBody) -> Option<Self> {
        Some(Self::Stored {
            base,
            cold,
            living: body.living()?,
            body,
        })
    }

    #[inline]
    fn shared_flags(self) -> u8 {
        match self {
            Self::Stored { base, .. } => base.synced().shared_flags,
            Self::Working(w) => w.shared_flags,
        }
    }
    #[inline]
    fn base_bits(self) -> u8 {
        match self {
            Self::Stored { base, .. } => base.synced().bits,
            Self::Working(w) => w.base_bits,
        }
    }
    #[inline]
    fn living_flags(self) -> u8 {
        match self {
            Self::Stored { living, .. } => living.data_living_entity_flags as u8,
            Self::Working(w) => w.living_flags,
        }
    }
    #[inline]
    fn mob_flags(self) -> u8 {
        match self {
            Self::Stored { body, .. } => body.mob().map_or(0, |m| m.data_mob_flags_id as u8),
            Self::Working(w) => w.mob_flags,
        }
    }
    fn avatar(self) -> Option<(SlotHumanoidArm, i8)> {
        match self {
            Self::Stored { body, .. } => avatar_parts(body),
            Self::Working(w) => w.avatar.as_deref().map(|a| (a.main_hand, a.customisation)),
        }
    }
    fn mannequin(self) -> Option<&'a MannequinSlots> {
        match self {
            Self::Stored { body, .. } => mannequin_of(body),
            Self::Working(w) => w.avatar.as_deref()?.mannequin.as_ref(),
        }
    }

    /// Shared flag 1 (crouching).
    pub fn crouching(self) -> bool {
        self.shared_flags() & SHARED_FLAG_SHIFT_KEY_DOWN != 0
    }
    /// Shared flag 3 (sprinting).
    pub fn sprinting(self) -> bool {
        self.shared_flags() & SHARED_FLAG_SPRINTING != 0
    }
    /// Shared flag 5 (invisible).
    pub fn invisible(self) -> bool {
        self.shared_flags() & SHARED_FLAG_INVISIBLE != 0
    }
    /// Shared flag 7 (fall-flying).
    pub fn fall_flying(self) -> bool {
        self.shared_flags() & SHARED_FLAG_FALL_FLYING != 0
    }
    /// Shared flag 0 as last written (derived from `EntityBase::fire_ticks` at write-back).
    pub fn on_fire_flag(self) -> bool {
        self.shared_flags() & SHARED_FLAG_ON_FIRE != 0
    }
    /// Shared flag 4 as last written (a drowned's swimming, derived at write-back).
    pub fn swimming_flag(self) -> bool {
        self.shared_flags() & SHARED_FLAG_SWIMMING != 0
    }
    /// Shared flag 6 as last written (`Mob.has_glowing_tag` or the Glowing effect, derived at write-back).
    pub fn glowing_flag(self) -> bool {
        self.shared_flags() & SHARED_FLAG_GLOWING != 0
    }
    /// Air supply slot.
    pub fn air(self) -> i32 {
        match self {
            Self::Stored { base, .. } => base.synced().air,
            Self::Working(w) => w.air,
        }
    }
    /// Custom name component as the slot holds it.
    pub fn custom_name(self) -> Option<&'a Tag> {
        match self {
            Self::Stored { cold, .. } => cold.custom_name(),
            Self::Working(w) => w.custom_name.as_deref(),
        }
    }
    /// Custom-name-visible slot.
    pub fn name_visible(self) -> bool {
        self.base_bits() & SYNCED_BIT_CUSTOM_NAME_VISIBLE != 0
    }
    /// Silent slot.
    pub fn silent(self) -> bool {
        self.base_bits() & SYNCED_BIT_SILENT != 0
    }
    /// No-gravity slot.
    pub fn no_gravity(self) -> bool {
        self.base_bits() & SYNCED_BIT_NO_GRAVITY != 0
    }
    /// Ticks-frozen slot.
    pub fn ticks_frozen(self) -> i32 {
        match self {
            Self::Stored { base, .. } => base.synced().ticks_frozen,
            Self::Working(w) => w.ticks_frozen,
        }
    }
    /// `Entity.isFullyFrozen`.
    pub fn is_fully_frozen(self) -> bool {
        self.ticks_frozen() >= crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE
    }
    /// Pose slot as last written (derived at write-back).
    pub fn pose(self) -> EntityPose {
        match self {
            Self::Stored { base, .. } => base.synced().pose,
            Self::Working(w) => w.pose,
        }
    }
    /// Living flag 1 as last written (derived from `using_item` at write-back).
    pub fn using_item_flag(self) -> bool {
        self.living_flags() & LIVING_USING_ITEM != 0
    }
    /// Living flag 2: the item in use is in the off hand.
    pub fn using_off_hand(self) -> bool {
        self.living_flags() & LIVING_OFF_HAND != 0
    }
    /// `LivingEntity.isAutoSpinAttack`.
    pub fn auto_spin_attack(self) -> bool {
        self.living_flags() & LIVING_SPIN_ATTACK != 0
    }
    /// Health slot.
    pub fn health(self) -> f32 {
        match self {
            Self::Stored { living, .. } => living.data_health_id,
            Self::Working(w) => w.health,
        }
    }
    /// Health half of alive: strictly above zero.
    pub fn alive(self) -> bool {
        self.health() > 0.0
    }
    /// Stuck-arrow count slot.
    pub fn arrows(self) -> i32 {
        match self {
            Self::Stored { living, .. } => living.data_arrow_count_id,
            Self::Working(w) => w.arrows,
        }
    }
    /// Stuck-stinger count slot.
    pub fn stingers(self) -> i32 {
        match self {
            Self::Stored { living, .. } => living.data_stinger_count_id,
            Self::Working(w) => w.stingers,
        }
    }
    /// Sleeping-position slot.
    pub fn sleeping_pos(self) -> Option<[i32; 3]> {
        match self {
            Self::Stored { living, .. } => living.sleeping_pos_id,
            Self::Working(w) => w.sleeping_pos,
        }
    }
    /// Mob flag 1 (no AI).
    pub fn no_ai(self) -> bool {
        self.mob_flags() & MOB_NO_AI != 0
    }
    /// Mob flag 2 (left-handed).
    pub fn left_handed(self) -> bool {
        self.mob_flags() & MOB_LEFT_HANDED != 0
    }
    /// Mob flag 4 (aggressive).
    pub fn aggressive(self) -> bool {
        self.mob_flags() & MOB_AGGRESSIVE != 0
    }
    /// `AgeableMob.isAgeLocked` (or a tadpole's); false for kinds without the slot.
    pub fn age_locked(self) -> bool {
        self.species()
            .and_then(MobSpeciesSlots::age_locked)
            .unwrap_or(false)
    }
    /// The species class slots (index 16 on) of a mob body.
    pub fn species(self) -> Option<&'a MobSpeciesSlots> {
        match self {
            Self::Stored { body, .. } => body.mob_species(),
            Self::Working(w) => w.species.as_deref(),
        }
    }
    /// `Avatar.getMainArm` is the left arm; false without avatar slots.
    pub fn main_hand_left(self) -> bool {
        self.avatar().is_some_and(|(arm, _)| arm == ARM_LEFT)
    }
    /// `Mob.getMainArm`: the left arm when left-handed, an avatar's own main arm otherwise.
    pub fn main_arm_left(self) -> bool {
        self.main_hand_left() || self.left_handed()
    }
    /// The hidden `PlayerModelPart` bits (`DATA_PLAYER_MODE_CUSTOMISATION` inverted); 0 without avatar slots.
    pub fn hidden_model_parts(self) -> u8 {
        self.avatar().map_or(0, |(_, shown)| !(shown as u8) & 0x7F)
    }
    /// `Mannequin.getProfile`.
    pub fn profile(self) -> Option<&'a Profile> {
        self.mannequin().map(|m| &m.data_profile.0)
    }
    /// `Mannequin.getImmovable`.
    pub fn immovable(self) -> bool {
        self.mannequin().is_some_and(|m| m.data_immovable)
    }
    /// Mannequin description slot, as the description it was set from.
    pub fn description(self) -> Option<MannequinDescription> {
        self.mannequin().map(|m| {
            MannequinDescription::from_component(m.data_description.as_ref().map(|c| &c.0))
        })
    }

    #[inline]
    pub const fn pending_removal(&self) -> Option<RemovalReason> {
        match self {
            Self::Working(w) => w.pending_removal(),
            Self::Stored { .. } => None,
        }
    }
}

/// One mob's turn: its unsynced row, its working base and its working synced slots.
pub struct MobTurn<'a> {
    pub mob: &'a mut Mob,
    pub base: &'a mut EntityBase,
    pub synced: &'a mut MobSyncedWork,
}

impl MobTurn<'_> {
    /// The turn's mob seen read-only, as a neighbor would see it.
    #[inline]
    pub fn read(&self) -> MobRead<'_> {
        MobRead {
            mob: &*self.mob,
            base: &*self.base,
            synced: MobSyncedRef::Working(&*self.synced),
        }
    }

    /// A shorter-lived turn over the same parts.
    #[inline]
    pub fn reborrow(&mut self) -> MobTurn<'_> {
        MobTurn {
            mob: &mut *self.mob,
            base: &mut *self.base,
            synced: &mut *self.synced,
        }
    }

    #[inline]
    pub fn yaw(&self) -> f32 {
        self.base.yaw
    }

    #[inline]
    pub fn pitch(&self) -> f32 {
        self.base.pitch
    }

    #[inline]
    pub fn on_ground(&self) -> bool {
        self.base.flags.contains(BaseFlags::ON_GROUND)
    }

    #[inline]
    pub fn in_water(&self) -> bool {
        self.base.flags.contains(BaseFlags::IN_WATER)
    }

    #[inline]
    pub fn in_lava(&self) -> bool {
        self.base.flags.contains(BaseFlags::IN_LAVA)
    }

    #[inline]
    pub fn no_physics(&self) -> bool {
        self.base.flags.contains(BaseFlags::NO_PHYSICS)
    }

    #[inline]
    pub fn invulnerable(&self) -> bool {
        self.base.flags.contains(BaseFlags::INVULNERABLE)
    }

    #[inline]
    pub fn fire_ticks(&self) -> i32 {
        self.base.fire_ticks
    }

    #[inline]
    pub fn fall_distance(&self) -> f64 {
        self.base.fall_distance
    }

    #[inline]
    pub fn tick_count(&self) -> u32 {
        self.base.tick_count
    }

    #[inline]
    pub fn is_removed(&self) -> bool {
        self.base.is_removed() || self.synced.pending_removal().is_some()
    }

    #[inline]
    pub fn removal_reason(&self) -> Option<RemovalReason> {
        self.base
            .removal()
            .or_else(|| self.synced.pending_removal())
    }

    #[inline]
    pub fn set_yaw(&mut self, v: f32) {
        self.base.yaw = v;
    }

    #[inline]
    pub fn set_pitch(&mut self, v: f32) {
        self.base.pitch = v;
    }

    #[inline]
    pub fn set_rotation(&mut self, yaw: f32, pitch: f32) {
        self.base.yaw = yaw;
        self.base.pitch = pitch;
    }

    #[inline]
    pub fn set_on_ground(&mut self, v: bool) {
        self.base.flags.set(BaseFlags::ON_GROUND, v);
    }

    #[inline]
    pub fn set_in_water(&mut self, v: bool) {
        self.base.flags.set(BaseFlags::IN_WATER, v);
    }

    #[inline]
    pub fn set_in_lava(&mut self, v: bool) {
        self.base.flags.set(BaseFlags::IN_LAVA, v);
    }

    #[inline]
    pub fn set_no_physics(&mut self, v: bool) {
        self.base.flags.set(BaseFlags::NO_PHYSICS, v);
    }

    #[inline]
    pub fn set_invulnerable(&mut self, v: bool) {
        self.base.flags.set(BaseFlags::INVULNERABLE, v);
    }

    #[inline]
    pub fn set_fire_ticks(&mut self, v: i32) {
        self.base.fire_ticks = v;
    }

    #[inline]
    pub fn set_fall_distance(&mut self, v: f64) {
        self.base.fall_distance = v;
    }

    #[inline]
    pub fn set_tick_count(&mut self, v: u32) {
        self.base.tick_count = v;
    }

    #[inline]
    pub fn advance_tick_count(&mut self) {
        self.base.tick_count = self.base.tick_count.wrapping_add(1);
    }

    #[inline]
    pub fn mark_removed(&mut self, reason: RemovalReason) {
        if !self.base.is_removed() {
            self.synced.mark_removed(reason);
        }
    }

    #[inline]
    pub fn clear_pending_removal(&mut self) {
        self.synced.set_pending_removal(None);
    }

    #[inline]
    pub fn request_sync(&mut self, bits: SyncBits) {
        self.synced.request_sync(bits);
    }

    #[inline]
    pub fn request_needs_sync(&mut self) {
        self.synced.request_sync(SyncBits::NEEDS);
    }

    #[inline]
    pub fn request_sync_position(&mut self) {
        self.synced.request_sync(SyncBits::POSITION);
    }
}

/// Read-only view of a mob for AI scans (`LiveMobs`), sourced from the store or a held working set.
#[derive(Clone, Copy)]
pub struct MobRead<'a> {
    pub mob: &'a Mob,
    pub base: &'a EntityBase,
    pub synced: MobSyncedRef<'a>,
}

impl MobRead<'_> {
    #[inline]
    pub const fn yaw(&self) -> f32 {
        self.base.yaw
    }

    #[inline]
    pub const fn pitch(&self) -> f32 {
        self.base.pitch
    }

    #[inline]
    pub const fn on_ground(&self) -> bool {
        self.base.flags.contains(BaseFlags::ON_GROUND)
    }

    #[inline]
    pub const fn in_water(&self) -> bool {
        self.base.flags.contains(BaseFlags::IN_WATER)
    }

    #[inline]
    pub const fn in_lava(&self) -> bool {
        self.base.flags.contains(BaseFlags::IN_LAVA)
    }

    #[inline]
    pub const fn no_physics(&self) -> bool {
        self.base.flags.contains(BaseFlags::NO_PHYSICS)
    }

    #[inline]
    pub const fn invulnerable(&self) -> bool {
        self.base.flags.contains(BaseFlags::INVULNERABLE)
    }

    #[inline]
    pub const fn fire_ticks(&self) -> i32 {
        self.base.fire_ticks
    }

    #[inline]
    pub const fn fall_distance(&self) -> f64 {
        self.base.fall_distance
    }

    #[inline]
    pub const fn tick_count(&self) -> u32 {
        self.base.tick_count
    }

    #[inline]
    pub const fn is_removed(&self) -> bool {
        self.base.is_removed() || self.synced.pending_removal().is_some()
    }

    #[inline]
    pub const fn removal_reason(&self) -> Option<RemovalReason> {
        match self.base.removal() {
            Some(reason) => Some(reason),
            None => self.synced.pending_removal(),
        }
    }
}

fn derived_shared(m: &Mob, base: &EntityBase) -> u8 {
    let mut flags = 0;
    if m.is_on_fire(base) {
        flags |= SHARED_FLAG_ON_FIRE;
    }
    if m.species() == Species::Drowned && m.extra.flag {
        flags |= SHARED_FLAG_SWIMMING;
    }
    // `setGlowingTag` writes the tag at once; the Glowing effect's part waits for `project_dirty_effects`.
    let projected = base.synced().shared_flags & SHARED_FLAG_GLOWING != 0;
    if m.has_glowing_tag || (projected && m.has_effect(GLOWING)) {
        flags |= SHARED_FLAG_GLOWING;
    }
    flags
}

const GLOWING: &str = "minecraft:glowing";

/// The wire particles `updateSynchronizedMobEffectParticles` shows (see `effect_particle_modification.rs`); inline for up to four effects.
type EffectParticles = smallvec::SmallVec<[Particle; 4]>;

/// `MobEffect.createParticleOptions` of `effect` on the wire; `None` for an effect the registry lacks.
fn effect_particle(effect: &str, ambient: bool) -> Option<Particle> {
    use crate::store::synced::types::ENTITY_EFFECT_PARTICLE_ID;
    use sunrise_protocol::entity_data::ParticleData;
    let id = match effect.trim_start_matches("minecraft:") {
        "trial_omen" => 124,
        "raid_omen" => 123,
        "wind_charged" => 32,
        "weaving" => 63,
        "oozing" => 62,
        "infested" => 40,
        name => {
            let def = sunrise_game_data::potions::effect(name)?;
            // MobEffect.AMBIENT_ALPHA is 38 of 255.
            let alpha = if ambient { 38 } else { 255 };
            let argb = (alpha << 24) | def.shown_color() as i32;
            return Some(Particle {
                id: ENTITY_EFFECT_PARTICLE_ID,
                data: Some(ParticleData::Color(argb)),
            });
        }
    };
    Some(Particle { id, data: None })
}

/// `m`'s visible effect particles and `areAllEffectsAmbient`, or the native mods' kept answer for them.
fn effect_particles_of(m: &Mob, out: &mut EffectParticles) -> bool {
    use sunrise_protocol::entity_data::Value;
    if let Some(modified) = &m.extra.modified_effect_particles {
        let mut ambient = false;
        for (index, _, value) in &modified.meta {
            match (*index, value) {
                (10, Value::Particles(list)) => {
                    out.extend(list.iter().map(std::borrow::Cow::into_owned));
                }
                (11, Value::Bool(flag)) => ambient = *flag,
                _ => {}
            }
        }
        return ambient;
    }
    let mut all_ambient = true;
    for effect in &m.extra.effects {
        if m.extra.hidden_effects.contains(&effect.id) {
            continue;
        }
        let ambient = m.extra.ambient_effects.contains(&effect.id);
        all_ambient &= ambient;
        out.extend(effect_particle(effect.id, ambient));
    }
    all_ambient
}

/// `LivingEntity.updateDirtyEffects` (from `updateDataBeforeSync`) when `effects_dirty`, which it then clears.
pub fn project_dirty_effects<O: Occupant>(m: &mut Mob, synced: &mut SyncedMut<'_, O>) {
    if m.effects_dirty {
        project_effect_slots(m, synced);
        m.effects_dirty = false;
    }
}

/// `updateDirtyEffects`' slot writes alone (invisibility, effect particles and ambience, then glowing), leaving `effects_dirty` to the caller; equal values write nothing new, so a repeat is idempotent.
pub fn project_effect_slots<O: Occupant>(m: &Mob, synced: &mut SyncedMut<'_, O>) {
    use crate::store::synced::identity::IdentityAssign;
    use crate::store::synced::types::{Identified, SlotParticle, SlotParticles};
    let any = !m.extra.effects.is_empty();
    if let Some(mut v) = synced.view::<LivingEntityC>() {
        if any {
            let mut next = EffectParticles::new();
            let ambient = effect_particles_of(m, &mut next);
            let current = v
                .get_identified(LivingEntityC::DATA_EFFECT_PARTICLES)
                .value();
            let same = current.0.len() == next.len()
                && current.0.iter().zip(&next).all(|(a, b)| a.value().0 == *b);
            if !same {
                let list = next.into_iter().map(|p| Identified::fresh(SlotParticle(p)));
                let _ = v.assign(
                    LivingEntityC::DATA_EFFECT_PARTICLES,
                    IdentityAssign::Distinct(SlotParticles(list.collect())),
                );
            }
            let _ = v.set(LivingEntityC::DATA_EFFECT_AMBIENCE_ID, ambient);
        } else {
            let _ = v.assign(
                LivingEntityC::DATA_EFFECT_PARTICLES,
                IdentityAssign::CanonicalDefault,
            );
        }
    }
    if let Some(mut v) = synced.view::<EntityC>() {
        let stored = v.get(EntityC::DATA_SHARED_FLAGS_ID) as u8;
        let mut want = stored;
        set_bit(
            &mut want,
            SHARED_FLAG_INVISIBLE,
            m.has_effect("minecraft:invisibility"),
        );
        set_bit(&mut want, SHARED_FLAG_GLOWING, m.is_currently_glowing());
        if want != stored {
            let _ = v.set(EntityC::DATA_SHARED_FLAGS_ID, want as i8);
        }
    }
}

fn pose_id(m: &Mob) -> i32 {
    if m.species() == Species::Mannequin {
        m.extra.avatar_pose.id()
    } else {
        i32::from(sync::pose_id(m))
    }
}

fn using_item(m: &Mob) -> u8 {
    if spear_use::is_using_item(m) {
        LIVING_USING_ITEM
    } else {
        0
    }
}

/// Sets every derived base slot of `m` (on-fire, swimming, glowing, pose, using-item, a villager's bed, baby).
pub fn write_mob_derived<O: Occupant>(m: &Mob, base: &EntityBase, synced: &mut SyncedMut<'_, O>) {
    write_mob(None, m, base, synced);
}

fn write_mob<O: Occupant>(
    work: Option<&MobSyncedWork>,
    m: &Mob,
    base: &EntityBase,
    synced: &mut SyncedMut<'_, O>,
) {
    let dirty = work.map_or(0, |w| w.dirty);
    let held = |bit: u16| dirty & bit != 0;
    if let Some(mut v) = synced.view::<EntityC>() {
        let stored = v.get(EntityC::DATA_SHARED_FLAGS_ID);
        let kept = match work {
            Some(w) if held(D_SHARED) => w.shared_flags,
            _ => stored as u8,
        } & HELD_SHARED;
        let want_shared = (kept | derived_shared(m, base)) as i8;
        if stored != want_shared {
            let _ = v.set(EntityC::DATA_SHARED_FLAGS_ID, want_shared);
        }
        if let Some(w) = work.filter(|_| held(D_ENTITY & !D_SHARED)) {
            if held(D_AIR) {
                let _ = v.set(EntityC::DATA_AIR_SUPPLY_ID, w.air);
            }
            if held(D_NAME) {
                let name = w.custom_name.as_deref().cloned().map(SlotComponent);
                let _ = v.set(EntityC::DATA_CUSTOM_NAME, name);
            }
            if held(D_NAME_VISIBLE) {
                let _ = v.set(EntityC::DATA_CUSTOM_NAME_VISIBLE, w.name_visible());
            }
            if held(D_SILENT) {
                let _ = v.set(EntityC::DATA_SILENT, w.silent());
            }
            if held(D_NO_GRAVITY) {
                let _ = v.set(EntityC::DATA_NO_GRAVITY, w.no_gravity());
            }
            if held(D_FROZEN) {
                let _ = v.set(EntityC::DATA_TICKS_FROZEN, w.ticks_frozen);
            }
        }
        let want_pose = SlotPose(pose_id(m));
        if v.get(EntityC::DATA_POSE) != want_pose {
            let _ = v.set(EntityC::DATA_POSE, want_pose);
        }
    }
    if let Some(mut v) = synced.view::<LivingEntityC>() {
        let stored = v.get(LivingEntityC::DATA_LIVING_ENTITY_FLAGS);
        let kept = match work {
            Some(w) if held(D_LIVING) => w.living_flags,
            _ => stored as u8,
        } & HELD_LIVING;
        let want_living = (kept | using_item(m)) as i8;
        if stored != want_living {
            let _ = v.set(LivingEntityC::DATA_LIVING_ENTITY_FLAGS, want_living);
        }
        if let Some(w) = work {
            if held(D_HEALTH) {
                let _ = v.set(LivingEntityC::DATA_HEALTH_ID, w.health.max(0.0));
            }
            if held(D_ARROWS) {
                let _ = v.set(LivingEntityC::DATA_ARROW_COUNT_ID, w.arrows);
            }
            if held(D_STINGERS) {
                let _ = v.set(LivingEntityC::DATA_STINGER_COUNT_ID, w.stingers);
            }
            if held(D_SLEEPING) {
                let _ = v.set(LivingEntityC::SLEEPING_POS_ID, w.sleeping_pos);
            }
        }
        if m.species() == Species::Villager {
            let want_sleep = villager::sleeping_pos(m);
            if v.get(LivingEntityC::SLEEPING_POS_ID) != want_sleep {
                let _ = v.set(LivingEntityC::SLEEPING_POS_ID, want_sleep);
            }
        }
    }
    if let Some(w) = work.filter(|_| held(D_MOB))
        && let Some(mut v) = synced.view::<MobC>()
    {
        let _ = v.set(MobC::DATA_MOB_FLAGS_ID, w.mob_flags as i8);
    }
    if let Some(mut v) = synced.view::<AgeableMobC>()
        && v.get(AgeableMobC::DATA_BABY_ID) != m.is_baby()
    {
        let _ = v.set(AgeableMobC::DATA_BABY_ID, m.is_baby());
    }
    if let Some(species) = work
        .filter(|_| held(D_SPECIES))
        .and_then(|w| w.species.as_deref())
    {
        write_species(species, synced);
    }
    if let Some(avatar) = work
        .filter(|_| held(D_AVATAR))
        .and_then(|w| w.avatar.as_deref())
    {
        if let Some(mut v) = synced.view::<AvatarC>() {
            let _ = v.set(AvatarC::DATA_PLAYER_MAIN_HAND, avatar.main_hand);
            let _ = v.set(
                AvatarC::DATA_PLAYER_MODE_CUSTOMISATION,
                avatar.customisation,
            );
        }
        if let Some(mannequin) = &avatar.mannequin
            && let Some(mut v) = synced.view::<MannequinC>()
        {
            let _ = v.set(MannequinC::DATA_PROFILE, mannequin.data_profile.clone());
            let _ = v.set(MannequinC::DATA_IMMOVABLE, mannequin.data_immovable);
            let _ = v.set(
                MannequinC::DATA_DESCRIPTION,
                mannequin.data_description.clone(),
            );
        }
    }
}

/// Sets the S-pure species slots and `AGE_LOCKED` from `species`; S-mux and derived species slots are the game's mux.
fn write_species<O: Occupant>(species: &MobSpeciesSlots, synced: &mut SyncedMut<'_, O>) {
    use MobSpeciesSlots as S;
    if !matches!(species, S::Tadpole(..))
        && let Some(ageable) = species.ageable()
        && let Some(mut v) = synced.view::<AgeableMobC>()
    {
        let _ = v.set(AgeableMobC::AGE_LOCKED, ageable.age_locked);
    }
    match species {
        S::Cod(f) | S::Pufferfish(f, _) | S::Salmon(f, _) | S::TropicalFish(f, _) => {
            if let Some(mut v) = synced.view::<AbstractFishC>() {
                let _ = v.set(AbstractFishC::FROM_BUCKET, f.from_bucket);
            }
        }
        S::Tadpole(f, t) => {
            if let Some(mut v) = synced.view::<AbstractFishC>() {
                let _ = v.set(AbstractFishC::FROM_BUCKET, f.from_bucket);
            }
            if let Some(mut v) = synced.view::<TadpoleC>() {
                let _ = v.set(TadpoleC::AGE_LOCKED, t.age_locked);
            }
        }
        S::Axolotl(_, a) => {
            if let Some(mut v) = synced.view::<AxolotlC>() {
                let _ = v.set(AxolotlC::FROM_BUCKET, a.from_bucket);
            }
        }
        S::ChestedHorse(_, _, c) | S::Llama(_, _, c, _) => {
            if let Some(mut v) = synced.view::<AbstractChestedHorseC>() {
                let _ = v.set(AbstractChestedHorseC::DATA_ID_CHEST, c.data_id_chest);
            }
        }
        S::Ocelot(_, o) => {
            if let Some(mut v) = synced.view::<OcelotC>() {
                let _ = v.set(OcelotC::DATA_TRUSTING, o.data_trusting);
            }
        }
        S::Goat(_, g) => {
            if let Some(mut v) = synced.view::<GoatC>() {
                let _ = v.set(GoatC::DATA_IS_SCREAMING_GOAT, g.data_is_screaming_goat);
                let _ = v.set(GoatC::DATA_HAS_LEFT_HORN, g.data_has_left_horn);
                let _ = v.set(GoatC::DATA_HAS_RIGHT_HORN, g.data_has_right_horn);
            }
        }
        S::Cat(_, _, c) => {
            if let Some(mut v) = synced.view::<CatC>() {
                let _ = v.set(CatC::DATA_VARIANT_ID, c.data_variant_id);
                let _ = v.set(CatC::RELAX_STATE_ONE, c.relax_state_one);
                let _ = v.set(CatC::DATA_SOUND_VARIANT_ID, c.data_sound_variant_id);
            }
        }
        S::Fox(_, f) => {
            if let Some(mut v) = synced.view::<FoxC>() {
                let _ = v.set(FoxC::DATA_TRUSTED_ID_0, f.data_trusted_id_0);
                let _ = v.set(FoxC::DATA_TRUSTED_ID_1, f.data_trusted_id_1);
            }
        }
        S::IronGolem(g) => {
            if let Some(mut v) = synced.view::<IronGolemC>() {
                let _ = v.set(IronGolemC::DATA_FLAGS_ID, g.data_flags_id);
            }
        }
        S::Sheep(_, s) => {
            if let Some(mut v) = synced.view::<SheepC>() {
                let _ = v.set(SheepC::DATA_WOOL_ID, s.data_wool_id);
            }
        }
        S::Bogged(b) => {
            if let Some(mut v) = synced.view::<BoggedC>() {
                let _ = v.set(BoggedC::DATA_SHEARED, b.data_sheared);
            }
        }
        S::SnowGolem(s) => {
            if let Some(mut v) = synced.view::<SnowGolemC>() {
                let _ = v.set(SnowGolemC::DATA_PUMPKIN_ID, s.data_pumpkin_id);
            }
        }
        S::Bat(b) => {
            if let Some(mut v) = synced.view::<BatC>() {
                let _ = v.set(BatC::DATA_ID_FLAGS, b.data_id_flags);
            }
        }
        S::Chicken(_, c) => {
            if let Some(mut v) = synced.view::<ChickenC>() {
                let _ = v.set(ChickenC::DATA_VARIANT_ID, c.data_variant_id);
                let _ = v.set(ChickenC::DATA_SOUND_VARIANT_ID, c.data_sound_variant_id);
            }
        }
        S::Cow(_, c) => {
            if let Some(mut v) = synced.view::<CowC>() {
                let _ = v.set(CowC::DATA_VARIANT_ID, c.data_variant_id);
                let _ = v.set(CowC::DATA_SOUND_VARIANT_ID, c.data_sound_variant_id);
            }
        }
        S::Pig(_, p) => {
            if let Some(mut v) = synced.view::<PigC>() {
                let _ = v.set(PigC::DATA_VARIANT_ID, p.data_variant_id);
                let _ = v.set(PigC::DATA_SOUND_VARIANT_ID, p.data_sound_variant_id);
            }
        }
        S::Wolf(_, _, w) => {
            if let Some(mut v) = synced.view::<WolfC>() {
                let _ = v.set(WolfC::DATA_VARIANT_ID, w.data_variant_id);
                let _ = v.set(WolfC::DATA_SOUND_VARIANT_ID, w.data_sound_variant_id);
            }
        }
        S::Frog(_, f) => {
            if let Some(mut v) = synced.view::<FrogC>() {
                let _ = v.set(FrogC::DATA_VARIANT_ID, f.data_variant_id);
                let _ = v.set(FrogC::DATA_TONGUE_TARGET_ID, f.data_tongue_target_id);
            }
        }
        S::ZombieNautilus(_, _, _, z) => {
            if let Some(mut v) = synced.view::<ZombieNautilusC>() {
                let _ = v.set(ZombieNautilusC::DATA_VARIANT_ID, z.data_variant_id);
            }
        }
        S::Warden(w) => {
            if let Some(mut v) = synced.view::<WardenC>() {
                let _ = v.set(WardenC::CLIENT_ANGER_LEVEL, w.client_anger_level);
            }
        }
        S::Enderman(e) => {
            if let Some(mut v) = synced.view::<EndermanC>() {
                let _ = v.set(EndermanC::DATA_CARRY_STATE, e.data_carry_state);
            }
        }
        _ => {}
    }
}

fn registry_ref<K>(id: SlotVariantId) -> RegistryRef<K> {
    RegistryRef::new(id.0 as u32)
}

fn variant_slot<K>(variant: RegistryRef<K>) -> SlotVariantId {
    SlotVariantId(variant.network_id() as i32)
}

macro_rules! variant_slots {
    ($($get:ident, $set:ident, $kind:ty, $field:ident: $pat:pat => $slots:ident;)*) => {
        $(
            /// The variant holder the slot names; `None` for another kind.
            pub fn $get(&self) -> Option<RegistryRef<$kind>> {
                match self {
                    $pat => Some(registry_ref($slots.$field)),
                    _ => None,
                }
            }
            /// Sets the variant holder; false for another kind.
            pub fn $set(&mut self, variant: RegistryRef<$kind>) -> bool {
                match self {
                    $pat => {
                        $slots.$field = variant_slot(variant);
                        true
                    }
                    _ => false,
                }
            }
        )*
    };
}

/// The S-pure species slots by name, for the fields the mob row no longer keeps.
impl MobSpeciesSlots {
    variant_slots! {
        wolf_variant, set_wolf_variant, WolfVariant, data_variant_id: Self::Wolf(_, _, s) => s;
        wolf_sound_variant, set_wolf_sound_variant, WolfSoundVariant, data_sound_variant_id: Self::Wolf(_, _, s) => s;
        cat_variant, set_cat_variant, CatVariant, data_variant_id: Self::Cat(_, _, s) => s;
        cat_sound_variant, set_cat_sound_variant, CatSoundVariant, data_sound_variant_id: Self::Cat(_, _, s) => s;
        pig_variant, set_pig_variant, PigVariant, data_variant_id: Self::Pig(_, s) => s;
        pig_sound_variant, set_pig_sound_variant, PigSoundVariant, data_sound_variant_id: Self::Pig(_, s) => s;
        cow_variant, set_cow_variant, CowVariant, data_variant_id: Self::Cow(_, s) => s;
        cow_sound_variant, set_cow_sound_variant, CowSoundVariant, data_sound_variant_id: Self::Cow(_, s) => s;
        chicken_variant, set_chicken_variant, ChickenVariant, data_variant_id: Self::Chicken(_, s) => s;
        chicken_sound_variant, set_chicken_sound_variant, ChickenSoundVariant, data_sound_variant_id: Self::Chicken(_, s) => s;
        frog_variant, set_frog_variant, FrogVariant, data_variant_id: Self::Frog(_, s) => s;
        zombie_nautilus_variant, set_zombie_nautilus_variant, ZombieNautilusVariant, data_variant_id: Self::ZombieNautilus(_, _, _, s) => s;
    }

    /// `defineSynchedData`'s `VariantUtils.getDefaultOrAny` holders of the variant slots.
    fn init_default_variants(&mut self, t: &VariantTables) {
        fn put<K>(slot: &mut SlotVariantId, holder: Option<RegistryRef<K>>) {
            if let Some(holder) = holder {
                *slot = variant_slot(holder);
            }
        }
        match self {
            Self::Wolf(_, _, s) => {
                put(
                    &mut s.data_variant_id,
                    t.wolf.default_or_any("minecraft:pale"),
                );
                put(
                    &mut s.data_sound_variant_id,
                    t.wolf_sound.default_or_any("minecraft:classic"),
                );
            }
            Self::Cat(_, _, s) => {
                put(
                    &mut s.data_variant_id,
                    t.cat.default_or_any("minecraft:black"),
                );
                put(
                    &mut s.data_sound_variant_id,
                    t.cat_sound.default_or_any("minecraft:classic"),
                );
            }
            Self::Pig(_, s) => {
                put(
                    &mut s.data_variant_id,
                    t.pig.default_or_any("minecraft:temperate"),
                );
                put(
                    &mut s.data_sound_variant_id,
                    t.pig_sound.default_or_any("minecraft:classic"),
                );
            }
            Self::Cow(_, s) => {
                put(
                    &mut s.data_variant_id,
                    t.cow.default_or_any("minecraft:temperate"),
                );
                put(
                    &mut s.data_sound_variant_id,
                    t.cow_sound.default_or_any("minecraft:classic"),
                );
            }
            Self::Chicken(_, s) => {
                put(
                    &mut s.data_variant_id,
                    t.chicken.default_or_any("minecraft:temperate"),
                );
                put(
                    &mut s.data_sound_variant_id,
                    t.chicken_sound.default_or_any("minecraft:classic"),
                );
            }
            Self::Frog(_, s) => {
                put(
                    &mut s.data_variant_id,
                    t.frog.default_or_any("minecraft:temperate"),
                );
            }
            Self::ZombieNautilus(_, _, _, s) => {
                put(
                    &mut s.data_variant_id,
                    t.zombie_nautilus.default_or_any("minecraft:temperate"),
                );
            }
            _ => {}
        }
    }

    /// Whether a chested horse or llama carries a chest.
    pub fn chested(&self) -> Option<bool> {
        match self {
            Self::ChestedHorse(_, _, c) | Self::Llama(_, _, c, _) => Some(c.data_id_chest),
            _ => None,
        }
    }
    /// Sets whether a chested horse or llama carries a chest; false for another kind.
    pub fn set_chested(&mut self, v: bool) -> bool {
        match self {
            Self::ChestedHorse(_, _, c) | Self::Llama(_, _, c, _) => {
                c.data_id_chest = v;
                true
            }
            _ => false,
        }
    }
    /// Whether an ocelot trusts players.
    pub fn trusting(&self) -> Option<bool> {
        match self {
            Self::Ocelot(_, o) => Some(o.data_trusting),
            _ => None,
        }
    }
    /// Sets whether an ocelot trusts players; false for another kind.
    pub fn set_trusting(&mut self, v: bool) -> bool {
        match self {
            Self::Ocelot(_, o) => {
                o.data_trusting = v;
                true
            }
            _ => false,
        }
    }
    /// Whether a goat is a screaming goat.
    pub fn screaming(&self) -> Option<bool> {
        match self {
            Self::Goat(_, g) => Some(g.data_is_screaming_goat),
            _ => None,
        }
    }
    /// Sets whether a goat is a screaming goat; false for another kind.
    pub fn set_screaming(&mut self, v: bool) -> bool {
        match self {
            Self::Goat(_, g) => {
                g.data_is_screaming_goat = v;
                true
            }
            _ => false,
        }
    }
    /// Left and right horn flags of a goat.
    pub fn horns(&self) -> Option<[bool; 2]> {
        match self {
            Self::Goat(_, g) => Some([g.data_has_left_horn, g.data_has_right_horn]),
            _ => None,
        }
    }
    /// Sets which horns a goat has (left, right); false for another kind.
    pub fn set_horns(&mut self, [left, right]: [bool; 2]) -> bool {
        match self {
            Self::Goat(_, g) => {
                g.data_has_left_horn = left;
                g.data_has_right_horn = right;
                true
            }
            _ => false,
        }
    }
    /// Cat relax-state-one slot.
    pub fn relax_one(&self) -> Option<bool> {
        match self {
            Self::Cat(_, _, c) => Some(c.relax_state_one),
            _ => None,
        }
    }
    /// Sets the cat relax-state-one slot; false for another kind.
    pub fn set_relax_one(&mut self, v: bool) -> bool {
        match self {
            Self::Cat(_, _, c) => {
                c.relax_state_one = v;
                true
            }
            _ => false,
        }
    }
    /// `Fox.DATA_TRUSTED_ID_0` and `_1` (see `store::base::u128_to_uuid`).
    pub fn trusted(&self) -> Option<[Option<u128>; 2]> {
        match self {
            Self::Fox(_, f) => Some([f.data_trusted_id_0, f.data_trusted_id_1]),
            _ => None,
        }
    }
    /// Sets both trusted slots of a fox; false for another kind.
    pub fn set_trusted(&mut self, [first, second]: [Option<u128>; 2]) -> bool {
        match self {
            Self::Fox(_, f) => {
                f.data_trusted_id_0 = first;
                f.data_trusted_id_1 = second;
                true
            }
            _ => false,
        }
    }
    /// `IronGolem.isPlayerCreated`.
    pub fn player_created(&self) -> Option<bool> {
        match self {
            Self::IronGolem(g) => Some(g.data_flags_id & 1 != 0),
            _ => None,
        }
    }
    /// `IronGolem.setPlayerCreated`; false for another kind.
    pub fn set_player_created(&mut self, v: bool) -> bool {
        match self {
            Self::IronGolem(g) => {
                g.data_flags_id = if v {
                    g.data_flags_id | 1
                } else {
                    g.data_flags_id & !1
                };
                true
            }
            _ => false,
        }
    }
    /// `Sheep.isSheared`, `Bogged.isSheared`, or a snow golem without its pumpkin.
    pub fn sheared(&self) -> Option<bool> {
        match self {
            Self::Sheep(_, s) => Some(s.data_wool_id & 16 != 0),
            Self::Bogged(b) => Some(b.data_sheared),
            Self::SnowGolem(s) => Some(s.data_pumpkin_id & 16 == 0),
            _ => None,
        }
    }
    /// Sets a sheep's or bogged's sheared slot, or a snow golem's pumpkin slot inverted; false for another kind.
    pub fn set_sheared(&mut self, v: bool) -> bool {
        match self {
            Self::Sheep(_, s) => {
                s.data_wool_id = if v {
                    s.data_wool_id | 16
                } else {
                    s.data_wool_id & !16
                };
                true
            }
            Self::Bogged(b) => {
                b.data_sheared = v;
                true
            }
            Self::SnowGolem(s) => {
                s.data_pumpkin_id = if v {
                    s.data_pumpkin_id & !16
                } else {
                    s.data_pumpkin_id | 16
                };
                true
            }
            _ => false,
        }
    }
    /// `Bat.DATA_ID_FLAGS` without bit 0 (resting, which the game publishes from `Extra.flag`).
    pub fn bat_flags(&self) -> Option<u8> {
        match self {
            Self::Bat(b) => Some(b.data_id_flags as u8 & !1),
            _ => None,
        }
    }
    /// Sets a bat's flag bits other than resting; false for another kind.
    pub fn set_bat_flags(&mut self, v: u8) -> bool {
        match self {
            Self::Bat(b) => {
                b.data_id_flags = ((b.data_id_flags as u8 & 1) | (v & !1)) as i8;
                true
            }
            _ => false,
        }
    }
    /// `Frog.getTongueTarget`'s entity id.
    pub fn tongue_target(&self) -> Option<Option<u32>> {
        match self {
            Self::Frog(_, f) => Some(f.data_tongue_target_id),
            _ => None,
        }
    }
    /// `Frog.setTongueTarget` / `eraseTongueTarget`; false for another kind.
    pub fn set_tongue_target(&mut self, v: Option<u32>) -> bool {
        match self {
            Self::Frog(_, f) => {
                f.data_tongue_target_id = v;
                true
            }
            _ => false,
        }
    }
    /// `Warden.getClientAngerLevel`.
    pub fn client_anger(&self) -> Option<i32> {
        match self {
            Self::Warden(w) => Some(w.client_anger_level),
            _ => None,
        }
    }
    /// `Warden.syncClientAngerLevel`; false for another kind.
    pub fn set_client_anger(&mut self, v: i32) -> bool {
        match self {
            Self::Warden(w) => {
                w.client_anger_level = v;
                true
            }
            _ => false,
        }
    }
    /// Enderman carried-block slot.
    pub fn carried(&self) -> Option<Option<SlotBlockState>> {
        match self {
            Self::Enderman(e) => Some(e.data_carry_state),
            _ => None,
        }
    }
    /// `EnderMan.setCarriedBlock`; false for another kind.
    pub fn set_carried(&mut self, v: Option<SlotBlockState>) -> bool {
        match self {
            Self::Enderman(e) => {
                e.data_carry_state = v;
                true
            }
            _ => false,
        }
    }
}

impl crate::entity_rules::EntityRules for MobRead<'_> {
    fn is_no_gravity(&self) -> bool {
        self.synced.no_gravity()
    }
}

/// A mob beside its synced slots, for a rule that reads the slots and writes the mob.
pub struct MobEntityMut<'a> {
    pub mob: &'a mut Mob,
    pub synced: MobSyncedRef<'a>,
}

impl crate::entity_rules::EntityRules for MobEntityMut<'_> {
    fn is_no_gravity(&self) -> bool {
        self.synced.no_gravity()
    }
}

/// Mob `key`'s stored synced slots from any entity store (server or client replica).
pub fn mob_synced_ref<O: crate::store::column::OccupantKey>(
    store: &crate::store::entity_store::EntityStore<O>,
    key: crate::store::key::EntityKey,
) -> Option<MobSyncedRef<'_>> {
    let base = store.base(key)?;
    MobSyncedRef::stored(base, store.cold(key)?, store.body(key)?)
}

/// Mob `key`'s row beside its stored base and synced slots from any entity store.
pub fn mob_read<'l, O: crate::store::column::OccupantKey>(
    mobs: &'l crate::store::column::SlotColumn<Mob>,
    store: &'l crate::store::entity_store::EntityStore<O>,
    key: crate::store::key::EntityKey,
) -> Option<MobRead<'l>> {
    Some(MobRead {
        mob: mobs.get(key)?,
        base: store.base(key)?,
        synced: mob_synced_ref(store, key)?,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests;
    use crate::store::entity_store::EntityStore;
    use crate::store::key::EntityKey;
    use crate::store::level_lifetime::{LevelLives, LevelRegistryPin as _};
    use crate::store::occupant::ServerOccupant;
    use crate::store::owner::ServerDirectory;
    use crate::store::synced::types::SyncedHeader;
    use mod_api::__private::entity_types as vt;
    use mod_api::EntityId;
    use sunrise_core::LevelKey;
    use sunrise_core::geometry::Vec3;

    pub(crate) struct Rig {
        lives: LevelLives,
        directory: ServerDirectory,
        store: EntityStore<ServerOccupant>,
    }

    impl Rig {
        pub(crate) fn new() -> Self {
            let mut lives = LevelLives::default();
            let lifetime = lives.open(LevelKey::OVERWORLD);
            Self {
                lives,
                directory: ServerDirectory::default(),
                store: EntityStore::new(lifetime),
            }
        }

        pub(crate) fn admit(&mut self, mob: &Mob) -> EntityKey {
            let at = Vec3::new(0.5, 64.0, 0.5);
            let id = EntityId::new(1).expect("a non-zero id");
            let kind = mob.kind.type_key;
            let mut base = EntityBase::new(id, kind, [0, 0, 0, 1], at, DEFAULT_MAX_AIR);
            let mut cold = ColdBase::new();
            let mut body = FamilyBody::for_kind(kind);
            MobSyncedWork::for_mob(mob, None).install(mob, &mut base, &mut cold, &mut body);
            let pin = self
                .lives
                .pin(self.store.lifetime())
                .expect("the level is open");
            let mut edit = self.store.edit_server_direct(&mut self.directory, pin);
            edit.spawn_with_body(base, cold, mob.bounds_at(at), body, true)
                .expect("the id is free")
        }

        fn clean(&mut self, key: EntityKey) {
            let rest = self
                .store
                .level_at_rest()
                .expect("no journal scope is open");
            self.store
                .clear_synced_dirty_at_rest(ServerOccupant::Entity(key), &rest);
        }

        pub(crate) fn lend(&self, key: EntityKey) -> MobSyncedWork {
            let base = self.store.base(key).expect("the mob is live");
            let cold = self.store.cold(key).expect("the mob is live");
            let body = self.store.body(key).expect("the mob is live");
            MobSyncedWork::lend(base, cold, body).expect("a mob body has living slots")
        }

        pub(crate) fn write_back(&mut self, key: EntityKey, mob: &Mob, work: &MobSyncedWork) {
            let base = *self.store.base(key).expect("the mob is live");
            let pin = self
                .lives
                .pin(self.store.lifetime())
                .expect("the level is open");
            let mut edit = self.store.edit_server_direct(&mut self.directory, pin);
            let mut synced = edit
                .synced(ServerOccupant::Entity(key))
                .expect("the mob is live");
            work.write_back(mob, &base, &mut synced);
        }

        /// `Entity.updateDataBeforeSync` for `mob`: the production [`project_dirty_effects`] over its stored slots.
        pub(crate) fn before_sync(&mut self, key: EntityKey, mob: &mut Mob) {
            let pin = self
                .lives
                .pin(self.store.lifetime())
                .expect("the level is open");
            let mut edit = self.store.edit_server_direct(&mut self.directory, pin);
            let mut synced = edit
                .synced(ServerOccupant::Entity(key))
                .expect("the mob is live");
            project_dirty_effects(mob, &mut synced);
        }

        /// The stored (published) invisible shared flag.
        pub(crate) fn invisible(&self, key: EntityKey) -> bool {
            let base = self.store.base(key).expect("the mob is live");
            base.synced().shared_flags & SHARED_FLAG_INVISIBLE != 0
        }

        fn dirty_slots(&self, key: EntityKey) -> Vec<u8> {
            let base = self.store.base(key).expect("the mob is live").synced();
            let header = self.store.body(key).expect("the mob is live").header();
            (0..8)
                .filter(|&slot| base.is_slot_dirty(slot))
                .chain(
                    (0..SyncedHeader::BITS)
                        .filter(|&bit| header.is_dirty(bit))
                        .map(|bit| bit + 8),
                )
                .collect()
        }
    }

    fn cow() -> Mob {
        Mob::new(sensor_scan_tests::kind(), 0.0)
    }

    fn cow_as(species: Species, type_key: EntityTypeKey) -> Mob {
        let mut mob = cow();
        let kind = Arc::make_mut(&mut mob.kind);
        kind.species = species;
        kind.type_key = type_key;
        mob
    }

    #[test]
    fn write_back_unchanged_leaves_all_slots_clean() {
        let mut rig = Rig::new();
        let mob = cow();
        let key = rig.admit(&mob);
        rig.clean(key);
        let work = rig.lend(key);
        assert!(!work.is_dirty());
        rig.write_back(key, &mob, &work);
        assert_eq!(rig.dirty_slots(key), Vec::<u8>::new());
    }

    #[test]
    fn write_back_changed_slot_marks_only_that_slot_dirty() {
        let mut rig = Rig::new();
        let mob = cow();
        let key = rig.admit(&mob);
        rig.clean(key);
        let mut work = rig.lend(key);
        work.set_no_ai(false);
        assert!(
            !work.is_dirty(),
            "a setter that changes nothing stays clean"
        );
        work.set_no_ai(true);
        assert!(work.is_dirty());
        rig.write_back(key, &mob, &work);
        assert_eq!(rig.dirty_slots(key), [MobC::DATA_MOB_FLAGS_ID.index()]);
        assert!(rig.lend(key).no_ai());
    }

    #[test]
    fn for_mob_starts_at_full_health_and_the_species_air_supply() {
        let work = MobSyncedWork::for_mob(&cow(), None);
        assert_eq!(work.health(), 10.0);
        assert_eq!(work.air(), 300);
        assert!(!work.no_gravity());
        for (species, type_key, air) in [
            (Species::Axolotl, vt::AXOLOTL, 6000),
            (Species::Dolphin, vt::DOLPHIN, 4800),
        ] {
            let work = MobSyncedWork::for_mob(&cow_as(species, type_key), None);
            assert_eq!(work.air(), air);
            assert_eq!(work.health(), 10.0);
        }
        let shulker = cow_as(Species::Shulker, vt::SHULKER);
        assert!(MobSyncedWork::for_mob(&shulker, None).no_gravity());
    }

    #[test]
    fn turn_accessors_route_base_sync_requests_and_pending_removal() {
        let mut rig = Rig::new();
        let mut mob = cow();
        let key = rig.admit(&mob);
        rig.clean(key);
        let mut base = *rig.store.base(key).expect("the mob is live");
        let mut work = rig.lend(key);
        assert_eq!(work.sync_requests(), SyncBits::EMPTY);
        assert_eq!(work.pending_removal(), None);
        {
            let mut turn = MobTurn {
                mob: &mut mob,
                base: &mut base,
                synced: &mut work,
            };
            turn.set_rotation(45.0, -15.0);
            turn.set_on_ground(true);
            turn.set_in_water(true);
            turn.set_in_lava(true);
            turn.set_no_physics(true);
            turn.set_invulnerable(true);
            turn.set_fire_ticks(80);
            turn.set_fall_distance(3.5);
            turn.set_tick_count(u32::MAX);
            turn.advance_tick_count();
            turn.request_needs_sync();
            turn.request_sync_position();
            turn.mark_removed(RemovalReason::Discarded);
            turn.mark_removed(RemovalReason::Killed);
            let read = turn.read();
            assert_eq!((read.yaw(), read.pitch()), (45.0, -15.0));
            assert!(read.on_ground() && read.in_water() && read.in_lava());
            assert!(read.no_physics() && read.invulnerable());
            assert_eq!(read.fire_ticks(), 80);
            assert_eq!(read.fall_distance(), 3.5);
            assert_eq!(read.tick_count(), 0);
            assert!(read.is_removed());
            assert_eq!(read.removal_reason(), Some(RemovalReason::Discarded));
            turn.clear_pending_removal();
            assert!(!turn.is_removed());
            assert_eq!(turn.removal_reason(), None);
        }
        assert!(!work.is_dirty());
        assert_eq!(work.sync_requests(), SyncBits::NEEDS | SyncBits::POSITION);
        let stored = rig.store.base(key).expect("the mob is live");
        let body = rig.store.body(key).expect("the mob is live");
        assert!(work.needs_sync(&mob, &base, stored, body));
        assert_eq!(
            work.take_sync_requests(),
            SyncBits::NEEDS | SyncBits::POSITION
        );
        assert_eq!(work.sync_requests(), SyncBits::EMPTY);
        work.set_pending_removal(Some(RemovalReason::Killed));
        assert_eq!(work.read().pending_removal(), Some(RemovalReason::Killed));
    }

    #[test]
    fn project_dirty_effects_writes_glowing_and_its_particle_before_sync() {
        use sunrise_protocol::entity_data::ParticleData;
        let mut rig = Rig::new();
        let mut mob = cow();
        let key = rig.admit(&mob);
        rig.clean(key);
        mob.load_effect(crate::mobs::StoredEffect::new("minecraft:glowing", 200, 0));
        let rest = rig.store.level_at_rest().expect("no journal scope is open");
        {
            let (_, _, mut io) = rig.store.split_for_k9_pass(&rest);
            let mut synced = io
                .synced(ServerOccupant::Entity(key))
                .expect("the mob is live");
            project_dirty_effects(&mut mob, &mut synced);
        }
        assert!(!mob.effects_dirty);
        let shared = rig.store.base(key).expect("the mob is live").synced();
        assert_eq!(shared.shared_flags & (1 << 6), 1 << 6, "glowing");
        assert_eq!(shared.shared_flags & (1 << 5), 0, "not invisible");
        let living = rig.store.body(key).and_then(FamilyBody::living);
        let living = living.expect("a cow is living");
        // Glowing's colour 0x94A061 at full alpha, as `minecraft:entity_effect` (id 28).
        let want = Particle {
            id: 28,
            data: Some(ParticleData::Color(0xFF94_A061_u32 as i32)),
        };
        let particles = &living.data_effect_particles.value().0;
        let shown: Vec<_> = particles.iter().map(|p| p.value().0.clone()).collect();
        assert_eq!(shown, [want]);
        assert!(!living.data_effect_ambience_id);
        assert_eq!(rig.dirty_slots(key), [0, 10]);
    }
}
