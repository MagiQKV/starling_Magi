//! The server's loot operands: generation sources, level reads, entity projections and the disjoint splitter.

use super::commands::Target;
use super::entity_io::inspect_entity_nbt;
use crate::game::ServerGame;
use crate::game::loot_rolls::{Subject, SubjectReads};
use crate::game::server_side::ServerTurn;
use crate::game::server_side::levels::LevelId;
use crate::game::server_side::player_resolve::PlayerView;
use crate::game::server_side::players::PlayerKey;
use mod_api::__private::entity_types as vt;
use mod_api::EntityId;
use std::cell::OnceCell;
use std::sync::{Arc, Mutex, OnceLock};
use sunrise_core::biome::{BiomeZoom, obfuscate_seed};
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::fast_hash::{FxHashMap, FxHashSet};
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::position::BlockPos;
use sunrise_game_data::registries::Registries;
use sunrise_game_data::tags::TagGeneration;
use sunrise_gameplay_common::game::advancements_common::TagSources;
use sunrise_gameplay_common::game::global_loot_modifiers::root_caps_with;
use sunrise_gameplay_common::game::location_world::{LevelLocation, LocationRefs};
use sunrise_gameplay_common::game::loot_types;
use sunrise_gameplay_common::game::scoreboard_common::ScoreState;
use sunrise_gameplay_common::game::weather::loot_weather;
use sunrise_gameplay_common::game::{CommonGame, CommonLevel, Dim, WorldTables};
use sunrise_items::LootCandidate;
use sunrise_items::enchant::Enchantments;
use sunrise_items::equipment::{BODY, SADDLE};
use sunrise_items::items::{ItemStack, Items};
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries, SequencePool, stack_candidate};
use sunrise_items::random_sequences::RandomSequences;
use sunrise_level::biome::Biomes;
use sunrise_level::dyes::DYE_NAMES;
use sunrise_level::effects::PlayerEffects;
use sunrise_level::loot_caps::{
    LevelLootEffects, LevelLootReads, LootBiomeSource, LootBlockSource, LootEnvSource,
    LootLocationSource, LootMapSource, LootScoreSource, LootSmeltingSource, LootStorageSource,
    LootStructureSearch,
};
use sunrise_level::world::World;
use sunrise_sim::crafting::Recipes;
use sunrise_sim::lan::player_record::PlayerBody;
use sunrise_sim::mobs::ai::brain_target;
use sunrise_sim::mobs::variants::VariantTables;
use sunrise_sim::mobs::{Mob, Species, Who, drops, raider};
use sunrise_sim::store::base::{
    EntityBase, EntityPose, SHARED_FLAG_SPRINTING, SHARED_FLAG_SWIMMING,
};
use sunrise_sim::store::key::EntityKey;
use sunrise_sim::store::occupant::ServerOccupant;
use sunrise_world::loot::access::{
    BlockFacts, BlockPropertyKind, ClockValues, EffectFacts, EntityFlagFacts, EntityKindFacts,
    EnvAttr, EnvValue, HolderSetRef, LevelFacts, LootBlockDefinition, LootEffectsRead,
    LootEntityFacts, LootEntityReads, LootError, LootNbtRead, LootSlotSource, MapId, MapSpec,
    SlotRange, WeatherFacts,
};
use sunrise_world::loot::bind::{GenerationSources, LootGeneration, LootReadNeeds, LootRegistry};
use sunrise_world::loot::global_modifiers::GlobalLootModifiers;
use sunrise_world::loot::kinds::RegistryKind;
use sunrise_world::loot::{LootStackAccess, copy::StorageData};
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::registry::{BlockRegistry, BlockStateId};
use sunrise_world::rows::{BlockRow, EntityTypeRow, RegistryRows, RowRegistry, TagMembership};

/// The loaded entries and tags of the registries a loot bind names without a row table.
struct LoadedRegistries {
    snapshot: Arc<Registries>,
    enchantments: Arc<Enchantments>,
    instruments: FxHashSet<String>,      // LOOKUP
    instrument_tags: FxHashSet<String>,  // LOOKUP
    structure_tags: FxHashSet<String>,   // LOOKUP
    potion_tags: FxHashSet<String>,      // LOOKUP
    world_clock_tags: FxHashSet<String>, // LOOKUP
}

impl LoadedRegistries {
    fn of(items: &Items) -> Self {
        Self {
            snapshot: Arc::clone(&items.component_registry),
            enchantments: Arc::clone(&items.enchantments),
            instruments: items.instruments.keys().cloned().collect(), // ORDER-FREE: membership set only
            instrument_tags: items.instrument_tag_order.keys().cloned().collect(),
            structure_tags: items.structure_tag_order.keys().cloned().collect(),
            potion_tags: items.potion_tag_order.keys().cloned().collect(),
            world_clock_tags: items.world_clock_tag_order.keys().cloned().collect(),
        }
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        let id = id.as_str();
        let prepared = || {
            self.snapshot
                .ids(registry_name(registry))
                .iter()
                .any(|entry| entry == id)
        };
        match registry {
            RegistryKind::MobEffect => sunrise_game_data::potions::effect(id).is_some(),
            RegistryKind::Potion => sunrise_game_data::potions::potion(id).is_some(),
            RegistryKind::Enchantment => self.enchantments.get(id).is_some(),
            RegistryKind::Instrument => self.instruments.contains(id),
            // The prepared report holds vanilla's types; a mod's register at startup.
            RegistryKind::DataComponentType => {
                prepared() || sunrise_protocol::item::custom::id(id).is_some()
            }
            _ => prepared(),
        }
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        let tag = tag.as_str();
        match registry {
            RegistryKind::Enchantment => self.enchantments.tags.contains_key(tag),
            RegistryKind::Instrument => self.instrument_tags.contains(tag),
            RegistryKind::Structure => self.structure_tags.contains(tag),
            RegistryKind::Potion => self.potion_tags.contains(tag),
            RegistryKind::WorldClock => self.world_clock_tags.contains(tag),
            _ => self
                .snapshot
                .tags(registry_name(registry))
                .iter()
                .any(|name| name == tag),
        }
    }
}

fn registry_name(registry: RegistryKind) -> &'static str {
    match registry {
        RegistryKind::Attribute => "minecraft:attribute",
        RegistryKind::DataComponentType => "minecraft:data_component_type",
        RegistryKind::Enchantment => "minecraft:enchantment",
        RegistryKind::EnvironmentAttribute => "minecraft:environment_attribute",
        RegistryKind::Instrument => "minecraft:instrument",
        RegistryKind::Item => "minecraft:item",
        RegistryKind::MapDecorationType => "minecraft:map_decoration_type",
        RegistryKind::MobEffect => "minecraft:mob_effect",
        RegistryKind::Potion => "minecraft:potion",
        RegistryKind::Structure => "minecraft:worldgen/structure",
        RegistryKind::WorldClock => "minecraft:world_clock",
    }
}

fn entry_exists(
    tags: &TagGeneration,
    registries: &LoadedRegistries,
    registry: RegistryKind,
    id: &Identifier,
) -> bool {
    match registry.row_registry() {
        Some(rows) => tags.row(rows, id).is_some(),
        None => registries.has_entry(registry, id),
    }
}

fn tag_exists(
    tags: &TagGeneration,
    registries: &LoadedRegistries,
    registry: RegistryKind,
    tag: &Identifier,
) -> bool {
    match registry.row_registry() {
        Some(rows) => row_tag_exists(tags, rows, tag),
        None => registries.has_tag(registry, tag),
    }
}

fn row_tag_exists(tags: &TagGeneration, registry: RowRegistry, tag: &Identifier) -> bool {
    matches!(tags.tag_members(registry, tag), TagMembership::Members(_))
}

/// `GenerationSources` over one tag generation and the loaded registries; the mods' loot codecs are read from the installed mods when a bind first asks.
pub(in crate::game) struct ServerGenerationSources<'a> {
    tags: &'a TagGeneration,
    registries: LoadedRegistries,
    registry: OnceLock<Option<Arc<dyn LootRegistry>>>,
}

pub(in crate::game) fn generation_sources<'a>(
    tags: &'a TagGeneration,
    items: &Items,
) -> ServerGenerationSources<'a> {
    ServerGenerationSources {
        tags,
        registries: LoadedRegistries::of(items),
        registry: OnceLock::new(),
    }
}

