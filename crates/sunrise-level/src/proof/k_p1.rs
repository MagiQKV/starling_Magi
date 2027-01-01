//! PR-1 production check: the whole K-P1 loot stack over the real item, sequence, level-read and effect capabilities.
use crate::loot_caps::{
    LevelLootEffects, LevelLootReads, LootBiomeSource, LootBlockSource, LootEnvSource,
    LootMapSource, LootScoreSource, LootStorageSource, LootStructureSearch,
};
use serde_json::{Value, json};
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, identifier::Identifier, position::BlockPos};
use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
use sunrise_items::LootCandidate;
use sunrise_items::items::{ItemStack, Items};
use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
use sunrise_world::enchant_values::{process, select_enchantment};
use sunrise_world::loot::LootStackEditAccess;
use sunrise_world::loot::access::{
    BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, ClockValuesMismatch, EnvAttr,
    EnvValue, HolderSetRef, LevelFacts, LootBlockDefinition, LootCx, LootDynamic, LootError,
    LootFacts, LootItems, LootNbtRead, LootOps, LootParam, LootRegisteredCondition,
    LootRegisteredFunction, LootStreams, MapId, MapSpec, ParamSet, RegisteredCall, WeatherFacts,
};
use sunrise_world::loot::bind::{
    BindError, DecodedRule, GenerationSources, LootGeneration, LootRegistry, NamedFamily,
    NamedValues,
};
use sunrise_world::loot::eval::{LootRoot, apply_function};
use sunrise_world::loot::kinds::{EnchantmentTarget, RegistryKind};
use sunrise_world::loot::providers::{
    eval_cooking_fuel, eval_float, eval_int, eval_level_value, eval_value_effect,
};
use sunrise_world::loot::roll_random::RollRandom;
use sunrise_world::loot::schema::ValueEffectBody;
use sunrise_world::loot::tree::EnchantmentValueComponent;
use sunrise_world::loot::visit::VisitStack;
use sunrise_world::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};

const ITEM_IDS: [&str; 2] = ["minecraft:stick", "minecraft:stone"];
const BLOCK_IDS: [&str; 2] = ["minecraft:acacia_slab", "minecraft:wheat"];
const STICK: ItemRow = ItemRow(0);
const STONE: ItemRow = ItemRow(1);
const SLAB: BlockRow = BlockRow(0);
/// `SlabType` serialized names in ordinal order.
const SLAB_TYPES: [&str; 3] = ["top", "bottom", "double"];

#[derive(Debug)]
pub enum ProofError {
    Id(String),
    Bind(BindError),
    Loot(LootError),
    Clocks(ClockValuesMismatch),
    Missing(&'static str),
}

impl From<BindError> for ProofError {
    fn from(error: BindError) -> Self {
        Self::Bind(error)
    }
}

impl From<LootError> for ProofError {
    fn from(error: LootError) -> Self {
        Self::Loot(error)
    }
}

impl From<ClockValuesMismatch> for ProofError {
    fn from(error: ClockValuesMismatch) -> Self {
        Self::Clocks(error)
    }
}

fn id(text: &str) -> Result<Identifier, ProofError> {
    Identifier::parse(text).map_err(|error| ProofError::Id(error.to_string()))
}

/// Item rows in `ITEM_IDS` order and block rows in `BLOCK_IDS` order.
struct RegistryOrder;

impl RegistryRows for RegistryOrder {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        let ids: &[&str] = match registry {
            RowRegistry::ITEM => &ITEM_IDS,
            RowRegistry::BLOCK => &BLOCK_IDS,
            _ => return None,
        };
        ids.iter()
            .position(|name| *name == id.as_str())
            .and_then(|row| u32::try_from(row).ok())
    }

    fn has_tag(&self, _registry: RowRegistry, _tag: &Identifier, _row: u32) -> bool {
        false
    }
}

/// Doubles the stack's count: a registered function editing the candidate it is lent.
struct DoubleCount;

impl LootRegisteredFunction for DoubleCount {
    fn apply(
        &self,
        _call: RegisteredCall<'_>,
        stack: &mut dyn LootStackEditAccess,
    ) -> Result<(), LootError> {
        let count = stack.count();
        stack.set_count(count * 2);
        Ok(())
    }
}

