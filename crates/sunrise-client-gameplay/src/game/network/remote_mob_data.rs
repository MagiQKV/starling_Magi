//! A server's mobs as their synched data has them (handleSetEntityData, then `onSyncedDataUpdated`).
use crate::game::ClientGame;
use mod_api::__private::entity_types as vt;
use sunrise_core::by_id::ById;
use sunrise_protocol::entity_data::Value;
use sunrise_protocol::registry::Builtin;
#[cfg(test)]
use sunrise_sim::mobs::villager::VILLAGER_TYPES;
use sunrise_sim::mobs::{
    Mob, MobSyncedRef, MobSyncedWork, Species, Who, armadillo, bat, bee, camel, creaking, enderman,
    equine, finalize, illusioner, panda, phantom, raider, sniffer, species::can_be_a_baby, sync,
    tame, zombie_villager,
};
use sunrise_sim::store::base::EntityBase;
use sunrise_sim::store::classes_generated::{
    AgeableMobC, ClassId, PiglinC, ZoglinC, ZombieC, kind_spec,
};
use sunrise_sim::store::entity_store::EntityStore;
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ClientOccupant;

/// The table entry a wire id selects under the vanilla enum's `ByIdMap` strategy; `None` when that strategy refuses it.
fn by_id(strategy: ById, id: i32, len: usize) -> Option<u8> {
    strategy.index(id, len).ok().map(|index| index as u8)
}

/// The entry index of each synced slot this module reads, from the generated class accessors.
mod slot {
    use sunrise_sim::store::classes_generated::{
        AbstractCubeMobC, AbstractHorseC, AbstractPiglinC, AbstractVillagerC, AllayC, ArmadilloC,
        AxolotlC, BatC, BeeC, BlazeC, CamelC, CatC, CopperGolemC, CreakingC, EndermanC, EntityC,
        FoxC, GhastC, GlowSquidC, GuardianC, HappyGhastC, HoglinC, HorseC, LivingEntityC, LlamaC,
        MushroomCowC, PandaC, ParrotC, PhantomC, PigC, PiglinC, PillagerC, PlayerC, PolarBearC,
        PufferfishC, RabbitC, RaiderC, SalmonC, SheepC, ShulkerC, SkeletonC, SnifferC,
        SpellcasterIllagerC, StriderC, SulfurCubeC, TamableAnimalC, TropicalFishC, TurtleC, VexC,
        VillagerC, WitchC, WitherBossC, WolfC, ZombieC, ZombieVillagerC,
    };

    macro_rules! slots {
        ($($name:ident = $class:ident::$accessor:ident;)*) => {
            $(pub const $name: u8 = $class::$accessor.index();)*
        };
    }

    slots! {
        SHARED_FLAGS = EntityC::DATA_SHARED_FLAGS_ID;
        POSE = EntityC::DATA_POSE;
        LIVING_FLAGS = LivingEntityC::DATA_LIVING_ENTITY_FLAGS;
        SLEEPING_POS = LivingEntityC::SLEEPING_POS_ID;
        ABSORPTION = PlayerC::DATA_PLAYER_ABSORPTION_ID;
        SHOULDER_PARROT_LEFT = PlayerC::DATA_SHOULDER_PARROT_LEFT;
        SHOULDER_PARROT_RIGHT = PlayerC::DATA_SHOULDER_PARROT_RIGHT;
        GUARDIAN_MOVING = GuardianC::DATA_ID_MOVING;
        GUARDIAN_TARGET = GuardianC::DATA_ID_ATTACK_TARGET;
        PANDA_UNHAPPY = PandaC::UNHAPPY_COUNTER;
        PANDA_SNEEZE = PandaC::SNEEZE_COUNTER;
        PANDA_EAT = PandaC::EAT_COUNTER;
        PANDA_MAIN_GENE = PandaC::MAIN_GENE_ID;
        PANDA_HIDDEN_GENE = PandaC::HIDDEN_GENE_ID;
        PANDA_FLAGS = PandaC::DATA_ID_FLAGS;
        POLAR_BEAR_STANDING = PolarBearC::DATA_STANDING_ID;
        BAT_FLAGS = BatC::DATA_ID_FLAGS;
        FOX_TYPE = FoxC::DATA_TYPE_ID;
        FOX_FLAGS = FoxC::DATA_FLAGS_ID;
        SHEEP_WOOL = SheepC::DATA_WOOL_ID;
        MOOSHROOM_TYPE = MushroomCowC::DATA_TYPE;
        PIG_BOOST_TIME = PigC::DATA_BOOST_TIME;
        STRIDER_BOOST_TIME = StriderC::DATA_BOOST_TIME;
        PIGLIN_DANCING = PiglinC::DATA_IS_DANCING;
        TAMABLE_FLAGS = TamableAnimalC::DATA_FLAGS_ID;
        TAMABLE_OWNER = TamableAnimalC::DATA_OWNERUUID_ID;
        CAT_LYING = CatC::IS_LYING;
        CAT_COLLAR = CatC::DATA_COLLAR_COLOR;
        WOLF_INTERESTED = WolfC::DATA_INTERESTED_ID;
        WOLF_COLLAR = WolfC::DATA_COLLAR_COLOR;
        CUBE_SIZE = AbstractCubeMobC::ID_SIZE;
        SULFUR_CUBE_FUSE = SulfurCubeC::MAX_FUSE;
        SULFUR_CUBE_FROM_BUCKET = SulfurCubeC::FROM_BUCKET;
        PHANTOM_SIZE = PhantomC::ID_SIZE;
        ENDERMAN_CREEPY = EndermanC::DATA_CREEPY;
        ENDERMAN_STARED_AT = EndermanC::DATA_STARED_AT;
        SNIFFER_STATE = SnifferC::DATA_STATE;
        ARMADILLO_STATE = ArmadilloC::ARMADILLO_STATE;
        SHULKER_FACE = ShulkerC::DATA_ATTACH_FACE_ID;
        SHULKER_PEEK = ShulkerC::DATA_PEEK_ID;
        SHULKER_COLOR = ShulkerC::DATA_COLOR_ID;
        CAMEL_DASH = CamelC::DASH;
        CAMEL_LAST_POSE_TICK = CamelC::LAST_POSE_CHANGE_TICK;
        VEX_FLAGS = VexC::DATA_FLAGS_ID;
        GLOW_SQUID_DARK_TICKS = GlowSquidC::DATA_DARK_TICKS_REMAINING;
        CREAKING_CAN_MOVE = CreakingC::CAN_MOVE;
        CREAKING_ACTIVE = CreakingC::IS_ACTIVE;
        CREAKING_TEARING_DOWN = CreakingC::IS_TEARING_DOWN;
        ALLAY_DANCING = AllayC::DATA_DANCING;
        ALLAY_CAN_DUPLICATE = AllayC::DATA_CAN_DUPLICATE;
        AXOLOTL_VARIANT = AxolotlC::DATA_VARIANT;
        AXOLOTL_PLAYING_DEAD = AxolotlC::DATA_PLAYING_DEAD;
        COPPER_GOLEM_WEATHER = CopperGolemC::DATA_WEATHER_STATE;
        COPPER_GOLEM_STATE = CopperGolemC::COPPER_GOLEM_STATE;
        HORSE_FLAGS = AbstractHorseC::DATA_ID_FLAGS;
        HORSE_VARIANT = HorseC::DATA_ID_TYPE_VARIANT;
        LLAMA_STRENGTH = LlamaC::DATA_STRENGTH_ID;
        LLAMA_VARIANT = LlamaC::DATA_VARIANT_ID;
        PARROT_VARIANT = ParrotC::DATA_VARIANT_ID;
        RABBIT_TYPE = RabbitC::DATA_TYPE_ID;
        BEE_FLAGS = BeeC::DATA_FLAGS_ID;
        BEE_ANGER_END = BeeC::DATA_ANGER_END_TIME;
        SALMON_TYPE = SalmonC::DATA_TYPE;
        PUFFERFISH_PUFF = PufferfishC::PUFF_STATE;
        TROPICAL_FISH_VARIANT = TropicalFishC::DATA_ID_TYPE_VARIANT;
        GHAST_CHARGING = GhastC::DATA_IS_CHARGING;
        WITHER_TARGET_B = WitherBossC::DATA_TARGET_B;
        WITHER_TARGET_C = WitherBossC::DATA_TARGET_C;
        WITHER_INVULNERABLE = WitherBossC::DATA_ID_INV;
        ZOMBIE_CONVERTING = ZombieC::DATA_DROWNED_CONVERSION_ID;
        SKELETON_CONVERTING = SkeletonC::DATA_STRAY_CONVERSION_ID;
        ZOMBIE_VILLAGER_CONVERTING = ZombieVillagerC::DATA_CONVERTING_ID;
        ZOMBIE_VILLAGER_DATA = ZombieVillagerC::DATA_VILLAGER_DATA;
        VILLAGER_UNHAPPY = AbstractVillagerC::DATA_UNHAPPY_COUNTER;
        VILLAGER_DATA = VillagerC::DATA_VILLAGER_DATA;
        HOGLIN_IMMUNE = HoglinC::DATA_IMMUNE_TO_ZOMBIFICATION;
        PIGLIN_IMMUNE = AbstractPiglinC::DATA_IMMUNE_TO_ZOMBIFICATION;
        BLAZE_FLAGS = BlazeC::DATA_FLAGS_ID;
        TURTLE_HAS_EGG = TurtleC::HAS_EGG;
        TURTLE_LAYING_EGG = TurtleC::LAYING_EGG;
        RAIDER_CELEBRATING = RaiderC::IS_CELEBRATING;
        PILLAGER_CHARGING = PillagerC::IS_CHARGING_CROSSBOW;
        WITCH_DRINKING = WitchC::DATA_USING_ITEM;
        HAPPY_GHAST_LEASH_HOLDER = HappyGhastC::IS_LEASH_HOLDER;
        HAPPY_GHAST_STAYS_STILL = HappyGhastC::STAYS_STILL;
        SPELLCASTER_SPELL = SpellcasterIllagerC::DATA_SPELL_CASTING_ID;
        WOLF_ANGER_END = WolfC::DATA_ANGER_END_TIME;
    }
}

