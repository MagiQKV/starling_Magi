use crate::game::global_loot_modifiers::root_caps;
use crate::game::location_world::LevelLocation;
use crate::game::native_hooks::EntityRef;
use crate::game::native_hooks::fire::EnchantedBlockLootCall;
use std::sync::{Mutex, OnceLock};
use sunrise_core::biome::BiomeZoom;
use sunrise_core::equipment_slot::EquipmentSlot;
use sunrise_core::geometry::Vec3;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::position::BlockPos;
use sunrise_core::random::{LegacyRandom, LevelRandom, SeededLootRandom};
use sunrise_game_data::tags::TagGeneration;
use sunrise_items::LootCandidate;
use sunrise_items::items::{BlockLootRoll, ItemStack};
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries, SequencePool};
use sunrise_items::random_sequences::RandomSequences;
use sunrise_level::biome::Biomes;
use sunrise_level::containers::BlockEntity;
use sunrise_level::loot_caps::{
    LevelLootEffects, LevelLootReads, LootBiomeSource, LootBlockSource, LootEnvSource,
    LootLocationSource, LootMapSource, LootScoreSource, LootSmeltingSource, LootStorageSource,
    LootStructureSearch,
};
use sunrise_level::world::World;
use sunrise_level::world::loan::{OwnedLoan, RandomField};
use sunrise_sim::crafting::Recipes;
use sunrise_sim::save::PendingContainerLoot;
use sunrise_sim::save::ownership::Uuid;
use sunrise_world::loot::access::{
    BlockFacts, BlockPropertyKind, ClockValues, EffectFacts, EntityFlagFacts, EntityKindFacts,
    EnvAttr, EnvValue, HolderSetRef, LevelFacts, LevelRead, LootBlockDefinition, LootCx,
    LootDynamic, LootEffectsRead, LootEntityFacts, LootEntityReads, LootError, LootFacts,
    LootItems, LootLevels, LootNbtRead, LootOps, LootParam, LootSequences, LootSlotSource,
    LootStreams, MapId, MapSpec, ParamSet, SlotRange, WeatherFacts,
};
use sunrise_world::loot::bind::LootGeneration;
use sunrise_world::loot::copy::{BlockSource, StorageData};
use sunrise_world::loot::eval;
use sunrise_world::loot::roll_random::{InvalidBound, RollRandom};
use sunrise_world::loot::tree::TableId;
use sunrise_world::loot::{LootAbilityTool, LootData, LootStackAccess, LootToolAccess};
use sunrise_world::native_load_context::LoopContext;
use sunrise_world::registry::{BlockRegistry, BlockStateId};
use sunrise_world::rows::{BlockRow, EntityTypeRow, RegistryRows, RowRegistry};

#[derive(Clone, Copy)]
pub enum LootTarget {
    Block((i32, i32, i32)),
    Cart(u32),
    Boat(u32),
}

/// Consume the sole block-owned marker before any callback or inventory mutation.
pub fn take_block_pending(world: &mut World, key: (i32, i32, i32)) -> Option<PendingContainerLoot> {
    if !world.block_entities.contains_key(&key)
        || !world
            .chunks
            .get(&(key.0 >> 4, key.2 >> 4))
            .and_then(|c| c.saved.as_ref())
            .is_some_and(|s| s.pending_loot.contains_key(&key))
    {
        return None;
    }
    let mut pending = None;
    world.with_chunk_extras(key, |extras| pending = extras.pending_loot.remove(&key));
    world.modified.insert((key.0 >> 4, key.2 >> 4));
    pending
}

pub fn mixed_state_dropped(entity: &BlockEntity) -> bool {
    !matches!(entity, BlockEntity::Mod(_)) && entity.slots().iter().any(Option::is_some)
}

/// A block entity's or a storage compound's NBT as a loot roll reads it.
pub struct OwnedNbt(pub Compound);

impl LootNbtRead for OwnedNbt {
    fn compound(&self) -> &Compound {
        &self.0
    }
}

