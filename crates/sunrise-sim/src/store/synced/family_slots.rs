use super::super::classes_generated::{
    AbstractArrowSlots, AbstractBoatSlots, AbstractChestedHorseSlots, AbstractCubeMobSlots,
    AbstractFishSlots, AbstractHorseSlots, AbstractMinecartSlots, AbstractNautilusSlots,
    AbstractPiglinSlots, AbstractVillagerSlots, AgeableMobSlots, AllaySlots, ArmadilloSlots,
    ArmorStandSlots, ArmorStandSyncedSlots, ArrowSlots, AvatarSlots, AxolotlSlots, BatSlots,
    BeeSlots, BlazeSlots, BlockDisplaySlots, BoatSyncedSlots, BoggedSlots, CamelSlots,
    CartBaseSyncedSlots, CatSlots, ChickenSlots, CopperGolemSlots, CowSlots, CreakingSlots,
    CreeperSlots, CushionSlots, CushionSyncedSlots, DolphinSlots, EndCrystalSlots,
    EndCrystalSyncedSlots, EndermanSlots, ExperienceOrbSlots, ExperienceOrbSyncedSlots,
    EyeOfEnderSlots, EyeOfEnderSyncedSlots, FallingBlockEntitySlots, FallingBlockSyncedSlots,
    FireballSlots, FireworkRocketEntitySlots, FireworkRocketSyncedSlots, FishingHookSlots,
    FishingHookSyncedSlots, FoxSlots, FrogSlots, GhastSlots, GlowSquidSlots, GoatSlots,
    GuardianSlots, HangingEntitySlots, HappyGhastSlots, HoglinSlots, HorseSlots, InteractionSlots,
    InteractionSyncedSlots, IronGolemSlots, ItemDisplaySlots, ItemFrameSlots, ItemFrameSyncedSlots,
    LivingSlots, LlamaSlots, MannequinSlots, MannequinSyncedSlots, MinecartCommandBlockSlots,
    MinecartFurnaceSlots, MushroomCowSlots, OcelotSlots, OminousItemSpawnerSlots,
    OminousItemSpawnerSyncedSlots, PaintingSlots, PaintingSyncedSlots, PandaSlots, ParrotSlots,
    PhantomSlots, PigSlots, PiglinSlots, PillagerSlots, PolarBearSlots, PrimedTntSlots,
    PrimedTntSyncedSlots, PufferfishSlots, RabbitSlots, RaiderSlots, SalmonSlots, SheepSlots,
    ShulkerSlots, SkeletonSlots, SnifferSlots, SnowGolemSlots, SpellcasterIllagerSlots,
    SpiderSlots, StriderSlots, SulfurCubeSlots, TadpoleSlots, TamableAnimalSlots, TextDisplaySlots,
    ThrowableItemProjectileSlots, ThrownTridentSlots, ThrownTridentSyncedSlots, TropicalFishSlots,
    TurtleSlots, VehicleEntitySlots, VexSlots, VillagerSlots, WardenSlots, WitchSlots,
    WitherBossSlots, WitherSkullSlots, WolfSlots, ZoglinSlots, ZombieNautilusSlots, ZombieSlots,
    ZombieVillagerSlots,
};
use super::super::key::Occupant;
use super::identity::{IdentifiedSlotMut, IdentifiedSlotRef, IdentityAssign, IdentitySlotValue};
use super::receive::SyncedWireValue;
use super::types::{
    Accessor, Ancestor, Changed, Class, Identified, IdentityAccessor, SlotArmadilloState,
    SlotBlockState, SlotComponent, SlotCopperGolemState, SlotDirection, SlotDyeColor,
    SlotHumanoidArm, SlotItemStack, SlotPaintingVariant, SlotParticles, SlotResolvableProfile,
    SlotSnifferState, SlotValue, SlotVariantId, SlotVillagerData, SlotWeatherState, SyncedHeader,
};
use super::write::{SyncedMut, ViewMut, read_plain_slot, write_plain_slot};
use mod_api::{__private::entity_types, EntityTypeKey};
use sunrise_core::nbt::Tag;
use sunrise_items::items::ItemStack;
use sunrise_protocol::entity_data::Value;

const DEFAULT_VILLAGER_DATA: SlotVillagerData = SlotVillagerData {
    kind: 2,
    profession: 0,
    level: 1,
};

const DEFAULT_ITEM_SNOWBALL: i32 = 1132;
const DEFAULT_ITEM_EGG: i32 = 1148;
const DEFAULT_ITEM_ENDER_PEARL: i32 = 1265;
const DEFAULT_ITEM_ENDER_EYE: i32 = 1278;
const DEFAULT_ITEM_EXPERIENCE_BOTTLE: i32 = 1368;
const DEFAULT_ITEM_FIRE_CHARGE: i32 = 1369;
const DEFAULT_ITEM_FIREWORK_ROCKET: i32 = 1393;
const DEFAULT_ITEM_SPLASH_POTION: i32 = 1442;
const DEFAULT_ITEM_LINGERING_POTION: i32 = 1445;

macro_rules! plain_slots_rw {
    ($read:ident, $write:ident, $ty:ty, $( $idx:literal => $field:ident ),+ $(,)?) => {
        fn $read(slots: &$ty, index: u8) -> Option<SyncedWireValue> {
            match index {
                $( $idx => Some(read_plain_slot(&slots.$field)), )+
                _ => None,
            }
        }

        fn $write(slots: &mut $ty, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
            match index {
                $( $idx => write_plain_slot(&mut slots.$field, value), )+
                _ => None,
            }
        }
    };
}

pub fn default_living_slots() -> LivingSlots {
    LivingSlots {
        data_living_entity_flags: 0,
        data_health_id: 1.0,
        data_effect_particles: Identified::canonical(),
        data_effect_ambience_id: false,
        data_arrow_count_id: 0,
        data_stinger_count_id: 0,
        sleeping_pos_id: None,
    }
}

pub fn read_living_plain(living: &LivingSlots, index: u8) -> Option<SyncedWireValue> {
    match index {
        8 => Some(read_plain_slot(&living.data_living_entity_flags)),
        9 => Some(read_plain_slot(&living.data_health_id)),
        11 => Some(read_plain_slot(&living.data_effect_ambience_id)),
        12 => Some(read_plain_slot(&living.data_arrow_count_id)),
        13 => Some(read_plain_slot(&living.data_stinger_count_id)),
        14 => Some(read_plain_slot(&living.sleeping_pos_id)),
        _ => None,
    }
}

pub fn write_living_plain(
    living: &mut LivingSlots,
    index: u8,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    match index {
        8 => write_plain_slot(&mut living.data_living_entity_flags, value),
        9 => write_plain_slot(&mut living.data_health_id, value),
        11 => write_plain_slot(&mut living.data_effect_ambience_id, value),
        12 => write_plain_slot(&mut living.data_arrow_count_id, value),
        13 => write_plain_slot(&mut living.data_stinger_count_id, value),
        14 => write_plain_slot(&mut living.sleeping_pos_id, value),
        _ => None,
    }
}

pub fn read_living_for_pack(living: &LivingSlots, index: u8) -> Option<Value> {
    match index {
        10 => Some(living.data_effect_particles.value().to_wire()),
        _ => read_living_plain(living, index),
    }
}

pub fn default_avatar_slots() -> AvatarSlots {
    AvatarSlots {
        data_player_main_hand: SlotHumanoidArm(1),
        data_player_mode_customisation: 0,
    }
}

pub fn read_avatar_plain(avatar: &AvatarSlots, index: u8) -> Option<SyncedWireValue> {
    match index {
        15 => Some(read_plain_slot(&avatar.data_player_main_hand)),
        16 => Some(read_plain_slot(&avatar.data_player_mode_customisation)),
        _ => None,
    }
}

pub fn write_avatar_plain(
    avatar: &mut AvatarSlots,
    index: u8,
    value: SyncedWireValue,
) -> Option<SyncedWireValue> {
    match index {
        15 => write_plain_slot(&mut avatar.data_player_main_hand, value),
        16 => write_plain_slot(&mut avatar.data_player_mode_customisation, value),
        _ => None,
    }
}

plain_slots_rw!(
    read_text_display_plain,
    write_text_display_plain,
    TextDisplaySlots,
    23 => data_text_id,
    24 => data_line_width_id,
    25 => data_background_color_id,
    26 => data_text_opacity_id,
    27 => data_style_flags_id,
);

#[derive(Clone, Debug, Default)]
pub enum DisplayKindSlots {
    #[default]
    None,
    Block(BlockDisplaySlots),
    Item {
        slots: ItemDisplaySlots,
        stack: Option<ItemStack>,
    },
    Text(TextDisplaySlots),
}

impl DisplayKindSlots {
    pub fn new_block() -> Self {
        Self::Block(BlockDisplaySlots {
            data_block_state_id: SlotBlockState(0),
        })
    }

    pub fn new_item() -> Self {
        Self::Item {
            slots: ItemDisplaySlots {
                data_item_stack_id: Identified::canonical(),
                data_item_display_id: 0,
            },
            stack: None,
        }
    }

    pub fn new_text() -> Self {
        Self::Text(TextDisplaySlots {
            data_text_id: SlotComponent::default(),
            data_line_width_id: 200,
            data_background_color_id: 0x4000_0000,
            data_text_opacity_id: -1,
            data_style_flags_id: 0,
        })
    }

    pub fn for_kind(kind: EntityTypeKey) -> Self {
        match kind {
            entity_types::BLOCK_DISPLAY => Self::new_block(),
            entity_types::ITEM_DISPLAY => Self::new_item(),
            entity_types::TEXT_DISPLAY => Self::new_text(),
            _ => Self::None,
        }
    }

    pub fn block(&self) -> Option<&BlockDisplaySlots> {
        match self {
            Self::Block(slots) => Some(slots),
            _ => None,
        }
    }

    pub fn item(&self) -> Option<&ItemDisplaySlots> {
        match self {
            Self::Item { slots, .. } => Some(slots),
            _ => None,
        }
    }

    pub fn item_stack(&self) -> Option<&ItemStack> {
        match self {
            Self::Item { stack, .. } => stack.as_ref(),
            _ => None,
        }
    }

    pub fn set_item_stack(&mut self, stack: Option<ItemStack>) -> bool {
        match self {
            Self::Item { stack: slot, .. } => {
                *slot = stack;
                true
            }
            _ => false,
        }
    }