const PARAM_SETS: [&str; 30] = [
    "empty",
    "chest",
    "fishing",
    "command",
    "command_compute_default",
    "command_compute_position",
    "command_slot_source",
    "command_compute_entity",
    "selector",
    "equipment",
    "gift",
    "villager_trade",
    "entity",
    "archaeology",
    "vault",
    "shearing",
    "advancement_location",
    "barter",
    "advancement_reward",
    "advancement_entity",
    "block_use",
    "block",
    "entity_interact",
    "block_interact",
    "container_process",
    "enchanted_damage",
    "enchanted_item",
    "enchanted_location",
    "enchanted_entity",
    "hit_block",
];

impl GenerationSources for ServerGenerationSources<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        self.tags
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        entry_exists(self.tags, &self.registries, registry, id)
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        tag_exists(self.tags, &self.registries, registry, tag)
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        row_tag_exists(self.tags, registry, tag)
    }

    fn has_param_set(&self, id: &Identifier) -> bool {
        id.namespace() == "minecraft" && PARAM_SETS.contains(&id.path())
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        self.registry
            .get_or_init(loot_types::optional_registry)
            .as_deref()
    }
}

/// Owned `GenerationSources` over an `Arc<TagGeneration>` and the loaded registries, for background sync-data loaders.
pub(in crate::game) struct OwnedGenerationSources {
    tags: Arc<TagGeneration>,
    registries: LoadedRegistries,
    registry: OnceLock<Option<Arc<dyn LootRegistry>>>,
}

pub(in crate::game) fn owned_generation_sources(
    tags: Arc<TagGeneration>,
    items: &Items,
) -> Arc<dyn GenerationSources + Send + Sync> {
    Arc::new(OwnedGenerationSources {
        tags,
        registries: LoadedRegistries::of(items),
        registry: OnceLock::new(),
    })
}

impl GenerationSources for OwnedGenerationSources {
    fn rows(&self) -> &dyn RegistryRows {
        &*self.tags
    }

    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool {
        entry_exists(&self.tags, &self.registries, registry, id)
    }

    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool {
        tag_exists(&self.tags, &self.registries, registry, tag)
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        row_tag_exists(&self.tags, registry, tag)
    }

    fn has_param_set(&self, id: &Identifier) -> bool {
        id.namespace() == "minecraft" && PARAM_SETS.contains(&id.path())
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        self.registry
            .get_or_init(loot_types::optional_registry)
            .as_deref()
    }
}

enum PropertyShape {
    Boolean,
    Integer { min: i32, max: i32 },
    Enum(Box<[&'static str]>),
}

/// One registry state's `StateDefinition` and serialized property values, built once per state and kept for the registry's life.
struct StateDefinition {
    id: Identifier,
    values: Box<[(&'static str, &'static str)]>,
    shapes: Box<[(&'static str, PropertyShape)]>,
}

impl LootBlockDefinition for StateDefinition {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        let (_, shape) = self.shapes.iter().find(|(key, _)| *key == name)?;
        Some(match shape {
            PropertyShape::Boolean => BlockPropertyKind::Boolean,
            PropertyShape::Integer { min, max } => BlockPropertyKind::Integer {
                min: *min,
                max: *max,
            },
            PropertyShape::Enum(values) => BlockPropertyKind::Enum { values },
        })
    }
}

fn shape_of(values: &[&'static str]) -> PropertyShape {
    if values == ["true", "false"] {
        return PropertyShape::Boolean;
    }
    let numbers: Option<Vec<i32>> = values.iter().map(|value| value.parse().ok()).collect();
    match numbers {
        Some(numbers) if !numbers.is_empty() => PropertyShape::Integer {
            min: numbers.iter().copied().min().unwrap_or_default(),
            max: numbers.iter().copied().max().unwrap_or_default(),
        },
        _ => PropertyShape::Enum(values.into()),
    }
}

fn build_definition(registry: &'static BlockRegistry, id: BlockStateId) -> StateDefinition {
    let state = registry
        .state(id)
        .expect("a world block state is in the block registry");
    let values: Box<[(&'static str, &'static str)]> = state
        .properties
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    let shapes = values
        .iter()
        .map(|(key, _)| (*key, shape_of(&registry.property_values(&state.name, key))))
        .collect();
    StateDefinition {
        id: Identifier::parse(&state.name).expect("a registry block name is an identifier"),
        values,
        shapes,
    }
}

type DefinitionCache = Mutex<FxHashMap<(usize, u32), &'static StateDefinition>>;

fn state_definition(
    registry: &'static BlockRegistry,
    id: BlockStateId,
) -> &'static StateDefinition {
    static CACHE: OnceLock<DefinitionCache> = OnceLock::new();
    let key = (std::ptr::from_ref(registry) as usize, id.0);
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&hit) = cache.get(&key) {
        return hit;
    }
    let built: &'static StateDefinition = Box::leak(Box::new(build_definition(registry, id)));
    cache.insert(key, built);
    built
}

#[derive(Clone, Debug)]
struct StoredCompound(Compound);

impl LootNbtRead for StoredCompound {
    fn compound(&self) -> &Compound {
        &self.0
    }
}

/// The shared level reads of a loot roll over the level's world and the game's tables; none of them reaches `world.random`.
pub(in crate::game) struct ServerLootSources<'a> {
    world: &'a World,
    registry: &'static BlockRegistry,
    biomes: &'a Biomes,
    zoom: BiomeZoom,
    tags: &'a TagGeneration,
    generation: &'a LootGeneration,
    scores: &'a ScoreState,
    stored: OnceCell<FxHashMap<String, StoredCompound>>, // LOOKUP
    location: Option<LevelLocation<'a>>,
    smelting: Option<ServerSmelting<'a>>,
}

/// `FurnaceSmeltFunction`'s `RecipeType.SMELTING` lookup over the world's recipes.
pub(in crate::game) struct ServerSmelting<'a> {
    pub recipes: &'a Recipes,
    pub context: &'a LoopContext,
}

impl LootSmeltingSource for ServerSmelting<'_> {
    fn smelting_result(
        &self,
        input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError> {
        let stack = ItemStack {
            item: input.item_id().into(),
            count: 1,
            damage: 0,
            extra: None,
        };
        let Some(recipe) = self
            .recipes
            .cook(self.context, "minecraft:smelting", &stack)
        else {
            return Ok(None);
        };
        let id = Identifier::parse(&recipe.result.item).map_err(|error| {
            LootError::Effect(format!("furnace_smelt: smelting result id: {error:?}"))
        })?;
        Ok(Some((id, recipe.result.count as i32)))
    }
}

impl<'a> ServerLootSources<'a> {
    pub(in crate::game) fn new(
        common: &'a CommonGame<'_>,
        level: &'a CommonLevel,
        tags: &'a TagGeneration,
        generation: &'a LootGeneration,
    ) -> Self {
        let biomes: &Biomes = match &common.world_biomes {
            Some(biomes) => biomes,
            None => common.res.biomes(),
        };
        Self {
            world: &level.world,
            registry: common.pack.assets.registry,
            biomes,
            zoom: BiomeZoom::new(obfuscate_seed(common.level.seed)),
            tags,
            generation,
            scores: &common.score,
            stored: OnceCell::new(),
            location: None,
            smelting: None,
        }
    }

    /// Adds the level's `LocationPredicate` view and the smelting recipes the reads answer from.
    #[must_use]
    pub(in crate::game) fn with_level(
        mut self,
        location: LevelLocation<'a>,
        smelting: ServerSmelting<'a>,
    ) -> Self {
        self.location = Some(location);
        self.smelting = Some(smelting);
        self
    }

    /// `LootLevelReads` over these sources, the level's facts and its clocks.
    pub(in crate::game) fn reads<'s>(
        &'s self,
        level: LevelFacts<'s>,
        clocks: &'s ClockValues,
        weather: WeatherFacts,
    ) -> LevelLootReads<'s> {
        LevelLootReads {
            level,
            clocks,
            weather,
            blocks: self,
            biomes: self,
            env: self,
            storage: self,
            scores: self,
            smelting: self
                .smelting
                .as_ref()
                .map(|smelting| smelting as &dyn LootSmeltingSource),
            locations: self
                .location
                .is_some()
                .then_some(self as &dyn LootLocationSource),
        }
    }
}

impl LootLocationSource for ServerLootSources<'_> {
    fn location_matches(&self, predicate: &serde_json::Value, at: Vec3) -> Result<bool, LootError> {
        let Some(location) = &self.location else {
            return Err(LootError::Effect("location_matches is not supplied".into()));
        };
        Ok(sunrise_sim::advancements::location(
            predicate,
            [at.x, at.y, at.z],
            location,
        ))
    }
}