enum PropertyKind {
    Boolean,
    Integer { min: i32, max: i32 },
    Enum(Box<[&'static str]>),
}

/// One block state's serialized properties and its block's `StateDefinition`, shared for the registry's life.
struct StateView {
    id: Identifier,
    properties: Box<[(&'static str, &'static str)]>,
    kinds: Box<[(&'static str, PropertyKind)]>,
}

impl LootBlockDefinition for StateView {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        let (_, kind) = self.kinds.iter().find(|(property, _)| *property == name)?;
        Some(match kind {
            PropertyKind::Boolean => BlockPropertyKind::Boolean,
            PropertyKind::Integer { min, max } => BlockPropertyKind::Integer {
                min: *min,
                max: *max,
            },
            PropertyKind::Enum(values) => BlockPropertyKind::Enum { values },
        })
    }
}

fn integer_range(values: &[&str]) -> Option<(i32, i32)> {
    let mut parsed = values.iter().map(|value| value.parse::<i32>().ok());
    let first = parsed.next()??;
    parsed.try_fold((first, first), |(low, high), value| {
        value.map(|value| (low.min(value), high.max(value)))
    })
}

fn property_kind(values: Vec<&'static str>) -> PropertyKind {
    if values
        .iter()
        .all(|value| matches!(*value, "true" | "false"))
    {
        PropertyKind::Boolean
    } else if let Some((min, max)) = integer_range(&values) {
        PropertyKind::Integer { min, max }
    } else {
        PropertyKind::Enum(values.into_boxed_slice())
    }
}

fn build_state_view(registry: &'static BlockRegistry, state: BlockStateId) -> Option<StateView> {
    let row = registry.state(state)?;
    Some(StateView {
        id: Identifier::parse(&row.name).ok()?,
        properties: row
            .properties
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect(),
        kinds: row
            .properties
            .keys()
            .map(|name| {
                let values = registry.property_values(&row.name, name);
                (name.as_str(), property_kind(values))
            })
            .collect(),
    })
}

/// Views are leaked once per touched state of a registry that itself lives for the process.
fn state_view(registry: &'static BlockRegistry, state: BlockStateId) -> Option<&'static StateView> {
    // LOOKUP
    static VIEWS: OnceLock<
        Mutex<sunrise_core::fast_hash::FxHashMap<(usize, u32), &'static StateView>>,
    > = OnceLock::new();
    let key = (std::ptr::from_ref(registry) as usize, state.0);
    let mut views = VIEWS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(view) = views.get(&key) {
        return Some(view);
    }
    let view: &'static StateView = Box::leak(Box::new(build_state_view(registry, state)?));
    views.insert(key, view);
    Some(view)
}

/// `BLOCK_STATE` of `state`, with `entity` as its `BLOCK_ENTITY`; None for a state the registry lacks.
pub fn state_block_facts<'e>(
    registry: &'static BlockRegistry,
    tags: &TagGeneration,
    state: BlockStateId,
    entity: Option<&'e dyn LootNbtRead>,
) -> Option<BlockFacts<'e>> {
    let view = state_view(registry, state)?;
    let block = tags
        .row(RowRegistry::BLOCK, &view.id)
        .map_or(BlockRow(u32::MAX), BlockRow);
    Some(BlockFacts {
        block,
        properties: &view.properties,
        definition: view,
        entity,
    })
}

/// The shared reads of a level's loot rolls, as disjoint shared borrows of its own parts.
pub struct WorldLootSources<'a> {
    pub world: &'a World,
    pub registry: &'static BlockRegistry,
    pub biomes: &'a Biomes,
    pub biome_zoom: BiomeZoom,
    pub storage: &'a StorageData,
    pub scores: Option<&'a dyn LootScoreSource>,
    pub tag_generation: &'a TagGeneration,
    stored: OnceLock<Vec<(Identifier, OwnedNbt)>>,
}

impl<'a> WorldLootSources<'a> {
    pub fn new(
        world: &'a World,
        registry: &'static BlockRegistry,
        biomes: &'a Biomes,
        biome_zoom: BiomeZoom,
        storage: &'a StorageData,
        scores: Option<&'a dyn LootScoreSource>,
        tag_generation: &'a TagGeneration,
    ) -> Self {
        Self {
            world,
            registry,
            biomes,
            biome_zoom,
            storage,
            scores,
            tag_generation,
            stored: OnceLock::new(),
        }
    }
}

impl LootBlockSource for WorldLootSources<'_> {
    fn block(&self, at: BlockPos) -> BlockFacts<'_> {
        let facts = |state| state_block_facts(self.registry, self.tag_generation, state, None);
        facts(self.world.block(at.x, at.y, at.z))
            .or_else(|| facts(self.world.air))
            .expect("the air state is in the block registry")
    }
}

impl LootBiomeSource for WorldLootSources<'_> {
    fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
        false
    }
}

impl LootEnvSource for WorldLootSources<'_> {
    fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }
}

impl LootStorageSource for WorldLootSources<'_> {
    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead> {
        let stored = self.stored.get_or_init(|| {
            self.storage
                .iter()
                .flat_map(|(namespace, entries)| {
                    entries.iter().filter_map(move |(name, tag)| {
                        let Tag::Compound(compound) = tag else {
                            return None;
                        };
                        let id = Identifier::parse(&format!("{namespace}:{name}")).ok()?;
                        Some((id, OwnedNbt(compound.clone())))
                    })
                })
                .collect()
        });
        stored
            .iter()
            .find(|(stored, _)| stored == id)
            .map(|(_, nbt)| nbt as &dyn LootNbtRead)
    }
}

