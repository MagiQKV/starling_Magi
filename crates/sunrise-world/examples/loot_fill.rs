//! `loot_fill <resource dir> <table[,table...]> <seed>...` prints `table T SEED` then `fill T SEED INDEX ITEM COUNT DAMAGE [ENCH=LVL...]` per rolled stack.
use serde_json::Value;
use std::{collections::HashMap, num::NonZeroI64, path::PathBuf, sync::Arc};
use sunrise_core::{geometry::Vec3, identifier::Identifier, nbt::Tag, position::BlockPos};
use sunrise_world::loot::{
    ApiExplorationMap, LootData, LootExplorationView, LootStackAccess, LootStackEditAccess,
    LootToolAccess, PackOverlay,
    access::{
        BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef,
        LevelFacts, LootBlockDefinition, LootEffects, LootError, LootFacts, LootItems,
        LootLevelReads, LootNbtRead, LootOps, LootRegistries, LootRootModifier, LootStreams, MapId,
        MapSpec, ParamSet, WeatherFacts,
    },
    bind::{GenerationSources, LootRegistry},
    eval,
    kinds::RegistryKind,
};
use sunrise_world::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};

#[derive(Clone)]
struct Stack {
    item: String,
    count: i32,
    damage: i32,
    map: bool,
    enchantments: Vec<(String, i32)>,
    potion: Option<String>,
    stew_effects: Vec<(String, i32)>,
    ominous_amplifier: Option<i32>,
    exploration: Option<ApiExplorationMap>,
    names: Vec<(String, Value)>,
    components: Vec<(String, Option<Tag>)>,
}

impl LootToolAccess for Stack {
    fn item_id(&self) -> &str {
        &self.item
    }
    fn enchantment_at(&self, index: usize) -> Option<(&str, i32)> {
        let (id, level) = self.enchantments.get(index)?;
        Some((id.as_str(), *level))
    }
}

impl LootStackAccess for Stack {
    fn count(&self) -> i32 {
        self.count
    }
    fn damage(&self) -> i32 {
        self.damage
    }
    fn map(&self) -> bool {
        self.map
    }
    fn components(&self) -> &[(String, Option<Tag>)] {
        &self.components
    }
    fn enchantments(&self) -> &[(String, i32)] {
        &self.enchantments
    }
    fn potion(&self) -> Option<&str> {
        self.potion.as_deref()
    }
    fn stew_effects(&self) -> &[(String, i32)] {
        &self.stew_effects
    }
    fn ominous_amplifier(&self) -> Option<i32> {
        self.ominous_amplifier
    }
    fn exploration(&self) -> Option<LootExplorationView<'_>> {
        let map = self.exploration.as_ref()?;
        Some(LootExplorationView::new(
            &map.destination,
            &map.decoration,
            map.zoom,
            map.search_radius,
            map.skip_existing_chunks,
        ))
    }
    fn names(&self) -> &[(String, Value)] {
        &self.names
    }
}