/// `Level.isRaining` and `isThundering` as `LootContext.getLevel` reads them.
pub(in crate::game) fn level_weather(level: &CommonLevel) -> WeatherFacts {
    let shape = &level.world.shape;
    let can_have_weather = shape.sky_light && !shape.has_ceiling && level.dim() != Dim::End;
    let (raining, thundering) = loot_weather(level.world.weather.levels(1.0), can_have_weather);
    WeatherFacts {
        raining,
        thundering,
    }
}

impl LootBlockSource for ServerLootSources<'_> {
    fn block(&self, at: BlockPos) -> BlockFacts<'_> {
        let id = self.world.block(at.x, at.y, at.z);
        let definition = state_definition(self.registry, id);
        BlockFacts {
            // A block outside the bound rows matches no id and no tag.
            block: self
                .tags
                .rows()
                .row(RowRegistry::BLOCK, definition.id.as_str())
                .map_or(BlockRow(u32::MAX), BlockRow),
            properties: &definition.values,
            definition,
            entity: None,
        }
    }
}

impl LootBiomeSource for ServerLootSources<'_> {
    fn biome_in(&self, at: BlockPos, set: HolderSetRef) -> bool {
        let [x, y, z] = self.zoom.quart_at_block(at).map(|quart| quart << 2);
        let id = self
            .world
            .noise_biome(x, y, z)
            .unwrap_or_else(|| self.biomes.id("minecraft:plains"));
        let name = self.biomes.get(id).name.as_str();
        // No biome registry kind admits a bound tag, so a set here is a list of ids.
        self.generation
            .holder_set(set)
            .ids
            .iter()
            .any(|biome| biome.as_str() == name)
    }
}

impl LootEnvSource for ServerLootSources<'_> {
    fn env(&self, attr: EnvAttr, _at: Vec3) -> EnvValue {
        unreachable!("no lookup mints an EnvAttr yet: {attr:?}")
    }
}

impl LootStorageSource for ServerLootSources<'_> {
    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead> {
        let stored = self.stored.get_or_init(|| {
            let snapshot: Arc<StorageData> = self.scores.storage.snapshot();
            snapshot
                .iter()
                .flat_map(|(namespace, paths)| {
                    paths.iter().filter_map(move |(path, tag)| match tag {
                        Tag::Compound(compound) => Some((
                            format!("{namespace}:{path}"),
                            StoredCompound(compound.clone()),
                        )),
                        _ => None,
                    })
                })
                .collect()
        });
        stored
            .get(id.as_str())
            .map(|compound| compound as &dyn LootNbtRead)
    }
}

impl LootScoreSource for ServerLootSources<'_> {
    fn score(&self, holder: &str, objective: &str) -> Option<i32> {
        self.scores
            .board
            .score(holder, objective)
            .map(|score| score.value)
    }
}

/// `findNearestMapStructure` finds nothing here: the server has no structure search a loot roll may call.
pub(in crate::game) struct UnsearchedStructures;

impl LootStructureSearch for UnsearchedStructures {
    fn nearest(
        &mut self,
        _tag: HolderSetRef,
        _from: BlockPos,
        _radius: i32,
        _skip_known: bool,
    ) -> Option<BlockPos> {
        None
    }
}

/// A filled map cannot be made inside a loot roll, so the function fails loudly.
pub(in crate::game) struct UnmappedLoot;

impl LootMapSource for UnmappedLoot {
    fn create(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
        Err(LootError::Effect(
            "exploration_map: no map source in a server loot roll".into(),
        ))
    }
}

/// The mutating half of a loot roll; it borrows no level state, so it stays disjoint from the sources.
pub(in crate::game) struct ServerLootEffects {
    pub structures: UnsearchedStructures,
    pub maps: UnmappedLoot,
}

impl ServerLootEffects {
    pub(in crate::game) const fn new() -> Self {
        Self {
            structures: UnsearchedStructures,
            maps: UnmappedLoot,
        }
    }

    fn lend(&mut self) -> LevelLootEffects<'_> {
        LevelLootEffects {
            structures: &mut self.structures,
            maps: &mut self.maps,
        }
    }
}

struct Quiet;

impl LootEffectsRead for Quiet {
    fn effect(&self, _id: &Identifier) -> Option<EffectFacts> {
        None
    }
}

impl LootSlotSource for Quiet {
    fn stack(&self, _slot: i32) -> Option<&dyn LootStackAccess> {
        None
    }
}

macro_rules! quiet_entity_reads {
    () => {
        fn kind_facts(&self) -> EntityKindFacts<'_> {
            EntityKindFacts::default()
        }
        fn equipment(&self, _slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
            None
        }
        fn effects(&self) -> &dyn LootEffectsRead {
            &Quiet
        }
        fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
            None
        }
        fn passenger(&self) -> Option<LootEntityFacts<'_>> {
            None
        }
        fn targeted(&self) -> Option<LootEntityFacts<'_>> {
            None
        }
        fn nbt(&self) -> Option<&dyn LootNbtRead> {
            None
        }
        fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
            &Quiet
        }
    };
}

/// Entity reads that answer nothing beyond the basic facts, for callers that hold no scoreboard.
pub(in crate::game) struct EmptyEntityReads;

impl LootEntityReads for EmptyEntityReads {
    quiet_entity_reads!();

    fn team(&self) -> Option<&str> {
        None
    }

    fn score(&self, _objective: &str) -> Option<i32> {
        None
    }
}

/// The team and scores one score holder's name carries on the scoreboard.
struct HolderScores<'a> {
    scores: &'a ScoreState,
    name: String,
}

impl HolderScores<'_> {
    fn team(&self) -> Option<&str> {
        self.scores
            .board
            .players_team(&self.name)
            .map(|team| team.name.as_str())
    }

    fn score(&self, objective: &str) -> Option<i32> {
        self.scores
            .board
            .score(&self.name, objective)
            .map(|score| score.value)
    }
}

/// `SlotRanges` ids of `Player.getSlot`: inventory, hands, armour, body and saddle, ender chest, cursor and crafting grid.
const PLAYER_SLOT_RANGES: [(i32, usize); 7] = [
    (0, 36),
    (98, 2),
    (100, 4),
    (105, 2),
    (200, 27),
    (499, 1),
    (500, 4),
];
const PLAYER_SLOT_COUNT: usize = 76;

fn player_slot_index(slot: i32) -> Option<usize> {
    let mut base = 0;
    for (first, count) in PLAYER_SLOT_RANGES {
        if let Some(offset) = slot
            .checked_sub(first)
            .and_then(|offset| usize::try_from(offset).ok())
            .filter(|offset| *offset < count)
        {
            return Some(base + offset);
        }
        base += count;
    }
    None
}

fn player_slot_ids() -> impl Iterator<Item = i32> {
    PLAYER_SLOT_RANGES
        .into_iter()
        .flat_map(|(first, count)| (first..).take(count))
}

/// `LivingEntity.getSlot`'s id of an equipment slot.
const fn equipment_slot_id(slot: EquipmentSlot) -> i32 {
    match slot {
        EquipmentSlot::MainHand => 98,
        EquipmentSlot::OffHand => 99,
        EquipmentSlot::Feet => 100,
        EquipmentSlot::Legs => 101,
        EquipmentSlot::Chest => 102,
        EquipmentSlot::Head => 103,
        EquipmentSlot::Body => 105,
        EquipmentSlot::Saddle => 106,
    }
}

fn slot_equipment(slot: i32) -> Option<EquipmentSlot> {
    EquipmentSlot::ALL
        .into_iter()
        .find(|equipment| equipment_slot_id(*equipment) == slot)
}

fn kept_stack(stack: &&ItemStack) -> bool {
    stack.count > 0 && &*stack.item != "minecraft:air"
}

/// The stack `Player.getSlot(slot)` reads on the record `player`.
fn player_slot_stack<'a>(player: &PlayerView<'a>, slot: i32) -> Option<&'a ItemStack> {
    let parts = player.items();
    let items = parts.items;
    let index = |first: i32| usize::try_from(slot - first).ok();
    match slot {
        0..=35 => items.inventory.get(index(0)?)?.as_ref(),
        98 => parts.main_hand(),
        99 => items.offhand.as_ref(),
        100..=103 => items.armor[index(100).map(|feet| 3 - feet)?].as_ref(),
        105 => items.equipment[BODY].as_ref(),
        106 => items.equipment[SADDLE].as_ref(),
        200..=226 => parts.ender.get(index(200)?)?.as_ref(),
        499 => items.carried.as_ref(),
        500..=503 => parts.craft2[index(500)?].as_ref(),
        _ => None,
    }
    .filter(kept_stack)
}