impl LootScoreSource for WorldLootSources<'_> {
    fn score(&self, holder: &str, objective: &str) -> Option<i32> {
        self.scores
            .and_then(|scores| scores.score(holder, objective))
    }
}

/// `LocationPredicate` at a loot roll's position, read from the level's own fields.
struct LevelLocationSource<'a>(LevelLocation<'a>);

impl LootLocationSource for LevelLocationSource<'_> {
    fn location_matches(&self, predicate: &serde_json::Value, at: Vec3) -> Result<bool, LootError> {
        Ok(sunrise_sim::advancements::location(
            predicate,
            [at.x, at.y, at.z],
            &self.0,
        ))
    }
}

/// `furnace_smelt`'s lookup in the level's smelting recipes.
struct RecipeSmelting<'a> {
    recipes: &'a Recipes,
    context: &'a LoopContext,
}

impl LootSmeltingSource for RecipeSmelting<'_> {
    fn smelting_result(
        &self,
        input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError> {
        let mut stack = ItemStack::new(LootToolAccess::item_id(input), input.count().max(0) as u32);
        stack.damage = input.damage().max(0) as u32;
        let Some(recipe) = self
            .recipes
            .cook(self.context, "minecraft:smelting", &stack)
        else {
            return Ok(None);
        };
        let id = Identifier::parse(&recipe.result.item)
            .map_err(|error| LootError::Effect(format!("smelting recipe result: {error}")))?;
        Ok(Some((id, recipe.result.count as i32)))
    }
}

/// A level's `LevelLocation`, built from field borrows so the roll's mutable streams stay free.
macro_rules! level_location {
    ($level:expr) => {
        LevelLocationSource(LevelLocation {
            world: &*$level.world,
            registry: $level.registry,
            facts: $level.facts,
            biomes: $level.biomes,
            biome_zoom: $level.biome_zoom,
            items: $level.items,
            collision: $level.collision,
            hoppers: &*$level.positions.hoppers,
            raining: $level.raining,
            thundering: $level.thundering,
            refs: $level.location,
        })
    };
}

pub fn level_reads<'a>(
    sources: &'a WorldLootSources<'a>,
    level: LevelFacts<'a>,
    clocks: &'a ClockValues,
    weather: WeatherFacts,
    smelting: &'a dyn LootSmeltingSource,
    locations: &'a dyn LootLocationSource,
) -> LevelLootReads<'a> {
    LevelLootReads {
        level,
        clocks,
        weather,
        blocks: sources,
        biomes: sources,
        env: sources,
        storage: sources,
        scores: sources,
        smelting: Some(smelting),
        locations: Some(locations),
    }
}

pub struct NoStructures;

impl LootStructureSearch for NoStructures {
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

pub struct NoMaps;

impl LootMapSource for NoMaps {
    fn create(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
        Err(LootError::Effect(
            "map creation unavailable in common level context".into(),
        ))
    }
}

/// The effects of a level that searches no structures and creates no maps.
pub struct NoopLootEffects {
    pub structures: NoStructures,
    pub maps: NoMaps,
}

impl Default for NoopLootEffects {
    fn default() -> Self {
        Self {
            structures: NoStructures,
            maps: NoMaps,
        }
    }
}

pub fn noop_effects(effects: &mut NoopLootEffects) -> LevelLootEffects<'_> {
    LevelLootEffects {
        structures: &mut effects.structures,
        maps: &mut effects.maps,
    }
}

/// The stacks every dynamic entry of a roll offers, such as a decorated pot's sherds.
pub struct SliceDynamicDrops<'c, 'a> {
    pub items: &'c [ItemStack],
    pub caps: &'c ItemCaps<'a>,
}

impl LootDynamic<LootCandidate> for SliceDynamicDrops<'_, '_> {
    fn drops(&mut self, _name: &Identifier, out: &mut dyn FnMut(LootCandidate)) {
        for stack in self.items {
            out(self.caps.from_stack(stack.clone()));
        }
    }
}

struct NoEffects;

impl LootEffectsRead for NoEffects {
    fn effect(&self, _id: &Identifier) -> Option<EffectFacts> {
        None
    }
}

struct NoSlots;

impl LootSlotSource for NoSlots {
    fn stack(&self, _slot: i32) -> Option<&dyn LootStackAccess> {
        None
    }
}

/// An owned snapshot of a living entity's loot facts, such as the player whose click rolls an interaction drop.
#[derive(Clone, Debug)]
pub struct OwnedEntityFacts {
    pub row: EntityTypeRow,
    pub uuid: Uuid,
    pub pos: Vec3,
    pub flags: EntityFlagFacts,
    pub team: Option<String>,
}