/// The row state one SetEntityData packet drives beside the replica's slots; `builtin` names the ids of built-in registries.
pub(in crate::game) fn apply(
    m: &mut Mob,
    base: &EntityBase,
    values: &[(u8, i32, Value)],
    builtin: &Builtin,
    local_entity: i32,
) {
    let species = m.species();
    let baby = baby_index(species);
    let is_player = m.kind.type_key == vt::PLAYER;
    if is_player {
        player_poses(m, values);
    }
    for (index, _, value) in values {
        match (*index, value) {
            (slot::ABSORPTION, Value::Float(absorption)) if is_player => {
                m.absorption = *absorption;
            }
            // Entity.DATA_POSE: a player's or mannequin's box follows it.
            (slot::POSE, Value::Id(pose)) if is_player || m.kind.type_key == vt::MANNEQUIN => {
                m.extra.avatar_pose = sunrise_sim::pose::Pose::from_id(*pose);
            }
            // Drowned.setSwimming: the shared flag of swimming.
            (slot::SHARED_FLAGS, Value::Byte(flags)) if species == Species::Drowned => {
                m.extra.flag = flags & 16 != 0;
            }
            // Entity.DATA_POSE: the pose the species animates by.
            (slot::POSE, Value::Id(pose)) => {
                if let Some(pose) = by_id(ById::Zero, *pose, 18) {
                    sync::set_pose(m, base, pose);
                }
            }
            // Using an item 1; stopUsingItem clears only bit 0.
            (slot::LIVING_FLAGS, Value::Byte(flags)) => {
                if flags & 1 == 0 {
                    m.extra.using_item = 0;
                } else if m.extra.using_item == 0 {
                    m.extra.using_item = 1;
                }
            }
            // AgeableMob.isBaby: `canBeABaby` too, so a parrot or a slime sent as one is drawn grown.
            (i, Value::Bool(b)) if Some(i) == baby => {
                m.extra.age = if *b && can_be_a_baby(species) {
                    -1
                } else {
                    i32::from(finalize::ageable(species) && can_be_a_baby(species))
                };
            }
            _ => {}
        }
        match (species, *index, value) {
            (
                Species::Guardian | Species::ElderGuardian,
                slot::GUARDIAN_MOVING,
                Value::Bool(moving),
            ) => {
                m.extra.flag2 = *moving;
            }
            (
                Species::Guardian | Species::ElderGuardian,
                slot::GUARDIAN_TARGET,
                Value::Int(target),
            ) => {
                // Guardian.onSyncedDataUpdated resets the visual charge clock.
                m.extra.counter2 = 0;
                m.extra.flag = *target != 0;
                m.ai.target = (*target != 0).then_some(if *target == local_entity {
                    Who::Player
                } else {
                    Who::Mob(*target as u32)
                });
            }
            (Species::Panda, slot::PANDA_UNHAPPY, Value::Int(n)) => panda::set_unhappy(m, *n),
            (Species::Panda, slot::PANDA_SNEEZE, Value::Int(n)) => panda::set_sneeze(m, *n),
            (Species::Panda, slot::PANDA_EAT, Value::Int(n)) => panda::set_eat(m, base, *n),
            (Species::Panda, slot::PANDA_MAIN_GENE, Value::Byte(gene)) => {
                m.extra.variant = by_id(ById::Zero, i32::from(*gene), 7).unwrap_or_default();
            }
            (Species::Panda, slot::PANDA_HIDDEN_GENE, Value::Byte(gene)) => {
                m.extra.variant2 = by_id(ById::Zero, i32::from(*gene), 7).unwrap_or_default();
            }
            (Species::Panda, slot::PANDA_FLAGS, Value::Byte(flags)) => {
                panda::set_flags(m, base, *flags as u8);
            }
            (Species::PolarBear, slot::POLAR_BEAR_STANDING, Value::Bool(standing)) => {
                m.extra.flag = *standing;
            }
            (Species::Bat, slot::BAT_FLAGS, Value::Byte(flags)) => {
                bat::set_resting(m, flags & 1 != 0);
            }
            (Species::Fox, slot::FOX_TYPE, Value::Int(variant)) => {
                m.extra.variant = by_id(ById::Zero, *variant, 2).unwrap_or_default()
            }
            (Species::Fox, slot::FOX_FLAGS, Value::Byte(flags)) => {
                m.extra.ints[0] = i32::from(*flags as u8);
            }
            // Sheep.DATA_WOOL_ID: the colour in the low nibble (16, sheared, stays in the slot).
            (Species::Sheep, slot::SHEEP_WOOL, Value::Byte(wool)) => {
                m.extra.color = (*wool & 15) as u8;
            }
            // MushroomCow.DATA_TYPE: 0 red, 1 brown.
            (Species::Mooshroom, slot::MOOSHROOM_TYPE, Value::Int(variant)) => {
                m.extra.variant = (*variant == 1) as u8
            }
            // ItemBasedSteering.onSynced: boosting starts, boostTime is 0, the total is this int.
            (Species::Pig, slot::PIG_BOOST_TIME, Value::Int(total))
            | (Species::Strider, slot::STRIDER_BOOST_TIME, Value::Int(total)) => {
                m.extra.counter = 0;
                m.extra.counter2 = *total;
            }
            (Species::Piglin, slot::PIGLIN_DANCING, Value::Bool(dancing)) => {
                m.extra.scratch[0] = i32::from(*dancing);
            }
            // TamableAnimal.DATA_FLAGS_ID: in the sitting pose 1, tame 4.
            (
                Species::Wolf | Species::Cat | Species::Parrot,
                slot::TAMABLE_FLAGS,
                Value::Byte(flags),
            ) => {
                m.extra.sitting_pose = flags & 1 != 0;
                m.extra.tame = flags & 4 != 0;
            }
            // TamableAnimal.DATA_OWNERUUID_ID.
            (
                Species::Wolf | Species::Cat | Species::Parrot,
                slot::TAMABLE_OWNER,
                Value::OptUuid(owner),
            ) => {
                m.extra.owner = owner.map(sunrise_sim::lan::playerdata::uuid_ints);
            }
            // Cat.IS_LYING.
            (Species::Cat, slot::CAT_LYING, Value::Bool(lying)) => m.extra.flag = *lying,
            // Wolf.DATA_INTERESTED_ID: begging, which tilts the head.
            (Species::Wolf, slot::WOLF_INTERESTED, Value::Bool(begging)) => m.extra.flag = *begging,
            (Species::Wolf, slot::WOLF_COLLAR, Value::Int(c))
            | (Species::Cat, slot::CAT_COLLAR, Value::Int(c)) => {
                m.extra.color = (*c & 15) as u8;
            }
            // AbstractCubeMob.ID_SIZE: its size and box (refreshDimensions).
            (
                Species::Slime | Species::MagmaCube | Species::SulfurCube,
                slot::CUBE_SIZE,
                Value::Int(size),
            ) => {
                // fallback: AbstractCubeMob.setSize clamps the size to 1..=127
                m.extra.size = (*size).clamp(1, 127);
                // AbstractCubeMob.onSyncedDataUpdated: setYRot(yHeadRot), yBodyRot = yHeadRot.
                m.body_yaw = m.head_yaw;
            }
            // SulfurCube.MAX_FUSE: copied into the fuse the client ticks for swell / white flash (#4548).
            (Species::SulfurCube, slot::SULFUR_CUBE_FUSE, Value::Int(fuse)) => {
                m.extra.sulfur_fuse = sunrise_sim::mobs::sulfur_cube::Fuse::set(*fuse);
            }
            (Species::SulfurCube, slot::SULFUR_CUBE_FROM_BUCKET, Value::Bool(from_bucket)) => {
                m.extra.scratch[3] = i32::from(*from_bucket);
            }
            // Phantom.ID_SIZE: `updatePhantomSizeInfo` grows its box and bite.
            (Species::Phantom, slot::PHANTOM_SIZE, Value::Int(size)) => phantom::set_size(m, *size),
            // Enderman.DATA_CREEPY: the open mouth and raised head of an angry enderman.
            (Species::Enderman, slot::ENDERMAN_CREEPY, Value::Bool(creepy)) => {
                m.extra.flag = *creepy;
            }
            (Species::Enderman, slot::ENDERMAN_STARED_AT, Value::Bool(stared)) => {
                m.extra.flag2 = *stared;
            }
            (Species::Sniffer, slot::SNIFFER_STATE, Value::Id(state)) => {
                if let Some(state) = by_id(ById::Zero, *state, 7) {
                    sniffer::set_state(m, state);
                }
            }
            (Species::Armadillo, slot::ARMADILLO_STATE, Value::Id(state)) => {
                if let Some(state) = by_id(ById::Zero, *state, 4) {
                    armadillo::set_state(m, state);
                }
            }
            (Species::Shulker, slot::SHULKER_FACE, Value::Id(face)) => {
                m.extra.variant3 = by_id(ById::Wrap, *face, 6).unwrap_or_default();
            }
            (Species::Shulker, slot::SHULKER_PEEK, Value::Byte(peek)) => {
                m.extra.counter = i32::from(*peek);
            }
            (Species::Shulker, slot::SHULKER_COLOR, Value::Byte(color)) => {
                m.extra.color = *color as u8;
            }
            (Species::Camel | Species::CamelHusk, slot::CAMEL_DASH, Value::Bool(dashing)) => {
                camel::set_dashing(m, base, *dashing);
            }
            (
                Species::Camel | Species::CamelHusk,
                slot::CAMEL_LAST_POSE_TICK,
                Value::Long(tick),
            ) => {
                camel::set_synced_pose_tick(m, *tick);
            }
            // Vex.DATA_FLAGS_ID: charging in bit 0.
            (Species::Vex, slot::VEX_FLAGS, Value::Byte(flags)) => m.extra.flag = flags & 1 != 0,
            (Species::GlowSquid, slot::GLOW_SQUID_DARK_TICKS, Value::Int(ticks)) => {
                sunrise_sim::mobs::aquatic::set_dark_ticks(m, *ticks);
            }
            (Species::Creaking, slot::CREAKING_CAN_MOVE, Value::Bool(can_move)) => {
                m.extra.flag2 = !*can_move;
            }
            (Species::Creaking, slot::CREAKING_ACTIVE, Value::Bool(active)) => {
                m.extra.flag = *active;
            }
            (Species::Creaking, slot::CREAKING_TEARING_DOWN, Value::Bool(true)) => {
                creaking::set_tearing_down(m);
            }
            (Species::Allay, slot::ALLAY_DANCING, Value::Bool(dancing)) => m.extra.flag = *dancing,
            // A cooldown running is any non-zero `egg_time`.
            (Species::Allay, slot::ALLAY_CAN_DUPLICATE, Value::Bool(can)) => {
                m.extra.egg_time = i32::from(!*can);
            }
            (Species::Axolotl, slot::AXOLOTL_PLAYING_DEAD, Value::Bool(dead)) => {
                m.extra.axolotl.playing_dead = *dead;
            }
            (Species::CopperGolem, slot::COPPER_GOLEM_STATE, Value::Id(state)) => {
                m.extra.variant3 = by_id(ById::Zero, *state, 5).unwrap_or_default();
            }
            // Horse.DATA_ID_TYPE_VARIANT: the colour in the low byte, the markings in the next.
            (Species::Horse, slot::HORSE_VARIANT, Value::Int(v)) => {
                m.extra.variant = by_id(ById::Wrap, v & 0xFF, 7).unwrap_or_default();
                m.extra.variant2 = by_id(ById::Wrap, (v >> 8) & 0xFF, 5).unwrap_or_default();
            }
            (Species::Llama | Species::TraderLlama, slot::LLAMA_STRENGTH, Value::Int(strength)) => {
                if let Some(strength) = by_id(ById::Throw, *strength - 1, 5) {
                    m.extra.variant2 = strength + 1;
                }
            }
            (Species::Llama | Species::TraderLlama, slot::LLAMA_VARIANT, Value::Int(variant)) => {
                m.extra.variant = by_id(ById::Clamp, *variant, 4).unwrap_or_default();
            }
            // Axolotl.DATA_VARIANT: lucy 0 to blue 4.
            (Species::Axolotl, slot::AXOLOTL_VARIANT, Value::Int(v)) => {
                m.extra.variant = by_id(ById::Zero, *v, 5).unwrap_or_default();
            }
            (Species::Parrot, slot::PARROT_VARIANT, Value::Int(v)) => {
                m.extra.variant = by_id(ById::Clamp, *v, 5).unwrap_or_default();
            }
            // Rabbit.DATA_TYPE_ID: the killer bunny's 99 has no model here.
            (Species::Rabbit, slot::RABBIT_TYPE, Value::Int(t)) if (0..=5).contains(t) => {
                m.extra.variant = *t as u8;
            }
            (Species::Bee, slot::BEE_FLAGS, Value::Byte(flags)) => {
                bee::set_synced(m, Some(*flags as u8), None);
            }
            (Species::Bee, slot::BEE_ANGER_END, Value::Long(end)) => {
                bee::set_synced(m, None, Some(*end));
            }
            // Salmon.DATA_TYPE: small 0 to large 2.
            (Species::Salmon, slot::SALMON_TYPE, Value::Int(v)) => {
                m.extra.variant = by_id(ById::Clamp, *v, 3).unwrap_or_default();
            }
            (Species::Pufferfish, slot::PUFFERFISH_PUFF, Value::Int(state)) => {
                if let Some(state) = by_id(ById::Throw, *state, 3) {
                    m.extra.size = i32::from(state);
                }
            }
            (Species::TropicalFish, slot::TROPICAL_FISH_VARIANT, Value::Int(v)) => {
                tropical_fish(m, *v);
            }
            (Species::Ghast, slot::GHAST_CHARGING, Value::Bool(charging)) => {
                m.extra.flag = *charging;
            }
            (Species::Wither, slot::WITHER_INVULNERABLE, Value::Int(ticks)) => {
                m.extra.counter = (*ticks).max(0);
            }
            // CopperGolem.DATA_WEATHER_STATE: the oxidation the texture shows.
            (Species::CopperGolem, slot::COPPER_GOLEM_WEATHER, Value::Id(state)) => {
                m.extra.variant = by_id(ById::Clamp, *state, 4).unwrap_or_default();
            }
            // AbstractHorse.DATA_ID_FLAGS: eating 16 and standing 32, which `sync::client_tick` animates.
            (s, slot::HORSE_FLAGS, Value::Byte(flags)) if equine::grazes(s) => {
                equine::set_flags(m, *flags as u8);
            }
            // Zombie.DATA_DROWNED_CONVERSION_ID: the conversion's shaking.
            (Species::Zombie | Species::Husk, slot::ZOMBIE_CONVERTING, Value::Bool(converting)) => {
                m.extra.counter2 = i32::from(*converting);
            }
            // Skeleton.DATA_STRAY_CONVERSION_ID: the freezing conversion's shaking.
            (Species::Skeleton, slot::SKELETON_CONVERTING, Value::Bool(converting)) => {
                m.extra.counter2 = i32::from(*converting);
            }
            (
                Species::ZombieVillager,
                slot::ZOMBIE_VILLAGER_CONVERTING,
                Value::Bool(converting),
            ) => {
                zombie_villager::set_converting(m, *converting);
            }
            // AbstractVillager.DATA_UNHAPPY_COUNTER: the head shake of `no`, which the server counts down.
            (
                Species::Villager | Species::WanderingTrader,
                slot::VILLAGER_UNHAPPY,
                Value::Int(ticks),
            ) => {
                m.extra.ints[0] = *ticks;
            }
            // Hoglin's and AbstractPiglin's DATA_IMMUNE_TO_ZOMBIFICATION: `sync`'s conversion shake reads it.
            (Species::Hoglin, slot::HOGLIN_IMMUNE, Value::Bool(immune))
            | (Species::Piglin | Species::PiglinBrute, slot::PIGLIN_IMMUNE, Value::Bool(immune)) => {
                m.extra.flag2 = *immune;
            }
            // Blaze.DATA_FLAGS_ID: charged 1, which makes it burn.
            (Species::Blaze, slot::BLAZE_FLAGS, Value::Byte(flags)) => {
                m.extra.flag = flags & 1 != 0
            }
            (Species::Turtle, slot::TURTLE_HAS_EGG, Value::Bool(has_egg)) => {
                m.extra.flag = *has_egg;
            }
            (Species::Turtle, slot::TURTLE_LAYING_EGG, Value::Bool(laying)) => {
                m.extra.flag2 = *laying;
            }
            // WitherBoss.DATA_TARGET_B and _C: the entities the side heads turn toward.
            (Species::Wither, slot::WITHER_TARGET_B, Value::Int(id)) => m.extra.ints[0] = *id,
            (Species::Wither, slot::WITHER_TARGET_C, Value::Int(id)) => m.extra.ints[1] = *id,
            // Raider.IS_CELEBRATING: shared by all six raider types.
            (species, slot::RAIDER_CELEBRATING, Value::Bool(celebrating))
                if raider::is_raider(species) =>
            {
                raider::state_mut(m).celebrating = *celebrating;
            }
            (Species::Pillager, slot::PILLAGER_CHARGING, Value::Bool(charging)) => {
                m.extra.flag = *charging;
            }
            // Witch.DATA_USING_ITEM: `isDrinkingPotion`.
            (Species::Witch, slot::WITCH_DRINKING, Value::Bool(drinking)) => {
                m.extra.flag = *drinking;
            }
            // HappyGhast.IS_LEASH_HOLDER: RopesLayer draws the ropes while set.
            (Species::HappyGhast, slot::HAPPY_GHAST_LEASH_HOLDER, Value::Bool(holder)) => {
                m.extra.scratch[1] = i32::from(*holder);
            }
            // HappyGhast.STAYS_STILL: `isOnStillTimeout` keeps the ghast solid to the player.
            (Species::HappyGhast, slot::HAPPY_GHAST_STAYS_STILL, Value::Bool(still)) => {
                m.extra.counter = i32::from(*still);
            }
            // SpellcasterIllager.DATA_SPELL_CASTING_ID: the casting pose.
            (
                Species::Evoker | Species::Illusioner,
                slot::SPELLCASTER_SPELL,
                Value::Byte(spell),
            ) => {
                m.extra.variant2 = (*spell).max(0) as u8;
            }
            // Villager.DATA_VILLAGER_DATA and ZombieVillager's: what VillagerProfessionLayer draws.
            (Species::Villager, slot::VILLAGER_DATA, Value::Ids(data))
            | (Species::ZombieVillager, slot::ZOMBIE_VILLAGER_DATA, Value::Ids(data)) => {
                villager_data(m, data, builtin);
            }
            _ => {}
        }
    }
}