/// Holds with a block present and a `next_boolean` draw from the roll's own stream.
struct BlockCoin;

impl LootRegisteredCondition for BlockCoin {
    fn test(&self, call: RegisteredCall<'_>) -> Result<bool, LootError> {
        Ok(call.facts.block.is_some() && call.stream.next_boolean())
    }
}

/// The proof's mod codec table: `proof:double` and `proof:block_coin`.
struct ProofRules;

impl LootRegistry for ProofRules {
    fn contains(&self, kind: &str, function: bool) -> bool {
        match kind {
            "proof:double" => function,
            "proof:block_coin" => !function,
            _ => false,
        }
    }

    fn conditional(&self, _kind: &str) -> bool {
        true
    }

    fn decode_function(
        &self,
        _kind: &str,
        _data: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredFunction>, String> {
        Ok(DecodedRule {
            rule: Arc::new(DoubleCount),
            referenced_params: Vec::new(),
        })
    }

    fn decode_condition(
        &self,
        _kind: &str,
        _data: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredCondition>, String> {
        Ok(DecodedRule {
            rule: Arc::new(BlockCoin),
            referenced_params: vec![LootParam::BlockState.id().to_owned()],
        })
    }
}

struct ProofSources<'g> {
    rows: &'g TagGeneration,
    tags: &'g TagSources,
}

impl GenerationSources for ProofSources<'_> {
    fn rows(&self) -> &dyn RegistryRows {
        self.rows
    }

    fn has_entry(&self, _registry: RegistryKind, _id: &Identifier) -> bool {
        false
    }

    fn has_tag(&self, _registry: RegistryKind, _tag: &Identifier) -> bool {
        false
    }

    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool {
        self.tags
            .registry(registry)
            .is_some_and(|source| source.tags.iter().any(|(name, _)| name == tag))
    }

    fn has_param_set(&self, id: &Identifier) -> bool {
        matches!(id.as_str(), "minecraft:chest" | "minecraft:block")
    }

    fn registered(&self) -> Option<&dyn LootRegistry> {
        Some(&ProofRules)
    }
}

/// One bound data generation: its tag rows, the item ids those rows name and the loot tree.
pub struct Bound {
    tags: TagGeneration,
    loot: LootGeneration,
}

fn chest_table() -> Value {
    json!({
        "type": "minecraft:chest",
        "random_sequence": "proof:named",
        "pools": [{
            "rolls": {"type": "minecraft:uniform", "min": 1, "max": 3},
            "entries": [
                {
                    "type": "minecraft:item",
                    "name": "minecraft:stick",
                    "weight": 3,
                    "modifier": {
                        "type": "minecraft:set_count",
                        "count": {"type": "minecraft:uniform", "min": 1, "max": 70}
                    }
                },
                {"type": "minecraft:dynamic", "name": "minecraft:contents", "weight": 1}
            ]
        }]
    })
}

/// A uniform roll provider whose span wraps the `i32` bound negative.
fn negative_table() -> Value {
    json!({
        "pools": [{
            "rolls": {"type": "minecraft:uniform", "min": -1_073_741_824, "max": 1_073_741_824},
            "entries": [
                {"type": "minecraft:item", "name": "minecraft:stick"}
            ]
        }]
    })
}

/// The stock slab shape: two items from a double slab, by `match_block` on its `type` property.
fn slab_table() -> Value {
    json!({
        "type": "minecraft:block",
        "random_sequence": "proof:slab",
        "pools": [{
            "rolls": 1,
            "entries": [{
                "type": "minecraft:item",
                "name": "minecraft:stick",
                "modifier": [
                    {
                        "type": "minecraft:set_count",
                        "count": 2,
                        "condition": {
                            "type": "minecraft:match_block",
                            "blocks": "minecraft:acacia_slab",
                            "state": {"type": "double"}
                        }
                    },
                    {"type": "minecraft:explosion_decay"}
                ]
            }]
        }]
    })
}

/// A crop tag with a ranged age; `max` is the 0..=7 property's bound or one past it.
fn crop_table(max: &str) -> Value {
    json!({
        "pools": [{
            "rolls": 1,
            "condition": {
                "type": "minecraft:match_block",
                "blocks": "#proof:crops",
                "state": {"age": {"min": "3", "max": max}}
            },
            "entries": [{"type": "minecraft:item", "name": "minecraft:stone"}]
        }]
    })
}