/// `MobEffectInstance` of `id` on a player's effects, whose vanilla ids carry no namespace.
fn player_effect(effects: &PlayerEffects, id: &Identifier) -> Option<EffectFacts> {
    let key = if id.namespace() == "minecraft" {
        id.path()
    } else {
        id.as_str()
    };
    effects.get(key).map(|effect| EffectFacts {
        amplifier: effect.amplifier,
        duration: effect.duration,
        ambient: effect.ambient,
        visible: effect.visible,
    })
}

/// `ResolvableProfile.createResolved(player.getGameProfile())` as the `minecraft:profile` component encodes it.
fn profile_tag(name: &str, uuid: u128) -> Tag {
    Tag::compound([
        ("name", Tag::String(name.into())),
        (
            "id",
            Tag::IntArray(vec![
                (uuid >> 96) as i32,
                (uuid >> 64) as i32,
                (uuid >> 32) as i32,
                uuid as i32,
            ]),
        ),
        ("properties", Tag::List(Vec::new())),
    ])
}

fn player_profile(player: &PlayerView<'_>) -> Option<Tag> {
    let identity = player.records.identity(player.key())?;
    Some(profile_tag(&identity.name, identity.uuid))
}

type SlotCache = OnceCell<Box<[OnceCell<Option<LootCandidate>>]>>;

fn cached_slot(
    cache: &SlotCache,
    index: usize,
    fill: impl FnOnce() -> Option<LootCandidate>,
) -> Option<&dyn LootStackAccess> {
    cache.get_or_init(|| (0..PLAYER_SLOT_COUNT).map(|_| OnceCell::new()).collect())[index]
        .get_or_init(fill)
        .as_ref()
        .map(|candidate| candidate as &dyn LootStackAccess)
}

/// What every entity projection of one roll reads: the level, the tag rows, the scoreboard, the variant tables and the roll's capture.
#[derive(Clone, Copy)]
pub(in crate::game) struct EntityReadScope<'a> {
    pub level: &'a CommonLevel,
    pub tags: &'a TagGeneration,
    pub scores: &'a ScoreState,
    pub variants: &'a VariantTables,
    /// `None` for a read that took no capture: its entities answer no saved NBT and its related players no reads.
    pub capture: Option<&'a RollCapture>,
}

/// Seats a capture follows from a subject, so a predicate nests this deep at most.
const SEAT_DEPTH: usize = 8;

/// One player a roll reads: the loot snapshot of the record and its saved compound.
#[derive(Default)]
struct CapturedPlayer {
    snapshot: Option<OwnedPlayerSnapshot>,
    nbt: Option<StoredCompound>,
}

/// What a roll reads that only the whole game can build, taken before the roll borrows it: saved compounds, and the players that ride, are ridden or are targeted.
#[derive(Default)]
pub(in crate::game) struct RollCapture {
    acting: Option<PlayerBody>,
    entities: FxHashMap<EntityKey, StoredCompound>, // LOOKUP
    players: FxHashMap<PlayerBody, CapturedPlayer>, // LOOKUP
}

impl RollCapture {
    fn entity_nbt(&self, key: EntityKey) -> Option<&StoredCompound> {
        self.entities.get(&key)
    }

    fn player_nbt(&self, body: PlayerBody) -> Option<&StoredCompound> {
        self.players.get(&body)?.nbt.as_ref()
    }

    fn player(&self, body: PlayerBody) -> Option<&OwnedPlayerSnapshot> {
        self.players.get(&body)?.snapshot.as_ref()
    }
}

/// The saved compound of the player body `body`, as the capture of `scope` holds it.
fn captured_nbt<'a>(
    scope: EntityReadScope<'a>,
    body: Option<PlayerBody>,
) -> Option<&'a StoredCompound> {
    scope.capture?.player_nbt(body?)
}

/// The body of the record a view resolves, `None` for a record with no body now.
fn player_body(player: &PlayerView<'_>) -> Option<PlayerBody> {
    player.target.live?;
    let guard = player.body().body.current_guard()?;
    Some(PlayerBody {
        key: player.key(),
        guard,
    })
}

/// What `rider` rides, as the level's riding graph holds it.
fn vehicle_seat(level: &CommonLevel, rider: ServerOccupant) -> Option<ServerOccupant> {
    level.store.riding().vehicle_of(rider)
}

/// The first seat of `vehicle`, as `Entity.getFirstPassenger` reads it.
fn passenger_seat(level: &CommonLevel, vehicle: ServerOccupant) -> Option<ServerOccupant> {
    level.store.riding().first_passenger(vehicle)
}

/// `getTarget` of the mob `key` (see `native_dragon_refs.rs`); `Who::Player` carries no player, so it names the acting one, as `Target::Player` does.
fn target_seat(
    level: &CommonLevel,
    key: EntityKey,
    acting: Option<PlayerBody>,
) -> Option<ServerOccupant> {
    let mob = level.bodies.mobs.get(key)?;
    let base = level.store.base(key)?;
    match brain_target(mob, base).unwrap_or(mob.ai.target)? {
        Who::Player => acting.map(ServerOccupant::Player),
        Who::Mob(id) => level.store.by_id(EntityId::new(id)?),
    }
}

/// The reads of whatever occupies `seat`: a live store entity, or a player the capture holds.
fn related_reads<'a>(
    scope: EntityReadScope<'a>,
    seat: Option<ServerOccupant>,
) -> Option<Box<SubjectReads<'a>>> {
    let reads = match seat? {
        ServerOccupant::Entity(key) => {
            let baby = scope
                .level
                .bodies
                .mobs
                .get(key)
                .is_some_and(|mob| mob.is_baby());
            SubjectReads::Store(StoreEntityReads::new(scope, key, baby)?)
        }
        ServerOccupant::Player(body) => {
            SubjectReads::Player(scope.capture?.player(body)?.reads(scope))
        }
    };
    Some(Box::new(reads))
}

impl ServerGame<'_> {
    /// The target `key`'s record answers to, `None` for a record no target names.
    fn player_target(&self, key: PlayerKey) -> Option<Target> {
        if key == self.server.players.actor().unwrap_or(PlayerKey::CONSOLE) {
            return Some(Target::Player);
        }
        self.player_key_row(key)
            .map(|guest| Target::Guest(guest.conn))
    }

    /// What a roll of `table` reads past its entities' live facts, with the global modifiers every root runs; a table the roll cannot find reads nothing, as the roll fails first.
    pub(in crate::game) fn table_read_needs(&self, table: &str) -> LootReadNeeds {
        let Some(tables) = self.server.world_tables.0.as_ref() else {
            return LootReadNeeds::NONE;
        };
        let generation = server_items(&self.common, tables).loot_generation();
        let Some(id) = Identifier::parse(table)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            return LootReadNeeds::NONE;
        };
        generation
            .table_read_needs(id)
            .union(tables.loot.global_modifiers().read_needs())
    }

    /// The capture of a roll over `subjects` that reads `needs`: saved compounds only for `NBT`, and the seats they ride, carry and target, down to `SEAT_DEPTH`, only for `RELATIONS`.
    pub(in crate::game) fn capture_roll<'s>(
        &mut self,
        lp: &mut ServerTurn,
        needs: LootReadNeeds,
        subjects: impl IntoIterator<Item = &'s Subject>,
    ) -> RollCapture {
        let mut capture = RollCapture {
            acting: self.server_acting_body(lp),
            ..RollCapture::default()
        };
        if needs.is_empty() {
            return capture;
        }
        let relations = needs.needs_relations();
        let mut seats: Vec<(ServerOccupant, usize)> = Vec::new();
        for subject in subjects {
            match subject {
                Subject::Store { key, .. } => seats.push((ServerOccupant::Entity(*key), 0)),
                Subject::Player(snapshot) => {
                    if let Some(body) = snapshot.body {
                        if relations {
                            capture.players.entry(body).or_default().snapshot =
                                Some(snapshot.clone());
                        }
                        seats.push((ServerOccupant::Player(body), 0));
                    }
                }
            }
        }
        let mut seen: FxHashSet<ServerOccupant> = FxHashSet::default(); // LOOKUP
        while let Some((seat, depth)) = seats.pop() {
            if !seen.insert(seat) {
                continue;
            }
            if needs.needs_nbt() {
                self.capture_saved(lp, seat, &mut capture);
            }
            if !relations {
                continue;
            }
            if let ServerOccupant::Player(body) = seat {
                let held = capture.players.entry(body).or_default();
                if held.snapshot.is_none() {
                    held.snapshot = match self.player_loot_subject(lp, body.key) {
                        Some(Subject::Player(snapshot)) => Some(snapshot),
                        _ => None,
                    };
                }
            }
            if depth < SEAT_DEPTH {
                let level = &lp.common.lv;
                let target = match seat {
                    ServerOccupant::Entity(key) => target_seat(level, key, capture.acting),
                    ServerOccupant::Player(_) => None,
                };
                let related = [
                    vehicle_seat(level, seat),
                    passenger_seat(level, seat),
                    target,
                ];
                seats.extend(related.into_iter().flatten().map(|seat| (seat, depth + 1)));
            }
        }
        capture
    }

    /// The saved compound of whatever occupies `seat`, as `/data get` reads it.
    fn capture_saved(
        &mut self,
        lp: &mut ServerTurn,
        seat: ServerOccupant,
        capture: &mut RollCapture,
    ) {
        match seat {
            ServerOccupant::Entity(key) => {
                if let Some(Tag::Compound(nbt)) = inspect_entity_nbt(self, lp, key, false) {
                    capture.entities.insert(key, StoredCompound(nbt));
                }
            }
            ServerOccupant::Player(body) => {
                let target = self.player_target(body.key);
                let nbt = target.and_then(|target| self.entity_tag_in_level(lp, target, false));
                capture.players.entry(body).or_default().nbt = match nbt {
                    Some(Tag::Compound(nbt)) => Some(StoredCompound(nbt)),
                    _ => None,
                };
            }
        }
    }
}