/// The row state one assigned entry drives from the replica's slots: an illusioner's mirror images follow its invisible flag.
pub(in crate::game) fn apply_from_slots(
    m: &mut Mob,
    index: u8,
    store: &EntityStore<ClientOccupant>,
    key: EntityKey,
) {
    if index != slot::SHARED_FLAGS || m.species() != Species::Illusioner {
        return;
    }
    let (Some(base), Some(cold), Some(body)) = (store.base(key), store.cold(key), store.body(key))
    else {
        return;
    };
    // The replica's slots come from the wire: the lent set only carries the effect bookkeeping.
    let Some(mut work) = MobSyncedWork::lend(base, cold, body) else {
        return;
    };
    let invisible = work.invisible();
    illusioner::set_invisible(m, &mut work, invisible);
}

/// `EnderMan.onSyncedDataUpdated(DATA_CREEPY)` on a client: where the stare sound plays, once stared at.
pub(in crate::game) fn stare_on_creepy(
    m: &mut Mob,
    base: &EntityBase,
    synced: MobSyncedRef<'_>,
) -> Option<[f64; 3]> {
    if m.extra.flag2 {
        enderman::stare_sound(m, base, synced)
    } else {
        None
    }
}

/// The entry index of the synced baby flag for `species`, from the generated class accessors.
fn baby_index(species: Species) -> Option<u8> {
    match species {
        Species::Piglin => Some(PiglinC::DATA_BABY_ID.index()),
        s if finalize::ageable(s) => Some(AgeableMobC::DATA_BABY_ID.index()),
        s if sunrise_sim::mobs::doors::is_zombie(s) => Some(ZombieC::DATA_BABY_ID.index()),
        Species::Zoglin => Some(ZoglinC::DATA_BABY_ID.index()),
        _ => None,
    }
}

/// A tropical fish's packed variant: pattern (size, index << 8), base colour << 16, pattern colour << 24.
fn tropical_fish(m: &mut Mob, packed: i32) {
    let (size, index) = (packed & 0xFF, (packed >> 8) & 0xFF);
    // TropicalFish.Pattern.byId: an unknown id is a kob.
    m.extra.variant = if size <= 1 && index < 6 {
        (size * 6 + index) as u8
    } else {
        0
    };
    m.extra.variant2 = ((packed >> 16) & 0xFF) as u8 & 15;
    m.extra.variant3 = ((packed >> 24) & 0xFF) as u8 & 15;
}

/// A wolf's anger end of one SetEntityData packet as the time left; `game_time` is the client level's.
pub fn apply_anger_end(m: &mut Mob, values: &[(u8, i32, Value)], game_time: i64) {
    if m.species() != Species::Wolf {
        return;
    }
    for (index, _, value) in values {
        // Wolf.DATA_ANGER_END_TIME: the angry texture while it lies ahead.
        if let (slot::WOLF_ANGER_END, Value::Long(end)) = (*index, value) {
            // fallback: a remaining time saturates, it is not a wire id
            m.extra.anger = (end - game_time).clamp(0, i64::from(i32::MAX)) as i32;
        }
    }
}

/// `Parrot.Variant.byId` of a shoulder parrot's synched id (0 is none, else the variant plus one).
fn shoulder_parrot(id: i32) -> Option<i32> {
    if id > 0 {
        by_id(ById::Clamp, id - 1, 5).map(i32::from)
    } else {
        None
    }
}

/// What another player's pose draws from beside its slots: the pose and the shoulder parrots.
fn player_poses(m: &mut Mob, values: &[(u8, i32, Value)]) {
    for (index, _, value) in values {
        match (*index, value) {
            (slot::POSE, Value::Id(pose)) => {
                if let Some(pose) = by_id(ById::Zero, *pose, 18) {
                    m.extra.synced_pose = pose;
                }
            }
            (slot::SHOULDER_PARROT_LEFT, Value::Id(v)) => {
                m.extra.shoulder_parrots[0] = shoulder_parrot(*v);
            }
            (slot::SHOULDER_PARROT_RIGHT, Value::Id(v)) => {
                m.extra.shoulder_parrots[1] = shoulder_parrot(*v);
            }
            _ => {}
        }
    }
}

use sunrise_gameplay_common::game::villager_client::villager_data;

#[cfg(feature = "client")]
impl ClientGame<'_> {
    /// SetEntityData for a mob of the server's.
    pub(in crate::game::client_side) fn remote_mob_data(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        id: i32,
        values: &[(u8, i32, Value)],
    ) {
        let Some(r) = &self.client.remote else {
            return;
        };
        // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): villagers also keep the legacy facing code.
        let sleeping_pos = values.iter().find_map(|v| match v {
            (slot::SLEEPING_POS, _, Value::OptPos(bed)) => Some(*bed),
            _ => None,
        });
        let bed = sleeping_pos.map(|bed| bed.map_or(0, |b| self.common.bed_facing(&lp.common, b)));
        let sleep_at = sleeping_pos
            .flatten()
            .and_then(|head| self.sleeping_position(lp, head));
        let professions = r.professions.clone();
        let Some(key) = self.client.replicas.key_by_wire_i32(id) else {
            return;
        };
        let Some(base) = self.client.replica_store.view().base(key).copied() else {
            return;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return;
        };
        crate::game::client_side::villager_client_client::receive(
            m,
            &base,
            values,
            &r.builtin,
            r.entity_id,
            &professions,
        );
        if is_cube_size_entry(m, values) {
            let mut edit = self.client.replica_store.edit();
            if let Some((mut live, _)) = edit.turn_view(key) {
                live.set_rotation(m.head_yaw, base.pitch);
            }
            edit.commit();
        }
        for (index, _, _) in values {
            apply_from_slots(m, *index, &self.client.replica_store, key);
        }
        apply_anger_end(m, values, self.level_data.game_time);
        if let Some(at) = sleep_at {
            // LivingEntity.onSyncedDataUpdated(SLEEPING_POS_ID): setPosToBed.
            let mut edit = self.client.replica_store.edit();
            edit.set_position(ClientOccupant(key), at);
            edit.commit();
        }
        if let Some(code) = bed
            && m.species() == Species::Villager
        {
            m.extra.ints[1] = code;
        }
        if m.species() == Species::HappyGhast
            && let Some(fact) = self.client.endpoint_facts.get_mut(key)
        {
            for (index, _, value) in values {
                if let (slot::HAPPY_GHAST_STAYS_STILL, Value::Bool(still)) = (*index, value) {
                    fact.on_still_timeout = *still;
                }
            }
        }
    }
}