/// A registered condition gates the pool, and a registered function doubles a count of 3.
fn registered_table() -> Value {
    json!({
        "pools": [{
            "rolls": 1,
            "condition": {"type": "proof:block_coin"},
            "entries": [{
                "type": "minecraft:item",
                "name": "minecraft:stick",
                "modifier": [
                    {"type": "minecraft:set_count", "count": 3},
                    {"type": "proof:double"}
                ]
            }]
        }]
    })
}

fn sharp_effects() -> Value {
    json!({
        "minecraft:damage": [
            {"effect": {
                "type": "minecraft:add",
                "value": {"type": "minecraft:linear", "base": 1.0, "per_level_above_first": 0.5}
            }},
            {"effect": {"type": "minecraft:remove_binomial", "chance": 0.5}}
        ]
    })
}

fn ids(names: &[&str]) -> Result<Vec<Identifier>, ProofError> {
    names.iter().map(|name| id(name)).collect()
}

/// Binds the proof's tables, modifier, providers, cooking fuel and enchantment effects.
pub fn bind() -> Result<Bound, ProofError> {
    let item_ids = ids(&ITEM_IDS)?;
    let sources = TagSources {
        item: RegistrySource {
            ids: item_ids.clone(),
            tags: Vec::new(),
        },
        block: RegistrySource {
            ids: ids(&BLOCK_IDS)?,
            tags: vec![(id("proof:crops")?, ids(&["minecraft:wheat"])?)],
        },
        ..TagSources::default()
    };
    let tags = TagGeneration::bind(&RegistryOrder, &sources);
    let mut named = NamedValues::default();
    named.insert(NamedFamily::Table, &id("proof:chest")?, chest_table());
    named.insert(NamedFamily::Table, &id("proof:negative")?, negative_table());
    named.insert(NamedFamily::Table, &id("proof:slab")?, slab_table());
    named.insert(NamedFamily::Table, &id("proof:crop")?, crop_table("7"));
    named.insert(NamedFamily::Table, &id("proof:crop_wide")?, crop_table("8"));
    named.insert(
        NamedFamily::Table,
        &id("proof:registered")?,
        registered_table(),
    );
    named.insert(
        NamedFamily::Modifier,
        &id("proof:bump")?,
        json!({"type": "minecraft:set_count", "count": 2, "add": true}),
    );
    named.insert(
        NamedFamily::IntProvider,
        &id("proof:burn")?,
        json!({"type": "minecraft:uniform", "min": 100, "max": 200}),
    );
    named.insert(
        NamedFamily::FloatProvider,
        &id("proof:chance")?,
        json!({"type": "minecraft:uniform", "min": 0.0, "max": 1.0}),
    );
    named.insert(
        NamedFamily::CookingFuel,
        &id("proof:fuel")?,
        json!({"burn_time": "proof:burn", "speed_multiplier": 1.25}),
    );
    named.insert_enchantment_effects(&id("proof:sharp")?, sharp_effects());
    let loot = LootGeneration::bind(
        &named,
        &ProofSources {
            rows: &tags,
            tags: &sources,
        },
    )?;
    Ok(Bound { tags, loot })
}

/// A slab's or a crop's `StateDefinition`.
pub struct ProofBlock {
    id: Identifier,
}

impl ProofBlock {
    pub fn new(block: BlockRow) -> Result<Self, ProofError> {
        let name = BLOCK_IDS
            .get(block.0 as usize)
            .ok_or(ProofError::Missing("block row"))?;
        Ok(Self { id: id(name)? })
    }
}

impl LootBlockDefinition for ProofBlock {
    fn id(&self) -> &Identifier {
        &self.id
    }

    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>> {
        match (self.id.as_str(), name) {
            ("minecraft:acacia_slab", "type") => Some(BlockPropertyKind::Enum {
                values: &SLAB_TYPES,
            }),
            ("minecraft:acacia_slab", "waterlogged") => Some(BlockPropertyKind::Boolean),
            ("minecraft:wheat", "age") => Some(BlockPropertyKind::Integer { min: 0, max: 7 }),
            _ => None,
        }
    }
}

struct ProofWorld {
    slab: ProofBlock,
}