/// `LootEntityFacts` of one live store entity, projected from its `EntityBase` and body; the scoreboard holder is its UUID text.
pub(in crate::game) struct StoreEntityReads<'a> {
    scope: EntityReadScope<'a>,
    key: EntityKey,
    base: &'a EntityBase,
    mob: Option<&'a Mob>,
    synced: Option<sunrise_sim::mobs::MobSyncedRef<'a>>,
    row: EntityTypeRow,
    baby: bool,
    holder: HolderScores<'a>,
    gear: [OnceCell<Option<LootCandidate>>; EquipmentSlot::ALL.len()],
    vehicle: OnceCell<Option<Box<SubjectReads<'a>>>>,
    passenger: OnceCell<Option<Box<SubjectReads<'a>>>>,
    targeted: OnceCell<Option<Box<SubjectReads<'a>>>>,
}

impl<'a> StoreEntityReads<'a> {
    /// `None` when `key` is not a live entity of the store or its type has no row in `tags`.
    pub(in crate::game) fn new(
        scope: EntityReadScope<'a>,
        key: EntityKey,
        baby: bool,
    ) -> Option<Self> {
        let base = scope
            .level
            .store
            .base(key)
            .filter(|base| !base.is_removed())?;
        Some(Self {
            scope,
            key,
            base,
            mob: scope.level.bodies.mobs.get(key),
            synced: sunrise_sim::mobs::mob_synced_ref(&scope.level.store, key),
            row: scope.tags.entity_row(base.kind)?,
            baby,
            holder: HolderScores {
                scores: scope.scores,
                name: sunrise_protocol::crypto::uuid_string(base.uuid_u128()),
            },
            gear: std::array::from_fn(|_| OnceCell::new()),
            vehicle: OnceCell::new(),
            passenger: OnceCell::new(),
            targeted: OnceCell::new(),
        })
    }

    pub(in crate::game) fn facts(&self) -> LootEntityFacts<'_> {
        let base = self.base;
        LootEntityFacts {
            row: self.row,
            uuid: base.uuid,
            pos: base.position(),
            flags: EntityFlagFacts {
                on_fire: base.fire_ticks > 0,
                crouching: base.synced().pose == EntityPose::Crouching,
                sprinting: base.synced().shared_flag(SHARED_FLAG_SPRINTING),
                swimming: base.synced().shared_flag(SHARED_FLAG_SWIMMING),
                baby: self.baby,
            },
            lazy: self,
        }
    }
}

impl LootEffectsRead for StoreEntityReads<'_> {
    fn effect(&self, id: &Identifier) -> Option<EffectFacts> {
        let extra = &self.mob?.extra;
        let effect = extra
            .effects
            .iter()
            .find(|effect| effect.id == id.as_str())?;
        Some(EffectFacts {
            amplifier: effect.amplifier,
            duration: effect.duration,
            ambient: extra.ambient_effects.contains(&effect.id),
            visible: !extra.hidden_effects.contains(&effect.id),
        })
    }
}

impl LootSlotSource for StoreEntityReads<'_> {
    fn stack(&self, slot: i32) -> Option<&dyn LootStackAccess> {
        self.equipment(slot_equipment(slot)?)
    }
}

impl LootEntityReads for StoreEntityReads<'_> {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        let living = self.mob.is_some()
            || self.scope.level.bodies.armor_stands.get(self.key).is_some()
            || self.scope.level.bodies.dragons.get(self.key).is_some();
        let (Some(mob), Some(synced)) = (self.mob, self.synced) else {
            return EntityKindFacts {
                living,
                ..EntityKindFacts::default()
            };
        };
        let species = mob.species();
        let variants = self.scope.variants;
        EntityKindFacts {
            living,
            cube_size: matches!(
                species,
                Species::Slime | Species::MagmaCube | Species::SulfurCube
            )
            .then(|| mob.extra.size.max(1)),
            sheep: (species == Species::Sheep).then(|| {
                (
                    DYE_NAMES[usize::from(mob.extra.color) & 15],
                    synced.species().and_then(|s| s.sheared()).unwrap_or(false),
                )
            }),
            captain: raider::is_raider(species).then(|| raider::is_captain(mob)),
            frog_variant: (species == Species::Frog)
                .then(|| {
                    synced
                        .species()
                        .and_then(|s| s.frog_variant())
                        .and_then(|variant| variants.frog.id(variant))
                })
                .flatten(),
            chicken_variant: (species == Species::Chicken)
                .then(|| {
                    synced
                        .species()
                        .and_then(|s| s.chicken_variant())
                        .and_then(|variant| variants.chicken.id(variant))
                })
                .flatten(),
            powered: species == Species::Creeper && mob.extra.charged,
        }
    }

    fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        let mob = self.mob?;
        self.gear[slot as usize]
            .get_or_init(|| drops::slot_item(mob, drops::SLOTS[slot as usize]).map(stack_candidate))
            .as_ref()
            .map(|candidate| candidate as &dyn LootStackAccess)
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        self
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        self.vehicle
            .get_or_init(|| {
                let seat = vehicle_seat(self.scope.level, ServerOccupant::Entity(self.key));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn passenger(&self) -> Option<LootEntityFacts<'_>> {
        self.passenger
            .get_or_init(|| {
                let seat = passenger_seat(self.scope.level, ServerOccupant::Entity(self.key));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn targeted(&self) -> Option<LootEntityFacts<'_>> {
        self.targeted
            .get_or_init(|| {
                let acting = self.scope.capture.and_then(|capture| capture.acting);
                let seat = target_seat(self.scope.level, self.key, acting);
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn nbt(&self) -> Option<&dyn LootNbtRead> {
        let capture = self.scope.capture?;
        capture
            .entity_nbt(self.key)
            .map(|nbt| nbt as &dyn LootNbtRead)
    }

    fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
        self
    }

    fn team(&self) -> Option<&str> {
        self.holder.team()
    }

    fn score(&self, objective: &str) -> Option<i32> {
        self.holder.score(objective)
    }

    fn fishing_hook_in_open_water(&self) -> Option<bool> {
        self.scope
            .level
            .bodies
            .hooks
            .get(self.key)
            .map(|hook| hook.open_water)
    }
}

/// `LootEntityFacts` of one resolved player record, projected by its `PlayerView`; the scoreboard holder is the player's name.
pub(in crate::game) struct PlayerLootReads<'a> {
    body: Option<PlayerBody>,
    player: PlayerView<'a>,
    scope: EntityReadScope<'a>,
    row: EntityTypeRow,
    console_uuid: Option<[i32; 4]>,
    holder: HolderScores<'a>,
    slots: SlotCache,
    vehicle: OnceCell<Option<Box<SubjectReads<'a>>>>,
    passenger: OnceCell<Option<Box<SubjectReads<'a>>>>,
}

impl<'a> PlayerLootReads<'a> {
    /// `None` when the tags of `scope` have no entity row for the player type.
    pub(in crate::game) fn new(
        player: PlayerView<'a>,
        scope: EntityReadScope<'a>,
        holder: &str,
        console_uuid: Option<[i32; 4]>,
    ) -> Option<Self> {
        Some(Self {
            body: player_body(&player),
            player,
            scope,
            row: scope.tags.entity_row(vt::PLAYER)?,
            console_uuid,
            holder: HolderScores {
                scores: scope.scores,
                name: holder.to_owned(),
            },
            slots: OnceCell::new(),
            vehicle: OnceCell::new(),
            passenger: OnceCell::new(),
        })
    }

    pub(in crate::game) fn facts(&self) -> Option<LootEntityFacts<'_>> {
        self.player
            .loot_entity_facts(self.row, self.console_uuid, self)
    }
}

impl LootEffectsRead for PlayerLootReads<'_> {
    fn effect(&self, id: &Identifier) -> Option<EffectFacts> {
        player_effect(&self.player.common().potion_effects, id)
    }
}

impl LootSlotSource for PlayerLootReads<'_> {
    fn stack(&self, slot: i32) -> Option<&dyn LootStackAccess> {
        cached_slot(&self.slots, player_slot_index(slot)?, || {
            player_slot_stack(&self.player, slot)
                .cloned()
                .map(stack_candidate)
        })
    }
}