/// Whether `values` carry `AbstractCubeMob.ID_SIZE`, whose update turns the body to the head (`setYRot(yHeadRot)`).
fn is_cube_size_entry(m: &Mob, values: &[(u8, i32, Value)]) -> bool {
    kind_spec(m.kind.type_key).is_some_and(|k| k.has_class(ClassId::AbstractCubeMob))
        && values
            .iter()
            .any(|(index, _, value)| *index == slot::CUBE_SIZE && matches!(value, Value::Int(_)))
}

/// A mob as a client constructs it before its data arrives: the synched defaults the server leaves out.
pub(in crate::game) fn client_defaults(m: &mut Mob) {
    // AgeableMob.getAge reads the synced baby flag as -1 or 1 on the client.
    if finalize::ageable(m.species()) && can_be_a_baby(m.species()) {
        m.extra.age = 1;
    }
    if matches!(m.species(), Species::Wolf | Species::Cat) {
        m.extra.color = tame::RED;
    }
    if m.species() == Species::Bat {
        // Bat's constructor sets resting only on the server; the data default is 0.
        bat::set_resting(m, false);
    }
    // A horse's jump strength until the server syncs its own: the type's (llamas are not ridden-jumped).
    if kind_spec(m.kind.type_key)
        .is_some_and(|k| k.has_class(ClassId::AbstractHorse) && !k.has_class(ClassId::Llama))
    {
        m.extra.vector[0] = m.kind.jump_strength;
    }
}

#[cfg(feature = "client")]
#[cfg(any(test, feature = "test-support"))]
fn fixture_mob_impl(kind: &str) -> Mob {
    use std::sync::Arc;
    use sunrise_sim::mobs::{Anim, Brain, Flags, MobType};
    let species = match kind {
        "minecraft:cow" => Species::Cow,
        "minecraft:frog" => Species::Frog,
        "minecraft:axolotl" => Species::Axolotl,
        "minecraft:dolphin" => Species::Dolphin,
        "minecraft:cod" => Species::Cod,
        "minecraft:pillager" => Species::Pillager,
        "minecraft:vindicator" => Species::Vindicator,
        "minecraft:evoker" => Species::Evoker,
        "minecraft:illusioner" => Species::Illusioner,
        "minecraft:witch" => Species::Witch,
        "minecraft:ravager" => Species::Ravager,
        "minecraft:zombie" => Species::Zombie,
        "minecraft:slime" => Species::Slime,
        "minecraft:enderman" => Species::Enderman,
        "minecraft:piglin" => Species::Piglin,
        _ => panic!("unknown fixture species"),
    };
    // Metadata needs no AI or model; the resource loader would also init process-wide item tags.
    let kind = Arc::new(MobType {
        type_key: mod_api::__private::entity_types::vanilla_key(kind)
            .unwrap_or(mod_api::__private::entity_types::MARKER),
        id: kind.into(),
        species,
        width: 0.6,
        height: 1.95,
        eye_height: 1.5,
        category: "monster".into(),
        max_health: 20.0,
        speed: 0.25,
        flying_speed: 0.0,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        attributes: Arc::default(),
        item_stack_limits: Arc::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Flags::default(),
        brain: Brain::Passive,
        anim: Anim::Zombie,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    });
    Mob::new(kind, 0.0)
}

#[cfg(all(
    feature = "client",
    feature = "test-support",
    not(any(test, feature = "parity-fixtures"))
))]
pub mod tests {
    pub fn fixture_mob(kind: &str) -> super::Mob {
        super::fixture_mob_impl(kind)
    }
}

#[cfg(feature = "client")]
#[cfg(any(test, feature = "parity-fixtures"))]
pub mod tests {
    use super::*;
    use crate::game::client_side::remote_client::packets_entity::assign_replica_entry;
    use crate::game::client_side::replicas::{Client, run_on_assign};
    use sunrise_protocol::entity_data::serializer as s;
    use sunrise_sim::lan::entity::{FixtureRow, TrackFixture};
    use sunrise_sim::lan::track::DataEntry;
    use sunrise_sim::mobs::{OldLiving, mob_synced_ref};
    use sunrise_sim::store::classes_generated::{EffectId, EntityC, RaiderC, WitchC};
    use sunrise_sim::store::cold::ColdBase;
    use sunrise_sim::store::entity_store::{FamilyBody, SyncBits};
    use sunrise_sim::store::synced::SyncedEffects;

    pub fn fixture_mob(kind: &str) -> Mob {
        super::fixture_mob_impl(kind)
    }

    /// The `onSyncedDataUpdated` effects one assigned entry runs.
    #[derive(Default)]
    struct Fired(Vec<EffectId>);

    impl SyncedEffects<Client, ClientOccupant> for Fired {
        fn run_effect(&mut self, _at: ClientOccupant, effect: EffectId) {
            self.0.push(effect);
        }
    }

    /// One mob replica fed as `assign_entity_data_entry` feeds it: each entry reaches the store, then the row and its effects.
    pub struct Replica {
        pub mob: Mob,
        pub store: EntityStore<ClientOccupant>,
        pub key: EntityKey,
        /// The detached replica's own prior transform, snapped at spawn.
        pub old: OldLiving,
    }

    impl Replica {
        /// `mob` admitted at `base` with the slots its constructor defines.
        pub fn spawn(mob: Mob, mut base: EntityBase) -> Self {
            let mut store = EntityStore::<ClientOccupant>::new(
                sunrise_sim::store::level_lifetime::LevelLives::default()
                    .open(sunrise_core::LevelKey::OVERWORLD),
            );
            let (mut cold, mut body) = (ColdBase::new(), FamilyBody::for_kind(base.kind));
            MobSyncedWork::for_mob(&mob, None).install(&mob, &mut base, &mut cold, &mut body);
            let bounds = mob.bounds_at(base.position());
            let mut edit = store.edit();
            let key = edit
                .spawn_with_body(base, cold, bounds, body, true)
                .expect("a fresh store has no clash");
            edit.commit();
            let old = OldLiving {
                pos: base.position(),
                yaw: base.yaw,
                pitch: base.pitch,
                head_yaw: mob.head_yaw,
                body_yaw: mob.body_yaw,
            };
            Self {
                mob,
                store,
                key,
                old,
            }
        }

        /// `mob` admitted at the fixture base.
        pub fn new(mob: Mob) -> Self {
            let base = fixture_base(&mob);
            Self::spawn(mob, base)
        }

        pub fn base(&self) -> EntityBase {
            *self.store.base(self.key).expect("the replica's base")
        }

        pub fn synced(&self) -> MobSyncedRef<'_> {
            mob_synced_ref(&self.store, self.key).expect("the replica's slots")
        }

        pub fn set_tick_count(&mut self, ticks: u32) {
            let mut edit = self.store.edit();
            if let Some((mut live, _)) = edit.turn_view(self.key) {
                *live.tick_count_mut() = ticks;
            }
            edit.commit();
        }