impl LootBlockSource for ProofWorld {
    fn block(&self, _at: BlockPos) -> BlockFacts<'_> {
        BlockFacts {
            block: SLAB,
            properties: &[("type", "bottom"), ("waterlogged", "false")],
            definition: &self.slab,
            entity: None,
        }
    }
}

impl LootBiomeSource for ProofWorld {
    fn biome_in(&self, _at: BlockPos, _set: HolderSetRef) -> bool {
        false
    }
}

impl LootEnvSource for ProofWorld {
    fn env(&self, _attr: EnvAttr, _at: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }
}

impl LootStorageSource for ProofWorld {
    fn storage(&self, _id: &Identifier) -> Option<&dyn LootNbtRead> {
        None
    }
}

impl LootScoreSource for ProofWorld {
    fn score(&self, _holder: &str, _objective: &str) -> Option<i32> {
        None
    }
}

struct ProofStructures;

impl LootStructureSearch for ProofStructures {
    fn nearest(
        &mut self,
        _tag: HolderSetRef,
        from: BlockPos,
        _radius: i32,
        _skip_known: bool,
    ) -> Option<BlockPos> {
        Some(from)
    }
}

struct ProofMaps;

impl LootMapSource for ProofMaps {
    fn create(&mut self, _spec: MapSpec) -> Result<MapId, LootError> {
        Ok(MapId(0))
    }
}

/// Every dynamic entry drops one stone stack of 40.
struct ProofDynamic<'c, 'a> {
    caps: &'c ItemCaps<'a>,
}

impl LootDynamic<LootCandidate> for ProofDynamic<'_, '_> {
    fn drops(&mut self, _name: &Identifier, out: &mut dyn FnMut(LootCandidate)) {
        out(self.caps.candidate(STONE, 40));
    }
}

/// Builds every operand over the real capability types, with `block` as `BLOCK_STATE`, and runs `run` on them.
fn with_ops<R>(
    items: &Items,
    bound: &Bound,
    block: Option<BlockFacts<'_>>,
    run: impl FnOnce(LootOps<'_, ItemCaps<'_>>) -> Result<R, ProofError>,
) -> Result<R, ProofError> {
    let registries = ItemRegistries::bind(&bound.tags);
    let caps = ItemCaps::new(items, &registries);
    let layout = ClockLayout::builtin();
    let totals: Arc<[i64]> = layout.ids().map(|_| 24_000).collect();
    let clocks = ClockValues::new(layout, totals)?;
    let world = ProofWorld {
        slab: ProofBlock::new(SLAB)?,
    };
    let level = id("proof:level")?;
    let reads = LevelLootReads {
        level: LevelFacts {
            id: &level,
            game_time: 0,
            day_time: 0,
        },
        clocks: &clocks,
        weather: WeatherFacts::default(),
        blocks: &world,
        biomes: &world,
        env: &world,
        storage: &world,
        scores: &world,
        smelting: None,
        locations: None,
    };
    let set = match block {
        Some(_) => ParamSet::default().with(LootParam::BlockState),
        None => ParamSet::default(),
    };
    let facts = LootFacts {
        set,
        origin: None,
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
        block,
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: 0.0,
    };
    let mut structures = ProofStructures;
    let mut maps = ProofMaps;
    let mut effects = LevelLootEffects {
        structures: &mut structures,
        maps: &mut maps,
    };
    let mut dynamic = ProofDynamic { caps: &caps };
    run(LootOps {
        facts: &facts,
        reads: &reads,
        items: &caps,
        dynamic: Some(&mut dynamic),
        effects: &mut effects,
    })
}

/// `LootTable.getRandomItems` through the world-owned root entry: stream selection, raw roll and completion.
pub fn roll_root(
    items: &Items,
    bound: &Bound,
    table: &str,
    streams: LootStreams<'_>,
    block: Option<BlockFacts<'_>>,
) -> Result<Vec<ItemStack>, ProofError> {
    let table_id = bound
        .loot
        .table_id(&id(table)?)
        .ok_or(ProofError::Missing("table"))?;
    with_ops(items, bound, block, |ops| {
        let LootRoot { stacks, refusals } =
            sunrise_world::loot::eval::roll_root(&bound.loot, table_id, streams, ops)?;
        match refusals.first() {
            Some(_) => Err(ProofError::Missing("an installed root modifier refused")),
            None => Ok(stacks),
        }
    })
}