impl LootEntityReads for PlayerLootReads<'_> {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts {
            living: true,
            ..EntityKindFacts::default()
        }
    }

    fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        self.stack(equipment_slot_id(slot))
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        self
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        self.vehicle
            .get_or_init(|| {
                let seat = vehicle_seat(self.scope.level, ServerOccupant::Player(self.body?));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn passenger(&self) -> Option<LootEntityFacts<'_>> {
        self.passenger
            .get_or_init(|| {
                let seat = passenger_seat(self.scope.level, ServerOccupant::Player(self.body?));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn targeted(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn nbt(&self) -> Option<&dyn LootNbtRead> {
        captured_nbt(self.scope, self.body).map(|nbt| nbt as &dyn LootNbtRead)
    }

    fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
        self
    }

    fn team(&self) -> Option<&str> {
        self.holder.team()
    }

    fn score(&self, objective: &str) -> Option<i32> {
        self.holder.score(objective)
    }

    fn game_profile(&self) -> Option<Tag> {
        player_profile(&self.player)
    }
}

/// Owned snapshot extracted from RB-5 `PlayerView::loot_entity_facts` before borrowing `&mut RandomSequences`.
#[derive(Clone, Debug)]
pub(in crate::game) struct OwnedPlayerSnapshot {
    pub row: EntityTypeRow,
    pub uuid: [i32; 4],
    pub pos: Vec3,
    pub flags: EntityFlagFacts,
    pub holder: String,
    body: Option<PlayerBody>,
    effects: Vec<(Identifier, EffectFacts)>,
    slots: Box<[Option<LootCandidate>]>,
    profile: Option<Tag>,
}

impl OwnedPlayerSnapshot {
    pub(in crate::game) fn from_view(
        player: &PlayerView<'_>,
        tags: &TagGeneration,
        holder: &str,
        console_uuid: Option<[i32; 4]>,
    ) -> Option<Self> {
        let row = tags.entity_row(vt::PLAYER)?;
        let facts = player.loot_entity_facts(row, console_uuid, &EmptyEntityReads)?;
        let effects = player
            .common()
            .potion_effects
            .list
            .iter()
            .filter_map(|effect| {
                let id = if effect.id.contains(':') {
                    Identifier::parse(effect.id)
                } else {
                    Identifier::parse(&format!("minecraft:{}", effect.id))
                };
                Some((
                    id.ok()?,
                    EffectFacts {
                        amplifier: effect.amplifier,
                        duration: effect.duration,
                        ambient: effect.ambient,
                        visible: effect.visible,
                    },
                ))
            })
            .collect();
        Some(Self {
            row: facts.row,
            uuid: facts.uuid,
            pos: facts.pos,
            flags: facts.flags,
            holder: holder.to_owned(),
            body: player_body(player),
            effects,
            slots: player_slot_ids()
                .map(|slot| {
                    player_slot_stack(player, slot)
                        .cloned()
                        .map(stack_candidate)
                })
                .collect(),
            profile: player_profile(player),
        })
    }

    pub(in crate::game) fn reads<'a>(&'a self, scope: EntityReadScope<'a>) -> OwnedPlayerReads<'a> {
        OwnedPlayerReads {
            snapshot: self,
            scope,
            nbt: captured_nbt(scope, self.body),
            vehicle: OnceCell::new(),
            passenger: OnceCell::new(),
        }
    }
}

/// `LootEntityReads` pairing an `OwnedPlayerSnapshot` with the live level, `ScoreState` and capture of a loaned roll.
pub(in crate::game) struct OwnedPlayerReads<'a> {
    snapshot: &'a OwnedPlayerSnapshot,
    scope: EntityReadScope<'a>,
    nbt: Option<&'a StoredCompound>,
    vehicle: OnceCell<Option<Box<SubjectReads<'a>>>>,
    passenger: OnceCell<Option<Box<SubjectReads<'a>>>>,
}

impl OwnedPlayerReads<'_> {
    pub(in crate::game) fn facts(&self) -> LootEntityFacts<'_> {
        LootEntityFacts {
            row: self.snapshot.row,
            uuid: self.snapshot.uuid,
            pos: self.snapshot.pos,
            flags: self.snapshot.flags,
            lazy: self,
        }
    }
}

impl LootEffectsRead for OwnedPlayerReads<'_> {
    fn effect(&self, id: &Identifier) -> Option<EffectFacts> {
        self.snapshot
            .effects
            .iter()
            .find(|(effect, _)| effect == id)
            .map(|(_, facts)| *facts)
    }
}

impl LootSlotSource for OwnedPlayerReads<'_> {
    fn stack(&self, slot: i32) -> Option<&dyn LootStackAccess> {
        self.snapshot.slots[player_slot_index(slot)?]
            .as_ref()
            .map(|candidate| candidate as &dyn LootStackAccess)
    }
}

impl LootEntityReads for OwnedPlayerReads<'_> {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts {
            living: true,
            ..EntityKindFacts::default()
        }
    }

    fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        self.stack(equipment_slot_id(slot))
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        self
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        self.vehicle
            .get_or_init(|| {
                let body = self.snapshot.body?;
                let seat = vehicle_seat(self.scope.level, ServerOccupant::Player(body));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn passenger(&self) -> Option<LootEntityFacts<'_>> {
        self.passenger
            .get_or_init(|| {
                let body = self.snapshot.body?;
                let seat = passenger_seat(self.scope.level, ServerOccupant::Player(body));
                related_reads(self.scope, seat)
            })
            .as_deref()
            .map(SubjectReads::facts)
    }

    fn targeted(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn nbt(&self) -> Option<&dyn LootNbtRead> {
        self.nbt.map(|nbt| nbt as &dyn LootNbtRead)
    }

    fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
        self
    }

    fn team(&self) -> Option<&str> {
        self.scope
            .scores
            .board
            .players_team(&self.snapshot.holder)
            .map(|team| team.name.as_str())
    }

    fn score(&self, objective: &str) -> Option<i32> {
        self.scope
            .scores
            .board
            .score(&self.snapshot.holder, objective)
            .map(|score| score.value)
    }

    fn game_profile(&self) -> Option<Tag> {
        self.snapshot.profile.clone()
    }
}

/// Every operand of a server loot roll, as disjoint borrows of the game and the turn's level; `world.random` is never touched.
pub(in crate::game) struct LootOperands<'a> {
    pub generation: Arc<LootGeneration>,
    pub modifiers: Arc<GlobalLootModifiers>,
    pub level: &'a CommonLevel,
    pub variants: &'a VariantTables,
    pub clocks: ClockValues,
    pub level_id: Identifier,
    pub game_time: i64,
    pub day_time: i64,
    pub weather: WeatherFacts,
    pub sources: ServerLootSources<'a>,
    pub effects: ServerLootEffects,
    pub sequences: &'a mut RandomSequences,
    pub seed: i64,
    pub registries: ItemRegistries<'a>,
    pub items: &'a Items,
    pub tags: &'a TagGeneration,
    pub scores: &'a ScoreState,
}