        /// Assigns `values` in packet order; where the stare sound plays, when one does.
        pub fn receive(
            &mut self,
            values: &[(u8, i32, Value)],
            builtin: &Builtin,
            local_entity: i32,
        ) -> Option<[f64; 3]> {
            let kind = self.mob.kind.type_key;
            let mut stare = None;
            for entry in values {
                let slots = assign_replica_entry(&mut self.store, self.key, kind, entry)
                    .expect("an entry of the kind's layout");
                let mut fired = Fired::default();
                for slot in slots.iter().flatten() {
                    run_on_assign(&mut fired, ClientOccupant(self.key), slot);
                }
                let base = self.base();
                super::apply(
                    &mut self.mob,
                    &base,
                    std::slice::from_ref(entry),
                    builtin,
                    local_entity,
                );
                super::apply_from_slots(&mut self.mob, entry.0, &self.store, self.key);
                if fired.0.contains(&EffectId::EndermanPlayStareSound) {
                    let synced =
                        mob_synced_ref(&self.store, self.key).expect("the replica's slots");
                    stare = super::stare_on_creepy(&mut self.mob, &base, synced).or(stare);
                }
            }
            stare
        }
    }

    pub fn fixture_base(m: &Mob) -> EntityBase {
        fixture_base_at(m, sunrise_core::geometry::Vec3::ZERO)
    }

    fn fixture_base_at(m: &Mob, position: sunrise_core::geometry::Vec3) -> EntityBase {
        EntityBase::new(
            mod_api::EntityId::new(1).unwrap(),
            m.kind.type_key,
            [0; 4],
            position,
            sunrise_sim::store::base::DEFAULT_MAX_AIR,
        )
    }

    /// Sets `state`'s dirty entries (those that differ from `last`) and its non-default entries; entries are (index, serializer, value, default).
    fn set_meta(
        state: &mut FixtureRow,
        last: &mut Vec<Value>,
        entries: &[(u8, i32, Value, Value)],
    ) {
        let mut pairing = Vec::new();
        state.dirty_data.clear();
        for (at, (index, serializer, value, default)) in entries.iter().enumerate() {
            let entry = DataEntry {
                index: *index,
                serializer: *serializer,
                value: value.clone(),
            };
            if last.get(at).unwrap_or(default) != value {
                state.dirty_data.push(entry.clone());
            }
            if value != default {
                pairing.push(entry);
            }
        }
        *last = entries.iter().map(|entry| entry.2.clone()).collect();
        state.non_default = pairing;
    }

    #[test]
    fn enderman_stare_metadata_requests_one_local_sound_with_cooldown() {
        let mut mob = Replica::new(fixture_mob("minecraft:enderman"));
        let builtin = Builtin::default();
        let apply =
            |mob: &mut Replica, values: &[(u8, i32, Value)]| mob.receive(values, &builtin, 99);
        assert_eq!(
            apply(&mut mob, &[(18, s::BOOLEAN, Value::Bool(true))]),
            None
        );
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
            Some([0.0, 1.5, 0.0])
        );
        mob.set_tick_count(399);
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(false))]),
            None
        );
        mob.set_tick_count(400);
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
            Some([0.0, 1.5, 0.0])
        );
        mob.set_tick_count(800);
        // Entity.DATA_SILENT (4).
        assert_eq!(apply(&mut mob, &[(4, s::BOOLEAN, Value::Bool(true))]), None);
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(false))]),
            None
        );
        assert_eq!(
            apply(&mut mob, &[(4, s::BOOLEAN, Value::Bool(false))]),
            None
        );
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
            None
        );
        mob.set_tick_count(1200);
        // Entries are assigned in packet order: a clear of creepy still sees the previous stared-at flag.
        assert!(
            apply(
                &mut mob,
                &[
                    (17, s::BOOLEAN, Value::Bool(false)),
                    (18, s::BOOLEAN, Value::Bool(false)),
                ]
            )
            .is_some()
        );
        assert_eq!(
            apply(&mut mob, &[(17, s::BOOLEAN, Value::Bool(true))]),
            None
        );
    }

    #[test]
    fn air_and_frozen_metadata_reach_the_client() {
        for kind in ["cow", "cod", "dolphin", "axolotl"] {
            let mut mob = fixture_mob(&format!("minecraft:{kind}"));
            super::client_defaults(&mut mob);
            let max = match kind {
                "axolotl" => 6000,
                "dolphin" => 4800,
                _ => 300,
            };
            let mut mob = Replica::new(mob);
            assert_eq!(mob.synced().air(), max, "initial air: {kind}");
            for (air, frozen) in [(100, -3), (-20, 140), (max, 0)] {
                let _ = mob.receive(
                    &[
                        (1, s::INT, Value::Int(air)),
                        (7, s::INT, Value::Int(frozen)),
                    ],
                    &Builtin::default(),
                    99,
                );
                let synced = mob.synced();
                assert_eq!(
                    (synced.air(), synced.ticks_frozen()),
                    (air, frozen),
                    "{kind}"
                );
            }
        }
    }

    /// One scheduled tracker tick, with entity 99's client watching when `joined`: the packets it was sent.
    fn tick_trace_viewer(
        level: &mut sunrise_sim::lan::entity::Entities,
        keys: &[sunrise_sim::lan::entity::RowKey],
        fx: &mut TrackFixture,
        chunks: &sunrise_sim::fast_hash::FxHashSet<(i32, i32)>, // LOOKUP
        tracker: &mut sunrise_sim::lan::entity::Tracker,
        joined: bool,
    ) -> Vec<sunrise_sim::lan::Body> {
        let mut packets = Vec::new();
        let mut viewer = [sunrise_sim::lan::entity::Viewer {
            entity_id: 99,
            spectator: false,
            permission: 0,
            sunrise: true,
            general_entity: true,
            attachment_sender: None,
            moved: true,
            position: [0.0; 3],
            view_distance: 10,
            chunks,
            sources: None,
            far: &[],
            tracker,
            out: &mut packets,
        }];
        let viewers: &mut [_] = if joined { &mut viewer } else { &mut [] };
        level.tick(keys, fx, viewers, None, |_, _| Some(100));
        packets
    }

    // ChunkMap.addEntity while the data is still default, so each trace follows an already-tracked entity.
    fn admit_unchanged(
        level: &mut sunrise_sim::lan::entity::Entities,
        keys: &[sunrise_sim::lan::entity::RowKey],
        fx: &mut TrackFixture,
    ) {
        level.pair_after_tick(
            keys,
            fx,
            &sunrise_mod_runtime::attachments::SharedCodecContext::empty(),
            &mut [],
            None,
            |_, _| Some(100),
        );
    }

    fn air_trace(kind: &str, sequence: &[(i32, i32)]) -> Vec<String> {
        air_trace_joining(kind, sequence, 0)
    }

    /// [`air_trace`] with the viewer away for the first `joins` steps, whose changes go out to nobody.
    fn air_trace_joining(kind: &str, sequence: &[(i32, i32)], joins: usize) -> Vec<String> {
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::entity::{Entities, Tracker};
        let name = format!("minecraft:{kind}");
        let server = fixture_mob(&name);
        let mut client = fixture_mob(&name);
        super::client_defaults(&mut client);
        let mut client = Replica::new(client);
        let mut level = Entities::default();
        let mut tracker = Tracker::default();
        let chunks = [(0, 0)].into_iter().collect();
        let mut fx = TrackFixture::new().with(FixtureRow::new(1, 1, server.kind.type_key));
        let keys = fx.keys();
        admit_unchanged(&mut level, &keys, &mut fx);
        let mut last = Vec::new();
        let mut trace = Vec::new();
        for (step, &(air, frozen)) in sequence.iter().enumerate() {
            let state = fx.get_mut(1).expect("the fixture row");
            state.sync = SyncBits::NEEDS;
            set_meta(
                state,
                &mut last,
                &[
                    (
                        EntityC::DATA_TICKS_FROZEN.index(),
                        s::INT,
                        Value::Int(frozen),
                        Value::Int(0),
                    ),
                    (
                        EntityC::DATA_AIR_SUPPLY_ID.index(),
                        s::INT,
                        Value::Int(air),
                        Value::Int(server.max_air_supply()),
                    ),
                ],
            );
            let joined = step >= joins;
            let packets =
                tick_trace_viewer(&mut level, &keys, &mut fx, &chunks, &mut tracker, joined);
            let mut sent = Vec::new();
            for body in packets {
                let mut reader = Reader::new(&body);
                let id = reader.varint().unwrap();
                if let Ok(Clientbound::SetEntityData(data)) = Clientbound::decode(id, reader.rest())
                {
                    for (index, serializer, value) in &data.values {
                        if matches!(*index, 1 | 7) {
                            assert_eq!(*serializer, s::INT);
                            let Value::Int(value) = value else {
                                panic!("integer metadata");
                            };
                            sent.push((*index, *value));
                        }
                    }
                    let _ = client.receive(&data.values, &Builtin::default(), 99);
                }
            }
            sent.sort_unstable_by_key(|v| v.0);
            let sent = if sent.is_empty() {
                "-".into()
            } else {
                sent.iter()
                    .map(|(index, value)| format!("{index}={value}"))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let synced = client.synced();
            if joined {
                trace.push(format!("{sent}:{},{}", synced.air(), synced.ticks_frozen()));
            }
        }
        trace
    }

    #[test]
    fn air_and_frozen_cross_the_tracker_and_wire() {
        for (kind, max) in [
            ("cow", 300),
            ("cod", 300),
            ("dolphin", 4800),
            ("axolotl", 6000),
        ] {
            let sequence = [(max, 0), (100, -3), (100, -3), (max, 0), (max, 0)];
            assert_eq!(
                air_trace(kind, &sequence),
                vec![
                    format!("-:{max},0"),
                    "1=100,7=-3:100,-3".into(),
                    "-:100,-3".into(),
                    format!("1={max},7=0:{max},0"),
                    format!("-:{max},0")
                ],
                "{kind}"
            );
            assert_eq!(
                air_trace(kind, &[(100, -3)]),
                vec!["1=100,7=-3:100,-3"],
                "joining while changed: {kind}"
            );
            assert_eq!(
                air_trace_joining(kind, &[(100, -3), (100, -3)], 1),
                vec!["1=100,7=-3:100,-3"],
                "joining after the change went out: {kind}"
            );
        }
    }

    #[test]
    #[ignore = "run by tools/test_mob_air_parity.py"]
    fn mob_air_parity_fixture() {
        run_mob_air_parity_fixture();
    }

    pub(in crate::game::client_side) fn run_mob_air_parity_fixture() {
        use std::io::Write;
        let input =
            std::fs::read_to_string(std::env::var("SUNRISE_MOB_AIR_INPUT").unwrap()).unwrap();
        let mut output =
            std::fs::File::create(std::env::var("SUNRISE_MOB_AIR_OUTPUT").unwrap()).unwrap();
        for line in input.lines() {
            // java-string: harness fixture rows the parity driver writes, not vanilla text
            let mut fields = line.split_whitespace();
            let kind = fields.next().unwrap();
            let sequence: Vec<_> = fields
                .map(|pair| {
                    let (air, frozen) = pair.split_once(',').unwrap();
                    (air.parse().unwrap(), frozen.parse().unwrap())
                })
                .collect();
            writeln!(output, "{}", air_trace(kind, &sequence).join(" ")).unwrap();
        }
    }

    #[test]
    fn raider_celebration_follows_metadata_and_clears() {
        use sunrise_sim::mobs::raider;
        for kind in [
            "pillager",
            "vindicator",
            "evoker",
            "illusioner",
            "witch",
            "ravager",
        ] {
            let mut m = fixture_mob(&format!("minecraft:{kind}"));
            let base = fixture_base(&m);
            for on in [true, false, true, false] {
                super::apply(
                    &mut m,
                    &base,
                    &[(16, s::BOOLEAN, Value::Bool(on))],
                    &Builtin::default(),
                    99,
                );
                assert_eq!(
                    raider::state(&m).is_some_and(|state| state.celebrating),
                    on,
                    "{kind}"
                );
            }
        }
        for kind in ["zombie", "cow"] {
            let mut m = fixture_mob(&format!("minecraft:{kind}"));
            let base = fixture_base(&m);
            super::apply(
                &mut m,
                &base,
                &[(16, s::BOOLEAN, Value::Bool(true))],
                &Builtin::default(),
                99,
            );
            assert!(raider::state(&m).is_none(), "{kind} is not a raider");
        }
    }

    fn celebration_trace(kind: &str, sequence: &[bool]) -> Vec<(Vec<bool>, bool)> {
        celebration_trace_joining(kind, sequence, 0)
    }

    fn celebration_trace_joining(
        kind: &str,
        sequence: &[bool],
        joins: usize,
    ) -> Vec<(Vec<bool>, bool)> {
        use sunrise_sim::mobs::raider;
        raider_flag_trace(
            kind,
            RaiderC::IS_CELEBRATING.index(),
            |m, on| raider::state_mut(m).celebrating = on,
            |m| raider::state(m).is_some_and(|state| state.celebrating),
            sequence,
            joins,
        )
    }

    /// A raider's boolean at `index`, set on the host by `set` for each step of `sequence`,
    /// sent through the tracker and the wire to a client copy: per step,
    /// what went out at `index` and what the client then reads (`read`).
    fn raider_flag_trace(
        kind: &str,
        index: u8,
        set: impl Fn(&mut Mob, bool),
        read: impl Fn(&Mob) -> bool,
        sequence: &[bool],
        joins: usize,
    ) -> Vec<(Vec<bool>, bool)> {
        use sunrise_protocol::{buf::Reader, packets::play::Clientbound};
        use sunrise_sim::lan::entity::{Entities, Tracker};
        let name = format!("minecraft:{kind}");
        let mut server = fixture_mob(&name);
        let mut client = fixture_mob(&name);
        let client_base = fixture_base(&client);
        let mut level = Entities::default();
        let mut tracker = Tracker::default();
        let chunks = [(0, 0)].into_iter().collect();
        let mut fx = TrackFixture::new().with(FixtureRow::new(1, 1, server.kind.type_key));
        let keys = fx.keys();
        admit_unchanged(&mut level, &keys, &mut fx);
        let mut last = Vec::new();
        let mut trace = Vec::new();
        for (step, &on) in sequence.iter().enumerate() {
            set(&mut server, on);
            let mut entries = Vec::new();
            if raider::is_raider(server.species()) {
                entries.push((
                    RaiderC::IS_CELEBRATING.index(),
                    s::BOOLEAN,
                    Value::Bool(raider::state(&server).is_some_and(|state| state.celebrating)),
                    Value::Bool(false),
                ));
            }
            if server.species() == Species::Witch {
                entries.push((
                    WitchC::DATA_USING_ITEM.index(),
                    s::BOOLEAN,
                    Value::Bool(server.extra.flag),
                    Value::Bool(false),
                ));
            }
            let state = fx.get_mut(1).expect("the fixture row");
            state.sync = SyncBits::NEEDS;
            set_meta(state, &mut last, &entries);
            let joined = step >= joins;
            let packets =
                tick_trace_viewer(&mut level, &keys, &mut fx, &chunks, &mut tracker, joined);
            let mut sent = Vec::new();
            for body in packets {
                let mut reader = Reader::new(&body);
                let id = reader.varint().unwrap();
                if let Ok(Clientbound::SetEntityData(data)) = Clientbound::decode(id, reader.rest())
                {
                    for (at, serializer, value) in &data.values {
                        if *at == index {
                            assert_eq!(*serializer, s::BOOLEAN);
                            let Value::Bool(on) = value else {
                                panic!("boolean metadata");
                            };
                            sent.push(*on);
                        }
                    }
                    super::apply(
                        &mut client,
                        &client_base,
                        &data.values,
                        &Builtin::default(),
                        99,
                    );
                }
            }
            if joined {
                trace.push((sent, read(&client)));
            }
        }
        trace
    }

    /// Witch.DATA_USING_ITEM (17): her drink goes out on her own flag, the end
    /// of it too, and nothing repeats.
    #[test]
    fn a_witchs_drink_crosses_the_tracker_on_her_own_flag() {
        let drink = |m: &mut Mob, on: bool| {
            m.extra.flag = on;
            m.extra.using_item = if on { 32 } else { 0 };
        };
        let sequence = [false, true, true, false, true, false];
        let expected = vec![
            (vec![], false),
            (vec![true], true),
            (vec![], true),
            (vec![false], false),
            (vec![true], true),
            (vec![false], false),
        ];
        let trace = raider_flag_trace(
            "witch",
            WitchC::DATA_USING_ITEM.index(),
            drink,
            |m| m.extra.flag,
            &sequence,
            0,
        );
        assert_eq!(trace, expected);

        // A pillager's 17 is its crossbow charge, still.
        let mut pillager = fixture_mob("minecraft:pillager");
        let base = fixture_base(&pillager);
        super::apply(
            &mut pillager,
            &base,
            &[(17, s::BOOLEAN, Value::Bool(true))],
            &Builtin::default(),
            99,
        );
        assert!(pillager.extra.flag);
    }

    #[test]
    fn celebration_crosses_the_tracker_and_wire_without_sticking_or_repeating() {
        let sequence = [false, true, true, false, false, true, false];
        let expected = vec![
            (vec![], false),
            (vec![true], true),
            (vec![], true),
            (vec![false], false),
            (vec![], false),
            (vec![true], true),
            (vec![false], false),
        ];
        for kind in [
            "pillager",
            "vindicator",
            "evoker",
            "illusioner",
            "witch",
            "ravager",
        ] {
            assert_eq!(celebration_trace(kind, &sequence), expected, "{kind}");
            assert_eq!(
                celebration_trace(kind, &[true]),
                vec![(vec![true], true)],
                "joining mid-celebration: {kind}"
            );
            assert_eq!(
                celebration_trace_joining(kind, &[true, true], 1),
                vec![(vec![true], true)],
                "joining after the celebration went out: {kind}"
            );
        }
    }

    #[test]
    #[ignore = "run by tools/test_raider_celebration_parity.py"]
    fn raider_celebration_parity_fixture() {
        run_raider_celebration_parity_fixture();
    }

    pub(in crate::game::client_side) fn run_raider_celebration_parity_fixture() {
        use std::io::Write;
        let input =
            std::fs::read_to_string(std::env::var("SUNRISE_RAIDER_SYNC_INPUT").unwrap()).unwrap();
        let mut output =
            std::fs::File::create(std::env::var("SUNRISE_RAIDER_SYNC_OUTPUT").unwrap()).unwrap();
        for line in input.lines() {
            // java-string: harness fixture rows the parity driver writes, not vanilla text
            let mut fields = line.split_whitespace();
            let kind = fields.next().unwrap();
            let sequence: Vec<_> = fields
                .map(|value| match value {
                    "0" => false,
                    "1" => true,
                    _ => panic!("invalid celebration flag"),
                })
                .collect();
            let trace = celebration_trace(kind, &sequence);
            let mut parts = Vec::new();
            for (sent, state) in trace {
                let sent = if sent.is_empty() {
                    "-".into()
                } else {
                    sent.into_iter()
                        .map(|on| i32::from(on).to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                };
                parts.push(format!("{sent}:{}", i32::from(state)));
            }
            writeln!(output, "{}", parts.join(" ")).unwrap();
        }
    }

    /// A mob of the prepared resources' type `kind`, as a client spawns it
    /// (None without the resources).
    fn root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION)
    }

    /// The prepared resources' built-in registries (empty without them).
    fn builtin() -> Builtin {
        Builtin::load(&root().join("registries.json")).unwrap_or_default()
    }

    fn apply(m: &mut Mob, values: &[(u8, i32, Value)]) {
        let base = fixture_base(m);
        super::apply(m, &base, values, &builtin(), 99);
    }

    #[cfg(test)]
    fn receive(r: &mut Replica, values: &[(u8, i32, Value)]) {
        let _ = r.receive(values, &Builtin::default(), 99);
    }

    #[cfg(test)]
    fn mob(kind: &str) -> Option<Mob> {
        let types = sunrise_sim::mobs::MobTypes::load(&root()).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        let mut m = Mob::new(t, 0.0);
        client_defaults(&mut m);
        Some(m)
    }

    #[test]
    fn received_invisible_illusioner_hides_body() {
        let Some(m) = mob("minecraft:illusioner") else {
            return;
        };
        let mut m = Replica::new(m);
        receive(&mut m, &[(0, s::BYTE, Value::Byte(32))]);
        assert!(
            m.synced().invisible(),
            "a received shared flag must hide the illusioner's body"
        );
        receive(&mut m, &[(0, s::BYTE, Value::Byte(0))]);
        assert!(!m.synced().invisible());
    }

    /// #2920: a server's horse is moved by its rider's client, which jumps
    /// it by the type's jump strength (`createBaseHorseAttributes`,
    /// `createBaseChestedHorseAttributes`) until the server syncs its own.
    #[test]
    fn a_servers_horse_jumps_its_types_strength() {
        for (kind, strength) in [("horse", 0.7), ("donkey", 0.5), ("mule", 0.5)] {
            let Some(m) = mob(&format!("minecraft:{kind}")) else {
                return;
            };
            assert!(
                (m.extra.vector[0] - strength).abs() < 1e-6,
                "{kind}: {}",
                m.extra.vector[0]
            );
        }
    }

    #[test]
    fn guardian_charge_follows_target_updates_and_caps_at_its_duration() {
        use sunrise_sim::mobs::guardian::{beam, client_tick};
        for (kind, duration) in [("guardian", 80), ("elder_guardian", 60)] {
            let Some(mut m) = mob(&format!("minecraft:{kind}")) else {
                return;
            };
            assert!(beam(&m, 0.0).is_none());
            apply(
                &mut m,
                &[
                    (16, s::BOOLEAN, Value::Bool(true)),
                    (17, s::INT, Value::Int(99)),
                ],
            );
            assert!(m.extra.flag2);
            assert_eq!(m.ai.target, Some(Who::Player));
            assert_eq!(beam(&m, 0.0), Some((0.0, 0.0)));
            for _ in 0..duration + 10 {
                client_tick(&mut m);
            }
            assert_eq!(beam(&m, 0.0), Some((duration as f32, 1.0)));
            // Another player or a mob retains its network entity id.
            apply(&mut m, &[(17, s::INT, Value::Int(42))]);
            assert_eq!(m.ai.target, Some(Who::Mob(42)));
            assert_eq!(m.extra.counter2, 0);
            client_tick(&mut m);
            assert_eq!(m.extra.counter2, 1);
            apply(
                &mut m,
                &[
                    (16, s::BOOLEAN, Value::Bool(false)),
                    (17, s::INT, Value::Int(0)),
                ],
            );
            client_tick(&mut m);
            assert!(!m.extra.flag2);
            assert_eq!(m.ai.target, None);
            assert_eq!(m.extra.counter2, 0);
            assert!(beam(&m, 0.0).is_none());
        }
    }

    #[test]
    fn a_mooshroom_takes_its_type_after_the_age_lock() {
        let Some(mut m) = mob("minecraft:mooshroom") else {
            return;
        };
        // AgeableMob.AGE_LOCKED (17) is not the colour.
        apply(&mut m, &[(17, s::BOOLEAN, Value::Bool(true))]);
        assert_eq!(m.extra.variant, 0);
        // MushroomCow.DATA_TYPE (18): what MushroomCow.thunderHit changes.
        apply(&mut m, &[(18, s::INT, Value::Int(1))]);
        assert_eq!(m.extra.variant, 1);
        apply(&mut m, &[(18, s::INT, Value::Int(0))]);
        assert_eq!(m.extra.variant, 0);
    }

    #[test]
    fn a_sheep_takes_its_wool_and_a_calf_its_size() {
        let Some(m) = mob("minecraft:sheep") else {
            return;
        };
        let mut m = Replica::new(m);
        let wool = |m: &Replica| {
            let sheared = m.synced().species().and_then(|slots| slots.sheared());
            (m.mob.extra.color, sheared)
        };
        receive(&mut m, &[(18, s::BYTE, Value::Byte(14 | 16))]);
        assert_eq!(wool(&m), (14, Some(true)));
        receive(&mut m, &[(18, s::BYTE, Value::Byte(0))]);
        assert_eq!(wool(&m), (0, Some(false)));
        let mut calf = mob("minecraft:cow").unwrap();
        apply(&mut calf, &[(16, s::BOOLEAN, Value::Bool(true))]);
        assert!(calf.is_baby());
        apply(&mut calf, &[(16, s::BOOLEAN, Value::Bool(false))]);
        assert!(!calf.is_baby());
    }

    /// #6133: a server's baby happy ghast (a hatched dried ghast) and baby
    /// nautilus come with AgeableMob.DATA_BABY_ID (16) like any other animal;
    /// a parrot never is one (`Parrot.canBeABaby`).
    #[test]
    fn a_happy_ghast_and_a_nautilus_take_their_babyhood() {
        use std::{fs, sync::Arc};
        use sunrise_sim::mobs::MobTypes;

        let root = std::env::temp_dir().join(format!("sunrise-baby-flag-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("entity-types.json"),
            r#"{"minecraft:happy_ghast": {}, "minecraft:nautilus": {}, "minecraft:parrot": {}}"#,
        )
        .unwrap();
        fs::write(
            root.join("entity-models.json"),
            r#"{"minecraft:happy_ghast#main": {}, "minecraft:nautilus#main": {},
                "minecraft:parrot#main": {}}"#,
        )
        .unwrap();
        fs::write(
            root.join("attributes.json"),
            format!(
                r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
                sunrise_core::version::DATA_VERSION
            ),
        )
        .unwrap();
        let mut types = MobTypes::load(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
        for kind in ["minecraft:happy_ghast", "minecraft:nautilus"] {
            let t = Arc::new(types.types.remove(kind).unwrap());
            let mut m = Mob::new(t, 0.0);
            client_defaults(&mut m);
            assert!(!m.is_baby(), "{kind}");
            apply(&mut m, &[(16, s::BOOLEAN, Value::Bool(true))]);
            assert!(m.is_baby(), "{kind}");
            apply(&mut m, &[(16, s::BOOLEAN, Value::Bool(false))]);
            assert!(!m.is_baby(), "{kind}");
        }
        let t = Arc::new(types.types.remove("minecraft:parrot").unwrap());
        let mut parrot = Mob::new(t, 0.0);
        client_defaults(&mut parrot);
        apply(&mut parrot, &[(16, s::BOOLEAN, Value::Bool(true))]);
        assert!(!parrot.is_baby());
    }

    #[test]
    fn cube_mobs_receive_size_from_metadata() {
        for kind in ["slime", "magma_cube", "sulfur_cube"] {
            let Some(mut m) = mob(&format!("minecraft:{kind}")) else {
                return;
            };
            assert_eq!(m.extra.size, 1);
            apply(&mut m, &[(18, s::INT, Value::Int(2))]);
            assert_eq!(m.extra.size, 2);
            if kind == "sulfur_cube" {
                assert!(!m.is_baby());
            }
        }
    }

    #[test]
    fn bat_flags_select_continuous_client_clocks_without_changing_motion() {
        use serde_json::json;
        use std::{collections::HashMap, fs, sync::Arc};
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::mobs::{MobTypes, anim, keyframes::Animation};

        // Original minimal resources keep this regression runnable without vanilla data.
        let root =
            std::env::temp_dir().join(format!("sunrise-bat-animation-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("entity-types.json"), r#"{"minecraft:bat": {}}"#).unwrap();
        fs::write(
            root.join("entity-models.json"),
            r#"{"minecraft:bat#main": {"children": {"right_wing": {}, "head": {}}}}"#,
        )
        .unwrap();
        fs::write(
            root.join("attributes.json"),
            format!(
                r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
                sunrise_core::version::DATA_VERSION
            ),
        )
        .unwrap();
        let mut types = MobTypes::load(&root).unwrap();
        let models = sunrise_client::mobs_render::ClientMobModels::load(&root).unwrap();
        fs::remove_dir_all(root).unwrap();
        let position = Vec3::new(1.0, 2.25, 3.0);
        let velocity = Vec3::new(0.2, 0.3, 0.4);
        let mut m = Mob::new(Arc::new(types.types.remove("minecraft:bat").unwrap()), 0.0);
        assert!(bat::resting(&m));
        client_defaults(&mut m);
        assert!(!bat::resting(&m));
        let mut base = fixture_base_at(&m, position);
        base.velocity = velocity;
        let mut r = Replica::spawn(m, base);
        r.set_tick_count(1);
        let base = r.base();
        bat::setup_animation_states(&mut r.mob, &base);
        r.set_tick_count(4);
        receive(&mut r, &[(16, s::BYTE, Value::Byte(2))]);
        let base = r.base();
        bat::setup_animation_states(&mut r.mob, &base);
        assert_eq!(r.mob.anim.states[0].started, Some(1.0));

        let curve = Animation::parse(&json!({"length": 1, "looping": true,
            "bones": {"right_wing": [{"target": "rotation", "keyframes":
                [[0,[0,0,0],[0,0,0],"linear"],[1,[0,1,0],[0,1,0],"linear"]]}]}}));
        let animations = HashMap::from([("BatAnimation.BAT_FLYING".into(), curve)]);
        let wing = |r: &Replica, partial: f32| {
            let (m, base, synced) = (&r.mob, r.base(), r.synced());
            let mut poses = anim::Poses::new(models.model(&m.kind.id).unwrap());
            anim::setup(
                m,
                &base,
                synced,
                &anim::state(m, &base, synced, None, false, partial, r.old),
                &mut poses,
                &animations,
            );
            poses.get("right_wing")[4]
        };
        assert!(wing(&r, 0.5) > wing(&r, 0.0));

        r.set_tick_count(5);
        receive(&mut r, &[(16, s::BYTE, Value::Byte(3))]);
        let base = r.base();
        bat::setup_animation_states(&mut r.mob, &base);
        assert!(bat::resting(&r.mob));
        assert_eq!(r.mob.anim.states[0].started, None);
        assert_eq!(r.mob.anim.states[1].started, Some(5.0));
        r.set_tick_count(7);
        receive(&mut r, &[(16, s::BYTE, Value::Byte(0))]);
        let base = r.base();
        bat::setup_animation_states(&mut r.mob, &base);
        assert_eq!(r.mob.anim.states[0].started, Some(7.0));
        assert_eq!(r.mob.anim.states[1].started, None);
        let base = r.base();
        assert_eq!((base.position(), base.velocity), (position, velocity));
    }

    #[test]
    fn a_wolf_takes_its_owner_flags_and_collar() {
        let Some(mut m) = mob("minecraft:wolf") else {
            return;
        };
        assert_eq!(m.extra.color, tame::RED);
        apply(
            &mut m,
            &[
                (18, s::BYTE, Value::Byte(4 | 1)),
                (21, s::INT, Value::Int(11)),
            ],
        );
        assert!(m.extra.tame && m.extra.sitting_pose);
        assert_eq!(m.extra.color, 11);
    }

    /// Wolf.DATA_INTERESTED_ID: the begging flag reaches the client, whose
    /// own `Wolf.tick` eases `interestedAngle` toward it (0.4 of the way a
    /// tick), and `getHeadRollAngle` tilts the head by it.
    #[test]
    fn a_wolf_tilts_its_head_while_the_server_says_it_begs() {
        use sunrise_sim::mobs::sync::client_tick;
        let Some(m) = mob("minecraft:wolf") else {
            return;
        };
        let mut r = Replica::new(m);
        let tick = |r: &mut Replica| {
            let base = r.base();
            let synced = mob_synced_ref(&r.store, r.key).expect("the replica's slots");
            client_tick(&mut r.mob, &base, synced, r.old, 0, &mut Vec::new());
        };
        receive(&mut r, &[(20, s::BOOLEAN, Value::Bool(true))]);
        tick(&mut r);
        assert!((r.mob.anim.v[tame::INTEREST] - 0.4).abs() < 1e-6);
        assert_eq!(r.mob.anim.vo[tame::INTEREST], 0.0);
        tick(&mut r);
        assert!((r.mob.anim.v[tame::INTEREST] - 0.64).abs() < 1e-6);
        assert!((r.mob.anim.lerp(tame::INTEREST, 0.5) - 0.52).abs() < 1e-6);
        for _ in 0..30 {
            tick(&mut r);
        }
        assert!(r.mob.anim.v[tame::INTEREST] > 0.999);
        receive(&mut r, &[(20, s::BOOLEAN, Value::Bool(false))]);
        tick(&mut r);
        assert!(r.mob.anim.v[tame::INTEREST] < 0.61);
        for _ in 0..30 {
            tick(&mut r);
        }
        assert!(r.mob.anim.v[tame::INTEREST] < 0.001);
    }

    #[test]
    fn synced_flames_do_not_set_the_mob_fire_countdown() {
        let mut m = Replica::new(fixture_mob("minecraft:slime"));
        let _ = m.receive(
            &[
                (0, s::BYTE, Value::Byte(1)),
                (9, s::FLOAT, Value::Float(12.5)),
                (18, s::INT, Value::Int(4)),
            ],
            &Builtin::default(),
            99,
        );
        assert_eq!(
            (m.base().fire_ticks, m.synced().health(), m.mob.extra.size),
            (0, 12.5, 4)
        );
    }

    #[test]
    fn mob_flags_turn_aggression_on_and_off() {
        let Some(m) = mob("minecraft:vindicator") else {
            return;
        };
        let mut m = Replica::new(m);
        receive(&mut m, &[(15, s::BYTE, Value::Byte(4 | 2))]);
        let synced = m.synced();
        assert!(synced.aggressive() && synced.left_handed() && !synced.no_ai());
        assert!(sunrise_sim::mobs::illager::shows_item(&m.mob, m.synced()));
        receive(&mut m, &[(15, s::BYTE, Value::Byte(0))]);
        let synced = m.synced();
        assert!(!synced.aggressive() && !synced.left_handed());
        assert!(!sunrise_sim::mobs::illager::shows_item(&m.mob, m.synced()));
    }

    #[test]
    fn a_villager_takes_its_type_profession_and_level() {
        let Some(mut m) = mob("minecraft:villager") else {
            return;
        };
        let registries = builtin();
        let id = |registry: &str, name: &str| registries.get(registry)?.id(name);
        let (Some(desert), Some(farmer), Some(librarian)) = (
            id("minecraft:villager_type", "minecraft:desert"),
            id("minecraft:villager_profession", "minecraft:farmer"),
            id("minecraft:villager_profession", "minecraft:librarian"),
        ) else {
            return;
        };
        let name = |m: &Mob| {
            (
                VILLAGER_TYPES[m.extra.variant as usize],
                sunrise_sim::mobs::villager::profession_table().entries()
                    [m.extra.profession.index().unwrap_or(0) as usize]
                    .id
                    .as_str(),
                m.extra.villager_level,
            )
        };
        apply(
            &mut m,
            &[(19, s::VILLAGER_DATA, Value::Ids(vec![desert, farmer, 2]))],
        );
        assert_eq!(name(&m), ("desert", "farmer", 2));
        // A job taken later: only the profession and the level change.
        apply(
            &mut m,
            &[(19, s::VILLAGER_DATA, Value::Ids(vec![desert, librarian, 5]))],
        );
        assert_eq!(name(&m), ("desert", "librarian", 5));
        apply(
            &mut m,
            &[(
                19,
                s::VILLAGER_DATA,
                Value::Ids(vec![desert, librarian, 123456]),
            )],
        );
        assert_eq!(name(&m), ("desert", "librarian", 123456));
        // A zombie villager's data comes after Zombie's three entries.
        let mut z = mob("minecraft:zombie_villager").unwrap();
        apply(
            &mut z,
            &[(20, s::VILLAGER_DATA, Value::Ids(vec![desert, farmer, 3]))],
        );
        assert_eq!(name(&z), ("desert", "farmer", 3));
    }

    #[test]
    fn the_mob_flags_drive_the_aggressive_poses() {
        let Some(m) = mob("minecraft:skeleton") else {
            return;
        };
        let mut m = Replica::new(m);
        receive(&mut m, &[(15, s::BYTE, Value::Byte(2 | 4))]);
        let synced = m.synced();
        assert!(synced.aggressive() && synced.left_handed() && !synced.no_ai());
        receive(&mut m, &[(15, s::BYTE, Value::Byte(0))]);
        let synced = m.synced();
        assert!(!synced.aggressive() && !synced.left_handed());
    }

    #[test]
    fn the_living_flags_start_and_stop_a_mob_using_an_item() {
        let Some(m) = mob("minecraft:skeleton") else {
            return;
        };
        let mut m = Replica::new(m);
        receive(&mut m, &[(8, s::BYTE, Value::Byte(1))]);
        assert_eq!(m.mob.extra.using_item, 1);
        assert!(!m.synced().using_off_hand());
        // Using in the off hand: bit 0 for the use, bit 1 for the hand.
        receive(&mut m, &[(8, s::BYTE, Value::Byte(3))]);
        assert_eq!(m.mob.extra.using_item, 1);
        assert!(m.synced().using_off_hand());
        // LivingEntity.stopUsingItem clears bit 0 only, so the stop of an off-hand use arrives as 2.
        receive(&mut m, &[(8, s::BYTE, Value::Byte(2))]);
        assert_eq!(m.mob.extra.using_item, 0);
        assert!(m.synced().using_off_hand());
        receive(&mut m, &[(8, s::BYTE, Value::Byte(0))]);
        assert_eq!(m.mob.extra.using_item, 0);
    }

    /// LivingEntity.DATA_ARROW_COUNT_ID and DATA_STINGER_COUNT_ID of another
    /// player, which ArrowLayer and BeeStingerLayer draw, and of a mob.
    #[test]
    fn stuck_arrows_and_stingers_are_kept() {
        for kind in ["minecraft:player", "minecraft:zombie"] {
            let Some(m) = mob(kind) else {
                return;
            };
            let mut m = Replica::new(m);
            let stuck = |m: &Replica| (m.synced().arrows(), m.synced().stingers());
            receive(&mut m, &[(12, s::INT, Value::Int(4))]);
            receive(&mut m, &[(13, s::INT, Value::Int(2))]);
            assert_eq!(stuck(&m), (4, 2));
            receive(&mut m, &[(12, s::INT, Value::Int(0))]);
            assert_eq!(stuck(&m), (0, 2));
        }
    }

    #[test]
    fn a_pillager_charges_and_a_spellcaster_casts() {
        let Some(mut p) = mob("minecraft:pillager") else {
            return;
        };
        apply(&mut p, &[(17, s::BOOLEAN, Value::Bool(true))]);
        assert!(p.extra.flag);
        let mut e = mob("minecraft:evoker").unwrap();
        apply(&mut e, &[(17, s::BYTE, Value::Byte(2))]);
        assert_eq!(e.extra.variant2, 2);
    }

    #[test]
    fn a_mannequin_exists_and_takes_its_profile() {
        let Some(m) = mob("minecraft:mannequin") else {
            return;
        };
        assert_eq!(&*m.kind.id, "minecraft:mannequin");
        let mut m = Replica::new(m);
        let profile = sunrise_protocol::entity_data::Profile {
            name: Some("Gommunity".into()),
            uuid: Some(1),
            ..Default::default()
        };
        receive(
            &mut m,
            &[(17, s::RESOLVABLE_PROFILE, Value::Profile(profile.clone()))],
        );
        assert_eq!(m.synced().profile(), Some(&profile));
    }

    /// `Ocelot.DATA_TRUSTING` (after AgeableMob's two).
    #[test]
    fn an_ocelot_takes_its_trusting_flag() {
        let Some(m) = mob("minecraft:ocelot") else {
            return;
        };
        let mut m = Replica::new(m);
        let trusting = |m: &Replica| m.synced().species().and_then(|slots| slots.trusting());
        assert_eq!(trusting(&m), Some(false));
        receive(&mut m, &[(18, s::BOOLEAN, Value::Bool(true))]);
        assert_eq!(trusting(&m), Some(true));
        receive(&mut m, &[(18, s::BOOLEAN, Value::Bool(false))]);
        assert_eq!(trusting(&m), Some(false));
    }

    /// `Mannequin.DATA_IMMOVABLE` and `DATA_DESCRIPTION`: the default component is the default
    /// description, an empty one hides it, any other is the server's own.
    #[test]
    fn a_mannequin_takes_its_immovable_flag_and_description() {
        use sunrise_sim::mobs::MannequinDescription as D;
        let Some(m) = mob("minecraft:mannequin") else {
            return;
        };
        let mut m = Replica::new(m);
        assert_eq!(
            (m.synced().immovable(), m.synced().description()),
            (false, Some(D::Default))
        );
        let own = sunrise_protocol::text::literal("Guard");
        receive(
            &mut m,
            &[
                (18, s::BOOLEAN, Value::Bool(true)),
                (19, s::OPTIONAL_COMPONENT, Value::OptText(Some(own.clone()))),
            ],
        );
        assert_eq!(
            (m.synced().immovable(), m.synced().description()),
            (true, Some(D::Custom(own)))
        );
        receive(&mut m, &[(19, s::OPTIONAL_COMPONENT, Value::OptText(None))]);
        assert_eq!(m.synced().description(), Some(D::Hidden));
        let default = D::Default.component();
        receive(
            &mut m,
            &[(19, s::OPTIONAL_COMPONENT, Value::OptText(default))],
        );
        assert_eq!(m.synced().description(), Some(D::Default));
    }

    /// `LivingEntity.getDimensions`: the pose's box times `minecraft:scale` —
    /// a lobby's giant fake player is clickable on its visible body, not only
    /// on the unscaled box at its feet.
    #[test]
    fn a_scaled_fake_player_gets_a_scaled_box() {
        for kind in ["minecraft:player", "minecraft:mannequin"] {
            let Some(mut m) = mob(kind) else {
                continue;
            };
            let (w, h, e) = m.dims();
            assert!(
                (w - 0.6).abs() < 1e-6 && (h - 1.8).abs() < 1e-6 && (e - 1.62).abs() < 1e-5,
                "{kind}: {w}x{h}x{e}"
            );
            m.extra.model_scale = 4.0;
            let (w, h, e) = m.dims();
            assert!(
                (w - 2.4).abs() < 1e-6 && (h - 7.2).abs() < 1e-6 && (e - 6.48).abs() < 1e-5,
                "{kind} scaled: {w}x{h}x{e}"
            );
        }
    }

    /// Vanilla 26.3 client witness (`VanillaSulfurCubeFuseOracle`, `tools/test_sulfur_cube_fuse_parity.py`).
    #[test]
    #[ignore = "run by tools/test_sulfur_cube_fuse_parity.py"]
    fn sulfur_cube_max_fuse_sets_the_client_fuse() {
        run_sulfur_cube_max_fuse_sets_the_client_fuse();
    }

    pub(in crate::game::client_side) fn run_sulfur_cube_max_fuse_sets_the_client_fuse() {
        use sunrise_sim::mobs::sulfur_cube::{client_tick, fuse, max_fuse, primed};
        let dir = std::env::var_os("SUNRISE_SULFUR_CUBE_FUSE_WITNESS_DIR").unwrap_or_else(|| {
            panic!(
                "SUNRISE_SULFUR_CUBE_FUSE_WITNESS_DIR is unset; run tools/test_sulfur_cube_fuse_parity.py"
            )
        });
        let path = std::path::PathBuf::from(dir).join("sulfur_cube_fuse_client.txt");
        let witness = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| {
                panic!(
                    "failed to read witness {} (run tools/test_sulfur_cube_fuse_parity.py): {e}",
                    path.display()
                )
            })
            .replace("\r\n", "\n");
        let root =
            std::env::temp_dir().join(format!("sunrise-sulfur-receive-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("entity-types.json"),
            r#"{"minecraft:sulfur_cube":{"width":0.52,"height":0.52,"eye_height":0.325,"category":"monster","fire_immune":false,"attributes":{"minecraft:max_health":4.0}}}"#,
        )
        .unwrap();
        let attributes = &std::sync::Arc::new(
            sunrise_world::attributes::entity::Catalog::from_json(&serde_json::json!({
                "data_version": sunrise_world::DATA_VERSION,
                "attributes": [],
                "entities": {},
            }))
            .unwrap(),
        );
        let types = sunrise_sim::mobs::MobTypes::load_for_server(&root, attributes).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let kind = std::sync::Arc::new(types.types["minecraft:sulfur_cube"].clone());
        let mut m = None;
        let mut rows = vec![format!("# minecraft {}", sunrise_core::VANILLA_VERSION)];
        for line in witness.lines().filter(|line| !line.starts_with('#')) {
            let (op, _) = line
                .split_once(" -> ")
                .unwrap_or_else(|| panic!("bad witness row: {line}"));
            // java-string: harness witness rows, not vanilla text
            let parts: Vec<&str> = op.split_whitespace().collect();
            match parts.as_slice() {
                ["init"] => {
                    let mut mob = Mob::new(std::sync::Arc::clone(&kind), 0.0);
                    client_defaults(&mut mob);
                    m = Some(mob);
                }
                ["sync", id, "int", value] => {
                    let id: u8 = id.parse().unwrap();
                    let value: i32 = value.parse().unwrap();
                    apply(m.as_mut().unwrap(), &[(id, s::INT, Value::Int(value))]);
                }
                ["sync", id, "bool", value] => {
                    let id: u8 = id.parse().unwrap();
                    let value: bool = value.parse().unwrap();
                    apply(m.as_mut().unwrap(), &[(id, s::BOOLEAN, Value::Bool(value))]);
                }
                ["tick"] => {
                    client_tick(m.as_mut().unwrap());
                }
                _ => panic!("unknown witness op: {op}"),
            }
            let mob = m.as_ref().unwrap();
            rows.push(format!(
                "{op} -> {} {} {} {}",
                fuse(mob),
                max_fuse(mob),
                primed(mob),
                mob.extra.scratch[3] != 0,
            ));
        }
        let actual = rows.join("\n") + "\n";
        if let Some(path) = std::env::var_os("SUNRISE_SULFUR_CUBE_CLIENT_FUSE_OUTPUT") {
            std::fs::write(path, &actual).unwrap();
        }
        assert!(rows.len() > 1, "empty witness");
        assert_eq!(actual, witness);
    }

    /// `Pig.onSyncedDataUpdated` and `Strider.onSyncedDataUpdated`: a synced
    /// `DATA_BOOST_TIME` (index 18, after AgeableMob's two) calls
    /// `ItemBasedSteering.onSynced`. Boosting starts, `boostTime` is 0, and
    /// the total is the int (`boost()`'s minimum is 140). The next
    /// `tickBoost` then `boostFactor` is `1 + 1.15 * sin(boostTime / total * PI)`.
    #[test]
    fn a_synced_boost_starts_the_client_timer() {
        use std::{fs, sync::Arc};
        use sunrise_core::geometry::trig::Mth;
        use sunrise_sim::mobs::MobTypes;
        use sunrise_world::native_load_context::{
            DataLoadOrigin, LoadContext, LoadInputs, LoopSide,
        };

        let root = std::env::temp_dir().join(format!("sunrise-boost-sync-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("entity-types.json"),
            r#"{"minecraft:pig": {}, "minecraft:strider": {}}"#,
        )
        .unwrap();
        fs::write(
            root.join("entity-models.json"),
            r#"{"minecraft:pig#main": {}, "minecraft:strider#main": {}}"#,
        )
        .unwrap();
        fs::write(
            root.join("attributes.json"),
            format!(
                r#"{{"data_version": {}, "attributes": [], "entities": {{}}}}"#,
                sunrise_core::version::DATA_VERSION
            ),
        )
        .unwrap();
        let mut types = MobTypes::load(&root).unwrap();
        fs::remove_dir_all(root).unwrap();

        let context = LoadContext::new(
            DataLoadOrigin::ClientPreload,
            Arc::new(LoadInputs::new(Default::default(), Default::default())),
            [],
        )
        .loop_context(LoopSide::Client, []);

        // ItemBasedSteering: nextInt(841) + 140, and 1.15 in boostFactor.
        const TOTAL: i32 = 140;
        const FACTOR: f32 = 1.15;
        for (kind, steer) in [
            ("minecraft:pig", 0.225_f64),
            ("minecraft:strider", 0.55_f64),
        ] {
            let t = Arc::new(types.types.remove(kind).unwrap());
            let mut replica = Replica::new(Mob::new(t, 0.0));
            let mut base = replica.base();
            let m = &mut replica.mob;
            m.attrs.speed = 0.25;
            m.extra.set_saddled(true);
            m.extra.counter = 5;
            m.extra.counter2 = 3;
            // The next entry (pig variant, strider suffocating) is not the boost.
            apply(m, &[(19, s::INT, Value::Int(TOTAL))]);
            assert_eq!((m.extra.counter, m.extra.counter2), (5, 3), "{kind}");
            apply(m, &[(18, s::INT, Value::Int(TOTAL))]);
            assert_eq!(m.extra.counter, 0, "{kind}: onSynced sets boostTime to 0");
            assert_eq!(m.extra.counter2, TOTAL, "{kind}: the synced total");
            m.rider = Some(equine::Rider {
                steer: true,
                ..Default::default()
            });
            let synced = mob_synced_ref(&replica.store, replica.key).expect("the replica's slots");
            equine::ridden_step(m, &mut base, synced, &context);
            // tickBoost post-increments, then boostFactor reads boostTime 1.
            let boost = 1.0 + FACTOR * (1.0_f32 / TOTAL as f32 * std::f32::consts::PI).msin();
            let expected = (0.25_f64 * steer) as f32 * boost;
            assert_eq!(m.extra.counter, 1, "{kind}");
            assert!(
                (m.ai.speed - expected).abs() < 1.0e-5,
                "{kind}: {} != {expected}",
                m.ai.speed
            );
        }
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
#[path = "remote_mob_data/pet_pose_meta_tests.rs"]
mod pet_pose_meta_tests;
#[cfg(feature = "client")]
#[cfg(test)]
#[path = "remote_mob_data/witch_drink_meta_tests.rs"]
mod witch_drink_meta_tests;

use sunrise_gameplay_common::game::block_props::BlockPropsGameExt1 as _;