    pub fn text(&self) -> Option<&TextDisplaySlots> {
        match self {
            Self::Text(slots) => Some(slots),
            _ => None,
        }
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match (self, index) {
            (Self::Block(slots), 23) => Some(read_plain_slot(&slots.data_block_state_id)),
            (Self::Item { slots, .. }, 24) => Some(read_plain_slot(&slots.data_item_display_id)),
            (Self::Text(slots), 23..=27) => read_text_display_plain(slots, index),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match (self, index) {
            (Self::Block(slots), 23) => write_plain_slot(&mut slots.data_block_state_id, value),
            (Self::Item { slots, .. }, 24) => {
                write_plain_slot(&mut slots.data_item_display_id, value)
            }
            (Self::Text(slots), 23..=27) => write_text_display_plain(slots, index, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match (self, index) {
            (Self::Item { slots, .. }, 23) => {
                Some(IdentifiedSlotRef::ItemStack(&slots.data_item_stack_id))
            }
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match (self, index) {
            (Self::Item { slots, .. }, 23) => {
                Some(IdentifiedSlotMut::ItemStack(&mut slots.data_item_stack_id))
            }
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match (self, index) {
            (Self::Item { slots, .. }, 23) => Some(slots.data_item_stack_id.value().to_wire()),
            _ => self.read_plain(index),
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match (self, index) {
            (Self::Item { slots, .. }, 23) => Some(
                slots
                    .data_item_stack_id
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

plain_slots_rw!(
    read_ageable_plain,
    write_ageable_plain,
    AgeableMobSlots,
    16 => data_baby_id,
    17 => age_locked,
);
plain_slots_rw!(
    read_tamable_plain,
    write_tamable_plain,
    TamableAnimalSlots,
    18 => data_flags_id,
    19 => data_owneruuid_id,
);
plain_slots_rw!(
    read_abstract_horse_plain,
    write_abstract_horse_plain,
    AbstractHorseSlots,
    18 => data_id_flags,
);
plain_slots_rw!(
    read_chested_horse_plain,
    write_chested_horse_plain,
    AbstractChestedHorseSlots,
    19 => data_id_chest,
);
plain_slots_rw!(
    read_llama_plain,
    write_llama_plain,
    LlamaSlots,
    20 => data_strength_id,
    21 => data_variant_id,
);
plain_slots_rw!(
    read_camel_plain,
    write_camel_plain,
    CamelSlots,
    19 => dash,
    20 => last_pose_change_tick,
);
plain_slots_rw!(
    read_horse_plain,
    write_horse_plain,
    HorseSlots,
    19 => data_id_type_variant,
);
plain_slots_rw!(
    read_fish_plain,
    write_fish_plain,
    AbstractFishSlots,
    16 => from_bucket,
);
plain_slots_rw!(
    read_pufferfish_plain,
    write_pufferfish_plain,
    PufferfishSlots,
    17 => puff_state,
);
plain_slots_rw!(
    read_salmon_plain,
    write_salmon_plain,
    SalmonSlots,
    17 => data_type,
);
plain_slots_rw!(
    read_tropical_fish_plain,
    write_tropical_fish_plain,
    TropicalFishSlots,
    17 => data_id_type_variant,
);
plain_slots_rw!(
    read_tadpole_plain,
    write_tadpole_plain,
    TadpoleSlots,
    17 => age_locked,
);
plain_slots_rw!(
    read_cube_mob_plain,
    write_cube_mob_plain,
    AbstractCubeMobSlots,
    18 => id_size,
);
plain_slots_rw!(
    read_sulfur_cube_plain,
    write_sulfur_cube_plain,
    SulfurCubeSlots,
    19 => max_fuse,
    20 => from_bucket,
);
plain_slots_rw!(
    read_abstract_villager_plain,
    write_abstract_villager_plain,
    AbstractVillagerSlots,
    18 => data_unhappy_counter,
);
plain_slots_rw!(
    read_villager_plain,
    write_villager_plain,
    VillagerSlots,
    19 => data_villager_data,
    20 => data_villager_data_finalized,
);
plain_slots_rw!(
    read_abstract_piglin_plain,
    write_abstract_piglin_plain,
    AbstractPiglinSlots,
    16 => data_immune_to_zombification,
);
plain_slots_rw!(
    read_piglin_plain,
    write_piglin_plain,
    PiglinSlots,
    17 => data_baby_id,
    18 => data_is_charging_crossbow,
    19 => data_is_dancing,
);
plain_slots_rw!(
    read_abstract_nautilus_plain,
    write_abstract_nautilus_plain,
    AbstractNautilusSlots,
    20 => dash,
);
plain_slots_rw!(
    read_zombie_nautilus_plain,
    write_zombie_nautilus_plain,
    ZombieNautilusSlots,
    21 => data_variant_id,
);
plain_slots_rw!(
    read_raider_plain,
    write_raider_plain,
    RaiderSlots,
    16 => is_celebrating,
);
plain_slots_rw!(
    read_pillager_plain,
    write_pillager_plain,
    PillagerSlots,
    17 => is_charging_crossbow,
);
plain_slots_rw!(
    read_spellcaster_plain,
    write_spellcaster_plain,
    SpellcasterIllagerSlots,
    17 => data_spell_casting_id,
);
plain_slots_rw!(
    read_witch_plain,
    write_witch_plain,
    WitchSlots,
    17 => data_using_item,
);
plain_slots_rw!(
    read_zombie_plain,
    write_zombie_plain,
    ZombieSlots,
    16 => data_baby_id,
    17 => data_special_type_id,
    18 => data_drowned_conversion_id,
);
plain_slots_rw!(
    read_zombie_villager_plain,
    write_zombie_villager_plain,
    ZombieVillagerSlots,
    19 => data_converting_id,
    20 => data_villager_data,
    21 => data_villager_data_finalized,
);
plain_slots_rw!(
    read_allay_plain,
    write_allay_plain,
    AllaySlots,
    16 => data_dancing,
    17 => data_can_duplicate,
);
plain_slots_rw!(
    read_armadillo_plain,
    write_armadillo_plain,
    ArmadilloSlots,
    18 => armadillo_state,
);
plain_slots_rw!(
    read_axolotl_plain,
    write_axolotl_plain,
    AxolotlSlots,
    18 => data_variant,
    19 => data_playing_dead,
    20 => from_bucket,
);
plain_slots_rw!(
    read_bat_plain,
    write_bat_plain,
    BatSlots,
    16 => data_id_flags,
);
plain_slots_rw!(
    read_bee_plain,
    write_bee_plain,
    BeeSlots,
    18 => data_flags_id,
    19 => data_anger_end_time,
);
plain_slots_rw!(
    read_blaze_plain,
    write_blaze_plain,
    BlazeSlots,
    16 => data_flags_id,
);
plain_slots_rw!(
    read_bogged_plain,
    write_bogged_plain,
    BoggedSlots,
    16 => data_sheared,
);
plain_slots_rw!(
    read_cat_plain,
    write_cat_plain,
    CatSlots,
    20 => data_variant_id,
    21 => is_lying,
    22 => relax_state_one,
    23 => data_collar_color,
    24 => data_sound_variant_id,
);
plain_slots_rw!(
    read_chicken_plain,
    write_chicken_plain,
    ChickenSlots,
    18 => data_variant_id,
    19 => data_sound_variant_id,
);
plain_slots_rw!(
    read_copper_golem_plain,
    write_copper_golem_plain,
    CopperGolemSlots,
    16 => data_weather_state,
    17 => copper_golem_state,
);
plain_slots_rw!(
    read_cow_plain,
    write_cow_plain,
    CowSlots,
    18 => data_variant_id,
    19 => data_sound_variant_id,
);
plain_slots_rw!(
    read_creaking_plain,
    write_creaking_plain,
    CreakingSlots,
    16 => can_move,
    17 => is_active,
    18 => is_tearing_down,
    19 => home_pos,
);
plain_slots_rw!(
    read_creeper_plain,
    write_creeper_plain,
    CreeperSlots,
    16 => data_swell_dir,
    17 => data_is_powered,
    18 => data_is_ignited,
);
plain_slots_rw!(
    read_dolphin_plain,
    write_dolphin_plain,
    DolphinSlots,
    18 => got_fish,
    19 => moistness_level,
);
plain_slots_rw!(
    read_enderman_plain,
    write_enderman_plain,
    EndermanSlots,
    16 => data_carry_state,
    17 => data_creepy,
    18 => data_stared_at,
);
plain_slots_rw!(
    read_fox_plain,
    write_fox_plain,
    FoxSlots,
    18 => data_type_id,
    19 => data_flags_id,
    20 => data_trusted_id_0,
    21 => data_trusted_id_1,
);
plain_slots_rw!(
    read_frog_plain,
    write_frog_plain,
    FrogSlots,
    18 => data_variant_id,
    19 => data_tongue_target_id,
);
plain_slots_rw!(
    read_ghast_plain,
    write_ghast_plain,
    GhastSlots,
    16 => data_is_charging,
);
plain_slots_rw!(
    read_glow_squid_plain,
    write_glow_squid_plain,
    GlowSquidSlots,
    18 => data_dark_ticks_remaining,
);
plain_slots_rw!(
    read_goat_plain,
    write_goat_plain,
    GoatSlots,
    18 => data_is_screaming_goat,
    19 => data_has_left_horn,
    20 => data_has_right_horn,
);
plain_slots_rw!(
    read_guardian_plain,
    write_guardian_plain,
    GuardianSlots,
    16 => data_id_moving,
    17 => data_id_attack_target,
);
plain_slots_rw!(
    read_happy_ghast_plain,
    write_happy_ghast_plain,
    HappyGhastSlots,
    18 => is_leash_holder,
    19 => stays_still,
);
plain_slots_rw!(
    read_hoglin_plain,
    write_hoglin_plain,
    HoglinSlots,
    18 => data_immune_to_zombification,
);
plain_slots_rw!(
    read_iron_golem_plain,
    write_iron_golem_plain,
    IronGolemSlots,
    16 => data_flags_id,
);
plain_slots_rw!(
    read_mushroom_cow_plain,
    write_mushroom_cow_plain,
    MushroomCowSlots,
    18 => data_type,
);
plain_slots_rw!(
    read_ocelot_plain,
    write_ocelot_plain,
    OcelotSlots,
    18 => data_trusting,
);
plain_slots_rw!(
    read_panda_plain,
    write_panda_plain,
    PandaSlots,
    18 => unhappy_counter,
    19 => sneeze_counter,
    20 => eat_counter,
    21 => main_gene_id,
    22 => hidden_gene_id,
    23 => data_id_flags,
);
plain_slots_rw!(
    read_parrot_plain,
    write_parrot_plain,
    ParrotSlots,
    20 => data_variant_id,
);
plain_slots_rw!(
    read_phantom_plain,
    write_phantom_plain,
    PhantomSlots,
    16 => id_size,
);
plain_slots_rw!(
    read_pig_plain,
    write_pig_plain,
    PigSlots,
    18 => data_boost_time,
    19 => data_variant_id,
    20 => data_sound_variant_id,
);
plain_slots_rw!(
    read_polar_bear_plain,
    write_polar_bear_plain,
    PolarBearSlots,
    18 => data_standing_id,
);
plain_slots_rw!(
    read_rabbit_plain,
    write_rabbit_plain,
    RabbitSlots,
    18 => data_type_id,
);
plain_slots_rw!(
    read_sheep_plain,
    write_sheep_plain,
    SheepSlots,
    18 => data_wool_id,
);
plain_slots_rw!(
    read_shulker_plain,
    write_shulker_plain,
    ShulkerSlots,
    16 => data_attach_face_id,
    17 => data_peek_id,
    18 => data_color_id,
);
plain_slots_rw!(
    read_skeleton_plain,
    write_skeleton_plain,
    SkeletonSlots,
    16 => data_stray_conversion_id,
);
plain_slots_rw!(
    read_sniffer_plain,
    write_sniffer_plain,
    SnifferSlots,
    18 => data_state,
    19 => data_drop_seed_at_tick,
);
plain_slots_rw!(
    read_snow_golem_plain,
    write_snow_golem_plain,
    SnowGolemSlots,
    16 => data_pumpkin_id,
);
plain_slots_rw!(
    read_spider_plain,
    write_spider_plain,
    SpiderSlots,
    16 => data_flags_id,
);
plain_slots_rw!(
    read_strider_plain,
    write_strider_plain,
    StriderSlots,
    18 => data_boost_time,
    19 => data_suffocating,
);
plain_slots_rw!(
    read_turtle_plain,
    write_turtle_plain,
    TurtleSlots,
    18 => has_egg,
    19 => laying_egg,
);
plain_slots_rw!(
    read_vex_plain,
    write_vex_plain,
    VexSlots,
    16 => data_flags_id,
);
plain_slots_rw!(
    read_warden_plain,
    write_warden_plain,
    WardenSlots,
    16 => client_anger_level,
);
plain_slots_rw!(
    read_wither_boss_plain,
    write_wither_boss_plain,
    WitherBossSlots,
    16 => data_target_a,
    17 => data_target_b,
    18 => data_target_c,
    19 => data_id_inv,
);
plain_slots_rw!(
    read_wolf_plain,
    write_wolf_plain,
    WolfSlots,
    20 => data_interested_id,
    21 => data_collar_color,
    22 => data_anger_end_time,
    23 => data_variant_id,
    24 => data_sound_variant_id,
);
plain_slots_rw!(
    read_zoglin_plain,
    write_zoglin_plain,
    ZoglinSlots,
    16 => data_baby_id,
);

fn default_ageable() -> AgeableMobSlots {
    AgeableMobSlots {
        data_baby_id: false,
        age_locked: false,
    }
}

fn default_tamable() -> TamableAnimalSlots {
    TamableAnimalSlots {
        data_flags_id: 0,
        data_owneruuid_id: None,
    }
}

fn default_abstract_horse() -> AbstractHorseSlots {
    AbstractHorseSlots { data_id_flags: 0 }
}

fn default_chested_horse() -> AbstractChestedHorseSlots {
    AbstractChestedHorseSlots {
        data_id_chest: false,
    }
}

fn default_fish() -> AbstractFishSlots {
    AbstractFishSlots { from_bucket: false }
}

fn default_cube_mob() -> AbstractCubeMobSlots {
    AbstractCubeMobSlots { id_size: 1 }
}

fn default_abstract_villager() -> AbstractVillagerSlots {
    AbstractVillagerSlots {
        data_unhappy_counter: 0,
    }
}

fn default_abstract_piglin() -> AbstractPiglinSlots {
    AbstractPiglinSlots {
        data_immune_to_zombification: false,
    }
}

fn default_abstract_nautilus() -> AbstractNautilusSlots {
    AbstractNautilusSlots { dash: false }
}

fn default_raider() -> RaiderSlots {
    RaiderSlots {
        is_celebrating: false,
    }
}

fn default_zombie() -> ZombieSlots {
    ZombieSlots {
        data_baby_id: false,
        data_special_type_id: 0,
        data_drowned_conversion_id: false,
    }
}

#[derive(Clone, Debug)]
pub enum MobSpeciesSlots {
    Cod(AbstractFishSlots),
    Pufferfish(AbstractFishSlots, PufferfishSlots),
    Salmon(AbstractFishSlots, SalmonSlots),
    Tadpole(AbstractFishSlots, TadpoleSlots),
    TropicalFish(AbstractFishSlots, TropicalFishSlots),
    PiglinBrute(AbstractPiglinSlots),
    Piglin(AbstractPiglinSlots, PiglinSlots),
    Squid(AgeableMobSlots),
    CubeMob(AgeableMobSlots, AbstractCubeMobSlots),
    SulfurCube(AgeableMobSlots, AbstractCubeMobSlots, SulfurCubeSlots),
    AbstractHorse(AgeableMobSlots, AbstractHorseSlots),
    ChestedHorse(
        AgeableMobSlots,
        AbstractHorseSlots,
        AbstractChestedHorseSlots,
    ),
    Llama(
        AgeableMobSlots,
        AbstractHorseSlots,
        AbstractChestedHorseSlots,
        LlamaSlots,
    ),
    Camel(AgeableMobSlots, AbstractHorseSlots, CamelSlots),
    Horse(AgeableMobSlots, AbstractHorseSlots, HorseSlots),
    AbstractVillager(AgeableMobSlots, AbstractVillagerSlots),
    Villager(AgeableMobSlots, AbstractVillagerSlots, VillagerSlots),
    Armadillo(AgeableMobSlots, ArmadilloSlots),
    Axolotl(AgeableMobSlots, AxolotlSlots),
    Bee(AgeableMobSlots, BeeSlots),
    Chicken(AgeableMobSlots, ChickenSlots),
    Cow(AgeableMobSlots, CowSlots),
    Dolphin(AgeableMobSlots, DolphinSlots),
    Fox(AgeableMobSlots, FoxSlots),
    Frog(AgeableMobSlots, FrogSlots),
    GlowSquid(AgeableMobSlots, GlowSquidSlots),
    Goat(AgeableMobSlots, GoatSlots),
    HappyGhast(AgeableMobSlots, HappyGhastSlots),
    Hoglin(AgeableMobSlots, HoglinSlots),
    MushroomCow(AgeableMobSlots, MushroomCowSlots),
    Ocelot(AgeableMobSlots, OcelotSlots),
    Panda(AgeableMobSlots, PandaSlots),
    Pig(AgeableMobSlots, PigSlots),
    PolarBear(AgeableMobSlots, PolarBearSlots),
    Rabbit(AgeableMobSlots, RabbitSlots),
    Sheep(AgeableMobSlots, SheepSlots),
    Sniffer(AgeableMobSlots, SnifferSlots),
    Strider(AgeableMobSlots, StriderSlots),
    Turtle(AgeableMobSlots, TurtleSlots),
    Nautilus(AgeableMobSlots, TamableAnimalSlots, AbstractNautilusSlots),
    ZombieNautilus(
        AgeableMobSlots,
        TamableAnimalSlots,
        AbstractNautilusSlots,
        ZombieNautilusSlots,
    ),
    Cat(AgeableMobSlots, TamableAnimalSlots, CatSlots),
    Parrot(AgeableMobSlots, TamableAnimalSlots, ParrotSlots),
    Wolf(AgeableMobSlots, TamableAnimalSlots, WolfSlots),
    Raider(RaiderSlots),
    Pillager(RaiderSlots, PillagerSlots),
    SpellcasterIllager(RaiderSlots, SpellcasterIllagerSlots),
    Witch(RaiderSlots, WitchSlots),
    Zombie(ZombieSlots),
    ZombieVillager(ZombieSlots, ZombieVillagerSlots),
    Allay(AllaySlots),
    Bat(BatSlots),
    Blaze(BlazeSlots),
    Bogged(BoggedSlots),
    CopperGolem(CopperGolemSlots),
    Creaking(CreakingSlots),
    Creeper(CreeperSlots),
    Enderman(EndermanSlots),
    Ghast(GhastSlots),
    Guardian(GuardianSlots),
    IronGolem(IronGolemSlots),
    Phantom(PhantomSlots),
    Shulker(ShulkerSlots),
    Skeleton(SkeletonSlots),
    SnowGolem(SnowGolemSlots),
    Spider(SpiderSlots),
    Vex(VexSlots),
    Warden(WardenSlots),
    WitherBoss(WitherBossSlots),
    Zoglin(ZoglinSlots),
}

impl MobSpeciesSlots {
    pub fn for_kind(kind: EntityTypeKey) -> Option<Self> {
        Some(match kind {
            entity_types::COD => Self::Cod(default_fish()),
            entity_types::PUFFERFISH => {
                Self::Pufferfish(default_fish(), PufferfishSlots { puff_state: 0 })
            }
            entity_types::SALMON => Self::Salmon(default_fish(), SalmonSlots { data_type: 1 }),
            entity_types::TADPOLE => {
                Self::Tadpole(default_fish(), TadpoleSlots { age_locked: false })
            }
            entity_types::TROPICAL_FISH => Self::TropicalFish(
                default_fish(),
                TropicalFishSlots {
                    data_id_type_variant: 0,
                },
            ),
            entity_types::PIGLIN_BRUTE => Self::PiglinBrute(default_abstract_piglin()),
            entity_types::PIGLIN => Self::Piglin(
                default_abstract_piglin(),
                PiglinSlots {
                    data_baby_id: false,
                    data_is_charging_crossbow: false,
                    data_is_dancing: false,
                },
            ),
            entity_types::SQUID => Self::Squid(default_ageable()),
            entity_types::SLIME | entity_types::MAGMA_CUBE => {
                Self::CubeMob(default_ageable(), default_cube_mob())
            }
            entity_types::SULFUR_CUBE => Self::SulfurCube(
                default_ageable(),
                default_cube_mob(),
                SulfurCubeSlots {
                    max_fuse: -1,
                    from_bucket: false,
                },
            ),
            entity_types::SKELETON_HORSE | entity_types::ZOMBIE_HORSE => {
                Self::AbstractHorse(default_ageable(), default_abstract_horse())
            }
            entity_types::DONKEY | entity_types::MULE => Self::ChestedHorse(
                default_ageable(),
                default_abstract_horse(),
                default_chested_horse(),
            ),
            entity_types::LLAMA | entity_types::TRADER_LLAMA => Self::Llama(
                default_ageable(),
                default_abstract_horse(),
                default_chested_horse(),
                LlamaSlots {
                    data_strength_id: 0,
                    data_variant_id: 0,
                },
            ),
            entity_types::CAMEL | entity_types::CAMEL_HUSK => Self::Camel(
                default_ageable(),
                default_abstract_horse(),
                CamelSlots {
                    dash: false,
                    last_pose_change_tick: 0,
                },
            ),
            entity_types::HORSE => Self::Horse(
                default_ageable(),
                default_abstract_horse(),
                HorseSlots {
                    data_id_type_variant: 0,
                },
            ),
            entity_types::WANDERING_TRADER => {
                Self::AbstractVillager(default_ageable(), default_abstract_villager())
            }
            entity_types::VILLAGER => Self::Villager(
                default_ageable(),
                default_abstract_villager(),
                VillagerSlots {
                    data_villager_data: DEFAULT_VILLAGER_DATA,
                    data_villager_data_finalized: false,
                },
            ),
            entity_types::ARMADILLO => Self::Armadillo(
                default_ageable(),
                ArmadilloSlots {
                    armadillo_state: SlotArmadilloState(0),
                },
            ),
            entity_types::AXOLOTL => Self::Axolotl(
                default_ageable(),
                AxolotlSlots {
                    data_variant: 0,
                    data_playing_dead: false,
                    from_bucket: false,
                },
            ),
            entity_types::BEE => Self::Bee(
                default_ageable(),
                BeeSlots {
                    data_flags_id: 0,
                    data_anger_end_time: -1,
                },
            ),
            entity_types::CHICKEN => Self::Chicken(
                default_ageable(),
                ChickenSlots {
                    data_variant_id: SlotVariantId(0),
                    data_sound_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::COW => Self::Cow(
                default_ageable(),
                CowSlots {
                    data_variant_id: SlotVariantId(0),
                    data_sound_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::DOLPHIN => Self::Dolphin(
                default_ageable(),
                DolphinSlots {
                    got_fish: false,
                    moistness_level: 2400,
                },
            ),
            entity_types::FOX => Self::Fox(
                default_ageable(),
                FoxSlots {
                    data_type_id: 0,
                    data_flags_id: 0,
                    data_trusted_id_0: None,
                    data_trusted_id_1: None,
                },
            ),
            entity_types::FROG => Self::Frog(
                default_ageable(),
                FrogSlots {
                    data_variant_id: SlotVariantId(0),
                    data_tongue_target_id: None,
                },
            ),
            entity_types::GLOW_SQUID => Self::GlowSquid(
                default_ageable(),
                GlowSquidSlots {
                    data_dark_ticks_remaining: 0,
                },
            ),
            entity_types::GOAT => Self::Goat(
                default_ageable(),
                GoatSlots {
                    data_is_screaming_goat: false,
                    data_has_left_horn: true,
                    data_has_right_horn: true,
                },
            ),
            entity_types::HAPPY_GHAST => Self::HappyGhast(
                default_ageable(),
                HappyGhastSlots {
                    is_leash_holder: false,
                    stays_still: false,
                },
            ),
            entity_types::HOGLIN => Self::Hoglin(
                default_ageable(),
                HoglinSlots {
                    data_immune_to_zombification: false,
                },
            ),
            entity_types::MOOSHROOM => {
                Self::MushroomCow(default_ageable(), MushroomCowSlots { data_type: 0 })
            }
            entity_types::OCELOT => Self::Ocelot(
                default_ageable(),
                OcelotSlots {
                    data_trusting: false,
                },
            ),
            entity_types::PANDA => Self::Panda(
                default_ageable(),
                PandaSlots {
                    unhappy_counter: 0,
                    sneeze_counter: 0,
                    eat_counter: 0,
                    main_gene_id: 0,
                    hidden_gene_id: 0,
                    data_id_flags: 0,
                },
            ),
            entity_types::PIG => Self::Pig(
                default_ageable(),
                PigSlots {
                    data_boost_time: 0,
                    data_variant_id: SlotVariantId(0),
                    data_sound_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::POLAR_BEAR => Self::PolarBear(
                default_ageable(),
                PolarBearSlots {
                    data_standing_id: false,
                },
            ),
            entity_types::RABBIT => {
                Self::Rabbit(default_ageable(), RabbitSlots { data_type_id: 0 })
            }
            entity_types::SHEEP => Self::Sheep(default_ageable(), SheepSlots { data_wool_id: 0 }),
            entity_types::SNIFFER => Self::Sniffer(
                default_ageable(),
                SnifferSlots {
                    data_state: SlotSnifferState(0),
                    data_drop_seed_at_tick: 0,
                },
            ),
            entity_types::STRIDER => Self::Strider(
                default_ageable(),
                StriderSlots {
                    data_boost_time: 0,
                    data_suffocating: false,
                },
            ),
            entity_types::TURTLE => Self::Turtle(
                default_ageable(),
                TurtleSlots {
                    has_egg: false,
                    laying_egg: false,
                },
            ),
            entity_types::NAUTILUS => Self::Nautilus(
                default_ageable(),
                default_tamable(),
                default_abstract_nautilus(),
            ),
            entity_types::ZOMBIE_NAUTILUS => Self::ZombieNautilus(
                default_ageable(),
                default_tamable(),
                default_abstract_nautilus(),
                ZombieNautilusSlots {
                    data_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::CAT => Self::Cat(
                default_ageable(),
                default_tamable(),
                CatSlots {
                    data_variant_id: SlotVariantId(0),
                    is_lying: false,
                    relax_state_one: false,
                    data_collar_color: 14,
                    data_sound_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::PARROT => Self::Parrot(
                default_ageable(),
                default_tamable(),
                ParrotSlots { data_variant_id: 0 },
            ),
            entity_types::WOLF => Self::Wolf(
                default_ageable(),
                default_tamable(),
                WolfSlots {
                    data_interested_id: false,
                    data_collar_color: 14,
                    data_anger_end_time: -1,
                    data_variant_id: SlotVariantId(0),
                    data_sound_variant_id: SlotVariantId(0),
                },
            ),
            entity_types::RAVAGER | entity_types::VINDICATOR => Self::Raider(default_raider()),
            entity_types::PILLAGER => Self::Pillager(
                default_raider(),
                PillagerSlots {
                    is_charging_crossbow: false,
                },
            ),
            entity_types::EVOKER | entity_types::ILLUSIONER => Self::SpellcasterIllager(
                default_raider(),
                SpellcasterIllagerSlots {
                    data_spell_casting_id: 0,
                },
            ),
            entity_types::WITCH => Self::Witch(
                default_raider(),
                WitchSlots {
                    data_using_item: false,
                },
            ),
            entity_types::ZOMBIE
            | entity_types::DROWNED
            | entity_types::HUSK
            | entity_types::ZOMBIFIED_PIGLIN => Self::Zombie(default_zombie()),
            entity_types::ZOMBIE_VILLAGER => Self::ZombieVillager(
                default_zombie(),
                ZombieVillagerSlots {
                    data_converting_id: false,
                    data_villager_data: DEFAULT_VILLAGER_DATA,
                    data_villager_data_finalized: false,
                },
            ),
            entity_types::ALLAY => Self::Allay(AllaySlots {
                data_dancing: false,
                data_can_duplicate: true,
            }),
            entity_types::BAT => Self::Bat(BatSlots { data_id_flags: 0 }),
            entity_types::BLAZE => Self::Blaze(BlazeSlots { data_flags_id: 0 }),
            entity_types::BOGGED => Self::Bogged(BoggedSlots {
                data_sheared: false,
            }),
            entity_types::COPPER_GOLEM => Self::CopperGolem(CopperGolemSlots {
                data_weather_state: SlotWeatherState(0),
                copper_golem_state: SlotCopperGolemState(0),
            }),
            entity_types::CREAKING => Self::Creaking(CreakingSlots {
                can_move: true,
                is_active: false,
                is_tearing_down: false,
                home_pos: None,
            }),
            entity_types::CREEPER => Self::Creeper(CreeperSlots {
                data_swell_dir: -1,
                data_is_powered: false,
                data_is_ignited: false,
            }),
            entity_types::ENDERMAN => Self::Enderman(EndermanSlots {
                data_carry_state: None,
                data_creepy: false,
                data_stared_at: false,
            }),
            entity_types::GHAST => Self::Ghast(GhastSlots {
                data_is_charging: false,
            }),
            entity_types::GUARDIAN | entity_types::ELDER_GUARDIAN => {
                Self::Guardian(GuardianSlots {
                    data_id_moving: false,
                    data_id_attack_target: 0,
                })
            }
            entity_types::IRON_GOLEM => Self::IronGolem(IronGolemSlots { data_flags_id: 0 }),
            entity_types::PHANTOM => Self::Phantom(PhantomSlots { id_size: 0 }),
            entity_types::SHULKER => Self::Shulker(ShulkerSlots {
                data_attach_face_id: SlotDirection(0),
                data_peek_id: 0,
                data_color_id: 16,
            }),
            entity_types::SKELETON => Self::Skeleton(SkeletonSlots {
                data_stray_conversion_id: false,
            }),
            entity_types::SNOW_GOLEM => Self::SnowGolem(SnowGolemSlots {
                data_pumpkin_id: 16,
            }),
            entity_types::SPIDER | entity_types::CAVE_SPIDER => {
                Self::Spider(SpiderSlots { data_flags_id: 0 })
            }
            entity_types::VEX => Self::Vex(VexSlots { data_flags_id: 0 }),
            entity_types::WARDEN => Self::Warden(WardenSlots {
                client_anger_level: 0,
            }),
            entity_types::WITHER => Self::WitherBoss(WitherBossSlots {
                data_target_a: 0,
                data_target_b: 0,
                data_target_c: 0,
                data_id_inv: 0,
            }),
            entity_types::ZOGLIN => Self::Zoglin(ZoglinSlots {
                data_baby_id: false,
            }),
            _ => return None,
        })
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match self {
            Self::Cod(f) => read_fish_plain(f, index),
            Self::Pufferfish(f, s) => match index {
                16 => read_fish_plain(f, index),
                17 => read_pufferfish_plain(s, index),
                _ => None,
            },
            Self::Salmon(f, s) => match index {
                16 => read_fish_plain(f, index),
                17 => read_salmon_plain(s, index),
                _ => None,
            },
            Self::Tadpole(f, s) => match index {
                16 => read_fish_plain(f, index),
                17 => read_tadpole_plain(s, index),
                _ => None,
            },
            Self::TropicalFish(f, s) => match index {
                16 => read_fish_plain(f, index),
                17 => read_tropical_fish_plain(s, index),
                _ => None,
            },
            Self::PiglinBrute(p) => read_abstract_piglin_plain(p, index),
            Self::Piglin(p, s) => match index {
                16 => read_abstract_piglin_plain(p, index),
                17..=19 => read_piglin_plain(s, index),
                _ => None,
            },
            Self::Squid(a) => read_ageable_plain(a, index),
            Self::CubeMob(a, c) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_cube_mob_plain(c, index),
                _ => None,
            },
            Self::SulfurCube(a, c, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_cube_mob_plain(c, index),
                19..=20 => read_sulfur_cube_plain(s, index),
                _ => None,
            },
            Self::AbstractHorse(a, h) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_horse_plain(h, index),
                _ => None,
            },
            Self::ChestedHorse(a, h, c) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_horse_plain(h, index),
                19 => read_chested_horse_plain(c, index),
                _ => None,
            },
            Self::Llama(a, h, c, l) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_horse_plain(h, index),
                19 => read_chested_horse_plain(c, index),
                20..=21 => read_llama_plain(l, index),
                _ => None,
            },
            Self::Camel(a, h, c) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_horse_plain(h, index),
                19..=20 => read_camel_plain(c, index),
                _ => None,
            },
            Self::Horse(a, h, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_horse_plain(h, index),
                19 => read_horse_plain(s, index),
                _ => None,
            },
            Self::AbstractVillager(a, v) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_villager_plain(v, index),
                _ => None,
            },
            Self::Villager(a, v, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_abstract_villager_plain(v, index),
                19..=20 => read_villager_plain(s, index),
                _ => None,
            },
            Self::Armadillo(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_armadillo_plain(s, index),
                _ => None,
            },
            Self::Axolotl(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=20 => read_axolotl_plain(s, index),
                _ => None,
            },
            Self::Bee(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_bee_plain(s, index),
                _ => None,
            },
            Self::Chicken(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_chicken_plain(s, index),
                _ => None,
            },
            Self::Cow(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_cow_plain(s, index),
                _ => None,
            },
            Self::Dolphin(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_dolphin_plain(s, index),
                _ => None,
            },
            Self::Fox(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=21 => read_fox_plain(s, index),
                _ => None,
            },
            Self::Frog(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_frog_plain(s, index),
                _ => None,
            },
            Self::GlowSquid(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_glow_squid_plain(s, index),
                _ => None,
            },
            Self::Goat(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=20 => read_goat_plain(s, index),
                _ => None,
            },
            Self::HappyGhast(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_happy_ghast_plain(s, index),
                _ => None,
            },
            Self::Hoglin(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_hoglin_plain(s, index),
                _ => None,
            },
            Self::MushroomCow(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_mushroom_cow_plain(s, index),
                _ => None,
            },
            Self::Ocelot(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_ocelot_plain(s, index),
                _ => None,
            },
            Self::Panda(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=23 => read_panda_plain(s, index),
                _ => None,
            },
            Self::Pig(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=20 => read_pig_plain(s, index),
                _ => None,
            },
            Self::PolarBear(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_polar_bear_plain(s, index),
                _ => None,
            },
            Self::Rabbit(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_rabbit_plain(s, index),
                _ => None,
            },
            Self::Sheep(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18 => read_sheep_plain(s, index),
                _ => None,
            },
            Self::Sniffer(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_sniffer_plain(s, index),
                _ => None,
            },
            Self::Strider(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_strider_plain(s, index),
                _ => None,
            },
            Self::Turtle(a, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_turtle_plain(s, index),
                _ => None,
            },
            Self::Nautilus(a, t, n) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_tamable_plain(t, index),
                20 => read_abstract_nautilus_plain(n, index),
                _ => None,
            },
            Self::ZombieNautilus(a, t, n, z) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_tamable_plain(t, index),
                20 => read_abstract_nautilus_plain(n, index),
                21 => read_zombie_nautilus_plain(z, index),
                _ => None,
            },
            Self::Cat(a, t, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_tamable_plain(t, index),
                20..=24 => read_cat_plain(s, index),
                _ => None,
            },
            Self::Parrot(a, t, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_tamable_plain(t, index),
                20 => read_parrot_plain(s, index),
                _ => None,
            },
            Self::Wolf(a, t, s) => match index {
                16..=17 => read_ageable_plain(a, index),
                18..=19 => read_tamable_plain(t, index),
                20..=24 => read_wolf_plain(s, index),
                _ => None,
            },
            Self::Raider(r) => read_raider_plain(r, index),
            Self::Pillager(r, s) => match index {
                16 => read_raider_plain(r, index),
                17 => read_pillager_plain(s, index),
                _ => None,
            },
            Self::SpellcasterIllager(r, s) => match index {
                16 => read_raider_plain(r, index),
                17 => read_spellcaster_plain(s, index),
                _ => None,
            },
            Self::Witch(r, s) => match index {
                16 => read_raider_plain(r, index),
                17 => read_witch_plain(s, index),
                _ => None,
            },
            Self::Zombie(z) => read_zombie_plain(z, index),
            Self::ZombieVillager(z, s) => match index {
                16..=18 => read_zombie_plain(z, index),
                19..=21 => read_zombie_villager_plain(s, index),
                _ => None,
            },
            Self::Allay(s) => read_allay_plain(s, index),
            Self::Bat(s) => read_bat_plain(s, index),
            Self::Blaze(s) => read_blaze_plain(s, index),
            Self::Bogged(s) => read_bogged_plain(s, index),
            Self::CopperGolem(s) => read_copper_golem_plain(s, index),
            Self::Creaking(s) => read_creaking_plain(s, index),
            Self::Creeper(s) => read_creeper_plain(s, index),
            Self::Enderman(s) => read_enderman_plain(s, index),
            Self::Ghast(s) => read_ghast_plain(s, index),
            Self::Guardian(s) => read_guardian_plain(s, index),
            Self::IronGolem(s) => read_iron_golem_plain(s, index),
            Self::Phantom(s) => read_phantom_plain(s, index),
            Self::Shulker(s) => read_shulker_plain(s, index),
            Self::Skeleton(s) => read_skeleton_plain(s, index),
            Self::SnowGolem(s) => read_snow_golem_plain(s, index),
            Self::Spider(s) => read_spider_plain(s, index),
            Self::Vex(s) => read_vex_plain(s, index),
            Self::Warden(s) => read_warden_plain(s, index),
            Self::WitherBoss(s) => read_wither_boss_plain(s, index),
            Self::Zoglin(s) => read_zoglin_plain(s, index),
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match self {
            Self::Cod(f) => write_fish_plain(f, index, value),
            Self::Pufferfish(f, s) => match index {
                16 => write_fish_plain(f, index, value),
                17 => write_pufferfish_plain(s, index, value),
                _ => None,
            },
            Self::Salmon(f, s) => match index {
                16 => write_fish_plain(f, index, value),
                17 => write_salmon_plain(s, index, value),
                _ => None,
            },
            Self::Tadpole(f, s) => match index {
                16 => write_fish_plain(f, index, value),
                17 => write_tadpole_plain(s, index, value),
                _ => None,
            },
            Self::TropicalFish(f, s) => match index {
                16 => write_fish_plain(f, index, value),
                17 => write_tropical_fish_plain(s, index, value),
                _ => None,
            },
            Self::PiglinBrute(p) => write_abstract_piglin_plain(p, index, value),
            Self::Piglin(p, s) => match index {
                16 => write_abstract_piglin_plain(p, index, value),
                17..=19 => write_piglin_plain(s, index, value),
                _ => None,
            },
            Self::Squid(a) => write_ageable_plain(a, index, value),
            Self::CubeMob(a, c) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_cube_mob_plain(c, index, value),
                _ => None,
            },
            Self::SulfurCube(a, c, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_cube_mob_plain(c, index, value),
                19..=20 => write_sulfur_cube_plain(s, index, value),
                _ => None,
            },
            Self::AbstractHorse(a, h) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_horse_plain(h, index, value),
                _ => None,
            },
            Self::ChestedHorse(a, h, c) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_horse_plain(h, index, value),
                19 => write_chested_horse_plain(c, index, value),
                _ => None,
            },
            Self::Llama(a, h, c, l) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_horse_plain(h, index, value),
                19 => write_chested_horse_plain(c, index, value),
                20..=21 => write_llama_plain(l, index, value),
                _ => None,
            },
            Self::Camel(a, h, c) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_horse_plain(h, index, value),
                19..=20 => write_camel_plain(c, index, value),
                _ => None,
            },
            Self::Horse(a, h, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_horse_plain(h, index, value),
                19 => write_horse_plain(s, index, value),
                _ => None,
            },
            Self::AbstractVillager(a, v) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_villager_plain(v, index, value),
                _ => None,
            },
            Self::Villager(a, v, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_abstract_villager_plain(v, index, value),
                19..=20 => write_villager_plain(s, index, value),
                _ => None,
            },
            Self::Armadillo(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_armadillo_plain(s, index, value),
                _ => None,
            },
            Self::Axolotl(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=20 => write_axolotl_plain(s, index, value),
                _ => None,
            },
            Self::Bee(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_bee_plain(s, index, value),
                _ => None,
            },
            Self::Chicken(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_chicken_plain(s, index, value),
                _ => None,
            },
            Self::Cow(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_cow_plain(s, index, value),
                _ => None,
            },
            Self::Dolphin(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_dolphin_plain(s, index, value),
                _ => None,
            },
            Self::Fox(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=21 => write_fox_plain(s, index, value),
                _ => None,
            },
            Self::Frog(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_frog_plain(s, index, value),
                _ => None,
            },
            Self::GlowSquid(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_glow_squid_plain(s, index, value),
                _ => None,
            },
            Self::Goat(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=20 => write_goat_plain(s, index, value),
                _ => None,
            },
            Self::HappyGhast(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_happy_ghast_plain(s, index, value),
                _ => None,
            },
            Self::Hoglin(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_hoglin_plain(s, index, value),
                _ => None,
            },
            Self::MushroomCow(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_mushroom_cow_plain(s, index, value),
                _ => None,
            },
            Self::Ocelot(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_ocelot_plain(s, index, value),
                _ => None,
            },
            Self::Panda(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=23 => write_panda_plain(s, index, value),
                _ => None,
            },
            Self::Pig(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=20 => write_pig_plain(s, index, value),
                _ => None,
            },
            Self::PolarBear(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_polar_bear_plain(s, index, value),
                _ => None,
            },
            Self::Rabbit(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_rabbit_plain(s, index, value),
                _ => None,
            },
            Self::Sheep(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18 => write_sheep_plain(s, index, value),
                _ => None,
            },
            Self::Sniffer(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_sniffer_plain(s, index, value),
                _ => None,
            },
            Self::Strider(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_strider_plain(s, index, value),
                _ => None,
            },
            Self::Turtle(a, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_turtle_plain(s, index, value),
                _ => None,
            },
            Self::Nautilus(a, t, n) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_tamable_plain(t, index, value),
                20 => write_abstract_nautilus_plain(n, index, value),
                _ => None,
            },
            Self::ZombieNautilus(a, t, n, z) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_tamable_plain(t, index, value),
                20 => write_abstract_nautilus_plain(n, index, value),
                21 => write_zombie_nautilus_plain(z, index, value),
                _ => None,
            },
            Self::Cat(a, t, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_tamable_plain(t, index, value),
                20..=24 => write_cat_plain(s, index, value),
                _ => None,
            },
            Self::Parrot(a, t, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_tamable_plain(t, index, value),
                20 => write_parrot_plain(s, index, value),
                _ => None,
            },
            Self::Wolf(a, t, s) => match index {
                16..=17 => write_ageable_plain(a, index, value),
                18..=19 => write_tamable_plain(t, index, value),
                20..=24 => write_wolf_plain(s, index, value),
                _ => None,
            },
            Self::Raider(r) => write_raider_plain(r, index, value),
            Self::Pillager(r, s) => match index {
                16 => write_raider_plain(r, index, value),
                17 => write_pillager_plain(s, index, value),
                _ => None,
            },
            Self::SpellcasterIllager(r, s) => match index {
                16 => write_raider_plain(r, index, value),
                17 => write_spellcaster_plain(s, index, value),
                _ => None,
            },
            Self::Witch(r, s) => match index {
                16 => write_raider_plain(r, index, value),
                17 => write_witch_plain(s, index, value),
                _ => None,
            },
            Self::Zombie(z) => write_zombie_plain(z, index, value),
            Self::ZombieVillager(z, s) => match index {
                16..=18 => write_zombie_plain(z, index, value),
                19..=21 => write_zombie_villager_plain(s, index, value),
                _ => None,
            },
            Self::Allay(s) => write_allay_plain(s, index, value),
            Self::Bat(s) => write_bat_plain(s, index, value),
            Self::Blaze(s) => write_blaze_plain(s, index, value),
            Self::Bogged(s) => write_bogged_plain(s, index, value),
            Self::CopperGolem(s) => write_copper_golem_plain(s, index, value),
            Self::Creaking(s) => write_creaking_plain(s, index, value),
            Self::Creeper(s) => write_creeper_plain(s, index, value),
            Self::Enderman(s) => write_enderman_plain(s, index, value),
            Self::Ghast(s) => write_ghast_plain(s, index, value),
            Self::Guardian(s) => write_guardian_plain(s, index, value),
            Self::IronGolem(s) => write_iron_golem_plain(s, index, value),
            Self::Phantom(s) => write_phantom_plain(s, index, value),
            Self::Shulker(s) => write_shulker_plain(s, index, value),
            Self::Skeleton(s) => write_skeleton_plain(s, index, value),
            Self::SnowGolem(s) => write_snow_golem_plain(s, index, value),
            Self::Spider(s) => write_spider_plain(s, index, value),
            Self::Vex(s) => write_vex_plain(s, index, value),
            Self::Warden(s) => write_warden_plain(s, index, value),
            Self::WitherBoss(s) => write_wither_boss_plain(s, index, value),
            Self::Zoglin(s) => write_zoglin_plain(s, index, value),
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn ageable(&self) -> Option<&AgeableMobSlots> {
        match self {
            Self::Squid(a)
            | Self::CubeMob(a, _)
            | Self::SulfurCube(a, _, _)
            | Self::AbstractHorse(a, _)
            | Self::ChestedHorse(a, _, _)
            | Self::Llama(a, _, _, _)
            | Self::Camel(a, _, _)
            | Self::Horse(a, _, _)
            | Self::AbstractVillager(a, _)
            | Self::Villager(a, _, _)
            | Self::Armadillo(a, _)
            | Self::Axolotl(a, _)
            | Self::Bee(a, _)
            | Self::Chicken(a, _)
            | Self::Cow(a, _)
            | Self::Dolphin(a, _)
            | Self::Fox(a, _)
            | Self::Frog(a, _)
            | Self::GlowSquid(a, _)
            | Self::Goat(a, _)
            | Self::HappyGhast(a, _)
            | Self::Hoglin(a, _)
            | Self::MushroomCow(a, _)
            | Self::Ocelot(a, _)
            | Self::Panda(a, _)
            | Self::Pig(a, _)
            | Self::PolarBear(a, _)
            | Self::Rabbit(a, _)
            | Self::Sheep(a, _)
            | Self::Sniffer(a, _)
            | Self::Strider(a, _)
            | Self::Turtle(a, _)
            | Self::Nautilus(a, _, _)
            | Self::ZombieNautilus(a, _, _, _)
            | Self::Cat(a, _, _)
            | Self::Parrot(a, _, _)
            | Self::Wolf(a, _, _) => Some(a),
            _ => None,
        }
    }

    pub fn ageable_mut(&mut self) -> Option<&mut AgeableMobSlots> {
        match self {
            Self::Squid(a)
            | Self::CubeMob(a, _)
            | Self::SulfurCube(a, _, _)
            | Self::AbstractHorse(a, _)
            | Self::ChestedHorse(a, _, _)
            | Self::Llama(a, _, _, _)
            | Self::Camel(a, _, _)
            | Self::Horse(a, _, _)
            | Self::AbstractVillager(a, _)
            | Self::Villager(a, _, _)
            | Self::Armadillo(a, _)
            | Self::Axolotl(a, _)
            | Self::Bee(a, _)
            | Self::Chicken(a, _)
            | Self::Cow(a, _)
            | Self::Dolphin(a, _)
            | Self::Fox(a, _)
            | Self::Frog(a, _)
            | Self::GlowSquid(a, _)
            | Self::Goat(a, _)
            | Self::HappyGhast(a, _)
            | Self::Hoglin(a, _)
            | Self::MushroomCow(a, _)
            | Self::Ocelot(a, _)
            | Self::Panda(a, _)
            | Self::Pig(a, _)
            | Self::PolarBear(a, _)
            | Self::Rabbit(a, _)
            | Self::Sheep(a, _)
            | Self::Sniffer(a, _)
            | Self::Strider(a, _)
            | Self::Turtle(a, _)
            | Self::Nautilus(a, _, _)
            | Self::ZombieNautilus(a, _, _, _)
            | Self::Cat(a, _, _)
            | Self::Parrot(a, _, _)
            | Self::Wolf(a, _, _) => Some(a),
            _ => None,
        }
    }

    pub fn is_baby(&self) -> Option<bool> {
        if let Some(a) = self.ageable() {
            return Some(a.data_baby_id);
        }
        match self {
            Self::Zombie(z) | Self::ZombieVillager(z, _) => Some(z.data_baby_id),
            Self::Piglin(_, p) => Some(p.data_baby_id),
            Self::Zoglin(z) => Some(z.data_baby_id),
            _ => None,
        }
    }

    pub fn set_baby(&mut self, baby: bool) -> bool {
        if let Some(a) = self.ageable_mut() {
            a.data_baby_id = baby;
            return true;
        }
        match self {
            Self::Zombie(z) | Self::ZombieVillager(z, _) => {
                z.data_baby_id = baby;
                true
            }
            Self::Piglin(_, p) => {
                p.data_baby_id = baby;
                true
            }
            Self::Zoglin(z) => {
                z.data_baby_id = baby;
                true
            }
            _ => false,
        }
    }

    pub fn age_locked(&self) -> Option<bool> {
        if let Some(a) = self.ageable() {
            return Some(a.age_locked);
        }
        match self {
            Self::Tadpole(_, t) => Some(t.age_locked),
            _ => None,
        }
    }

    pub fn set_age_locked(&mut self, locked: bool) -> bool {
        if let Some(a) = self.ageable_mut() {
            a.age_locked = locked;
            return true;
        }
        match self {
            Self::Tadpole(_, t) => {
                t.age_locked = locked;
                true
            }
            _ => false,
        }
    }

    pub fn from_bucket(&self) -> Option<bool> {
        match self {
            Self::Cod(f)
            | Self::Pufferfish(f, _)
            | Self::Salmon(f, _)
            | Self::Tadpole(f, _)
            | Self::TropicalFish(f, _) => Some(f.from_bucket),
            Self::Axolotl(_, a) => Some(a.from_bucket),
            Self::SulfurCube(_, _, s) => Some(s.from_bucket),
            _ => None,
        }
    }

    pub fn set_from_bucket(&mut self, from_bucket: bool) -> bool {
        match self {
            Self::Cod(f)
            | Self::Pufferfish(f, _)
            | Self::Salmon(f, _)
            | Self::Tadpole(f, _)
            | Self::TropicalFish(f, _) => {
                f.from_bucket = from_bucket;
                true
            }
            Self::Axolotl(_, a) => {
                a.from_bucket = from_bucket;
                true
            }
            Self::SulfurCube(_, _, s) => {
                s.from_bucket = from_bucket;
                true
            }
            _ => false,
        }
    }

    pub fn tamable(&self) -> Option<&TamableAnimalSlots> {
        match self {
            Self::Nautilus(_, t, _)
            | Self::ZombieNautilus(_, t, _, _)
            | Self::Cat(_, t, _)
            | Self::Parrot(_, t, _)
            | Self::Wolf(_, t, _) => Some(t),
            _ => None,
        }
    }

    pub fn horse(&self) -> Option<&AbstractHorseSlots> {
        match self {
            Self::AbstractHorse(_, h)
            | Self::ChestedHorse(_, h, _)
            | Self::Llama(_, h, _, _)
            | Self::Camel(_, h, _)
            | Self::Horse(_, h, _) => Some(h),
            _ => None,
        }
    }

    pub fn chested_horse(&self) -> Option<&AbstractChestedHorseSlots> {
        match self {
            Self::ChestedHorse(_, _, c) | Self::Llama(_, _, c, _) => Some(c),
            _ => None,
        }
    }

    pub fn raider(&self) -> Option<&RaiderSlots> {
        match self {
            Self::Raider(r)
            | Self::Pillager(r, _)
            | Self::SpellcasterIllager(r, _)
            | Self::Witch(r, _) => Some(r),
            _ => None,
        }
    }

    pub fn zombie(&self) -> Option<&ZombieSlots> {
        match self {
            Self::Zombie(z) | Self::ZombieVillager(z, _) => Some(z),
            _ => None,
        }
    }

    pub fn abstract_villager(&self) -> Option<&AbstractVillagerSlots> {
        match self {
            Self::AbstractVillager(_, v) | Self::Villager(_, v, _) => Some(v),
            _ => None,
        }
    }

    pub fn villager_data(&self) -> Option<SlotVillagerData> {
        match self {
            Self::Villager(_, _, v) => Some(v.data_villager_data),
            Self::ZombieVillager(_, v) => Some(v.data_villager_data),
            _ => None,
        }
    }

    pub fn abstract_piglin(&self) -> Option<&AbstractPiglinSlots> {
        match self {
            Self::PiglinBrute(p) | Self::Piglin(p, _) => Some(p),
            _ => None,
        }
    }

    pub fn abstract_nautilus(&self) -> Option<&AbstractNautilusSlots> {
        match self {
            Self::Nautilus(_, _, n) | Self::ZombieNautilus(_, _, n, _) => Some(n),
            _ => None,
        }
    }

    pub fn cube_size(&self) -> Option<i32> {
        match self {
            Self::CubeMob(_, c) | Self::SulfurCube(_, c, _) => Some(c.id_size),
            _ => None,
        }
    }

    pub fn phantom_size(&self) -> Option<i32> {
        match self {
            Self::Phantom(p) => Some(p.id_size),
            _ => None,
        }
    }

    pub fn pufferfish_puff_state(&self) -> Option<i32> {
        match self {
            Self::Pufferfish(_, p) => Some(p.puff_state),
            _ => None,
        }
    }

    pub fn salmon_variant(&self) -> Option<i32> {
        match self {
            Self::Salmon(_, s) => Some(s.data_type),
            _ => None,
        }
    }

    pub fn shulker_attach_and_peek(&self) -> Option<(i32, i8)> {
        match self {
            Self::Shulker(s) => Some((s.data_attach_face_id.0, s.data_peek_id)),
            _ => None,
        }
    }

    pub fn sniffer_state(&self) -> Option<i32> {
        match self {
            Self::Sniffer(_, s) => Some(s.data_state.0),
            _ => None,
        }
    }
}

plain_slots_rw!(
    read_armor_stand_plain,
    write_armor_stand_plain,
    ArmorStandSlots,
    15 => data_client_flags,
    16 => data_head_pose,
    17 => data_body_pose,
    18 => data_left_arm_pose,
    19 => data_right_arm_pose,
    20 => data_left_leg_pose,
    21 => data_right_leg_pose,
);
plain_slots_rw!(
    read_vehicle_plain,
    write_vehicle_plain,
    VehicleEntitySlots,
    8 => data_id_hurt,
    9 => data_id_hurtdir,
    10 => data_id_damage,
);
plain_slots_rw!(
    read_boat_plain,
    write_boat_plain,
    AbstractBoatSlots,
    11 => data_id_paddle_left,
    12 => data_id_paddle_right,
    13 => data_id_bubble_time,
);
plain_slots_rw!(
    read_minecart_plain,
    write_minecart_plain,
    AbstractMinecartSlots,
    11 => data_id_custom_display_block,
    12 => data_id_display_offset,
);
plain_slots_rw!(
    read_command_cart_plain,
    write_command_cart_plain,
    MinecartCommandBlockSlots,
    13 => data_id_command_name,
    14 => data_id_last_output,
);
plain_slots_rw!(
    read_furnace_cart_plain,
    write_furnace_cart_plain,
    MinecartFurnaceSlots,
    13 => data_id_fuel,
);
plain_slots_rw!(
    read_arrow_plain,
    write_arrow_plain,
    AbstractArrowSlots,
    8 => id_flags,
    9 => pierce_level,
    10 => in_ground,
);
plain_slots_rw!(
    read_trident_plain,
    write_trident_plain,
    ThrownTridentSlots,
    11 => id_loyalty,
    12 => id_foil,
);
plain_slots_rw!(
    read_hook_plain,
    write_hook_plain,
    FishingHookSlots,
    8 => data_hooked_entity,
    9 => data_biting,
);
plain_slots_rw!(
    read_end_crystal_plain,
    write_end_crystal_plain,
    EndCrystalSlots,
    8 => data_beam_target,
    9 => data_show_bottom,
);
plain_slots_rw!(
    read_tnt_plain,
    write_tnt_plain,
    PrimedTntSlots,
    8 => data_fuse_id,
    9 => data_block_state_id,
);
plain_slots_rw!(
    read_interaction_plain,
    write_interaction_plain,
    InteractionSlots,
    8 => data_width_id,
    9 => data_height_id,
    10 => data_response_id,
);
plain_slots_rw!(
    read_mannequin_plain,
    write_mannequin_plain,
    MannequinSlots,
    17 => data_profile,
    18 => data_immovable,
    19 => data_description,
);

/// Typed synced writes for one family class `C` at the mutation site; journals and runs on-set effects per write.
pub struct FamilySynced<'a, O: Occupant, C: Class> {
    view: ViewMut<'a, O, C>,
}

impl<'a, O: Occupant, C: Class> FamilySynced<'a, O, C> {
    /// `None` when the occupant is gone or its kind lineage lacks `C`.
    pub fn of(synced: &'a mut SyncedMut<'_, O>) -> Option<Self> {
        synced.view::<C>().map(|view| Self { view })
    }

    pub fn get<T: SlotValue, D: Ancestor<C>>(&self, a: Accessor<T, D>) -> T {
        self.view.get(a)
    }

    /// Vanilla `set(a, v)`: `Unchanged` when `v` equals the current value by Java `equals`.
    pub fn set<T: SlotValue, D: Ancestor<C>>(&mut self, a: Accessor<T, D>, v: T) -> Changed {
        self.view.set(a, v)
    }

    pub fn get_identified<T: IdentitySlotValue, D: Ancestor<C>>(
        &self,
        a: IdentityAccessor<T, D>,
    ) -> &Identified<T> {
        self.view.get_identified(a)
    }

    /// Vanilla `set` on an identity slot; the replaced value moves into the undo record uncloned.
    pub fn assign<T: IdentitySlotValue, D: Ancestor<C>>(
        &mut self,
        a: IdentityAccessor<T, D>,
        m: IdentityAssign<T>,
    ) -> Changed {
        self.view.assign(a, m)
    }

    /// Vanilla in-place change of the held object: no comparison, no effect, no dirt, identity untouched.
    pub fn mutate_held<T: IdentitySlotValue, D: Ancestor<C>, R>(
        &mut self,
        a: IdentityAccessor<T, D>,
        f: impl FnOnce(&mut T) -> R,
    ) -> R {
        self.view.mutate_held(a, f)
    }
}

fn default_vehicle_slots() -> VehicleEntitySlots {
    VehicleEntitySlots {
        data_id_hurt: 0,
        data_id_hurtdir: 1,
        data_id_damage: 0.0,
    }
}

fn default_hanging_slots() -> HangingEntitySlots {
    HangingEntitySlots {
        data_direction: SlotDirection(3),
    }
}

fn default_abstract_arrow_slots() -> AbstractArrowSlots {
    AbstractArrowSlots {
        id_flags: 0,
        pierce_level: 0,
        in_ground: false,
    }
}

#[derive(Clone, Debug)]
pub struct ArmorStandBody {
    synced: ArmorStandSyncedSlots,
    pub latch_flags: u32,
    bounds_flags: i8,
}

impl Default for ArmorStandBody {
    fn default() -> Self {
        Self::new()
    }
}

impl ArmorStandBody {
    pub fn new() -> Self {
        Self {
            synced: ArmorStandSyncedSlots {
                header: SyncedHeader::default(),
                living: default_living_slots(),
                armor_stand: ArmorStandSlots {
                    data_client_flags: 0,
                    data_head_pose: [0.0, 0.0, 0.0],
                    data_body_pose: [0.0, 0.0, 0.0],
                    data_left_arm_pose: [-10.0, 0.0, -10.0],
                    data_right_arm_pose: [-15.0, 0.0, 10.0],
                    data_left_leg_pose: [-1.0, 0.0, -1.0],
                    data_right_leg_pose: [1.0, 0.0, 1.0],
                },
            },
            latch_flags: 0,
            bounds_flags: 0,
        }
    }

    pub fn synced(&self) -> &ArmorStandSyncedSlots {
        &self.synced
    }

    pub fn living(&self) -> &LivingSlots {
        &self.synced.living
    }

    pub fn armor_stand(&self) -> &ArmorStandSlots {
        &self.synced.armor_stand
    }

    pub fn health(&self) -> f32 {
        self.synced.living.data_health_id
    }

    pub fn client_flags(&self) -> i8 {
        self.synced.armor_stand.data_client_flags
    }

    pub fn is_small(&self) -> bool {
        (self.synced.armor_stand.data_client_flags & 1) != 0
    }

    /// The flags the stand's dimensions follow: marker alone when set (it zeroes the box whatever `small` says), else `small`.
    pub fn size_flags(&self) -> i8 {
        let flags = self.synced.armor_stand.data_client_flags;
        if (flags & 16) != 0 { 16 } else { flags & 1 }
    }

    /// The size flags the store last derived this stand's bounds from.
    pub fn bounds_flags(&self) -> i8 {
        self.bounds_flags
    }

    pub(crate) fn set_bounds_flags(&mut self, flags: i8) {
        self.bounds_flags = flags;
    }

    pub fn show_arms(&self) -> bool {
        (self.synced.armor_stand.data_client_flags & 4) != 0
    }

    pub fn no_base_plate(&self) -> bool {
        (self.synced.armor_stand.data_client_flags & 8) != 0
    }

    pub fn is_marker(&self) -> bool {
        (self.synced.armor_stand.data_client_flags & 16) != 0
    }

    pub fn head_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_head_pose
    }

    pub fn body_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_body_pose
    }

    pub fn left_arm_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_left_arm_pose
    }

    pub fn right_arm_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_right_arm_pose
    }

    pub fn left_leg_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_left_leg_pose
    }

    pub fn right_leg_pose(&self) -> [f32; 3] {
        self.synced.armor_stand.data_right_leg_pose
    }

    pub fn poses(&self) -> [[f32; 3]; 6] {
        let a = &self.synced.armor_stand;
        [
            a.data_head_pose,
            a.data_body_pose,
            a.data_left_arm_pose,
            a.data_right_arm_pose,
            a.data_left_leg_pose,
            a.data_right_leg_pose,
        ]
    }

    pub fn with_health(mut self, health: f32) -> Self {
        self.synced.living.data_health_id = health;
        self
    }

    pub fn with_client_flags(mut self, flags: i8) -> Self {
        self.synced.armor_stand.data_client_flags = flags;
        self.bounds_flags = self.size_flags();
        self
    }

    pub fn with_poses(mut self, poses: [[f32; 3]; 6]) -> Self {
        let a = &mut self.synced.armor_stand;
        a.data_head_pose = poses[0];
        a.data_body_pose = poses[1];
        a.data_left_arm_pose = poses[2];
        a.data_right_arm_pose = poses[3];
        a.data_left_leg_pose = poses[4];
        a.data_right_leg_pose = poses[5];
        self
    }

    pub fn with_head_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_head_pose = pose;
        self
    }