impl OwnedEntityFacts {
    pub fn as_facts(&self) -> LootEntityFacts<'_> {
        LootEntityFacts {
            row: self.row,
            uuid: self.uuid,
            pos: self.pos,
            flags: self.flags,
            lazy: self,
        }
    }
}

impl LootEntityReads for OwnedEntityFacts {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts {
            living: true,
            ..EntityKindFacts::default()
        }
    }

    fn equipment(&self, _slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        None
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        &NoEffects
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
        &NoSlots
    }

    fn team(&self) -> Option<&str> {
        self.team.as_deref()
    }

    fn score(&self, _objective: &str) -> Option<i32> {
        None
    }
}

fn is_empty_stack(stack: &ItemStack) -> bool {
    stack.count == 0 || &*stack.item == "minecraft:air"
}

/// The random a container's loot drew from (`LootContext.Builder.create`), kept for the slot shuffle.
pub enum FillRandom {
    Seeded(SeededLootRandom),
    Sequence(Identifier),
    Level,
}

impl FillRandom {
    /// Runs `run` on the stream this roll drew from, so the placement continues it.
    pub fn with_stream<R>(
        self,
        level: &mut LevelRandom,
        sequences: &mut RandomSequences,
        world_seed: i64,
        run: impl FnOnce(&mut dyn RollRandom) -> R,
    ) -> R {
        match self {
            Self::Seeded(mut random) => run(&mut random),
            Self::Sequence(id) => {
                let mut pool = SequencePool::new(sequences, world_seed);
                run(pool.sequence(&id))
            }
            Self::Level => run(level),
        }
    }
}

/// `LootTable.getRandomItems` of a pending container table and the stream it drew from.
pub struct FillRoll {
    pub stacks: Vec<ItemStack>,
    pub random: FillRandom,
}

fn roll_on(
    generation: &LootGeneration,
    table: TableId,
    ops: LootOps<'_, ItemCaps<'_>>,
    stream: &mut dyn RollRandom,
) -> Result<Vec<ItemStack>, LootError> {
    let mut cx = LootCx { ops, stream };
    let rolled = eval::roll_raw(generation, table, &mut cx)?;
    let queried = generation.table_name(table).map(Identifier::as_str);
    Ok(eval::complete_root_for(rolled, &mut cx, queried)?.stacks)
}

/// `LootTable.fill`'s roll on the explicit seed, else the table's sequence, else the level random; None for a missing table.
pub fn roll_fill(
    generation: &LootGeneration,
    pending: &PendingContainerLoot,
    ops: LootOps<'_, ItemCaps<'_>>,
    level: &mut LevelRandom,
    sequences: &mut RandomSequences,
    world_seed: i64,
) -> Result<Option<FillRoll>, LootError> {
    let Some(table) = Identifier::parse(&pending.table_id())
        .ok()
        .and_then(|id| generation.table_id(&id))
    else {
        return Ok(None);
    };
    let mut random = match (
        pending.seed_value().filter(|seed| *seed != 0),
        generation.table(table).random_sequence(),
    ) {
        (Some(seed), _) => FillRandom::Seeded(SeededLootRandom::for_loot(LegacyRandom::new(seed))),
        (None, Some(sequence)) => FillRandom::Sequence(sequence.clone()),
        (None, None) => FillRandom::Level,
    };
    let stacks = match &mut random {
        FillRandom::Seeded(seeded) => roll_on(generation, table, ops, seeded)?,
        FillRandom::Sequence(id) => {
            let mut pool = SequencePool::new(sequences, world_seed);
            roll_on(generation, table, ops, pool.sequence(id))?
        }
        FillRandom::Level => roll_on(generation, table, ops, level)?,
    };
    Ok(Some(FillRoll { stacks, random }))
}

/// `Util.shuffle`.
fn shuffle<T>(list: &mut [T], random: &mut dyn RollRandom) -> Result<(), InvalidBound> {
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bound(i as i32)? as usize;
        list.swap(i - 1, j);
    }
    Ok(())
}

/// `Mth.nextInt`.
fn next_int(random: &mut dyn RollRandom, min: i32, max: i32) -> Result<i32, InvalidBound> {
    if min >= max {
        return Ok(min);
    }
    Ok(random.next_int_bound(max - min + 1)? + min)
}