impl<'a> LootOperands<'a> {
    #[allow(dead_code)]
    pub(in crate::game) fn scores(&self) -> &'a ScoreState {
        self.scores
    }

    /// The level reads an entity projection of this roll answers from, with no capture taken.
    pub(in crate::game) fn entity_scope(&self) -> EntityReadScope<'a> {
        EntityReadScope {
            level: self.level,
            tags: self.tags,
            scores: self.scores,
            variants: self.variants,
            capture: None,
        }
    }

    /// [`Self::entity_scope`] over the `capture` the roll took before it borrowed the game.
    pub(in crate::game) fn entity_scope_with<'c>(
        &self,
        capture: &'c RollCapture,
    ) -> EntityReadScope<'c>
    where
        'a: 'c,
    {
        EntityReadScope {
            level: self.level,
            tags: self.tags,
            scores: self.scores,
            variants: self.variants,
            capture: Some(capture),
        }
    }

    /// The reads, the sequence pool, the effects and the item caps as four independent borrows.
    pub(in crate::game) fn split(
        &mut self,
    ) -> (
        LevelLootReads<'_>,
        SequencePool<'_>,
        LevelLootEffects<'_>,
        ItemCaps<'_>,
    ) {
        let Self {
            clocks,
            level_id,
            game_time,
            day_time,
            weather,
            sources,
            effects,
            sequences,
            seed,
            registries,
            items,
            generation,
            modifiers,
            ..
        } = self;
        let level = LevelFacts {
            id: &*level_id,
            game_time: *game_time,
            day_time: *day_time,
        };
        let reads = sources.reads(level, &*clocks, *weather);
        let pool = SequencePool::new(sequences, *seed);
        let caps = root_caps_with(items, &*registries, &*generation, &*modifiers);
        (reads, pool, effects.lend(), caps)
    }

    /// The reads and the effects alone, for a stretch of a roll whose stream and item caps its owner holds.
    pub(in crate::game) fn split_live(&mut self) -> (LevelLootReads<'_>, LevelLootEffects<'_>) {
        let Self {
            clocks,
            level_id,
            game_time,
            day_time,
            weather,
            sources,
            effects,
            ..
        } = self;
        let level = LevelFacts {
            id: &*level_id,
            game_time: *game_time,
            day_time: *day_time,
        };
        (sources.reads(level, &*clocks, *weather), effects.lend())
    }

    pub(in crate::game) fn generation_sources(&self) -> ServerGenerationSources<'_> {
        generation_sources(self.tags, self.items)
    }
}

/// The tables a roll reads that no level owns, borrowed for one stretch from the game or from a roll's [`LootShares`].
#[derive(Clone, Copy)]
struct RollTables<'a> {
    items: &'a Items,
    tags: &'a TagGeneration,
    modifiers: &'a Arc<GlobalLootModifiers>,
}

/// A roll's tables held by `Arc`, so its item caps outlive every stretch in which the game is lent out.
pub(in crate::game) struct LootShares {
    items: Arc<Items>,
    tags: Arc<TagGeneration>,
    modifiers: Arc<GlobalLootModifiers>,
}

impl LootShares {
    /// `None` without the world's tables.
    pub(in crate::game) fn of(game: &ServerGame<'_>) -> Option<Self> {
        let tables = game.server.world_tables.0.as_ref()?;
        Some(Self {
            items: Arc::clone(server_items(&game.common, tables)),
            tags: Arc::clone(tables.tag_generation()),
            modifiers: Arc::clone(tables.loot.global_modifiers()),
        })
    }

    pub(in crate::game) fn generation(&self) -> &LootGeneration {
        self.items.loot_generation()
    }

    pub(in crate::game) fn registries(&self) -> ItemRegistries<'_> {
        ItemRegistries::bind(&self.tags)
    }

    /// The roll's item caps with the global modifiers installed, as [`LootOperands::split`] builds them.
    pub(in crate::game) fn caps<'s>(&'s self, registries: &'s ItemRegistries<'s>) -> ItemCaps<'s> {
        root_caps_with(
            &self.items,
            registries,
            &self.items.loot_generation_arc(),
            &self.modifiers,
        )
    }

    /// The live operands of one stretch over these tables; `None` once the world's tables are gone.
    pub(in crate::game) fn operands<'a>(
        &'a self,
        game: &'a mut ServerGame<'_>,
        lp: &'a ServerTurn,
    ) -> Option<LootOperands<'a>> {
        let ServerGame { common, server } = game;
        let tables = server.world_tables.0.as_ref()?;
        let shared = RollTables {
            items: &self.items,
            tags: &self.tags,
            modifiers: &self.modifiers,
        };
        Some(live_operands(
            common,
            tables,
            shared,
            &mut server.rand_sequences,
            lp,
        ))
    }
}

/// The items a server roll reads: a native mod's set when one is installed, else the world's.
fn server_items<'a>(common: &'a CommonGame<'_>, tables: &'a WorldTables) -> &'a Arc<Items> {
    common.server_items.as_ref().unwrap_or(&tables.items)
}

/// Builds loot operands from already-split borrows so callers can keep `PlayerView` live beside `&mut RandomSequences`.
pub(in crate::game) fn loot_operands_with<'a>(
    common: &'a CommonGame<'_>,
    tables: &'a WorldTables,
    items: &'a Items,
    sequences: &'a mut RandomSequences,
    lp: &'a ServerTurn,
) -> LootOperands<'a> {
    let shared = RollTables {
        items,
        tags: tables.tag_generation(),
        modifiers: tables.loot.global_modifiers(),
    };
    live_operands(common, tables, shared, sequences, lp)
}

/// The operands one stretch of a roll borrows from the game and the turn's level, over `shared`.
fn live_operands<'a>(
    common: &'a CommonGame<'_>,
    tables: &'a WorldTables,
    shared: RollTables<'a>,
    sequences: &'a mut RandomSequences,
    lp: &'a ServerTurn,
) -> LootOperands<'a> {
    let RollTables {
        items,
        tags,
        modifiers,
    } = shared;
    let level: &'a CommonLevel = &lp.common.lv;
    let generation = items.loot_generation();
    let weather = level_weather(level);
    let sources = ServerLootSources::new(common, level, tags, generation);
    let location = LevelLocation {
        world: &level.world,
        registry: common.pack.assets.registry,
        facts: common.res.facts(),
        biomes: sources.biomes,
        biome_zoom: lp.lv.streaming.biome_zoom,
        items,
        collision: common.collision,
        hoppers: &lp.lv.hoppers,
        raining: weather.raining,
        thundering: weather.thundering,
        refs: LocationRefs {
            dimension: level.dim().id(),
            end: &level.end,
            tags: TagSources {
                pack_tags: Some(&*tables.pack_tags),
                items,
                mob_data: common.res.mob_data(),
                damage: &common.health_resources.damage,
                resources: &common.options.resources,
            },
        },
    };
    let smelting = ServerSmelting {
        recipes: &tables.recipes,
        context: &common.loop_context,
    };
    LootOperands {
        generation: items.loot_generation_arc(),
        modifiers: Arc::clone(modifiers),
        level,
        variants: &tables.variants,
        clocks: common.ui.clocks.loot_values(),
        level_id: Identifier::parse(level.dim().id()).expect("a dimension id is an identifier"),
        game_time: common.level_data.game_time,
        day_time: common.day_time(level),
        weather,
        sources: sources.with_level(location, smelting),
        effects: ServerLootEffects::new(),
        sequences,
        seed: common.level.seed,
        registries: ItemRegistries::bind(tags),
        items,
        tags,
        scores: &common.score,
    }
}

/// Splits the game and the turn's level into loot operands; `None` without the world's tag generation.
pub(in crate::game) fn loot_operands<'a>(
    game: &'a mut ServerGame<'_>,
    lp: &'a ServerTurn,
) -> Option<LootOperands<'a>> {
    let ServerGame { common, server } = game;
    let tables = server.world_tables.0.as_ref()?;
    let items: &'a Items = server_items(common, tables);
    Some(loot_operands_with(
        common,
        tables,
        items,
        &mut server.rand_sequences,
        lp,
    ))
}