    pub fn with_body_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_body_pose = pose;
        self
    }

    pub fn with_left_arm_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_left_arm_pose = pose;
        self
    }

    pub fn with_right_arm_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_right_arm_pose = pose;
        self
    }

    pub fn with_left_leg_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_left_leg_pose = pose;
        self
    }

    pub fn with_right_leg_pose(mut self, pose: [f32; 3]) -> Self {
        self.synced.armor_stand.data_right_leg_pose = pose;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=14 => read_living_plain(&self.synced.living, index),
            15..=21 => read_armor_stand_plain(&self.synced.armor_stand, index),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=14 => write_living_plain(&mut self.synced.living, index, value),
            15..=21 => write_armor_stand_plain(&mut self.synced.armor_stand, index, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            10 => Some(IdentifiedSlotRef::Particles(
                &self.synced.living.data_effect_particles,
            )),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            10 => Some(IdentifiedSlotMut::Particles(
                &mut self.synced.living.data_effect_particles,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8..=14 => read_living_for_pack(&self.synced.living, index),
            15..=21 => read_armor_stand_plain(&self.synced.armor_stand, index),
            _ => None,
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

#[derive(Clone, Debug)]
pub struct ItemFrameBody {
    synced: ItemFrameSyncedSlots,
    pub latch_flags: u32,
}

impl Default for ItemFrameBody {
    fn default() -> Self {
        Self::new()
    }
}

impl ItemFrameBody {
    pub fn new() -> Self {
        Self {
            synced: ItemFrameSyncedSlots {
                header: SyncedHeader::default(),
                hanging: default_hanging_slots(),
                item_frame: ItemFrameSlots {
                    data_item: Identified::canonical(),
                    data_rotation: 0,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &ItemFrameSyncedSlots {
        &self.synced
    }

    pub fn hanging(&self) -> &HangingEntitySlots {
        &self.synced.hanging
    }

    pub fn item_frame(&self) -> &ItemFrameSlots {
        &self.synced.item_frame
    }

    pub fn facing(&self) -> SlotDirection {
        self.synced.hanging.data_direction
    }

    pub fn item(&self) -> &SlotItemStack {
        self.synced.item_frame.data_item.value()
    }

    pub fn item_identified(&self) -> &Identified<SlotItemStack> {
        &self.synced.item_frame.data_item
    }

    pub fn rotation(&self) -> i32 {
        self.synced.item_frame.data_rotation
    }

    pub fn with_facing(mut self, facing: SlotDirection) -> Self {
        self.synced.hanging.data_direction = facing;
        self
    }

    pub fn with_item(mut self, item: Identified<SlotItemStack>) -> Self {
        self.synced.item_frame.data_item = item;
        self
    }

    pub fn with_rotation(mut self, rotation: i32) -> Self {
        self.synced.item_frame.data_rotation = rotation;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8 => Some(read_plain_slot(&self.synced.hanging.data_direction)),
            10 => Some(read_plain_slot(&self.synced.item_frame.data_rotation)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8 => write_plain_slot(&mut self.synced.hanging.data_direction, value),
            10 => write_plain_slot(&mut self.synced.item_frame.data_rotation, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            9 => Some(IdentifiedSlotRef::ItemStack(
                &self.synced.item_frame.data_item,
            )),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            9 => Some(IdentifiedSlotMut::ItemStack(
                &mut self.synced.item_frame.data_item,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            9 => Some(self.synced.item_frame.data_item.value().to_wire()),
            _ => self.read_plain(index),
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match index {
            9 => Some(
                self.synced
                    .item_frame
                    .data_item
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaintingBody {
    synced: PaintingSyncedSlots,
    pub latch_flags: u32,
}

impl Default for PaintingBody {
    fn default() -> Self {
        Self::new()
    }
}

impl PaintingBody {
    pub fn new() -> Self {
        Self {
            synced: PaintingSyncedSlots {
                header: SyncedHeader::default(),
                hanging: default_hanging_slots(),
                painting: PaintingSlots {
                    data_painting_variant_id: SlotPaintingVariant::default(),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &PaintingSyncedSlots {
        &self.synced
    }

    pub fn hanging(&self) -> &HangingEntitySlots {
        &self.synced.hanging
    }

    pub fn painting(&self) -> &PaintingSlots {
        &self.synced.painting
    }

    pub fn facing(&self) -> SlotDirection {
        self.synced.hanging.data_direction
    }

    pub fn variant(&self) -> &SlotPaintingVariant {
        &self.synced.painting.data_painting_variant_id
    }

    pub fn with_facing(mut self, facing: SlotDirection) -> Self {
        self.synced.hanging.data_direction = facing;
        self
    }

    pub fn with_variant(mut self, variant: SlotPaintingVariant) -> Self {
        self.synced.painting.data_painting_variant_id = variant;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8 => Some(read_plain_slot(&self.synced.hanging.data_direction)),
            9 => Some(read_plain_slot(
                &self.synced.painting.data_painting_variant_id,
            )),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8 => write_plain_slot(&mut self.synced.hanging.data_direction, value),
            9 => write_plain_slot(&mut self.synced.painting.data_painting_variant_id, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct FallingBlockBody {
    synced: FallingBlockSyncedSlots,
    pub latch_flags: u32,
}

impl Default for FallingBlockBody {
    fn default() -> Self {
        Self::new()
    }
}

impl FallingBlockBody {
    pub fn new() -> Self {
        Self {
            synced: FallingBlockSyncedSlots {
                header: SyncedHeader::default(),
                falling: FallingBlockEntitySlots {
                    data_start_pos: [0, 0, 0],
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &FallingBlockSyncedSlots {
        &self.synced
    }

    pub fn start_pos(&self) -> [i32; 3] {
        self.synced.falling.data_start_pos
    }

    pub fn with_start_pos(mut self, pos: [i32; 3]) -> Self {
        self.synced.falling.data_start_pos = pos;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8 => Some(read_plain_slot(&self.synced.falling.data_start_pos)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8 => write_plain_slot(&mut self.synced.falling.data_start_pos, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct TntBody {
    synced: PrimedTntSyncedSlots,
    pub latch_flags: u32,
}

impl Default for TntBody {
    fn default() -> Self {
        Self::new()
    }
}

impl TntBody {
    pub fn new() -> Self {
        Self {
            synced: PrimedTntSyncedSlots {
                header: SyncedHeader::default(),
                tnt: PrimedTntSlots {
                    data_fuse_id: 80,
                    data_block_state_id: SlotBlockState(0),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &PrimedTntSyncedSlots {
        &self.synced
    }

    pub fn fuse(&self) -> i32 {
        self.synced.tnt.data_fuse_id
    }

    pub fn block_state(&self) -> SlotBlockState {
        self.synced.tnt.data_block_state_id
    }

    pub fn with_fuse(mut self, fuse: i32) -> Self {
        self.synced.tnt.data_fuse_id = fuse;
        self
    }

    pub fn with_block_state(mut self, state: SlotBlockState) -> Self {
        self.synced.tnt.data_block_state_id = state;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_tnt_plain(&self.synced.tnt, index)
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_tnt_plain(&mut self.synced.tnt, index, value)
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct BoatBody {
    synced: BoatSyncedSlots,
    pub latch_flags: u32,
}

impl Default for BoatBody {
    fn default() -> Self {
        Self::new()
    }
}

impl BoatBody {
    pub fn new() -> Self {
        Self {
            synced: BoatSyncedSlots {
                header: SyncedHeader::default(),
                vehicle: default_vehicle_slots(),
                boat: AbstractBoatSlots {
                    data_id_paddle_left: false,
                    data_id_paddle_right: false,
                    data_id_bubble_time: 0,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &BoatSyncedSlots {
        &self.synced
    }

    pub fn vehicle(&self) -> &VehicleEntitySlots {
        &self.synced.vehicle
    }

    pub fn boat(&self) -> &AbstractBoatSlots {
        &self.synced.boat
    }

    pub fn hurt_time(&self) -> i32 {
        self.synced.vehicle.data_id_hurt
    }

    pub fn hurt_dir(&self) -> i32 {
        self.synced.vehicle.data_id_hurtdir
    }

    pub fn damage(&self) -> f32 {
        self.synced.vehicle.data_id_damage
    }

    pub fn paddling(&self) -> [bool; 2] {
        [
            self.synced.boat.data_id_paddle_left,
            self.synced.boat.data_id_paddle_right,
        ]
    }

    pub fn paddle_left(&self) -> bool {
        self.synced.boat.data_id_paddle_left
    }

    pub fn paddle_right(&self) -> bool {
        self.synced.boat.data_id_paddle_right
    }

    pub fn bubble_time(&self) -> i32 {
        self.synced.boat.data_id_bubble_time
    }

    pub fn with_hurt(mut self, hurt_time: i32, hurt_dir: i32) -> Self {
        self.synced.vehicle.data_id_hurt = hurt_time;
        self.synced.vehicle.data_id_hurtdir = hurt_dir;
        self
    }

    pub fn with_damage(mut self, damage: f32) -> Self {
        self.synced.vehicle.data_id_damage = damage;
        self
    }

    pub fn with_paddling(mut self, left: bool, right: bool) -> Self {
        self.synced.boat.data_id_paddle_left = left;
        self.synced.boat.data_id_paddle_right = right;
        self
    }

    pub fn with_bubble_time(mut self, ticks: i32) -> Self {
        self.synced.boat.data_id_bubble_time = ticks;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=10 => read_vehicle_plain(&self.synced.vehicle, index),
            11..=13 => read_boat_plain(&self.synced.boat, index),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=10 => write_vehicle_plain(&mut self.synced.vehicle, index, value),
            11..=13 => write_boat_plain(&mut self.synced.boat, index, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub enum MinecartExtraSlots {
    None,
    CommandBlock(MinecartCommandBlockSlots),
    Furnace(MinecartFurnaceSlots),
}

#[derive(Clone, Debug)]
pub struct MinecartBody {
    synced: CartBaseSyncedSlots,
    extra: MinecartExtraSlots,
    pub latch_flags: u32,
}

impl Default for MinecartBody {
    fn default() -> Self {
        Self::new()
    }
}

impl MinecartBody {
    pub fn new() -> Self {
        Self::for_kind(entity_types::MINECART)
    }

    pub fn for_kind(kind: EntityTypeKey) -> Self {
        let display_offset = match kind {
            entity_types::CHEST_MINECART => 8,
            entity_types::HOPPER_MINECART => 1,
            _ => 6,
        };
        let extra = match kind {
            entity_types::COMMAND_BLOCK_MINECART => {
                MinecartExtraSlots::CommandBlock(MinecartCommandBlockSlots {
                    data_id_command_name: String::new(),
                    data_id_last_output: SlotComponent::default(),
                })
            }
            entity_types::FURNACE_MINECART => MinecartExtraSlots::Furnace(MinecartFurnaceSlots {
                data_id_fuel: false,
            }),
            _ => MinecartExtraSlots::None,
        };
        Self {
            synced: CartBaseSyncedSlots {
                header: SyncedHeader::default(),
                vehicle: default_vehicle_slots(),
                minecart: AbstractMinecartSlots {
                    data_id_custom_display_block: None,
                    data_id_display_offset: display_offset,
                },
            },
            extra,
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &CartBaseSyncedSlots {
        &self.synced
    }

    pub fn extra(&self) -> &MinecartExtraSlots {
        &self.extra
    }

    pub fn vehicle(&self) -> &VehicleEntitySlots {
        &self.synced.vehicle
    }

    pub fn minecart(&self) -> &AbstractMinecartSlots {
        &self.synced.minecart
    }

    pub fn hurt_time(&self) -> i32 {
        self.synced.vehicle.data_id_hurt
    }

    pub fn hurt_dir(&self) -> i32 {
        self.synced.vehicle.data_id_hurtdir
    }

    pub fn damage(&self) -> f32 {
        self.synced.vehicle.data_id_damage
    }

    pub fn custom_display(&self) -> Option<SlotBlockState> {
        self.synced.minecart.data_id_custom_display_block
    }

    pub fn display_offset(&self) -> i32 {
        self.synced.minecart.data_id_display_offset
    }

    pub fn fuel(&self) -> Option<bool> {
        match &self.extra {
            MinecartExtraSlots::Furnace(slots) => Some(slots.data_id_fuel),
            _ => None,
        }
    }

    pub fn command(&self) -> Option<&str> {
        match &self.extra {
            MinecartExtraSlots::CommandBlock(slots) => Some(&slots.data_id_command_name),
            _ => None,
        }
    }

    pub fn last_output(&self) -> Option<&SlotComponent> {
        match &self.extra {
            MinecartExtraSlots::CommandBlock(slots) => Some(&slots.data_id_last_output),
            _ => None,
        }
    }

    pub fn with_hurt(mut self, hurt_time: i32, hurt_dir: i32) -> Self {
        self.synced.vehicle.data_id_hurt = hurt_time;
        self.synced.vehicle.data_id_hurtdir = hurt_dir;
        self
    }

    pub fn with_damage(mut self, damage: f32) -> Self {
        self.synced.vehicle.data_id_damage = damage;
        self
    }

    pub fn with_custom_display(mut self, block: Option<SlotBlockState>, offset: i32) -> Self {
        self.synced.minecart.data_id_custom_display_block = block;
        self.synced.minecart.data_id_display_offset = offset;
        self
    }

    pub fn with_display_offset(mut self, offset: i32) -> Self {
        self.synced.minecart.data_id_display_offset = offset;
        self
    }

    pub fn with_fuel(mut self, fuel: bool) -> Self {
        if let MinecartExtraSlots::Furnace(slots) = &mut self.extra {
            slots.data_id_fuel = fuel;
        }
        self
    }

    pub fn with_command(mut self, command: String) -> Self {
        if let MinecartExtraSlots::CommandBlock(slots) = &mut self.extra {
            slots.data_id_command_name = command;
        }
        self
    }

    pub fn with_last_output(mut self, output: SlotComponent) -> Self {
        if let MinecartExtraSlots::CommandBlock(slots) = &mut self.extra {
            slots.data_id_last_output = output;
        }
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=10 => read_vehicle_plain(&self.synced.vehicle, index),
            11..=12 => read_minecart_plain(&self.synced.minecart, index),
            13..=14 => match &self.extra {
                MinecartExtraSlots::CommandBlock(slots) => read_command_cart_plain(slots, index),
                MinecartExtraSlots::Furnace(slots) => read_furnace_cart_plain(slots, index),
                MinecartExtraSlots::None => None,
            },
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=10 => write_vehicle_plain(&mut self.synced.vehicle, index, value),
            11..=12 => write_minecart_plain(&mut self.synced.minecart, index, value),
            13..=14 => match &mut self.extra {
                MinecartExtraSlots::CommandBlock(slots) => {
                    write_command_cart_plain(slots, index, value)
                }
                MinecartExtraSlots::Furnace(slots) => write_furnace_cart_plain(slots, index, value),
                MinecartExtraSlots::None => None,
            },
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct ArrowBody {
    header: SyncedHeader,
    arrow: AbstractArrowSlots,
    tipped: Option<ArrowSlots>,
    pub latch_flags: u32,
}

impl Default for ArrowBody {
    fn default() -> Self {
        Self::new()
    }
}

impl ArrowBody {
    pub fn new() -> Self {
        Self::for_kind(entity_types::ARROW)
    }

    pub fn for_kind(kind: EntityTypeKey) -> Self {
        let tipped = (kind != entity_types::SPECTRAL_ARROW).then_some(ArrowSlots {
            id_effect_color: -1,
        });
        Self {
            header: SyncedHeader::default(),
            arrow: default_abstract_arrow_slots(),
            tipped,
            latch_flags: 0,
        }
    }

    pub fn arrow(&self) -> &AbstractArrowSlots {
        &self.arrow
    }

    pub fn tipped(&self) -> Option<&ArrowSlots> {
        self.tipped.as_ref()
    }

    pub fn flags(&self) -> i8 {
        self.arrow.id_flags
    }

    pub fn is_critical(&self) -> bool {
        (self.arrow.id_flags & 1) != 0
    }

    pub fn no_physics(&self) -> bool {
        (self.arrow.id_flags & 2) != 0
    }

    pub fn pierce_level(&self) -> i8 {
        self.arrow.pierce_level
    }

    pub fn in_ground(&self) -> bool {
        self.arrow.in_ground
    }

    pub fn effect_color(&self) -> Option<i32> {
        self.tipped.as_ref().map(|s| s.id_effect_color)
    }

    pub fn with_flags(mut self, flags: i8) -> Self {
        self.arrow.id_flags = flags;
        self
    }

    pub fn with_pierce_level(mut self, pierce: i8) -> Self {
        self.arrow.pierce_level = pierce;
        self
    }

    pub fn with_in_ground(mut self, in_ground: bool) -> Self {
        self.arrow.in_ground = in_ground;
        self
    }

    pub fn with_effect_color(mut self, color: i32) -> Self {
        if let Some(slots) = &mut self.tipped {
            slots.id_effect_color = color;
        }
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=10 => read_arrow_plain(&self.arrow, index),
            11 => self
                .tipped
                .as_ref()
                .map(|slots| read_plain_slot(&slots.id_effect_color)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=10 => write_arrow_plain(&mut self.arrow, index, value),
            11 => self
                .tipped
                .as_mut()
                .and_then(|slots| write_plain_slot(&mut slots.id_effect_color, value)),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct TridentBody {
    synced: ThrownTridentSyncedSlots,
    pub latch_flags: u32,
}

impl Default for TridentBody {
    fn default() -> Self {
        Self::new()
    }
}

impl TridentBody {
    pub fn new() -> Self {
        Self {
            synced: ThrownTridentSyncedSlots {
                header: SyncedHeader::default(),
                arrow: default_abstract_arrow_slots(),
                trident: ThrownTridentSlots {
                    id_loyalty: 0,
                    id_foil: false,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &ThrownTridentSyncedSlots {
        &self.synced
    }

    pub fn arrow(&self) -> &AbstractArrowSlots {
        &self.synced.arrow
    }

    pub fn trident(&self) -> &ThrownTridentSlots {
        &self.synced.trident
    }

    pub fn flags(&self) -> i8 {
        self.synced.arrow.id_flags
    }

    pub fn is_critical(&self) -> bool {
        (self.synced.arrow.id_flags & 1) != 0
    }

    pub fn no_physics(&self) -> bool {
        (self.synced.arrow.id_flags & 2) != 0
    }

    pub fn pierce_level(&self) -> i8 {
        self.synced.arrow.pierce_level
    }

    pub fn in_ground(&self) -> bool {
        self.synced.arrow.in_ground
    }

    pub fn loyalty(&self) -> i8 {
        self.synced.trident.id_loyalty
    }

    pub fn foil(&self) -> bool {
        self.synced.trident.id_foil
    }

    pub fn with_flags(mut self, flags: i8) -> Self {
        self.synced.arrow.id_flags = flags;
        self
    }

    pub fn with_pierce_level(mut self, pierce: i8) -> Self {
        self.synced.arrow.pierce_level = pierce;
        self
    }

    pub fn with_in_ground(mut self, in_ground: bool) -> Self {
        self.synced.arrow.in_ground = in_ground;
        self
    }

    pub fn with_loyalty(mut self, loyalty: i8) -> Self {
        self.synced.trident.id_loyalty = loyalty;
        self
    }

    pub fn with_foil(mut self, foil: bool) -> Self {
        self.synced.trident.id_foil = foil;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=10 => read_arrow_plain(&self.synced.arrow, index),
            11..=12 => read_trident_plain(&self.synced.trident, index),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=10 => write_arrow_plain(&mut self.synced.arrow, index, value),
            11..=12 => write_trident_plain(&mut self.synced.trident, index, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub enum ProjectileSlots {
    Fireball(FireballSlots),
    WitherSkull(WitherSkullSlots),
    ThrowableItem(ThrowableItemProjectileSlots),
}

#[derive(Clone, Debug)]
pub struct ProjectileBody {
    header: SyncedHeader,
    slots: ProjectileSlots,
    pub latch_flags: u32,
}

impl ProjectileBody {
    pub fn for_kind(kind: EntityTypeKey) -> Option<Self> {
        let slots = match kind {
            entity_types::FIREBALL | entity_types::SMALL_FIREBALL => {
                ProjectileSlots::Fireball(FireballSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_FIRE_CHARGE,
                        1,
                    )),
                })
            }
            entity_types::WITHER_SKULL => ProjectileSlots::WitherSkull(WitherSkullSlots {
                data_dangerous: false,
            }),
            entity_types::EGG => ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                data_item_stack: Identified::fresh(SlotItemStack::new(DEFAULT_ITEM_EGG, 1)),
            }),
            entity_types::ENDER_PEARL => {
                ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_ENDER_PEARL,
                        1,
                    )),
                })
            }
            entity_types::EXPERIENCE_BOTTLE => {
                ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_EXPERIENCE_BOTTLE,
                        1,
                    )),
                })
            }
            entity_types::SPLASH_POTION => {
                ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_SPLASH_POTION,
                        1,
                    )),
                })
            }
            entity_types::LINGERING_POTION => {
                ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_LINGERING_POTION,
                        1,
                    )),
                })
            }
            entity_types::SNOWBALL => {
                ProjectileSlots::ThrowableItem(ThrowableItemProjectileSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_SNOWBALL,
                        1,
                    )),
                })
            }
            _ => return None,
        };
        Some(Self {
            header: SyncedHeader::default(),
            slots,
            latch_flags: 0,
        })
    }

    pub fn slots(&self) -> &ProjectileSlots {
        &self.slots
    }

    pub fn item(&self) -> Option<&SlotItemStack> {
        self.item_identified().map(Identified::value)
    }

    pub fn item_identified(&self) -> Option<&Identified<SlotItemStack>> {
        match &self.slots {
            ProjectileSlots::Fireball(slots) => Some(&slots.data_item_stack),
            ProjectileSlots::ThrowableItem(slots) => Some(&slots.data_item_stack),
            ProjectileSlots::WitherSkull(_) => None,
        }
    }

    pub fn wither_dangerous(&self) -> Option<bool> {
        match &self.slots {
            ProjectileSlots::WitherSkull(slots) => Some(slots.data_dangerous),
            _ => None,
        }
    }

    pub fn with_item(mut self, item: Identified<SlotItemStack>) -> Self {
        match &mut self.slots {
            ProjectileSlots::Fireball(slots) => slots.data_item_stack = item,
            ProjectileSlots::ThrowableItem(slots) => slots.data_item_stack = item,
            ProjectileSlots::WitherSkull(_) => {}
        }
        self
    }

    pub fn with_wither_dangerous(mut self, dangerous: bool) -> Self {
        if let ProjectileSlots::WitherSkull(slots) = &mut self.slots {
            slots.data_dangerous = dangerous;
        }
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match (&self.slots, index) {
            (ProjectileSlots::WitherSkull(slots), 8) => {
                Some(read_plain_slot(&slots.data_dangerous))
            }
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match (&mut self.slots, index) {
            (ProjectileSlots::WitherSkull(slots), 8) => {
                write_plain_slot(&mut slots.data_dangerous, value)
            }
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match (&self.slots, index) {
            (ProjectileSlots::Fireball(slots), 8) => {
                Some(IdentifiedSlotRef::ItemStack(&slots.data_item_stack))
            }
            (ProjectileSlots::ThrowableItem(slots), 8) => {
                Some(IdentifiedSlotRef::ItemStack(&slots.data_item_stack))
            }
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match (&mut self.slots, index) {
            (ProjectileSlots::Fireball(slots), 8) => {
                Some(IdentifiedSlotMut::ItemStack(&mut slots.data_item_stack))
            }
            (ProjectileSlots::ThrowableItem(slots), 8) => {
                Some(IdentifiedSlotMut::ItemStack(&mut slots.data_item_stack))
            }
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match (&self.slots, index) {
            (ProjectileSlots::Fireball(slots), 8) => Some(slots.data_item_stack.value().to_wire()),
            (ProjectileSlots::ThrowableItem(slots), 8) => {
                Some(slots.data_item_stack.value().to_wire())
            }
            _ => self.read_plain(index),
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match (&self.slots, index) {
            (ProjectileSlots::Fireball(slots), 8) => Some(
                slots
                    .data_item_stack
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            (ProjectileSlots::ThrowableItem(slots), 8) => Some(
                slots
                    .data_item_stack
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct HookBody {
    synced: FishingHookSyncedSlots,
    pub latch_flags: u32,
}

impl Default for HookBody {
    fn default() -> Self {
        Self::new()
    }
}

impl HookBody {
    pub fn new() -> Self {
        Self {
            synced: FishingHookSyncedSlots {
                header: SyncedHeader::default(),
                hook: FishingHookSlots {
                    data_hooked_entity: 0,
                    data_biting: false,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &FishingHookSyncedSlots {
        &self.synced
    }

    pub fn hooked_entity_raw(&self) -> i32 {
        self.synced.hook.data_hooked_entity
    }

    pub fn hooked_in(&self) -> Option<u32> {
        self.synced
            .hook
            .data_hooked_entity
            .checked_sub(1)
            .and_then(|id| u32::try_from(id).ok())
    }

    pub fn biting(&self) -> bool {
        self.synced.hook.data_biting
    }

    pub fn with_hooked_entity_raw(mut self, raw: i32) -> Self {
        self.synced.hook.data_hooked_entity = raw;
        self
    }

    pub fn with_hooked_in(mut self, entity_id: Option<u32>) -> Self {
        self.synced.hook.data_hooked_entity = entity_id.map_or(0, |id| (id as i32).wrapping_add(1));
        self
    }

    pub fn with_biting(mut self, biting: bool) -> Self {
        self.synced.hook.data_biting = biting;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_hook_plain(&self.synced.hook, index)
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_hook_plain(&mut self.synced.hook, index, value)
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct EndCrystalBody {
    synced: EndCrystalSyncedSlots,
    pub latch_flags: u32,
}

impl Default for EndCrystalBody {
    fn default() -> Self {
        Self::new()
    }
}

impl EndCrystalBody {
    pub fn new() -> Self {
        Self {
            synced: EndCrystalSyncedSlots {
                header: SyncedHeader::default(),
                crystal: EndCrystalSlots {
                    data_beam_target: None,
                    data_show_bottom: true,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &EndCrystalSyncedSlots {
        &self.synced
    }

    pub fn beam_target(&self) -> Option<[i32; 3]> {
        self.synced.crystal.data_beam_target
    }

    pub fn show_bottom(&self) -> bool {
        self.synced.crystal.data_show_bottom
    }

    pub fn with_beam_target(mut self, target: Option<[i32; 3]>) -> Self {
        self.synced.crystal.data_beam_target = target;
        self
    }

    pub fn with_show_bottom(mut self, show: bool) -> Self {
        self.synced.crystal.data_show_bottom = show;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_end_crystal_plain(&self.synced.crystal, index)
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_end_crystal_plain(&mut self.synced.crystal, index, value)
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct ExperienceOrbBody {
    synced: ExperienceOrbSyncedSlots,
    pub latch_flags: u32,
}

impl Default for ExperienceOrbBody {
    fn default() -> Self {
        Self::new()
    }
}

impl ExperienceOrbBody {
    pub fn new() -> Self {
        Self {
            synced: ExperienceOrbSyncedSlots {
                header: SyncedHeader::default(),
                orb: ExperienceOrbSlots { data_value: 0 },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &ExperienceOrbSyncedSlots {
        &self.synced
    }

    pub fn value(&self) -> i32 {
        self.synced.orb.data_value
    }

    pub fn with_value(mut self, value: i32) -> Self {
        self.synced.orb.data_value = value;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8 => Some(read_plain_slot(&self.synced.orb.data_value)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8 => write_plain_slot(&mut self.synced.orb.data_value, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct FireworkBody {
    synced: FireworkRocketSyncedSlots,
    pub latch_flags: u32,
}

impl Default for FireworkBody {
    fn default() -> Self {
        Self::new()
    }
}

impl FireworkBody {
    pub fn new() -> Self {
        Self {
            synced: FireworkRocketSyncedSlots {
                header: SyncedHeader::default(),
                rocket: FireworkRocketEntitySlots {
                    data_id_fireworks_item: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_FIREWORK_ROCKET,
                        1,
                    )),
                    data_attached_to_target: None,
                    data_shot_at_angle: false,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &FireworkRocketSyncedSlots {
        &self.synced
    }

    pub fn item(&self) -> &SlotItemStack {
        self.synced.rocket.data_id_fireworks_item.value()
    }

    pub fn item_identified(&self) -> &Identified<SlotItemStack> {
        &self.synced.rocket.data_id_fireworks_item
    }

    pub fn attached_to(&self) -> Option<u32> {
        self.synced.rocket.data_attached_to_target
    }

    pub fn shot_at_angle(&self) -> bool {
        self.synced.rocket.data_shot_at_angle
    }

    pub fn with_item(mut self, item: Identified<SlotItemStack>) -> Self {
        self.synced.rocket.data_id_fireworks_item = item;
        self
    }

    pub fn with_attached_to(mut self, target: Option<u32>) -> Self {
        self.synced.rocket.data_attached_to_target = target;
        self
    }

    pub fn with_shot_at_angle(mut self, angled: bool) -> Self {
        self.synced.rocket.data_shot_at_angle = angled;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            9 => Some(read_plain_slot(&self.synced.rocket.data_attached_to_target)),
            10 => Some(read_plain_slot(&self.synced.rocket.data_shot_at_angle)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            9 => write_plain_slot(&mut self.synced.rocket.data_attached_to_target, value),
            10 => write_plain_slot(&mut self.synced.rocket.data_shot_at_angle, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            8 => Some(IdentifiedSlotRef::ItemStack(
                &self.synced.rocket.data_id_fireworks_item,
            )),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            8 => Some(IdentifiedSlotMut::ItemStack(
                &mut self.synced.rocket.data_id_fireworks_item,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8 => Some(self.synced.rocket.data_id_fireworks_item.value().to_wire()),
            _ => self.read_plain(index),
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match index {
            8 => Some(
                self.synced
                    .rocket
                    .data_id_fireworks_item
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EyeOfEnderBody {
    synced: EyeOfEnderSyncedSlots,
    pub latch_flags: u32,
}

impl Default for EyeOfEnderBody {
    fn default() -> Self {
        Self::new()
    }
}

impl EyeOfEnderBody {
    pub fn new() -> Self {
        Self {
            synced: EyeOfEnderSyncedSlots {
                header: SyncedHeader::default(),
                eye: EyeOfEnderSlots {
                    data_item_stack: Identified::fresh(SlotItemStack::new(
                        DEFAULT_ITEM_ENDER_EYE,
                        1,
                    )),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &EyeOfEnderSyncedSlots {
        &self.synced
    }

    pub fn item(&self) -> &SlotItemStack {
        self.synced.eye.data_item_stack.value()
    }

    pub fn item_identified(&self) -> &Identified<SlotItemStack> {
        &self.synced.eye.data_item_stack
    }

    pub fn with_item(mut self, item: Identified<SlotItemStack>) -> Self {
        self.synced.eye.data_item_stack = item;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, _index: u8) -> Option<SyncedWireValue> {
        None
    }

    pub fn write_plain(&mut self, _index: u8, _value: SyncedWireValue) -> Option<SyncedWireValue> {
        None
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            8 => Some(IdentifiedSlotRef::ItemStack(
                &self.synced.eye.data_item_stack,
            )),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            8 => Some(IdentifiedSlotMut::ItemStack(
                &mut self.synced.eye.data_item_stack,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8 => Some(self.synced.eye.data_item_stack.value().to_wire()),
            _ => None,
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match index {
            8 => Some(
                self.synced
                    .eye
                    .data_item_stack
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CushionBody {
    synced: CushionSyncedSlots,
    pub latch_flags: u32,
}

impl Default for CushionBody {
    fn default() -> Self {
        Self::new()
    }
}

impl CushionBody {
    pub fn new() -> Self {
        Self {
            synced: CushionSyncedSlots {
                header: SyncedHeader::default(),
                cushion: CushionSlots {
                    data_color: SlotDyeColor(0),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &CushionSyncedSlots {
        &self.synced
    }

    pub fn color(&self) -> SlotDyeColor {
        self.synced.cushion.data_color
    }

    pub fn with_color(mut self, color: SlotDyeColor) -> Self {
        self.synced.cushion.data_color = color;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8 => Some(read_plain_slot(&self.synced.cushion.data_color)),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8 => write_plain_slot(&mut self.synced.cushion.data_color, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct InteractionBody {
    synced: InteractionSyncedSlots,
    pub latch_flags: u32,
}

impl Default for InteractionBody {
    fn default() -> Self {
        Self::new()
    }
}

impl InteractionBody {
    pub fn new() -> Self {
        Self {
            synced: InteractionSyncedSlots {
                header: SyncedHeader::default(),
                interaction: InteractionSlots {
                    data_width_id: 1.0,
                    data_height_id: 1.0,
                    data_response_id: false,
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &InteractionSyncedSlots {
        &self.synced
    }

    pub fn interaction(&self) -> &InteractionSlots {
        &self.synced.interaction
    }

    pub fn width(&self) -> f32 {
        self.synced.interaction.data_width_id
    }

    pub fn height(&self) -> f32 {
        self.synced.interaction.data_height_id
    }

    pub fn dims(&self) -> (f32, f32) {
        (
            self.synced.interaction.data_width_id,
            self.synced.interaction.data_height_id,
        )
    }

    pub fn response(&self) -> bool {
        self.synced.interaction.data_response_id
    }

    pub fn with_dims(mut self, width: f32, height: f32) -> Self {
        self.synced.interaction.data_width_id = width;
        self.synced.interaction.data_height_id = height;
        self
    }

    pub fn with_response(mut self, response: bool) -> Self {
        self.synced.interaction.data_response_id = response;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        read_interaction_plain(&self.synced.interaction, index)
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        write_interaction_plain(&mut self.synced.interaction, index, value)
    }

    pub fn identified_slot(&self, _index: u8) -> Option<IdentifiedSlotRef<'_>> {
        None
    }

    pub fn identified_slot_mut(&mut self, _index: u8) -> Option<IdentifiedSlotMut<'_>> {
        None
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        self.read_plain(index)
    }

    pub fn is_default_identified(&self, _index: u8) -> Option<bool> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct OminousSpawnerBody {
    synced: OminousItemSpawnerSyncedSlots,
    pub latch_flags: u32,
}

impl Default for OminousSpawnerBody {
    fn default() -> Self {
        Self::new()
    }
}

impl OminousSpawnerBody {
    pub fn new() -> Self {
        Self {
            synced: OminousItemSpawnerSyncedSlots {
                header: SyncedHeader::default(),
                spawner: OminousItemSpawnerSlots {
                    data_item: Identified::canonical(),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &OminousItemSpawnerSyncedSlots {
        &self.synced
    }

    pub fn item(&self) -> &SlotItemStack {
        self.synced.spawner.data_item.value()
    }

    pub fn item_identified(&self) -> &Identified<SlotItemStack> {
        &self.synced.spawner.data_item
    }

    pub fn with_item(mut self, item: Identified<SlotItemStack>) -> Self {
        self.synced.spawner.data_item = item;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, _index: u8) -> Option<SyncedWireValue> {
        None
    }

    pub fn write_plain(&mut self, _index: u8, _value: SyncedWireValue) -> Option<SyncedWireValue> {
        None
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            8 => Some(IdentifiedSlotRef::ItemStack(&self.synced.spawner.data_item)),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            8 => Some(IdentifiedSlotMut::ItemStack(
                &mut self.synced.spawner.data_item,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8 => Some(self.synced.spawner.data_item.value().to_wire()),
            _ => None,
        }
    }

    pub fn is_default_identified(&self, index: u8) -> Option<bool> {
        match index {
            8 => Some(
                self.synced
                    .spawner
                    .data_item
                    .is_set_to_default(&SlotItemStack::canonical_default()),
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MannequinBody {
    synced: MannequinSyncedSlots,
    pub latch_flags: u32,
}

impl Default for MannequinBody {
    fn default() -> Self {
        Self::new()
    }
}

impl MannequinBody {
    pub fn new() -> Self {
        Self {
            synced: MannequinSyncedSlots {
                header: SyncedHeader::default(),
                living: default_living_slots(),
                avatar: default_avatar_slots(),
                mannequin: MannequinSlots {
                    data_profile: SlotResolvableProfile::default(),
                    data_immovable: false,
                    data_description: Some(SlotComponent(Tag::compound([(
                        "translate",
                        Tag::String("entity.minecraft.mannequin.label".into()),
                    )]))),
                },
            },
            latch_flags: 0,
        }
    }

    pub fn synced(&self) -> &MannequinSyncedSlots {
        &self.synced
    }

    pub fn living(&self) -> &LivingSlots {
        &self.synced.living
    }

    pub fn avatar(&self) -> &AvatarSlots {
        &self.synced.avatar
    }

    pub fn mannequin(&self) -> &MannequinSlots {
        &self.synced.mannequin
    }

    pub fn health(&self) -> f32 {
        self.synced.living.data_health_id
    }

    pub fn main_hand(&self) -> SlotHumanoidArm {
        self.synced.avatar.data_player_main_hand
    }

    pub fn model_customisation(&self) -> i8 {
        self.synced.avatar.data_player_mode_customisation
    }

    pub fn profile(&self) -> &SlotResolvableProfile {
        &self.synced.mannequin.data_profile
    }

    pub fn immovable(&self) -> bool {
        self.synced.mannequin.data_immovable
    }

    pub fn description(&self) -> Option<&SlotComponent> {
        self.synced.mannequin.data_description.as_ref()
    }

    pub fn with_health(mut self, health: f32) -> Self {
        self.synced.living.data_health_id = health;
        self
    }

    pub fn with_main_hand(mut self, hand: SlotHumanoidArm) -> Self {
        self.synced.avatar.data_player_main_hand = hand;
        self
    }

    pub fn with_model_customisation(mut self, mask: i8) -> Self {
        self.synced.avatar.data_player_mode_customisation = mask;
        self
    }

    pub fn with_profile(mut self, profile: SlotResolvableProfile) -> Self {
        self.synced.mannequin.data_profile = profile;
        self
    }

    pub fn with_immovable(mut self, immovable: bool) -> Self {
        self.synced.mannequin.data_immovable = immovable;
        self
    }

    pub fn with_description(mut self, description: Option<SlotComponent>) -> Self {
        self.synced.mannequin.data_description = description;
        self
    }

    pub fn header(&self) -> &SyncedHeader {
        &self.synced.header
    }

    pub fn header_mut(&mut self) -> &mut SyncedHeader {
        &mut self.synced.header
    }

    pub fn read_plain(&self, index: u8) -> Option<SyncedWireValue> {
        match index {
            8..=14 => read_living_plain(&self.synced.living, index),
            15..=16 => read_avatar_plain(&self.synced.avatar, index),
            17..=19 => read_mannequin_plain(&self.synced.mannequin, index),
            _ => None,
        }
    }

    pub fn write_plain(&mut self, index: u8, value: SyncedWireValue) -> Option<SyncedWireValue> {
        match index {
            8..=14 => write_living_plain(&mut self.synced.living, index, value),
            15..=16 => write_avatar_plain(&mut self.synced.avatar, index, value),
            17..=19 => write_mannequin_plain(&mut self.synced.mannequin, index, value),
            _ => None,
        }
    }

    pub fn identified_slot(&self, index: u8) -> Option<IdentifiedSlotRef<'_>> {
        match index {
            10 => Some(IdentifiedSlotRef::Particles(
                &self.synced.living.data_effect_particles,
            )),
            _ => None,
        }
    }

    pub fn identified_slot_mut(&mut self, index: u8) -> Option<IdentifiedSlotMut<'_>> {
        match index {
            10 => Some(IdentifiedSlotMut::Particles(
                &mut self.synced.living.data_effect_particles,
            )),
            _ => None,
        }
    }

    pub fn read_for_pack(&self, index: u8) -> Option<Value> {
        match index {
            8..=14 => read_living_for_pack(&self.synced.living, index),
            15..=16 => read_avatar_plain(&self.synced.avatar, index),
            17..=19 => read_mannequin_plain(&self.synced.mannequin, index),
            _ => None,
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