/// `LootTable.shuffleAndSplitItems`.
fn shuffle_and_split(
    stacks: &mut Vec<ItemStack>,
    slots: usize,
    random: &mut dyn RollRandom,
) -> Result<(), InvalidBound> {
    let mut splittable = Vec::new();
    for stack in std::mem::take(stacks) {
        if is_empty_stack(&stack) {
            continue;
        }
        if stack.count > 1 {
            splittable.push(stack);
        } else {
            stacks.push(stack);
        }
    }
    while slots as i64 - stacks.len() as i64 - splittable.len() as i64 > 0 && !splittable.is_empty()
    {
        let index = next_int(random, 0, splittable.len() as i32 - 1)? as usize;
        let mut stack = splittable.remove(index);
        let split = (next_int(random, 1, (stack.count / 2) as i32)? as u32).min(stack.count);
        let mut copy = stack.clone();
        copy.count = split;
        stack.count -= split;
        if stack.count > 1 && random.next_boolean() {
            splittable.push(stack);
        } else {
            stacks.push(stack);
        }
        if copy.count > 1 && random.next_boolean() {
            splittable.push(copy);
        } else {
            stacks.push(copy);
        }
    }
    stacks.append(&mut splittable);
    shuffle(stacks, random)
}

/// `LootTable.fill`'s placement into the free slots on the stream the roll drew from.
pub fn place_fill(
    mut stacks: Vec<ItemStack>,
    slots: &mut [Option<ItemStack>],
    random: &mut dyn RollRandom,
) -> Result<(), LootError> {
    let mut available: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter_map(|(i, slot)| slot.is_none().then_some(i))
        .collect();
    shuffle(&mut available, random)?;
    shuffle_and_split(&mut stacks, available.len(), random)?;
    for stack in stacks {
        let Some(slot) = available.pop() else { break };
        slots[slot] = Some(stack);
    }
    Ok(())
}

pub(in crate::game) enum BlockRollKind {
    Break,
    Interact,
}

/// One block table roll: the table id, the block and what the roll was given beyond it.
pub(in crate::game) struct BlockTableRoll<'r> {
    pub table: &'r str,
    pub pos: BlockPos,
    pub state: BlockStateId,
    pub kind: BlockRollKind,
    pub roll: BlockLootRoll<'r>,
    pub source: Option<&'r BlockSource>,
    pub entity: Option<EntityRef>,
}

/// Answers a block roll's tool-level reads through `enchanted_block_loot`; the attacker's level stands.
struct BlockLevels<'l, 'w, 'r> {
    level: &'l super::GameLevel<'w>,
    pos: BlockPos,
    state: BlockStateId,
    tool: Option<&'r ItemStack>,
    entity: Option<EntityRef>,
}

impl LootLevels for BlockLevels<'_, '_, '_> {
    fn level(&mut self, read: LevelRead<'_>) -> i32 {
        match read {
            LevelRead::Attacker { level, .. } => level,
            LevelRead::Tool { enchantment, level } => {
                let mut asked = level.max(0) as u32;
                self.level
                    .native_enchanted_block_loot(EnchantedBlockLootCall {
                        dimension: self.level.dimension,
                        pos: self.pos,
                        state: self.state,
                        tool: self.tool,
                        enchantment,
                        level: &mut asked,
                        entity: self.entity,
                    });
                asked.min(i32::MAX as u32) as i32
            }
        }
    }
}