impl LootStackEditAccess for Stack {
    fn as_view(&self) -> &dyn LootStackAccess {
        self
    }
    fn set_item_id(&mut self, id: &str) {
        self.item = id.to_owned();
    }
    fn set_count(&mut self, count: i32) {
        self.count = count;
    }
    fn set_damage(&mut self, damage: i32) {
        self.damage = damage;
    }
    fn set_map(&mut self, map: bool) {
        self.map = map;
    }
    fn set_ominous_amplifier(&mut self, amplifier: Option<i32>) {
        self.ominous_amplifier = amplifier;
    }
    fn set_potion_id(&mut self, potion: Option<String>) {
        self.potion = potion;
    }
    fn set_exploration(&mut self, exploration: Option<ApiExplorationMap>) {
        self.exploration = exploration;
    }
    fn push_enchantment(&mut self, id: String, level: i32) {
        self.enchantments.push((id, level));
    }
    fn set_enchantment(&mut self, id: String, level: i32) {
        match self.enchantments.iter_mut().find(|(name, _)| *name == id) {
            Some(entry) => entry.1 = level,
            None => self.enchantments.push((id, level)),
        }
    }
    fn set_enchantments(&mut self, enchantments: Vec<(String, i32)>) {
        self.enchantments = enchantments;
    }
    fn clear_enchantments(&mut self) {
        self.enchantments.clear();
    }
    fn push_stew_effect(&mut self, id: String, duration_ticks: i32) {
        self.stew_effects.push((id, duration_ticks));
    }
    fn set_stew_effects(&mut self, effects: Vec<(String, i32)>) {
        self.stew_effects = effects;
    }
    fn clear_stew_effects(&mut self) {
        self.stew_effects.clear();
    }
    fn push_name_value(&mut self, id: String, value: Value) {
        self.names.push((id, value));
    }
    fn set_name_value(&mut self, id: String, value: Value) {
        self.names.retain(|(existing, _)| *existing != id);
        self.names.push((id, value));
    }
    fn set_names_values(&mut self, names: Vec<(String, Value)>) {
        self.names = names;
    }
    fn clear_names(&mut self) {
        self.names.clear();
    }
    fn push_component(&mut self, id: String, value: Option<Tag>) {
        self.components.push((id, value));
    }
    fn set_components(&mut self, components: Vec<(String, Option<Tag>)>) {
        self.components = components;
    }
    fn clear_components(&mut self) {
        self.components.clear();
    }
    fn retain_components(&mut self, keep: &mut dyn FnMut(&str, Option<&Tag>) -> bool) {
        self.components
            .retain(|(id, value)| keep(id.as_str(), value.as_ref()));
    }
}

struct ItemRows {
    ids: Vec<Identifier>,
    rows: HashMap<String, u32>,
}

impl RegistryRows for ItemRows {
    fn row(&self, registry: RowRegistry, id: &Identifier) -> Option<u32> {
        if registry == RowRegistry::ITEM {
            self.rows.get(id.as_str()).copied()
        } else {
            None
        }
    }
    fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
        false
    }
}

impl LootRegistries for ItemRows {
    fn item_id(&self, row: ItemRow) -> Option<&Identifier> {
        self.ids.get(row.0 as usize)
    }
    fn id_of(&self, registry: RowRegistry, row: u32) -> Option<&Identifier> {
        if registry == RowRegistry::ITEM {
            self.ids.get(row as usize)
        } else {
            None
        }
    }
}

impl GenerationSources for ItemRows {
    fn rows(&self) -> &dyn RegistryRows {
        self
    }
    fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
        true
    }
    fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
        true
    }
    fn has_param_set(&self, _: &Identifier) -> bool {
        true
    }
    fn registered(&self) -> Option<&dyn LootRegistry> {
        None
    }
}

struct Items<'a> {
    rows: &'a ItemRows,
    data: &'a LootData,
}

impl LootItems for Items<'_> {
    type Stack = Stack;
    type Candidate = Stack;
    fn registries(&self) -> &dyn LootRegistries {
        self.rows
    }
    fn candidate(&self, item: ItemRow, count: i32) -> Stack {
        let id = self.rows.ids.get(item.0 as usize);
        Stack {
            item: id.map_or_else(String::new, |id| id.as_str().to_owned()),
            count,
            damage: 0,
            map: false,
            enchantments: Vec::new(),
            potion: None,
            stew_effects: Vec::new(),
            ominous_amplifier: None,
            exploration: None,
            names: Vec::new(),
            components: Vec::new(),
        }
    }
    fn from_stack(&self, stack: Stack) -> Stack {
        stack
    }
    fn edit<'c>(&self, c: &'c mut Stack) -> &'c mut dyn LootStackEditAccess {
        c
    }
    fn max_stack(&self, c: &Stack) -> i32 {
        self.data.max_stack(&c.item)
    }
    fn split(&self, mut c: Stack, at: i32) -> (Stack, Stack) {
        let mut tail = c.clone();
        tail.count -= at;
        c.count = at;
        (c, tail)
    }
    fn into_stack(&self, c: Stack) -> Stack {
        c
    }
    fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<Self>>] {
        &[]
    }
}