/// The turn's level as a `LevelLoanScope` names it, for callers that open a loan before splitting operands.
pub(in crate::game) fn level_id_for_loan(
    game: &ServerGame<'_>,
    lp: &ServerTurn,
) -> Option<LevelId> {
    LevelId::loaded(lp, game, lp.common.lv.dim())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::loot_rolls::EntityRoll;
    use crate::game::native_entity_refs::tests::{bind_local_player, run_fresh_cases, with_game};
    use crate::game::server_side::creatures_server::vehicle_loot_tests::{
        install_loot, spawn_boat,
    };

    const CHILD: &str = "SUNRISE_TEST_LOOT_FACTS_CHILD";

    const NBT_TABLE: &str = r#"{"pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
         "condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:nbt":"{Silent:1b}"}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
         "condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:entity_type":"minecraft:player","minecraft:nbt":"{XpLevel:0}"}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:paper",
            "modifier":{"type":"minecraft:sequence","functions":[
                {"type":"minecraft:copy_name","source":"this"},
                {"type":"minecraft:copy_custom_data","source":"this","ops":[
                    {"source":"Silent","target":"loud","op":"replace"}]}]}}]}
    ]}"#;

    const SEATS_TABLE: &str = r#"{"pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
         "condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:vehicle":{"minecraft:entity_type":"minecraft:oak_boat"}}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
         "condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:passenger":{"minecraft:entity_type":"minecraft:player"}}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
         "condition":{"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:targeted_entity":{"minecraft:entity_type":"minecraft:player"}}}}
    ]}"#;

    fn files(table: &str) -> Vec<(String, Vec<Vec<u8>>)> {
        vec![(
            "loot_table/test:facts".to_owned(),
            vec![table.as_bytes().to_vec()],
        )]
    }

    fn roll(game: &mut ServerGame<'_>, lp: &mut ServerTurn, this: Target) -> Vec<ItemStack> {
        let subject = game
            .loot_subject(lp, this)
            .expect("the target is a loot subject");
        let roll = EntityRoll {
            table: "test:facts",
            this: Some(&subject),
            ..Default::default()
        };
        game.roll_entity_loot(lp, &roll).expect("the table rolls")
    }

    fn items(stacks: &[ItemStack]) -> Vec<&str> {
        stacks.iter().map(|stack| &*stack.item).collect()
    }

    fn summon_zombie(game: &mut ServerGame<'_>, lp: &mut ServerTurn, at: f64, nbt: &str) -> Target {
        game.summon_with_nbt(lp, "minecraft:zombie", [at, 100.0, 0.5], nbt)
            .unwrap()
            .expect("the zombie is summoned")
    }

    /// A roll reads the saved NBT of its subject: `nbt`, `copy_name` and `copy_custom_data` of a mob, and `nbt` of the player.
    #[test]
    fn instrument_tags_come_from_the_loaded_items() {
        let mut items = Items::empty();
        items.set_tags(
            sunrise_items::items::TagRegistry::Instrument,
            [("demo:horns".to_owned(), Vec::new())].into(),
        );
        let registries = LoadedRegistries::of(&items);
        let id = |name| Identifier::parse(name).unwrap();
        assert!(registries.has_tag(RegistryKind::Instrument, &id("demo:horns")));
        assert!(!registries.has_tag(RegistryKind::Instrument, &id("demo:missing")));
    }

    #[test]
    #[ignore = "daily"]
    fn a_roll_reads_the_saved_nbt_of_entity_and_player_subjects() {
        if run_fresh_cases(
            "game::server_side::loot_facts::tests::a_roll_reads_the_saved_nbt_of_entity_and_player_subjects",
            CHILD,
            &["nbt"],
        ) {
            return;
        }
        mod_platform::__private::test_platform::install();
        with_game(|game| {
            game.with_turn(|game, lp| {
                install_loot(game, &files(NBT_TABLE));
                let loud = summon_zombie(game, lp, 0.5, r#"{Silent:1b,CustomName:"Bob"}"#);
                let quiet = summon_zombie(game, lp, 4.5, "{}");

                let stacks = roll(game, lp, loud);
                assert_eq!(items(&stacks), ["minecraft:diamond", "minecraft:paper"]);
                assert_eq!(stacks[1].custom_name().as_deref(), Some("Bob"));
                assert_eq!(
                    stacks[1]
                        .custom_data()
                        .and_then(|data| data.get_str("loud")),
                    Some(&Tag::Byte(1))
                );

                let stacks = roll(game, lp, quiet);
                assert_eq!(items(&stacks), ["minecraft:paper"]);
                assert_eq!(stacks[0].custom_name(), None);

                let stacks = roll(game, lp, Target::Player);
                assert_eq!(items(&stacks), ["minecraft:emerald", "minecraft:paper"]);
            })
        });
    }

    /// A roll captures only what its table reads: nothing, the subject's own compound for `nbt`, its seats' snapshots for relations.
    fn assert_capture_roll_gating(game: &mut ServerGame<'_>, lp: &mut ServerTurn, boat: EntityKey) {
        assert_eq!(game.table_read_needs("test:nbt"), LootReadNeeds::NBT);
        assert_eq!(
            game.table_read_needs("test:facts"),
            LootReadNeeds::RELATIONS
        );
        let player = game
            .loot_subject(lp, Target::Player)
            .expect("the player is a loot subject");

        let none = game.capture_roll(lp, LootReadNeeds::NONE, [&player]);
        assert!(none.entities.is_empty() && none.players.is_empty());

        let own = game.capture_roll(lp, LootReadNeeds::NBT, [&player]);
        assert!(
            own.entities.is_empty(),
            "no seat is walked without relations"
        );
        assert_eq!(own.players.len(), 1);
        assert!(
            own.players
                .values()
                .all(|held| held.nbt.is_some() && held.snapshot.is_none())
        );

        let seats = game.capture_roll(lp, LootReadNeeds::RELATIONS, [&player]);
        assert!(
            seats.entities.is_empty(),
            "relations alone encode no compound"
        );
        assert!(
            seats
                .players
                .values()
                .all(|held| held.nbt.is_none() && held.snapshot.is_some())
        );

        let all = game.capture_roll(lp, LootReadNeeds::ALL, [&player]);
        assert!(all.entities.contains_key(&boat));
    }

    /// A roll reads what a player rides and carries: the player's vehicle, a player as the passenger of a boat, and a mob that targets a player.
    #[test]
    #[ignore = "daily"]
    fn a_roll_reads_the_seats_of_player_and_entity_subjects() {
        if run_fresh_cases(
            "game::server_side::loot_facts::tests::a_roll_reads_the_seats_of_player_and_entity_subjects",
            CHILD,
            &["seats"],
        ) {
            return;
        }
        mod_platform::__private::test_platform::install();
        with_game(|game| {
            game.with_turn(|game, lp| {
                install_loot(
                    game,
                    &[
                        (
                            "loot_table/test:facts".to_owned(),
                            vec![SEATS_TABLE.as_bytes().to_vec()],
                        ),
                        (
                            "loot_table/test:nbt".to_owned(),
                            vec![NBT_TABLE.as_bytes().to_vec()],
                        ),
                    ],
                );
                let boat = spawn_boat(game, lp, 70, "oak");
                let at = lp
                    .common
                    .lv
                    .store
                    .base(boat)
                    .expect("the boat is live")
                    .position();
                let mut player = sunrise_sim::motion::PlayerMotion::new(game.motion, at);
                player.entity_id = 511;
                game.hold_console_body(lp, Box::new(player));
                bind_local_player(game, lp, 511, 511);
                assert!(game.start_riding_target(lp, Target::Player, Target::Boat(70), true));

                assert_eq!(
                    items(&roll(game, lp, Target::Player)),
                    ["minecraft:diamond"]
                );
                assert_eq!(
                    items(&roll(game, lp, Target::Boat(70))),
                    ["minecraft:emerald"]
                );

                let Target::Mob(id) = summon_zombie(game, lp, 8.5, "{}") else {
                    panic!("a zombie is a mob");
                };
                let key = lp
                    .common
                    .lv
                    .store
                    .by_id(EntityId::new(id).expect("a wire id"))
                    .and_then(ServerOccupant::entity_key)
                    .expect("the zombie is live");
                assert!(items(&roll(game, lp, Target::Mob(id))).is_empty());
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(key)
                    .expect("the zombie has a body")
                    .ai
                    .target = Some(Who::Player);
                assert_eq!(
                    items(&roll(game, lp, Target::Mob(id))),
                    ["minecraft:gold_ingot"]
                );
                assert_capture_roll_gating(game, lp, boat);
            })
        });
    }
}