impl super::GameLevel<'_> {
    pub(in crate::game) fn lend_level_random(&mut self) -> OwnedLoan<LevelRandom, RandomField> {
        self.world
            .random
            .lend()
            .expect("the level random is not lent when a loot roll starts")
    }

    pub(in crate::game) fn settle_level_random(
        &mut self,
        loan: OwnedLoan<LevelRandom, RandomField>,
    ) {
        self.world
            .random
            .settle(loan)
            .expect("the level random settles into the level it was lent from");
    }

    fn level_identifier(&self) -> Identifier {
        Identifier::parse(self.location.dimension).expect("a level's dimension is an identifier")
    }

    /// `Block.dropResources` or `dropFromBlockInteractLootTable`: the table rolled from its sequence, else the level random.
    pub(in crate::game) fn roll_block_table(
        &mut self,
        request: BlockTableRoll<'_>,
    ) -> Result<Vec<ItemStack>, LootError> {
        let BlockTableRoll {
            table,
            pos,
            state,
            kind,
            roll,
            source,
            entity,
        } = request;
        let Some(tags) = self.tag_generation else {
            return Ok(Vec::new());
        };
        let (items, registry) = (self.items, self.registry);
        let generation = items.loot_generation();
        let Some(table) = Identifier::parse(table)
            .ok()
            .and_then(|id| generation.table_id(&id))
        else {
            return Ok(Vec::new());
        };
        let entity_nbt = source.and_then(|source| match &source.nbt {
            Tag::Compound(compound) => Some(OwnedNbt(compound.clone())),
            _ => None,
        });
        let block = state_block_facts(
            registry,
            tags,
            state,
            entity_nbt.as_ref().map(|nbt| nbt as &dyn LootNbtRead),
        );
        let empty = ItemStack::new("minecraft:air", 0);
        let tool = match kind {
            BlockRollKind::Break => Some(roll.held.unwrap_or(&empty)),
            BlockRollKind::Interact => roll.held,
        };
        let mut loan = self.lend_level_random();
        let mut lent = eval::table_sequence(generation, table).map(|sequence| {
            let random = self.rand_sequences.lend(sequence.as_str(), self.seed);
            (sequence.as_str().to_owned(), random)
        });
        let asking = self.native_authoritative
            && matches!(kind, BlockRollKind::Break)
            && mod_api::__private::listened(mod_api::HookId::EnchantedBlockLoot);
        let clocks = self.clocks.loot_values();
        let rolled = {
            let level_id = self.level_identifier();
            let registries = ItemRegistries::bind(tags);
            let caps = match self.loot.as_deref() {
                Some(loot) => root_caps(items, &registries, loot),
                None => ItemCaps::new(items, &registries),
            };
            let sources = WorldLootSources::new(
                &*self.world,
                registry,
                self.biomes,
                self.biome_zoom,
                &self.loot_storage,
                None,
                tags,
            );
            let locations = level_location!(self);
            let smelting = RecipeSmelting {
                recipes: self.recipes,
                context: self.loop_context,
            };
            let reads = level_reads(
                &sources,
                LevelFacts {
                    id: &level_id,
                    game_time: self.game_time,
                    day_time: self.day_time,
                },
                &clocks,
                WeatherFacts {
                    raining: self.raining,
                    thundering: self.thundering,
                },
                &smelting,
                &locations,
            );
            let interacting = match kind {
                BlockRollKind::Interact => {
                    self.interacting.as_ref().map(OwnedEntityFacts::as_facts)
                }
                BlockRollKind::Break => None,
            };
            let set = [
                (true, LootParam::Origin),
                (block.is_some(), LootParam::BlockState),
                (entity_nbt.is_some(), LootParam::BlockEntity),
                (tool.is_some(), LootParam::Tool),
                (roll.explosion.is_some(), LootParam::ExplosionRadius),
                (interacting.is_some(), LootParam::InteractingEntity),
            ]
            .into_iter()
            .filter(|(present, _)| *present)
            .fold(ParamSet::default(), |set, (_, param)| set.with(param));
            let facts = LootFacts {
                set,
                origin: Some(Vec3::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                )),
                this: None,
                interacting,
                target: None,
                attacker: None,
                direct_attacker: None,
                last_damage_player: None,
                damage: None,
                tool: tool.map(|tool| tool as &dyn LootToolAccess),
                tool_extra: tool.map(|tool| tool as &dyn LootAbilityTool),
                explosion_radius: roll.explosion,
                block,
                enchantment_level: None,
                enchantment_active: None,
                container: None,
                luck: 0.0,
            };
            let mut dynamic = SliceDynamicDrops {
                items: roll.dynamic,
                caps: &caps,
            };
            let mut effects = NoopLootEffects::default();
            let mut effects = noop_effects(&mut effects);
            let stream: &mut dyn RollRandom = match lent.as_mut() {
                Some((_, random)) => random,
                None => loan.get_mut(),
            };
            let ops = LootOps {
                facts: &facts,
                reads: &reads,
                items: &caps,
                dynamic: Some(&mut dynamic),
                effects: &mut effects,
            };
            if asking {
                let mut levels = BlockLevels {
                    level: &*self,
                    pos,
                    state,
                    tool: roll.held,
                    entity,
                };
                eval::roll_root_asking(
                    generation,
                    table,
                    LootStreams::Given(stream),
                    ops,
                    &mut levels,
                )
            } else {
                eval::roll_root(generation, table, LootStreams::Given(stream), ops)
            }
        };
        if let Some((sequence, random)) = lent {
            self.rand_sequences.give_back(sequence, random);
        }
        self.settle_level_random(loan);
        let mut stacks = rolled?.stacks;
        if !roll.keep_empty {
            stacks.retain(|stack| !is_empty_stack(stack));
        }
        Ok(stacks)
    }

    /// The roll of `pending` at `origin` on its own stream, the level random lent only while it runs.
    fn roll_container(
        &mut self,
        loot: &LootData,
        pending: &PendingContainerLoot,
        origin: Option<[f64; 3]>,
    ) -> Result<Option<FillRoll>, LootError> {
        let Some(tags) = self.tag_generation else {
            return Ok(None);
        };
        let (items, registry) = (self.items, self.registry);
        let mut loan = self.lend_level_random();
        let clocks = self.clocks.loot_values();
        let rolled = {
            let level_id = self.level_identifier();
            let registries = ItemRegistries::bind(tags);
            let caps = root_caps(items, &registries, loot);
            let sources = WorldLootSources::new(
                &*self.world,
                registry,
                self.biomes,
                self.biome_zoom,
                &self.loot_storage,
                None,
                tags,
            );
            let locations = level_location!(self);
            let smelting = RecipeSmelting {
                recipes: self.recipes,
                context: self.loop_context,
            };
            let reads = level_reads(
                &sources,
                LevelFacts {
                    id: &level_id,
                    game_time: self.game_time,
                    day_time: self.day_time,
                },
                &clocks,
                WeatherFacts {
                    raining: self.raining,
                    thundering: self.thundering,
                },
                &smelting,
                &locations,
            );
            let facts = LootFacts {
                set: if origin.is_some() {
                    ParamSet::default().with(LootParam::Origin)
                } else {
                    ParamSet::default()
                },
                origin: origin.map(|[x, y, z]| Vec3::new(x, y, z)),
                this: None,
                interacting: None,
                target: None,
                attacker: None,
                direct_attacker: None,
                last_damage_player: None,
                damage: None,
                tool: None,
                tool_extra: None,
                explosion_radius: None,
                block: None,
                enchantment_level: None,
                enchantment_active: None,
                container: None,
                luck: 0.0,
            };
            let mut effects = NoopLootEffects::default();
            let mut effects = noop_effects(&mut effects);
            roll_fill(
                loot.generation(),
                pending,
                LootOps {
                    facts: &facts,
                    reads: &reads,
                    items: &caps,
                    dynamic: None,
                    effects: &mut effects,
                },
                loan.get_mut(),
                &mut *self.rand_sequences,
                self.seed,
            )
        };
        self.settle_level_random(loan);
        rolled
    }

    /// Places `stacks` on the stream `random` names, the level random lent only while it runs.
    fn place_container(
        &mut self,
        random: FillRandom,
        stacks: Vec<ItemStack>,
        slots: &mut [Option<ItemStack>],
    ) {
        let mut loan = self.lend_level_random();
        let placed = random.with_stream(
            loan.get_mut(),
            &mut *self.rand_sequences,
            self.seed,
            |stream| place_fill(stacks, slots, stream),
        );
        self.settle_level_random(loan);
        if let Err(error) = placed {
            log::error!("container loot placement: {error}");
        }
    }

    /// `LootTable.fill` of `pending` into the free `slots`; false with no loot data.
    fn fill_slots(
        &mut self,
        pending: &PendingContainerLoot,
        target: LootTarget,
        origin: [f64; 3],
        slots: &mut [Option<ItemStack>],
        player: Option<mod_api::PlayerRef>,
    ) -> bool {
        let Some(loot) = self.loot.clone() else {
            return false;
        };
        let table = pending.table_id();
        match self.roll_container(&loot, pending, Some(origin)) {
            Ok(Some(FillRoll { mut stacks, random })) => {
                self.container_fill_hook(&table, target, origin, player, &mut stacks);
                self.place_container(random, stacks, slots);
            }
            Ok(None) => {}
            Err(error) => log::error!("container loot {table}: {error}"),
        }
        true
    }

    /// `DecoratedPotBlockEntity.unpackLootTable` of a pot still backed by its saved compound: the roll fills its `item`.
    pub(in crate::game) fn unpack_saved_pot_loot(&mut self, tag: &mut Tag) {
        let Some(pending) = PendingContainerLoot::from_tag(tag) else {
            return;
        };
        if let Tag::Compound(map) = tag {
            map.remove_str("LootTable");
            map.remove_str("LootTableSeed");
            map.remove_str("item");
        }
        let Some(loot) = self.loot.clone() else {
            return;
        };
        let mut slots = [None];
        match self.roll_container(&loot, &pending, None) {
            Ok(Some(FillRoll { stacks, random })) => {
                self.place_container(random, stacks, &mut slots);
            }
            Ok(None) => {}
            Err(error) => log::error!("pot loot {}: {error}", pending.table_id()),
        }
        let [stack] = slots;
        if let (Some(stack), Tag::Compound(map)) = (stack, tag) {
            map.insert(
                "item".into(),
                sunrise_sim::save::item_to_nbt(&stack, self.items),
            );
        }
    }

    /// Null-player accesses inside world behavior (comparator, destruction).
    pub(in crate::game) fn unpack_loot(
        &mut self,
        target: LootTarget,
        player: Option<mod_api::PlayerRef>,
    ) {
        debug_assert!(player.is_none());
        if let LootTarget::Cart(id) = target {
            // `ContainerEntity.unpackChestVehicleLootTable` unpacks only with a server.
            let crate::game::LevelEntities::Server(store) = self.store else {
                return;
            };
            let Some(cart_key) = crate::game::commands_common::entity_key_of(store, id) else {
                return;
            };
            let Some(pending) = self
                .bodies
                .carts
                .get_mut(cart_key)
                .and_then(|cart| cart.loot.take())
            else {
                return;
            };
            if self.loot.is_none() {
                return;
            }
            let Some(p) = store.base(cart_key).map(|base| base.position()) else {
                return;
            };
            let key = (
                i32::MAX - 15,
                sunrise_sim::lan::menu::VEHICLE_KEY_Y,
                id as i32,
            );
            let mut slots = self
                .bodies
                .carts
                .get(cart_key)
                .map_or_else(Vec::new, |cart| cart.items.clone());
            if let Some(BlockEntity::Chest(open)) = self.world.block_entities.get(&key) {
                slots.clone_from(open);
            }
            if slots.iter().any(Option::is_some) {
                if let Some(cart) = self.bodies.carts.get_mut(cart_key) {
                    cart.items = slots;
                }
                return;
            }
            self.fill_slots(&pending, target, [p.x, p.y, p.z], &mut slots, player);
            if let Some(BlockEntity::Chest(open)) = self.world.block_entities.get_mut(&key) {
                open.clone_from(&slots);
            }
            if let Some(cart) = self.bodies.carts.get_mut(cart_key) {
                cart.items = slots;
            }
            return;
        }
        let LootTarget::Block(key) = target else {
            unreachable!("level inventory access")
        };
        let Some(pending) = take_block_pending(self.world, key) else {
            return;
        };
        let Some(entity) = self.world.block_entities.get(&key) else {
            return;
        };
        if mixed_state_dropped(entity) {
            return;
        }
        let mut slots = entity.slots().to_vec();
        if !self.fill_block_slots(key, &pending, &mut slots, player) {
            return;
        }
        if let Some(entity) = self.world.block_entities.get_mut(&key) {
            entity.replace_slots(&slots);
        }
    }

    /// `unpack_loot` of a block entity taken out of its cell: the roll it still owed fills its own slots.
    pub(in crate::game) fn unpack_removed_loot(
        &mut self,
        key: (i32, i32, i32),
        removed: &mut crate::game::transactions::RemovedRow,
    ) {
        let Some(pending) = removed.pending_loot.take() else {
            return;
        };
        if mixed_state_dropped(&removed.row) {
            return;
        }
        let mut slots = removed.row.slots().to_vec();
        if self.fill_block_slots(key, &pending, &mut slots, None) {
            removed.row.replace_slots(&slots);
        }
    }

    /// `LootTable.fill` of `pending` into the free `slots` of the container at `key`; false with no loot data.
    fn fill_block_slots(
        &mut self,
        key: (i32, i32, i32),
        pending: &PendingContainerLoot,
        slots: &mut [Option<ItemStack>],
        player: Option<mod_api::PlayerRef>,
    ) -> bool {
        let origin = [key.0, key.1, key.2].map(|c| f64::from(c) + 0.5);
        self.fill_slots(pending, LootTarget::Block(key), origin, slots, player)
    }
}