struct StoneDefinition(Identifier);

impl LootBlockDefinition for StoneDefinition {
    fn id(&self) -> &Identifier {
        &self.0
    }
    fn property(&self, _: &str) -> Option<BlockPropertyKind<'_>> {
        None
    }
}

struct Reads {
    level: Identifier,
    clocks: ClockValues,
    block: StoneDefinition,
}

impl LootLevelReads for Reads {
    fn level(&self) -> LevelFacts<'_> {
        LevelFacts {
            id: &self.level,
            game_time: 0,
            day_time: 0,
        }
    }
    fn clocks(&self) -> &ClockValues {
        &self.clocks
    }
    fn weather(&self) -> WeatherFacts {
        WeatherFacts::default()
    }
    fn block(&self, _: BlockPos) -> BlockFacts<'_> {
        BlockFacts {
            block: BlockRow(0),
            properties: &[],
            definition: &self.block,
            entity: None,
        }
    }
    fn biome_in(&self, _: BlockPos, _: HolderSetRef) -> bool {
        false
    }
    fn env(&self, _: EnvAttr, _: Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }
    fn storage(&self, _: &Identifier) -> Option<&dyn LootNbtRead> {
        None
    }
    fn score(&self, _: &str, _: &str) -> Option<i32> {
        None
    }
}

struct NoEffects;

impl LootEffects for NoEffects {
    fn nearest_structure(
        &mut self,
        _: HolderSetRef,
        _: BlockPos,
        _: i32,
        _: bool,
    ) -> Option<BlockPos> {
        None
    }
    fn create_map(&mut self, _: MapSpec) -> Result<MapId, LootError> {
        Err(LootError::Effect("exploration maps need a level".into()))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().ok_or("client resource directory")?);
    let defaults = sunrise_world::item_defaults::read(&root)?;
    let ids = defaults
        .entries()
        .keys()
        .map(|id| Identifier::parse(id))
        .collect::<Result<Vec<_>, _>>()?;
    let rows = ItemRows {
        rows: ids
            .iter()
            .map(|id| id.as_str().to_owned())
            .zip(0..)
            .collect(),
        ids,
    };
    let data = LootData::load(&root, &PackOverlay::NONE, &defaults, |_| {}, &rows)?;
    let tables: Vec<String> = args
        .next()
        .ok_or("table")?
        .split(',')
        .map(str::to_owned)
        .collect();
    let seeds: Vec<i64> = args.map(|s| s.parse()).collect::<Result<_, _>>()?;
    let layout = ClockLayout::builtin();
    let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
    let reads = Reads {
        level: Identifier::parse("minecraft:overworld")?,
        clocks: ClockValues::new(layout, totals).map_err(|error| format!("{error:?}"))?,
        block: StoneDefinition(Identifier::parse("minecraft:stone")?),
    };
    let facts = LootFacts {
        set: ParamSet(0),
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
        block: None,
        enchantment_level: None,
        enchantment_active: None,
        container: None,
        luck: 0.0,
    };
    let items = Items {
        rows: &rows,
        data: &data,
    };
    for table in &tables {
        let id = data
            .table_id(&Identifier::parse(table)?)
            .ok_or_else(|| format!("unknown loot table {table}"))?;
        for &seed in &seeds {
            println!("table {table} {seed}");
            let seed = NonZeroI64::new(seed).ok_or("seed must be non-zero")?;
            let rolled = eval::roll_root(
                data.generation(),
                id,
                LootStreams::Seeded(seed),
                LootOps {
                    facts: &facts,
                    reads: &reads,
                    items: &items,
                    dynamic: None,
                    effects: &mut NoEffects,
                },
            )
            .map_err(|error| format!("{table}: {error:?}"))?;
            for (index, s) in rolled.stacks.iter().enumerate() {
                let mut line = format!(
                    "fill {table} {seed} {index} {} {} {}",
                    s.item, s.count, s.damage
                );
                for (name, level) in &s.enchantments {
                    line.push_str(&format!(" {name}={level}"));
                }
                println!("{line}");
            }
        }
    }
    Ok(())
}
