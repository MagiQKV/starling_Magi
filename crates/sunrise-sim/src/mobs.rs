//! Mobs: entity types (dimensions and default attributes exported from vanilla), models (vanilla
//! `LayerDefinitions` baked part trees) and the `Mob` entity with vanilla's AI framework: goal and
//! target selectors with priorities and control flags (`goals`), A* pathfinding with walk, swim,
//! fly and amphibious node evaluators (`path`, `nav`), move/look/jump/body controls (`control`),
//! `LivingEntity` physics (`living`) and per-species behaviour, models, animations and sounds.
pub mod ai;
mod ai_pause;
pub mod allay;
pub mod anim;
pub mod animal_brain;
pub mod aquatic;
pub mod armadillo;
pub mod armor;
pub mod axolotl;
pub mod bat;
pub mod bee;
pub mod body_anim;
pub mod brain;
pub mod breeze;
pub mod camel;
pub mod caravan;
pub mod combat;
pub mod control;
pub mod conversion;
pub mod copper_golem;
pub mod creaking;
pub mod creaking_heart;
pub mod cube;
pub mod data;
pub mod dolphin;
pub mod doors;
pub mod drops;
pub mod enderman;
pub mod entity_sounds;
pub mod equine;
pub mod equip;
pub mod farm;
pub mod finalize;
pub mod fox;
pub mod frog;
pub mod gear;
pub mod goals;
pub mod goat;
pub mod golem;
pub mod guardian;
pub mod happy_ghast;
pub mod hostile;
mod hurt_by;
pub mod illager;
pub mod illusioner;
pub mod invulnerable;
pub mod item_break;
pub mod keyframes;
pub mod landing;
pub mod leash;
pub mod lend;
pub mod living;
pub use lend::{LendBody, LivingLend};
pub mod llama;
mod mob_slot;
pub mod mod_behaviors;
pub mod monster_brain;
pub mod nautilus;
pub mod neutral_anger;
pub use mob_slot::MobSlot;
mod push;
mod type_attributes;
pub use neutral_anger::{
    adopt_anger_end, anger_left, persistent_anger, resume_anger, settle_anger_end,
};
mod hit_attempt;
mod knockback;
pub mod nav;
pub mod nether;
pub mod panda;
pub mod parrot;
pub mod part_goals;
pub mod path;
pub mod phantom;
pub mod piglin;
pub mod player_selection;
pub mod polar_bear;
pub mod rabbit;
pub mod raider;
pub mod random_texture_choice;
pub mod ravager;
pub mod riders;
pub mod seen_grid;
pub mod sheep_dye;
pub mod shulker;
pub mod sniffer;
pub mod spawn_rules;
pub mod spawn_selection;
pub mod spawner;
pub mod spawning;
pub mod spear_use;
pub mod species;
pub mod strider;
pub mod stuck;
pub mod suffocation;
pub mod sulfur_cube;
pub mod sync;
pub mod tame;
mod target;
pub mod trader;
pub mod transport_items;
pub mod trial_spawner;
pub mod turtle;
pub mod undead;
pub mod variants;
pub mod vex;
pub mod villager;
pub mod villager_brain;
pub mod visibility;
pub use visibility::mob_visibility;
pub mod warden;
pub mod warden_brain;
pub mod witch;
pub mod wither;

#[cfg(test)]
mod equine_graze_tests;
#[cfg(test)]
mod invisible_follow_tests;
#[cfg(test)]
mod template_mob_tests;
pub mod world;
pub use world::{TargetInfo, single_player_pos, visual_clip};
pub mod zombie_villager;
/// A mob's stored active effect with its registry index resolved once at creation.
#[derive(Clone, Copy, Debug)]
pub struct StoredEffect {
    pub id: &'static str,
    pub duration: i32,
    pub amplifier: i32,
    pub registry_index: Option<usize>,
    /// `MobEffectInstance.showIcon`, kept apart from the particle flag: the saved `show_icon`.
    pub show_icon: bool,
    // Assigned only while an effect pass is suspended. Zero belongs to a new instance.
    pass_slot: usize,
}
impl PartialEq for StoredEffect {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.duration == other.duration
            && self.amplifier == other.amplifier
            && self.registry_index == other.registry_index
            && self.show_icon == other.show_icon
    }
}
impl StoredEffect {
    /// `new MobEffectInstance(effect, duration, amplifier)`: its icon shows.
    pub fn new(id: &'static str, duration: i32, amplifier: i32) -> Self {
        Self {
            id,
            duration,
            amplifier,
            registry_index: sunrise_game_data::potions::effect(id).map(|def| def.index),
            show_icon: true,
            pass_slot: 0,
        }
    }
    /// Copy a registered instance after an update or hidden-effect promotion, without resolving again.
    pub fn from_instance(id: &'static str, instance: &crate::effects::EffectInstance) -> Self {
        Self {
            id,
            duration: instance.duration,
            amplifier: instance.amplifier,
            registry_index: instance.registry_index,
            show_icon: instance.show_icon,
            pass_slot: 0,
        }
    }

    fn update_from_instance(&mut self, instance: &crate::effects::EffectInstance) {
        *self = Self {
            pass_slot: self.pass_slot,
            ..Self::from_instance(self.id, instance)
        };
    }
}

use crate::{
    blocks::BlockFacts,
    health::{DamageContainer, DamageLevel, Reduction},
    world::World,
};
pub use data::MobData;
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path, sync::Arc};
use sunrise_core::{
    geometry::{Aabb, Vec3},
    random::{LegacyRandom, RandomSource},
};
use sunrise_world::block_collision::BlockCollisionRegistry;
use sunrise_world::native_load_context::LoopContext;

/// Kept for callers of the earlier simple AI; species now select behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brain {
    Passive,
    Chicken,
    Zombie,
    Skeleton,
    Spider,
    Creeper,
}
/// Model animation family (vanilla `EntityModel.setupAnim` implementations).
pub use anim::Anim;
pub use species::Species;

mod breeding;
pub use breeding::{draws_parent_variant, orb_after_child};

mod collision_subject;
mod flags;
pub use flags::Flags;
#[cfg(test)]
mod powder_snow_move_tests;

#[derive(Clone, Debug)]
pub struct MobType {
    pub id: String,
    pub species: Species,
    pub width: f64,
    pub height: f64,
    pub eye_height: f64,
    pub category: String,
    pub max_health: f32,
    pub speed: f64,
    pub flying_speed: f64,
    pub attack_damage: f32,
    pub attack_knockback: f64,
    pub follow_range: f64,
    pub step_height: f64,
    pub armor: f32,
    pub armor_toughness: f32,
    pub knockback_resistance: f64,
    pub jump_strength: f64,
    /// Every default attribute value of the type (`entity-types.json`).
    pub attributes: Arc<HashMap<String, f64>>,
    /// Item defaults used when loading inventory-bearing mobs before a Game exists.
    pub item_stack_limits: Arc<HashMap<String, u32>>,
    /// The bounds `finalize`'s attribute record clamps to, from the catalog.
    pub attribute_bounds: finalize::AttrBounds,
    pub gravity: f64,
    /// The type's `safe_fall_distance`: the base of a mob's attribute when
    /// `attributes` has no row for it (`finalize::base_value`).
    pub safe_fall_distance: f64,
    pub fall_damage_multiplier: f64,
    pub water_efficiency: f64,
    pub water_slowdown: f32,
    /// Air speed for travelFlying mobs (ghast 0.02, phantom 0.2).
    pub air_speed: f32,
    pub baby_scale: f64,
    pub head_rot_speed: f32,
    pub max_head_x_rot: f32,
    pub max_head_y_rot: f32,
    pub ambient_interval: i32,
    pub flags: Flags,
    pub brain: Brain,
    pub anim: Anim,
    pub sounds: [&'static str; 3],
    pub sound_overrides: entity_sounds::Sounds,
    /// Animal.isFood items (resolved from the item tag).
    pub food: Arc<[String]>,
    /// TemptGoal items when they differ from the food.
    pub tempt: Arc<[String]>,
    pub passenger_attachments: Vec<[f32; 3]>,
    /// The type's key in the entity-type registry the accepted resources were loaded with
    /// (`Entity.getType`): set when the game accepts its type table, none in a table built
    /// without one.
    pub type_key: Option<mod_api::EntityTypeKey>,
}
impl MobType {
    /// `EntityType.isAllowedInPeaceful`, including a living mod type's override.
    pub fn allowed_in_peaceful(&self) -> bool {
        !self.flags.not_in_peaceful
    }

    pub fn inventory_stack_limit(&self, stack: &crate::items::ItemStack) -> u32 {
        stack
            .data()
            .and_then(|d| d.other("minecraft:max_stack_size"))
            .and_then(|t| match t {
                sunrise_core::nbt::Tag::Int(n) => u32::try_from(*n).ok(),
                _ => None,
            })
            .unwrap_or_else(|| {
                self.item_stack_limits
                    .get(stack.item.as_ref())
                    .copied()
                    .unwrap_or(64)
            })
    }

    /// The main model layer key without the namespace.
    pub fn model_key(&self) -> String {
        self.model_name().to_owned()
    }

    /// `model_key` without the copy.
    pub fn model_name(&self) -> &'static str {
        species::def(self.species).model
    }
}
/// Each type's default attribute values, parsed exactly (serde_json's
/// default float parsing can miss the nearest double by one ulp).
pub(crate) fn exact_attributes(bytes: &[u8]) -> HashMap<String, HashMap<String, f64>> {
    use serde_json::value::RawValue;
    type Raw = HashMap<String, Box<RawValue>>;
    let Ok(types) = serde_json::from_slice::<Raw>(bytes) else {
        return HashMap::new();
    };
    types
        .into_iter()
        .filter_map(|(id, t)| {
            let t: Raw = serde_json::from_str(t.get()).ok()?;
            let attrs: Raw = serde_json::from_str(t.get("attributes")?.get()).ok()?;
            let values = attrs
                .into_iter()
                .filter_map(|(k, v)| v.get().trim().parse::<f64>().ok().map(|v| (k, v)))
                .collect();
            Some((id, values))
        })
        .collect()
}

/// Vanilla and content-mod template `(id, def, row)` pairs whose `entity-types.json`
/// row is present and non-null.
pub fn species_entries(
    types: &serde_json::Map<String, Value>,
) -> Vec<(String, &'static species::Def, &Value)> {
    // A content mod's living type (its row names a vanilla `template`) is
    // its template's mob under its own id: the template's model, sounds
    // and behaviour, with the attributes its row has.
    let mod_types = types.iter().filter_map(|(id, row)| {
        let template = row["template"].as_str()?.strip_prefix("minecraft:")?;
        let def = species::ALL.iter().find(|d| d.name == template)?;
        Some((id.clone(), def))
    });
    let vanilla = species::ALL
        .iter()
        .map(|def| (format!("minecraft:{}", def.name), def));
    vanilla
        .chain(mod_types)
        .filter_map(|(id, def)| {
            let row = types.get(&id).filter(|row| !row.is_null())?;
            Some((id, def, row))
        })
        .collect()
}

pub struct MobTypes {
    pub types: HashMap<String, MobType>,
}
impl MobTypes {
    /// The types with the attribute catalog of the same resources
    /// (`attributes.json`), for a caller without the game's own.
    pub fn load(root: &Path) -> crate::Result<Self> {
        Self::load_internal(root, None, &Self::root_catalog(root)?)
    }

    /// Load portable mob types using item defaults already decoded by the resource
    /// bootstrap. This avoids decoding `items.json` a second time for Allay
    /// inventory limits.
    pub fn load_with_defaults(
        root: &Path,
        defaults: &sunrise_world::item_defaults::Defaults,
        attributes: &Arc<sunrise_world::attributes::entity::Catalog>,
    ) -> crate::Result<Self> {
        Self::load_internal(root, Some(defaults), attributes)
    }

    /// Load portable mob types for a dedicated server using the attribute catalog.
    pub fn load_for_server(
        root: &Path,
        attributes: &Arc<sunrise_world::attributes::entity::Catalog>,
    ) -> crate::Result<Self> {
        Self::load_internal(root, None, attributes)
    }

    fn root_catalog(root: &Path) -> crate::Result<Arc<sunrise_world::attributes::entity::Catalog>> {
        let json = sunrise_world::json_file::read(&root.join("attributes.json"))?;
        Ok(Arc::new(
            sunrise_world::attributes::entity::Catalog::from_json(&json)?,
        ))
    }

    /// `attributes`: the catalog whose bounds the types' mobs clamp to.
    fn load_internal(
        root: &Path,
        item_defaults: Option<&sunrise_world::item_defaults::Defaults>,
        attributes: &Arc<sunrise_world::attributes::entity::Catalog>,
    ) -> crate::Result<Self> {
        let attribute_bounds = finalize::AttrBounds::of(attributes);
        let bytes = fs::read(root.join("entity-types.json"))?;
        let types: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
        let entity_ids = crate::items::EntityTypeTags::registry_ids(&types)?;
        let exact = exact_attributes(&bytes);
        let item_tags =
            crate::items::load_tags(root, "item", &sunrise_world::loot::PackOverlay::NONE)
                .unwrap_or_default();
        let tag = |name: &str| -> Arc<[String]> {
            let mut v: Vec<String> = item_tags
                .get(&format!("minecraft:{name}"))
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            v.sort();
            v.into()
        };
        // The Allay's InventoryCarrier loading needs item limits before a
        // Game exists. Other mob-only resource sets need no item data.
        let item_stack_limits: Arc<HashMap<String, u32>> = if types.get("minecraft:allay").is_some()
        {
            match item_defaults {
                Some(items) => Arc::new(
                    items
                        .iter()
                        .map(|(id, components)| {
                            (
                                id.clone(),
                                components["minecraft:max_stack_size"]
                                    .as_u64()
                                    .unwrap_or(64) as u32,
                            )
                        })
                        .collect(),
                ),
                None => {
                    let items: HashMap<String, Value> =
                        serde_json::from_slice(&fs::read(root.join("items.json"))?)?;
                    Arc::new(
                        items
                            .into_iter()
                            .map(|(id, components)| {
                                (
                                    id,
                                    components["minecraft:max_stack_size"]
                                        .as_u64()
                                        .unwrap_or(64) as u32,
                                )
                            })
                            .collect(),
                    )
                }
            }
        } else {
            Arc::new(HashMap::new())
        };
        let mut out = HashMap::new();
        for (id, def, t) in species_entries(&types) {
            let defaults = exact.get(&id).cloned().unwrap_or_default();
            let fields = MobType::catalog_fields(&defaults, attributes);
            let category = t["category"].as_str().unwrap_or("creature").to_owned();
            let mut flags = def.flags(t["fire_immune"].as_bool().unwrap_or(false));
            if let Some(allowed) = t["allowed_in_peaceful"].as_bool() {
                flags.not_in_peaceful = !allowed;
            }
            flags.entity_tag_slot = entity_ids.binary_search(&id).ok();
            let passenger_attachments =
                riders::parse_passenger_attachments(&t["passenger_attachments"]);
            let sound_overrides = entity_sounds::Sounds::load(&id, t)?;
            out.insert(
                id.clone(),
                MobType {
                    species: def.species,
                    item_stack_limits: item_stack_limits.clone(),
                    attribute_bounds: attribute_bounds.with_defaults(&defaults),
                    width: t["width"].as_f64().unwrap_or(0.6),
                    height: t["height"].as_f64().unwrap_or(1.8),
                    eye_height: t["eye_height"].as_f64().unwrap_or(1.6),
                    max_health: fields.max_health,
                    speed: fields.speed,
                    flying_speed: fields.flying_speed,
                    attack_damage: fields.attack_damage,
                    attack_knockback: fields.attack_knockback,
                    follow_range: fields.follow_range,
                    step_height: fields.step_height,
                    armor: fields.armor,
                    armor_toughness: fields.armor_toughness,
                    knockback_resistance: fields.knockback_resistance,
                    jump_strength: fields.jump_strength,
                    attributes: Arc::new(defaults.clone()),
                    gravity: fields.gravity,
                    safe_fall_distance: fields.safe_fall_distance,
                    fall_damage_multiplier: fields.fall_damage_multiplier,
                    water_efficiency: fields.water_efficiency,
                    water_slowdown: def.water_slowdown(),
                    air_speed: def.air_speed(),
                    baby_scale: def.baby_scale(),
                    head_rot_speed: def.head_rot_speed(),
                    max_head_x_rot: def.max_head_x_rot(),
                    max_head_y_rot: def.max_head_y_rot(),
                    ambient_interval: sound_overrides
                        .ambient_interval
                        .unwrap_or_else(|| def.ambient_interval()),
                    flags,
                    brain: def.brain(),
                    anim: def.anim,
                    sounds: def.sounds,
                    sound_overrides,
                    food: def.food_tag().map_or_else(|| Arc::from(Vec::new()), tag),
                    tempt: def
                        .tempt_tag()
                        .or(def.food_tag())
                        .map_or_else(|| Arc::from(Vec::new()), tag),
                    passenger_attachments,
                    type_key: None,
                    category,
                    id,
                },
            );
        }
        Ok(Self { types: out })
    }
}
/// The damage data types, re-exported from the crate both the damage rules and the
/// simulation meet in, so `crate::mobs::Damage` and friends keep resolving here.
pub use sunrise_entity_data::damage::{Damage, DamageKind, NamedDamage};
pub use sunrise_game_data::who::Who;

/// `damage` with the species of the mob that caused it, recorded as its portable id.
pub(crate) fn with_species(mut damage: Damage, species: Species) -> Damage {
    damage.attacker_species = Some(crate::mobs::species::vanilla_id(species));
    damage
}

/// `source.getEntity()` of a blow, as `SulfurCube.knockback` reads it: `getEyePosition()`,
/// `getLookAngle()` and `position()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    pub eye: [f64; 3],
    pub look: [f64; 3],
    pub feet: [f64; 3],
}
/// Per-mob attribute base values (the type's defaults unless changed).
#[derive(Clone, Copy, Debug)]
pub struct Attrs {
    pub speed: f64,
    pub attack_damage: f32,
    /// `Attributes.ATTACK_KNOCKBACK`: what a melee hit adds to its push (half of it).
    pub attack_knockback: f64,
    pub max_health: f32,
    pub follow_range: f64,
    pub knockback_resistance: f64,
    pub spawn_reinforcements: f64,
    pub jump_strength: f64,
}
/// `minecraft:wolf_armor`'s maximum damage.
pub const WOLF_ARMOR_DURABILITY: i32 = 64;
/// Species-specific persistent state (variants, colours, taming, ageing...).
#[derive(Clone, Debug, Default)]
pub struct Extra {
    pub client_side: bool, // `Level.isClientSide`: a client copy, which `Entity.hurt` leaves alone.
    /// Saved fish/axolotl bucket flag; tadpoles save a constant true value.
    pub from_bucket: bool,
    /// Tags a mod gave the mob before it joined a level (`finalize_spawn`'s
    /// `UnspawnedMobEditor`): the level keeps a joined entity's tags with its
    /// saved data, so they move there when the mob joins.
    pub spawn_tags: Vec<String>,
    /// The instances of the attributes outside `finalize`'s store (armor,
    /// toughness, a sulfur cube's archetype, every other attribute): what
    /// `/attribute` and the effects' modifiers write, shared with runtime damage.
    pub generic_attributes: Option<Box<sunrise_world::attributes::entity::EntityAttributes>>,
    /// `Mob.lootTable`: the table its death rolls instead of its type's
    /// (saved as `DeathLootTable`).
    pub death_loot_table: Option<String>,
    /// `Mob.lootTableSeed` (`DeathLootTableSeed`): 0 for none.
    pub death_table_seed: i64,
    /// `Rabbit.moreCarrotTicks`: how long it is full of carrots (saved as `MoreCarrotTicks`).
    pub more_carrot_ticks: i32,
    /// `Ocelot.DATA_TRUSTING`: it no longer runs from players.
    pub trusting: bool,
    /// `Mannequin.DATA_IMMOVABLE`: it neither moves nor falls (`isEffectiveAi` is false).
    pub immovable: bool,
    /// `Mannequin.DATA_DESCRIPTION`: the text under its name.
    pub description: MannequinDescription,
    /// `LivingEntity`'s `minecraft:scale` (`getScale`), which scales its box
    /// (`getDimensions`), eye height and model (`LivingEntityRenderState.scale`):
    /// the local player's own, and on a server every living entity's from its
    /// attribute updates; 0 is the default, 1 (`Mob::model_scale`).
    pub model_scale: f32,
    /// Players: crouching and riding (HumanoidModel's poses).
    pub crouching: bool,
    /// A player's or mannequin's synced pose (`Entity.DATA_POSE`), which
    /// sets its box (`Avatar.POSES`).
    pub avatar_pose: crate::pose::Pose,
    /// `Entity.isSprinting` (`Entity.DATA_SHARED_FLAGS_ID`'s flag 3): the dust a
    /// player raises; a cat or ocelot dashing (`Cat/Ocelot.customServerAiStep`),
    /// which `LivingEntity.setSprinting`'s speed modifier makes faster.
    pub sprinting: bool,
    pub passenger: bool,
    /// AgeableMob.age: negative while a baby (a tadpole counts up to 24000).
    pub age: i32,
    /// `AgeLocked` (tadpoles fed a slime ball... and ageable mobs).
    pub age_locked: bool,
    /// `AgeableMob.ageLockParticleTimer`: growth particles left, and the cooldown. Not saved.
    pub age_lock_particle_timer: i32,
    /// AgeableMob.forcedAge: the age fed food added, restored as the age
    /// when it reaches 0 (`ForcedAge`).
    pub forced_age: i32,
    /// AgeableMob.forcedAgeTimer: ticks of happy villager particles left.
    pub forced_age_timer: i32,
    pub in_love: i32,
    pub love_player: bool,
    /// Texture/model variant index (cat type, horse colour, rabbit type...).
    pub variant: u8,
    /// Secondary variant (horse markings, tropical fish pattern colours, panda hidden gene).
    pub variant2: u8,
    /// Villager or zombie-villager profession; no numeric mirror is stored.
    pub profession: villager::ProfessionState,
    pub variant3: u8,
    /// VillagerData.level for villagers and zombie villagers.
    pub villager_level: i32,
    /// `MushroomCow.stewEffects`: what a brown one took from a flower, given
    /// back in its next bowl of stew. `None` is vanilla's null.
    pub stew_effects: Option<Vec<(Arc<str>, i32)>>,
    /// Dye colour id (sheep wool, collars).
    pub color: u8,
    /// `Fox.DATA_TRUSTED_ID_0` and `_1`: the players a fox trusts, first free
    /// slot first, and a third replaces the second (`Fox.addTrustedEntity`).
    pub trusted: [Option<[i32; 4]>; 2],
    pub last_stare_sound: Option<u32>,
    /// `Animal.LoveCause`: the player who fed this animal into love, which a
    /// fox's breeding hands to its baby as trust (`Fox.FoxBreedGoal.breed`).
    pub love_cause: Option<[i32; 4]>,
    pub sheared: bool,
    /// `Mob.canPickUpLoot` (also lets dispensers equip it).
    pub pick_up_loot: bool,
    /// What the mob holds and wears, in each `EquipmentSlot` (`LivingEntity.equipment`):
    /// the hands, armour, body (horse and wolf armour, harnesses, carpets)
    /// and saddle, with their count, damage and components. The enchantments
    /// and trims of the hands and armour are overlaid from `gear`.
    pub equipment: sunrise_items::equipment::Equipment,
    /// `Cat.RELAX_STATE_ONE`: watching a sleeping owner before lying down.
    pub relax_one: bool,
    /// `Cat.isLyingOnTopOfSleepingPlayer` (the client's own, from `Cat.handleLieDown`).
    pub on_sleeper: bool,
    pub chested: bool,
    /// The chest contents of a donkey or mule (15 slots).
    pub items: Vec<Option<crate::items::ItemStack>>,
    /// Occupied InventoryCarrier stacks: Piglin/trader (8 slots), Pillager (5).
    pub inventory: Vec<crate::items::ItemStack>,
    /// `AbstractHorse.temper` of every equine (horses, llamas, camels).
    /// Loaded signed values are independent of the gameplay modification cap.
    pub equine_temper: i32,
    pub tame: bool,
    /// `TamableAnimal.isOrderedToSit` (the saved order), and in `sitting_pose`
    /// `isInSittingPose` (bit 1 of `DATA_FLAGS_ID`, which only a sit goal writes).
    pub sitting: bool,
    pub sitting_pose: bool,
    /// `Parrot.partyParrot` and `jukebox`: the playing jukebox it dances to.
    pub party_jukebox: Option<[i32; 3]>,
    /// The owner's UUID: a tamed animal's, or the reference a vex was loaded with.
    pub owner: Option<[i32; 4]>,
    /// `Vindicator.isJohnny`: a custom name that was ever `Johnny`, which
    /// `setCustomName` latches and nothing clears.
    pub johnny: bool,
    /// Slime/magma cube size (0 = not sized).
    pub size: i32,
    /// Sheep eat-grass / iron golem attack / ravager animation ticks.
    pub anim_ticks: i32,
    pub egg_time: i32,
    pub anger: i32,
    /// `NeutralMob.getPersistentAngerEndTime`: the absolute game time the
    /// anger ends at, -1 when the mob is calm. The save keeps it, so the
    /// anger goes on while the chunk is unloaded.
    pub anger_end: i64,
    /// Countdown and age when `anger_end` was last settled (`neutral_anger`).
    pub anger_stamp: Option<(i32, u32)>,
    /// `NeutralMob.getPersistentAngerTarget`: the entity the mob is angry
    /// at, which the save keeps with it.
    pub angry_at: Option<Who>,
    /// `IronGolem.isPlayerCreated` (`PlayerCreated`): built from blocks.
    pub player_created: bool,
    pub carried: Option<sunrise_world::registry::BlockStateId>,
    pub charged: bool,
    /// `Creeper.explosionRadius` (`ExplosionRadius`, a byte): the blast's
    /// radius, 3 unless the save or a command says otherwise; a powered
    /// creeper blows with twice it (`explodeCreeper`).
    pub explosion_radius: i8,
    pub adopted_body: Option<Arc<str>>,
    pub using_item: i32,
    pub using_off_hand: bool,
    /// `LivingEntity.recentKineticEnemies`: when the entities this mob's
    /// spear stabbed in the current use were stabbed (game time). It exists
    /// only while a kinetic weapon is in use.
    pub stabbed: Option<Vec<(Who, i64)>>,
    /// `ItemStack.getUseAnimation` of the item in use (`None` when nothing is);
    /// a player model's arm pose and `isBlocking` follow it.
    pub use_animation: sunrise_core::use_animation::UseAnimation,
    /// The `arm_pose` the items in the main and off hand declare, if any: the pose
    /// a humanoid model's arm takes holding it, in place of vanilla's.
    pub held_arm_pose: [Option<sunrise_core::arm_pose::ArmPose>; 2],
    pub fall_flying: bool,
    pub fall_fly_ticks: i32,
    /// `Entity.deltaMovementOnPreviousTick`: the velocity before this tick's
    /// move, which the elytra lean interpolates from (`getDeltaMovementLerped`).
    pub previous_velocity: Vec3,
    /// `Entity.DATA_POSE` of another player, as the server sent it.
    pub synced_pose: u8,
    /// `LivingEntity.isAutoSpinAttack` (Riptide).
    pub auto_spin_attack: bool,
    /// `LivingEntity.DATA_ARROW_COUNT_ID` and `DATA_STINGER_COUNT_ID`: the
    /// arrows and bee stingers stuck in the body (`ArrowLayer`,
    /// `BeeStingerLayer`), with the timers that pull them out.
    pub stuck: stuck::Stuck,
    /// `Player.DATA_SHOULDER_PARROT_LEFT` and `_RIGHT`: the variant of the
    /// parrot on each shoulder (`ParrotOnShoulderLayer`).
    pub shoulder_parrots: [Option<i32>; 2],
    pub main_hand_left: bool,
    /// The skin layers a player hides (`PlayerModelPart` bits, set to
    /// `Avatar.DATA_PLAYER_MODE_CUSTOMISATION` inverted); 0 shows all.
    pub hidden_model_parts: u8,
    /// `AvatarRenderState.isSpectator`: a player in spectator mode shows only its head.
    pub spectator: bool,
    pub elytra: ElytraAnimation,
    pub swim: SwimAnimation,
    /// `ClientAvatarState` of a player: the cloak, bob and walked distance its cape swings with.
    pub avatar: sunrise_level::camera_math::AvatarBob,
    /// The arm the current swing moves (`currentSwing.hand().asArm`): `Some(true)`
    /// for the right arm.
    pub swing_right_arm: Option<bool>,
    /// The current swing is a STAB (`SwingAnimationType` 2): a spear's jab.
    pub swing_stab: bool,
    pub flag: bool,
    pub flag2: bool,
    /// `Bat.DATA_ID_FLAGS` without bit 0 (resting, which is `flag`): bits only
    /// a save or summon sets, which `Bat.setResting` leaves alone and the bat
    /// saves back.
    pub bat_flags: u8,
    /// `AbstractHorse`'s `Bred` save flag: nothing sets it at runtime (no
    /// vanilla code calls `setBred` outside `readAdditionalSaveData`), so only
    /// a save or `/summon` gives it, and `followMommy` reads it.
    pub bred: bool,
    /// `Hoglin`'s `CannotBeHunted` save flag: a bastion's own hoglins have it,
    /// so its piglins leave them alone (`Hoglin.canBeHunted`).
    pub cannot_be_hunted: bool,
    /// `AbstractHorse.allowStandSliding`: the rider's jump sets it, and a
    /// horse still rearing then goes on with the rider's keys until the rear
    /// ends (`tick` clears it).
    pub stand_sliding: bool,
    /// Species scratch values (the wither's head targets and clocks, a ghast's power).
    pub ints: [i32; 6],
    /// `PhantomMoveControl.speed`: the phantom's own flight speed (0.1 at
    /// first), apart from the movement speed attribute, which an effect's
    /// modifier changes.
    pub phantom_move_speed: f32,
    pub counter: i32,
    /// Nautilus ATTACK_TARGET_COOLDOWN saved slot: None is absent,
    /// Some(MAX) is permanent, otherwise the remaining lifetime. The value is `counter`.
    pub nautilus_attack_cooldown_ttl: Option<i64>,
    pub counter2: i32,
    pub home: Option<[i32; 3]>,
    /// A copper golem's `openedChestPos`.
    pub opened_chest: Option<[i32; 3]>,
    pub point: Option<[f64; 3]>,
    /// `NEAREST_REPELLENT`: the nearest repelling block a hoglin or piglin
    /// sensed, looked up every 20 ticks.
    pub repellent: Option<[i32; 3]>,
    pub vector: [f64; 3],
    /// Active status effects: (effect id, ticks left, amplifier).
    pub effects: Vec<StoredEffect>,
    // Structural edits invalidate LivingEntity.tickEffects even if a callback
    // subsequently undoes them before returning.
    effects_revision: u64,
    /// Hidden effect instances behind an active effect, keyed by effect id.
    pub effect_chains: Vec<crate::effects::EffectInstance>,
    /// The effects above given with `hideParticles`: no swirls for them.
    pub hidden_effects: Vec<&'static str>,
    /// The effects above that are ambient (`MobEffectInstance.isAmbient`: a beacon's), whose swirls
    /// are faint.
    pub ambient_effects: Vec<&'static str>,
    /// `LivingEntity.DATA_EFFECT_PARTICLES` and `DATA_EFFECT_AMBIENCE_ID` as a
    /// server gave them: the swirls around it, and whether they are all faint.
    pub effect_particles: Vec<sunrise_level::particle_options::ParticleOptions>,
    pub effect_ambient: bool,
    /// The swirls of `effects` as the native mods left them
    /// (`effect_particle_modification`), sent while one listens.
    pub modified_effect_particles: Option<crate::effects::ModifiedEffectParticles>,
    /// An invisible illusioner's mirror images.
    pub illusions: Option<illusioner::Illusions>,
    /// A villager's claimed bed head and meeting bell.
    pub bed: Option<[i32; 3]>,
    /// `LivingEntity.SLEEPING_POS_ID` synced from a server.
    pub sleeping_pos: Option<[i32; 3]>,
    /// `Player.hurtDir` received from `ClientboundHurtAnimationPacket`.
    pub hurt_dir: f32,
    /// `LivingEntity.refreshDirtyAttributes`: clamp health to max health on next living tick.
    pub max_health_dirty: bool,
    /// Synced client-side mob effects from `UpdateMobEffect` / `RemoveMobEffect`.
    pub client_effects: crate::effects::PlayerEffects,
    /// `MobEffectInstance.BlendState` (previous, current) for client-side darkness on this mob.
    pub darkness_blend: (f32, f32),
    pub meeting: Option<[i32; 3]>,
    /// Villager and wandering trader offers and experience.
    pub trade: Option<Box<crate::merchant::Trader>>,
    /// Who holds this mob's lead, a holder not yet found after loading, and
    /// the spin the rope's torque gives it.
    pub leash: Option<leash::Holder>,
    /// Entity id of the specific leash knot instance when `leash == Some(Holder::Knot(_))`.
    pub leash_knot_id: Option<u32>,
    pub leash_pending: Option<leash::Pending>,
    /// The UUID of the player behind `Holder::Player` (host or guest).
    pub leash_player: Option<[i32; 4]>,
    pub leash_spin: f64,
    /// More species scratch values.
    pub scratch: [i32; 4],
    /// Block positions a species remembers (a sniffer's explored ground).
    pub positions: Vec<[i32; 3]>,
    /// A warden's brain, anger and vibrations.
    pub warden: Option<Box<warden::Warden>>,
    /// An allay's vibration listener and liked note block.
    pub allay: Option<Box<allay::State>>,
    /// A raider's patrol and raid state.
    pub raider: Option<Box<raider::State>>,
    /// A villager's raid activity and gossip.
    pub villager: Option<Box<villager::Ext>>,
    /// The sniffer's and the ghastling's brain.
    pub animal_brain: Option<Box<animal_brain::Brain>>,
    pub axolotl: axolotl::Animation,
    /// The mob or boat this one rides, and the mob riding it (`getVehicle`,
    /// `getFirstPassenger`).
    pub mount: Option<u32>,
    pub rider: Option<u32>,
    /// This rider's place in its vehicle's `getPassengers`, beside `Guest.vehicle_order`: the
    /// lowest goes first. Passengers that load together keep 0 and their list order.
    pub vehicle_order: i64,
    /// Where `positionRider` last seated this rider: its own vehicle
    /// attachment (`getPassengerRidingPosition(this).y` is its feet plus this)
    /// and the vehicle's box (`Mob.getAttackBoundingBox`, `getHitbox`).
    pub seat: Option<(u32, f64, Aabb)>,
    /// The living vehicle `positionRider` last seated this rider on, with
    /// its `yBodyRotO` and `yBodyRot`: a rider of a living vehicle is drawn
    /// from that body (`LivingEntityRenderer.solveBodyRot`), not its own.
    pub vehicle_body: Option<(u32, f32, f32)>,
    /// `Entity.boardingCooldown`: ticks after leaving a boat before a boat
    /// can pick this mob up again.
    pub boarding_cooldown: i32,
    /// A chicken carrying a zombie (`IsChickenJockey`).
    pub jockey: bool,
    /// A skeleton horse waiting to spring its trap, and how long it has waited.
    pub trap: bool,
    pub trap_time: i32,
    /// Enchantments on the equipment.
    pub gear: Option<Box<gear::Gear>>,
    /// `Mob.dropChances` by `EquipmentSlot` (`drops::SLOTS` order) when set
    /// explicitly; None uses the defaults of `drops::drop_chance`.
    pub drop_chances: Option<Box<[f32; 8]>>,
    /// `Mob.leftHanded`.
    pub left_handed: bool,
    /// `Wolf.DATA_VARIANT_ID`: the world's `minecraft:wolf_variant` holder
    /// (network id in the world's sync order); `None` before initialization
    /// resolves to `minecraft:pale` (or the registry's first entry).
    pub wolf_variant: Option<crate::lan::data::RegistryRef<variants::WolfVariant>>,
    /// `Wolf.DATA_SOUND_VARIANT_ID`: the world's `minecraft:wolf_sound_variant`
    /// holder; `None` before initialization resolves to `minecraft:classic`
    /// (or the registry's first entry).
    pub wolf_sound_variant: Option<crate::lan::data::RegistryRef<variants::WolfSoundVariant>>,
    /// `Cat.DATA_VARIANT_ID`: the world's `minecraft:cat_variant` holder
    /// (network id in the world's sync order); `None` before initialization
    /// resolves to `minecraft:black` (or the registry's first entry).
    pub cat_variant: Option<crate::lan::data::RegistryRef<variants::CatVariant>>,
    /// `Cat.DATA_SOUND_VARIANT_ID`: the world's `minecraft:cat_sound_variant`
    /// holder; `None` before initialization resolves to `minecraft:classic`
    /// (or the registry's first entry).
    pub cat_sound_variant: Option<crate::lan::data::RegistryRef<variants::CatSoundVariant>>,
    /// `Pig.DATA_VARIANT_ID`: the world's `minecraft:pig_variant` holder;
    /// `None` resolves to `minecraft:temperate` (or the registry's first entry).
    pub pig_variant: Option<crate::lan::data::RegistryRef<variants::PigVariant>>,
    /// `Pig.DATA_SOUND_VARIANT_ID`: the world's `minecraft:pig_sound_variant`
    /// holder; `None` resolves to `minecraft:classic` (or the first entry).
    pub pig_sound_variant: Option<crate::lan::data::RegistryRef<variants::PigSoundVariant>>,
    /// `Cow.DATA_VARIANT_ID`: the world's `minecraft:cow_variant` holder;
    /// `None` resolves to `minecraft:temperate` (or the registry's first entry).
    pub cow_variant: Option<crate::lan::data::RegistryRef<variants::CowVariant>>,
    /// `Cow.DATA_SOUND_VARIANT_ID`: the world's `minecraft:cow_sound_variant`
    /// holder; `None` resolves to `minecraft:classic` (or the first entry).
    pub cow_sound_variant: Option<crate::lan::data::RegistryRef<variants::CowSoundVariant>>,
    /// `Chicken.DATA_VARIANT_ID`: the world's `minecraft:chicken_variant` holder;
    /// `None` resolves to `minecraft:temperate` (or the registry's first entry).
    pub chicken_variant: Option<crate::lan::data::RegistryRef<variants::ChickenVariant>>,
    /// `Chicken.DATA_SOUND_VARIANT_ID`: the world's `minecraft:chicken_sound_variant`
    /// holder; `None` resolves to `minecraft:classic` (or the first entry).
    pub chicken_sound_variant: Option<crate::lan::data::RegistryRef<variants::ChickenSoundVariant>>,
    /// `Frog.DATA_VARIANT_ID`: the world's `minecraft:frog_variant` holder
    /// (network id in the world's sync order); `None` before initialization
    /// resolves to `minecraft:temperate` (or the registry's first entry).
    pub frog_variant: Option<crate::lan::data::RegistryRef<variants::FrogVariant>>,
    /// `ZombieNautilus.DATA_VARIANT_ID`: the world's `minecraft:zombie_nautilus_variant`
    /// holder; `None` before initialization resolves to `minecraft:temperate`
    /// (or the registry's first entry).
    pub zombie_nautilus_variant:
        Option<crate::lan::data::RegistryRef<variants::ZombieNautilusVariant>>,
    /// `Zombie.canBreakDoors`.
    pub can_break_doors: bool,
    /// A goat's `IsScreamingGoat` and the horns it lost (left, right).
    pub screaming: bool,
    pub lost_horns: [bool; 2],
    /// A goat's lowered head and ram behaviours.
    pub goat: goat::State,
    /// Attribute bases and permanent modifiers set by `finalizeSpawn`.
    pub attributes: Option<Box<finalize::Attributes>>,
    /// Brain memories `finalizeSpawn` sets: (memory, value, ticks to expiry).
    pub memories: Vec<(&'static str, i64, i64)>,
    /// A camel's `LAST_POSE_CHANGE_TICK`, and its game time minus age at the last tick.
    pub pose_change_tick: i64,
    pub pose_epoch: Option<i64>,
    /// Whether a camel sits (`egg_time` is then the age it sat down at).
    pub camel_sitting: bool,
    /// `Entity.DATA_POSE` as a mob of a server has it (`sync::pose_id`).
    pub pose: u8,
    /// The school leader a fish follows, and a tropical fish that swims alone.
    pub leader: Option<u32>,
    pub lone: bool,
    /// The fish that follow this one (`AbstractSchoolingFish.schoolSize` - 1).
    pub followers: i32,
    /// The entity section it is in and when it entered it (a global sequence):
    /// vanilla's entity queries list the entities of a section in the order they
    /// entered it, the sections by x, z, y.
    pub section: [i32; 3],
    pub section_seq: u64,
    /// A breeze's or creaking's brain (`monster_brain`).
    pub brain: Option<Box<monster_brain::Brain>>,
    /// A bee's nectar, anger, flower and hive state.
    pub bee: Option<Box<bee::Bee>>,
    /// An armadillo's state and scare brain.
    pub armadillo: armadillo::State,
    /// A frog's brain memories and tongue target.
    pub frog: frog::State,
    /// A panda's flags, counters and amounts.
    pub panda: Option<Box<panda::State>>,
    /// What a piglin's or hoglin's brain remembers: its avoid target, the
    /// adults its sensor sees and the activity it is in.
    pub piglin: piglin::Memories,
    /// The live attribute map (`AttributeMap`), built when an item with
    /// attribute modifiers is worn or it is read. Mob logic still reads
    /// `MobType::attributes` and `attributes` above.
    pub live: crate::living_attributes::LivingAttributes,
    /// A sulfur cube's fuse countdown and synced `MAX_FUSE`.
    pub sulfur_fuse: sulfur_cube::Fuse,
    /// Whether `live` already holds the `oxygen_bonus` instance that
    /// `LivingEntity.decreaseAirSupply` makes (`ai::make_oxygen_bonus`).
    pub oxygen_bonus_made: bool,
    /// The knockback resistance modifiers of the items it wears or holds.
    pub gear_knockback: Option<Box<GearKnockback>>,
}
/// The knockback resistance modifiers of the items a mob wears or holds, with
/// the stacks they were read from: the game reads them again only when one
/// of those stacks changes (`ItemStack.matches`).
#[derive(Clone, Debug, Default)]
pub struct GearKnockback {
    /// The hand and armor stacks, mainhand to head.
    pub worn: [Option<crate::items::ItemStack>; 6],
    pub modifiers: Vec<(f64, finalize::Op)>,
}
impl Extra {
    /// The body item id (`getItemBySlot(BODY)`).
    pub fn body_id(&self) -> Option<&str> {
        self.body_stack().map(|s| &*s.item)
    }
    /// The body stack, with its count, damage and components.
    pub fn body_stack(&self) -> Option<&crate::items::ItemStack> {
        self.equipment.get(sunrise_items::equipment::BODY)
    }
    pub fn set_body_stack(&mut self, stack: Option<crate::items::ItemStack>) {
        self.equipment.set(sunrise_items::equipment::BODY, stack);
    }
    /// Wears a plain body item of this id.
    pub fn set_body(&mut self, item: Option<Arc<str>>) {
        self.set_body_stack(item.map(|id| crate::items::ItemStack::new(&id, 1)));
    }
    /// The durability the body armour has lost.
    pub fn body_damage(&self) -> i32 {
        self.body_stack().map_or(0, |s| s.damage as i32)
    }
    pub fn set_body_damage(&mut self, damage: i32) {
        if let Some(stack) = &mut self.equipment[sunrise_items::equipment::BODY] {
            stack.damage = damage.max(0) as u32;
        }
    }
    /// `Mob.isSaddled`.
    pub fn saddled(&self) -> bool {
        self.equipment
            .get(sunrise_items::equipment::SADDLE)
            .is_some()
    }
    /// Wears or takes off a plain saddle.
    pub fn set_saddled(&mut self, saddled: bool) {
        let saddle = saddled.then(|| crate::items::ItemStack::new("minecraft:saddle", 1));
        self.equipment.set(sunrise_items::equipment::SADDLE, saddle);
    }

    /// The id of the item in `slot` (`EquipmentSlot` ordinal).
    pub fn slot_id(&self, slot: usize) -> Option<&str> {
        self.equipment.get(slot).map(|s| &*s.item)
    }
    /// The stack in `slot`, as it was kept (the `gear` enchantments and trim
    /// are not on it: `finalize::item_stack` overlays them).
    pub fn slot_stack(&self, slot: usize) -> Option<&crate::items::ItemStack> {
        self.equipment.get(slot)
    }
    pub fn set_slot_stack(&mut self, slot: usize, stack: Option<crate::items::ItemStack>) {
        self.equipment.set(slot, stack);
    }
    /// Puts one plain item of this id in `slot`.
    pub fn set_slot_id(&mut self, slot: usize, item: Option<Arc<str>>) {
        self.set_slot_stack(slot, item.map(|id| crate::items::ItemStack::new(&id, 1)));
    }
    pub fn main_hand_id(&self) -> Option<&str> {
        self.slot_id(sunrise_items::equipment::MAINHAND)
    }
    pub fn off_hand_id(&self) -> Option<&str> {
        self.slot_id(sunrise_items::equipment::OFFHAND)
    }
    pub fn head_id(&self) -> Option<&str> {
        self.slot_id(sunrise_items::equipment::HEAD)
    }
    pub fn set_main_hand(&mut self, item: Option<Arc<str>>) {
        self.set_slot_id(sunrise_items::equipment::MAINHAND, item);
    }
    pub fn set_main_hand_stack(&mut self, stack: Option<crate::items::ItemStack>) {
        self.set_slot_stack(sunrise_items::equipment::MAINHAND, stack);
    }
    pub fn main_hand_stack(&self) -> Option<&crate::items::ItemStack> {
        self.slot_stack(sunrise_items::equipment::MAINHAND)
    }
    /// `LivingEntity.swapHandItems`: the two hands trade their whole stacks,
    /// with the enchantments and trims `gear` keeps for them.
    pub fn swap_hands(&mut self) {
        use sunrise_items::equipment::{MAINHAND, OFFHAND};
        let (main, off) = (
            self.equipment[MAINHAND].take(),
            self.equipment[OFFHAND].take(),
        );
        self.equipment[MAINHAND] = off;
        self.equipment[OFFHAND] = main;
        if let Some(g) = self.gear.as_deref_mut() {
            g.slots.swap(gear::MAIN, gear::OFF);
            g.trims.swap(gear::MAIN, gear::OFF);
        }
    }
    /// Empties `slot` and returns the id of what it held.
    pub(crate) fn take_slot_id(&mut self, slot: usize) -> Option<Arc<str>> {
        self.equipment[slot].take().map(|s| s.item)
    }
}
/// How far the boxes of a set of mobs reach from their positions: the widest reach sideways, below
/// and above among them, worked out from each mob's real box ([`Mob::bounds`]: a shulker's grows
/// toward its open lid, sideways or below its position). A box query over many mobs (a vehicle's,
/// against every mob of the level) tests each mob's position against this first, and works out the
/// box only for the mobs whose position comes close.
#[derive(Clone, Copy, Debug, Default)]
pub struct BoxReach {
    half_width: f64,
    below: f64,
    height: f64,
}
impl BoxReach {
    pub fn of(mobs: &[Mob]) -> Self {
        mobs.iter().fold(Self::default(), |r, m| {
            let (b, p) = (m.bounds(), m.core.position);
            let (lo, hi) = (b.min_position(), b.max_position());
            Self {
                half_width: r
                    .half_width
                    .max(p.x - lo.x)
                    .max(hi.x - p.x)
                    .max(p.z - lo.z)
                    .max(hi.z - p.z),
                below: r.below.max(p.y - lo.y),
                height: r.height.max(hi.y - p.y),
            }
        })
    }
    /// Whether the box of `m`, one of the mobs this was worked out for, can meet `area`: a
    /// superset, the caller still tests the box.
    #[inline]
    pub fn may_meet(self, m: &Mob, area: Aabb) -> bool {
        let (lo, hi, p) = (area.min_position(), area.max_position(), m.core.position);
        p.x - self.half_width <= hi.x
            && p.x + self.half_width >= lo.x
            && p.z - self.half_width <= hi.z
            && p.z + self.half_width >= lo.z
            && p.y - self.below <= hi.y
            && p.y + self.height >= lo.y
    }
}

/// `Entity.moveDist` / `nextStep` and its last movement-emission state.
/// Non-walking position writes reset the origin without adding distance.
#[derive(Clone, Copy, Debug)]
pub struct MovementEmission {
    pub move_dist: f32,
    pub next_step: f32,
    pub last: [f64; 3],
    pub on_ground: bool,
    pub in_water: bool,
}

/// Staged `register_goals` / `register_behaviors` dispatches waiting for the
/// owning server `Game` boundary. A clone (e.g. a corpse kept for death events)
/// resets to non-authoritative with no pending work.
#[derive(Debug, Default)]
pub struct StagedMobParts {
    pub authoritative: bool,
    pub goal_generation: u64,
    pub brain_generation: u64,
    pub pending_goals: Option<u64>,
    pub pending_behaviors: Option<mod_behaviors::BehaviorTarget>,
}

impl Clone for StagedMobParts {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug)]
pub struct Mob {
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: sunrise_mod_runtime::attachments::AttachmentLifetime,
    pub core: crate::entity_core::EntityCore,
    pub kind: Arc<MobType>,
    pub previous: Vec3,
    /// Entity.yRot (movement facing).
    pub yaw: f32,
    pub previous_yaw: f32,
    pub body_yaw: f32,
    pub previous_body_yaw: f32,
    pub head_yaw: f32,
    pub previous_head_yaw: f32,
    /// Entity.xRot
    pub head_pitch: f32,
    pub previous_head_pitch: f32,
    pub ground: sunrise_world::ground_support::GroundState,
    pub vertical_collision_below: bool,
    /// `Entity.needsSync`: knocked back, pushed or jumped since its server
    /// last sent it, so the next update goes out at once.
    pub needs_sync: bool,
    /// `Entity.syncPosition`: it bounced this tick (`restituteMovementAfterCollisions`),
    /// so its tracker keeps this position as a step of the next move it sends.
    pub sync_position: bool,
    /// Footstep, splash and landing bookkeeping, retained across teleports.
    pub movement_emission: Option<MovementEmission>,
    pub health: f32,
    pub hurt_time: i32,
    /// `LivingEntity.damageCooldownTime`: 20 after a hit, counting down;
    /// while it is above 10 a weaker hit does only the difference.
    pub invulnerable: i32,
    /// `Entity.invulnerableTime` (#916): the entity-level invulnerability
    /// window, its own field — never the damage cooldown beside it
    /// (`Entity.isTemporarilyInvulnerable`), decremented by the base tick.
    pub invulnerable_time: i32,
    pub death_time: i32,
    /// `LivingEntity.currentImpulseContextResetGraceTime`: ticks left to keep
    /// the impulse context after a wind charge or mace impulse.
    pub impulse_grace_time: i32,
    pub age: u32,
    pub limb_position: f32,
    pub limb_speed: f32,
    pub previous_limb_speed: f32,
    pub swell: i32,
    pub previous_swell: i32,
    /// Creeper.maxSwell (`Fuse`): local NBT state, not synced entity data.
    pub max_swell: i32,
    pub ambient_timer: i32,
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: the next move is scaled by it.
    pub stuck_multiplier: Vec3,
    /// `Entity.pistonDeltas` and `pistonDeltasGameTime`: how far a moving
    /// block has pushed this mob this tick (0.51 at most on any axis).
    pub piston: sunrise_world::piston_movement::PistonMovement,
    pub persistent: bool,
    /// `CustomName` (plain text) and `CustomNameVisible`.
    pub custom_name: Option<String>,
    /// The styled `CustomName`, when it came from a component.
    pub custom_name_text: Option<crate::text::Text>,
    pub name_visible: bool,
    /// `Entity.DATA_SHARED_FLAGS_ID` bit 0x20: the model is hidden.
    pub invisible: bool,
    /// Effects changed and need a shared flag update on the next tick.
    pub effects_dirty: bool,
    pub random: LegacyRandom,
    pub ai: Box<ai::Ai>,
    /// Staged `register_goals` and `register_behaviors` dispatches waiting for
    /// the owning server `Game` boundary.
    pub staged_parts: StagedMobParts,
    pub extra: Extra,
    pub fluids: living::Fluids,
    /// Entity.wasEyeInWater: the eyes were in water before this tick's fluid
    /// update (`isUnderWater` reads it).
    pub was_eye_in_water: bool,
    /// `Entity.firstTick`: no splash for a mob that appears in water.
    pub first_tick: bool,
    pub no_gravity: bool,
    /// `Entity.noPhysics`: its moves pass through blocks. No save writes it
    /// (`Entity.saveWithoutId` omits it) and no mob tick rewrites it except a
    /// vex, which sets it only for the length of its own tick.
    pub no_physics: bool,
    /// The block under the mob's feet by name (`minecraft:grass_block`), kept for the
    /// packs' random-model rules (`rule_index`); `None` without rules or off the ground.
    pub standing_on: Option<String>,
    /// `NoAI`: no goals and no movement.
    pub no_ai: bool,
    /// `Silent`.
    pub silent: bool,
    /// `Invulnerable`: immune to damage (but not to `/kill`).
    pub invulnerable_flag: bool,
    /// The entity that causes the blow being dealt (`source.getEntity()`): its eye, view
    /// direction and feet, which `SulfurCube.knockback` turns the launch by. Set by whoever deals
    /// the blow (`Game::attacker_aim`) and cleared once it is dealt.
    pub attacker_aim: Option<Aim>,
    /// `DamageSource.isCreativePlayer()` of the blow being dealt: its causing entity is a
    /// player in creative mode, whose hits `Entity.isInvulnerableToBase` lets through. Set by
    /// whoever deals the blow (`Game::hurt_by_player`) and cleared once it is dealt.
    pub creative_attacker: bool,
    /// The horizontal motion `(x, z)` of the projectile that is the direct entity of the blow
    /// being dealt (`Projectile.calculateHorizontalHurtKnockbackDirection`): the knock goes the
    /// way it was travelling. None for any other direct entity.
    pub projectile_motion: Option<[f64; 2]>,
    pub climbing: bool,
    /// `LivingEntity.onClimbable` as of the last mob tick, for `isPushable`
    /// checks made outside the mob world (minecarts, boats).
    pub on_climbable: bool,
    pub fire_ticks: i32,
    /// Unsaved fire immunity granted on this logical side.
    pub mod_fire_immune: bool,
    pub ticks_frozen: i32,
    /// `Entity.isInPowderSnow` as of the last mob tick, for the skeleton's
    /// freezing tracker read at save time.
    pub in_powder_snow: bool,
    /// `Entity.wasInPowderSnow`: `in_powder_snow` as the last tick left it,
    /// kept by `Entity.baseTick` for `Mob.isSunBurnTick`.
    pub was_in_powder_snow: bool,
    pub glowing: bool,
    pub air: i32,
    pub last_hurt: f32,
    /// The living target and this mob’s tick count at `setLastHurtMob`. Not saved.
    pub last_hurt_mob: Option<(u32, i32)>,
    /// `LivingEntity.getAbsorptionAmount`: golden hearts that soak damage before health.
    pub absorption: f32,
    /// Tenths of absorbed damage a player's hit dealt, which the attack awards as
    /// `Stats.DAMAGE_DEALT_ABSORBED` to the player whose turn it is (see [`Mob::soak_hit`]).
    pub dealt_absorbed: i32,
    pub last_damage: Option<(Damage, i64)>,
    pub accepted_hit: Option<std::sync::Arc<crate::health::AcceptedHit>>,
    /// The in-flight killing hit; its caller settles death before continuing.
    pub damage_completion: Option<crate::health::DamageCompletion>,
    protected_hurt: Option<Box<ProtectedHurt>>,
    hurt_paused: bool,
    pub death_canceled: bool,
    /// `DamageSource.getDirectEntity` of `last_damage` when [`Damage`] cannot name it (a
    /// thrown potion, an area effect cloud): its entity type.
    pub last_direct: Option<&'static str>,
    /// `LivingEntity.combatTracker`: the hits taken lately.
    pub combat: combat::Tracker,
    /// Set by `remove`: the mob disappears without dying (conversion, despawn, pickup).
    pub removed: bool,
    /// What `mob_despawn` answered for this tick, read and reset by `check_despawn`.
    pub despawn: mod_api::Despawn,
    /// Client-side animation clocks (attack swing, eating, shaking...).
    pub anim: anim::AnimState,
    /// Attribute values that differ per mob (slime size, babies, effects).
    pub attrs: Attrs,
    /// The player riding this mob and its input.
    pub rider: Option<equine::Rider>,
    /// Events raised outside a tick (hurt and death sounds of damage taken
    /// from the game), handed over with the next tick's events or drained
    /// by the game.
    pub outbox: Vec<MobEvent>,
    /// The skin texture of a player mob (`PlayerInfo.getSkin`), which
    /// replaces the type's default when its download is ready.
    pub skin: Option<String>,
    /// `PlayerSkin.model` is `SLIM`: the player model with 3-pixel arms.
    pub slim: bool,
    /// `PlayerSkin.cape`: a player's cape texture, once every download of
    /// its skin is ready.
    pub cape: Option<String>,
    /// A mannequin's `DATA_PROFILE` (ResolvableProfile): the profile's
    /// `textures` property resolves to `skin` like a player's.
    pub profile: Option<sunrise_protocol::entity_data::Profile>,
    /// The packs' random texture variants it wears (`random_textures::choose`).
    pub random_textures: random_texture_choice::RandomTextureChoice,
    /// What `entity_size` answered for its pose and vanilla size (`EntityEvent.Size`):
    /// `dims` uses it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
}
/// A mannequin's `description` and `hide_description` (`Mannequin.updateDescription`):
/// the default `entity.minecraft.mannequin.label`, none at all, or a component.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum MannequinDescription {
    #[default]
    Default,
    Hidden,
    Custom(sunrise_core::nbt::Tag),
}
impl MannequinDescription {
    /// `Mannequin.getDescription`: the component `DATA_DESCRIPTION` holds, none when hidden.
    pub fn component(&self) -> Option<sunrise_core::nbt::Tag> {
        match self {
            Self::Default => Some(sunrise_core::nbt::Tag::compound([(
                "translate",
                sunrise_core::nbt::Tag::String("entity.minecraft.mannequin.label".into()),
            )])),
            Self::Hidden => None,
            Self::Custom(tag) => Some(tag.clone()),
        }
    }
    /// `DATA_DESCRIPTION` as a client reads it.
    pub fn from_component(tag: Option<&sunrise_core::nbt::Tag>) -> Self {
        match tag {
            None => Self::Hidden,
            Some(tag) if Some(tag) == Self::Default.component().as_ref() => Self::Default,
            Some(tag) => Self::Custom(tag.clone()),
        }
    }
}
/// Whether breeding experience was drawn in the parent's tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreedExperience {
    Deferred,
    Drawn(Option<u32>),
}

/// Makes the events pushed since `start` (the effects of a break a mod may stop)
/// conditional on the game having broken one of `mob`'s blocks. Unless a listener
/// can cancel the break (`MobWorld::asks_living_destroy_block`, passed as `asks`)
/// they stay plain events: nothing is allocated.
pub(crate) fn after_break(events: &mut Vec<MobEvent>, asks: bool, mob: u32, start: usize) {
    if asks {
        let effects = events.split_off(start);
        events.push(MobEvent::IfBroke {
            mob,
            effects,
            otherwise: Vec::new(),
        });
    }
}

/// A weapon hit queued by the borrowed tick and resolved against the live victim.
#[derive(Clone, Debug)]
pub struct WeaponHit {
    pub target: Who,
    pub source: Damage,
    pub weapon: crate::items::ItemStack,
    pub amount: f32,
    pub knockback: f32,
    pub direction: [f64; 2],
    pub attack: WeaponAttack,
}

#[derive(Clone, Copy, Debug)]
pub enum WeaponAttack {
    Melee {
        effect: Option<(&'static str, i32, i32)>,
    },
    Stab {
        deals_damage: bool,
        deals_knockback: bool,
        dismounts: bool,
    },
}

/// Events a mob tick asks the game to act on.
#[derive(Clone, Debug)]
pub enum MobEvent {
    /// A player-directed event remembers the player selected at emission.
    /// `None` is the server's own player; `Some` is a guest connection.
    ForPlayer {
        conn: Option<u32>,
        event: Box<MobEvent>,
    },
    /// Squid.handleEntityEvent(19), resetting the remote tentacle cycle.
    SquidCycle {
        mob: u32,
        at: [f64; 3],
    },
    /// Rabbit entity event 1, sent only when a ground jump actually happens.
    RabbitHop {
        mob: u32,
        at: [f64; 3],
    },
    /// `LivingEntity.baseTick`'s drowning: entity event 67 for 8 `bubbles`, else that many particles.
    Drown {
        mob: u32,
        at: [f64; 3],
        bubbles: i32,
    },
    /// PowderSnowBlock.entityInside's snowflake with vanilla's sampled velocity.
    PowderSnowParticle {
        at: [f64; 3],
        velocity: [f64; 3],
    },
    /// `Mob.burnUndead` in daylight on a mob wearing something in its
    /// `sunProtectionSlot`: the item loses up to 1 durability (the game knows
    /// the item data) instead of the mob catching fire.
    SunProtectionWear {
        mob: u32,
    },
    /// `Level.broadcastEntityEvent` for a mob: guests run its
    /// `handleEntityEvent`.
    EntityEvent {
        mob: u32,
        event: i8,
        at: [f64; 3],
    },
    /// `ServerLevel.sendParticles`: drawn here and sent to the players within
    /// 32 blocks, which spread and speed the way the client does for a count
    /// (a count of 0 is one particle moving by speed times spread).
    LevelParticles {
        kind: &'static str,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    },
    /// `ServerLevel.sendParticles` of an `ItemParticleOption`: `count` crumbs of
    /// `item`, drawn in this window.
    ItemParticles {
        item: &'static str,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    },
    Sound(&'static str, [f64; 3], f32, f32),
    ProfessionWorkSound(Arc<str>, [f64; 3], f32, f32),
    /// `level.playSound(null, mob, sound, source, volume, pitch)`: a sound
    /// bound to mob `mob` (`ServerLevel.playSeededSound`'s entity overload),
    /// in vanilla's `source`, from where the mob stands.
    BoundSound {
        mob: u32,
        sound: &'static str,
        source: mod_api::SoundSource,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    },
    /// `Entity.sendBubbleColumnParticles`: a mob at the top of the bubble column
    /// block at `pos` (the splash and bubble particles over it).
    BubbleColumnParticles {
        pos: [i32; 3],
    },
    /// A `BlockParticleOption` of `state` drawn `count` times at `at`, each crumb
    /// leaving at `speed`: the dust `LivingEntity.checkFallDamage` throws up from
    /// the block a mob landed on, and the puffs `Breeze.emitGroundParticles`
    /// leaves at a breeze's feet (which it draws at rest).
    LandingDust {
        state: sunrise_world::registry::BlockStateId,
        at: [f64; 3],
        count: i32,
        speed: f64,
    },
    /// `UseBonemeal`: villager `mob`'s bone meal on the crop at `pos`
    /// (`BoneMealItem.growCrop`, then level event 1505 when it grew).
    Bonemeal {
        mob: u32,
        pos: [i32; 3],
    },
    /// `RingBell`: the villager rings the meeting-point bell
    /// (`BellBlock.attemptToRing`: the bell shakes, the sound and the game
    /// event follow).
    RingBell {
        bell: [i32; 3],
    },
    /// `ChestBlockEntity.startOpen` / `stopOpen` by a copper golem: the
    /// chest's opener count goes up or down (interaction range 3).
    ChestOpen {
        chest: [i32; 3],
        open: bool,
        /// The golem, the source of the container's game event.
        mob: u32,
    },
    /// `BeeEnterHiveGoal.start`: the bee goes into its hive (the host stores
    /// its tag with `BeehiveBlockEntity.addOccupant` and discards it).
    EnterHive {
        mob: u32,
        hive: [i32; 3],
    },
    /// `LandOnOwnersShoulderGoal`: a tame parrot touched its owner and sits
    /// on their shoulder (the host stores its tag and discards it).
    ParrotToShoulder {
        mob: u32,
    },
    /// `CopperGolem.turnToStatue`.
    BecomeStatue {
        mob: u32,
    },
    /// A copper golem took from or filled a chest slot.
    ChestSlot {
        chest: [i32; 3],
        slot: usize,
        stack: Option<crate::items::ItemStack>,
    },
    /// `InfestedMobEffect.onMobHurt`: the mob was hurt while infested and its
    /// draws (`infested_silverfish`) spawn silverfish at `at`, half its height
    /// up where it was hurt, each thrown with its velocity.
    Infested {
        at: [f64; 3],
        velocities: Vec<Vec3>,
    },
    /// `LivingEntity.hurtArmor` (`doHurtEquipment`): a hit that landed on a mob
    /// wearing body armour (a horse's) leaves the piece owing
    /// `max(1, damage / 4)` durability. The host applies it: it is the one
    /// that knows the item's maximum, whether it wears when hurt at all and
    /// whether a fire hit leaves it alone (`ItemStack.canBeHurtBy`).
    ArmorHurt {
        mob: u32,
        amount: f32,
        source: crate::health::HurtSource<'static>,
    },
    /// `LivingEntity.updateFallFlying`: every 20 glide ticks the glider in
    /// `slot` (the one `Util.getRandom` picked) takes one point of wear,
    /// `ItemStack.hurtAndBreak(1, this, slot)`. The host applies it with the
    /// item's maximum and Unbreaking.
    GliderWear {
        mob: u32,
        slot: sunrise_core::equipment_slot::EquipmentSlot,
    },
    /// `OfferFlowerGoal.stop`: the item goes to the target's antenna (saddle)
    /// slot if it is empty, as a guaranteed drop.
    Gift {
        target: u32,
        item: &'static str,
    },
    /// `AnimalMakeLove`: the partner remembers this mob as its breed target
    /// and walks to it and looks at it.
    BreedTarget {
        mob: u32,
        partner: u32,
    },
    /// `BehaviorUtils.lockGazeAndWalkToEachOther`'s other half: the partner
    /// looks at this mob and walks to it.
    LockGaze {
        mob: u32,
        partner: u32,
    },
    /// `AbstractSchoolingFish.startFollowing` on a fish a leader recruits:
    /// it follows the leader, whose school grows by one.
    StartFollowing {
        fish: u32,
        leader: u32,
    },
    /// `addFollower` / `removeFollower`: a leader's school grows or shrinks.
    SchoolSize {
        leader: u32,
        by: i32,
    },
    /// A sound event id that is not a static string (variant sounds).
    SoundId(String, [f64; 3], f32, f32),
    /// The hostless fox tick's `PlaySoundConsumeEffect`, at the fox's block position.
    ConsumeSound(crate::items::ConsumeSound, sunrise_core::position::BlockPos),
    /// `Level.playLocalSound`: a sound the client plays for itself, never
    /// sent by a server (a breeze's whirl and idle sounds).
    LocalSound(&'static str, [f64; 3], f32, f32),
    /// A level event's sound (`levelEvent`/`globalLevelEvent`): the client
    /// plays it with its own random pitch spread (`(a - b) * spread + 1`),
    /// nothing is drawn from the mob.
    LevelEventSound {
        sound: &'static str,
        at: [f64; 3],
        volume: f32,
        spread: f32,
    },
    /// `Level.gameEvent` from a mob's own movement (`GameEvent.STEP`): the
    /// game's sculk layer tracks steps itself, the mob AI probe hears them
    /// through the wardens (`warden::listen`).
    GameEvent {
        event: &'static str,
        at: [f64; 3],
        source: u32,
        state: sunrise_world::registry::BlockStateId,
    },
    /// `Level.gameEvent` from the block a mob landed on (`FarmlandBlock.turnToBaseBlock`'s
    /// BLOCK_CHANGE from the mob that trampled it, `TurtleEggBlock.decreaseEggs`' and
    /// `Level.destroyBlock`'s BLOCK_DESTROY with no source): the game posts it, a
    /// sculk sensor, a calibrated sensor and a warden hear it.
    LandingGameEvent {
        event: &'static str,
        at: [i32; 3],
        /// The entity that caused the change, `None` for a destroyed egg.
        source: Option<u32>,
        state: sunrise_world::registry::BlockStateId,
    },
    /// A player hit. The last field names the attacker only for `Mob.doHurtTarget`.
    AttackPlayer(f32, [f64; 3], Option<u32>),
    WeaponAttack(WeaponHit),
    /// `Bee.doHurtTarget`: a sting that lands leaves its stinger and poisons.
    Sting {
        target: Who,
        amount: f32,
        poison_ticks: i32,
        source: Damage,
    },
    /// A melee hit whose effect comes only if the hit lands (husk hunger,
    /// cave spider poison, wither skeleton wither): a shield-blocked hit gives
    /// nothing.
    AttackPlayerWithEffect {
        attacker: u32,
        amount: f32,
        from: [f64; 3],
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    },
    /// Damage of a given type to the player (guardian lasers, thorns).
    DamagePlayer {
        amount: f32,
        from: [f64; 3],
        kind: &'static str,
        /// The mob whose main-hand weapon's `post_attack` effects follow the
        /// hit when it lands (a spear's stab).
        wielder: Option<u32>,
    },
    /// `ElderGuardian`'s curse on players within 50 blocks; a silent elder's
    /// shows the apparition without the curse sound.
    ElderCurse {
        at: [f64; 3],
        silent: bool,
    },
    /// `Entity.setDeltaMovement`: replace a target's velocity.
    SetVelocity {
        target: Who,
        velocity: [f64; 3],
    },
    /// `Entity.remove(RemovalReason.KILLED)` of a mob that is no longer alive: it vanishes at once,
    /// with no death animation (`ShootTongue.eatEntity`).
    RemoveKilled {
        target: u32,
    },
    /// `Entity.push`: add to a target's velocity.
    Push {
        target: Who,
        velocity: [f64; 3],
    },
    /// A selected peer across a host callback; a later occupant of the id does not receive it.
    PushJoined {
        id: u32,
        join: crate::join_seq::JoinSeq,
        velocity: [f64; 3],
    },
    /// `SonicBoom`: 10 damage to the target, then a push along `direction`
    /// (the unit vector from the warden's chest to the target's eyes) only
    /// if the hit landed, less the target's knockback resistance.
    SonicBoom {
        target: Who,
        attacker: u32,
        from: [f64; 3],
        direction: [f64; 3],
    },
    /// `Shulker.onPeekAmountChange`: the opening lid of `shulker` moves every
    /// entity it may push whose box meets `area` (the box the lid swept) by
    /// `Entity.move(MoverType.SHULKER, delta)`.
    LidPush {
        shulker: u32,
        area: Aabb,
        delta: [f64; 3],
    },
    /// `EvokerWololoSpellGoal`: a blue sheep turns red.
    Wololo {
        mob: u32,
    },
    /// `EvokerFangs` rising at a point after `delay` ticks.
    Fangs {
        at: [f64; 3],
        yaw: f32,
        delay: i32,
        owner: u32,
    },
    Shoot([f64; 3], [f64; 3]),
    /// The mob the `Explode` right after this comes from
    /// (`ServerExplosion.source`), and whether it is a charged creeper: the
    /// exploding creeper is already out of the mob list when the game applies
    /// the blast, so its victims' loot cannot look it up, nor the death
    /// message its name (`name`, `getDisplayName`).
    ExplosionSource {
        mob: u32,
        charged: bool,
        name: crate::text::Text,
        /// `Entity.isInWater` of the source: `BlockAttached.ignoreExplosion`.
        in_water: bool,
        /// Its entity type: a player the blast kills is still credited to it
        /// (`getKillCredit` finds the source during its own explosion).
        kind: String,
    },
    /// The centre, the radius and the kind of the mob blowing up (it may be
    /// gone from the list by the time the blast is handled), and its `Silent`.
    Explode([f64; 3], f32, Species, bool),
    /// `Creeper.spawnLingeringCloud`, after its explosion: copy its active effects.
    LingeringCloud {
        at: [f64; 3],
        effects: Vec<crate::effects::EffectInstance>,
    },
    /// Damage that bypasses `EnchantmentHelper.doPostAttackEffects` (roars,
    /// beams, retaliation and hot-cube contact).
    DamageMob {
        target: u32,
        amount: f32,
        source: Damage,
    },
    /// `SulfurCube.applyContactDamage` on a mob: the archetype's damage type
    /// (resolved against the world's registry) and the cube as the source only
    /// when `attribute_to_source`, with its id and position.
    ContactDamageMob {
        target: u32,
        amount: f32,
        kind: &'static str,
        attacker: Option<(u32, [f64; 3])>,
    },
    /// An attack that runs post-attack effects when the hit lands.
    AttackMob {
        target: u32,
        amount: f32,
        source: Damage,
        remember_target: bool,
    },
    /// A melee hit on another mob whose effect rides the hit:
    /// `CaveSpider`, `Husk` and `WitherSkeleton.doHurtTarget` add it inside
    /// the `super.doHurtTarget` branch, to any `LivingEntity`, so a mob the
    /// hit lands on gets it too.
    AttackMobWithEffect {
        target: u32,
        amount: f32,
        source: Damage,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    },
    /// `AbstractCubeMob.dealDamage` on the player (`playerTouch`): the hit,
    /// then, only when `hurtServer` let it land, the cube's
    /// `entity.slime.attack` with its pitch drawn from the cube's random.
    CubeHurtPlayer {
        cube: u32,
        amount: f32,
        from: [f64; 3],
    },
    /// `AbstractCubeMob.dealDamage` on a mob (an iron golem it touches): the
    /// hit, then, only when `hurtServer` let it land, the cube's
    /// `entity.slime.attack` with its pitch drawn from the cube's random.
    CubeHurtMob {
        cube: u32,
        target: u32,
        amount: f32,
        source: Damage,
    },
    /// `Pufferfish.touch` on a mob (`Pufferfish.aiStep`): settle this hit before
    /// its poison and sting sound (only on `hurtServer` success), and before
    /// trying the next candidate.
    PufferfishSting {
        mob: u32,
        target: u32,
        target_join: Option<crate::join_seq::JoinSeq>,
    },
    /// `LivingEntity.stabAttack`'s `target.stopRiding()`: a spear knocks the
    /// target off its mount.
    StabDismount {
        target: Who,
    },
    /// `LivingEntity.stabAttack`'s successful tail, after the hit, pushes and dismount.
    StabMemory {
        attacker: u32,
        target: Who,
        /// Its place among the attacker's contacts this tick, in `stabAttack` order. A player
        /// target's row is delivered with that player's actions, after the other rows.
        contact: usize,
        attempted_damage: bool,
        otherwise_affected: bool,
    },
    /// `LivingEntity.knockback(power, x, z, source)`; a ram's blocked again first (`RamTarget.tick`).
    Knockback {
        target: Who,
        power: f64,
        x: f64,
        z: f64,
        source: Damage,
        apply_blocking: Option<f32>,
    },
    /// Set another mob's attack target (HurtByTargetGoal alerts).
    SetTarget {
        mob: u32,
        target: Who,
    },
    PiglinAlertTarget(undead::PiglinAlert),
    /// `HoglinAi.broadcastAttackTarget`: receiver and source player connection.
    HoglinAttackTarget {
        mob: u32,
        target: Who,
        player: Option<u32>,
    },
    /// `StartHuntingHoglin` for a nearby adult piglin: it takes the hoglin as
    /// its anger target (when it has none) and starts its `HUNTED_RECENTLY` wait.
    HuntHoglin {
        mob: u32,
        target: u32,
        ticks: i32,
    },
    /// `HoglinAi.broadcastRetreat` and `PiglinAi.broadcastRetreat` for one
    /// adult that sees the broadcaster: it retreats from `from`, standing at
    /// `at`, or from what it already avoids or attacks if that is nearer.
    Retreat {
        mob: u32,
        from: Who,
        at: [f64; 3],
    },
    /// `Entity.startRiding` from a mob's brain (`Mount.create`): `rider` boards
    /// `vehicle` if `Piglin.startRiding` and `canRide` allow it.
    StartRiding {
        rider: u32,
        vehicle: u32,
    },
    Projectile(crate::projectiles::Projectile),
    /// An arrow `mob` shot with `weapon` (`AbstractSkeleton.performRangedAttack`):
    /// the game asks for the ammunition (`getProjectile`) before it flies.
    BowShot {
        mob: u32,
        weapon: crate::items::ItemStack,
        arrow: crate::projectiles::Projectile,
    },
    /// `mob` finished charging `weapon` (`CrossbowItem.onUseTick`): the game
    /// asks for the ammunition (`getProjectile`), and plays the end sound
    /// at `at` only when the crossbow loaded.
    CrossbowLoad {
        mob: u32,
        weapon: crate::items::ItemStack,
        at: [f64; 3],
        pitch: f32,
    },
    /// `arrow` shot from the `ammo` a mob's crossbow was charged with.
    CrossbowShot {
        ammo: crate::items::ItemStack,
        arrow: crate::projectiles::Projectile,
    },
    /// Spawn a new mob (breeding, slime splitting, chicken eggs...).
    Spawn(Box<Mob>),
    /// Spawn a mob by type id at a position (conversions, splits).
    SpawnKind {
        kind: String,
        at: [f64; 3],
        setup: SpawnSetup,
    },
    /// `Mob.convertTo` with `ConversionType.SINGLE` ([`conversion::single`]):
    /// `from` (already removed) becomes `kind` with its gear, name and flags, then `after`.
    Convert {
        from: Box<Mob>,
        kind: &'static str,
        params: conversion::Params,
        after: conversion::After,
        /// Vanilla converts at a point of the mob's tick that comes before `travel`, which
        /// Sunrise runs before raising this: the new mob takes `from`'s place and motion
        /// (`conversion::motion_at`), not the place travel moved the original to.
        before_travel: bool,
    },
    DropItem {
        mob: u32,
        item: Arc<str>,
        count: u32,
        at: [f64; 3],
    },
    /// `Piglin.finishConversion`'s `inventory.removeAllItems().forEach(spawnAtLocation)`:
    /// every stack of `mob`'s inventory, as the game finds it when it handles the event, dropped
    /// at `at` (where the piglin converted).
    DropInventory {
        mob: u32,
        at: [f64; 3],
    },
    /// `Entity.spawnAtLocation` with the complete stack and its components.
    DropStack {
        mob: u32,
        stack: crate::items::ItemStack,
        at: [f64; 3],
    },
    /// `new ItemEntity(.., stack)` thrown by `mob` (`setThrower`): `Dolphin.ItemGoal.drop`.
    ThrowItem {
        mob: u32,
        stack: crate::items::ItemStack,
        at: [f64; 3],
        motion: [f64; 3],
        pickup_delay: i32,
    },
    /// `Goat.dropHorn`: a horn from goat `mob` (`Goat.createHorn` picks the
    /// instrument from its UUID), thrown with `motion` as
    /// `new ItemEntity(.., deltaX, deltaY, deltaZ)`.
    DropGoatHorn {
        mob: u32,
        screaming: bool,
        at: [f64; 3],
        motion: [f64; 3],
    },
    /// `Mob.dropFromGiftLootTable`: a gift loot table's items dropped at `at`.
    DropGift {
        table: &'static str,
        at: [f64; 3],
    },
    /// A leave-block goal's sampled candidate, before neighbor-shape updates.
    EndermanPlaceBlock {
        mob: u32,
        pos: [i32; 3],
        carried: sunrise_world::registry::BlockStateId,
        occupants: Vec<sunrise_core::geometry::Aabb>,
    },
    SetBlock {
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
    },
    /// A mob placing a block (such as a snow golem's trail): `entity_place`
    /// may refuse it. Enderman leave-block attempts use `EndermanPlaceBlock`.
    PlaceBlock {
        mob: u32,
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
    },
    /// `TurtleEggBlock.decreaseEggs` after a mob's step won its 1 in 100: the
    /// break sound, then one egg fewer, or the block destroyed when it was
    /// the last.
    CrackTurtleEgg {
        pos: [i32; 3],
    },
    /// `LivingEntity.startSleeping` / `stopSleeping`: the bed head at `pos`
    /// gets `occupied` (`setBlockAndUpdate`; the foot follows it).
    BedOccupied {
        pos: [i32; 3],
        occupied: bool,
    },
    /// `DoorBlock.setOpen` by a mob (`InteractWithDoor`): the door opens or
    /// closes, both halves, with its sound and game event.
    SetDoorOpen {
        pos: [i32; 3],
        open: bool,
    },
    /// `BreakDoorGoal.tick` at its end: the door is removed (`removeBlock`),
    /// then level events 1021 and 2001 with the state that is left there.
    BreakDoor {
        mob: u32,
        pos: [i32; 3],
    },
    /// `Level.destroyBlockProgress` for a mob's crack on a block (`-1`
    /// clears it).
    DestroyProgress {
        mob: u32,
        pos: [i32; 3],
        progress: i32,
    },
    /// `Rabbit.RaidGardenGoal.tick`: the carrots at `pos` become `state` (`setBlock` with
    /// flags 2); a crop that only lost an age shows the break particles of the state it had
    /// (`levelEvent(2001, pos, old)`) and fires `BLOCK_CHANGE` for the rabbit.
    CropRaided {
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
        old: Option<sunrise_world::registry::BlockStateId>,
        mob: u32,
    },
    /// `Level.levelEvent`: the game plays and sends the event.
    LevelEvent {
        id: i32,
        pos: [i32; 3],
        data: i32,
    },
    /// `InfestedBlock.infestedStateByHost` (`infested`) or `hostStateByInfested`
    /// for the block there, keeping its axis; `poof` is the silverfish that
    /// hid in it (`spawnAnim`).
    Infest {
        pos: [i32; 3],
        infested: bool,
        poof: Option<u32>,
    },
    /// `Level.destroyBlock(pos, drop)`: the block gives way to its fluid's
    /// block (air when it has none). Sheep eating grass becomes dirt via SetBlock.
    BreakBlock {
        pos: [i32; 3],
        drop: bool,
        /// The mob whose breaking this is, when it is one `LivingDestroyBlockEvent`
        /// hears (a wither's, a ravager's, a silverfish's, a zombie's).
        by: Option<u32>,
        /// The entity `destroyBlock` names when that event doesn't hear of it (a
        /// villager's harvest, a ravager's crop): it asks the mods nothing, and
        /// its loot's `LootContextParams.THIS_ENTITY` is this one, as `by`'s is.
        breaker: Option<u32>,
    },
    /// `EndermanTakeBlockGoal`: the enderman `mob` picks up the block `state` at
    /// `pos` (it already holds it); the block turns to air unless a mod stops it
    /// or it is no longer that block.
    TakeBlock {
        mob: u32,
        pos: [i32; 3],
        state: sunrise_world::registry::BlockStateId,
    },
    /// What follows a `BreakBlock { by: Some(mob) }` of this batch: `effects` when
    /// the game broke at least one of the mob's blocks, `otherwise` when a mod kept
    /// them all (vanilla plays the break's sound and particles only on a destruction).
    /// Only made while a mod is loaded; without one the effects are plain events.
    IfBroke {
        mob: u32,
        effects: Vec<MobEvent>,
        otherwise: Vec<MobEvent>,
    },
    /// The mob `mob` jumps (`jumpFromGround`'s flag, set after a ravager broke no leaves).
    Jump {
        mob: u32,
    },
    Particles {
        kind: &'static str,
        at: [f64; 3],
        count: u32,
    },
    /// Client particles about a mob's box (`particles::around_self`) and the
    /// entity event `event` that shows them, sent for mob `mob`.
    AroundSelf {
        mob: u32,
        event: i8,
        kind: &'static str,
        feet: [f64; 3],
        width: f64,
        height: f64,
        burst: sunrise_level::particle_options::Burst,
    },
    /// One particle exactly at `at`, moving at `velocity`.
    ParticleAt {
        kind: &'static str,
        at: [f64; 3],
        velocity: [f64; 3],
    },
    /// One `minecraft:entity_effect` particle at `at` in the colour `color`
    /// (`ColorParticleOption.create(ENTITY_EFFECT, r, g, b)`), standing still.
    ParticleColored {
        at: [f64; 3],
        color: [f32; 3],
    },
    Experience {
        at: [f64; 3],
        amount: u32,
    },
    /// Regeneration support after an axolotl-assisted kill, from the axolotl `mob`.
    AxolotlSupportPlayer {
        mob: u32,
    },
    /// A dolphin that was given a fish asks the game for the nearest
    /// shipwreck or ocean ruin (`DolphinSwimToTreasureGoal.start`): the game
    /// sets the dolphin's `extra.home` to it, or leaves it empty.
    DolphinTreasure {
        mob: u32,
    },
    /// Apply an effect to the player (witch potions, bee stings, cave spider poison).
    EffectPlayer {
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        /// `MobEffectInstance` ambient flag (the beacon-style translucent icon).
        ambient: bool,
    },
    /// Apply an effect to another mob: `IllusionerBlindnessSpellGoal.performSpellCasting`
    /// blinds whatever `LivingEntity` the illusioner targets, not only a player.
    EffectMob {
        target: u32,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    },
    /// Set an entity on fire for so many seconds.
    Ignite(Who, i32),
    /// `Zombie.doHurtTarget`'s burn: lit only if the attack event before it hurt.
    ZombieIgnite(Who, i32),
    /// Two animals bred: the game spawns the baby and resets the partner.
    Breed {
        parent: u32,
        partner: u32,
        /// Equine inheritance, drawn at `getBreedOffspring`'s goal moment,
        /// before later same-tick healing and grazing rolls.
        equine: Option<Box<equine::Offspring>>,
        /// Whether the parent supplies the variant, if already drawn.
        parent_variant: Option<bool>,
        /// Wolf voice drawn before experience, unless baby-spawn approval defers inheritance.
        wolf_voice: Option<crate::lan::data::RegistryRef<variants::WolfSoundVariant>>,
        /// The parent-RNG experience decision, if already made.
        experience: BreedExperience,
    },
    /// Replace a block by name (sheep turning grass to dirt), optionally with
    /// the destroy effect.
    SetBlockName {
        mob: Option<u32>,
        pos: [i32; 3],
        name: &'static str,
        effect: bool,
        flags: i32,
    },
    /// A cat hisses (phantoms flee).
    Hiss {
        mob: u32,
    },
    /// A horse's rider tamed it.
    Tamed {
        mob: u32,
    },
    /// A horse throws its rider off.
    Buck {
        mob: u32,
    },
    /// `Entity.unRide`'s `ejectPassengers` before a move (a shulker's
    /// teleport): whoever rides `mob` gets off where it stood, `from`.
    EjectPassengers {
        mob: u32,
        from: Vec3,
    },
    /// A piglin's admiring is over: barter or keep the item.
    FinishAdmiring {
        mob: u32,
    },
    /// `IronGolem.doHurtTarget`: the hit, then, only when `hurtServer` let it
    /// land, the target thrown up by `0.4f` scaled by
    /// `max(0, 1 - KNOCKBACK_RESISTANCE)`.
    IronGolemHit {
        target: Who,
        amount: f32,
        source: Damage,
    },
    /// Damage the mob itself (snow golems melting).
    HurtSelf {
        mob: u32,
        kind: DamageKind,
        amount: f32,
    },
    /// Two villagers are close: swap gossip and share food and wares.
    VillagerMeet {
        mob: u32,
        other: u32,
    },
    /// `Villager.customServerAiStep`: deliver the pending TRADE reputation
    /// event for the actual player recorded by rewardTradeXp.
    VillagerTrade {
        mob: u32,
        player: [i32; 4],
    },
    /// `AbstractVillager.getOffers` for a villager whose offers are not made
    /// yet: the level rolls them (the brain has no trade data), so the
    /// behaviour that asked reads them from the next tick on.
    VillagerOffers {
        mob: u32,
    },
    /// Two villagers make a baby (`VillagerMakeLove.tryToGiveBirth`): the
    /// parent has eaten and, with a bed for the child, rests; the partner
    /// eats, and rests too if `child` holds the child's bed and type
    /// (`None`: the biome's).
    VillagerBirth {
        parent: u32,
        partner: u32,
        child: Option<([i32; 3], Option<u8>)>,
    },
    /// `WorkAtComposter.useWorkstation`: a farmer at its composter makes
    /// bread and composts seeds (the game applies it to the villager's
    /// inventory and the block).
    WorkAtComposter {
        mob: u32,
        pos: [i32; 3],
    },
    /// Update a trading screen at the owning game's next boundary on this tick.
    VillagerRestockStep(villager_brain::RestockNotice),
    /// A villager asks whether enough neighbours want an iron golem.
    GolemCheck {
        mob: u32,
        needed: usize,
    },
    /// A villager launches a firework rocket (celebrating a won raid).
    Firework {
        at: [f64; 3],
        color: usize,
        flight: u8,
    },
    /// A villager throws a hero's gift (a loot table) toward the player.
    ThrowGift {
        table: String,
        from: [f64; 3],
        to: [f64; 3],
    },
    /// A patrol leader hands its patrol target to a companion.
    PatrolTarget {
        mob: u32,
        target: [i32; 3],
    },
    /// A raider is told to attack (`HoldGroundAttackGoal` shouting).
    RaiderTarget {
        mob: u32,
        target: Who,
        aggressive: bool,
    },
    /// Drop the loot of a gift table (chicken eggs, sniffer seeds) with the
    /// mob as `this` (`LivingEntity.dropFromGiftLootTable`).
    GiftLoot {
        mob: u32,
        table: &'static str,
        at: [f64; 3],
    },
    /// `Chicken.aiStep`: the egg timer ran out. The `chicken_lay` gift table
    /// drops at the chicken; only when it dropped something does the egg sound
    /// play (at `pitch`) and `entity_place` reach listeners.
    LayEgg {
        mob: u32,
        at: [f64; 3],
        pitch: f32,
    },
    /// `Armadillo.customServerAiStep`: the armadillo sheds a scute.
    ShedScute {
        mob: u32,
        at: [f64; 3],
        pitch: f32,
    },
    /// A lead snaps or loses its holder: the lead item drops when asked.
    LeashBreak {
        mob: u32,
        drop: bool,
        sound: bool,
    },
    /// `Leashable.whenLeashedTo`: the holder is told a quad-leashed mob hangs
    /// on it (`HappyGhast.notifyLeashHolder`).
    NotifyLeashHolder {
        holder: u32,
    },
    /// A zombie villager's cure is complete: the game turns it back into a villager.
    CureZombieVillager {
        mob: u32,
    },
    /// A vibration travelling to a listener (`VibrationParticleOption`).
    Vibration {
        from: [f64; 3],
        to: [f64; 3],
        ticks: i32,
        /// `VibrationSystem.User.getPositionSource`: the listener itself.
        source: sunrise_protocol::entity_data::PositionSource,
    },
    /// The crumbs of the block under a digging or emerging warden.
    DigParticles {
        at: [f64; 3],
    },
    /// `Zombie.hurtServer`: a zombie hurt with a target in sight (its own,
    /// else the attacker) may call a reinforcement against it on Hard.
    Reinforcements {
        mob: u32,
        target: Who,
    },
    /// `LevelEvent.PARTICLES_DESTROY_BLOCK` (2001) at `pos` for the block at
    /// `block`: a turtle's digging.
    BlockBreakEffect {
        pos: [i32; 3],
        block: [i32; 3],
    },
    /// `Warden.applyDarknessAround`: darkness for survival players nearby.
    Darkness {
        at: [f64; 3],
        radius: f64,
    },
    /// `Creaking.tearDown`: crumbling particles around the creaking.
    CreakingTearDown {
        center: [f64; 3],
        spread: [f64; 3],
    },
    /// `Panda.afterSneeze`: the grown pandas within 10 blocks start.
    PandaSneezed {
        mob: u32,
    },
    /// `Entity.propagateFallToPassengers`: the mob landed and what rides it
    /// (a player or a mob) takes `causeFallDamage` of the same fall.
    FallToPassengers {
        mob: u32,
        distance: f64,
        modifier: f32,
    },
}

impl MobEvent {
    /// Whether this event acts on the `Who::Player` seen by the mob.
    pub(crate) fn targets_player(&self) -> bool {
        match self {
            Self::AttackPlayer(..)
            | Self::CubeHurtPlayer { .. }
            | Self::AttackPlayerWithEffect { .. }
            | Self::DamagePlayer { .. }
            | Self::EffectPlayer { .. }
            | Self::AxolotlSupportPlayer { .. }
            | Self::ParrotToShoulder { .. } => true,
            Self::SonicBoom { target, .. }
            | Self::Push { target, .. }
            | Self::Knockback { target, .. }
            | Self::WeaponAttack(WeaponHit { target, .. })
            | Self::Sting { target, .. }
            | Self::StabDismount { target }
            | Self::StabMemory { target, .. }
            | Self::Ignite(target, _)
            | Self::ZombieIgnite(target, _)
            | Self::IronGolemHit { target, .. } => *target == Who::Player,
            Self::Projectile(projectile) => matches!(
                &projectile.kind,
                crate::projectiles::ProjectileKind::ShulkerBullet {
                    target: Some(Who::Player),
                    ..
                }
            ),
            _ => false,
        }
    }
    /// `level.playSound(null, m, sound, source, volume, pitch)` from where
    /// `m` stands.
    pub fn bound_sound(
        m: &Mob,
        sound: &'static str,
        source: mod_api::SoundSource,
        volume: f32,
        pitch: f32,
    ) -> Self {
        Self::BoundSound {
            mob: m.core.id,
            sound,
            source,
            at: [m.core.position.x, m.core.position.y, m.core.position.z],
            volume,
            pitch,
        }
    }
}
/// How a spawned-by-kind mob should be set up.
#[derive(Clone, Debug, Default)]
pub struct SpawnSetup {
    pub baby: bool,
    pub size: i32,
    pub yaw: f32,
    pub velocity: [f64; 3],
    pub health: Option<f32>,
    pub persistent: bool,
    pub variant: Option<u8>,
    /// Zombified piglins and zoglins wake up nauseous (`ConversionParams`).
    pub nausea: bool,
    /// Vexes: the summoning mob, the bound origin and the life in ticks.
    pub owner_mob: Option<u32>,
    pub home: Option<[i32; 3]>,
    pub life: Option<i32>,
    /// Whether to skip `finalizeSpawn`'s rolls (e.g. conversions or EntityType.create).
    pub skip_finalize: bool,
}
include!("mobs/seen.rs");
#[cfg(test)]
#[path = "mobs/health_tests.rs"]
mod health_tests;
#[path = "mobs/hurt_handoff.rs"]
mod hurt_handoff;
use hurt_handoff::{HurtStage, MobHurt, ReducedHurt};
pub use hurt_handoff::{MobHurtAction, PausedMobHurt};

impl Mob {
    pub(crate) fn hurt_needs_owner(&self) -> bool {
        self.protected_hurt.is_some()
            || self.hurt_paused
            || self.damage_completion.is_some()
            || creaking::has_pending_hurt(self)
            || villager::ext(self).is_some_and(|ext| {
                ext.pending_hurt_player.is_some() || ext.pending_hurt_damage.is_some()
            })
    }

    /// The name used by command replies: CustomName takes precedence over the type.
    pub fn command_name(&self) -> crate::text::Text {
        villager::command_name(self)
    }

    /// What the mob holds and wears, by `EquipmentSlot` ordinal: main hand,
    /// off hand, feet, legs, chest, head, body and saddle
    /// (`ClientboundSetEquipmentPacket`'s slots).
    pub fn equipment_stacks(&self) -> sunrise_items::equipment::Equipment {
        use sunrise_items::equipment::{HEAD, MAINHAND};
        let mut out = self.extra.equipment.clone();
        // The worn armour keeps its stack: a dyed leather piece keeps its
        // colour, and the enchantments and trim come from `gear`.
        for slot in MAINHAND..=HEAD {
            if let Some(stack) = finalize::stored_stack(self, slot) {
                out.set(slot, Some(stack));
            }
        }
        out
    }
    /// Remove and return the complete body stack.
    pub fn take_body_equipment(&mut self) -> Option<crate::items::ItemStack> {
        let stack = self.equipment_stacks()[6].clone();
        self.extra.set_body_stack(None);
        stack
    }

    /// Set the complete equipment stack by the protocol slot ordinal.
    pub fn set_equipment_stack(
        &mut self,
        slot: usize,
        stack: Option<crate::items::ItemStack>,
    ) -> bool {
        if slot == 6 {
            self.extra.set_body_stack(stack);
            return true;
        }
        if slot == 7 {
            self.set_saddle(stack);
            return true;
        }
        let gear_slot = match slot {
            0 => gear::MAIN,
            1 => gear::OFF,
            2 => gear::FEET,
            3 => gear::LEGS,
            4 => gear::CHEST,
            5 => gear::HEAD,
            _ => return false,
        };
        if let Some(stack) = stack {
            finalize::set_item_stack(self, slot, stack);
        } else {
            self.extra.set_slot_stack(slot, None);
            gear::set(self, gear_slot, Vec::new());
        }
        true
    }

    pub fn burning_time(&self) -> f64 {
        let base = finalize::value(self, finalize::Attr::BurningTime);
        let protection: u32 = gear::ARMOR
            .into_iter()
            .map(|slot| gear::level(self, slot, "minecraft:fire_protection"))
            .sum();
        (base - 0.15 * f64::from(protection)).max(0.0)
    }
    /// The mob type's fire immunity or a live grant. Species-specific hurt rules
    /// (such as the Creaking's heart-bound damage gate) stay on their own paths.
    pub fn fire_immune(&self) -> bool {
        self.kind.flags.fire_immune || self.mod_fire_immune
    }
    /// Entity.isOnFire: fire-immune mobs never count as burning, even on the
    /// tick a sun or fire check set their timer before `base_tick` clears it.
    pub fn is_on_fire(&self) -> bool {
        self.is_on_fire_with_synced(false)
    }
    /// `Entity.isOnFire` on a client, where the shared flag can show flames without a countdown.
    pub fn is_on_fire_with_synced(&self, synced_on_fire: bool) -> bool {
        (self.fire_ticks > 0 || synced_on_fire) && !self.fire_immune()
    }
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        if self.mod_fire_immune {
            return;
        }
        self.fire_ticks = self
            .fire_ticks
            .max((f64::from(ticks) * self.burning_time()).ceil() as i32);
        self.ticks_frozen = 0;
    }
    /// `Entity.extinguishFire`: a burning mob first plays the extinguish sound
    /// (`playEntityOnFireExtinguishedSound`: volume 0.7, pitch from two draws
    /// of its random, at its feet), then `clearFire` keeps only the
    /// fire-immune countdown.
    pub fn extinguish_fire(&mut self) {
        if self.is_on_fire() {
            let pitch = 1.6 + (self.random.next_float() - self.random.next_float()) * 0.4;
            let at = [
                self.core.position.x,
                self.core.position.y,
                self.core.position.z,
            ];
            self.outbox.push(MobEvent::Sound(
                "entity.generic.extinguish_fire",
                at,
                0.7,
                pitch,
            ));
        }
        self.fire_ticks = self.fire_ticks.min(0);
    }
    /// `Entity.isFullyFrozen`.
    pub fn is_fully_frozen(&self) -> bool {
        self.ticks_frozen >= crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE
    }

    /// What other mobs see of this one this tick, its villager food counted by `items` (`_player`
    /// is unused: it keyed the villager reputation that nothing read). Inline: the game's snapshot
    /// of every mob writes each one in its slot, not through a copy.
    #[inline]
    pub fn seen(&self, _player: Option<[i32; 4]>, items: &crate::items::Items) -> Seen {
        let m = self;
        let species = m.species();
        let villager = species == Species::Villager;
        let bounds = m.bounds();
        Seen {
            kind: Arc::clone(&m.kind),
            in_water: self.fluids.in_water,
            playing_dead: axolotl::is_playing_dead(self),
            last_damage: self.last_damage.map(|(d, _)| d),
            id: m.core.id,
            species,
            position: m.core.position,
            bounds,
            hitbox: m.hitbox_from_bounds(bounds),
            eye_y: m.eye_y(),
            alive: m.alive(),
            removed: m.removed,
            invulnerable: m.is_invulnerable(),
            baby: m.is_baby(),
            // A villager is "in love" when it is willing to breed (`canBreed`).
            in_love: if villager {
                villager::can_breed(m, items)
            } else {
                m.extra.in_love > 0
            },
            tame: m.extra.tame,
            bred: m.extra.bred,
            owner: m.extra.owner,
            invisible: m.invisible || m.has_effect("minecraft:invisibility"),
            hostile: m.is_enemy(),
            target: m.ai.target,
            health: m.health,
            max_health: m.attrs.max_health,
            variant: m.extra.variant,
            size: m.extra.size,
            color: m.extra.color,
            job: villager.then_some(m.extra.home).flatten(),
            bed: villager.then_some(m.extra.bed).flatten(),
            yaw: m.yaw,
            velocity: m.core.velocity,
            known_speed: m.core.position.subtract(m.previous),
            leash: m.extra.leash,
            caravan: caravan::head_of(m),
            school: (m.extra.leader, m.extra.followers),
            section: (m.extra.section, m.extra.section_seq),
            delay: m.extra.ints[5],
            hurt_by: m.ai.last_hurt_by.map(|w| (w, m.ai.last_hurt_by_time)),
            cover: visibility::cover(m),
            panicking: m.ai.panicking,
            active_raid: raider::has_active_raid(m),
            opened_chest: m.extra.opened_chest,
            passenger: m.extra.mount.is_some(),
            vehicle: m.extra.mount,
            pushable: m.pushable(),
            sleeping: villager::sleeping(m)
                || (species == Species::Fox && fox::flag(m, fox::SLEEPING)),
            cold_strider: strider::suffocating(m),
            category: m.category(),
            potential_job: villager_brain::potential_job_site(m),
            meeting: villager.then_some(m.extra.meeting).flatten(),
            profession: villager.then(|| m.extra.profession.index()).flatten(),
            custom_profession: villager::seen_profession_name(m, villager),
            secondary_variant: m.extra.variant2,
            xp: villager::xp(m),
            villager: villager.then(|| Arc::new(villager::seen(m, items))),
            // The bases a partner's `setOffspringAttribute` reads.
            stats: [
                finalize::base_value(m, finalize::Attr::MaxHealth),
                m.extra.vector[0],
                finalize::base_value(m, finalize::Attr::MovementSpeed),
            ],
            sitting: m.extra.sitting,
            silent: m.silent,
            lying: species == Species::Cat && (m.extra.flag || m.extra.relax_one),
            ridden: m.rider.is_some() || m.extra.rider.is_some() || m.extra.mount.is_some(),
            is_vehicle: equine::is_vehicle(m),
            still: species == Species::HappyGhast && happy_ghast::on_still_timeout(m),
            carrying: m.rider.is_some() || m.extra.rider.is_some(),
            knockback_resistance: m.attrs.knockback_resistance,
            effects: m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect(),
            hunted_recently: m.species() == Species::Piglin && m.extra.ints[0] > 0,
            hurt_recently: m.species() == Species::Piglin && m.extra.piglin.hurt,
            huntable: m.species() == Species::Hoglin && !m.is_baby() && !m.extra.cannot_be_hunted,
        }
    }
    /// `EntityType.getCategory`'s name.
    pub fn category(&self) -> &'static str {
        match self.kind.category.as_str() {
            "monster" => "monster",
            "creature" => "creature",
            "ambient" => "ambient",
            "axolotls" => "axolotls",
            "underground_water_creature" => "underground_water_creature",
            "water_creature" => "water_creature",
            "water_ambient" => "water_ambient",
            _ => "misc",
        }
    }
}
/// `Entity.push` on other mobs acts at once in vanilla: a mob ticking later
/// moves with it this tick. Takes the `Push` events aimed at mobs out of
/// `events[from..]` into `pending`, which the caller adds to each mob's
/// velocity before its tick (and to every mob once all have ticked). The
/// other events keep their order.
/// The part of `LivingEntity.canUsePortal` a mob's own state decides: it is alive,
/// not sleeping (including fox sleep, but not bat resting or cat lying),
/// it is not a boss that never travels, and — over `Monster.canUsePortal` —
/// it is not a creaking bound to a heart (`Creaking.canUsePortal`). The caller checks the mob's vehicle.
pub fn mob_can_use_portal(m: &Mob) -> bool {
    m.alive()
        && !villager::sleeping(m)
        && !(m.species() == Species::Fox && fox::flag(m, fox::SLEEPING))
        && m.species() != Species::Wither
        && creaking::can_use_portal(m)
}
pub fn take_mob_pushes(events: &mut Vec<MobEvent>, from: usize, pending: &mut PendingPushes) {
    // One pass: a crowd's tick holds a push per neighbour, and removing each
    // in place would shift the rest every time.
    let mut kept = from;
    for i in from..events.len() {
        match events[i] {
            MobEvent::Push {
                target: Who::Mob(id),
                velocity,
            } => {
                pending.push(id, Vec3::new(velocity[0], velocity[1], velocity[2]));
            }
            MobEvent::PushJoined { id, join, velocity } => {
                pending.push_with_join(
                    id,
                    Some(join),
                    Vec3::new(velocity[0], velocity[1], velocity[2]),
                );
            }
            _ => {
                events.swap(kept, i);
                kept += 1;
            }
        }
    }
    events.truncate(kept);
}
/// Pushes waiting for their mob's tick, in push order. A list while short;
/// past [`PendingPushes::LIST_MAX`] (a crowd pushing each other) one list
/// per mob, as scanning the whole list for each mob grows with its square.
#[derive(Clone, Default)]
pub struct PendingPushes {
    list: Vec<(u32, PushImpulse)>,
    by_mob: crate::fast_hash::FxHashMap<u32, Vec<PushImpulse>>,
}

type PushImpulse = (Option<crate::join_seq::JoinSeq>, Vec3);

impl PendingPushes {
    /// `other`'s pushes after these, each mob's in their order.
    pub fn append(&mut self, other: PendingPushes) {
        for (id, (join, v)) in other.list {
            self.push_with_join(id, join, v);
        }
        for (id, list) in other.by_mob {
            for (join, v) in list {
                self.push_with_join(id, join, v);
            }
        }
    }
    const LIST_MAX: usize = 64;
    /// Whether every queued push has been consumed or retired with its target.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty() && self.by_mob.is_empty()
    }
    pub fn push(&mut self, id: u32, v: Vec3) {
        self.push_with_join(id, None, v);
    }

    fn push_with_join(&mut self, id: u32, join: Option<crate::join_seq::JoinSeq>, v: Vec3) {
        if self.by_mob.is_empty() && self.list.len() < Self::LIST_MAX {
            self.list.push((id, (join, v)));
            return;
        }
        // Older pushes first, so each mob's stay in order.
        for (id, impulse) in self.list.drain(..) {
            self.by_mob.entry(id).or_default().push(impulse);
        }
        self.by_mob.entry(id).or_default().push((join, v));
    }
}
#[cfg(test)]
mod pending_push_tests {
    use super::PendingPushes;
    use sunrise_core::geometry::Vec3;

    /// Each mob's pushes, in the order they apply.
    fn per_mob(p: &PendingPushes) -> std::collections::BTreeMap<u32, Vec<[f64; 3]>> {
        let mut out = std::collections::BTreeMap::<u32, Vec<[f64; 3]>>::new();
        for (id, (_, v)) in &p.list {
            out.entry(*id).or_default().push([v.x, v.y, v.z]);
        }
        for (id, list) in &p.by_mob {
            out.entry(*id)
                .or_default()
                .extend(list.iter().map(|(_, v)| [v.x, v.y, v.z]));
        }
        out
    }

    /// Two lists of pushes, the second appended to the first, apply as one list of them all in
    /// that order, on either side of the switch from one list to a list per mob.
    #[test]
    fn appended_pushes_apply_in_order() {
        let pushes: Vec<(u32, Vec3)> = (0..200u32)
            .map(|k| (k * 7 % 11, Vec3::new(f64::from(k), 0.0, -f64::from(k))))
            .collect();
        let mut all = PendingPushes::default();
        for &(id, v) in &pushes {
            all.push(id, v);
        }
        for split in [0, 30, 64, 70, 150, 200] {
            let (mut first, mut second) = (PendingPushes::default(), PendingPushes::default());
            for &(id, v) in &pushes[..split] {
                first.push(id, v);
            }
            for &(id, v) in &pushes[split..] {
                second.push(id, v);
            }
            first.append(second);
            assert_eq!(per_mob(&first), per_mob(&all), "split at {split}");
        }
    }
}
/// `ServerLevel.sendBlockUpdated`: for each write that changed a block's collision
/// shape, a mob whose path runs near it re-paths (`PathNavigation.shouldRecomputePath`).
/// The writes whose shape changed are found once per tick ([`collision_changes`]).
pub fn blocks_changed(m: &mut Mob, changed: &[[i32; 3]]) {
    if m.ai.nav.is_done() {
        return;
    }
    for &at in changed {
        if m.should_recompute_path(at) {
            m.queue_path_recompute();
            return;
        }
    }
}
/// The writes of `writes` that changed the block's collision shape, in order:
/// `sendBlockUpdated` compares the two shapes once per write, not per mob.
pub fn collision_changes(w: &MobWorld, writes: &[((i32, i32, i32), u32, u32)]) -> Vec<[i32; 3]> {
    writes
        .iter()
        .filter_map(|&((x, y, z), old, new)| {
            let at = [x, y, z];
            let shape =
                |state| w.collision_bounds_of(sunrise_world::registry::BlockStateId(state), at);
            (shape(old) != shape(new)).then_some(at)
        })
        .collect()
}
/// Applies the brain memories a mob's tick set on other mobs (from event
/// index `from` on), at once: vanilla sets them on the other entity during
/// the tick, before the mobs after it tick.
pub fn apply_brain_events(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    from: usize,
    teams: &Teams<'_>,
) {
    apply_brain_events_until_hurt(mobs, level, events, from, teams, false);
}

/// The accepted hit suspended inside `checkTotemDeathProtection`, after
/// consuming the hand item and setting health, before any protection effects.
#[derive(Clone, Debug)]
pub struct ProtectedHurt {
    pub stack: crate::items::ItemStack,
    pub effects: Vec<crate::items::ConsumeEffect>,
    pub post: Option<std::sync::Arc<crate::health::DamagePost>>,
    tail: HurtTail,
}

#[derive(Clone, Copy, Debug)]
struct HurtTail {
    knock: bool,
    absorbed: bool,
    crackiness: Option<Option<&'static str>>,
    kind: DamageKind,
    success: bool,
}

impl ProtectedHurt {
    pub fn before_post(&self, mob: &mut Mob, variants: Option<&variants::VariantTables>) {
        mob.finish_hurt_before_post(self.tail, variants);
    }

    pub fn after_post(&self, mob: &mut Mob) {
        mob.finish_species_hurt_tail(self.tail.success);
    }
}

/// The part of `Pufferfish.touch` after `hurtServer` returns successfully.
/// The borrowed pass gives the owning game the victim before applying this.
pub struct PufferfishReaction {
    pub target: u32,
    pub fish: u32,
    pub at: usize,
    target_join: crate::join_seq::JoinSeq,
    fish_join: crate::join_seq::JoinSeq,
    poison_ticks: i32,
    landed: bool,
}

impl PufferfishReaction {
    pub fn same_target(&self, mob: &Mob) -> bool {
        mob.core.id == self.target && mob.core.join == self.target_join && !mob.removed
    }

    pub fn same_fish(&self, mob: &Mob) -> bool {
        mob.core.id == self.fish && mob.core.join == self.fish_join && !mob.removed
    }

    pub fn resolved_hit(&mut self, landed: bool) {
        self.landed = landed;
    }

    pub fn poison_ticks(&self) -> Option<i32> {
        self.landed.then_some(self.poison_ticks)
    }
    pub fn poison(&self, target: Option<&mut Mob>) -> Vec<MobEvent> {
        if self.landed
            && let Some(target) = target.filter(|m| self.same_target(m))
        {
            target.add_effect("minecraft:poison", self.poison_ticks, 0);
            std::mem::take(&mut target.outbox)
        } else {
            Vec::new()
        }
    }

    pub fn sound(&self, fish: &Mob) -> Option<MobEvent> {
        (self.landed && self.same_fish(fish) && !fish.silent).then_some(MobEvent::Sound(
            "entity.puffer_fish.sting",
            [
                fish.core.position.x,
                fish.core.position.y,
                fish.core.position.z,
            ],
            1.0,
            1.0,
        ))
    }
}

pub fn apply_brain_events_until_hurt(
    mobs: &mut crate::join_seq::JoinList<Mob>,
    level: &mut DamageLevel<'_>,
    events: &mut Vec<MobEvent>,
    from: usize,
    teams: &Teams<'_>,
    can_pause: bool,
) -> Option<PufferfishReaction> {
    let mut i = from;
    while i < events.len() {
        match events[i] {
            MobEvent::BreedTarget { mob, partner } => {
                if let Some(m) = mobs.iter_mut().find(|m| m.core.id == mob) {
                    animal_brain::set_breed_partner(m, partner);
                }
                events.remove(i);
            }
            MobEvent::LockGaze { mob, partner } => {
                if let Some(m) = mobs.iter_mut().find(|m| m.core.id == mob) {
                    animal_brain::lock_gaze(m, partner);
                    villager_brain::lock_gaze_half(m, Who::Mob(partner));
                }
                events.remove(i);
            }
            MobEvent::Retreat { mob, from, at } => {
                if let Some(m) = mobs.iter_mut().find(|m| m.core.id == mob) {
                    piglin::receive_retreat(m, from, at);
                }
                events.remove(i);
            }
            MobEvent::StartRiding { rider, vehicle } => {
                riders::start_riding(mobs, rider, vehicle);
                events.remove(i);
            }
            MobEvent::StartFollowing { fish, leader } => {
                aquatic::start_following(mobs, fish, leader);
                events.remove(i);
            }
            MobEvent::SchoolSize { leader, by } => {
                if let Some(m) = mobs.iter_mut().find(|m| m.core.id == leader) {
                    m.extra.followers += by;
                }
                events.remove(i);
            }
            // Animal.finalizeSpawnChildFromBreeding: the partner rests and
            // forgets it at once (the game still makes the baby).
            MobEvent::Breed {
                parent, partner, ..
            } => {
                if let Some(m) = mobs.iter_mut().find(|m| m.core.id == partner) {
                    m.extra.age = 6000;
                    m.extra.in_love = 0;
                    animal_brain::forget_breed_target(m, parent);
                }
                i += 1;
            }
            // Pufferfish.aiStep calls touch once per selected, still-living mob.
            // Each touch reads teams and puff state now, not when the fish selected its list.
            MobEvent::PufferfishSting {
                mob,
                target,
                target_join,
            } => {
                events.remove(i);
                let Some(fish) = mobs.iter().find(|m| m.core.id == mob && !m.removed) else {
                    continue;
                };
                if !crate::scoreboard::teams_allow_damage(
                    teams.of(Who::Mob(mob)),
                    teams.of(Who::Mob(target)),
                ) {
                    continue;
                }
                let fish_join = fish.core.join;
                let size = fish.extra.size;
                let pos = [
                    fish.core.position.x,
                    fish.core.position.y,
                    fish.core.position.z,
                ];
                let source = with_species(Damage::mob(mob, pos), fish.species());
                let held = if crate::native_client_hooks::has_mods() {
                    fish.extra.main_hand_stack().cloned()
                } else {
                    None
                };
                let attack = crate::health::Attack {
                    attacker: mob as i32,
                    attacker_uuid: level.mob_uuid(mob),
                    held: [held, None],
                    ..Default::default()
                };
                let aim = Aim {
                    eye: [pos[0], fish.eye_y(), pos[2]],
                    look: fish.look_angle(),
                    feet: pos,
                };
                let target_index = mobs.iter().position(|m| {
                    m.core.id == target
                        && m.alive()
                        && !m.removed
                        && target_join.is_none_or(|join| m.core.join == join)
                });
                if let Some(ti) = target_index {
                    // The fish is the sting's causing entity: lent beside its target from the
                    // tick's own list, only while a `HitHost` hook listens.
                    let fish_index = crate::health::hit_host_listened()
                        .then(|| mobs.iter().position(|m| m.core.id == mob && !m.removed))
                        .flatten()
                        .filter(|&fi| fi != ti);
                    let (t, lend) = match fish_index {
                        Some(fi) => {
                            let [t, fish] = mobs
                                .get_disjoint_mut([ti, fi])
                                .expect("the sting's target and fish are two mobs");
                            (t, crate::health::HitLend::mob(fish))
                        }
                        None => (&mut mobs[ti], None),
                    };
                    let mut hit_level = level.reborrow().attacked_by(&attack).lending(lend);
                    let landed =
                        t.damage_aimed(&mut hit_level, 1.0 + size as f32, source, Some(aim));
                    let tail = PufferfishReaction {
                        target,
                        fish: mob,
                        at: i,
                        target_join: t.core.join,
                        fish_join,
                        poison_ticks: 60 * size,
                        landed,
                    };
                    if can_pause
                        && (t.hurt_needs_owner()
                            || (landed && hit_level.defers_death_protection_effects()))
                    {
                        let mut position = 0;
                        // The rest of this candidate list belongs to the same objects
                        // even if the host removes one or inserts a new occupant of its id.
                        events.retain_mut(|event| {
                            let pending = position >= i;
                            position += 1;
                            if pending
                                && let MobEvent::PufferfishSting {
                                    mob: fish,
                                    target,
                                    target_join,
                                } = event
                                && *fish == mob
                                && target_join.is_none()
                            {
                                *target_join = mobs
                                    .iter()
                                    .find(|m| m.core.id == *target && !m.removed)
                                    .map(|m| m.core.join);
                                return target_join.is_some();
                            }
                            true
                        });
                        return Some(tail);
                    }
                    let poison = tail.poison(Some(t));
                    let sound = mobs
                        .iter()
                        .find(|m| m.core.id == mob)
                        .and_then(|fish| tail.sound(fish));
                    for e in poison.into_iter().chain(sound) {
                        events.insert(i, e);
                        i += 1;
                    }
                }
            }
            _ => i += 1,
        }
    }
    None
}
/// The player as mobs see it.
#[derive(Clone, Debug)]
pub struct PlayerView {
    pub position: Vec3,
    pub bounds: Aabb,
    pub eye: [f64; 3],
    pub alive: bool,
    /// The `invulnerable` ability, the `Invulnerable` flag or its window,
    /// which `asValidTarget` refuses a target by (#1175, #916): a
    /// valid-target rule a goal tick's view asks.
    pub invulnerable: bool,
    pub creative: bool,
    pub sneaking: bool,
    /// `Entity.isSwimming`.
    pub swimming: bool,
    pub look: [f64; 3],
    pub main_hand: Option<Arc<str>>,
    pub off_hand: Option<Arc<str>>,
    pub head: Option<Arc<str>>,
    /// `getItemBySlot` for chest, legs and feet.
    pub chest: Option<Arc<str>>,
    pub legs: Option<Arc<str>>,
    pub feet: Option<Arc<str>>,
    pub armor_cover: f32,
    /// The Invisibility effect (`isInvisible`).
    pub invisible: bool,
    pub spectator: bool,
    /// `PiglinAi.isWearingSafeArmor`: some golden armour.
    pub gold_armor: bool,
    /// `getLastHurtByMob` (within 100 ticks) and when.
    pub hurt_by: Option<(Who, i64)>,
    /// `getLastHurtMob` and when.
    pub last_hurt: Option<(u32, i32)>,
    pub velocity: Vec3,
    pub yaw: f32,
    /// `Player.isSprinting` and `isPassenger` (what scares an armadillo).
    pub sprinting: bool,
    pub riding: bool,
    /// The Hero of the Village effect.
    pub hero: bool,
    /// The active effects, without namespace (`slowness`, `poison`...).
    pub effects: Vec<&'static str>,
    /// The player's UUID (villagers' gossip is keyed by it).
    pub uuid: [i32; 4],
    /// The mobs on the player's team (`isAlliedTo`): combat targeting leaves the player alone.
    pub allies: std::sync::Arc<std::collections::HashSet<u32>>,
    /// A LAN guest: its own client moves it, and touching mobs push it there
    /// (`EntitySelector.pushableBy` on the client).
    pub remote: bool,
    /// `isSleeping` and `getSleepTimer` (100 once slept through, then the
    /// ticks fading out after waking up).
    pub sleeping: bool,
    pub sleep_timer: i32,
    /// `isPassenger`.
    pub passenger: bool,
    /// The vehicle entity id, including mounts without a `Vehicle` follow view.
    pub riding_vehicle: Option<u32>,
    /// The boat or nautilus the player rides and steers
    /// (`getControllingPassenger`).
    pub vehicle: Option<Vehicle>,
}
/// What a player rides, for the mobs that follow it (`FollowPlayerRiddenEntityGoal`).
#[derive(Clone, Debug)]
pub struct Vehicle {
    pub nautilus: bool,
    pub bounds: Aabb,
    /// `Entity.getKnownSpeed`: what it moved in its last tick.
    pub velocity: Vec3,
}
impl PlayerView {
    /// `LivingEntity.getVisibilityPercent(level, looking)` before the visibility
    /// event and the clamp: sneaking, invisibility by armour cover, and the
    /// worn head's `mob_visibility` for the `looking` mob's type.
    pub(crate) fn visibility_percent(&self, looking: Species) -> f64 {
        let mut visibility = 1.0;
        if self.sneaking {
            visibility *= 0.8;
        }
        if self.invisible {
            visibility *= 0.7 * f64::from(self.armor_cover).max(0.1);
        }
        if let Some(head) = self.head.as_deref() {
            visibility *= f64::from(mob_visibility(head, looking));
        }
        visibility
    }
    /// `LivingEntity.hasEffect`, by id without namespace.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effects.contains(&effect)
    }
}
/// `Animal.finalizeSpawnChildFromBreeding`: draw only when mob drops are enabled.
pub fn breeding_experience(parent: &mut Mob, mob_drops: bool) -> Option<u32> {
    mob_drops.then(|| 1 + parent.random.next_int_bound(7).unwrap_or(0) as u32)
}

/// Read-only access to the live mobs outside the actor's current tick loan.
pub trait LiveMobs {
    fn find(&self, id: u32) -> Option<&Mob>;
    /// Visit each mob in the disjoint loan, without allocating a snapshot.
    fn for_each(&self, visitor: &mut dyn FnMut(&Mob));
}
#[derive(Clone)]
pub struct MobWorld<'a> {
    pub mob_maps: &'a crate::neoforge_mob_maps::NeoForgeMobMaps,
    pub professions: &'a villager::ResolvedProfessions,
    /// The player currently trading with a villager, read at the work step.
    pub trading_players: Option<&'a dyn villager_brain::TradingPlayers>,
    /// What the motion value hooks are given: the loop context of the side that
    /// ticks these mobs.
    pub loop_context: &'a sunrise_world::native_load_context::LoopContext,
    /// The side's level data beyond blocks: weather, features, tags and block entities.
    pub side: &'a dyn crate::motion::SideLevel,
    /// The world's frozen variant registries, lent by whoever builds the mob world: a dry
    /// test or probe side passes none, so absence stays real and block contact never names
    /// the mob module.
    pub variant_tables: Option<&'a crate::mobs::variants::VariantTables>,
    pub world: &'a World,
    pub registry: &'a sunrise_world::registry::BlockRegistry,
    pub facts: &'a BlockFacts,
    /// Fluid states and flow facts, for the currents that push mobs.
    pub fluid_tables: &'a crate::motion::FluidResources,
    /// The owning side's attribute definitions for species-specific writes.
    pub attributes: &'a Arc<sunrise_world::attributes::entity::Catalog>,
    pub movement: &'a sunrise_world::movement_properties::BoundMovementProperties,
    pub collision: &'a BlockCollisionRegistry<'a>,
    pub suffocation: &'a sunrise_world::suffocation::SuffocationRegistry<'a>,
    pub data: &'a MobData,
    pub player: Option<PlayerView>,
    /// Switchable per-tick player views, present only when target listeners
    /// can redirect a mob to a different real player.
    pub player_selection: Option<&'a player_selection::PlayerSelection>,
    /// The uuid and entity id of the player whose view `player` is (#1077):
    /// captured once where the tick lends its player — the game's own, or the
    /// guest a server's mob sees — so a goal resolves that player without a
    /// scan, and a fake player's view resolves as none. None when `player` is
    /// None.
    pub player_identity: Option<([i32; 4], u32)>,
    /// `getKnownMovement` of a mob's controlling player passenger, if any.
    pub controlling_player_movement: Option<Vec3>,
    /// `getNearestPlayer(mob, -1)`: where the nearest non-spectator of every
    /// player in the level stands, alive or not (the despawn distance).
    pub nearest_player: Option<Vec3>,
    pub others: &'a [Seen],
    /// Retained passenger objects for topology only, never targets or colliders.
    pub passenger_objects: &'a [Seen],
    /// Disjoint live mob state, available only while an actor is ticked.
    pub live_mobs: Option<&'a dyn LiveMobs>,
    /// The separately simulated dragon, visible to revenge and melee goals.
    pub dragon: Option<(u32, TargetInfo)>,
    /// The separately simulated armor stands (`LivingEntity` causes for `Warden.hurtServer`).
    pub armor_stands: &'a [crate::entities::ArmorStand],
    /// The boats and rafts a lead can hang on (`Holder::Boat`): id and state.
    pub leash_boats: &'a [(u32, leash::HolderState)],
    /// `others` by position, when the caller keeps one (the mob ticks).
    pub others_grid: Option<&'a seen_grid::SeenGrid>,
    /// Where each id stands in `others`, when the caller keeps one.
    pub others_index: Option<&'a crate::fast_hash::FxHashMap<u32, u32>>,
    /// The slots of `others` holding a villager, in order, when the caller
    /// keeps them (the mob ticks: a slot keeps its mob, and its species, all
    /// tick). Each zombie looking for a village read every slot.
    pub others_villagers: Option<&'a [u32]>,
    /// The slots of `others` that may stop a moving mob
    /// ([`Seen::may_block_mobs`]), when the caller keeps them; None: any.
    pub others_solid: Option<&'a [u32]>,
    pub daylight: bool,
    /// The `gameplay/monsters_burn` attribute: the overworld day timeline's
    /// step track, false in every other dimension.
    pub monsters_burn: bool,
    pub game_time: i64,
    pub day_time: i64,
    pub raining: bool,
    pub thundering: bool,
    pub level: sunrise_core::LevelKey,
    pub block_tags: &'a HashMap<String, std::collections::HashSet<String>>,
    /// [`crate::items::BlockTagFlags`] bits by block state id: the tags the
    /// mob code asks about by name (`minecraft:climbable`, `minecraft:fire`
    /// and the rest), so a tick tests a bit instead of hashing two strings.
    /// Empty in a view built without a catalog: every flag reads false.
    pub block_tag_flags: &'a [u16],
    /// Each block's `fallOn` rule (the player's landing registry).
    pub landing: &'a sunrise_world::block_landing::BlockLandingRegistry,
    pub biomes: &'a crate::biome::Biomes,
    /// The `mob_griefing` game rule.
    pub mob_griefing: bool,
    /// The `universal_anger` game rule (`NeutralMob.isAngryAtAllPlayers`).
    pub universal_anger: bool,
    /// The `pvp` game rule (`ServerLevel.isPvpAllowed`).
    pub pvp: bool,
    /// The `mob_drops` game rule (`shouldDropLoot`).
    pub mob_drops: bool,
    /// The `max_entity_cramming` game rule.
    pub max_entity_cramming: i32,
    /// `getCurrentDifficultyAt` at the mob being ticked (near the player
    /// outside the mob tick).
    pub difficulty: spawning::LocalDifficulty,
    /// The level's dimension type.
    pub dimension_type: &'a sunrise_world::dimension_type::DimensionFacts,
    /// The world seed (slime chunks).
    pub world_seed: i64,
    /// `Level.getSeaLevel` (63 in the overworld, -63 in a flat world).
    pub sea_level: i32,
    /// The scoreboard teams of the player and the mobs (collision rules),
    /// shared: the mob ticks build them once a tick, not once a mob.
    pub teams: std::sync::Arc<Teams<'a>>,
    /// Item data (max stack sizes), when the host has it.
    pub items: Option<&'a crate::items::Items>,
    /// `ChestBlockEntity.getOpenCount`: the players with each chest open.
    pub lid_openers: &'a HashMap<(i32, i32, i32), i32>,
    /// What a content mod's effects do, on a server (None on a client).
    pub mod_effects: Option<&'a dyn ModEffectTicks>,
    /// The mod hooks the AI asks mid-tick, on a server where a mod listens
    /// (None otherwise: the AI asks nothing).
    pub mob_hooks: Option<&'a dyn MobHooks>,
    /// The goal view's facts (#1077), on the native-authoritative side where
    /// a mod attached an entity part (None otherwise: no mod goal runs).
    pub goal_host: Option<&'a dyn part_goals::GoalHost>,
    /// Whether a listener can cancel animal taming.
    pub asks_animal_tame: bool,
    /// Whether a listener can cancel a mob's block destruction.
    pub asks_living_destroy_block: bool,
    /// Whether a server listener can cancel baby spawning.
    pub asks_baby_spawn: bool,
    /// `Level.getEntity(uuid)`, for the UUIDs a mob kept of entities that were
    /// not in the level (a warden's anger, `AngerManagement.angerByUuid`).
    /// None: this world keeps no entity UUIDs, so nothing is resolved.
    pub who_lookup: Option<&'a dyn WhoLookup>,
    /// The level's world border, whose walls stop a mob's moves
    /// (`Entity.collectColliders`); None: nothing stops them there.
    pub border: Option<&'a sunrise_core::geometry::border::BorderGeometry>,
    pub section_writer: Option<living::section_writes::Observer>,
}

impl<'a> MobWorld<'a> {
    /// The variant registries lent when this world was built, typed for the mob code.
    pub fn variant_tables(&self) -> Option<&'a crate::mobs::variants::VariantTables> {
        self.variant_tables
    }
}
/// The read-only decision from a registered effect's native tick Parts.
pub struct ModEffectTick {
    /// False ends the effect before its countdown, after applying its actions.
    pub keep: bool,
    pub actions: Vec<MobEffectAction>,
}

/// A write to the ticking mob, with damage resolved by the owning registry.
#[derive(Debug)]
pub enum MobEffectAction {
    Heal(f32),
    Hurt(DamageKind, f32),
}

/// `MobEffectInstance.tickServer` for a content mod's effect: its
/// `shouldApplyEffectTickThisTick` and `applyEffectTick`, which the game's
/// native mods answer. The mob's tick applies their queued actions.
pub trait ModEffectTicks {
    fn tick_mod_effect(
        &self,
        effect: usize,
        mob: &Mob,
        tick_count: i32,
        amplifier: i32,
    ) -> ModEffectTick;
    /// `MobEffectEvent.Expired`: `mob`'s `effect` (`amplifier` from 0)
    /// counted down to nothing. A mod that cancels refuses the expiry: the
    /// effect stays at no ticks and asks again next tick.
    fn effect_expired(&self, mob: u32, effect: usize, amplifier: i32, cancel: &mut bool);
}
mod mob_hooks;
pub use mob_hooks::MobHooks;
/// Outcome of a target-change event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetChange {
    /// Apply the resulting target.
    Set(Option<Who>),
    /// Keep the previous target.
    Keep,
}
impl MobWorld<'_> {
    /// Whether this breeding action must meet the listener before either parent cools down.
    pub(crate) fn asks_live_birth(&self, species: Species) -> bool {
        self.asks_baby_spawn
            && finalize::ageable(species)
            && !matches!(species, Species::Turtle | Species::Frog | Species::Sniffer)
    }
    /// The currently selected player view. The ordinary tick uses `player`;
    /// target-change callbacks can switch a scoped selection during a tick.
    pub fn selected_player(&self) -> Option<&PlayerView> {
        match self.player_selection {
            Some(selection) => selection.selected().map(|player| &player.view),
            None => self.player.as_ref(),
        }
    }

    /// UUID and entity ID of the currently selected player, if any.
    pub fn selected_player_identity(&self) -> Option<([i32; 4], u32)> {
        match self.player_selection {
            Some(selection) => selection
                .selected()
                .map(|player| (player.view.uuid, player.entity_id)),
            None => self.player_identity,
        }
    }

    /// Capture a player-directed event's recipient after a listener switches
    /// the selected player. Before the first switch retain the plain event and
    /// the existing allocation-free routing path.
    pub fn route_player_event(&self, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && let Some(selection) = self.player_selection
            && selection.has_switched()
            && let Some(player) = selection.selected()
        {
            return MobEvent::ForPlayer {
                conn: player.connection,
                event: Box::new(event),
            };
        }
        event
    }

    /// Keep a mount's rider as the recipient even when a target-change hook
    /// redirects the mount to a different player later in the same tick.
    /// Before any switch the existing allocation-free routing is unchanged.
    pub(crate) fn route_rider_event(&self, mount: u32, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && let Some(selection) = self.player_selection
            && selection.has_switched()
            && let Some(rider) = selection.rider(mount).or_else(|| selection.initial())
        {
            return MobEvent::ForPlayer {
                conn: rider.connection,
                event: Box::new(event),
            };
        }
        event
    }

    /// Dispatch a proposed AI target change, validating a substituted target.
    pub(crate) fn change_target(
        &self,
        mob: &mut Mob,
        is_brain: bool,
        target: Option<Who>,
    ) -> TargetChange {
        let Some(hooks) = self.mob_hooks else {
            return TargetChange::Set(target);
        };
        match hooks.living_change_target(mob, self, is_brain, target) {
            TargetChange::Set(Some(who))
                if Some(who) != target && self.target_info(who).is_none() =>
            {
                TargetChange::Keep
            }
            change => change,
        }
    }
    /// Whether a mob may grief here at all: the rule, or a mod that may say
    /// yes against it.
    pub(crate) fn griefing_possible(&self) -> bool {
        self.mob_griefing || self.mob_hooks.is_some_and(|hooks| hooks.grief_hooked())
    }
    /// `EventHooks.canEntityGrief(level, mob)`: the `mob_griefing` rule, or
    /// what a mod answers for this mob (`native_entity_mob_griefing`); the
    /// places vanilla reads the rule with no entity still read `mob_griefing`.
    pub fn can_grief(&self, mob: u32) -> bool {
        match self.mob_hooks {
            Some(hooks) => hooks.can_grief(mob, self.mob_griefing),
            None => self.mob_griefing,
        }
    }
    /// `LivingEntity.getVisibilityPercent(level, looking)` of the player `p`:
    /// `visibility` holds vanilla's factors; NeoForge's `LivingVisibilityEvent`
    /// scales it last, before the clamp to 0..=10.
    pub fn player_visibility(&self, p: &PlayerView, looking: u32, visibility: f64) -> f64 {
        let visibility = match self.mob_hooks {
            Some(hooks) => hooks.living_visibility(p, looking, visibility),
            None => visibility,
        };
        visibility.clamp(0.0, 10.0)
    }
}
/// `Level.getEntity(UUID)` for a reference a mob stored: the entity that UUID
/// names while it is in the level, never some other entity as a stand-in. Only
/// the game layer keeps entity UUIDs, so it answers this (`Game::who_by_uuid`)
/// and the mob layer reaches it through `MobWorld`.
pub trait WhoLookup {
    fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who>;
    /// The identity of a particular live mob, including the one lent out for this tick.
    fn mob_uuid(&self, id: u32) -> Option<[i32; 4]>;
}
/// `Entity.getTeam` of the player and of the mobs on a team.
#[derive(Clone, Debug, Default)]
pub struct Teams<'a> {
    pub player: Option<&'a crate::scoreboard::Team>,
    pub mobs: HashMap<u32, &'a crate::scoreboard::Team>,
    /// Each real player of the level on a team, host and guests, by entity id.
    pub players: HashMap<u32, &'a crate::scoreboard::Team>,
}
impl<'a> Teams<'a> {
    pub fn of(&self, who: Who) -> Option<&'a crate::scoreboard::Team> {
        match who {
            Who::Player => self.player,
            Who::Mob(id) => self.mobs.get(&id).copied(),
        }
    }
    /// The team of the real player with this entity id.
    pub(crate) fn of_player(&self, id: u32) -> Option<&'a crate::scoreboard::Team> {
        self.players.get(&id).copied()
    }
}
/// `InfestedMobEffect.onMobHurt`'s draws from the bearer's random
/// (`mob.getRandom()`): a 10% chance of one or two silverfish, each thrown
/// along `look` (`spawnSilverfish`). Their velocities; none when the chance
/// fails.
pub fn infested_silverfish(random: &mut LegacyRandom, look: [f64; 3]) -> Vec<Vec3> {
    if random.next_float() > 0.1 {
        return Vec::new();
    }
    let count = 1 + random.next_int_bound(2).unwrap_or(0);
    (0..count)
        .map(|_| {
            // Mth.randomBetween(-PI / 2, PI / 2), then in floats (JOML
            // Vector3f): the look direction `.mul(0.3f).mul(1, 1.5f, 1)`,
            // `.rotateY(angle)`.
            let half = std::f32::consts::FRAC_PI_2;
            let angle = random.next_float() * (2.0 * half) - half;
            let sin = sunrise_assets::math::joml_sin(angle);
            let cos = sunrise_assets::math::cos_from_sin(sin, angle);
            let x = look[0] as f32 * 0.3;
            let y = look[1] as f32 * 0.3 * 1.5;
            let z = look[2] as f32 * 0.3;
            Vec3::new(
                f64::from(x * cos + z * sin),
                f64::from(y),
                f64::from(-x * sin + z * cos),
            )
        })
        .collect()
}
pub use crate::motion::entity_random;
/// The own random (`Entity.random`) of a living entity the server makes, as
/// `LivingEntity.<init>` leaves it: its first two draws made the UUID
/// (`Mth.createInsecureUUID`), returned here, then the kind's constructor draws its synced data and yaw in `constructor_draws`.
pub fn living_random() -> (LegacyRandom, [i32; 4]) {
    let mut random = crate::random_source::entity();
    let uuid = crate::save::insecure_uuid(&mut random);
    (random, uuid)
}
impl Mob {
    /// A mob as its authoritative side builds it — spawned, or loaded from a
    /// chunk (`Mob.finalizeSpawn` runs around it): the species' own goals. The
    /// goals every mod part attached to its type (#1077) join at
    /// [`Self::attach_mod_parts`], where the game constructs the mob.
    pub fn new(id: u32, kind: Arc<MobType>, position: Vec3, yaw: f32) -> Self {
        Self::with_random(id, kind, position, yaw, entity_random(id, position))
    }
    pub fn with_random(
        id: u32,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
        random: LegacyRandom,
    ) -> Self {
        let mut mob = Self::remote_with_random(id, kind, position, yaw, random);
        mob.attach_mod_parts();
        mob
    }
    /// Stage the server-only goals and behaviors after the mob has its
    /// runtime id. A deferred NBT load can read geometry before taking an id.
    /// The owning `Game` flushes staged registrations with a scoped server host.
    pub fn attach_mod_parts(&mut self) {
        self.staged_parts.authoritative = true;
        if mod_api::__private::entity_part_hooked(
            mod_api::HookId::RegisterGoals,
            "register_goals",
            &self.kind.id,
        ) {
            self.stage_mod_goals();
        }
        self.stage_initial_mod_behaviors();
    }
    /// Stage a `register_goals` dispatch for this mob's current selectors.
    pub fn stage_mod_goals(&mut self) {
        self.staged_parts.authoritative = true;
        self.staged_parts.goal_generation = self.staged_parts.goal_generation.wrapping_add(1);
        self.staged_parts.pending_goals = Some(self.staged_parts.goal_generation);
    }
    /// Stage construction-time `register_behaviors`: `NoBrain` for species with no
    /// brain, or the already-built brain for species whose brain is constructed inside
    /// `ai::register` (warden, axolotl, tadpole). Lazy-brain species stage when their
    /// brain is built.
    fn stage_initial_mod_behaviors(&mut self) {
        if !mod_api::__private::entity_part_hooked(
            mod_api::HookId::RegisterBehaviors,
            "register_behaviors",
            &self.kind.id,
        ) {
            return;
        }
        let target = if !mod_behaviors::has_brain(self.species()) {
            Some(mod_behaviors::BehaviorTarget::NoBrain)
        } else if let Some(warden) = self.extra.warden.as_ref() {
            Some(mod_behaviors::BehaviorTarget::Warden(
                warden.brain.generation,
            ))
        } else if let Some(animal) = self.extra.animal_brain.as_ref() {
            Some(mod_behaviors::BehaviorTarget::Animal(animal.generation))
        } else if let Some(monster) = self.extra.brain.as_ref() {
            Some(mod_behaviors::BehaviorTarget::Monster(monster.generation))
        } else {
            villager::ext(self)
                .and_then(|e| e.brain.as_ref())
                .map(|b| mod_behaviors::BehaviorTarget::Villager(b.generation))
        };
        if let Some(target) = target {
            self.staged_parts.pending_behaviors = Some(target);
        }
    }
    /// Allocate the next brain generation token on this mob.
    pub(crate) fn next_brain_generation(&mut self) -> u64 {
        self.staged_parts.brain_generation = self.staged_parts.brain_generation.wrapping_add(1);
        self.staged_parts.brain_generation
    }
    /// Stage `register_behaviors` for a freshly built or rebuilt brain when this mob
    /// is authoritative and at least one part subscribed to `register_behaviors` is
    /// attached to its entity type.
    pub(crate) fn stage_brain_behaviors(&mut self, target: mod_behaviors::BehaviorTarget) {
        if self.staged_parts.authoritative
            && mod_api::__private::entity_part_hooked(
                mod_api::HookId::RegisterBehaviors,
                "register_behaviors",
                &self.kind.id,
            )
        {
            self.staged_parts.pending_behaviors = Some(target);
        }
    }
    /// Whether this mob has staged `register_goals` or `register_behaviors` waiting
    /// for the owning server `Game`.
    pub fn has_pending_mod_parts(&self) -> bool {
        self.staged_parts.pending_goals.is_some() || self.staged_parts.pending_behaviors.is_some()
    }
    /// The same construction without the mod parts' goals: a client's copy of
    /// a server's mob, from its spawn packet. The species' goals stand — the
    /// client's own reads of its copy ask them — but a mod part's
    /// `register_goals` runs nowhere here: the authoritative side already ran
    /// it for the mob itself, and a copy's would only allocate goal state no
    /// tick runs (#1077).
    pub fn new_remote(id: u32, kind: Arc<MobType>, position: Vec3, yaw: f32) -> Self {
        Self::remote_with_random(id, kind, position, yaw, entity_random(id, position))
    }
    pub(crate) fn remote_with_random(
        id: u32,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
        random: LegacyRandom,
    ) -> Self {
        let mut mob = Self {
            attachment_lifetime: Default::default(),
            core: crate::entity_core::EntityCore::new(id, position, Vec3::ZERO),
            health: kind.max_health,
            previous: position,
            yaw,
            previous_yaw: yaw,
            body_yaw: yaw,
            previous_body_yaw: yaw,
            head_yaw: yaw,
            previous_head_yaw: yaw,
            head_pitch: 0.0,
            previous_head_pitch: 0.0,
            ground: Default::default(),
            vertical_collision_below: false,
            needs_sync: false,
            sync_position: false,
            movement_emission: None,
            hurt_time: 0,
            invulnerable: 0,
            invulnerable_time: 0,
            death_time: 0,
            impulse_grace_time: 0,
            age: 0,
            limb_position: 0.0,
            limb_speed: 0.0,
            previous_limb_speed: 0.0,
            swell: 0,
            previous_swell: 0,
            max_swell: 30,
            // Mob.ambientSoundTime starts at 0.
            ambient_timer: 0,
            fall_distance: 0.0,
            stuck_multiplier: Vec3::ZERO,
            piston: Default::default(),
            persistent: false,
            random,
            ai: Box::default(),
            staged_parts: StagedMobParts::default(),
            extra: Extra::default(),
            fluids: living::Fluids::default(),
            was_eye_in_water: false,
            first_tick: true,
            no_gravity: false,
            no_physics: false,
            standing_on: None,
            no_ai: false,
            silent: false,
            invulnerable_flag: false,
            attacker_aim: None,
            creative_attacker: false,
            projectile_motion: None,
            climbing: false,
            on_climbable: false,
            fire_ticks: 0,
            mod_fire_immune: false,
            ticks_frozen: 0,
            in_powder_snow: false,
            was_in_powder_snow: false,
            glowing: false,
            air: 300,
            last_hurt: 0.0,
            last_hurt_mob: None,
            absorption: 0.0,
            dealt_absorbed: 0,
            last_damage: None,
            accepted_hit: None,
            damage_completion: None,
            protected_hurt: None,
            hurt_paused: false,
            death_canceled: false,
            last_direct: None,
            combat: combat::Tracker::default(),
            removed: false,
            despawn: mod_api::Despawn::Default,
            custom_name: None,
            custom_name_text: None,
            name_visible: false,
            invisible: false,
            effects_dirty: true,
            anim: anim::AnimState::default(),
            rider: None,
            outbox: Vec::new(),
            skin: None,
            slim: false,
            cape: None,
            profile: None,
            random_textures: Default::default(),
            size_answer: None,
            attrs: Attrs {
                speed: kind.speed,
                attack_damage: kind.attack_damage,
                attack_knockback: kind.attack_knockback,
                max_health: kind.max_health,
                follow_range: kind.follow_range,
                knockback_resistance: kind.knockback_resistance,
                spawn_reinforcements: kind
                    .attributes
                    .get("minecraft:spawn_reinforcements")
                    .copied()
                    .unwrap_or(0.0),
                jump_strength: kind.jump_strength,
            },
            kind,
        };
        // setCanPickUpLoot(true) in the Villager, AbstractPiglin, Dolphin,
        // Fox and Panda constructors (an allay's is false until it holds
        // something: it overrides canPickUpLoot).
        mob.extra.pick_up_loot = matches!(
            mob.species(),
            Species::Villager
                | Species::Piglin
                | Species::PiglinBrute
                | Species::Dolphin
                | Species::Fox
                | Species::Panda
        );
        // Salmon.defineSynchedData: DATA_TYPE starts at Variant.DEFAULT (MEDIUM,
        // id 1), so a salmon finalizeSpawn never sized keeps the type's box.
        if mob.species() == Species::Salmon {
            mob.extra.variant = 1;
        }
        zombie_villager::constructor_draws(&mut mob);
        neutral_anger::init(&mut mob);
        // `Creeper.explosionRadius = 3` until a save or a command sets it.
        mob.extra.explosion_radius = 3;
        // The PathNavigation constructor: the base follow range.
        mob.ai.nav.max_visited_nodes = (mob.kind.follow_range * 16.0).floor() as i32;
        ai::register(&mut mob);
        mob
    }
    /// `Mob.canPickUpLoot`, with the overrides: an allay that holds
    /// something off its pickup cooldown, a sulfur cube with no block.
    pub fn can_pick_up_loot(&self) -> bool {
        match self.species() {
            Species::Allay => allay::can_pick_up_loot(self),
            Species::SulfurCube => !sulfur_cube::has_body(self),
            _ => self.extra.pick_up_loot,
        }
    }
    #[inline]
    /// `LivingEntity.getHitbox`: a rider's box starts no lower than its seat
    /// (`vehicle.getPassengerRidingPosition(this).y`).
    pub fn hitbox(&self) -> Aabb {
        self.hitbox_from_bounds(self.bounds())
    }

    fn hitbox_from_bounds(&self, bounds: Aabb) -> Aabb {
        match self.extra.seat.filter(|s| self.extra.mount == Some(s.0)) {
            Some((_, offset, _)) => {
                let (lo, hi) = (bounds.min_position(), bounds.max_position());
                let y = (self.core.position.y + offset).max(lo.y);
                Aabb::new(Vec3::new(lo.x, y, lo.z), hi)
            }
            None => bounds,
        }
    }
    /// `Mob.getAttackBoundingBox(range)`: its box, widened to its vehicle's
    /// (`vehicle`, when it rides) on x and z, grown by `range` on x and z.
    pub(crate) fn attack_box(&self, range: f64, vehicle: Option<Aabb>) -> Aabb {
        let b = self.bounds();
        let (mut lo, mut hi) = (b.min_position(), b.max_position());
        if let Some(vehicle) = vehicle.filter(|_| self.extra.mount.is_some()) {
            let (vlo, vhi) = (vehicle.min_position(), vehicle.max_position());
            lo = Vec3::new(lo.x.min(vlo.x), lo.y, lo.z.min(vlo.z));
            hi = Vec3::new(hi.x.max(vhi.x), hi.y, hi.z.max(vhi.z));
        }
        Aabb::new(lo, hi).inflate(Vec3::new(range, 0.0, range))
    }
    /// `positionRider` seated it on vehicle `id`: its own vehicle attachment
    /// and the vehicle's box, good while it rides that vehicle.
    pub fn seated(&mut self, id: u32, offset: f64, vehicle: Aabb) {
        self.extra.seat = Some((id, offset, vehicle));
    }
    pub fn bounds(&self) -> Aabb {
        self.bounds_at(self.core.position)
    }
    /// `canBeCollidedWith`'s kind of this mob: cheap, for [`crate::entity_solids::Solids::takes`].
    pub fn solid_kind(&self) -> crate::entity_solids::SolidKind {
        solid_kind(self.species())
    }
    /// This mob as an obstacle for [`crate::entity_solids::Solids`].
    pub fn solid_candidate(&self) -> crate::entity_solids::Candidate {
        crate::entity_solids::Candidate {
            id: self.core.id,
            kind: self.solid_kind(),
            bounds: self.bounds(),
            alive: self.alive(),
            removed: self.removed,
            baby: self.is_baby(),
            still: self.species() == Species::HappyGhast && happy_ghast::on_still_timeout(self),
            carrying: self.rider.is_some() || self.extra.rider.is_some(),
            pushable: self.pushable(),
            mount: self.extra.mount,
        }
    }
    /// `Entity.makeBoundingBox(position)`.
    #[inline]
    pub fn bounds_at(&self, position: Vec3) -> Aabb {
        // Shulker.makeBoundingBox: the lid's lift, not the dimensions.
        if self.kind.species == Species::Shulker {
            return shulker::bounds_at(self, position);
        }
        // `width()` and `height()` in one `dims()`: every box asked for (each
        // collision, push and cart test) read the whole size twice.
        let (width, height, _) = self.dims();
        let w = f64::from(width as f32) / 2.0;
        Aabb::new(
            Vec3::new(position.x - w, position.y, position.z - w),
            Vec3::new(
                position.x + w,
                position.y + f64::from(height as f32),
                position.z + w,
            ),
        )
    }
    /// `CombatTracker.recordDamage`: a hit that took `damage` health, with
    /// the fall it ends.
    pub fn record_damage(&mut self, source: Damage, damage: f32) {
        let entry = combat::Entry {
            source,
            damage,
            in_water: self.fluids.in_water,
            fall_distance: self.fall_distance as f32,
        };
        self.combat.record(entry, self.age);
    }
    #[inline]
    pub fn alive(&self) -> bool {
        self.health > 0.0
    }
    /// `Entity.isInvulnerable` (#916): the permanent `Invulnerable` flag or
    /// the temporary window `invulnerableTime > 0` — what damage refusal
    /// (`isInvulnerableToBase`) and enemy targeting (`canBeSeenAsEnemy`)
    /// both read.
    pub fn is_invulnerable(&self) -> bool {
        self.invulnerable_flag || self.invulnerable_time > 0
    }
    pub fn hostile(&self) -> bool {
        self.kind.category == "monster"
    }
    /// `instanceof Enemy`. The zombie horse, camel husk and zombie nautilus are in
    /// the monster category but extend `Animal`/`AbstractNautilus`, which do
    /// not implement `Enemy`.
    pub fn is_enemy(&self) -> bool {
        self.hostile()
            && !matches!(
                self.species(),
                Species::ZombieHorse | Species::CamelHusk | Species::ZombieNautilus
            )
    }
    #[inline]
    pub fn species(&self) -> Species {
        self.kind.species
    }
    /// Entity.getMaxAirSupply and the aquatic species' overrides.
    pub fn max_air_supply(&self) -> i32 {
        match self.species() {
            Species::Axolotl => axolotl::MAX_AIR,
            Species::Dolphin => 4800,
            _ => 300,
        }
    }
    /// `Mob.getMainArm`: the left arm when the mob is left-handed, a player's
    /// `mainHand` option for a player mob.
    pub fn main_arm_left(&self) -> bool {
        self.extra.main_hand_left || self.extra.left_handed
    }
    /// The player hit this mob (melee): LivingEntity.hurt with knockback.
    pub fn hurt(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        from: Option<[f64; 3]>,
    ) -> bool {
        let source = match from {
            Some(f) => Damage::player(f),
            None => Damage::of(DamageKind::Generic),
        };
        self.damage(level, amount, source)
    }
    /// LivingEntity.hurtServer: invulnerability frames, armor, knockback and
    /// the last-hurt-by bookkeeping goals read.
    /// `damage` of a blow whose causing entity is `aim` (`SulfurCube.knockback` reads it).
    pub fn damage_aimed(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        aim: Option<Aim>,
    ) -> bool {
        self.attacker_aim = aim;
        let hurt = self.damage(level, amount, source);
        self.attacker_aim = None;
        hurt
    }
    /// `hurtServer` of `amount` from `source` in `level`.
    pub fn damage(&mut self, level: &mut DamageLevel<'_>, amount: f32, source: Damage) -> bool {
        self.damage_with(level, amount, source, None)
    }
    /// `LivingEntity.hurtServer`'s partial mob adapter, with health reductions inline.
    /// `damage` by a source with a weapon: `armor_effectiveness` runs the
    /// weapon's armor-effectiveness enchantments (breach) over the armor fraction, with the
    /// victim's random. Requirements draw from the level.
    pub fn damage_with(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        armor_effectiveness: Option<&mut dyn FnMut(f32, &mut LegacyRandom) -> f32>,
    ) -> bool {
        // `Guardian.hurtServer`'s spikes answer its attacker before
        // `super.hurtServer`'s guards.
        hurt_by::before_hurt(self, &source);
        let mut passed_invulnerability = false;
        let hurt = self.hurt_server(
            level,
            amount,
            source,
            armor_effectiveness,
            &mut passed_invulnerability,
        );
        if !self.hurt_paused {
            self.finish_species_hurt(level, &source, passed_invulnerability);
        }
        hurt
    }

    fn finish_species_hurt(
        &mut self,
        level: &DamageLevel<'_>,
        source: &Damage,
        passed_invulnerability: bool,
    ) {
        // Enderman.hurtServer: the teleport roll follows super.hurtServer (even on cooldown).
        if self.species() == Species::Enderman && passed_invulnerability {
            enderman::after_hurt(self, source, level.attack().direct.is_some());
        }
        // Warden.hurtServer reacts regardless of whether super.hurtServer accepted.
        if self.species() == Species::Warden && !self.extra.client_side {
            warden::hurt(self, source, level.attack());
        }
    }
    /// `LivingEntity.hurtServer`: receive a hit, then run the accepted damage and reactions.
    fn hurt_server(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        armor_effectiveness: Option<&mut dyn FnMut(f32, &mut LegacyRandom) -> f32>,
        passed_invulnerability: &mut bool,
    ) -> bool {
        axolotl::before_damage(self, amount, &source);
        raider::note_hurt(self);
        // SulfurCube.hurtServer: the priming and a block's immune knockback
        // come before LivingEntity's checks, so a primed (invulnerable) cube
        // is still knocked about.
        if self.species() == Species::SulfurCube
            && !sulfur_cube::accepts_damage(self, level, &source, amount)
        {
            // `SulfurCube.hurtServer` returns true for the blows it shrugs off and only knocks
            // about, so `Player.attack` goes on with its extra knockback and its aftermath.
            return sulfur_cube::immune_to(&source);
        }
        // `Entity.hurt` on a client level does nothing: a client copy refuses before
        // any invulnerability observation or hook, as `refuses_damage` does for the rest.
        if self.extra.client_side {
            return false;
        }
        let reflected = self.reflected_fireball(&source, level.attack());
        let (immune, forced_allow) = self.invulnerable_to_attempt(level, &source);
        if immune || (!reflected && self.enchantment_immune(level, &source)) {
            return reflected;
        }
        *passed_invulnerability = true;
        if !self.alive() {
            return reflected;
        }
        if self.species() == Species::Creaking {
            match creaking::hurt_server(self, &source, level) {
                creaking::HurtOutcome::Proceed => {}
                creaking::HurtOutcome::Reacted => return true,
                creaking::HurtOutcome::Refused => return false,
            }
        }
        if !self.attacker_allows_damage(&source)
            || !ai::accepts_damage(self, &source, amount, level.attack())
        {
            return false;
        }
        // LivingEntity.hurtServer refuses fire before hooks and damage processing.
        if source.is_fire() && self.has_effect("minecraft:fire_resistance") {
            // Ghast.hurtServer reports success for a reflected fireball even
            // when LivingEntity refuses its health damage.
            return reflected;
        }
        // IronGolem.hurtServer: the crack level before the damage, compared after.
        let crackiness = (self.species() == Species::IronGolem).then(|| golem::crackiness(self));
        let mut amount = if reflected { 1000.0 } else { amount };
        if self.species() == Species::Armadillo {
            amount = armadillo::reduce_damage(self, amount);
        }
        // LivingEntity.hurtServer, past its guards: the hit's damage sequence starts, and
        // `LivingIncomingDamageEvent` may change or cancel it.
        let mut container = DamageContainer::new(amount);
        let victim = self.victim();
        if level.incoming_canceled(
            crate::health::Hurting::Mob(self, &source),
            victim,
            &mut container,
        ) {
            // Ghast.hurtServer: true for a reflected fireball whatever
            // super.hurtServer did.
            return reflected;
        }
        let hit = MobHurt {
            source,
            reflected,
            crackiness,
            forced_allow,
            container,
        };
        // The world write is part of waking, before even checking the hurt cooldown.
        if villager::sleeping(self) {
            if level.can_pause_mob_hurt() {
                self.pause_hurt(level, hit, HurtStage::Wake, MobHurtAction::Wake);
                return false;
            }
            level.wake_mob(self);
        }
        self.hurt_after_wake(level, hit, armor_effectiveness)
    }

    fn hurt_after_wake(
        &mut self,
        level: &mut DamageLevel<'_>,
        hit: MobHurt,
        armor_effectiveness: Option<&mut dyn FnMut(f32, &mut LegacyRandom) -> f32>,
    ) -> bool {
        let MobHurt {
            source,
            reflected,
            crackiness,
            forced_allow,
            mut container,
        } = hit;
        self.ai.no_action_time = 0;
        let mut amount = container.new_damage();
        if amount < 0.0 {
            amount = 0.0;
        }
        container.record_new_damage(amount);
        // LivingEntity.applyItemBlocking: no mob raises a blocking item, but a native
        // mod may block for it.
        let mut blocked = 0.0;
        let mut blocked_hit = false;
        if amount > 0.0
            && let Some(b) = level.shield_block(
                crate::health::Hurting::Mob(self, &source),
                amount,
                crate::health::no_block(amount),
            )
        {
            blocked = b.blocked_damage;
            blocked_hit = b.blocked;
            if b.blocked {
                container.record_shield_damage(b.shield_damage.max(0) as f32);
            }
        }
        amount -= blocked;
        container.record_block(blocked);
        container.record_new_damage(amount);
        // #damages_helmet: falling anvils, blocks and stalactites.
        if source.kind.damages_helmet() && self.extra.head_id().is_some() {
            amount *= 0.75;
            container.record_new_damage(amount);
        }
        // LivingEntity.hurtServer: `#freeze_hurts_extra_types` take five times.
        if source.kind.is_freezing()
            && matches!(
                self.species(),
                Species::Strider | Species::Blaze | Species::MagmaCube
            )
        {
            amount *= 5.0;
            container.record_new_damage(amount);
        }
        if !amount.is_finite() {
            amount = f32::MAX;
            container.record_new_damage(amount);
        }
        // LivingEntity.hurtServer: inside the hurt cooldown a hit is compared
        // with `lastHurt` by this incoming amount, before armor and Resistance,
        // and `actuallyHurt` gets only what it adds.
        let incoming = amount;
        // `#bypasses_cooldown` skips the comparison.
        let cooldown = self.invulnerable as f32 > 10.0 && !source.kind.bypasses_cooldown();
        container.record_should_cause_side_effects(!cooldown);
        let actually_hurt_argument = if cooldown {
            if incoming <= self.last_hurt {
                // `Ghast.hurtServer` returns true for a reflected large fireball
                // even when `super.hurtServer` refuses it on hurt cooldown.
                return reflected;
            }
            container.record_post_attack_invulnerability_ticks(self.invulnerable);
            let difference = incoming - self.last_hurt;
            amount = container.reduce(
                Reduction::Invulnerability,
                incoming,
                self.last_hurt,
                difference,
            );
            difference
        } else {
            incoming
        };
        // Wolf.actuallyHurt wears armor using the outer argument, not the container's
        // live damage, and skips LivingEntity.actuallyHurt entirely.
        let absorbed = self.wolf_armor_absorbs(&source);
        // LivingEntity.actuallyHurt asks the current predicate again, without
        // reporting a new attempt. Only the inner damage is skipped on refusal.
        let actually_hurt = !absorbed
            && (forced_allow || !self.base_damage_immune(level, &source))
            && (reflected || !self.enchantment_immune(level, &source));
        let mut reduced = ReducedHurt {
            amount,
            blocked,
            blocked_hit,
            incoming,
            cooldown,
            absorbed,
            actually_hurt,
            armor_hit: None,
            local_magic: amount,
        };
        let mut resisted_award = None;
        if absorbed {
            self.hurt_wolf_armor(actually_hurt_argument);
        } else if actually_hurt {
            // LivingEntity.getDamageAfterArmorAbsorb asks `hurtArmor` *before*
            // `CombatRules.getDamageAfterAbsorb`, so a worn piece wears by the
            // damage the armour, toughness and enchantment reductions have not
            // touched yet, and only a hit outside `#bypasses_armor` asks at all.
            reduced.armor_hit = (!source.bypasses_armor() && amount > 0.0).then_some(amount);
            let entered = amount;
            if !source.bypasses_armor() {
                let (armor, armor_toughness) = armor::values(self);
                let toughness = 2.0 + armor_toughness / 4.0;
                let effective = sunrise_world::living_damage::java_clamp_f32(
                    armor - amount / toughness,
                    armor * 0.2,
                    20.0,
                );
                let fraction = effective / 25.0;
                let fraction = if let Some(modify) = armor_effectiveness {
                    modify(fraction, level.random())
                } else {
                    let attack = level.attack();
                    level.armor_effectiveness(
                        crate::health::mob_source(&source, attack),
                        &self.kind.id,
                        (self.fall_distance, self.extra.fall_flying),
                        &mut self.random,
                        fraction,
                    )
                };
                amount *= 1.0 - sunrise_world::living_damage::java_clamp_f32(fraction, 0.0, 1.0);
            }
            // LivingEntity.actuallyHurt always sets Reduction::Armor (with 0.0 on #bypasses_armor).
            amount = container.reduce(Reduction::Armor, entered, entered - amount, amount);
            // LivingEntity.getDamageAfterMagicAbsorb: `#bypasses_effects` returns before both
            // Resistance and protection enchantments.
            // NeoForge's guarded protection site and the witch override both read the
            // method's local damage independently of what a modifier leaves in the container.
            let mut local_magic = amount;
            if !source.kind.bypasses_effects()
                && !source.kind.bypasses_resistance()
                && let Some(&StoredEffect { amplifier: amp, .. }) = self
                    .extra
                    .effects
                    .iter()
                    .find(|e| e.id == "minecraft:resistance")
            {
                let remainder = 25i32.wrapping_sub(amp.wrapping_add(1).wrapping_mul(5));
                local_magic = sunrise_world::living_damage::java_max_f32(
                    (amount * remainder as f32) / 25.0,
                    0.0,
                );
                let resisted = amount - local_magic;
                if resisted > 0.0 && resisted < sunrise_world::living_damage::STAT_LIMIT {
                    amount = container.reduce(Reduction::MobEffects, amount, resisted, local_magic);
                    if source.attacker == Some(Who::Player) && level.attack().attacker != 0 {
                        resisted_award = Some(MobHurtAction::AwardResistance {
                            player: level.attack().attacker as u32,
                            tenths: sunrise_core::jmath::round_f32(resisted * 10.0),
                        });
                    }
                }
            }
            reduced.amount = amount;
            reduced.local_magic = local_magic;
        }
        let hit = MobHurt {
            source,
            reflected,
            crackiness,
            forced_allow,
            container,
        };
        if let Some(action) = resisted_award
            && level.can_pause_mob_hurt()
        {
            self.pause_hurt(level, hit, HurtStage::AfterResistance(reduced), action);
            return false;
        }
        self.hurt_after_resistance(level, hit, reduced)
    }

    fn hurt_after_resistance(
        &mut self,
        level: &mut DamageLevel<'_>,
        hit: MobHurt,
        reduced: ReducedHurt,
    ) -> bool {
        let MobHurt {
            source,
            reflected,
            crackiness,
            mut container,
            ..
        } = hit;
        let ReducedHurt {
            mut amount,
            blocked,
            blocked_hit,
            incoming,
            cooldown,
            absorbed,
            actually_hurt,
            armor_hit,
            mut local_magic,
        } = reduced;
        let mut dealt = 0.0;
        let mut through = 0.0;
        if actually_hurt {
            if !source.kind.bypasses_effects() {
                if local_magic <= 0.0 {
                    local_magic = 0.0;
                } else if !source.kind.bypasses_enchantments() {
                    let epf = if let Some(items) = level.tags() {
                        let attack = level.attack();
                        let mut ctx = attack.enchantment_context(
                            crate::health::mob_source(&source, attack),
                            &self.kind.id,
                        );
                        ctx.this_motion = Some((self.fall_distance, self.extra.fall_flying));
                        let mut value = 0.0;
                        let equipment =
                            sunrise_core::equipment_slot::EquipmentSlot::ALL.map(|slot| {
                                finalize::equipment_slot(self, slot)
                                    .map(|piece| piece.project().into_owned())
                            });
                        for (piece, slot) in
                            equipment.iter().zip(sunrise_items::equipment::SLOT_NAMES)
                        {
                            if let Some(piece) = piece {
                                value = items.enchantments.equipment_protection(
                                    piece,
                                    slot,
                                    &ctx,
                                    level.random(),
                                    &mut self.random,
                                    value,
                                );
                            }
                        }
                        value
                    } else {
                        gear::protection(self, source.kind)
                    };
                    if epf > 0.0 {
                        local_magic *= 1.0 - epf.min(20.0) / 25.0;
                        amount = container.reduce(
                            Reduction::Enchantments,
                            amount,
                            amount - local_magic,
                            local_magic,
                        );
                    }
                }
            }
            if !container.uses_live_reductions() {
                amount = local_magic;
            }
            // Witch.getDamageAfterMagicAbsorb: none from its own doing, else
            // 85% less from `#witch_resistant_to`.
            if self.species() == Species::Witch {
                if source.attacker == Some(Who::Mob(self.core.id)) {
                    amount =
                        container.reduce(Reduction::InnateResistance, amount, local_magic, 0.0);
                } else if source.kind.witch_resistant_to() {
                    amount = container.reduce(
                        Reduction::InnateResistance,
                        amount,
                        local_magic * 0.85,
                        local_magic * 0.15,
                    );
                }
            }
            dealt = amount;
            container.record_new_damage(dealt);
            level.damage_pre(crate::health::Hurting::Mob(self, &source), &mut container);
            dealt = container.capture_inflicted();
            through = self.soak_hit(dealt, &source, &mut container);
            self.health -= through;
        }
        let mut knock = true;
        let window = cooldown;
        // The outer damage, not what `actuallyHurt` left, sets `lastHurt`.
        self.last_hurt = incoming;
        self.invulnerable = container.post_attack_invulnerability_ticks();
        if window {
            knock = false;
        } else {
            self.hurt_time = 10;
        }
        // LivingEntity.actuallyHurt: a hit that reaches the health is
        // recorded (`CombatTracker.recordDamage`), with the fall it ends;
        // Wolf.actuallyHurt keeps a hit its armor takes out of it.
        if !absorbed && dealt != 0.0 {
            self.record_damage(source, dealt);
        }
        container.record_health_damage(through);
        // LivingEntity.hurtArmor: `Horse` is the only mob that overrides it, and
        // it hands `doHurtEquipment` the body slot alone. A wolf's armour has
        // its own rule (`Wolf.actuallyHurt`, `hurt_wolf_armor`) and a player's
        // four pieces theirs, so the other "body slot" species — donkey, mule,
        // llama, camel, the skeleton and zombie horses — wear nothing.
        if let Some(damage) = armor_hit
            && self.species() == Species::Horse
            && self.extra.body_id().is_some()
        {
            let hurt = crate::health::mob_source(&source, level.attack());
            self.outbox.push(MobEvent::ArmorHurt {
                mob: self.core.id,
                amount: damage,
                source: crate::health::HurtSource {
                    damage_type: crate::health::source_damage_type(source),
                    causing: hurt.causing,
                    direct: hurt.direct,
                    direct_type: None,
                    position: hurt.position,
                },
            });
        }
        // Animal.actuallyHurt: damage taken ends love mode (`resetLove`);
        // Wolf.actuallyHurt does not call super.actuallyHurt when wolf armor absorbs.
        if !absorbed && drops::is_animal(self.species()) {
            self.extra.in_love = 0;
        }
        // A hit blocked whole is not a success: vanilla records the source and runs the
        // effects' `onMobHurt` only for a success.
        let success = blocked <= 0.0 || incoming > 0.0;
        if success {
            self.last_damage = Some((source, i64::from(self.age)));
        }
        self.last_direct = None;
        hurt_by::resolve(self, &source);
        level.accepted_mob_hit(self, &source);
        if knock && !blocked_hit && self.species() == Species::Villager {
            let attacker = level.attack().attacker;
            let cause = match source.attacker {
                Some(Who::Mob(id)) => Some(id as i32),
                Some(Who::Player) if attacker != 0 => Some(attacker),
                _ => None,
            };
            villager::ext_mut(self).pending_hurt_damage = Some((source, cause));
        }
        // dealDefaultKnockback, unless the damage type is tagged no_knockback or
        // the hit was blocked whole; a source without a position knocks in a
        // random direction.
        if knock && !source.no_knockback() && !(blocked > 0.0 && incoming <= 0.0) {
            // dealDefaultKnockback: a projectile knocks the way it travelled
            // (`calculateHorizontalHurtKnockbackDirection`), else from the source's position.
            let (dx, dz) = match self.projectile_motion {
                Some([x, z]) => (-x, -z),
                None => source.from.map_or((0.0, 0.0), |f| {
                    (f[0] - self.core.position.x, f[2] - self.core.position.z)
                }),
            };
            self.knockback(level, f64::from(0.4f32), dx, dz, &source, incoming);
        }
        ai::after_hurt(self, &source);
        let protection = if self.health <= 0.0 {
            self.health = 0.0;
            self.use_death_protection(level, &source)
        } else {
            None
        };
        self.remember_accepted_hit(level, &source, success);
        let tail = HurtTail {
            knock,
            absorbed,
            crackiness,
            kind: source.kind,
            success,
        };
        if let Some((stack, effects)) = protection {
            let post = level
                .finish_damage(crate::health::Hurting::Mob(self, &source), container, true)
                .and_then(|completion| completion.post);
            self.protected_hurt = Some(Box::new(ProtectedHurt {
                stack,
                effects,
                tail,
                post,
            }));
        } else {
            self.finish_hurt_before_post(tail, level.variants());
            // The last of `LivingEntity.hurtServer`: Post also runs for a hit taking no health.
            // A killing hit's owner runs it after die, including when death is vetoed.
            self.damage_completion = level.finish_damage(
                crate::health::Hurting::Mob(self, &source),
                container,
                self.health <= 0.0,
            );
            self.finish_species_hurt_tail(success);
        }
        // Squid.hurtServer (also GlowSquid's result): parent health damage has
        // happened, but without a last living attacker the subclass returns false.
        // Ghast.hurtServer returns true for a reflected large fireball whatever
        // super.hurtServer did.
        (success || reflected)
            && (!matches!(self.species(), Species::Squid | Species::GlowSquid)
                || self.ai.last_hurt_by.is_some())
    }
    fn finish_hurt_before_post(
        &mut self,
        tail: HurtTail,
        variants: Option<&variants::VariantTables>,
    ) {
        let HurtTail {
            knock,
            absorbed,
            crackiness,
            kind,
            success,
        } = tail;
        if knock {
            // playHurtSound (Mob: also resets the ambient sound clock) or the
            // death sound: makeSound draws the voice pitch whenever there is a sound.
            let dead = !self.alive();
            let sound_kind = if dead { "death" } else { "hurt" };
            // Wolf.getHurtSound: the armor's own sound when it takes the hit;
            // otherwise Wolf.getHurtSound/getDeathSound and Cat.getHurtSound/getDeathSound
            // read the world's sound variant table, as do Pig, Cow and Chicken's
            // (a pet without a variant table has no sound, like theirs).
            // A content type's declared hurt or death slot replaces the template's
            // `getHurtSound`/`getDeathSound`, variant sets included.
            let declared = matches!(
                if dead {
                    self.kind.sound_overrides.death
                } else {
                    self.kind.sound_overrides.hurt
                },
                entity_sounds::Selection::Id(_) | entity_sounds::Selection::Mute
            );
            let variant_sound = if absorbed || declared {
                None
            } else {
                match self.species() {
                    Species::Wolf => Some(ai::wolf_sound(self, variants, sound_kind).unwrap_or("")),
                    Species::Cat => Some(ai::cat_sound(self, variants, sound_kind).unwrap_or("")),
                    Species::Pig | Species::Cow | Species::Chicken => {
                        Some(ai::farm_sound(self, variants, sound_kind).unwrap_or(""))
                    }
                    _ => None,
                }
            };
            let sound = if absorbed {
                "item.wolf_armor.damage"
            } else if variant_sound.is_some() {
                ""
            } else {
                entity_sounds::voices(self)[if dead { 2 } else { 1 }]
            };
            if !dead {
                self.ambient_timer = self.ambient_interval().wrapping_neg();
            }
            let at = self.core.position.components();
            let voice = if let Some(id) = variant_sound {
                if id.is_empty() {
                    None
                } else {
                    let pitch = self.voice_pitch();
                    (!self.silent).then(|| {
                        MobEvent::SoundId(
                            entity_sounds::full_id(id).into_owned(),
                            at,
                            ai::sound_volume(self),
                            pitch,
                        )
                    })
                }
            } else if sound.is_empty() {
                None
            } else {
                let pitch = self.voice_pitch();
                (!self.silent).then(|| MobEvent::Sound(sound, at, ai::sound_volume(self), pitch))
            };
            // playSecondaryHurtSound: a thorns hit sounds where the mob
            // stands, silent or not.
            let thorns = kind.is("minecraft:thorns").then_some(villager::HurtSound(
                "enchant.thorns.hit",
                at,
                1.0,
                1.0,
            ));
            if self.species() == Species::Villager {
                let voice = match voice {
                    Some(MobEvent::Sound(name, at, volume, pitch)) => {
                        Some(villager::HurtSound(name, at, volume, pitch))
                    }
                    _ => None,
                };
                villager::ext_mut(self).pending_hurt_sounds = [voice, thorns];
            } else {
                if let Some(event) = voice {
                    self.outbox.push(event);
                }
                if let Some(villager::HurtSound(name, at, volume, pitch)) = thorns {
                    self.outbox.push(MobEvent::Sound(name, at, volume, pitch));
                }
            }
        }
        // IronGolem.hurtServer: a new crack level plays the damage sound.
        if let Some(before) = crackiness
            && before != golem::crackiness(self)
            && !self.silent
        {
            let at = [
                self.core.position.x,
                self.core.position.y,
                self.core.position.z,
            ];
            self.outbox
                .push(MobEvent::Sound("entity.iron_golem.damage", at, 1.0, 1.0));
        }
        // LivingEntity.hurtServer ends with MobEffectInstance.onMobHurt, so
        // Infested draws from the mob's random here, before a subclass's own
        // draws after `super.hurtServer` (an enderman's or a shulker's
        // teleport), and its silverfish come out where the mob was hurt.
        if success && self.has_effect("minecraft:infested") {
            let look = self.view_vector();
            let velocities = infested_silverfish(&mut self.random, look);
            if !velocities.is_empty() {
                let at = [
                    self.core.position.x,
                    self.core.position.y + f64::from(self.height()) / 2.0,
                    self.core.position.z,
                ];
                self.outbox.push(MobEvent::Infested { at, velocities });
            }
        }
    }
    fn finish_species_hurt_tail(&mut self, success: bool) {
        // Shulker.hurtServer: the low-health teleport roll after `super.hurtServer`.
        if success && self.species() == Species::Shulker {
            shulker::after_hurt(self);
        }
        // Squid.hurtServer: a squid hurt after a living entity hit it squirts ink.
        if matches!(self.species(), Species::Squid | Species::GlowSquid)
            && self.ai.last_hurt_by.is_some()
        {
            aquatic::spawn_ink(self);
        }
        // AbstractHorse.hurtServer: the rear roll after the hurt.
        if equine::is_equine(self.species()) {
            equine::after_hurt_server(self);
        }
        // GlowSquid.hurtServer dims the squid only when Squid.hurtServer took the
        // hit, which it reports only for a living entity's blow: environmental
        // damage (suffocation, a campfire, drying out) leaves the glow alone.
        if self.species() == Species::GlowSquid && self.ai.last_hurt_by.is_some() {
            aquatic::hurt_server(self);
        }
    }
    pub fn take_protected_hurt(&mut self) -> Option<Box<ProtectedHurt>> {
        self.protected_hurt.take()
    }
    pub fn has_protected_hurt(&self) -> bool {
        self.protected_hurt.is_some()
    }
    /// `damage` by a source whose direct entity is `direct` (an entity type id), which `source`
    /// cannot carry: `DamageSources.indirectMagic(potion or cloud, owner)`.
    pub fn damage_by(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        direct: &'static str,
    ) -> bool {
        // Enderman.hurtServer: only a thrown potion skips the teleport draw;
        // a lingering cloud's `indirect_magic` goes through it.
        let cloud = self.species() == Species::Enderman
            && direct == "minecraft:area_effect_cloud"
            && !self.removed
            && !self.is_invulnerable_to(&source);
        let hurt = self.damage(level, amount, source);
        if self.hurt_paused {
            level.paused_mob_hurt().direct_tail = Some((direct, cloud));
        } else {
            self.finish_damage_by(hurt, &source, direct, cloud);
        }
        hurt
    }

    fn finish_damage_by(&mut self, hurt: bool, source: &Damage, direct: &'static str, cloud: bool) {
        if cloud {
            enderman::teleport_chance(self, source);
        }
        if hurt {
            self.last_direct = Some(direct);
        }
    }
    /// `Wolf.canArmorAbsorb`: it wears wolf armor and the damage type is not
    /// in `#bypasses_wolf_armor` (drowning, magic, thorns, in a wall, out of
    /// the world and the untyped kills).
    fn wolf_armor_absorbs(&self, source: &Damage) -> bool {
        self.species() == Species::Wolf
            && self.extra.body_id() == Some("minecraft:wolf_armor")
            && !match source.kind {
                DamageKind::Named(named) => named.has(NamedDamage::BYPASSES_WOLF_ARMOR),
                kind => matches!(
                    kind,
                    DamageKind::Drown
                        | DamageKind::Magic
                        | DamageKind::IndirectMagic
                        | DamageKind::InWall
                        | DamageKind::Thorns
                        | DamageKind::OutOfWorld
                        | DamageKind::Cramming
                        | DamageKind::Generic
                        | DamageKind::GenericKill
                        | DamageKind::OutsideBorder
                        | DamageKind::Starve
                        | DamageKind::Wither
                ),
            }
    }
    /// `Wolf.actuallyHurt`: the armor loses `ceil(damage)` durability, cracks
    /// at `Crackiness.WOLF_ARMOR` steps and breaks at its maximum.
    fn hurt_wolf_armor(&mut self, damage: f32) {
        let crack = |lost: i32| {
            let left = (WOLF_ARMOR_DURABILITY - lost) as f32 / WOLF_ARMOR_DURABILITY as f32;
            [0.95_f32, 0.69, 0.32].iter().filter(|t| left < **t).count()
        };
        let before = self.extra.body_damage();
        let after = before + damage.ceil() as i32;
        let at = [
            self.core.position.x,
            self.core.position.y,
            self.core.position.z,
        ];
        if after >= WOLF_ARMOR_DURABILITY {
            self.extra.set_body_stack(None);
            self.outbox
                .push(MobEvent::Sound("item.wolf_armor.break", at, 1.0, 1.0));
        } else {
            self.extra.set_body_damage(after);
            if crack(before) != crack(after) {
                self.outbox
                    .push(MobEvent::Sound("item.wolf_armor.crack", at, 1.0, 1.0));
                // Twenty scutes fly off, a block above the wolf's feet.
                self.outbox.push(MobEvent::ItemParticles {
                    item: "minecraft:armadillo_scute",
                    at: [at[0], at[1] + 1.0, at[2]],
                    spread: [0.2, 0.1, 0.2],
                    speed: 0.1,
                    count: 20,
                });
            }
        }
    }
    /// One game tick. Returns false once the mob should be removed.
    pub fn tick(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> bool {
        self.prepare_tick();
        neutral_anger::around_tick(self, w.game_time, |m| ai::tick(m, w, level, events))
    }
    /// [`Self::tick`], stopping after `LivingEntity.updatingUsingItem` raised stabs, for the
    /// caller to settle them (the last events in `events`) before the mob moves;
    /// [`Self::resume_after_stab`] then finishes the tick.
    pub fn tick_until_stab(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> ai::UntilStab {
        self.prepare_tick();
        neutral_anger::before_tick(self, w.game_time);
        let progress = ai::tick_until_stab(self, w, level, events);
        if matches!(progress, ai::UntilStab::Complete(_)) {
            neutral_anger::after_tick(self, w.game_time);
        }
        progress
    }
    /// Finish a tick that [`Self::tick_until_stab`] stopped at its stabs.
    pub fn resume_after_stab(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> bool {
        let kept = ai::resume_hostless_after_stab(self, w, level, events);
        neutral_anger::after_tick(self, w.game_time);
        kept
    }
    /// A game-owned tick may pause before fox consumption to release its loans.
    pub fn tick_until_consumption(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
        movement: &mut Option<ai::MobMovement>,
    ) -> ai::TickProgress {
        self.prepare_tick();
        neutral_anger::tick_until_consumption(self, w, level, events, movement)
    }
    fn prepare_tick(&mut self) {
        self.track_section();
        // LivingEntity.tick: CombatTracker.recheckStatus.
        let alive = self.alive();
        self.combat.recheck(alive, self.age);
        self.extra.stuck.tick();
    }
    /// The section the mob is in, noted when it changes (`EntitySection` lists).
    fn track_section(&mut self) {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let section = [
            (self.core.position.x.floor() as i32) >> 4,
            (self.core.position.y.floor() as i32) >> 4,
            (self.core.position.z.floor() as i32) >> 4,
        ];
        if self.extra.section_seq == 0 || section != self.extra.section {
            self.extra.section = section;
            self.extra.section_seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pub(crate) fn distance_to(&self, p: [f64; 3]) -> f64 {
        let d = [
            p[0] - self.core.position.x,
            p[1] - self.core.position.y,
            p[2] - self.core.position.z,
        ];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }
    pub fn distance_sqr(&self, p: Vec3) -> f64 {
        (p.x - self.core.position.x).powi(2)
            + (p.y - self.core.position.y).powi(2)
            + (p.z - self.core.position.z).powi(2)
    }
    /// `getAttributeValue(MOVEMENT_SPEED)`: the stored attribute (an
    /// effect's modifier among its permanent ones, see
    /// [`Mob::set_effect_modifiers`]) with the state's own modifiers, all in
    /// `AttributeInstance.calculateValue`'s order: the witch's drinking
    /// (`ADD_VALUE`), the baby bonus and the strider's suffocation
    /// (`ADD_MULTIPLIED_BASE`) sum before an effect's `ADD_MULTIPLIED_TOTAL`
    /// multiplies; then sprinting. A mob with none of them reads the
    /// refreshed attribute.
    pub fn movement_speed(&self) -> f64 {
        let state = [
            witch::drinking_modifier(self),
            strider::suffocating_modifier(self),
        ];
        let baby = finalize::transient(self, finalize::Attr::MovementSpeed);
        let mut v = if baby.is_none() && state.iter().all(Option::is_none) {
            self.attrs.speed
        } else {
            finalize::value_with(
                self,
                finalize::Attr::MovementSpeed,
                state.into_iter().flatten(),
            )
        };
        // LivingEntity.SPEED_MODIFIER_SPRINTING: 0.3F, ADD_MULTIPLIED_TOTAL.
        if self.extra.sprinting {
            v *= 1.0 + f64::from(0.3f32);
        }
        v
    }
    pub fn has_effect(&self, effect: &str) -> bool {
        self.extra.effects.iter().any(|e| e.id == effect)
    }
    /// `LivingEntity.isCurrentlyGlowing`: the Glowing effect or the saved `Glowing` tag.
    /// Client rendering also reads shared flag 6 from its tracker.
    pub fn is_currently_glowing(&self) -> bool {
        self.glowing || self.has_effect("minecraft:glowing")
    }
    /// `Entity.isInvisible`: shared flag 5.
    pub fn is_invisible(&self) -> bool {
        self.invisible
    }
    /// Removes effects and schedules the effect-status update when needed:
    /// `LivingEntity.onEffectsRemoved` for what goes, which takes each
    /// removed effect's attribute modifiers off ([`Mob::set_effect_modifiers`]).
    pub fn retain_effects(&mut self, mut keep: impl FnMut(&StoredEffect) -> bool) -> bool {
        let before = self.extra.effects.len();
        // Empty, so no allocation, on the ticks nothing is removed.
        let mut removed = Vec::new();
        self.extra.effects.retain(|e| {
            let keep = keep(e);
            if !keep {
                removed.push((e.id, e.registry_index));
            }
            keep
        });
        // One `onEffectsRemoved` for all of them: each effect's modifiers
        // come off, then `refreshDirtyAttributes` runs once, so the
        // absorption is clamped to the maximum the whole batch leaves
        // (`onAttributeUpdated`); removing Absorption does not subtract the
        // hearts it granted.
        let mut dirty = finalize::DirtyAttributes::default();
        for (effect, index) in removed {
            let def = index.and_then(sunrise_game_data::potions::effect_by_index);
            dirty.merge(self.write_effect_modifiers(effect, def, None));
        }
        self.refresh_dirty_attributes(dirty);
        let changed = self.extra.effects.len() != before;
        if changed {
            self.extra.effects_revision += 1;
            let effects = &self.extra.effects;
            self.extra
                .effect_chains
                .retain(|e| effects.iter().any(|x| x.id == e.id));
            self.extra
                .hidden_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
            self.extra
                .ambient_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
        }
        self.effects_dirty |= changed;
        changed
    }
    /// Loads an effect as `LivingEntity.readAdditionalSaveData` does: straight
    /// into the list, with no `onEffectAdded`, so it adds no attribute
    /// modifier (the saved `attributes` hold one the effect was given with).
    pub fn load_effect(&mut self, effect: StoredEffect) {
        self.extra.effects.retain(|e| e.id != effect.id);
        self.extra.effects_revision += 1;
        self.extra.effects.push(StoredEffect {
            pass_slot: 0,
            ..effect
        });
        self.effects_dirty = true;
    }
    /// `LivingEntity.addEffect` of a `MobEffectInstance` with its flags: the effect as
    /// `add_effect` has it, and `MobEffectInstance.update`'s rules for the flags of one already
    /// there: it takes the new ambient flag when the new one is not ambient or the effect
    /// changed, and always the new visibility. Returns whether the active instance or its
    /// flags changed (`MobEffectInstance.update` does not count a hidden-chain-only update).
    pub fn add_effect_with(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
    ) -> bool {
        let effect = sunrise_game_data::potions::namespaced(effect);
        // `new MobEffectInstance(effect, duration, amplifier, ambient, visible)`: the icon shows
        // exactly when the particles do.
        let incoming = crate::effects::EffectInstance::new(effect, ticks, amplifier)
            .with_flags(ambient, visible);
        self.add_effect_instance(effect, incoming)
    }

    /// One of `extra.effects` as vanilla's `MobEffectInstance` (`getActiveEffects`): its ambient
    /// and particle flags, without the hidden instances behind it.
    pub fn active_effect(&self, stored: &StoredEffect) -> crate::effects::EffectInstance {
        crate::effects::EffectInstance {
            id: stored.id,
            registry_index: stored.registry_index,
            duration: stored.duration,
            amplifier: stored.amplifier,
            ambient: self.extra.ambient_effects.contains(&stored.id),
            visible: !self.extra.hidden_effects.contains(&stored.id),
            show_icon: stored.show_icon,
            client_blend: (false, false),
            hidden: None,
        }
    }

    /// Apply an already resolved effect instance through the same update path as content input.
    pub fn add_effect_instance(
        &mut self,
        effect: &'static str,
        mut incoming: crate::effects::EffectInstance,
    ) -> bool {
        // Player instances use short vanilla names; every mob chain uses its canonical name,
        // including a weaker incoming instance saved behind the active effect.
        incoming.id = effect;
        let index = self.extra.effects.iter().position(|e| e.id == effect);
        let mut active = if let Some(i) = index {
            let mut active = self.active_effect(&self.extra.effects[i]);
            if let Some(i) = self.extra.effect_chains.iter().position(|e| e.id == effect) {
                active.hidden = Some(Box::new(self.extra.effect_chains.remove(i)));
            }
            active
        } else {
            incoming.clone()
        };
        let changed = index.is_none() || active.update(&incoming);
        if let Some(hidden) = active.hidden.take() {
            self.extra.effect_chains.push(*hidden);
        }
        if let Some(i) = index {
            self.extra.effects[i].update_from_instance(&active);
        } else {
            self.extra.effects_revision += 1;
            self.extra
                .effects
                .push(StoredEffect::from_instance(effect, &active));
        }
        self.extra.ambient_effects.retain(|h| *h != effect);
        if active.ambient {
            self.extra.ambient_effects.push(effect);
        }
        self.extra.hidden_effects.retain(|h| *h != effect);
        if !active.visible {
            self.extra.hidden_effects.push(effect);
        }
        // `onEffectAdded` for a new effect, `onEffectUpdated(_, true, _)` for a
        // changed one: the modifiers follow the active amplifier.
        if changed {
            let def = active
                .registry_index
                .and_then(sunrise_game_data::potions::effect_by_index);
            self.set_effect_modifiers(effect, def, Some(active.amplifier));
        }
        // Then `MobEffectInstance.onEffectStarted`, for every `addEffect`:
        // `AbsorptionMobEffect` raises the amount within the maximum the
        // modifier above set.
        if effect == "minecraft:absorption" {
            self.absorption = self
                .absorption
                .max(4.0 * (incoming.amplifier + 1) as f32)
                .clamp(0.0, armor::max_absorption(self));
        }
        self.effects_dirty |= changed;
        changed
    }
    /// [`Mob::soak_absorption`] for a hit from `source`: `LivingEntity.actuallyHurt`
    /// credits a `ServerPlayer` attacker with the absorbed damage in tenths.
    fn soak_hit(&mut self, damage: f32, source: &Damage, container: &mut DamageContainer) -> f32 {
        let through = self.soak_absorption(damage, container);
        let absorbed = sunrise_world::living_damage::java_min_f32(
            damage,
            container.reduction(Reduction::Absorption),
        );
        if absorbed > 0.0
            && absorbed < sunrise_world::living_damage::STAT_LIMIT
            && matches!(source.attacker, Some(Who::Player))
        {
            self.dealt_absorbed = self
                .dealt_absorbed
                .saturating_add(sunrise_core::jmath::round_f32(absorbed * 10.0));
        }
        through
    }
    /// `LivingEntity.actuallyHurt`: the absorption amount takes the damage first;
    /// what is left reaches the health.
    /// A modifier registered for the absorption reduction (`container`) changes what the
    /// hearts take, matching NeoForge's unclamped `Reduction::Absorption` step.
    pub(crate) fn soak_absorption(&mut self, damage: f32, container: &mut DamageContainer) -> f32 {
        let (remaining, _, left) = container.absorb(damage, self.absorption);
        // LivingEntity.setAbsorptionAmount clamps the remainder to the attribute maximum
        // with Java's NaN-propagating Mth.clamp.
        self.absorption =
            sunrise_world::living_damage::java_clamp_f32(left, 0.0, armor::max_absorption(self));
        remaining
    }
    /// `LivingEntity.checkTotemDeathProtection`: the first hand with a
    /// `death_protection` stack uses one item up, the mob survives at 1 health
    /// with that component's `death_effects`, and entity event 35 tells the
    /// clients.
    fn use_death_protection(
        &mut self,
        level: &mut DamageLevel<'_>,
        source: &Damage,
    ) -> Option<(crate::items::ItemStack, Vec<crate::items::ConsumeEffect>)> {
        // `DamageTypeTags.BYPASSES_INVULNERABILITY`: the void and /kill take it.
        if source.kind.bypasses_invulnerability() {
            return None;
        }
        let in_hand = crate::health::PROTECTION_HANDS
            .into_iter()
            .find_map(|(hand, slot)| {
                let stack = self.extra.slot_stack(slot)?;
                let effects = level.death_protection(stack)?;
                if level.totem_canceled(crate::health::Hurting::Mob(self, source), hand, stack) {
                    return None;
                }
                Some((Some(slot), stack.clone(), effects.to_vec()))
            });
        // Then a mod's protector from outside the hands, which nothing here uses up.
        let (slot, protector, effects) = in_hand.or_else(|| {
            let stack = level.mod_protector(crate::health::Hurting::Mob(self, source))?;
            let effects = level.death_protection(&stack)?.to_vec();
            Some((None, stack, effects))
        })?;
        if let Some(slot) = slot {
            let cell = &mut self.extra.equipment[slot];
            *cell = cell.take().and_then(|mut remaining| {
                remaining.count -= 1;
                (remaining.count > 0).then_some(remaining)
            });
        }
        self.health = 1.0;
        if level.defers_death_protection_effects() {
            return Some((protector, effects));
        }
        for effect in &effects {
            self.apply_consume_effect(effect);
        }
        let at = [
            self.core.position.x,
            self.core.position.y,
            self.core.position.z,
        ];
        self.outbox.push(MobEvent::EntityEvent {
            mob: self.core.id,
            event: 35,
            at,
        });
        None
    }
    /// One built-in effect of death protection or a consumed item. Adding a status
    /// effect does not run its tick: that tick owns its own hurt, if any.
    pub fn apply_consume_effect(&mut self, effect: &crate::items::ConsumeEffect) {
        use crate::items::ConsumeEffect;
        match effect {
            // `LivingEntity.removeAllEffects` -> `onEffectsRemoved` ->
            // `refreshDirtyAttributes` -> `onAttributeUpdated(MAX_ABSORPTION)`:
            // the absorption amount is clamped to the remaining maximum.
            ConsumeEffect::ClearAllEffects => {
                self.retain_effects(|_| false);
            }
            // `RemoveStatusEffectsConsumeEffect.apply`: `removeEffect` for each,
            // in the component's order, each its own `onEffectsRemoved`.
            ConsumeEffect::RemoveEffects(ids) => {
                for id in ids {
                    let id = id.trim_start_matches("minecraft:");
                    self.retain_effects(|e| e.id.trim_start_matches("minecraft:") != id);
                }
            }
            // `ApplyStatusEffectsConsumeEffect.apply`: one random draw, even at
            // probability 1.
            ConsumeEffect::ApplyEffects {
                effects,
                probability,
            } => {
                if self.random.next_float() >= *probability {
                    return;
                }
                for spec in effects {
                    let Some(def) = sunrise_game_data::potions::effect(&spec.id) else {
                        continue;
                    };
                    // ApplyStatusEffectsConsumeEffect.apply passes even instantaneous
                    // effects to LivingEntity.addEffect, not to applyInstantenousEffect.
                    let id = sunrise_game_data::potions::namespaced(def.id);
                    if self.species() != Species::Wither && self.can_be_affected(id) {
                        let mut instance = crate::effects::EffectInstance::from_def(
                            def,
                            spec.duration,
                            spec.amplifier,
                        );
                        instance.ambient = spec.ambient;
                        instance.visible = spec.show_particles;
                        instance.show_icon = spec.show_icon;
                        self.add_effect_instance(id, instance);
                    }
                }
            }
            _ => {}
        }
    }
    /// `LivingEntity.heal`, with the native heal hook; `reads` is what the hook's view of the
    /// mob needs beyond its body ([`LivingLend`](crate::mobs::LivingLend)).
    pub fn heal<'r>(
        &mut self,
        context: &LoopContext,
        reads: &dyn Fn() -> Option<crate::health::HitReads<'r>>,
        mut amount: f32,
    ) {
        let mut cancel = false;
        let lent = || reads();
        let healed = crate::mobs::LivingLend::mob(self, &lent);
        crate::hunger::native_living_heal(context, healed, &mut amount, &mut cancel);
        if !cancel && self.health > 0.0 {
            self.health = (self.health + amount).clamp(0.0, self.attrs.max_health);
        }
    }
    /// `HealOrHarmMobEffect.applyInstantenousEffect`: a harming effect hurts a
    /// living mob (6 << amplifier, magic) and heals an undead one, a healing effect
    /// the reverse (4 << amplifier), both scaled by `scale`.
    pub(crate) fn apply_heal_or_harm(
        &mut self,
        context: &LoopContext,
        level: &mut DamageLevel<'_>,
        harm: bool,
        inverted: bool,
        amplifier: i32,
        scale: f64,
    ) {
        let shift = amplifier as u32;
        if harm != inverted {
            self.damage(
                level,
                (scale * f64::from(6i32.wrapping_shl(shift))) as i32 as f32,
                Damage::of(DamageKind::Magic),
            );
        } else {
            let heal = (scale * f64::from(4i32.wrapping_shl(shift).max(0))) as i32 as f32;
            self.heal(context, &|| level.reads(), heal);
        }
    }
    /// `LivingEntity.canBeAffected`: whether an effect of this kind may be added at
    /// all, asked by `addEffect` before it stores anything. Five classes narrow the
    /// rule first — a spider (a cave spider with it) and a nautilus refuse poison, a
    /// wither and a wither skeleton the wither effect, a parched weakness — and the
    /// entity type tags answer for the rest: `immune_to_infested` keeps infested off
    /// a silverfish, `immune_to_oozing` keeps oozing off a slime, and
    /// `ignores_poison_and_regen` (which is `#minecraft:undead`) keeps poison and
    /// regeneration off a zombie, a skeleton, a phantom, a wither and the rest.
    pub fn can_be_affected(&self, effect: &'static str) -> bool {
        let effect = sunrise_game_data::potions::namespaced(effect);
        let refused = match self.species() {
            Species::Spider | Species::CaveSpider | Species::Nautilus | Species::ZombieNautilus => {
                effect == "minecraft:poison"
            }
            Species::Wither | Species::WitherSkeleton => effect == "minecraft:wither",
            Species::Parched => effect == "minecraft:weakness",
            Species::Silverfish => effect == "minecraft:infested",
            Species::Slime => effect == "minecraft:oozing",
            _ => false,
        };
        if refused {
            return false;
        }
        !(self.kind.flags.undead && matches!(effect, "minecraft:poison" | "minecraft:regeneration"))
    }
    pub fn add_effect(&mut self, effect: &'static str, ticks: i32, amplifier: i32) {
        let _ = self.try_add_effect(effect, ticks, amplifier);
    }
    /// `LivingEntity.addEffect`: returns whether the effect was accepted and
    /// changed the mob's active effect set. Durations other than `-1` that
    /// are already exhausted expire in the effect tick, not at admission.
    pub(crate) fn try_add_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) -> bool {
        let effect = sunrise_game_data::potions::namespaced(effect);
        // LivingEntity.addEffect: an effect the mob refuses is never added, so it
        // never joins the list the client draws or an effect tick reads.
        // WitherBoss.addEffect returns false for every effect.
        if self.species() == Species::Wither || !self.can_be_affected(effect) {
            return false;
        }
        let had = self
            .extra
            .effects
            .iter()
            .find(|e| e.id == effect)
            .map(|e| e.show_icon);
        let ambient = self.extra.ambient_effects.contains(&effect);
        let hidden = self.extra.hidden_effects.contains(&effect);
        let changed = self.add_effect_with(effect, ticks, amplifier, false, true);
        // The basic overload changes the chain, not the existing active flags.
        if let Some(show_icon) = had {
            if let Some(e) = self.extra.effects.iter_mut().find(|e| e.id == effect) {
                e.show_icon = show_icon;
            }
            self.extra.ambient_effects.retain(|id| *id != effect);
            if ambient {
                self.extra.ambient_effects.push(effect);
            }
            self.extra.hidden_effects.retain(|id| *id != effect);
            if hidden {
                self.extra.hidden_effects.push(effect);
            }
        }
        changed
    }
    /// `BaseFireBlock.fireIgnite` for a mob: advances the fire delay, ignites
    /// for 8s scaled by `burning_time`, and clears freeze when lit.
    pub fn fire_ignite_contact(&mut self) {
        if self.fire_immune() {
            return;
        }
        let multiplier = self.burning_time();
        self.fire_ticks = crate::motion::environment::ignite_contact(
            self.fire_ticks,
            false,
            &mut self.random,
            multiplier,
        );
        if self.fire_ticks >= 0 {
            self.ticks_frozen = 0;
        }
    }
    pub fn center(&self) -> [f64; 3] {
        [
            self.core.position.x,
            self.core.position.y + f64::from(self.height()) / 2.0,
            self.core.position.z,
        ]
    }
    /// `Entity.playSound(event, 1.0, 1.0)`: at the feet, and nothing while silent.
    pub fn sound(&self, event: &'static str, events: &mut Vec<MobEvent>) {
        let at = [
            self.core.position.x,
            self.core.position.y,
            self.core.position.z,
        ];
        events.extend((!self.silent).then_some(MobEvent::Sound(event, at, 1.0, 1.0)));
    }
    /// `Mob.getAmbientSoundInterval`; `HappyGhast` waits six times as long
    /// while it carries a passenger.
    pub fn ambient_interval(&self) -> i32 {
        let ridden = self.rider.is_some() || self.extra.rider.is_some();
        if self.species() == Species::HappyGhast && ridden {
            self.kind.ambient_interval.wrapping_mul(6)
        } else {
            self.kind.ambient_interval
        }
    }
    /// LivingEntity.getVoicePitch. A content type's `sounds.voice_pitch` takes
    /// the place of 1.0, and a baby's raised pitch is that base times the usual factor.
    pub fn voice_pitch(&mut self) -> f32 {
        let base = self.kind.sound_overrides.voice_pitch();
        // HappyGhast.getVoicePitch: always 1.0, babies and all.
        if self.species() == Species::HappyGhast {
            return base;
        }
        // Parrot.getVoicePitch is `getPitch(random)`, the plain 1.0 ± 0.2 an
        // adult gets below: a parrot is never a baby (`Parrot.canBeABaby`), so
        // the 1.5 `AgeableMob` gives a baby cannot reach it and the override
        // needs no arm of its own.
        // ZombieVillager.getVoicePitch: babies are 2.0, not 1.5.
        let baby = if self.species() == Species::ZombieVillager {
            2.0
        } else {
            1.5
        };
        let pitch = (self.random.next_float() - self.random.next_float()) * 0.2
            + if self.is_baby() { baby * base } else { base };
        // Bat.getVoicePitch: a little lower.
        if self.species() == Species::Bat {
            pitch * 0.95
        } else {
            pitch
        }
    }
    /// Mob.playSound with LivingEntity.getVoicePitch.
    pub fn voice(&mut self, event: &'static str, events: &mut Vec<MobEvent>) {
        // Java draws the pitch before `Entity.playSound` looks at isSilent, so a
        // silent entity draws it and then plays nothing.
        let pitch = self.voice_pitch();
        if self.silent {
            return;
        }
        // Entity.playSound: at the entity's feet.
        let at = [
            self.core.position.x,
            self.core.position.y,
            self.core.position.z,
        ];
        events.push(MobEvent::Sound(event, at, ai::sound_volume(self), pitch));
    }
    /// Mob.playSound with LivingEntity.getVoicePitch for a dynamic sound id.
    pub fn voice_id(&mut self, event: &str, events: &mut Vec<MobEvent>) {
        let pitch = self.voice_pitch();
        if self.silent || event.is_empty() {
            return;
        }
        let at = [
            self.core.position.x,
            self.core.position.y,
            self.core.position.z,
        ];
        events.push(MobEvent::SoundId(
            entity_sounds::full_id(event).into_owned(),
            at,
            ai::sound_volume(self),
            pitch,
        ));
    }
    /// `Wolf.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., WolfVariants.DEFAULT)` when unset.
    pub fn wolf_variant(
        &self,
        table: &variants::VariantTable<variants::WolfVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::WolfVariant>> {
        self.extra
            .wolf_variant
            .or_else(|| table.default_or_any("minecraft:pale"))
    }
    /// `Wolf.getSoundVariant` resolved against `table`: the stored holder, or
    /// `WolfSoundVariants.CLASSIC` (else any entry) when unset.
    pub fn wolf_sound_variant(
        &self,
        table: &variants::VariantTable<variants::WolfSoundVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::WolfSoundVariant>> {
        self.extra
            .wolf_sound_variant
            .or_else(|| table.default_or_any("minecraft:classic"))
    }
    /// `Cat.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., CatVariants.BLACK)` when unset.
    pub fn cat_variant(
        &self,
        table: &variants::VariantTable<variants::CatVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::CatVariant>> {
        self.extra
            .cat_variant
            .or_else(|| table.default_or_any("minecraft:black"))
    }
    /// `Cat.getSoundVariant` resolved against `table`: the stored holder, or
    /// `CatSoundVariants.CLASSIC` (else any entry) when unset.
    pub fn cat_sound_variant(
        &self,
        table: &variants::VariantTable<variants::CatSoundVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::CatSoundVariant>> {
        self.extra
            .cat_sound_variant
            .or_else(|| table.default_or_any("minecraft:classic"))
    }
    /// `Pig.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., PigVariants.DEFAULT)` when unset.
    pub fn pig_variant(
        &self,
        table: &variants::VariantTable<variants::PigVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::PigVariant>> {
        self.extra
            .pig_variant
            .or_else(|| table.default_or_any("minecraft:temperate"))
    }
    /// `Pig.getSoundVariant` resolved against `table`: the stored holder, or
    /// `PigSoundVariants.CLASSIC` (else any entry) when unset.
    pub fn pig_sound_variant(
        &self,
        table: &variants::VariantTable<variants::PigSoundVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::PigSoundVariant>> {
        self.extra
            .pig_sound_variant
            .or_else(|| table.default_or_any("minecraft:classic"))
    }
    /// `Cow.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., CowVariants.DEFAULT)` when unset.
    pub fn cow_variant(
        &self,
        table: &variants::VariantTable<variants::CowVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::CowVariant>> {
        self.extra
            .cow_variant
            .or_else(|| table.default_or_any("minecraft:temperate"))
    }
    /// `Cow.getSoundVariant` resolved against `table`: the stored holder, or
    /// `CowSoundVariants.CLASSIC` (else any entry) when unset.
    pub fn cow_sound_variant(
        &self,
        table: &variants::VariantTable<variants::CowSoundVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::CowSoundVariant>> {
        self.extra
            .cow_sound_variant
            .or_else(|| table.default_or_any("minecraft:classic"))
    }
    /// `Chicken.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., ChickenVariants.DEFAULT)` when unset.
    pub fn chicken_variant(
        &self,
        table: &variants::VariantTable<variants::ChickenVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::ChickenVariant>> {
        self.extra
            .chicken_variant
            .or_else(|| table.default_or_any("minecraft:temperate"))
    }
    /// `Chicken.getSoundVariant` resolved against `table`: the stored holder, or
    /// `ChickenSoundVariants.CLASSIC` (else any entry) when unset.
    pub fn chicken_sound_variant(
        &self,
        table: &variants::VariantTable<variants::ChickenSoundVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::ChickenSoundVariant>> {
        self.extra
            .chicken_sound_variant
            .or_else(|| table.default_or_any("minecraft:classic"))
    }
    /// `Frog.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., FrogVariants.TEMPERATE)` when unset.
    pub fn frog_variant(
        &self,
        table: &variants::VariantTable<variants::FrogVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::FrogVariant>> {
        self.extra
            .frog_variant
            .or_else(|| table.default_or_any("minecraft:temperate"))
    }
    /// `ZombieNautilus.getVariant` resolved against `table`: the stored holder, or
    /// `VariantUtils.getDefaultOrAny(..., ZombieNautilusVariants.TEMPERATE)` when unset.
    pub fn zombie_nautilus_variant(
        &self,
        table: &variants::VariantTable<variants::ZombieNautilusVariant>,
    ) -> Option<crate::lan::data::RegistryRef<variants::ZombieNautilusVariant>> {
        self.extra
            .zombie_nautilus_variant
            .or_else(|| table.default_or_any("minecraft:temperate"))
    }
}

impl Mob {
    /// The saddle worn, with its components.
    pub fn saddle_item(&self) -> Option<crate::items::ItemStack> {
        self.extra
            .equipment
            .get(sunrise_items::equipment::SADDLE)
            .cloned()
    }
    /// Wear (or take off) a saddle stack, keeping its components.
    pub fn set_saddle(&mut self, saddle: Option<crate::items::ItemStack>) {
        self.extra
            .equipment
            .set(sunrise_items::equipment::SADDLE, saddle);
    }
}

/// `LivingEntity.elytraAnimationState`: eased wing angles and render interpolation.
#[derive(Clone, Copy, Debug, Default)]
pub struct ElytraAnimation {
    pub old: [f32; 3],
    pub angles: [f32; 3],
}
impl ElytraAnimation {
    /// The angles `ElytraAnimationState` eases to when not gliding or crouching.
    pub const RESTING: [f32; 3] = [
        std::f32::consts::PI / 12.0,
        0.0,
        -std::f32::consts::PI / 12.0,
    ];
    pub fn tick(&mut self, flying: bool, crouching: bool, velocity: sunrise_core::geometry::Vec3) {
        use std::f32::consts::PI;
        self.old = self.angles;
        let target = if flying {
            let length =
                (velocity.x * velocity.x + velocity.y * velocity.y + velocity.z * velocity.z)
                    .sqrt();
            let ratio = if velocity.y < 0.0 && length > 0.0 {
                1.0 - sunrise_core::jmath::pow(-velocity.y / length, 1.5) as f32
            } else {
                1.0
            };
            [
                PI / 12.0 + (PI / 9.0 - PI / 12.0) * ratio,
                0.0,
                -PI / 12.0 + (-PI / 2.0 + PI / 12.0) * ratio,
            ]
        } else if crouching {
            [PI * 2.0 / 9.0, 0.08726646, -PI / 4.0]
        } else {
            Self::RESTING
        };
        for (angle, target) in self.angles.iter_mut().zip(target) {
            *angle += (target - *angle) * 0.3;
        }
    }
    pub fn angles(&self, partial: f32) -> [f32; 3] {
        std::array::from_fn(|i| self.old[i] + (self.angles[i] - self.old[i]) * partial)
    }
}

/// `LivingEntity.swimAmount` and the render state the swimming pose reads
/// (`isVisuallySwimming`, `isInWater`).
#[derive(Clone, Copy, Debug, Default)]
pub struct SwimAnimation {
    pub old: f32,
    pub amount: f32,
    /// `isVisuallySwimming`: in the swimming pose (or still in the gliding
    /// pose after a glide ended).
    pub visually: bool,
    pub in_water: bool,
}
impl SwimAnimation {
    /// `LivingEntity.updateSwimAmount`.
    pub fn tick(&mut self, visually: bool, in_water: bool) {
        self.old = self.amount;
        self.amount = if visually {
            (self.amount + 0.09).min(1.0)
        } else {
            (self.amount - 0.09).max(0.0)
        };
        self.visually = visually;
        self.in_water = in_water;
    }
    /// `LivingEntity.getSwimAmount`.
    pub fn amount(&self, partial: f32) -> f32 {
        self.old + partial * (self.amount - self.old)
    }
}

impl Mob {
    /// The part of `LivingEntity.tick` and `aiStep` that animates another
    /// player from its synched pose and flags: the glide count, the wings
    /// (`elytraAnimationState`) and the swim amount (`updateSwimAmount`).
    pub fn tick_avatar_pose(&mut self, in_water: bool) {
        let (p, v) = (self.previous, self.core.velocity);
        let on_ground_alive = self.ground.on_ground && self.alive();
        let e = &mut self.extra;
        e.fall_fly_ticks = if e.fall_flying {
            e.fall_fly_ticks + 1
        } else {
            0
        };
        // LivingEntity.isVisuallySwimming: the swimming pose, or the gliding
        // pose after the glide ended.
        let visually = e.synced_pose == 3 || (!e.fall_flying && e.synced_pose == 1);
        e.elytra
            .tick(e.fall_flying, e.crouching, self.core.velocity);
        e.swim.tick(visually, in_water);
        // AbstractClientPlayer.tick's ClientAvatarState.tick (from where the
        // player was before this tick's move), RemotePlayer.aiStep's
        // updateBob and rideTick's resetBob.
        e.avatar.tick([p.x, p.y, p.z]);
        if e.passenger {
            e.avatar.reset_bob();
        } else {
            let swimming = e.synced_pose == 3;
            e.avatar
                .update_bob(on_ground_alive && !swimming, [v.x, v.y, v.z]);
        }
    }
}

#[cfg(test)]
mod elytra_tests {
    use super::*;
    #[test]
    fn wings_ease_between_ground_flight_and_crouch() {
        let mut wings = ElytraAnimation::default();
        wings.tick(false, false, Vec3::ZERO);
        assert!((wings.angles[0] - std::f32::consts::PI / 12.0 * 0.3).abs() < 0.000001);
        assert_eq!(wings.angles(0.0), wings.old);
        assert_eq!(wings.angles(1.0), wings.angles);
        for _ in 0..40 {
            wings.tick(true, false, Vec3::new(1.0, 0.0, 0.0));
        }
        assert!((wings.angles[2] + std::f32::consts::FRAC_PI_2).abs() < 0.00001);
        for _ in 0..40 {
            wings.tick(false, true, Vec3::ZERO);
        }
        assert!((wings.angles[1] - 0.08726646).abs() < 0.00001);
    }
    /// An armour stand never glides or crouches: its wings stay at the angles
    /// a standing wearer eases to.
    #[test]
    fn resting_wings_are_the_standing_target() {
        let mut wings = ElytraAnimation::default();
        for _ in 0..80 {
            wings.tick(false, false, Vec3::ZERO);
        }
        for (angle, resting) in wings.angles.iter().zip(ElytraAnimation::RESTING) {
            assert!((angle - resting).abs() < 0.00001);
        }
    }
}
impl crate::join_seq::Joined for Mob {
    fn join_seq(&self) -> crate::join_seq::JoinSeq {
        self.core.join
    }
    fn set_join_seq(&mut self, seq: crate::join_seq::JoinSeq) {
        self.core.join = seq;
    }
    fn pending_mod_part_id(&self) -> Option<u32> {
        (!self.removed && self.has_pending_mod_parts()).then_some(self.core.id)
    }
}
sunrise_mod_runtime::impl_attachment_lifetime!(Mob);

#[cfg(test)]
mod spear_knockback_tests {
    use super::sensor_scan_tests::kind;
    use super::*;
    use sunrise_core::geometry::Vec3;

    /// `spear` is in `#no_knockback`: the stab's hurt deals no default
    /// knockback (the spear pushes with `causeExtraKnockback` itself).
    #[test]
    fn a_spear_stab_hurts_without_the_default_knockback() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
        let health = m.health;
        assert!(m.damage(level, 1.0, Damage::spear([2.0, 0.0, 0.0])));
        assert_eq!(m.health, health - 1.0);
        let v = m.core.velocity;
        assert_eq!([v.x, v.y, v.z], [0.0; 3]);
    }

    /// a plain player hit still knocks the mob away from the attacker.
    #[test]
    fn a_player_hit_still_knocks_back() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
        assert!(m.damage(level, 1.0, Damage::player([2.0, 0.0, 0.0])));
        assert!(m.core.velocity.x < 0.0, "velocity {:?}", m.core.velocity);
    }
}
#[cfg(test)]
mod teams_tests {
    use super::*;
    use crate::save::uuid_text;
    use crate::scoreboard::{Scoreboard, Team};

    /// A board where every other mob is on the player's team, as with a
    /// datapack that colours its mobs' names.
    fn board(mobs: u32) -> (Scoreboard, HashMap<u32, [i32; 4]>) {
        let mut board = Scoreboard::default();
        board.add_team("red");
        board.add_to_team("Steve", "red");
        let uuids: HashMap<u32, [i32; 4]> = (0..mobs)
            .map(|id| (id, [id as i32, 7, -(id as i32), 11]))
            .collect();
        for (id, uuid) in &uuids {
            if id % 2 == 0 {
                board.add_to_team(&uuid_text(*uuid), "red");
            }
        }
        (board, uuids)
    }
    /// `Game::mob_teams` as built for each mob before: owned clones of the teams.
    fn owned(board: &Scoreboard, uuids: &HashMap<u32, [i32; 4]>) -> HashMap<u32, Team> {
        uuids
            .iter()
            .filter_map(|(id, u)| Some((*id, board.players_team(&uuid_text(*u))?.clone())))
            .collect()
    }
    fn borrowed<'a>(board: &'a Scoreboard, uuids: &HashMap<u32, [i32; 4]>) -> Teams<'a> {
        Teams {
            player: board.players_team("Steve"),
            players: HashMap::new(),
            mobs: uuids
                .iter()
                .filter_map(|(id, u)| Some((*id, board.players_team(&uuid_text(*u))?)))
                .collect(),
        }
    }

    #[test]
    fn borrowed_teams_answer_as_the_clones() {
        let (board, uuids) = board(40);
        let teams = borrowed(&board, &uuids);
        let old = owned(&board, &uuids);
        for id in 0..41 {
            assert_eq!(teams.of(Who::Mob(id)), old.get(&id), "mob {id}");
        }
        assert_eq!(teams.of(Who::Player).map(|t| t.name.as_str()), Some("red"));
    }

    /// One tick's worth of team building: once per mob (before) against once.
    #[test]
    #[ignore]
    fn teams_cost() {
        for mobs in [100u32, 250, 500] {
            let (board, uuids) = board(mobs);
            let t = std::time::Instant::now();
            for _ in 0..mobs {
                std::hint::black_box(owned(&board, &uuids));
            }
            let before = t.elapsed();
            let t = std::time::Instant::now();
            let reps = 20;
            for _ in 0..reps {
                std::hint::black_box(borrowed(&board, &uuids));
            }
            let after = t.elapsed() / reps;
            println!(
                "{mobs} mobs, half on a team: per tick {:.3} ms -> {:.3} ms",
                before.as_secs_f64() * 1e3,
                after.as_secs_f64() * 1e3
            );
        }
    }
}
#[cfg(any(test, feature = "test-mob-kind", feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))] // only kind() is used by the gameplay crates' tests
pub mod sensor_scan_tests {
    use super::*;
    use sunrise_core::geometry::Vec3;

    pub fn kind() -> Arc<MobType> {
        Arc::new(MobType {
            id: "minecraft:cow".into(),
            species: Species::Cow,
            width: 0.9,
            height: 1.4,
            eye_height: 1.3,
            category: "creature".into(),
            max_health: 10.0,
            speed: 0.2,
            flying_speed: 0.4,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 0.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            // `LivingEntity.createLivingAttributes`: every living entity has
            // the attributes an effect's modifier changes on a mob (#1988).
            attributes: Arc::new(HashMap::from([
                ("minecraft:safe_fall_distance".to_owned(), 3.0),
                ("minecraft:max_absorption".to_owned(), 0.0),
                ("minecraft:waypoint_transmit_range".to_owned(), 0.0),
            ])),
            item_stack_limits: Default::default(),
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
            flags: Flags {
                animal: true,
                ..Default::default()
            },
            brain: Brain::Passive,
            anim: Anim::Rabbit,
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Arc::default(),
            tempt: Arc::default(),
            passenger_attachments: Vec::new(),
            type_key: None,
        })
    }
    #[test]
    #[ignore = "daily"]
    fn declared_health_spawn_fields_match_computed_values() {
        use sunrise_world::attributes::entity::Catalog;
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let catalog = Catalog::from_json(
            &sunrise_world::json_file::read(&root.join("attributes.json")).unwrap(),
        )
        .unwrap();
        // Attributes.MAX_HEALTH is ranged from 1 to 1024 in vanilla.
        for (declared, expected) in [(-5.0, 1.0), (5000.0, 1024.0), (1e300, 1024.0)] {
            let merged = Arc::new(
                catalog
                    .with_entity_row(
                        "ruby:ghoul",
                        "minecraft:zombie",
                        &[("minecraft:max_health".into(), declared)],
                    )
                    .unwrap(),
            );
            let mut mob_type = Arc::unwrap_or_clone(kind());
            mob_type.id = "ruby:ghoul".into();
            mob_type
                .take_attribute_row(Arc::new(merged.entity_row("ruby:ghoul").unwrap()), &merged);
            let mut live = merged.create("ruby:ghoul").unwrap();
            let health = merged.id("minecraft:max_health").unwrap();
            assert_eq!(live.base_value(health).unwrap(), declared);
            assert_eq!(mob_type.attributes["minecraft:max_health"], declared);
            assert_eq!(live.value(health).unwrap(), expected);
            for mob in [
                Mob::new(7, Arc::new(mob_type.clone()), Vec3::ZERO, 0.0),
                Mob::new_remote(7, Arc::new(mob_type.clone()), Vec3::ZERO, 0.0),
            ] {
                assert_eq!(f64::from(mob.health), expected, "declared {declared}");
                assert_eq!(
                    f64::from(mob.attrs.max_health),
                    expected,
                    "declared {declared}"
                );
            }
        }
    }

    /// `n` mobs in pens of 20 spread over a square of `side` blocks, as on a
    /// server's farms; their snapshot and its grid.
    fn herd(n: u32, side: f64) -> (Vec<Seen>, seen_grid::SeenGrid) {
        let kind = kind();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |range: f64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 11) as f64 / (1u64 << 53) as f64 * range
        };
        let mut pen = Vec3::ZERO;
        let seen: Vec<Seen> = (0..n)
            .map(|id| {
                if id % 20 == 0 {
                    pen = Vec3::new(next(side), 64.0, next(side));
                }
                let at = Vec3::new(pen.x + next(8.0), 64.0, pen.z + next(8.0));
                Mob::new(id, kind.clone(), at, 0.0).seen(None, &crate::items::Items::empty())
            })
            .collect();
        let grid = seen_grid::SeenGrid::new(seen.iter().map(|s| s.bounds));
        (seen, grid)
    }
    /// `NearestLivingEntitySensor` over every mob, as the brains ran it.
    fn scan(seen: &[Seen], me: &Seen, area: Aabb) -> Vec<u32> {
        seen.iter()
            .filter(|o| o.id != me.id && o.alive && o.bounds.intersects(area))
            .map(|o| o.id)
            .collect()
    }
    fn indexed(seen: &[Seen], grid: &seen_grid::SeenGrid, me: &Seen, area: Aabb) -> Vec<u32> {
        let mut near = Vec::new();
        assert!(grid.candidates(area, &mut near));
        near.iter()
            .map(|&i| &seen[i as usize])
            .filter(|o| o.id != me.id && o.alive && o.bounds.intersects(area))
            .map(|o| o.id)
            .collect()
    }

    #[test]
    fn the_grid_finds_what_the_scan_finds() {
        let (seen, grid) = herd(600, 160.0);
        for me in &seen {
            let area = me.bounds.inflate(Vec3::new(16.0, 16.0, 16.0));
            assert_eq!(indexed(&seen, &grid, me, area), scan(&seen, me, area));
        }
    }

    /// `MobWorld::seen` once per mob (a target, a breeding partner...), by
    /// scan as before and by the tick's id index.
    #[test]
    #[ignore]
    fn lookup_cost() {
        for n in [500u32, 1000, 2000] {
            let (seen, _) = herd(n, 256.0);
            let index: crate::fast_hash::FxHashMap<u32, u32> = seen
                .iter()
                .enumerate()
                .map(|(i, s)| (s.id, i as u32))
                .collect();
            let wanted: Vec<u32> = (0..n).map(|i| (i * 7919) % n).collect();
            let t = std::time::Instant::now();
            let a: usize = wanted
                .iter()
                .filter_map(|&id| seen.iter().find(|s| s.id == id))
                .map(|s| s.id as usize)
                .sum();
            let before = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            let b: usize = wanted
                .iter()
                .filter_map(|&id| index.get(&id).map(|&i| &seen[i as usize]))
                .map(|s| s.id as usize)
                .sum();
            let after = t.elapsed().as_secs_f64() * 1e3;
            assert_eq!(a, b);
            println!(
                "{n} lookups over {n} mobs ({} B each): {before:.3} ms -> {after:.3} ms",
                std::mem::size_of::<Seen>()
            );
        }
    }

    /// Natural spawning's `isUnobstructed` box test against every mob (real
    /// `Mob`s), by scan and by a grid built once for the pass.
    #[test]
    #[ignore]
    fn spawn_box_cost() {
        let kind = kind();
        for n in [500u32, 1000, 2000] {
            let (seen, _) = herd(n, 384.0);
            let mobs: Vec<Mob> = seen
                .iter()
                .map(|s| Mob::new(s.id, kind.clone(), s.position, 0.0))
                .collect();
            let mut seed = 7u64;
            let mut next = |range: f64| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 11) as f64 / (1u64 << 53) as f64 * range
            };
            let queries: Vec<Aabb> = (0..100)
                .map(|_| {
                    let (x, z) = (next(384.0), next(384.0));
                    Aabb::new(Vec3::new(x, 64.0, z), Vec3::new(x + 0.9, 65.4, z + 0.9))
                })
                .collect();
            let t = std::time::Instant::now();
            let a: Vec<bool> = queries
                .iter()
                .map(|&q| {
                    mobs.iter()
                        .any(|m| m.alive() && !m.removed && m.bounds().intersects(q))
                })
                .collect();
            let before = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            let boxes: Vec<Aabb> = mobs.iter().map(|m| m.bounds()).collect();
            let grid = seen_grid::SeenGrid::new(boxes.iter().copied());
            let build = t.elapsed().as_secs_f64() * 1e3;
            let mut near = Vec::new();
            let b: Vec<bool> = queries
                .iter()
                .map(|&q| {
                    assert!(grid.candidates(q, &mut near));
                    near.iter().any(|&i| boxes[i as usize].intersects(q))
                })
                .collect();
            let after = t.elapsed().as_secs_f64() * 1e3;
            assert_eq!(a, b);
            println!(
                "{n} mobs, 100 spawn box tests: {before:.3} ms -> {after:.3} ms (grid build {build:.3} ms included)"
            );
        }
    }

    /// One tick of sensing: a twentieth of the mobs fire their sensor.
    #[test]
    #[ignore]
    fn sensor_cost() {
        for (n, side) in [(500u32, 256.0), (1000, 384.0), (2000, 512.0)] {
            let (seen, grid) = herd(n, side);
            let time = |f: &dyn Fn(&Seen, Aabb) -> usize| {
                let t = std::time::Instant::now();
                let mut found = 0;
                for me in &seen {
                    found += f(me, me.bounds.inflate(Vec3::new(16.0, 16.0, 16.0)));
                }
                (t.elapsed().as_secs_f64() * 1e3 / 20.0, found)
            };
            let (before, a) = time(&|me, area| scan(&seen, me, area).len());
            let (after, b) = time(&|me, area| indexed(&seen, &grid, me, area).len());
            assert_eq!(a, b);
            println!("{n} mobs: per tick {before:.3} ms -> {after:.3} ms");
        }
    }
}
#[cfg(test)]
mod push_tests {
    use super::sensor_scan_tests::kind;
    use super::*;
    use sunrise_core::geometry::Vec3;

    /// The pending pushes as one list, scanned for each mob, as before.
    fn take_old(events: &mut Vec<MobEvent>, from: usize, pending: &mut Vec<(u32, Vec3)>) {
        let mut i = from;
        while i < events.len() {
            if let MobEvent::Push {
                target: Who::Mob(id),
                velocity,
            } = events[i]
            {
                pending.push((id, Vec3::new(velocity[0], velocity[1], velocity[2])));
                events.remove(i);
            } else {
                i += 1;
            }
        }
    }
    fn apply_old(velocity: &mut Vec3, id: u32, pending: &mut Vec<(u32, Vec3)>) {
        pending.retain(|(to, v)| {
            if *to != id {
                return true;
            }
            *velocity = Vec3::new(velocity.x + v.x, velocity.y + v.y, velocity.z + v.z);
            false
        });
    }
    fn mobs(n: u32) -> Vec<Mob> {
        let kind = kind();
        (0..n)
            .map(|id| Mob::new(id, kind.clone(), Vec3::ZERO, 0.0))
            .collect()
    }
    /// A crowd tick: each mob takes its pushes, then pushes every other
    /// mob (and the player, and hisses now and then); then all take theirs.
    fn crowd_tick(
        n: u32,
        tick: u32,
        mut on_push: impl FnMut(&mut Vec<MobEvent>, usize),
        mut on_apply: impl FnMut(u32),
    ) -> Vec<MobEvent> {
        let mut events = Vec::new();
        for i in 0..n {
            on_apply(i);
            let from = events.len();
            for j in 0..n {
                if j != i && !(i * 31 + j * 17 + tick).is_multiple_of(5) {
                    let f = f64::from(i * 7 + j + tick) * 0.001;
                    events.push(MobEvent::Push {
                        target: Who::Mob(j),
                        velocity: [f, -f * 0.5, f * 0.25],
                    });
                }
                if j.is_multiple_of(9) {
                    events.push(MobEvent::Hiss { mob: j });
                }
            }
            events.push(MobEvent::Push {
                target: Who::Player,
                velocity: [0.1, 0.0, 0.1],
            });
            on_push(&mut events, from);
        }
        for i in 0..n {
            on_apply(i);
        }
        events
    }

    #[test]
    fn pushes_land_as_with_the_list() {
        for n in [1u32, 3, 8, 20, 60] {
            let mut new_mobs = mobs(n);
            let mut old_v = vec![Vec3::ZERO; n as usize];
            let mut pending = PendingPushes::default();
            let mut old_pending = Vec::new();
            for tick in 0..4 {
                let new_events = {
                    let pending = std::cell::RefCell::new(&mut pending);
                    let mobs = std::cell::RefCell::new(&mut new_mobs);
                    crowd_tick(
                        n,
                        tick,
                        |e, from| take_mob_pushes(e, from, &mut pending.borrow_mut()),
                        |i| {
                            apply_mob_pushes(
                                &mut mobs.borrow_mut()[i as usize],
                                &mut pending.borrow_mut(),
                            )
                        },
                    )
                };
                let old_events = {
                    let pending = std::cell::RefCell::new(&mut old_pending);
                    let v = std::cell::RefCell::new(&mut old_v);
                    crowd_tick(
                        n,
                        tick,
                        |e, from| take_old(e, from, &mut pending.borrow_mut()),
                        |i| {
                            apply_old(
                                &mut v.borrow_mut()[i as usize],
                                i,
                                &mut pending.borrow_mut(),
                            )
                        },
                    )
                };
                assert_eq!(format!("{new_events:?}"), format!("{old_events:?}"));
                for i in 0..n as usize {
                    let (a, b) = (new_mobs[i].core.velocity, old_v[i]);
                    assert_eq!(
                        (a.x.to_bits(), a.y.to_bits(), a.z.to_bits()),
                        (b.x.to_bits(), b.y.to_bits(), b.z.to_bits()),
                        "{n} mobs, tick {tick}, mob {i}"
                    );
                }
            }
        }
    }

    /// One tick of a pen of `n` mobs pushing each other.
    #[test]
    #[ignore]
    fn push_cost() {
        for n in [10u32, 30, 100, 200] {
            let mut ms = mobs(n);
            let mut v = vec![Vec3::ZERO; n as usize];
            let t = std::time::Instant::now();
            {
                let pending = std::cell::RefCell::new(Vec::new());
                let v = std::cell::RefCell::new(&mut v);
                crowd_tick(
                    n,
                    0,
                    |e, from| take_old(e, from, &mut pending.borrow_mut()),
                    |i| {
                        apply_old(
                            &mut v.borrow_mut()[i as usize],
                            i,
                            &mut pending.borrow_mut(),
                        )
                    },
                );
            }
            let before = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            {
                let pending = std::cell::RefCell::new(PendingPushes::default());
                let ms = std::cell::RefCell::new(&mut ms);
                crowd_tick(
                    n,
                    0,
                    |e, from| take_mob_pushes(e, from, &mut pending.borrow_mut()),
                    |i| {
                        apply_mob_pushes(
                            &mut ms.borrow_mut()[i as usize],
                            &mut pending.borrow_mut(),
                        )
                    },
                );
            }
            let after = t.elapsed().as_secs_f64() * 1e3;
            println!("{n} mobs pushing each other: {before:.3} ms -> {after:.3} ms");
        }
    }
}

#[cfg(test)]
mod held_stack_tests {
    use super::*;

    #[test]
    fn replacing_even_the_same_item_clears_its_old_components() {
        let mut extra = Extra::default();
        let mut named = crate::items::ItemStack::new("minecraft:diamond_sword", 1);
        named.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("Old Sword".into()));
        extra.set_main_hand_stack(Some(named.clone()));
        assert_eq!(
            extra.main_hand_stack().unwrap().custom_name().as_deref(),
            Some("Old Sword")
        );
        extra.set_main_hand(Some(named.item.clone()));
        assert_eq!(extra.main_hand_stack().unwrap().custom_name(), None);
        extra.set_main_hand_stack(Some(named));
        extra.take_slot_id(sunrise_items::equipment::MAINHAND);
        assert!(extra.main_hand_id().is_none());
        assert!(extra.main_hand_stack().is_none());
    }
}

#[cfg(test)]
mod fire_resistance_damage_tests {
    use super::*;

    fn pig() -> Mob {
        let mut kind = super::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = Species::Pig;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    #[test]
    fn fire_resistance_rejects_fire_before_health_and_hurt_cooldown() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        for kind in [
            DamageKind::Campfire,
            DamageKind::Fireball,
            DamageKind::HotFloor,
            DamageKind::InFire,
            DamageKind::Lava,
            DamageKind::OnFire,
            DamageKind::SulfurCubeHot,
        ] {
            let mut mob = pig();
            mob.add_effect("minecraft:fire_resistance", -1, 0);
            assert!(!mob.damage(level, 1.0, Damage::of(kind)), "{kind:?}");
            assert_eq!(mob.health, 10.0, "{kind:?}");
            assert_eq!(
                (mob.hurt_time, mob.invulnerable, mob.last_hurt),
                (0, 0, 0.0)
            );
            assert!(mob.last_damage.is_none());
            assert!(mob.outbox.is_empty());
            // A refused fire hit must not prevent the next ordinary hit.
            assert!(mob.damage(level, 1.0, Damage::of(DamageKind::Cactus)));
            assert_eq!(mob.health, 9.0);

            let mut bare = pig();
            assert!(bare.damage(level, 1.0, Damage::of(kind)));
            assert_eq!(bare.health, 9.0);
            assert!(
                !bare.damage(level, 1.0, Damage::of(kind)),
                "equal hit during cooldown"
            );
            assert!(
                bare.damage(level, 2.0, Damage::of(kind)),
                "stronger hit during cooldown"
            );
            assert_eq!(bare.health, 8.0);

            let mut resistant = pig();
            resistant.add_effect("minecraft:resistance", -1, 0);
            assert!(resistant.damage(level, 1.0, Damage::of(kind)));
            assert_eq!(resistant.health, 9.2);

            let mut invulnerable = pig();
            invulnerable.invulnerable_flag = true;
            assert!(!invulnerable.damage(level, 1.0, Damage::of(kind)));
            assert_eq!(invulnerable.health, 10.0);
        }
    }

    #[test]
    fn species_hurt_callbacks_still_run_before_the_living_fire_guard() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut mob = pig();
        let kind = Arc::make_mut(&mut mob.kind);
        kind.id = "minecraft:bat".into();
        kind.species = Species::Bat;
        bat::set_resting(&mut mob, true);
        mob.add_effect("minecraft:fire_resistance", -1, 0);
        assert!(!mob.damage(level, 1.0, Damage::of(DamageKind::InFire)));
        assert!(!bat::resting(&mob));
        assert_eq!(mob.health, 10.0);
        assert_eq!(mob.invulnerable, 0);
    }

    #[test]
    fn reflected_ghast_fireball_checks_large_fireball_and_player_not_damage_type() {
        let mut test_level = crate::health::TestLevel::new(0);
        let ghast = || {
            let mut mob = pig();
            let kind = Arc::make_mut(&mut mob.kind);
            kind.id = "minecraft:ghast".into();
            kind.species = Species::Ghast;
            kind.flags.fire_immune = true;
            mob
        };
        let large_fireball = crate::health::Attack {
            attacker: 7,
            direct: Some(15),
            direct_kind: Some(crate::health::DirectEntity::LargeFireball),
            ..Default::default()
        };
        let small_fireball = crate::health::Attack {
            attacker: 7,
            direct: Some(16),
            direct_kind: Some(crate::health::DirectEntity::Projectile),
            ..Default::default()
        };
        let player_direct = crate::health::Attack {
            attacker: 7,
            direct: Some(7),
            direct_kind: Some(crate::health::DirectEntity::Living),
            ..Default::default()
        };
        let unattributed = DamageKind::Named(NamedDamage::new(
            "minecraft:unattributed_fireball",
            NamedDamage::IS_FIRE,
        ));
        let custom_fire =
            DamageKind::Named(NamedDamage::new("example:flame", NamedDamage::IS_FIRE));

        // Varying damage type with fixed LargeFireball + Player still counts as reflected:
        // bypasses fire immunity, deals 1000 damage, and reports success even under Fire Resistance.
        for kind in [
            DamageKind::Fireball,
            unattributed,
            DamageKind::InFire,
            custom_fire,
            DamageKind::Generic,
        ] {
            let source = Damage {
                kind,
                attacker: Some(Who::Player),
                direct: None,
                from: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            let mut mob = ghast();
            assert!(
                mob.damage(
                    &mut test_level.level().attacked_by(&large_fireball),
                    1.0,
                    source
                ),
                "LargeFireball + Player must hurt ghast for {kind:?}"
            );
            assert_eq!(
                mob.health, 0.0,
                "reflected LargeFireball deals 1000 damage for {kind:?}"
            );

            if source.is_fire() {
                let mut resistant = ghast();
                resistant.add_effect("minecraft:fire_resistance", -1, 0);
                assert!(resistant.damage(
                    &mut test_level.level().attacked_by(&large_fireball),
                    1.0,
                    source,
                ));
                assert_eq!(resistant.health, 10.0);
                assert_eq!(resistant.invulnerable, 0);
            }

            // Even when `super.hurtServer` refuses on hurt cooldown, `Ghast.hurtServer` still
            // reports success for a reflected large fireball.
            let mut cooling = ghast();
            cooling.invulnerable = 20;
            cooling.last_hurt = 2000.0;
            assert!(
                cooling.damage(
                    &mut test_level.level().attacked_by(&large_fireball),
                    1.0,
                    source,
                ),
                "reflected LargeFireball must return true on hurt cooldown for {kind:?}"
            );
            assert_eq!(cooling.health, 10.0);
        }

        // Varying entities with fixed fireball damage type: non-LargeFireball direct entity or
        // non-player cause does NOT bypass fire immunity or trigger the 1000-damage reflection.
        for kind in [DamageKind::Fireball, unattributed] {
            let by_player = Damage {
                kind,
                attacker: Some(Who::Player),
                direct: None,
                from: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            for attack in [&small_fireball, &player_direct, &crate::health::NO_ATTACK] {
                let mut mob = ghast();
                assert!(
                    !mob.damage(&mut test_level.level().attacked_by(attack), 1.0, by_player),
                    "non-LargeFireball must not bypass ghast fire immunity for {kind:?}"
                );
                assert_eq!(mob.health, 10.0);
            }

            let by_mob = Damage {
                kind,
                attacker: Some(Who::Mob(5)),
                direct: None,
                from: None,
                direct_on_fire: false,
                attacker_species: None,
            };
            let mob_fireball = crate::health::Attack {
                attacker: 5,
                direct: Some(15),
                direct_kind: Some(crate::health::DirectEntity::LargeFireball),
                ..Default::default()
            };
            let mut mob = ghast();
            assert!(!mob.damage(
                &mut test_level.level().attacked_by(&mob_fireball),
                1.0,
                by_mob
            ));
            assert_eq!(mob.health, 10.0);
        }
    }
}

#[cfg(test)]
mod magic_absorb_tests {
    use super::sensor_scan_tests::kind;
    use super::*;
    use sunrise_core::geometry::Vec3;

    fn witch() -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = "minecraft:witch".into();
        k.species = Species::Witch;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    /// `MobEffectInstance.update` for the flags of an effect a mob has: a new instance that is
    /// not ambient takes the ambient flag off an ambient one, one that is ambient does not unless
    /// the effect itself changes, and visibility is always the new instance's.
    #[test]
    fn an_effect_added_again_updates_its_ambient_and_visible_flags_as_vanilla() {
        let mut m = witch();
        let speed = "minecraft:speed";
        // A new effect takes its flags as they are.
        assert!(m.add_effect_with("speed", 600, 0, true, false));
        assert!(
            m.extra.ambient_effects.contains(&speed) && m.extra.hidden_effects.contains(&speed)
        );
        // The same effect, no stronger and no longer, ambient again and visible: ambient stays
        // (nothing changed), the visibility follows.
        assert!(m.add_effect_with("speed", 100, 0, true, true));
        assert_eq!(
            m.extra.effects,
            vec![crate::mobs::StoredEffect::new(speed, 600, 0)]
        );
        assert!(
            m.extra.ambient_effects.contains(&speed) && !m.extra.hidden_effects.contains(&speed)
        );
        // Not ambient: it takes the flag off, though nothing else changed.
        assert!(m.add_effect_with("speed", 100, 0, false, true));
        assert!(!m.extra.ambient_effects.contains(&speed));
        // Ambient over a not ambient one that does not change: not taken; one that changes: taken.
        assert!(!m.add_effect_with("speed", 100, 0, true, true));
        assert!(!m.extra.ambient_effects.contains(&speed));
        assert!(m.add_effect_with("speed", 900, 0, true, true));
        assert!(m.extra.ambient_effects.contains(&speed));
        assert_eq!(
            m.extra.effects,
            vec![crate::mobs::StoredEffect::new(speed, 900, 0)]
        );
    }

    /// `MobEffectInstance.showIcon` on a mob: a new instance keeps its own, `update` always takes
    /// the incoming one (a change by itself counts), and the basic overload leaves it alone.
    #[test]
    fn a_mobs_effect_keeps_its_icon_flag_apart_from_its_particles() {
        let mut m = witch();
        let speed = "minecraft:speed";
        let instance = |ticks, show_icon| {
            let mut e = crate::effects::EffectInstance::new(speed, ticks, 0);
            e.show_icon = show_icon;
            e
        };
        let icon = |m: &Mob| m.extra.effects[0].show_icon;
        assert!(m.add_effect_instance(speed, instance(600, false)));
        assert!(!icon(&m) && !m.extra.hidden_effects.contains(&speed));
        assert!(m.add_effect_instance(speed, instance(100, true)));
        assert!(icon(&m));
        assert!(m.add_effect_instance(speed, instance(100, false)));
        m.add_effect("speed", 900, 0);
        assert!(!icon(&m));
        assert_eq!(m.extra.effects[0].duration, 900);
    }

    #[test]
    fn absorption_refills_on_equal_and_weaker_adds() {
        let mut m = witch();
        m.add_effect_with("absorption", 200, 1, false, true);
        m.absorption = 0.0;
        assert!(!m.add_effect_with("absorption", 100, 1, false, true));
        assert_eq!(m.absorption, 8.0);
        m.absorption = 0.0;
        m.add_effect("minecraft:absorption", 50, 0);
        assert_eq!(m.absorption, 4.0);
        assert_eq!(m.extra.effects[0].amplifier, 1);
        assert_eq!(m.extra.effects[0].duration, 200);
    }

    #[test]
    fn absorption_downgrade_keeps_spent_hearts() {
        // LivingEntity.onEffectUpdated -> refreshDirtyAttributes clamps
        // absorption to the new MAX_ABSORPTION (4 for amplifier 0); it never raises it.
        let mut m = witch();
        m.add_effect_with("absorption", 200, 0, false, true);
        m.add_effect_with("absorption", 90, 1, false, true);
        assert_eq!(m.absorption, 8.0);
        m.absorption = 2.0;
        for _ in 0..90 {
            ai::tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut crate::health::TestLevel::new(0).level(),
                None,
            );
        }
        assert_eq!(
            m.extra.effects,
            vec![crate::mobs::StoredEffect::new(
                "minecraft:absorption",
                110,
                0
            )]
        );
        assert_eq!(m.absorption, 2.0);
    }

    #[test]
    fn heal_without_a_mod_adds_the_amount_up_to_the_maximum() {
        let context = crate::test_resources::server_loop_context();
        let mut m = witch();
        m.health = m.attrs.max_health - 3.0;
        m.heal(context, &|| None, 2.0);
        assert_eq!(m.health, m.attrs.max_health - 1.0);
        m.heal(context, &|| None, 5.0);
        assert_eq!(m.health, m.attrs.max_health);
    }

    #[test]
    fn an_effect_counted_down_leaves_when_no_mod_holds_it() {
        let mut m = witch();
        m.add_effect_with("speed", 3, 0, false, true);
        for _ in 0..4 {
            ai::tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut crate::health::TestLevel::new(0).level(),
                None,
            );
        }
        assert!(m.extra.effects.is_empty(), "{:?}", m.extra.effects);
    }

    #[test]
    fn an_expired_effect_is_admitted_then_removed_on_the_effect_tick() {
        let mut m = witch();
        m.add_effect("speed", -2, 0);
        assert_eq!(m.extra.effects[0].duration, -2);
        ai::tick_effects(
            &mut m,
            crate::test_resources::server_loop_context(),
            &mut crate::health::TestLevel::new(0).level(),
            None,
        );
        assert!(m.extra.effects.is_empty());
    }

    #[test]
    fn stronger_effect_restores_its_hidden_predecessor_after_expiry() {
        let mut m = witch();
        m.add_effect_with("speed", 200, 0, false, true);
        m.add_effect_with("speed", 90, 1, false, true);
        for _ in 0..90 {
            ai::tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut crate::health::TestLevel::new(0).level(),
                None,
            );
        }
        assert_eq!(
            m.extra.effects,
            vec![crate::mobs::StoredEffect::new("minecraft:speed", 110, 0)]
        );
    }

    #[test]
    fn resolved_instances_preserve_mob_identity_through_hidden_promotion() {
        let mut m = witch();
        let def = sunrise_game_data::potions::effect("speed").unwrap();
        let effect = "minecraft:speed";
        assert!(m.add_effect_instance(effect, crate::effects::EffectInstance::from_def(def, 2, 1)));
        assert!(
            !m.add_effect_instance(effect, crate::effects::EffectInstance::from_def(def, 5, 0))
        );
        assert_eq!(m.extra.effect_chains[0].id, effect);
        for _ in 0..2 {
            ai::tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut crate::health::TestLevel::new(0).level(),
                None,
            );
        }
        let restored = &m.extra.effects[0];
        assert_eq!(restored.id, "minecraft:speed");
        assert_eq!((restored.duration, restored.amplifier), (3, 0));
        assert_eq!(restored.registry_index, Some(0));
        assert!(m.extra.effect_chains.is_empty());
    }

    #[test]
    fn weaker_longer_effect_returns_with_its_flags_and_removal_clears_the_chain() {
        let mut m = witch();
        assert!(m.add_effect_with("speed", 2, 1, false, false));
        assert!(!m.add_effect_with("speed", 5, 0, true, false));
        for _ in 0..2 {
            ai::tick_effects(
                &mut m,
                crate::test_resources::server_loop_context(),
                &mut crate::health::TestLevel::new(0).level(),
                None,
            );
        }
        // Added without particles, so without its icon (the five-argument MobEffectInstance).
        assert_eq!(
            m.extra.effects,
            vec![crate::mobs::StoredEffect {
                show_icon: false,
                ..crate::mobs::StoredEffect::new("minecraft:speed", 3, 0)
            }]
        );
        assert!(m.extra.ambient_effects.contains(&"minecraft:speed"));
        assert!(m.extra.hidden_effects.contains(&"minecraft:speed"));
        m.add_effect("speed", 1, 2);
        assert!(m.retain_effects(|_| false));
        assert!(m.extra.effect_chains.is_empty());
        assert!(m.extra.ambient_effects.is_empty());
        assert!(m.extra.hidden_effects.is_empty());
    }

    /// `LivingEntity.playSecondaryHurtSound`: a `thorns` hit that lands whole
    /// sounds `enchant.thorns.hit` where the mob stands, after its own hurt
    /// sound and for a silent mob too (`level.playSound`, not the mob's). The
    /// rest of a stronger hit inside the hurt cooldown makes no sound, and
    /// another kind of hit makes none.
    #[test]
    fn a_thorns_hit_sounds_where_the_mob_stands() {
        let mut fixture = crate::health::TestLevel::new(0);
        let level = &mut fixture.level();
        let thorns = Damage {
            kind: DamageKind::Thorns,
            attacker: Some(Who::Player),
            direct: None,
            from: Some([4.0, 2.0, 3.0]),
            direct_on_fire: false,
            attacker_species: None,
        };
        let sounds = |m: &Mob| -> Vec<(&'static str, [f64; 3], f32, f32)> {
            m.outbox
                .iter()
                .filter_map(|e| match e {
                    MobEvent::Sound(s, at, volume, pitch) => Some((*s, *at, *volume, *pitch)),
                    _ => None,
                })
                .collect()
        };
        let mut m = witch();
        m.core.position = Vec3::new(1.0, 2.0, 3.0);
        m.silent = true;
        assert!(m.damage(level, 4.0, thorns));
        assert_eq!(
            sounds(&m),
            vec![("enchant.thorns.hit", [1.0, 2.0, 3.0], 1.0, 1.0)]
        );
        m.outbox.clear();
        m.damage(level, 8.0, thorns);
        assert!(sounds(&m).is_empty(), "inside the hurt cooldown");

        let mut loud = witch();
        assert!(loud.damage(level, 4.0, thorns));
        let heard = sounds(&loud);
        assert_eq!(heard.last().map(|s| s.0), Some("enchant.thorns.hit"));
        let mut hit = witch();
        assert!(hit.damage(level, 4.0, Damage::player([4.0, 2.0, 3.0])));
        assert_eq!(heard.len(), sounds(&hit).len() + 1, "{heard:?}");
        assert!(sounds(&hit).iter().all(|s| s.0 != "enchant.thorns.hit"));
    }

    /// `Witch.getDamageAfterMagicAbsorb`: `#witch_resistant_to` (`magic`,
    /// `indirect_magic`, `sonic_boom`, `thorns`) takes 15% of the hit, which
    /// leaves a 10 health witch on 7 of a 20 hit it would not survive whole.
    #[test]
    fn a_witch_takes_15_percent_of_a_witch_resistant_hit() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        for resistant in [
            DamageKind::Magic,
            DamageKind::IndirectMagic,
            DamageKind::SonicBoom,
            DamageKind::Thorns,
        ] {
            let mut m = witch();
            assert!(m.damage(level, 20.0, Damage::of(resistant)));
            assert_eq!(m.health, 7.0, "{resistant:?} is in #witch_resistant_to");
        }
    }

    /// A hit outside the tag (`mob_attack`) takes all of it.
    #[test]
    fn a_witch_takes_all_of_a_physical_hit() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = witch();
        m.damage(level, 4.0, Damage::of(DamageKind::MobAttack));
        assert_eq!(m.health, 6.0);
    }

    /// `Witch.getDamageAfterMagicAbsorb`: a source whose entity is the witch
    /// itself takes nothing, so its own harming potion cannot hurt it.
    #[test]
    fn a_witch_takes_nothing_from_its_own_hit() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = witch();
        let own = Damage {
            direct: None,
            kind: DamageKind::IndirectMagic,
            attacker: Some(Who::Mob(m.core.id)),
            from: None,
            direct_on_fire: false,
            attacker_species: Some(species::vanilla_id(Species::Witch)),
        };
        m.damage(level, 20.0, own);
        assert_eq!(m.health, 10.0);
    }

    /// `damage_by` with a thrown potion's `indirectMagic(potion, owner)`: the
    /// hit keeps the potion as its direct entity and is the thrower's (a
    /// player's sets `lastHurtByPlayer`, a dispenser's names nobody); the next
    /// hit that names no direct entity forgets it.
    #[test]
    fn a_potion_hit_keeps_its_direct_entity_and_owner() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
        let thrown = Damage::indirect_magic(
            "minecraft:splash_potion",
            Some(Who::Player),
            [0.0, 1.0, 0.0],
        );
        assert!(m.damage_by(level, 1.0, thrown, "minecraft:splash_potion"));
        assert_eq!(m.last_direct, Some("minecraft:splash_potion"));
        let (last, _) = m.last_damage.unwrap();
        assert_eq!(last.kind, DamageKind::IndirectMagic);
        assert_eq!(last.attacker, Some(Who::Player));
        assert_eq!(m.ai.last_hurt_by_player, 100);
        m.invulnerable = 0;
        assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!(m.last_direct, None);

        let mut m = Mob::new(1, kind(), Vec3::ZERO, 0.0);
        let dispensed =
            Damage::indirect_magic("minecraft:area_effect_cloud", None, [0.0, 1.0, 0.0]);
        assert!(m.damage_by(level, 1.0, dispensed, "minecraft:area_effect_cloud"));
        assert_eq!(m.last_direct, Some("minecraft:area_effect_cloud"));
        assert_eq!(m.ai.last_hurt_by_player, 0);
    }

    /// A harming potion's hit on a witch through `damage_by` is cut to 15%
    /// once (`getDamageAfterMagicAbsorb`), not again by the potion code.
    #[test]
    fn a_witch_takes_15_percent_of_a_potion_hit() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = witch();
        let thrown = Damage::indirect_magic(
            "minecraft:splash_potion",
            Some(Who::Player),
            [0.0, 1.0, 0.0],
        );
        assert!(m.damage_by(level, 20.0, thrown, "minecraft:splash_potion"));
        assert_eq!(m.health, 7.0);
    }
}

#[cfg(test)]
mod armor_hurt_tests {
    use super::sensor_scan_tests::kind;
    use super::*;
    use sunrise_core::geometry::Vec3;

    fn horse() -> Mob {
        mob("minecraft:horse", Species::Horse)
    }

    fn mob(id: &str, species: Species) -> Mob {
        let mut kind = kind();
        let k = Arc::make_mut(&mut kind);
        k.id = id.into();
        k.species = species;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    #[test]
    fn equipment_stacks_reads_full_offhand() {
        let mut horse = horse();
        let mut stack = crate::items::ItemStack::new("minecraft:shield", 3);
        stack.damage = 17;
        finalize::set_item_stack(&mut horse, finalize::OFFHAND, stack.clone());
        assert_eq!(horse.equipment_stacks()[1], Some(stack));
    }

    #[test]
    fn removing_body_equipment_keeps_the_whole_stack() {
        let mut horse = horse();
        let mut stack = crate::items::ItemStack::new("minecraft:red_carpet", 3);
        stack.damage = 7;
        stack.data_mut().custom_name = Some(sunrise_core::nbt::Tag::String("kept".into()));
        horse.extra.set_body_stack(Some(stack.clone()));
        assert_eq!(horse.take_body_equipment(), Some(stack));
        assert_eq!(horse.take_body_equipment(), None);
    }

    #[test]
    fn replacing_armor_with_same_item_forgets_old_stack() {
        let mut horse = horse();
        let mut old = crate::items::ItemStack::new("minecraft:iron_helmet", 1);
        old.damage = 8;
        horse.set_equipment_stack(5, Some(old));
        let mut replacement = crate::items::ItemStack::new("minecraft:iron_helmet", 2);
        replacement.damage = 3;
        finalize::set_item_stack(&mut horse, finalize::HEAD, replacement.clone());
        assert_eq!(horse.equipment_stacks()[5], Some(replacement));
    }

    #[test]
    fn saddle_stack_keeps_count() {
        let mut horse = horse();
        let stack = crate::items::ItemStack::new("minecraft:saddle", 3);
        horse.set_saddle(Some(stack.clone()));
        assert_eq!(horse.saddle_item(), Some(stack));
    }

    /// `Entity.hurt` on a client level does nothing: the horse a rider's
    /// client drives takes no fall of its own, and the server's health stays
    /// (#15294: the client's copy died and lay on the ground, still ridable).
    #[test]
    fn a_client_copy_takes_no_fall_damage() {
        let context = crate::test_resources::server_loop_context();
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = horse();
        m.extra.client_side = true;
        let health = m.health;
        let mut events = Vec::new();
        assert!(!m.damage(level, 20.0, Damage::of(DamageKind::Fall)));
        m.cause_fall_damage_at(
            context,
            level,
            30.0,
            1.0,
            &mut events,
            None,
            DamageKind::Fall,
        );
        assert_eq!(m.health, health);
        assert_eq!(m.hurt_time, 0);
        assert!(m.alive());
        // The server's copy of the same fall is hurt.
        let mut server = horse();
        server.cause_fall_damage_at(
            context,
            level,
            30.0,
            1.0,
            &mut events,
            None,
            DamageKind::Fall,
        );
        assert!(server.health < health);
    }

    /// `LivingEntity.hurtArmor` (`doHurtEquipment`): a hit that lands on a mob
    /// wearing body armour leaves the piece owing a wear, which the host
    /// applies with the item's own maximum and fire rules.
    #[test]
    fn a_hurt_horse_reports_the_body_armour_wear() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let hit = Damage {
            kind: DamageKind::MobAttack,
            attacker: None,
            direct: None,
            from: None,
            direct_on_fire: false,
            attacker_species: None,
        };
        let mut m = horse();
        m.extra
            .set_body(Some("minecraft:diamond_horse_armor".into()));
        assert!(m.damage(level, 6.0, hit), "the hit landed");
        let owed = m.outbox.iter().find_map(|e| match e {
            MobEvent::ArmorHurt { amount, .. } => Some(*amount),
            _ => None,
        });
        assert!(
            owed.is_some_and(|amount| amount > 0.0),
            "the worn armour owes a wear: {owed:?}"
        );
        // A horse with no body armour owes nothing.
        let mut bare = horse();
        assert!(bare.damage(level, 6.0, hit));
        assert!(
            !bare
                .outbox
                .iter()
                .any(|e| matches!(e, MobEvent::ArmorHurt { .. }))
        );
    }

    /// `Horse` is the only mob that overrides `LivingEntity.hurtArmor` (the
    /// base one is empty, `LivingEntity.java:1887`), so a donkey wearing a body
    /// item — `/item replace entity @e[type=minecraft:donkey,limit=1]
    /// armor.body with minecraft:wolf_armor` — wears nothing.
    #[test]
    fn a_donkey_wearing_a_body_item_wears_nothing() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut donkey = mob("minecraft:donkey", Species::Donkey);
        donkey.extra.set_body(Some("minecraft:wolf_armor".into()));
        assert!(
            donkey.damage(level, 6.0, Damage::of(DamageKind::MobAttack)),
            "the hit landed"
        );
        assert!(
            !donkey
                .outbox
                .iter()
                .any(|e| matches!(e, MobEvent::ArmorHurt { .. })),
            "only a horse's own override wears its body piece"
        );
    }

    /// Vanilla holds a head item and a body item at once on the mobs with a
    /// body slot (`LivingEntity.setItemSlot` over `EntityEquipment`): the
    /// packet keeps the helmet on 5 and the armour on 6, `/item` reads each
    /// back, and the armour value is the body piece's.
    #[test]
    fn a_horse_holds_a_helmet_and_its_body_armour_at_once() {
        use sunrise_core::equipment_slot::EquipmentSlot;
        let mut m = horse();
        m.extra.set_slot_id(
            sunrise_items::equipment::HEAD,
            Some("minecraft:iron_helmet".into()),
        );
        m.extra
            .set_body(Some("minecraft:diamond_horse_armor".into()));
        let gear = m.equipment_stacks();
        assert_eq!(
            gear[5].as_ref().map(|s| s.item.as_ref().to_owned()),
            Some("minecraft:iron_helmet".to_owned())
        );
        assert_eq!(
            gear[6].as_ref().map(|s| s.item.as_ref().to_owned()),
            Some("minecraft:diamond_horse_armor".to_owned())
        );
        let slot = |s| m.item_by_slot(s).map(|i| i.item.as_ref().to_owned());
        assert_eq!(
            slot(EquipmentSlot::Head),
            Some("minecraft:iron_helmet".to_owned())
        );
        assert_eq!(
            slot(EquipmentSlot::Body),
            Some("minecraft:diamond_horse_armor".to_owned())
        );
        // Death keeps both (`Mob.dropCustomDeathLoot` by slot).
        let body = crate::mobs::drops::slot_item(&m, "body").unwrap();
        let head = crate::mobs::drops::slot_item(&m, "head").unwrap();
        assert_eq!(body.item, "minecraft:diamond_horse_armor");
        assert_eq!(head.item, "minecraft:iron_helmet");
    }

    /// `getDamageAfterArmorAbsorb` asks `hurtArmor` only when the damage type
    /// is not in `#bypasses_armor` (`LivingEntity.java:1907-1909`), so a horse
    /// that falls keeps its body piece whole.
    #[test]
    fn a_fall_does_not_wear_the_body_piece() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = horse();
        m.extra
            .set_body(Some("minecraft:diamond_horse_armor".into()));
        assert!(
            m.damage(level, 6.0, Damage::of(DamageKind::Fall)),
            "the fall landed"
        );
        assert!(
            !m.outbox
                .iter()
                .any(|e| matches!(e, MobEvent::ArmorHurt { .. })),
            "a #bypasses_armor hit asks for no wear"
        );
    }

    /// The wear is measured by the damage `hurtArmor` is handed, which is the
    /// one the armour, toughness and enchantment reductions have not touched
    /// yet: 8 raw damage is `8 / 4 = 2` durability even though plate leaves far
    /// less than 8 through to the health.
    #[test]
    fn the_wear_is_the_damage_before_the_armour_reduction() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = horse();
        let k = Arc::make_mut(&mut m.kind);
        k.armor = 20.0;
        m.extra
            .set_body(Some("minecraft:diamond_horse_armor".into()));
        let before = m.health;
        assert!(m.damage(level, 8.0, Damage::of(DamageKind::MobAttack)));
        assert!(m.health < before, "the hit reached the health");
        let owed = m.outbox.iter().find_map(|e| match e {
            MobEvent::ArmorHurt { amount, .. } => Some(*amount),
            _ => None,
        });
        assert_eq!(
            owed,
            Some(8.0),
            "the pre-reduction damage, not the damage the health took"
        );
    }
}

#[cfg(test)]
mod allay_damage_identity_tests {
    use super::*;

    const ACTUAL: [i32; 4] = [101, 102, 103, 104];
    const OTHER: [i32; 4] = [10, 20, 30, 40];

    fn allay(liked: Option<[i32; 4]>) -> Mob {
        let mut kind = (*super::sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:allay".into();
        kind.species = Species::Allay;
        kind.max_health = 20.0;
        let mut m = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
        m.extra.tame = liked.is_some();
        m.extra.owner = liked;
        m
    }

    #[test]
    fn verified_player_damage_compares_live_liked_uuid() {
        let mut test_level = crate::health::TestLevel::new(0);
        let attack = crate::health::Attack {
            attacker: 7,
            player_uuid: Some(ACTUAL),
            attacker_uuid: None,
            ..Default::default()
        };
        let mut level = test_level.level().attacked_by(&attack);
        for liked in [Some(ACTUAL), Some(OTHER), None] {
            let mut m = allay(liked);
            let accepted = m.damage(&mut level, 2.0, Damage::player([0.0; 3]));
            assert_eq!(accepted, liked != Some(ACTUAL), "liked={liked:?}");
            assert_eq!(m.health, if accepted { 18.0 } else { 20.0 });
            assert_eq!(m.hurt_time, if accepted { 10 } else { 0 });
            assert_eq!(m.extra.owner, liked);
        }
        // A UUID context alone must not turn a source without a player into its liked player.
        let mut m = allay(Some(ACTUAL));
        assert!(m.damage(&mut level, 2.0, Damage::of(DamageKind::Generic)));
        assert_eq!(m.health, 18.0);
    }

    #[test]
    fn unverified_player_identity_never_matches_the_liked_player() {
        let mut test_level = crate::health::TestLevel::new(0);
        let mut level = test_level.level();
        for liked in [Some(ACTUAL), Some(OTHER), None] {
            let mut m = allay(liked);
            assert!(m.damage(&mut level, 2.0, Damage::player([0.0; 3])));
            assert_eq!(m.health, 18.0);
            // A projectile without a verified player cannot match a liked UUID either.
            let mut m = allay(liked);
            let arrow = Damage {
                direct: None,
                kind: DamageKind::Arrow,
                ..Damage::player([0.0; 3])
            };
            assert!(m.damage_projectile(&mut level, 2.0, arrow, None, [1.0, 0.0]));
            assert_eq!(m.health, 18.0);
            assert!(m.projectile_motion.is_none());
        }
        let mut m = allay(Some(ACTUAL));
        assert!(m.damage(&mut level, 2.0, Damage::of(DamageKind::Generic)));
    }
}

#[cfg(test)]
mod totem_tests {
    use super::*;

    fn fox() -> Mob {
        let mut t = (*crate::mobs::sensor_scan_tests::kind()).clone();
        t.species = Species::Fox;
        t.max_health = 10.0;
        Mob::new(1, Arc::new(t), Vec3::ZERO, 0.0)
    }

    pub(super) fn totem_with_components() -> crate::items::ItemStack {
        use sunrise_core::nbt::Tag;
        let effect = |id: &str, duration, amplifier| {
            Tag::compound([
                ("id", Tag::String(id.into())),
                ("duration", Tag::Int(duration)),
                ("amplifier", Tag::Int(amplifier)),
            ])
        };
        let mut stack = crate::items::ItemStack::new("minecraft:totem_of_undying", 1);
        stack.data_mut().set_other(
            "minecraft:death_protection",
            Some(Tag::compound([(
                "death_effects",
                Tag::List(vec![
                    Tag::compound([("type", Tag::String("minecraft:clear_all_effects".into()))]),
                    Tag::compound([
                        ("type", Tag::String("minecraft:apply_effects".into())),
                        (
                            "effects",
                            Tag::List(vec![
                                effect("minecraft:regeneration", 900, 1),
                                effect("minecraft:absorption", 100, 1),
                                effect("minecraft:fire_resistance", 800, 0),
                            ]),
                        ),
                    ]),
                ]),
            )])),
        );
        stack
    }

    #[test]
    fn a_death_component_adds_an_instant_effect_without_ticking_it() {
        let mut level = crate::health::TestLevel::new(0);
        let mut mob = fox();
        mob.health = 1.0;
        for (id, before, after) in [
            ("minecraft:instant_health", 1.0, 9.0),
            ("minecraft:instant_health", 9.0, 10.0),
            ("minecraft:instant_damage", 10.0, 0.0),
        ] {
            mob.apply_consume_effect(&crate::items::ConsumeEffect::ApplyEffects {
                probability: 1.0,
                effects: vec![crate::items::ConsumeEffectSpec {
                    id: id.into(),
                    duration: 1,
                    amplifier: 1,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                }],
            });
            assert_eq!(mob.health, before, "adding {id} does not tick it");
            ai::tick_effects(
                &mut mob,
                crate::test_resources::server_loop_context(),
                &mut level.level(),
                None,
            );
            assert_eq!(mob.health, after);
        }
    }

    /// `LivingEntity.checkTotemDeathProtection`: a totem in the mouth takes
    /// the killing blow, the fox stays at 1 health with the totem's effects,
    /// and entity event 35 tells the clients to draw it.
    #[test]
    fn a_totem_in_the_mouth_saves_a_fox() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = fox();
        m.extra.set_main_hand_stack(Some(totem_with_components()));
        assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
        assert!(m.alive(), "the totem kept it alive");
        assert_eq!(m.health, 1.0);
        assert_eq!(m.extra.main_hand_id(), None, "the totem was used up");
        // DeathProtection.TOTEM_EFFECTS.
        assert_eq!(
            m.extra.effects,
            vec![
                crate::mobs::StoredEffect::new("minecraft:regeneration", 900, 1),
                crate::mobs::StoredEffect::new("minecraft:absorption", 100, 1),
                crate::mobs::StoredEffect::new("minecraft:fire_resistance", 800, 0),
            ]
        );
        assert!(
            m.outbox
                .iter()
                .any(|e| matches!(e, MobEvent::EntityEvent { event: 35, .. }))
        );
    }

    /// `getItemInHand` asks the main hand first, then the off hand.
    #[test]
    fn a_totem_in_the_off_hand_saves_a_fox_too() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = fox();
        m.extra.set_slot_stack(
            sunrise_items::equipment::OFFHAND,
            Some(totem_with_components()),
        );
        assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
        assert!(m.alive());
        assert_eq!(m.health, 1.0);
        assert_eq!(m.extra.off_hand_id(), None);
    }

    /// Without one in either hand the blow kills it as before.
    #[test]
    fn without_a_totem_the_blow_kills() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = fox();
        m.extra
            .set_main_hand(Some("minecraft:sweet_berries".into()));
        assert!(m.damage(level, 1000.0, Damage::of(DamageKind::Generic)));
        assert!(!m.alive());
    }

    /// `DamageTypeTags.BYPASSES_INVULNERABILITY` (`/kill`, the void) is not
    /// something a totem answers.
    #[test]
    fn a_bypassing_killing_blow_ignores_the_totem() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = fox();
        m.extra.set_main_hand_stack(Some(totem_with_components()));
        assert!(m.damage(level, 1000.0, Damage::of(DamageKind::GenericKill)));
        assert!(!m.alive());
        assert_eq!(
            m.extra.main_hand_id(),
            Some("minecraft:totem_of_undying"),
            "the totem is still in the mouth"
        );
    }
}
#[cfg(test)]
mod effect_refusal_tests {
    use super::*;

    /// A mob of a real type, from the extracted data (`entity-types.json`), so the
    /// `undead`, `MobCategory` and species facts are the ones the game has.
    fn mob(types: &MobTypes, id: &str) -> Mob {
        let kind = Arc::new(types.types.get(id).expect(id).clone());
        Mob::new(1, kind, Vec3::new(0.0, 64.0, 0.0), 0.0)
    }
    /// `LivingEntity.addEffect` asks `canBeAffected` before it stores anything: an
    /// effect the mob's type refuses never joins the list, so the cloud on its head,
    /// the `/effect` reply and an effect tick never see it. The refused ones are the
    /// `ignores_poison_and_regen` tag (which is `#minecraft:undead`), a silverfish's
    /// infested and a slime's oozing, the classes that override the rule, and the
    /// wither, whose `addEffect` refuses every effect.
    #[test]
    fn an_effect_the_mobs_type_refuses_is_never_added() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            return;
        }
        let types =
            MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
        let refused = |id: &str, effect: &'static str| {
            let mut m = mob(&types, id);
            m.add_effect(effect, 200, 0);
            let listed = m.has_effect(effect);
            (listed, m.extra.effects.len())
        };
        // `#minecraft:undead` is the `ignores_poison_and_regen` tag: a zombie, a
        // skeleton and a phantom turn both poison and regeneration away.
        for undead in [
            "minecraft:zombie",
            "minecraft:skeleton",
            "minecraft:phantom",
            "minecraft:zombie_horse",
        ] {
            for effect in ["minecraft:poison", "minecraft:regeneration"] {
                assert_eq!(refused(undead, effect), (false, 0), "{undead} {effect}");
            }
            // Every other effect still lands on it.
            assert_eq!(refused(undead, "minecraft:strength"), (true, 1), "{undead}");
        }
        // The tag's other two effects, each refused by the one type in it.
        assert_eq!(
            refused("minecraft:silverfish", "minecraft:infested"),
            (false, 0)
        );
        assert_eq!(
            refused("minecraft:silverfish", "minecraft:poison"),
            (true, 1)
        );
        assert_eq!(refused("minecraft:slime", "minecraft:oozing"), (false, 0));
        // A magma cube is not in `immune_to_oozing`, so oozing takes.
        assert_eq!(
            refused("minecraft:magma_cube", "minecraft:oozing"),
            (true, 1)
        );
        // Spider.canBeAffected and CaveSpider's inheritance: poison is refused, and a
        // nautilus refuses it too (AbstractNautilus.canBeAffected), the zombie one
        // through the same override, an ordinary mob not at all.
        for spider in [
            "minecraft:spider",
            "minecraft:cave_spider",
            "minecraft:nautilus",
        ] {
            assert_eq!(refused(spider, "minecraft:poison"), (false, 0), "{spider}");
        }
        assert_eq!(refused("minecraft:cow", "minecraft:poison"), (true, 1));
        // WitherBoss.addEffect returns false: the boss takes no effect at all.
        for effect in [
            "minecraft:wither",
            "minecraft:strength",
            "minecraft:speed",
            "minecraft:poison",
        ] {
            assert_eq!(
                refused("minecraft:wither", effect),
                (false, 0),
                "wither {effect}"
            );
        }
        // WitherSkeleton.canBeAffected refuses the wither effect only, which a
        // zombie takes.
        assert_eq!(
            refused("minecraft:wither_skeleton", "minecraft:wither"),
            (false, 0)
        );
        assert_eq!(
            refused("minecraft:wither_skeleton", "minecraft:strength"),
            (true, 1)
        );
        assert_eq!(refused("minecraft:zombie", "minecraft:wither"), (true, 1));
        // Parched.canBeAffected: weakness only, slowness takes.
        assert_eq!(
            refused("minecraft:parched", "minecraft:weakness"),
            (false, 0)
        );
        assert_eq!(
            refused("minecraft:parched", "minecraft:slowness"),
            (true, 1)
        );
    }

    fn check_squid_damage_result(id: &str) {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let types =
            MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
        let mut attacker = mob(&types, "minecraft:cow");
        attacker.core.id = 2;
        attacker.core.position = Vec3::new(4.0, 64.0, 4.0);
        assert!(attacker.alive());
        let by_cow = Damage {
            direct: None,
            kind: DamageKind::Generic,
            ..with_species(
                Damage::mob(attacker.core.id, [4.0, 64.0, 4.0]),
                Species::Cow,
            )
        };
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        // An unrelated parent's generic acceptance remains true.
        let mut cow = mob(&types, "minecraft:cow");
        assert!(cow.damage(level, 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!(cow.health, 9.0);
        // A parent's existing rejection never reaches the subclass aftermath.
        let mut protected = mob(&types, id);
        protected.invulnerable_flag = true;
        assert!(!protected.damage(level, 1.0, by_cow));
        assert_eq!(protected.health, 10.0);
        if protected.species() == Species::GlowSquid {
            assert_eq!(aquatic::dark_ticks(&protected), 0);
        }
        for no_ai in [false, true] {
            for attributed in [true, false] {
                let mut victim = mob(&types, id);
                victim.no_ai = no_ai;
                assert_eq!(victim.health, 10.0);
                assert!(victim.ai.last_hurt_by.is_none());
                let source = if attributed {
                    by_cow
                } else {
                    Damage::of(DamageKind::Generic)
                };
                let accepted = victim.damage(level, 1.0, source);
                // Check the parent's state first: false must not roll back damage.
                assert_eq!(victim.health, 9.0);
                assert_eq!(
                    victim.ai.last_hurt_by,
                    attributed.then_some(Who::Mob(attacker.core.id))
                );
                if victim.species() == Species::GlowSquid {
                    assert_eq!(
                        aquatic::dark_ticks(&victim),
                        if attributed { 100 } else { 0 }
                    );
                }
                assert_eq!(accepted, attributed, "{id} NoAI={no_ai}");
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn glow_squid_damage_result_keeps_parent_health_side_effect() {
        check_squid_damage_result("minecraft:glow_squid");
    }

    #[test]
    #[ignore = "daily"]
    fn squid_damage_result_keeps_parent_health_side_effect() {
        check_squid_damage_result("minecraft:squid");
    }

    /// Squid.hurtServer reports a hit only when a living entity dealt it, so
    /// environmental damage leaves a glow squid glowing; a mob's blow dims it.
    #[test]
    fn only_a_mobs_blow_dims_a_glow_squid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            return;
        }
        let types =
            MobTypes::load_for_server(&root, &MobTypes::root_catalog(&root).unwrap()).unwrap();
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut burned = mob(&types, "minecraft:glow_squid");
        burned.health = 10.0;
        assert!(!burned.damage(level, 1.0, Damage::of(DamageKind::Campfire)));
        assert_eq!(burned.health, 9.0);
        assert_eq!(aquatic::dark_ticks(&burned), 0);
        let mut struck = mob(&types, "minecraft:glow_squid");
        struck.health = 10.0;
        assert!(struck.damage(level, 1.0, Damage::mob(2, [0.0, 64.0, 0.0])));
        assert_eq!(struck.health, 9.0);
        assert_eq!(aquatic::dark_ticks(&struck), 100);
    }
}
#[cfg(test)]
#[test]
fn content_mob_tag_slot_uses_the_entity_registry_index() {
    use crate::items::{EntityTypeTags, Items};
    use serde_json::json;
    use sunrise_world::loot::PackOverlay;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("entity-types.json"),
        json!({
            "test:walker": {"template": "minecraft:zombie"},
            "minecraft:item": {},
            "minecraft:zombie": {},
        })
        .to_string(),
    )
    .unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let tags = root.join("data/minecraft/tags/entity_type");
    fs::create_dir_all(&tags).unwrap();
    fs::write(
        tags.join("powder_snow_walkable_mobs.json"),
        r#"{"values":["test:walker"]}"#,
    )
    .unwrap();
    let attributes = sunrise_world::attributes::entity::Catalog::from_json(&json!({
        "data_version": sunrise_core::version::DATA_VERSION,
        "attributes": [], "entities": {},
    }))
    .unwrap();
    let types = MobTypes::load_for_server(root, &Arc::new(attributes)).unwrap();
    let defaults = sunrise_world::item_defaults::read(root).unwrap();
    let items = Items::tags_only(root, &PackOverlay::NONE, &defaults).unwrap();
    let ids = items.component_registry.ids(EntityTypeTags::REGISTRY);
    let slot = types.types["test:walker"].flags.entity_tag_slot.unwrap();
    assert_eq!(ids[slot], "test:walker");
    assert!(
        items
            .entity_type_tags
            .has_bit(Some(slot), EntityTypeTags::POWDER_SNOW_WALKABLE)
    );
}

#[cfg(test)]
mod named_damage_tests {
    use super::*;

    fn pig() -> Mob {
        let mut kind = super::sensor_scan_tests::kind();
        let def = Arc::make_mut(&mut kind);
        def.id = "minecraft:pig".into();
        def.species = Species::Pig;
        def.armor = 20.0;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }
    fn fire(tags: u32) -> Damage {
        Damage::of(DamageKind::Named(NamedDamage::new(
            "example:fan_fire",
            NamedDamage::IS_FIRE | NamedDamage::BYPASSES_ARMOR | tags,
        )))
    }
    #[test]
    fn named_fire_uses_normal_immunity_and_protection_without_becoming_on_fire() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut resistant = pig();
        resistant.add_effect("minecraft:fire_resistance", -1, 0);
        assert!(!resistant.damage(level, 2.0, fire(0)));
        assert_eq!((resistant.health, resistant.invulnerable), (10.0, 0));
        let mut immune = pig();
        Arc::make_mut(&mut immune.kind).flags.fire_immune = true;
        assert!(!immune.damage(level, 2.0, fire(0)));
        let mut bare = pig();
        assert!(bare.damage(level, 2.0, fire(0)));
        assert_eq!(bare.health, 8.0); // bypasses the 20 armor points
        assert!(bare.core.velocity.x != 0.0 || bare.core.velocity.z != 0.0);
        assert_eq!(bare.last_damage.unwrap().0.kind, fire(0).kind);
        let mut protected = pig();
        gear::set(
            &mut protected,
            gear::CHEST,
            vec![("minecraft:fire_protection".into(), 4)],
        );
        assert!(protected.damage(level, 2.0, fire(0)));
        assert!((protected.health - 8.64).abs() < 0.00001);
        let mut still = pig();
        assert!(still.damage(level, 2.0, fire(NamedDamage::NO_KNOCKBACK)));
        assert_eq!(still.core.velocity, Vec3::ZERO);
    }
    #[test]
    fn named_damage_uses_the_wolf_armor_bypass_tag() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        for (tags, health, armor_damage) in
            [(0, 10.0, 2), (NamedDamage::BYPASSES_WOLF_ARMOR, 8.0, 0)]
        {
            let mut wolf = pig();
            Arc::make_mut(&mut wolf.kind).species = Species::Wolf;
            wolf.extra.set_body(Some("minecraft:wolf_armor".into()));
            let kind = DamageKind::Named(NamedDamage::new(
                "example:hit",
                NamedDamage::BYPASSES_ARMOR | tags,
            ));
            assert!(wolf.damage(level, 2.0, Damage::of(kind)));
            assert_eq!(wolf.health, health);
            assert_eq!(wolf.extra.body_damage(), armor_damage);
        }
    }

    #[test]
    fn named_tags_control_resistance_and_specialist_enchantments() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut mob = pig();
        mob.add_effect("minecraft:resistance", -1, 0);
        assert!(mob.damage(level, 2.0, fire(0)));
        assert!((mob.health - 8.4).abs() < 0.00001);
        let mut bypass = pig();
        bypass.add_effect("minecraft:resistance", -1, 0);
        assert!(bypass.damage(level, 2.0, fire(NamedDamage::BYPASSES_RESISTANCE)));
        assert_eq!(bypass.health, 8.0);
        let mut no_effects = pig();
        no_effects.add_effect("minecraft:resistance", -1, 0);
        gear::set(
            &mut no_effects,
            gear::CHEST,
            vec![("minecraft:fire_protection".into(), 4)],
        );
        assert!(no_effects.damage(level, 2.0, fire(NamedDamage::BYPASSES_EFFECTS)));
        assert_eq!(no_effects.health, 8.0);
        // #bypasses_enchantments (#11308): a warden's sonic boom, or a named
        // type with the tag, is not reduced by Protection, as
        // getDamageAfterMagicAbsorb returns it before the enchantments.
        for kind in [
            DamageKind::SonicBoom,
            DamageKind::Named(NamedDamage::new(
                "example:boom",
                NamedDamage::BYPASSES_ARMOR | NamedDamage::BYPASSES_ENCHANTMENTS,
            )),
        ] {
            let mut plated = pig();
            gear::set(
                &mut plated,
                gear::CHEST,
                vec![("minecraft:protection".into(), 4)],
            );
            assert!(plated.damage(level, 4.0, Damage::of(kind)));
            assert_eq!(plated.health, 6.0, "{kind:?}");
        }
        let mut armor = gear::Gear::default();
        armor.slots[gear::FEET] = vec![("minecraft:feather_falling".into(), 4)];
        armor.slots[gear::CHEST] = vec![("minecraft:blast_protection".into(), 4)];
        let kind = |tags| DamageKind::Named(NamedDamage::new("example:impact", tags));
        assert_eq!(gear::protection_points(&armor, kind(0)), 0.0);
        assert_eq!(
            gear::protection_points(&armor, kind(NamedDamage::IS_FALL)),
            12.0
        );
        assert_eq!(
            gear::protection_points(&armor, kind(NamedDamage::IS_EXPLOSION)),
            8.0
        );
    }
}

#[cfg(test)]
mod silent_voice_tests {
    use super::*;
    use crate::mobs::world::with_test_world;

    /// The sounds `Mob::voice` plays for `ambient_sound` of one mob, with
    /// `silent` set on it, and the random state it leaves behind.
    fn ambient(silent: bool) -> Option<(Vec<(&'static str, f32, f32)>, f32)> {
        let mut out = None;
        let ran = with_test_world(&[], |w, types| {
            let mut m = Mob::new(
                1,
                // A mooshroom: a cow's sounds now come from its sound variant, which this test
                // world doesn't load, while a mooshroom keeps the plain cow ambient (#7035).
                Arc::new(types.types["minecraft:mooshroom"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            );
            m.silent = silent;
            let mut events = Vec::new();
            crate::mobs::ai::ambient_sound(&mut m, w, &mut events);
            let heard = events
                .iter()
                .filter_map(|e| match e {
                    MobEvent::Sound(s, _, volume, pitch) => Some((*s, *volume, *pitch)),
                    _ => None,
                })
                .collect();
            out = Some((heard, m.random.next_float()));
        });
        ran.then_some(out).flatten()
    }

    /// `Mob.playAmbientSound` plays through `Entity.playSound`, which returns
    /// early for a silent entity, so a mob summoned with `Silent:1b` makes no
    /// ambient sound. The pitch is still drawn first, as Java evaluates the
    /// arguments of `playSound(event, getSoundVolume(), getVoicePitch())`
    /// before the call, so the random state is the same either way. Without
    /// the check the silent mooshroom plays `entity.cow.ambient` like the loud one,
    /// and without drawing first its random state falls two draws behind.
    #[test]
    #[ignore = "daily"]
    fn a_silent_mob_makes_no_ambient_sound() {
        let Some((loud, loud_next)) = ambient(false) else {
            return;
        };
        let (quiet, quiet_next) = ambient(true).expect("same data");
        // MushroomCow.getAmbientSound is the cow ambient, its volume (AbstractCow.getSoundVolume)
        // 0.4, and the pitch is the voice pitch.
        assert_eq!(loud.len(), 1);
        assert_eq!(loud[0].0, "entity.cow.ambient");
        assert_eq!(loud[0].1, 0.4);
        assert!((0.8..=1.2).contains(&loud[0].2), "{}", loud[0].2);
        assert!(quiet.is_empty(), "{quiet:?}");
        assert_eq!(quiet_next, loud_next, "the pitch is drawn either way");
    }
}

#[cfg(test)]
mod visibility_percent_tests {
    use super::*;
    /// `LivingEntity.getVisibilityPercent` halves the range for the mob named
    /// on the worn head, and leaves every other mob at full range. A skull
    /// held in the hand does not count: its equippable slot is the head.
    #[test]
    fn worn_mob_heads_halve_that_mobs_detection_range() {
        let see = |head: &str, mob: Species| {
            let mut player = world::test_player(Vec3::ZERO);
            player.head = Some(Arc::from(head));
            player.visibility_percent(mob)
        };
        assert_eq!(see("minecraft:skeleton_skull", Species::Skeleton), 0.5);
        assert_eq!(see("minecraft:zombie_head", Species::Zombie), 0.5);
        assert_eq!(see("minecraft:creeper_head", Species::Creeper), 0.5);
        assert_eq!(see("minecraft:piglin_head", Species::Piglin), 0.5);
        assert_eq!(see("minecraft:piglin_head", Species::PiglinBrute), 0.5);
        assert_eq!(see("minecraft:skeleton_skull", Species::Zombie), 1.0);
        assert_eq!(see("minecraft:piglin_head", Species::ZombifiedPiglin), 1.0);
        assert_eq!(
            see("minecraft:wither_skeleton_skull", Species::WitherSkeleton),
            1.0
        );

        let mut held = world::test_player(Vec3::ZERO);
        held.main_hand = Some(Arc::from("minecraft:skeleton_skull"));
        assert_eq!(held.visibility_percent(Species::Skeleton), 1.0);

        let mut sneaking = world::test_player(Vec3::ZERO);
        sneaking.head = Some(Arc::from("minecraft:skeleton_skull"));
        sneaking.sneaking = true;
        assert_eq!(sneaking.visibility_percent(Species::Skeleton), 0.4);
    }
}

/// Added controls (H248): `LivingEntity.hurtServer` compares a hit inside
/// the hurt cooldown, and keeps `lastHurt`, by its incoming amount; the
/// reductions (`actuallyHurt`) get only the accepted difference.
#[cfg(test)]
mod hurt_cooldown_incoming_tests {
    use super::*;

    fn mob(species: Species) -> Mob {
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.species = species;
        let mut m = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
        m.attrs.max_health = 40.0;
        m.health = 40.0;
        m
    }

    #[test]
    fn full_resistance_keeps_the_incoming_amounts_and_takes_a_stronger_hit() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = mob(Species::Pig);
        m.extra
            .effects
            .push(StoredEffect::new("minecraft:resistance", 600, 4));
        assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!((m.health, m.invulnerable, m.last_hurt), (40.0, 20, 1.0));
        assert!(!m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
        assert!(m.damage(level, 2.0, Damage::of(DamageKind::Generic)));
        assert_eq!((m.health, m.invulnerable, m.last_hurt), (40.0, 20, 2.0));
        assert!(!m.damage(level, 1.5, Damage::of(DamageKind::Generic)));
        assert_eq!(m.last_hurt, 2.0);
    }

    #[test]
    fn the_armor_effectiveness_callback_runs_only_for_accepted_hits() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = mob(Species::Pig);
        // This damage-boundary fixture supplies effective armor directly;
        // equipment attributes are normally prepared by the equipment tick.
        Arc::make_mut(&mut m.kind).armor = 6.0;
        let mut calls = 0;
        let mut breach = |f: f32, _: &mut LegacyRandom| {
            calls += 1;
            f
        };
        assert!(m.damage_with(
            level,
            4.0,
            Damage::of(DamageKind::Cactus),
            Some(&mut breach)
        ));
        assert!(!m.damage_with(
            level,
            4.0,
            Damage::of(DamageKind::Cactus),
            Some(&mut breach)
        ));
        assert!(m.damage_with(
            level,
            8.0,
            Damage::of(DamageKind::Cactus),
            Some(&mut breach)
        ));
        assert_eq!(calls, 2);
        assert_eq!(m.last_hurt, 8.0);
    }

    #[test]
    fn absorption_soaks_the_accepted_difference() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = mob(Species::Pig);
        // Absorption I gives max_absorption 4, so the 1.5 remainder is valid.
        m.add_effect("absorption", 600, 0);
        m.absorption = 1.5;
        assert!(m.damage(level, 1.0, Damage::of(DamageKind::Generic)));
        assert_eq!((m.health, m.absorption), (40.0, 0.5));
        // 3 after 1: the difference 2, the last 0.5 absorption first.
        assert!(m.damage(level, 3.0, Damage::of(DamageKind::Generic)));
        assert_eq!((m.health, m.absorption, m.last_hurt), (38.5, 0.0, 3.0));
    }

    #[test]
    fn a_horse_armor_wears_by_the_accepted_difference() {
        let mut test_level = crate::health::TestLevel::new(0);
        let level = &mut test_level.level();
        let mut m = mob(Species::Horse);
        m.extra.set_body(Some("minecraft:iron_horse_armor".into()));
        assert!(m.damage(level, 4.0, Damage::of(DamageKind::Cactus)));
        assert!(m.damage(level, 8.0, Damage::of(DamageKind::Cactus)));
        let worn: Vec<f32> = m
            .outbox
            .iter()
            .filter_map(|e| match e {
                MobEvent::ArmorHurt { amount, .. } => Some(*amount),
                _ => None,
            })
            .collect();
        assert_eq!(worn, [4.0, 4.0]);
    }
}

#[cfg(test)]
mod hidden_speed_mob_tick_tests {
    use super::*;
    fn full_tick_promotes(no_ai: bool) {
        let admitted = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                let stone = registry.default_state("minecraft:stone").unwrap();
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                world.set(2, 199, 4, stone).unwrap();
            },
            |w, types| {
                let mut m = Mob::new(
                    202,
                    Arc::new(types.types["minecraft:pig"].clone()),
                    Vec3::new(2.5, 200.0, 4.5),
                    0.0,
                );
                m.no_ai = no_ai;
                m.no_gravity = true;
                assert!(m.add_effect_with("minecraft:speed", 200, 0, false, true));
                assert!(m.add_effect_with("minecraft:speed", 40, 1, false, true));
                assert_eq!(
                    m.extra
                        .effects
                        .iter()
                        .map(|e| (e.id, e.duration, e.amplifier))
                        .collect::<Vec<_>>(),
                    [("minecraft:speed", 40, 1)]
                );
                let mut test_level = crate::health::TestLevel::new(202);
                let mut events = Vec::new();
                for _ in 0..39 {
                    assert!(m.tick(w, &mut test_level.level(), &mut events));
                }
                assert_eq!(
                    m.extra
                        .effects
                        .iter()
                        .map(|e| (e.id, e.duration, e.amplifier))
                        .collect::<Vec<_>>(),
                    [("minecraft:speed", 1, 1)]
                );
                assert!(m.tick(w, &mut test_level.level(), &mut events));
                assert_eq!(
                    m.extra
                        .effects
                        .iter()
                        .map(|e| (e.id, e.duration, e.amplifier))
                        .collect::<Vec<_>>(),
                    [("minecraft:speed", 160, 0)],
                    "actual Mob tick must promote its counted-down fallback"
                );
                assert_eq!(m.age, 40);
                assert!(m.tick(w, &mut test_level.level(), &mut events));
                assert_eq!(
                    m.extra
                        .effects
                        .iter()
                        .map(|e| (e.id, e.duration, e.amplifier))
                        .collect::<Vec<_>>(),
                    [("minecraft:speed", 159, 0)]
                );
            },
        );
        // Without the vanilla data under .local/sunrise-client there is no Mob
        // world to tick: the test has nothing to check.
        let _ = admitted;
    }
    #[test]
    #[ignore = "daily"]
    fn noai_full_mob_tick_promotes_speed() {
        full_tick_promotes(true)
    }
    #[test]
    #[ignore = "daily"]
    fn ai_full_mob_tick_promotes_speed() {
        full_tick_promotes(false)
    }
    // Added causal controls; the three original old/fixed tests remain above.
    #[test]
    fn hidden_only_updates_copy_and_clear_readd_keep_active_authority() {
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pig".into();
        kind.species = Species::Pig;
        let mut m = Mob::new(202, Arc::new(kind), Vec3::ZERO, 0.0);
        m.add_effect("night_vision", 400, 0);
        assert!(m.add_effect_with("speed", 200, 0, true, false));
        assert!(m.add_effect_with("speed", 40, 1, false, true));
        assert_eq!(
            (
                m.extra.effect_chains[0].ambient,
                m.extra.effect_chains[0].visible
            ),
            (true, false)
        );
        assert!(!m.add_effect_with("speed", 300, 0, false, true));
        assert_eq!(
            m.extra
                .effects
                .iter()
                .map(|e| (e.id, e.duration, e.amplifier))
                .collect::<Vec<_>>(),
            [
                ("minecraft:night_vision", 400, 0),
                ("minecraft:speed", 40, 1)
            ]
        );
        assert_eq!(m.extra.effect_chains[0].duration, 300);
        assert!(!m.add_effect_with("speed", 40, 1, false, true));
        let mut to = Mob::new(203, m.kind.clone(), Vec3::ZERO, 0.0);
        conversion::single(&m, &mut to, conversion::Params::KEEP_ALL);
        assert_eq!(to.extra.effects, m.extra.effects);
        assert_eq!(to.extra.effect_chains, m.extra.effect_chains);
        to.extra.effect_chains[0].duration = 222;
        assert_eq!(m.extra.effect_chains[0].duration, 300);
        m.apply_consume_effect(&crate::items::ConsumeEffect::RemoveEffects(vec![
            "minecraft:speed".into(),
        ]));
        assert_eq!(
            m.extra
                .effects
                .iter()
                .map(|e| (e.id, e.duration, e.amplifier))
                .collect::<Vec<_>>(),
            [("minecraft:night_vision", 400, 0)]
        );
        assert!(m.extra.effect_chains.is_empty());
        m.add_effect("speed", 20, 0);
        assert!(m.extra.effect_chains.is_empty());
        m.add_effect("speed", 5, 1);
        assert_eq!(m.extra.effect_chains[0].duration, 20);
        m.apply_consume_effect(&crate::items::ConsumeEffect::ClearAllEffects);
        assert!(m.extra.effects.is_empty() && m.extra.effect_chains.is_empty());
        // The basic add has default incoming flags, while preserving its
        // existing active flag policy; a newly retained weaker node gets them.
        assert!(m.add_effect_with("speed", 200, 0, true, false));
        assert!(m.add_effect_with("speed", 40, 1, true, false));
        m.add_effect("speed", 300, 0);
        assert!(m.extra.ambient_effects.contains(&"minecraft:speed"));
        assert!(m.extra.hidden_effects.contains(&"minecraft:speed"));
        assert!(!m.extra.effect_chains[0].ambient);
        assert!(m.extra.effect_chains[0].visible);
    }

    #[test]
    fn health_boost_death_effect_clear_clamps_health() {
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pig".into();
        kind.species = Species::Pig;
        // A pig has a max health instance for Health Boost's modifier.
        kind.attributes = Arc::new(std::collections::HashMap::from([(
            "minecraft:max_health".to_owned(),
            10.0,
        )]));
        let mut m = Mob::new(202, Arc::new(kind), Vec3::ZERO, 0.0);
        finalize::set_base(&mut m, finalize::Attr::MaxHealth, 10.0);
        m.add_effect("health_boost", 200, 1);
        assert_eq!(m.attrs.max_health, 18.0);
        m.health = 18.0;
        m.apply_consume_effect(&crate::items::ConsumeEffect::ClearAllEffects);
        assert_eq!(m.attrs.max_health, 10.0);
        assert_eq!(m.health, 10.0);
    }

    #[test]
    fn consume_effect_removal_clamps_absorption_to_remaining_maximum() {
        // A mob whose `max_absorption` base is `base`.
        let with_base = |m: &mut Mob, base: f64| {
            finalize::set_base(m, finalize::Attr::MaxAbsorption, base);
        };

        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:pig".into();
        kind.species = Species::Pig;
        let kind = Arc::new(kind);

        // Case 1: Base 0 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 4.0).
        // On ClearAllEffects, max_absorption becomes 0.0, amount drops to 0.0.
        let mut m0 = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
        m0.add_effect("absorption", 600, 0);
        assert_eq!(armor::max_absorption(&m0), 4.0);
        assert_eq!(m0.absorption, 4.0);
        m0.apply_consume_effect(&crate::items::ConsumeEffect::ClearAllEffects);
        assert_eq!(
            m0.absorption, 0.0,
            "base 0 mob loses absorption on ClearAllEffects"
        );

        // Case 2: Base 20 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 24.0).
        // On ClearAllEffects, max_absorption becomes 20.0; amount 4.0 is <= 20.0, so it keeps 4.0.
        let mut m20 = Mob::new(2, kind.clone(), Vec3::ZERO, 0.0);
        with_base(&mut m20, 20.0);
        m20.add_effect("absorption", 600, 0);
        assert_eq!(armor::max_absorption(&m20), 24.0);
        assert_eq!(m20.absorption, 4.0);
        m20.apply_consume_effect(&crate::items::ConsumeEffect::ClearAllEffects);
        assert_eq!(
            m20.absorption, 4.0,
            "base 20 mob keeps absorption on ClearAllEffects"
        );

        // Case 3: Base 20 mob with Absorption I and absorption raised to 24.0.
        // On RemoveEffects(["minecraft:absorption"]), remaining max_absorption is 20.0,
        // so amount 24.0 is clamped to 20.0.
        let mut m20_clamp = Mob::new(3, kind.clone(), Vec3::ZERO, 0.0);
        with_base(&mut m20_clamp, 20.0);
        m20_clamp.add_effect("absorption", 600, 0);
        m20_clamp.absorption = 24.0;
        m20_clamp.apply_consume_effect(&crate::items::ConsumeEffect::RemoveEffects(vec![
            "minecraft:absorption".into(),
        ]));
        assert_eq!(
            m20_clamp.absorption, 20.0,
            "base 20 mob clamps absorption to 20.0 on RemoveEffects"
        );

        // Case 4: Base 0 mob with Absorption I (granting 4.0 absorption hearts, max_absorption 4.0).
        // On RemoveEffects(["minecraft:absorption"]), remaining max_absorption is 0.0,
        // so amount drops to 0.0.
        let mut m0_remove = Mob::new(4, kind.clone(), Vec3::ZERO, 0.0);
        m0_remove.add_effect("absorption", 600, 0);
        assert_eq!(m0_remove.absorption, 4.0);
        m0_remove.apply_consume_effect(&crate::items::ConsumeEffect::RemoveEffects(vec![
            "minecraft:absorption".into(),
        ]));
        assert_eq!(
            m0_remove.absorption, 0.0,
            "base 0 mob loses absorption on RemoveEffects"
        );

        // The shared command/expiry removal path must obey the same contract.
        for (base, amount, expected) in [(20.0, 8.0, 8.0), (20.0, 24.0, 20.0), (0.0, 4.0, 0.0)] {
            let mut m = Mob::new(5, kind.clone(), Vec3::ZERO, 0.0);
            with_base(&mut m, base);
            m.add_effect("absorption", 600, 1);
            m.absorption = amount;
            m.effects_dirty = false;
            assert!(!m.retain_effects(|_| true));
            assert_eq!(
                m.absorption, amount,
                "retained effect leaves absorption alone"
            );
            assert!(!m.effects_dirty);
            assert!(m.retain_effects(|e| e.id != "minecraft:absorption"));
            assert_eq!(m.absorption, expected, "base {base}, amount {amount}");
            assert!(m.effects_dirty);
            assert!(!m.has_effect("minecraft:absorption"));
        }
    }
}

mod projectile_damage;

pub fn apply_mob_pushes(m: &mut Mob, pending: &mut PendingPushes) {
    // Entity.push(x, y, z) sets needsSync.
    let mut add = |(join, v): PushImpulse| {
        if join.is_none_or(|join| join == m.core.join && !m.removed) {
            m.core.velocity = Vec3::new(
                m.core.velocity.x + v.x,
                m.core.velocity.y + v.y,
                m.core.velocity.z + v.z,
            );
            m.needs_sync = true;
        }
    };
    if !pending.list.is_empty() {
        pending.list.retain(|(id, v)| {
            if *id != m.core.id {
                return true;
            }
            add(*v);
            false
        });
    }
    if !pending.by_mob.is_empty()
        && let Some(pushes) = pending.by_mob.remove(&m.core.id)
    {
        pushes.into_iter().for_each(add);
    }
}
#[cfg(test)]
mod guardian_tests;

#[cfg(test)]
mod live_damage_reduction_tests {
    use super::{
        Damage, DamageContainer, DamageKind, Mob, MobEvent, NamedDamage, Reduction, Species, Who,
        finalize, gear, sensor_scan_tests,
    };
    use crate::health::{DamageHooks, DamageLevel, Hurting, TestLevel, Victim};
    use std::cell::RefCell;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;

    #[derive(Clone, Debug, PartialEq)]
    struct StageSample {
        stage: Reduction,
        original: f32,
        new_damage: f32,
        post_ticks: i32,
        side_effects: bool,
        prev_reduction: f32,
        taken: f32,
    }

    #[derive(Clone, Debug, Default, PartialEq)]
    struct PostSample {
        inflicted: f32,
        health_damage: f32,
        absorption: f32,
        side_effects: bool,
        post_ticks: i32,
    }

    thread_local! {
        static STAGES: RefCell<Vec<StageSample>> = const { RefCell::new(Vec::new()) };
        static POST: RefCell<Option<PostSample>> = const { RefCell::new(None) };
    }

    #[test]
    fn mob_damage_reduction_closures_observe_live_stage_across_all_six_reductions() {
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            container: &mut DamageContainer,
        ) -> bool {
            for (stage, prev, delta) in [
                (Reduction::Invulnerability, Reduction::Invulnerability, 5.0),
                (Reduction::Armor, Reduction::Invulnerability, -1.0),
                (Reduction::MobEffects, Reduction::Armor, -1.0),
                (Reduction::Enchantments, Reduction::MobEffects, -3.0),
                (Reduction::InnateResistance, Reduction::Enchantments, -5.0),
                (Reduction::Absorption, Reduction::InnateResistance, -1.5),
            ] {
                container.add_reduction_modifier(
                    stage,
                    Box::new(move |live: &DamageContainer, taken: f32| {
                        STAGES.with_borrow_mut(|log| {
                            log.push(StageSample {
                                stage,
                                original: live.original(),
                                new_damage: live.new_damage(),
                                post_ticks: live.post_attack_invulnerability_ticks(),
                                side_effects: live.should_cause_side_effects(),
                                prev_reduction: live.reduction(prev),
                                taken,
                            });
                        });
                        taken + delta
                    }),
                );
            }
            false
        }

        fn post(_: DamageLevel<'_>, _: Hurting<'_>, container: &DamageContainer) {
            POST.with_borrow_mut(|slot| {
                *slot = Some(PostSample {
                    inflicted: container.inflicted(),
                    health_damage: container.health_damage(),
                    absorption: container.reduction(Reduction::Absorption),
                    side_effects: container.should_cause_side_effects(),
                    post_ticks: container.post_attack_invulnerability_ticks(),
                });
            });
        }

        STAGES.with_borrow_mut(Vec::clear);
        POST.with_borrow_mut(|slot| *slot = None);

        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:witch".into();
        kind.species = Species::Witch;
        kind.max_health = 100.0;
        kind.armor = 20.0;
        kind.armor_toughness = 8.0;
        let mut mob = Mob::new(4101, Arc::new(kind), Vec3::ZERO, 0.0);
        finalize::set_base(&mut mob, finalize::Attr::MaxAbsorption, 20.0);
        mob.absorption = 4.0;
        mob.add_effect("resistance", 600, 0);
        gear::upgrade(&mut mob, gear::HEAD, "minecraft:protection", 4);
        gear::upgrade(&mut mob, gear::CHEST, "minecraft:protection", 4);
        gear::upgrade(&mut mob, gear::FEET, "minecraft:protection", 2);
        // Cooldown hit with a non-default remaining timer: Invulnerability must observe 15 ticks,
        // `should_cause_side_effects() == false`, and `new_damage() == incoming`.
        mob.invulnerable = 15;
        mob.last_hurt = 4.0;

        let hooks = DamageHooks {
            incoming: Some(incoming),
            post: Some(post),
            ..DamageHooks::NONE
        };
        let mut test_level = TestLevel::with_hooks(0, hooks);
        let source = Damage {
            kind: DamageKind::Thorns,
            attacker: Some(Who::Player),
            direct: None,
            from: None,
            direct_on_fire: false,
            attacker_species: None,
        };
        assert!(mob.damage(&mut test_level.level(), 49.0, source));

        // NeoForge's Witch.getDamageAfterMagicAbsorb applies 0.85 to the superclass's
        // local result (25 after armor, 20 after Resistance, 12 after protection),
        // not to the container's live 15. The modified reduction still comes off live damage.
        assert_eq!(
            STAGES.with_borrow(Clone::clone),
            vec![
                StageSample {
                    stage: Reduction::Invulnerability,
                    original: 49.0,
                    new_damage: 49.0,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 0.0,
                    taken: 4.0,
                },
                StageSample {
                    stage: Reduction::Armor,
                    original: 49.0,
                    new_damage: 40.0,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 9.0,
                    taken: 16.0,
                },
                StageSample {
                    stage: Reduction::MobEffects,
                    original: 49.0,
                    new_damage: 25.0,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 15.0,
                    taken: 5.0,
                },
                StageSample {
                    stage: Reduction::Enchantments,
                    original: 49.0,
                    new_damage: 21.0,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 4.0,
                    taken: 9.0,
                },
                StageSample {
                    stage: Reduction::InnateResistance,
                    original: 49.0,
                    new_damage: 15.0,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 6.0,
                    taken: 10.200001,
                },
                StageSample {
                    stage: Reduction::Absorption,
                    original: 49.0,
                    new_damage: 9.799999,
                    post_ticks: 15,
                    side_effects: false,
                    prev_reduction: 5.200001,
                    taken: 4.0,
                },
            ]
        );
        assert_eq!(
            POST.with_borrow(Clone::clone),
            Some(PostSample {
                inflicted: 9.799999,
                health_damage: 7.299999,
                absorption: 2.5,
                side_effects: false,
                post_ticks: 15,
            })
        );
        assert_eq!(mob.health, 92.7);
        assert_eq!(mob.absorption, 1.5);
        assert_eq!(mob.invulnerable, 15);
        assert_eq!(mob.last_hurt, 49.0);
        assert_eq!(mob.dealt_absorbed, 25);
    }

    #[test]
    fn mob_soak_absorption_audit_74_negative_over_limit_and_dealt_absorbed() {
        fn make_mob(id: u32, hearts: f32) -> Mob {
            let mut kind = (*sensor_scan_tests::kind()).clone();
            kind.max_health = 100.0;
            let mut mob = Mob::new(id, Arc::new(kind), Vec3::ZERO, 0.0);
            finalize::set_base(&mut mob, finalize::Attr::MaxAbsorption, 20.0);
            mob.absorption = hearts;
            mob
        }

        // Negative absorption reduction increases remaining damage and records the negative amount.
        let mut neg_mob = make_mob(4102, 3.0);
        let mut neg_container = DamageContainer::new(10.0);
        neg_container.add_reduction_modifier(
            Reduction::Absorption,
            Box::new(|_: &DamageContainer, _: f32| -2.5),
        );
        let neg_remaining = neg_mob.soak_absorption(10.0, &mut neg_container);
        assert_eq!(neg_remaining, 12.5);
        assert_eq!(neg_container.reduction(Reduction::Absorption), -2.5);
        assert_eq!(neg_container.new_damage(), 12.5);
        assert_eq!(neg_mob.absorption, 5.5);

        // NaN absorption reduction is recorded verbatim and propagates to stored absorption.
        let mut nan_mob = make_mob(4103, 3.0);
        let mut nan_container = DamageContainer::new(10.0);
        nan_container.add_reduction_modifier(
            Reduction::Absorption,
            Box::new(|_: &DamageContainer, _: f32| f32::NAN),
        );
        assert!(nan_mob.soak_absorption(10.0, &mut nan_container).is_nan());
        assert!(nan_container.reduction(Reduction::Absorption).is_nan());
        assert!(nan_mob.absorption.is_nan());

        // End-to-end through `Mob::damage` so `soak_hit` credits `dealt_absorbed` with
        // `java_min_f32(damage, modified)`.
        fn incoming(
            _: DamageLevel<'_>,
            hurting: Hurting<'_>,
            _: Victim,
            container: &mut DamageContainer,
        ) -> bool {
            let Hurting::Mob(mob, _) = hurting else {
                return false;
            };
            match mob.core.id as i32 {
                // Negative reduction: increases damage taken, credits no dealt_absorbed.
                4104 => container.add_reduction_modifier(
                    Reduction::Absorption,
                    Box::new(|_: &DamageContainer, _: f32| -2.5),
                ),
                // Over-limit (`modified > damage > hearts`): records 52.0 verbatim, floors
                // remaining damage at 0.0, deducts `java_min_f32(damage, modified) = 10.0`
                // from hearts floored at 0.0, and credits `dealt_absorbed` with 10.0 * 10 = 100.
                4105 => container.add_reduction_modifier(
                    Reduction::Absorption,
                    Box::new(|_: &DamageContainer, taken: f32| taken + 50.0),
                ),
                // Between hearts and damage (`hearts < modified < damage`): records 6.0 verbatim,
                // leaves 4.0 health damage, deducts 6.0 from 2.0 hearts floored at 0.0, and
                // credits `dealt_absorbed` with 6.0 * 10 = 60.
                4106 => container.add_reduction_modifier(
                    Reduction::Absorption,
                    Box::new(|_: &DamageContainer, _: f32| 6.0),
                ),
                // NaN absorption reduction: propagates to stored absorption and awards no stat.
                4107 => container.add_reduction_modifier(
                    Reduction::Absorption,
                    Box::new(|_: &DamageContainer, _: f32| f32::NAN),
                ),
                // Preceding NaN (from Armor) propagates into Absorption callback input, stored
                // absorption, and awards no stat.
                4108 => {
                    container.add_reduction_modifier(
                        Reduction::Armor,
                        Box::new(|_: &DamageContainer, _: f32| f32::NAN),
                    );
                    container.add_reduction_modifier(
                        Reduction::Absorption,
                        Box::new(|_: &DamageContainer, taken: f32| {
                            assert!(taken.is_nan(), "expected NaN absorption input, got {taken}");
                            taken
                        }),
                    );
                }
                _ => {}
            }
            false
        }

        fn post(_: DamageLevel<'_>, _: Hurting<'_>, container: &DamageContainer) {
            POST.with_borrow_mut(|slot| {
                *slot = Some(PostSample {
                    inflicted: container.inflicted(),
                    health_damage: container.health_damage(),
                    absorption: container.reduction(Reduction::Absorption),
                    side_effects: container.should_cause_side_effects(),
                    post_ticks: container.post_attack_invulnerability_ticks(),
                });
            });
        }

        let hooks = DamageHooks {
            incoming: Some(incoming),
            post: Some(post),
            ..DamageHooks::NONE
        };
        let mut test_level = TestLevel::with_hooks(0, hooks);
        let source = Damage {
            kind: DamageKind::Generic,
            attacker: Some(Who::Player),
            direct: None,
            from: None,
            direct_on_fire: false,
            attacker_species: None,
        };

        let mut mob_neg = make_mob(4104, 3.0);
        assert!(mob_neg.damage(&mut test_level.level(), 10.0, source));
        assert_eq!(mob_neg.health, 87.5);
        assert_eq!(mob_neg.absorption, 5.5);
        assert_eq!(mob_neg.dealt_absorbed, 0);
        assert_eq!(
            POST.with_borrow(|slot| slot.as_ref().map(|p| (p.health_damage, p.absorption))),
            Some((12.5, -2.5))
        );

        let mut mob_over = make_mob(4105, 2.0);
        assert!(mob_over.damage(&mut test_level.level(), 10.0, source));
        assert_eq!(mob_over.health, 100.0);
        assert_eq!(mob_over.absorption, 0.0);
        assert_eq!(mob_over.dealt_absorbed, 100);
        assert_eq!(
            POST.with_borrow(|slot| slot.as_ref().map(|p| (p.health_damage, p.absorption))),
            Some((0.0, 52.0))
        );

        let mut mob_mid = make_mob(4106, 2.0);
        assert!(mob_mid.damage(&mut test_level.level(), 10.0, source));
        assert_eq!(mob_mid.health, 96.0);
        assert_eq!(mob_mid.absorption, 0.0);
        assert_eq!(mob_mid.dealt_absorbed, 60);
        assert_eq!(
            POST.with_borrow(|slot| slot.as_ref().map(|p| (p.health_damage, p.absorption))),
            Some((4.0, 6.0))
        );

        let mut mob_nan = make_mob(4107, 2.0);
        assert!(mob_nan.damage(&mut test_level.level(), 10.0, source));
        assert!(mob_nan.absorption.is_nan());
        assert_eq!(mob_nan.dealt_absorbed, 0);

        let mut mob_prev_nan = make_mob(4108, 2.0);
        assert!(mob_prev_nan.damage(&mut test_level.level(), 10.0, source));
        assert!(mob_prev_nan.absorption.is_nan());
        assert_eq!(mob_prev_nan.dealt_absorbed, 0);
    }

    #[test]
    fn a_partial_block_is_an_accepted_hit_even_if_armor_takes_the_rest() {
        fn shield(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: f32,
            _: bool,
            block: &mut crate::health::ShieldBlock,
        ) {
            block.blocked = true;
            block.blocked_damage = 2.0;
        }
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            container: &mut DamageContainer,
        ) -> bool {
            container.add_reduction_modifier(Reduction::Armor, Box::new(|_, _| 4.0));
            false
        }
        let mut level = TestLevel::with_hooks(
            0,
            DamageHooks {
                shield: Some(shield),
                incoming: Some(incoming),
                ..DamageHooks::NONE
            },
        );
        let mut mob = Mob::new(4109, sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        let health = mob.health;
        let source = Damage::player([3.0, 0.0, 0.0]);
        assert!(mob.damage(&mut level.level(), 6.0, source));
        assert_eq!(mob.health, health);
        assert_eq!(
            mob.last_damage.map(|(source, _)| source.kind),
            Some(DamageKind::PlayerAttack)
        );
        assert!(
            mob.core.velocity.x < 0.0,
            "the partially blocked hit still knocks back"
        );
    }

    #[test]
    fn guarded_resistance_does_not_replace_live_damage() {
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            c: &mut DamageContainer,
        ) -> bool {
            c.add_reduction_modifier(Reduction::Armor, Box::new(|_, _| -1.0e38));
            c.add_reduction_modifier(
                Reduction::MobEffects,
                Box::new(|_, _| panic!("guarded-out Resistance must not invoke its modifier")),
            );
            false
        }
        fn pre(_: DamageLevel<'_>, _: Hurting<'_>, c: &mut DamageContainer) {
            assert_eq!(c.new_damage(), 1.0e38);
            assert_eq!(c.reduction(Reduction::MobEffects), 0.0);
            c.record_new_damage(1.0);
        }
        let mut level = TestLevel::with_hooks(
            0,
            DamageHooks {
                incoming: Some(incoming),
                pre: Some(pre),
                ..DamageHooks::NONE
            },
        );
        let mut mob = Mob::new(4130, sensor_scan_tests::kind(), Vec3::ZERO, 0.0);
        mob.add_effect("minecraft:resistance", 600, 4);
        let health = mob.health;
        assert!(mob.damage(&mut level.level(), 10.0, Damage::of(DamageKind::Magic)));
        assert_eq!(mob.health, health - 1.0);
    }

    #[test]
    fn witch_innate_reduction_uses_the_local_magic_result() {
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            c: &mut DamageContainer,
        ) -> bool {
            c.add_reduction_modifier(Reduction::MobEffects, Box::new(|_, _| 0.0));
            c.add_reduction_modifier(
                Reduction::InnateResistance,
                Box::new(|view, nominal| {
                    assert_eq!(view.new_damage(), 10.0);
                    assert_eq!(nominal, 6.8);
                    5.0
                }),
            );
            false
        }
        let mut level = TestLevel::with_hooks(
            0,
            DamageHooks {
                incoming: Some(incoming),
                ..DamageHooks::NONE
            },
        );
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:witch".into();
        kind.species = Species::Witch;
        let mut mob = Mob::new(4131, Arc::new(kind), Vec3::ZERO, 0.0);
        mob.add_effect("minecraft:resistance", 600, 0);
        let health = mob.health;
        assert!(mob.damage(&mut level.level(), 10.0, Damage::of(DamageKind::Magic)));
        assert_eq!(mob.health, health - 5.0);
    }

    #[test]
    fn wolf_armor_intercepts_before_ordinary_reductions_and_pre() {
        thread_local! {
            static CALLED: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
            static COOLDOWN_POST: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
        }
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            container: &mut DamageContainer,
        ) -> bool {
            container.add_reduction_modifier(
                Reduction::Invulnerability,
                Box::new(|_, taken| {
                    assert_eq!(taken, 4.0);
                    0.0
                }),
            );
            for (stage, label) in [
                (Reduction::Armor, "armor"),
                (Reduction::MobEffects, "effects"),
                (Reduction::Enchantments, "enchantments"),
                (Reduction::InnateResistance, "innate"),
                (Reduction::Absorption, "absorption"),
            ] {
                container.add_reduction_modifier(
                    stage,
                    Box::new(move |_: &DamageContainer, taken: f32| {
                        CALLED.with_borrow_mut(|log| log.push(label));
                        taken + 1.0
                    }),
                );
            }
            false
        }
        fn pre(_: DamageLevel<'_>, _: Hurting<'_>, _: &mut DamageContainer) {
            CALLED.with_borrow_mut(|log| log.push("pre"));
        }
        fn post(_: DamageLevel<'_>, _: Hurting<'_>, container: &DamageContainer) {
            CALLED.with_borrow_mut(|log| log.push("post"));
            if !container.should_cause_side_effects() {
                COOLDOWN_POST.set(Some((
                    container.new_damage(),
                    container.reduction(Reduction::Invulnerability),
                )));
            }
            POST.with_borrow_mut(|slot| {
                *slot = Some(PostSample {
                    inflicted: container.inflicted(),
                    health_damage: container.health_damage(),
                    absorption: container.reduction(Reduction::Absorption),
                    side_effects: container.should_cause_side_effects(),
                    post_ticks: container.post_attack_invulnerability_ticks(),
                });
            });
        }
        CALLED.with_borrow_mut(Vec::clear);
        POST.with_borrow_mut(|slot| *slot = None);

        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = "minecraft:wolf".into();
        kind.species = Species::Wolf;
        kind.max_health = 20.0;
        kind.armor = 11.0;
        let mut wolf = Mob::new(4110, Arc::new(kind), Vec3::ZERO, 0.0);
        wolf.extra.set_body(Some("minecraft:wolf_armor".into()));
        wolf.add_effect("minecraft:resistance", 600, 0);
        gear::upgrade(&mut wolf, gear::HEAD, "minecraft:protection", 4);
        wolf.absorption = 4.0;

        let hooks = DamageHooks {
            incoming: Some(incoming),
            pre: Some(pre),
            post: Some(post),
            ..DamageHooks::NONE
        };
        let mut test_level = TestLevel::with_hooks(0, hooks);
        assert!(wolf.damage(
            &mut test_level.level(),
            6.0,
            Damage::player([3.0, 0.0, 0.0])
        ));
        assert_eq!(CALLED.with_borrow(Clone::clone), vec!["post"]);
        assert_eq!(wolf.extra.body_damage(), 6);
        assert_eq!(wolf.health, 20.0);
        assert_eq!(
            POST.with_borrow(|slot| slot.as_ref().map(|p| (p.health_damage, p.absorption))),
            Some((0.0, 0.0))
        );

        wolf.last_hurt = 4.0;
        assert!(wolf.damage(
            &mut test_level.level(),
            10.0,
            Damage::player([3.0, 0.0, 0.0])
        ));
        assert_eq!(
            wolf.extra.body_damage(),
            12,
            "wolf armor wears by the outer difference (6), not live damage (10)"
        );
        assert_eq!(COOLDOWN_POST.get(), Some((10.0, 0.0)));
        assert_eq!(CALLED.with_borrow(Clone::clone), vec!["post", "post"]);
    }

    #[test]
    fn mob_reduction_modifiers_match_neoforge_stage_guards() {
        thread_local! {
            static RAN: RefCell<Vec<(Reduction, f32)>> = const { RefCell::new(Vec::new()) };
        }
        fn incoming(
            _: DamageLevel<'_>,
            _: Hurting<'_>,
            _: Victim,
            container: &mut DamageContainer,
        ) -> bool {
            for stage in [
                Reduction::Armor,
                Reduction::MobEffects,
                Reduction::Enchantments,
                Reduction::InnateResistance,
            ] {
                container.add_reduction_modifier(
                    stage,
                    Box::new(move |_: &DamageContainer, taken: f32| {
                        RAN.with_borrow_mut(|log| log.push((stage, taken)));
                        if stage == Reduction::Armor {
                            taken + 2.0
                        } else {
                            taken
                        }
                    }),
                );
            }
            false
        }
        let hooks = DamageHooks {
            incoming: Some(incoming),
            ..DamageHooks::NONE
        };
        let mut test_level = TestLevel::with_hooks(0, hooks);

        // 1. Horse hit by #bypasses_armor: Armor callback still runs with 0.0 and modifies
        // damage, while body armor takes no wear (no ArmorHurt event).
        RAN.with_borrow_mut(Vec::clear);
        let mut horse_kind = (*sensor_scan_tests::kind()).clone();
        horse_kind.species = Species::Horse;
        horse_kind.max_health = 30.0;
        horse_kind.armor = 11.0;
        let mut horse = Mob::new(4120, Arc::new(horse_kind), Vec3::ZERO, 0.0);
        horse
            .extra
            .set_body(Some("minecraft:diamond_horse_armor".into()));
        assert!(horse.damage(&mut test_level.level(), 10.0, Damage::of(DamageKind::Magic)));
        assert_eq!(RAN.with_borrow(Clone::clone), vec![(Reduction::Armor, 0.0)]);
        assert_eq!(horse.health, 22.0);
        assert!(
            !horse
                .outbox
                .iter()
                .any(|e| matches!(e, MobEvent::ArmorHurt { .. }))
        );

        // 2. #bypasses_effects skips both Resistance and Enchantments callbacks even when
        // the mob has both active.
        RAN.with_borrow_mut(Vec::clear);
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.max_health = 30.0;
        let mut mob = Mob::new(4121, Arc::new(kind), Vec3::ZERO, 0.0);
        mob.add_effect("minecraft:resistance", 600, 0);
        gear::upgrade(&mut mob, gear::CHEST, "minecraft:protection", 4);
        let bypass_effects = Damage::of(DamageKind::Named(NamedDamage::new(
            "example:no_effects",
            NamedDamage::BYPASSES_EFFECTS,
        )));
        assert!(mob.damage(&mut test_level.level(), 10.0, bypass_effects));
        assert_eq!(RAN.with_borrow(Clone::clone), vec![(Reduction::Armor, 0.0)]);

        // 3. Mob with Resistance whose reduced damage reaching Resistance is 0.0
        // (`resisted == 0.0`) runs neither MobEffects nor Enchantments callbacks.
        RAN.with_borrow_mut(Vec::clear);
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.max_health = 30.0;
        let mut zero_res = Mob::new(4122, Arc::new(kind), Vec3::ZERO, 0.0);
        zero_res.add_effect("minecraft:resistance", 600, 0);
        gear::upgrade(&mut zero_res, gear::CHEST, "minecraft:protection", 4);
        assert!(zero_res.damage(
            &mut test_level.level(),
            2.0,
            Damage::of(DamageKind::Generic)
        ));
        assert_eq!(RAN.with_borrow(Clone::clone), vec![(Reduction::Armor, 0.0)]);

        // 4. Unenchanted mob with remaining damage > 0.0 still skips Enchantments (`epf == 0.0`).
        RAN.with_borrow_mut(Vec::clear);
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.max_health = 30.0;
        let mut unenchanted = Mob::new(4124, Arc::new(kind), Vec3::ZERO, 0.0);
        assert!(unenchanted.damage(
            &mut test_level.level(),
            10.0,
            Damage::of(DamageKind::Generic)
        ));
        assert_eq!(RAN.with_borrow(Clone::clone), vec![(Reduction::Armor, 0.0)]);

        // 5. Witch hit by an ordinary non-self, non-witch_resistant_to source does not run
        // InnateResistance.
        RAN.with_borrow_mut(Vec::clear);
        let mut witch_kind = (*sensor_scan_tests::kind()).clone();
        witch_kind.id = "minecraft:witch".into();
        witch_kind.species = Species::Witch;
        witch_kind.max_health = 30.0;
        let mut witch = Mob::new(4123, Arc::new(witch_kind), Vec3::ZERO, 0.0);
        assert!(witch.damage(
            &mut test_level.level(),
            10.0,
            Damage::of(DamageKind::Generic)
        ));
        assert_eq!(RAN.with_borrow(Clone::clone), vec![(Reduction::Armor, 0.0)]);
    }
}