impl super::GameLevel<'_> {
    /// Detector rails prioritize command carts, then read the first container.
    pub(in crate::game) fn detector_rail_signal(
        &mut self,
        pos: sunrise_core::position::BlockPos,
        powered: bool,
    ) -> i32 {
        use sunrise_core::geometry::{Aabb, Vec3};
        if !powered {
            return 0;
        }
        let (x, y, z) = (pos.x as f64, pos.y as f64, pos.z as f64);
        let area = Aabb::new(
            Vec3::new(x + 0.2, y, z + 0.2),
            Vec3::new(x + 0.8, y + 0.8, z + 0.8),
        );
        let mut container = None;
        let carts = self
            .bodies
            .carts
            .iter()
            .filter(|(key, _)| self.store.base(*key).is_some());
        for ((lo, hi), (key, cart)) in self.cart_boxes.iter().zip(carts) {
            if !area.intersects(Aabb::new(
                Vec3::new(lo[0], lo[1], lo[2]),
                Vec3::new(hi[0], hi[1], hi[2]),
            )) {
                continue;
            }
            match cart.kind {
                super::minecarts::CartKind::CommandBlock => return cart.command.success_count,
                super::minecarts::CartKind::Chest | super::minecarts::CartKind::Hopper
                    if container.is_none() =>
                {
                    container = Some(key)
                }
                _ => {}
            }
        }
        let Some(cart_key) = container else { return 0 };
        let Some(id) = self.store.base(cart_key).map(|base| base.id.get()) else {
            return 0;
        };
        self.unpack_loot(LootTarget::Cart(id), None);
        let Some(cart) = self.bodies.carts.get(cart_key) else {
            return 0;
        };
        let key = (
            i32::MAX - 15,
            sunrise_sim::lan::menu::VEHICLE_KEY_Y,
            id as i32,
        );
        let slots = match self.world.block_entities.get(&key) {
            Some(BlockEntity::Chest(open)) => open,
            _ => &cart.items,
        };
        super::minecarts::Minecart::container_signal(slots, self.items)
    }
}