#[derive(Debug)]
pub struct ValueReport {
    pub int: i32,
    pub float: f32,
    pub fuel: i32,
    pub level: f32,
    pub effect: f32,
    pub processed: f32,
    pub picks: Vec<i32>,
    pub modified: i32,
    pub structure_found: bool,
    pub overworld_clock: Option<i64>,
}

/// Providers, level values, value effects, cooking fuel, enchantment selection and a bound modifier on one stream.
pub fn run_values(
    items: &Items,
    bound: &Bound,
    stream: &mut dyn RollRandom,
) -> Result<ValueReport, ProofError> {
    let loot = &bound.loot;
    with_ops(items, bound, None, |ops| {
        let cx = &mut LootCx { ops, stream };
        let mut visit = VisitStack::default();
        let int_id = loot
            .int_provider_id(&id("proof:burn")?)
            .ok_or(ProofError::Missing("int provider"))?;
        let int = eval_int(loot, int_id, cx, &mut visit)?;
        let float_id = loot
            .float_provider_id(&id("proof:chance")?)
            .ok_or(ProofError::Missing("float provider"))?;
        let float = eval_float(loot, float_id, cx, &mut visit)?;
        let fuel_id = loot
            .cooking_fuel_id(&id("proof:fuel")?)
            .ok_or(ProofError::Missing("cooking fuel"))?;
        let fuel = eval_cooking_fuel(loot, fuel_id, cx, &mut visit)?;
        let effects = loot
            .enchantment_effects(&id("proof:sharp")?)
            .ok_or(ProofError::Missing("enchantment effects"))?;
        let component = effects
            .component(&id("minecraft:damage")?)
            .ok_or(ProofError::Missing("damage component"))?;
        let EnchantmentValueComponent::Conditional(entries) = component else {
            return Err(ProofError::Missing("conditional damage component"));
        };
        let effect_id = entries
            .first()
            .map(|entry| entry.effect)
            .ok_or(ProofError::Missing("damage effect"))?;
        let ValueEffectBody::Add { value } = loot.value_effect(effect_id) else {
            return Err(ProofError::Missing("add effect"));
        };
        let level = eval_level_value(loot, *value, 3, cx, &mut visit)?;
        let effect = eval_value_effect(loot, effect_id, 3, 1.0, cx, &mut visit)?;
        let processed = process(
            loot,
            component,
            EnchantmentTarget::Attacker,
            3,
            1.0,
            cx,
            None,
            &mut visit,
        )?;
        let picks = select_enchantment(
            &mut *cx.stream,
            10,
            15,
            |_cost| vec![(1_i32, 10_u32), (2, 5), (3, 1)],
            |last, next| last != next,
        )?;
        let modifier = loot
            .modifier_id(&id("proof:bump")?)
            .ok_or(ProofError::Missing("modifier"))?;
        let candidate = cx.ops.items.candidate(STICK, 5);
        let mut candidate = apply_function(loot, modifier, candidate, cx, &mut visit)?;
        let modified = cx.ops.items.edit(&mut candidate).count();
        let structure_found = cx
            .ops
            .effects
            .nearest_structure(HolderSetRef(0), BlockPos::new(0, 64, 0), 16, true)
            .is_some();
        let overworld_clock = cx.ops.reads.clocks().total_by_name("minecraft:overworld");
        Ok(ValueReport {
            int,
            float,
            fuel,
            level,
            effect,
            processed,
            picks,
            modified,
            structure_found,
            overworld_clock,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use sunrise_core::random::{LegacyRandom, RandomSource};
    use sunrise_items::loot_caps::SequencePool;
    use sunrise_items::random_sequences::RandomSequences;
    use sunrise_world::loot::roll_random::InvalidBound;

    const WHEAT: BlockRow = BlockRow(1);

    fn items() -> Items {
        Items::for_tests(HashMap::new())
    }

    fn counts(stacks: &[ItemStack]) -> u32 {
        stacks.iter().map(|stack| stack.count).sum()
    }

    fn block<'a>(
        row: BlockRow,
        properties: &'a [(&'a str, &'a str)],
        definition: &'a ProofBlock,
    ) -> BlockFacts<'a> {
        BlockFacts {
            block: row,
            properties,
            definition,
            entity: None,
        }
    }

    #[test]
    fn named_sequence_serves_the_root_and_the_level_stream_is_untouched() {
        let bound = bind().unwrap();
        let mut level = LegacyRandom::new(1);
        let mut sequences = RandomSequences::default();
        let before = sequences.to_nbt();
        let mut pool = SequencePool::new(&mut sequences, 42);
        let stacks = roll_root(
            &items(),
            &bound,
            "proof:chest",
            LootStreams::Level {
                level: &mut level,
                sequences: &mut pool,
            },
            None,
        )
        .unwrap();
        assert!(!stacks.is_empty());
        assert_eq!(
            RandomSource::next_long(&mut level),
            RandomSource::next_long(&mut LegacyRandom::new(1))
        );
        assert_ne!(sequences.to_nbt(), before);
    }

    #[test]
    fn negative_total_pool_surfaces_the_bound_error() {
        let bound = bind().unwrap();
        let mut random = LegacyRandom::new(5);
        let error = roll_root(
            &items(),
            &bound,
            "proof:negative",
            LootStreams::Given(&mut random),
            None,
        )
        .err();
        assert!(matches!(
            error,
            Some(ProofError::Loot(LootError::Bound(InvalidBound)))
        ));
    }

    #[test]
    fn stock_slab_shape_drops_two_only_from_a_double_slab() {
        let bound = bind().unwrap();
        let slab = ProofBlock::new(SLAB).unwrap();
        let drops = |state: &str| {
            let properties = [("type", state), ("waterlogged", "false")];
            let mut random = LegacyRandom::new(9);
            let stacks = roll_root(
                &items(),
                &bound,
                "proof:slab",
                LootStreams::Given(&mut random),
                Some(block(SLAB, &properties, &slab)),
            )
            .unwrap();
            counts(&stacks)
        };
        assert_eq!(drops("double"), 2);
        assert_eq!(drops("bottom"), 1);
    }

    #[test]
    fn crop_age_range_fails_on_a_bound_outside_the_property() {
        let bound = bind().unwrap();
        let wheat = ProofBlock::new(WHEAT).unwrap();
        let drops = |table: &str, age: &str| {
            let properties = [("age", age)];
            let mut random = LegacyRandom::new(9);
            let stacks = roll_root(
                &items(),
                &bound,
                table,
                LootStreams::Given(&mut random),
                Some(block(WHEAT, &properties, &wheat)),
            )
            .unwrap();
            counts(&stacks)
        };
        assert_eq!(drops("proof:crop", "7"), 1);
        assert_eq!(drops("proof:crop", "2"), 0);
        assert_eq!(drops("proof:crop_wide", "7"), 0);
    }

    #[test]
    fn registered_rules_run_on_the_facts_and_the_selected_stream() {
        let bound = bind().unwrap();
        let slab = ProofBlock::new(SLAB).unwrap();
        let properties = [("type", "bottom"), ("waterlogged", "false")];
        for seed in 0..8 {
            let mut random = LegacyRandom::new(seed);
            let stacks = roll_root(
                &items(),
                &bound,
                "proof:registered",
                LootStreams::Given(&mut random),
                Some(block(SLAB, &properties, &slab)),
            )
            .unwrap();
            let coin = RandomSource::next_boolean(&mut LegacyRandom::new(seed));
            assert_eq!(counts(&stacks), if coin { 6 } else { 0 });
        }
        let mut random = LegacyRandom::new(0);
        let without_block = roll_root(
            &items(),
            &bound,
            "proof:registered",
            LootStreams::Given(&mut random),
            None,
        )
        .unwrap();
        assert!(without_block.is_empty());
    }

    #[test]
    fn providers_values_and_modifier_run_over_the_real_capabilities() {
        let bound = bind().unwrap();
        let report = run_values(&items(), &bound, &mut LegacyRandom::new(3)).unwrap();
        assert!((100..=200).contains(&report.int));
        assert!((100..=200).contains(&report.fuel));
        assert!((0.0..1.0).contains(&report.float));
        assert_eq!(report.level, 2.0);
        assert_eq!(report.effect, 3.0);
        assert_eq!(report.modified, 7);
        assert!(report.structure_found);
        assert_eq!(report.overworld_clock, Some(24_000));
    }
}
