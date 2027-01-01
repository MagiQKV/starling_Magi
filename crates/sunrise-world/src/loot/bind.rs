//! The one decode/bind path from loot JSON to the typed tree; every evaluator lane reads what this builds.
use super::access::{HolderSetRef, LootRegisteredCondition, LootRegisteredFunction};
use super::kinds::*;
use super::number::int_value;
use super::schema::{
    ConditionBody, EntryBody, FloatBody, FunctionBody, IntBody, LevelValueBody, SlotSourceBody,
    VALUE_EFFECT_COMPONENTS, ValueEffectBody, ValueEffectShape,
};
use super::tree::*;
use crate::component_value::types::builtin_component_id;
use crate::nbt_path::NbtPath as ParsedNbtPath;
use crate::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};
use serde_json::{Number, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use sunrise_core::fast_hash::FxHashMap;
use sunrise_core::identifier::Identifier;
use sunrise_core::json_nbt::{json_to_compound, json_to_tag};
use sunrise_core::nbt::{Compound, Tag, parse_snbt, snbt_whitespace, validate_component_value};

pub type Obj = serde_json::Map<String, Value>;

/// Why one value failed to bind, at the JSON path that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct BindError {
    pub path: String,
    pub kind: BindErrorKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BindErrorKind {
    Missing {
        field: String,
    },
    WrongType {
        expected: &'static str,
        found: &'static str,
    },
    OutOfRange {
        detail: String,
    },
    TooLong {
        max: usize,
        len: usize,
    },
    Empty,
    UnknownKind {
        registry: &'static str,
        id: String,
    },
    UnknownValue {
        name: &'static str,
        value: String,
    },
    UnknownEntry {
        registry: RegistryKind,
        id: String,
    },
    UnknownRow {
        registry: &'static str,
        id: String,
    },
    UnknownTag {
        registry: RegistryKind,
        tag: String,
    },
    UnknownReference {
        family: &'static str,
        id: String,
    },
    ReferenceCycle {
        chain: Vec<String>,
    },
    InvalidIdentifier {
        text: String,
    },
    InvalidNbtPath {
        text: String,
        key: &'static str,
    },
    InvalidComponent {
        reason: String,
    },
    ArgNotAllowed {
        arg: ContextArg,
        set: ArgSet,
    },
    Unsupported {
        what: &'static str,
    },
    Registered {
        kind: String,
        reason: String,
    },
    Either {
        first: Box<BindError>,
        second: Box<BindError>,
    },
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.path)?;
        match &self.kind {
            BindErrorKind::Missing { field } => write!(f, "missing required field `{field}`"),
            BindErrorKind::WrongType { expected, found } => {
                write!(f, "expected {expected}, found {found}")
            }
            BindErrorKind::OutOfRange { detail } => f.write_str(detail),
            BindErrorKind::TooLong { max, len } => {
                write!(f, "{len} elements, at most {max} allowed")
            }
            BindErrorKind::Empty => f.write_str("list must not be empty"),
            BindErrorKind::UnknownKind { registry, id } => write!(f, "unknown {registry} `{id}`"),
            BindErrorKind::UnknownValue { name, value } => write!(f, "unknown {name} `{value}`"),
            BindErrorKind::UnknownEntry { registry, id } => {
                write!(f, "no {registry:?} entry `{id}`")
            }
            BindErrorKind::UnknownRow { registry, id } => write!(f, "no {registry} `{id}`"),
            BindErrorKind::UnknownTag { registry, tag } => {
                write!(f, "no {registry:?} tag `#{tag}`")
            }
            BindErrorKind::UnknownReference { family, id } => write!(f, "no {family} named `{id}`"),
            BindErrorKind::ReferenceCycle { chain } => {
                write!(f, "reference cycle {}", chain.join(" -> "))
            }
            BindErrorKind::InvalidIdentifier { text } => write!(f, "invalid identifier `{text}`"),
            BindErrorKind::InvalidNbtPath { text, key } => {
                write!(f, "invalid NBT path `{text}` ({key})")
            }
            BindErrorKind::InvalidComponent { reason } => {
                write!(f, "invalid component value: {reason}")
            }
            BindErrorKind::ArgNotAllowed { arg, set } => {
                write!(f, "`{}` is not allowed here ({set:?})", arg.id())
            }
            BindErrorKind::Unsupported { what } => write!(f, "unsupported: {what}"),
            BindErrorKind::Registered { kind, reason } => {
                write!(f, "registered kind `{kind}` refused its data: {reason}")
            }
            BindErrorKind::Either { first, second } => {
                write!(f, "neither form matched; first: {first}; second: {second}")
            }
        }
    }
}

impl std::error::Error for BindError {}

fn fail(path: &str, kind: BindErrorKind) -> BindError {
    BindError {
        path: path.to_owned(),
        kind,
    }
}

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

fn wrong(path: &str, expected: &'static str, v: &Value) -> BindError {
    fail(
        path,
        BindErrorKind::WrongType {
            expected,
            found: json_type(v),
        },
    )
}

/// `field` appended to the JSON path `p`.
pub fn at(p: &str, field: &str) -> String {
    format!("{p}.{field}")
}

/// A present, non-null field: map codecs read JSON null as absent.
pub fn opt<'v>(obj: &'v Obj, name: &str) -> Option<&'v Value> {
    obj.get(name).filter(|v| !v.is_null())
}

pub fn req<'v>(obj: &'v Obj, name: &str, p: &str) -> Result<&'v Value, BindError> {
    opt(obj, name).ok_or_else(|| {
        fail(
            p,
            BindErrorKind::Missing {
                field: name.to_owned(),
            },
        )
    })
}

/// A string-named enum decoded by `Binder::b_enum`.
pub trait StrEnum: Sized {
    const NAME: &'static str;
    const NAMESPACED: bool;
    fn from_id(id: &str) -> Option<Self>;
}

/// The families of named, file-defined values a reference string can point at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedFamily {
    Table,
    Predicate,
    Modifier,
    SlotSource,
    IntProvider,
    FloatProvider,
    CookingFuel,
}

impl NamedFamily {
    pub const ALL: [Self; 7] = [
        Self::Table,
        Self::Predicate,
        Self::Modifier,
        Self::SlotSource,
        Self::IntProvider,
        Self::FloatProvider,
        Self::CookingFuel,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Table => "loot table",
            Self::Predicate => "predicate",
            Self::Modifier => "item modifier",
            Self::SlotSource => "slot source",
            Self::IntProvider => "int provider",
            Self::FloatProvider => "float provider",
            Self::CookingFuel => "cooking fuel",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

/// The raw named values of one data generation, sorted by id so arena order is deterministic.
#[derive(Default)]
pub struct NamedValues {
    maps: [BTreeMap<String, Value>; 7],           // LOOKUP
    enchantment_effects: BTreeMap<String, Value>, // LOOKUP
}

impl NamedValues {
    pub fn insert(&mut self, family: NamedFamily, id: &Identifier, value: Value) {
        self.maps[family.index()].insert(id.to_string(), value);
    }

    /// `effects` is an enchantment's whole `effects` object; only its value-effect components are bound.
    pub fn insert_enchantment_effects(&mut self, id: &Identifier, effects: Value) {
        self.enchantment_effects.insert(id.to_string(), effects);
    }

    pub fn get(&self, family: NamedFamily, id: &str) -> Option<&Value> {
        self.maps[family.index()].get(id)
    }

    pub fn iter(&self, family: NamedFamily) -> impl Iterator<Item = (&str, &Value)> {
        self.maps[family.index()]
            .iter()
            .map(|(id, value)| (id.as_str(), value))
    }
}

/// What a bind needs from the data generation around it: registries, tags and the mod codec table.
pub trait GenerationSources {
    fn rows(&self) -> &dyn RegistryRows;
    /// Whether `id` names an entry of a registry that has no row table (enchantments, structures, ...).
    fn has_entry(&self, registry: RegistryKind, id: &Identifier) -> bool;
    fn has_tag(&self, registry: RegistryKind, tag: &Identifier) -> bool;
    /// Whether `tag` is a bound tag of a registry that has a row table (blocks, items, ...).
    fn has_row_tag(&self, registry: RowRegistry, tag: &Identifier) -> bool;
    /// Whether `id` is a loot context parameter set a table `type` may name.
    fn has_param_set(&self, id: &Identifier) -> bool;
    fn registered(&self) -> Option<&dyn LootRegistry>;
}

/// A decoded registered rule and the context parameters it declares it reads.
pub struct DecodedRule<T: ?Sized> {
    pub rule: Arc<T>,
    pub referenced_params: Vec<String>,
}

/// The executable's frozen codec table for mod-registered loot types; world never names mod API types.
pub trait LootRegistry: Send + Sync {
    fn contains(&self, kind: &str, function: bool) -> bool;
    /// Whether a registered function carries the shared condition of a `LootItemConditionalFunction`.
    fn conditional(&self, kind: &str) -> bool;
    fn decode_function(
        &self,
        kind: &str,
        data: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredFunction>, String>;
    fn decode_condition(
        &self,
        kind: &str,
        data: &Value,
    ) -> Result<DecodedRule<dyn LootRegisteredCondition>, String>;
}

type NameMap = FxHashMap<String, usize>; // LOOKUP

#[derive(Default)]
struct NameMaps([NameMap; 7]);

macro_rules! arenas {
    ($($field:ident: $ty:ty),+ $(,)?) => {
        #[derive(Default)]
        struct Arenas {
            $($field: Arena<$ty>),+
        }
        #[derive(Clone, Copy)]
        struct Lens {
            $($field: usize),+
        }
        impl Arenas {
            fn freeze(self) -> Self {
                Self { $($field: self.$field.freeze()),+ }
            }
            fn derive(&self) -> Self {
                Self { $($field: self.$field.derive()),+ }
            }
            fn is_frozen(&self) -> bool {
                true $(&& self.$field.is_frozen())+
            }
            fn lens(&self) -> Lens {
                Lens { $($field: self.$field.len()),+ }
            }
            fn rewind(&mut self, to: Lens) {
                $(self.$field.truncate(to.$field);)+
            }
        }
    };
}

arenas!(
    tables: TableNode,
    pools: PoolNode,
    entries: EntryNode,
    functions: FunctionNode,
    conditions: ConditionNode,
    ints: IntNode,
    floats: FloatNode,
    levels: LevelValueNode,
    effects: ValueEffectNode,
    slots: SlotSourceNode,
    fuels: CookingFuelNode,
    holders: HolderSetNode,
);

/// One immutable bound data generation: its arenas, its names and its bound enchantment effects.
pub struct LootGeneration {
    arenas: Arenas,
    names: Arc<NameMaps>,
    table_names: Arc<[Option<Identifier>]>,
    effects: Arc<FxHashMap<String, EnchantmentEffects>>, // LOOKUP
    read_needs: Arc<ReadNeedsCache>,
}

/// What a bound rule reads of its entities beyond their live facts, so a roll captures only that.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LootReadNeeds(u8);

impl LootReadNeeds {
    pub const NONE: Self = Self(0);
    /// An entity's saved compound: the `nbt` predicate, `copy_name`, `copy_custom_data` and `copy_components`.
    pub const NBT: Self = Self(1);
    /// The entities one rides, carries or targets: `vehicle`, `passenger` and `targeted_entity`.
    pub const RELATIONS: Self = Self(1 << 1);
    pub const ALL: Self = Self(Self::NBT.0 | Self::RELATIONS.0);

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn needs_nbt(self) -> bool {
        self.0 & Self::NBT.0 != 0
    }

    pub const fn needs_relations(self) -> bool {
        self.0 & Self::RELATIONS.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The read needs of every table, predicate and modifier of a generation's frozen arenas, computed once at bind.
#[derive(Default)]
struct ReadNeedsCache {
    tables: Box<[LootReadNeeds]>,
    conditions: Box<[LootReadNeeds]>,
    functions: Box<[LootReadNeeds]>,
}

impl ReadNeedsCache {
    fn of(generation: &LootGeneration) -> Self {
        let mut walk = NeedsWalk::new(generation);
        let arenas = &generation.arenas;
        Self {
            tables: (0..arenas.tables.len())
                .map(|index| walk.node(NeedsNode::Table(TableId::at(index))))
                .collect(),
            conditions: (0..arenas.conditions.len())
                .map(|index| walk.node(NeedsNode::Condition(ConditionId::at(index))))
                .collect(),
            functions: (0..arenas.functions.len())
                .map(|index| walk.node(NeedsNode::Function(FunctionId::at(index))))
                .collect(),
        }
    }

    fn get(&self, node: NeedsNode) -> Option<LootReadNeeds> {
        match node {
            NeedsNode::Table(id) => self.tables.get(id.index()).copied(),
            NeedsNode::Condition(id) => self.conditions.get(id.index()).copied(),
            NeedsNode::Function(id) => self.functions.get(id.index()).copied(),
            NeedsNode::Entry(_) | NeedsNode::Int(_) | NeedsNode::Float(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NeedsNode {
    Table(TableId),
    Entry(EntryId),
    Function(FunctionId),
    Condition(ConditionId),
    Int(IntId),
    Float(FloatId),
}

/// A memoized walk of everything a node evaluates; a node reached again while it is being walked reads as `ALL`.
struct NeedsWalk<'g> {
    generation: &'g LootGeneration,
    memo: FxHashMap<NeedsNode, Option<LootReadNeeds>>, // LOOKUP
}

impl<'g> NeedsWalk<'g> {
    fn new(generation: &'g LootGeneration) -> Self {
        Self {
            generation,
            memo: FxHashMap::default(),
        }
    }

    fn node(&mut self, node: NeedsNode) -> LootReadNeeds {
        if let Some(cached) = self.generation.read_needs.get(node) {
            return cached;
        }
        match self.memo.get(&node) {
            Some(Some(needs)) => return *needs,
            Some(None) => return LootReadNeeds::ALL,
            None => {}
        }
        self.memo.insert(node, None);
        let needs = match node {
            NeedsNode::Table(id) => self.table(id),
            NeedsNode::Entry(id) => self.entry(id),
            NeedsNode::Function(id) => self.function(id),
            NeedsNode::Condition(id) => self.condition(id),
            NeedsNode::Int(id) => self.int(id),
            NeedsNode::Float(id) => self.float(id),
        };
        self.memo.insert(node, Some(needs));
        needs
    }

    fn all(&mut self, nodes: impl IntoIterator<Item = NeedsNode>) -> LootReadNeeds {
        nodes.into_iter().fold(LootReadNeeds::NONE, |needs, node| {
            needs.union(self.node(node))
        })
    }

    fn table(&mut self, id: TableId) -> LootReadNeeds {
        let generation = self.generation;
        let table = generation.table(id);
        let mut needs = self.all(table.modifier.map(NeedsNode::Function));
        for &pool in table.pools.iter() {
            let pool = generation.pool(pool);
            needs = needs
                .union(self.all(pool.condition.map(NeedsNode::Condition)))
                .union(self.all(pool.modifier.map(NeedsNode::Function)))
                .union(self.node(NeedsNode::Int(pool.rolls)))
                .union(self.node(NeedsNode::Float(pool.bonus_rolls)))
                .union(self.all(pool.entries.iter().copied().map(NeedsNode::Entry)));
        }
        needs
    }

    fn entry(&mut self, id: EntryId) -> LootReadNeeds {
        let generation = self.generation;
        let entry = generation.entry(id);
        let body = match &entry.body {
            EntryBody::LootTable { value, .. } => {
                self.all(value.iter().copied().map(NeedsNode::Table))
            }
            EntryBody::Alternatives { children }
            | EntryBody::Sequence { children }
            | EntryBody::Group { children } => {
                self.all(children.iter().copied().map(NeedsNode::Entry))
            }
            EntryBody::Empty { .. }
            | EntryBody::Item { .. }
            | EntryBody::Dynamic { .. }
            | EntryBody::Tag { .. }
            | EntryBody::Slots { .. } => LootReadNeeds::NONE,
        };
        body.union(self.all(entry.condition.map(NeedsNode::Condition)))
            .union(self.all(entry.modifier.map(NeedsNode::Function)))
    }

    fn function(&mut self, id: FunctionId) -> LootReadNeeds {
        let generation = self.generation;
        let function = generation.function(id);
        let body = match &function.body {
            FunctionBody::SetCount { count: value, .. }
            | FunctionBody::EnchantWithLevels { levels: value, .. }
            | FunctionBody::SetRandomDyes {
                number_of_dyes: value,
            }
            | FunctionBody::SetOminousBottleAmplifier { amplifier: value } => {
                self.node(NeedsNode::Int(*value))
            }
            FunctionBody::SetEnchantments { enchantments, .. } => {
                self.all(enchantments.iter().map(|(_, level)| NeedsNode::Int(*level)))
            }
            FunctionBody::SetStewEffect {
                effects: stew_effects,
            } => self.all(
                stew_effects
                    .iter()
                    .map(|effect| NeedsNode::Int(effect.duration)),
            ),
            FunctionBody::LimitCount { limit } => {
                self.all(limit.min.into_iter().chain(limit.max).map(NeedsNode::Int))
            }
            FunctionBody::EnchantedCountIncrease { count: value, .. }
            | FunctionBody::SetDamage { damage: value, .. } => self.node(NeedsNode::Float(*value)),
            FunctionBody::SetAttributes { modifiers, .. } => self.all(
                modifiers
                    .iter()
                    .map(|modifier| NeedsNode::Float(modifier.amount)),
            ),
            FunctionBody::SetCustomModelData { floats, colors, .. } => {
                let floats = floats.iter().flat_map(|floats| floats.values.iter());
                let colors = colors.iter().flat_map(|colors| colors.values.iter());
                self.all(
                    floats
                        .map(|id| NeedsNode::Float(*id))
                        .chain(colors.map(|id| NeedsNode::Int(*id))),
                )
            }
            FunctionBody::CopyName { source } | FunctionBody::CopyComponents { source, .. } => {
                entity_source_needs(*source)
            }
            FunctionBody::CopyCustomData { source, .. } => match source {
                NbtProvider::Context(arg) => entity_source_needs(*arg),
                NbtProvider::Storage(_) => LootReadNeeds::NONE,
            },
            FunctionBody::SetContents { entries, .. } => {
                self.all(entries.iter().copied().map(NeedsNode::Entry))
            }
            FunctionBody::ModifyContents { modifier, .. } => {
                self.node(NeedsNode::Function(*modifier))
            }
            FunctionBody::Filtered {
                on_pass, on_fail, ..
            } => self.all(
                on_pass
                    .iter()
                    .chain(on_fail)
                    .map(|id| NeedsNode::Function(*id)),
            ),
            FunctionBody::Sequence { functions } => {
                self.all(functions.iter().copied().map(NeedsNode::Function))
            }
            FunctionBody::Registered(_) => LootReadNeeds::ALL,
            FunctionBody::SetItem { .. }
            | FunctionBody::EnchantRandomly { .. }
            | FunctionBody::SetCustomData { .. }
            | FunctionBody::SetComponents { .. }
            | FunctionBody::FurnaceSmelt { .. }
            | FunctionBody::SetName { .. }
            | FunctionBody::ExplorationMap { .. }
            | FunctionBody::ApplyBonus { .. }
            | FunctionBody::SetLootTable { .. }
            | FunctionBody::ExplosionDecay
            | FunctionBody::SetLore { .. }
            | FunctionBody::FillPlayerHead { .. }
            | FunctionBody::CopyState { .. }
            | FunctionBody::SetBannerPattern { .. }
            | FunctionBody::SetPotion { .. }
            | FunctionBody::SetRandomPotion { .. }
            | FunctionBody::SetInstrument { .. }
            | FunctionBody::SetFireworks { .. }
            | FunctionBody::SetFireworkExplosion { .. }
            | FunctionBody::SetBookCover { .. }
            | FunctionBody::SetWrittenBookPages { .. }
            | FunctionBody::SetWritableBookPages { .. }
            | FunctionBody::ToggleTooltips { .. }
            | FunctionBody::Discard => LootReadNeeds::NONE,
        };
        body.union(self.all(function.condition.map(NeedsNode::Condition)))
    }

    fn condition(&mut self, id: ConditionId) -> LootReadNeeds {
        let generation = self.generation;
        match &generation.condition(id).body {
            ConditionBody::Inverted { term } => self.node(NeedsNode::Condition(*term)),
            ConditionBody::AnyOf { terms } | ConditionBody::AllOf { terms } => {
                self.all(terms.iter().copied().map(NeedsNode::Condition))
            }
            ConditionBody::RandomChance { chance } => self.node(NeedsNode::Float(*chance)),
            ConditionBody::EntityProperties { predicate, .. } => predicate
                .as_ref()
                .map_or(LootReadNeeds::NONE, entity_predicate_needs),
            ConditionBody::DamageSourceProperties { predicate } => predicate
                .as_ref()
                .map_or(LootReadNeeds::NONE, damage_predicate_needs),
            ConditionBody::EntityScores { scores, .. } => {
                self.all(scores.iter().flat_map(|(_, range)| int_range(range)))
            }
            ConditionBody::TimeCheck { value, .. } => self.all(int_range(value)),
            ConditionBody::IntValueCheck { value, test } => self
                .node(NeedsNode::Int(*value))
                .union(self.all(int_range(test))),
            ConditionBody::FloatValueCheck { value, test } => self
                .node(NeedsNode::Float(*value))
                .union(self.all(float_range(test))),
            ConditionBody::Registered(_) => LootReadNeeds::ALL,
            ConditionBody::RandomChanceWithEnchantedBonus { .. }
            | ConditionBody::KilledByPlayer
            | ConditionBody::MatchBlock { .. }
            | ConditionBody::MatchTool { .. }
            | ConditionBody::TableBonus { .. }
            | ConditionBody::SurvivesExplosion
            | ConditionBody::LocationCheck { .. }
            | ConditionBody::WeatherCheck { .. }
            | ConditionBody::EnchantmentActiveCheck { .. }
            | ConditionBody::EnvironmentAttributeCheck { .. } => LootReadNeeds::NONE,
        }
    }

    fn int(&mut self, id: IntId) -> LootReadNeeds {
        let generation = self.generation;
        let nodes: Vec<NeedsNode> = match generation.int(id) {
            IntBody::Abs { input } | IntBody::Negate { input } => vec![NeedsNode::Int(*input)],
            IntBody::Avg { inputs }
            | IntBody::Max { inputs }
            | IntBody::Min { inputs }
            | IntBody::Mul { inputs }
            | IntBody::Add { inputs } => inputs.iter().copied().map(NeedsNode::Int).collect(),
            IntBody::Binomial { n, p } => vec![NeedsNode::Int(*n), NeedsNode::Float(*p)],
            IntBody::Conditional {
                condition,
                on_true,
                on_false,
            } => vec![
                NeedsNode::Condition(*condition),
                NeedsNode::Int(*on_true),
                NeedsNode::Int(*on_false),
            ],
            IntBody::Sub { left, right }
            | IntBody::FloorMod { left, right }
            | IntBody::FloorDiv { left, right }
            | IntBody::Mod { left, right }
            | IntBody::Div { left, right } => vec![NeedsNode::Int(*left), NeedsNode::Int(*right)],
            IntBody::Pow { base, exponent } => {
                vec![NeedsNode::Int(*base), NeedsNode::Int(*exponent)]
            }
            IntBody::Uniform { min, max } => vec![NeedsNode::Int(*min), NeedsNode::Int(*max)],
            IntBody::FromFloat { input } => vec![NeedsNode::Float(*input)],
            IntBody::NumberDispatcher { cases, r#default } => cases
                .iter()
                .flat_map(|case| {
                    [
                        NeedsNode::Condition(case.condition),
                        NeedsNode::Int(case.value),
                    ]
                })
                .chain([NeedsNode::Int(*r#default)])
                .collect(),
            IntBody::Score { fallback, .. } | IntBody::Storage { fallback, .. } => {
                vec![NeedsNode::Int(*fallback)]
            }
            IntBody::WeightedList { distribution } => distribution
                .iter()
                .map(|weighted| NeedsNode::Int(weighted.data))
                .collect(),
            IntBody::Constant { .. } | IntBody::EnvironmentAttribute { .. } => Vec::new(),
        };
        self.all(nodes)
    }

    fn float(&mut self, id: FloatId) -> LootReadNeeds {
        let generation = self.generation;
        let nodes: Vec<NeedsNode> = match generation.float(id) {
            FloatBody::Abs { input }
            | FloatBody::Ceil { input }
            | FloatBody::Cos { input }
            | FloatBody::Floor { input }
            | FloatBody::Negate { input }
            | FloatBody::Round { input }
            | FloatBody::Sin { input }
            | FloatBody::Sqrt { input }
            | FloatBody::Truncate { input } => vec![NeedsNode::Float(*input)],
            FloatBody::Avg { inputs }
            | FloatBody::Length { inputs }
            | FloatBody::Max { inputs }
            | FloatBody::Min { inputs }
            | FloatBody::Mul { inputs }
            | FloatBody::Add { inputs } => inputs.iter().copied().map(NeedsNode::Float).collect(),
            FloatBody::Conditional {
                condition,
                on_true,
                on_false,
            } => vec![
                NeedsNode::Condition(*condition),
                NeedsNode::Float(*on_true),
                NeedsNode::Float(*on_false),
            ],
            FloatBody::Sub { left, right }
            | FloatBody::Mod { left, right }
            | FloatBody::Div { left, right } => {
                vec![NeedsNode::Float(*left), NeedsNode::Float(*right)]
            }
            FloatBody::Pow { base, exponent } => {
                vec![NeedsNode::Float(*base), NeedsNode::Float(*exponent)]
            }
            FloatBody::Uniform { min, max } => {
                vec![NeedsNode::Float(*min), NeedsNode::Float(*max)]
            }
            FloatBody::FromInt { input } => vec![NeedsNode::Int(*input)],
            FloatBody::NumberDispatcher { cases, r#default } => cases
                .iter()
                .flat_map(|case| {
                    [
                        NeedsNode::Condition(case.condition),
                        NeedsNode::Float(case.value),
                    ]
                })
                .chain([NeedsNode::Float(*r#default)])
                .collect(),
            FloatBody::Storage { fallback, .. } => vec![NeedsNode::Float(*fallback)],
            FloatBody::WeightedList { distribution } => distribution
                .iter()
                .map(|weighted| NeedsNode::Float(weighted.data))
                .collect(),
            FloatBody::Constant { .. }
            | FloatBody::EnchantmentLevel { .. }
            | FloatBody::EnvironmentAttribute { .. } => Vec::new(),
        };
        self.all(nodes)
    }
}

fn int_range(range: &IntRange) -> Vec<NeedsNode> {
    match *range {
        IntRange::Point(id) => vec![NeedsNode::Int(id)],
        IntRange::Line { min, max } => min.into_iter().chain(max).map(NeedsNode::Int).collect(),
    }
}

fn float_range(range: &FloatRange) -> Vec<NeedsNode> {
    match *range {
        FloatRange::Point(id) => vec![NeedsNode::Float(id)],
        FloatRange::Line { min, max } => min.into_iter().chain(max).map(NeedsNode::Float).collect(),
    }
}

/// A copy function's source reads the saved compound only when it names an entity.
const fn entity_source_needs(source: ContextArg) -> LootReadNeeds {
    match source {
        ContextArg::This
        | ContextArg::Attacker
        | ContextArg::DirectAttacker
        | ContextArg::AttackingPlayer
        | ContextArg::TargetEntity
        | ContextArg::InteractingEntity => LootReadNeeds::NBT,
        ContextArg::BlockEntity | ContextArg::Tool | ContextArg::Container => LootReadNeeds::NONE,
    }
}

/// The parts of an `EntityPredicate` that read past the live facts, as `EntityMatch::part` keys them.
fn entity_predicate_needs(predicate: &Value) -> LootReadNeeds {
    let Some(parts) = predicate.as_object() else {
        return LootReadNeeds::NONE;
    };
    parts
        .iter()
        .fold(LootReadNeeds::NONE, |needs, (key, part)| {
            needs.union(match key.strip_prefix("minecraft:").unwrap_or(key) {
                "nbt" => LootReadNeeds::NBT,
                "vehicle" | "passenger" | "targeted_entity" => {
                    LootReadNeeds::RELATIONS.union(entity_predicate_needs(part))
                }
                _ => LootReadNeeds::NONE,
            })
        })
}

/// A `DamageSourcePredicate` reads its direct and causing entities through entity predicates.
fn damage_predicate_needs(predicate: &Value) -> LootReadNeeds {
    ["direct_entity", "source_entity"]
        .into_iter()
        .filter_map(|key| predicate.get(key))
        .fold(LootReadNeeds::NONE, |needs, part| {
            needs.union(entity_predicate_needs(part))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineKind {
    Condition,
    Modifier,
    Table,
    IntProvider,
    FloatProvider,
    SlotSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineRoot {
    Condition(ConditionId),
    Modifier(FunctionId),
    Table(TableId),
    Int(IntId),
    Float(FloatId),
    SlotSource(SlotSourceId),
}

/// An inline-bound value (a command argument): `root` is valid only in `generation`, which shares its parent's arenas.
pub struct InlineNode {
    pub generation: LootGeneration,
    pub root: InlineRoot,
}

macro_rules! accessors {
    ($($name:ident, $field:ident, $id:ty => $node:ty;)+) => {
        $(
            pub fn $name(&self, id: $id) -> &$node {
                self.arenas.$field.at(id.index())
            }
        )+
    };
}

impl LootGeneration {
    accessors! {
        table, tables, TableId => TableNode;
        pool, pools, PoolId => PoolNode;
        entry, entries, EntryId => EntryNode;
        function, functions, FunctionId => FunctionNode;
        condition, conditions, ConditionId => ConditionNode;
        int, ints, IntId => IntNode;
        float, floats, FloatId => FloatNode;
        level_value, levels, LevelValueId => LevelValueNode;
        value_effect, effects, ValueEffectId => ValueEffectNode;
        slot_source, slots, SlotSourceId => SlotSourceNode;
        cooking_fuel, fuels, CookingFuelId => CookingFuelNode;
    }

    pub fn holder_set(&self, set: HolderSetRef) -> &HolderSetNode {
        self.arenas.holders.at(holder_set_index(set))
    }

    pub fn table_id(&self, id: &Identifier) -> Option<TableId> {
        self.named(NamedFamily::Table, id).map(TableId::at)
    }

    pub fn table_name(&self, id: TableId) -> Option<&Identifier> {
        self.table_names.get(id.index()).and_then(Option::as_ref)
    }

    pub fn predicate_id(&self, id: &Identifier) -> Option<ConditionId> {
        self.named(NamedFamily::Predicate, id).map(ConditionId::at)
    }

    pub fn modifier_id(&self, id: &Identifier) -> Option<FunctionId> {
        self.named(NamedFamily::Modifier, id).map(FunctionId::at)
    }

    pub fn slot_source_id(&self, id: &Identifier) -> Option<SlotSourceId> {
        self.named(NamedFamily::SlotSource, id)
            .map(SlotSourceId::at)
    }

    pub fn int_provider_id(&self, id: &Identifier) -> Option<IntId> {
        self.named(NamedFamily::IntProvider, id).map(IntId::at)
    }

    pub fn float_provider_id(&self, id: &Identifier) -> Option<FloatId> {
        self.named(NamedFamily::FloatProvider, id).map(FloatId::at)
    }

    pub fn cooking_fuel_id(&self, id: &Identifier) -> Option<CookingFuelId> {
        self.named(NamedFamily::CookingFuel, id)
            .map(CookingFuelId::at)
    }

    pub fn enchantment_effects(&self, id: &Identifier) -> Option<&EnchantmentEffects> {
        self.effects.get(id.as_str())
    }

    /// Every named table of this generation with its id.
    pub fn table_ids(&self) -> impl Iterator<Item = (&str, TableId)> {
        self.names.0[NamedFamily::Table.index()]
            .iter()
            .map(|(id, index)| (id.as_str(), TableId::at(*index)))
    }

    fn named(&self, family: NamedFamily, id: &Identifier) -> Option<usize> {
        self.names.0[family.index()].get(id.as_str()).copied()
    }

    /// Binds every named value; a reference cycle, an unknown reference or any malformed field is the error.
    pub fn bind(named: &NamedValues, sources: &dyn GenerationSources) -> Result<Self, BindError> {
        let mut binder = Binder::new(sources, Some(named), None, Arenas::default());
        for family in NamedFamily::ALL {
            for (id, _) in named.iter(family) {
                binder.named(family, id, &format!("{} {id}", family.label()))?;
            }
        }
        let mut effects = FxHashMap::default(); // LOOKUP
        // ORDER-FREE: sorted keys
        for (id, value) in &named.enchantment_effects {
            let bound =
                binder.bind_enchantment_effects(value, &format!("enchantment {id}.effects"))?;
            effects.insert(id.clone(), bound);
        }
        let Binder { arenas, local, .. } = binder;
        let mut table_names = vec![None; arenas.tables.len()];
        for (id, &index) in &local.0[NamedFamily::Table.index()] {
            // ORDER-FREE: each id writes its own slot
            if let Some(slot) = table_names.get_mut(index) {
                *slot = Identifier::parse(id).ok();
            }
        }
        let mut generation = Self {
            arenas: arenas.freeze(),
            names: Arc::new(local),
            table_names: Arc::from(table_names),
            effects: Arc::new(effects),
            read_needs: Arc::default(),
        };
        generation.read_needs = Arc::new(ReadNeedsCache::of(&generation));
        Ok(generation)
    }

    /// What a roll of `id` reads past its entities' live facts, through every pool, entry, nested table and modifier.
    pub fn table_read_needs(&self, id: TableId) -> LootReadNeeds {
        NeedsWalk::new(self).node(NeedsNode::Table(id))
    }

    /// What a test of the predicate `id` reads past its entities' live facts.
    pub fn predicate_read_needs(&self, id: ConditionId) -> LootReadNeeds {
        NeedsWalk::new(self).node(NeedsNode::Condition(id))
    }

    /// What applying the item modifier `id` reads past its entities' live facts.
    pub fn modifier_read_needs(&self, id: FunctionId) -> LootReadNeeds {
        NeedsWalk::new(self).node(NeedsNode::Function(id))
    }

    /// Binds one level based value alone, into a generation of no named values.
    pub fn bind_level_value(
        value: &Value,
        sources: &dyn GenerationSources,
        path: &str,
    ) -> Result<(Self, LevelValueId), BindError> {
        let mut binder = Binder::new(sources, None, None, Arenas::default());
        let id = binder.b_level_value(value, path)?;
        Ok((binder.into_generation(), id))
    }

    /// Binds one enchantment value effect alone, into a generation of no named values.
    pub fn bind_value_effect(
        value: &Value,
        sources: &dyn GenerationSources,
        path: &str,
    ) -> Result<(Self, ValueEffectId), BindError> {
        let mut binder = Binder::new(sources, None, None, Arenas::default());
        let id = binder.b_value_effect(value, path)?;
        Ok((binder.into_generation(), id))
    }

    /// Binds one value (a command argument) on top of this generation without changing it.
    pub fn bind_inline(
        &self,
        kind: InlineKind,
        value: &Value,
        sources: &dyn GenerationSources,
        path: &str,
    ) -> Result<InlineNode, BindError> {
        if !self.arenas.is_frozen() {
            return Err(fail(
                path,
                BindErrorKind::Unsupported {
                    what: "an inline bind on an inline derivation",
                },
            ));
        }
        let mut binder = Binder::new(
            sources,
            None,
            Some(Arc::clone(&self.names)),
            self.arenas.derive(),
        );
        let root = match kind {
            InlineKind::Condition => InlineRoot::Condition(binder.b_condition(value, path)?),
            InlineKind::Modifier => InlineRoot::Modifier(binder.b_modifier(value, path)?),
            InlineKind::Table => InlineRoot::Table(binder.table_ref_or_direct(value, path)?),
            InlineKind::IntProvider => InlineRoot::Int(binder.b_int_provider(value, path)?),
            InlineKind::FloatProvider => InlineRoot::Float(binder.b_float_provider(value, path)?),
            InlineKind::SlotSource => InlineRoot::SlotSource(binder.b_slot_source(value, path)?),
        };
        Ok(InlineNode {
            generation: LootGeneration {
                arenas: binder.arenas,
                names: Arc::clone(&self.names),
                table_names: Arc::clone(&self.table_names),
                effects: Arc::clone(&self.effects),
                read_needs: Arc::clone(&self.read_needs),
            },
            root,
        })
    }
}

impl InlineNode {
    /// What evaluating this value reads past its entities' live facts; a slot source reads none.
    pub fn read_needs(&self) -> LootReadNeeds {
        let node = match self.root {
            InlineRoot::Condition(id) => NeedsNode::Condition(id),
            InlineRoot::Modifier(id) => NeedsNode::Function(id),
            InlineRoot::Table(id) => NeedsNode::Table(id),
            InlineRoot::Int(id) => NeedsNode::Int(id),
            InlineRoot::Float(id) => NeedsNode::Float(id),
            InlineRoot::SlotSource(_) => return LootReadNeeds::NONE,
        };
        NeedsWalk::new(&self.generation).node(node)
    }
}

struct Mark {
    lens: Lens,
    log: usize,
}

/// The decode engine behind `LootGeneration::bind`; the generated `schema.rs` glue calls its `b_*` helpers.
pub struct Binder<'a> {
    sources: &'a dyn GenerationSources,
    raw: Option<&'a NamedValues>,
    arenas: Arenas,
    base: Option<Arc<NameMaps>>,
    local: NameMaps,
    log: Vec<(NamedFamily, String)>,
    visiting: Vec<(NamedFamily, String)>,
}

fn identifier(text: &str, p: &str) -> Result<Identifier, BindError> {
    Identifier::parse(text).map_err(|_| {
        fail(
            p,
            BindErrorKind::InvalidIdentifier {
                text: text.to_owned(),
            },
        )
    })
}

fn number(v: &Value, p: &str) -> Result<Number, BindError> {
    match v {
        Value::Number(n) => Ok(n.clone()),
        Value::Bool(b) => Ok(Number::from(i32::from(*b))),
        other => Err(wrong(p, "a number", other)),
    }
}

fn float_of(n: &Number, p: &str) -> Result<f32, BindError> {
    n.to_string().parse::<f32>().map_err(|_| {
        fail(
            p,
            BindErrorKind::OutOfRange {
                detail: format!("{n} is not a float"),
            },
        )
    })
}

fn type_id(obj: &Obj, p: &str) -> Result<Identifier, BindError> {
    let field = at(p, "type");
    match req(obj, "type", p)? {
        Value::String(text) => identifier(text, &field),
        other => Err(wrong(&field, "a string", other)),
    }
}

fn color_channel(value: f32) -> i32 {
    (value * 255.0_f32).floor() as i32
}

impl<'a> Binder<'a> {
    fn into_generation(self) -> LootGeneration {
        let Self { arenas, local, .. } = self;
        LootGeneration {
            arenas: arenas.freeze(),
            names: Arc::new(local),
            table_names: Arc::from([]),
            effects: Arc::default(),
            read_needs: Arc::default(),
        }
    }

    fn new(
        sources: &'a dyn GenerationSources,
        raw: Option<&'a NamedValues>,
        base: Option<Arc<NameMaps>>,
        arenas: Arenas,
    ) -> Self {
        Self {
            sources,
            raw,
            arenas,
            base,
            local: NameMaps::default(),
            log: Vec::new(),
            visiting: Vec::new(),
        }
    }

    fn mark(&self) -> Mark {
        Mark {
            lens: self.arenas.lens(),
            log: self.log.len(),
        }
    }

    fn rewind(&mut self, mark: Mark) {
        self.arenas.rewind(mark.lens);
        for (family, key) in self.log.drain(mark.log..) {
            self.local.0[family.index()].remove(&key);
        }
    }

    fn name_get(&self, family: NamedFamily, key: &str) -> Option<usize> {
        self.local.0[family.index()].get(key).copied().or_else(|| {
            self.base
                .as_ref()
                .and_then(|base| base.0[family.index()].get(key).copied())
        })
    }

    fn named(&mut self, family: NamedFamily, text: &str, p: &str) -> Result<usize, BindError> {
        let id = identifier(text, p)?;
        let key = id.to_string();
        if let Some(index) = self.name_get(family, &key) {
            return Ok(index);
        }
        let unknown = || {
            fail(
                p,
                BindErrorKind::UnknownReference {
                    family: family.label(),
                    id: key.clone(),
                },
            )
        };
        let raw = self.raw.ok_or_else(unknown)?;
        let value = raw.get(family, &key).ok_or_else(unknown)?;
        if self
            .visiting
            .iter()
            .any(|(visiting, name)| *visiting == family && *name == key)
        {
            let mut chain: Vec<String> =
                self.visiting.iter().map(|(_, name)| name.clone()).collect();
            chain.push(key);
            return Err(fail(p, BindErrorKind::ReferenceCycle { chain }));
        }
        self.visiting.push((family, key.clone()));
        let path = format!("{} {key}", family.label());
        let bound = self.bind_named(family, value, &path);
        self.visiting.pop();
        let index = bound?;
        self.local.0[family.index()].insert(key.clone(), index);
        self.log.push((family, key));
        Ok(index)
    }

    fn bind_named(
        &mut self,
        family: NamedFamily,
        value: &Value,
        p: &str,
    ) -> Result<usize, BindError> {
        Ok(match family {
            NamedFamily::Table => self.table_direct(value, p)?.index(),
            NamedFamily::Predicate => self.condition_direct(value, p)?.index(),
            NamedFamily::Modifier => self.modifier_direct(value, p)?.index(),
            NamedFamily::SlotSource => self.slot_direct(value, p)?.index(),
            NamedFamily::IntProvider => self.int_direct(value, p)?.index(),
            NamedFamily::FloatProvider => self.float_direct(value, p)?.index(),
            NamedFamily::CookingFuel => self.cooking_fuel(value, p)?.index(),
        })
    }

    fn registry(
        &self,
        id: &Identifier,
        function: bool,
        p: &str,
        label: &'static str,
    ) -> Result<&'a dyn LootRegistry, BindError> {
        let sources = self.sources;
        sources
            .registered()
            .filter(|registry| registry.contains(id.as_str(), function))
            .ok_or_else(|| {
                fail(
                    &at(p, "type"),
                    BindErrorKind::UnknownKind {
                        registry: label,
                        id: id.to_string(),
                    },
                )
            })
    }

    pub(super) fn b_obj<'v>(&self, v: &'v Value, p: &str) -> Result<&'v Obj, BindError> {
        v.as_object().ok_or_else(|| wrong(p, "an object", v))
    }

    pub(super) fn b_bool(&mut self, v: &Value, p: &str) -> Result<bool, BindError> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Number(n) => Ok((int_value(n) as i8) != 0),
            other => Err(wrong(p, "a boolean", other)),
        }
    }

    pub(super) fn b_byte(&mut self, v: &Value, p: &str) -> Result<i8, BindError> {
        Ok(int_value(&number(v, p)?) as i8)
    }

    pub(super) fn b_int(&mut self, v: &Value, p: &str) -> Result<i32, BindError> {
        Ok(int_value(&number(v, p)?) as i32)
    }

    pub(super) fn b_long(&mut self, v: &Value, p: &str) -> Result<i64, BindError> {
        let n = number(v, p)?;
        if let Some(value) = n.as_i64() {
            return Ok(value);
        }
        if let Some(value) = n.as_u64() {
            return Ok(value as i64);
        }
        let value = n.as_f64().ok_or_else(|| {
            fail(
                p,
                BindErrorKind::OutOfRange {
                    detail: format!("{n} is not a long"),
                },
            )
        })?;
        Ok(value.trunc() as i128 as i64)
    }

    pub(super) fn b_float(&mut self, v: &Value, p: &str) -> Result<f32, BindError> {
        float_of(&number(v, p)?, p)
    }

    pub(super) fn b_int_in(
        &mut self,
        v: &Value,
        p: &str,
        min: i32,
        max: i32,
    ) -> Result<i32, BindError> {
        let value = self.b_int(v, p)?;
        if (min..=max).contains(&value) {
            return Ok(value);
        }
        Err(fail(
            p,
            BindErrorKind::OutOfRange {
                detail: format!("{value} is outside {min}..={max}"),
            },
        ))
    }

    pub(super) fn b_float_in(
        &mut self,
        v: &Value,
        p: &str,
        min: f32,
        max: f32,
    ) -> Result<f32, BindError> {
        let value = self.b_float(v, p)?;
        if (min..=max).contains(&value) {
            return Ok(value);
        }
        Err(fail(
            p,
            BindErrorKind::OutOfRange {
                detail: format!("{value} is outside {min}..={max}"),
            },
        ))
    }

    pub(super) fn b_str(
        &mut self,
        v: &Value,
        p: &str,
        max: Option<usize>,
    ) -> Result<Box<str>, BindError> {
        let Value::String(text) = v else {
            return Err(wrong(p, "a string", v));
        };
        if let Some(max) = max {
            let len = text.encode_utf16().count();
            if len > max {
                return Err(fail(p, BindErrorKind::TooLong { max, len }));
            }
        }
        Ok(text.as_str().into())
    }

    pub(super) fn b_id(&mut self, v: &Value, p: &str) -> Result<Identifier, BindError> {
        match v {
            Value::String(text) => identifier(text, p),
            other => Err(wrong(p, "an identifier string", other)),
        }
    }

    pub(super) fn b_json(&mut self, v: &Value, _p: &str) -> Result<Value, BindError> {
        Ok(v.clone())
    }

    /// `DataComponentPatch.CODEC`: each key, `!` or not, names a registered component type.
    pub(super) fn b_component_patch(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[(Identifier, ComponentEdit)]>, BindError> {
        let mut edits = Vec::new();
        for (key, value) in self.b_obj(v, p)? {
            let path = at(p, key);
            let removed = key.strip_prefix('!');
            let id = self.b_registry(
                &Value::String(removed.unwrap_or(key).to_owned()),
                &path,
                RegistryKind::DataComponentType,
            )?;
            let edit = if removed.is_some() {
                ComponentEdit::Remove
            } else if builtin_component_id(id.as_str()).is_some() {
                ComponentEdit::Vanilla(value.clone())
            } else {
                let refused = |reason| fail(&path, BindErrorKind::InvalidComponent { reason });
                let tag = json_to_tag(value).map_err(|error| refused(error.to_string()))?;
                validate_component_value(&tag).map_err(refused)?;
                ComponentEdit::Mod(tag)
            };
            edits.push((id, edit));
        }
        Ok(edits.into())
    }

    pub(super) fn b_enum<E: StrEnum>(&mut self, v: &Value, p: &str) -> Result<E, BindError> {
        let Value::String(text) = v else {
            return Err(wrong(p, "a string", v));
        };
        let found = if E::NAMESPACED {
            let id = identifier(text, p)?;
            E::from_id(id.as_str())
        } else {
            E::from_id(text)
        };
        found.ok_or_else(|| {
            fail(
                p,
                BindErrorKind::UnknownValue {
                    name: E::NAME,
                    value: text.clone(),
                },
            )
        })
    }

    pub(super) fn b_context_arg(
        &mut self,
        v: &Value,
        p: &str,
        set: ArgSet,
    ) -> Result<ContextArg, BindError> {
        let arg = self.b_enum::<ContextArg>(v, p)?;
        if set.members().contains(&arg) {
            Ok(arg)
        } else {
            Err(fail(p, BindErrorKind::ArgNotAllowed { arg, set }))
        }
    }

    pub(super) fn b_nbt_path(&mut self, v: &Value, p: &str) -> Result<NbtPath, BindError> {
        let Value::String(text) = v else {
            return Err(wrong(p, "an NBT path string", v));
        };
        ParsedNbtPath::parse(text).map_err(|error| {
            fail(
                p,
                BindErrorKind::InvalidNbtPath {
                    text: text.clone(),
                    key: error.key,
                },
            )
        })?;
        Ok(NbtPath(text.as_str().into()))
    }

    fn row(
        &self,
        registry: RowRegistry,
        label: &'static str,
        v: &Value,
        p: &str,
    ) -> Result<u32, BindError> {
        let Value::String(text) = v else {
            return Err(wrong(p, "an identifier string", v));
        };
        let id = identifier(text, p)?;
        self.sources.rows().row(registry, &id).ok_or_else(|| {
            fail(
                p,
                BindErrorKind::UnknownRow {
                    registry: label,
                    id: id.to_string(),
                },
            )
        })
    }

    pub(super) fn b_item(&mut self, v: &Value, p: &str) -> Result<ItemRow, BindError> {
        self.row(RowRegistry::ITEM, "item", v, p).map(ItemRow)
    }

    pub(super) fn b_block(&mut self, v: &Value, p: &str) -> Result<BlockRow, BindError> {
        self.row(RowRegistry::BLOCK, "block", v, p).map(BlockRow)
    }

    pub(super) fn b_registry(
        &mut self,
        v: &Value,
        p: &str,
        kind: RegistryKind,
    ) -> Result<Identifier, BindError> {
        let Value::String(text) = v else {
            return Err(wrong(p, "an identifier string", v));
        };
        let id = identifier(text, p)?;
        if self.entry_exists(kind, &id) {
            Ok(id)
        } else {
            Err(fail(
                p,
                BindErrorKind::UnknownEntry {
                    registry: kind,
                    id: id.to_string(),
                },
            ))
        }
    }

    fn entry_exists(&self, kind: RegistryKind, id: &Identifier) -> bool {
        match kind.row_registry() {
            Some(registry) => self.sources.rows().row(registry, id).is_some(),
            None => self.sources.has_entry(kind, id),
        }
    }

    pub(super) fn b_holder_set(
        &mut self,
        v: &Value,
        p: &str,
        kind: RegistryKind,
    ) -> Result<HolderSetRef, BindError> {
        let node = match v {
            Value::String(text) => match text.strip_prefix('#') {
                Some(tag) => self.holder_tag(tag, p, kind)?,
                None => self.holder_ids(std::slice::from_ref(v), p, kind)?,
            },
            Value::Array(items) => self.holder_ids(items, p, kind)?,
            other => return Err(wrong(p, "a holder set (id, #tag or list of ids)", other)),
        };
        let index = self.arenas.holders.push(node);
        Ok(HolderSetRef(
            u32::try_from(index).expect("holder set arena fits u32"),
        ))
    }

    fn holder_tag(
        &self,
        tag: &str,
        p: &str,
        kind: RegistryKind,
    ) -> Result<HolderSetNode, BindError> {
        let id = identifier(tag, p)?;
        if !self.sources.has_tag(kind, &id) {
            return Err(fail(
                p,
                BindErrorKind::UnknownTag {
                    registry: kind,
                    tag: id.to_string(),
                },
            ));
        }
        Ok(HolderSetNode {
            registry: kind,
            tag: Some(id),
            ids: Box::new([]),
            rows: Box::new([]),
        })
    }

    fn holder_ids(
        &self,
        items: &[Value],
        p: &str,
        kind: RegistryKind,
    ) -> Result<HolderSetNode, BindError> {
        let mut ids = Vec::with_capacity(items.len());
        let mut rows = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let path = format!("{p}[{index}]");
            let Value::String(text) = item else {
                return Err(wrong(&path, "an identifier string", item));
            };
            let id = identifier(text, &path)?;
            match kind.row_registry() {
                Some(registry) => match self.sources.rows().row(registry, &id) {
                    Some(row) => rows.push(row),
                    None => {
                        return Err(fail(
                            &path,
                            BindErrorKind::UnknownEntry {
                                registry: kind,
                                id: id.to_string(),
                            },
                        ));
                    }
                },
                None if !self.sources.has_entry(kind, &id) => {
                    return Err(fail(
                        &path,
                        BindErrorKind::UnknownEntry {
                            registry: kind,
                            id: id.to_string(),
                        },
                    ));
                }
                None => {}
            }
            ids.push(id);
        }
        Ok(HolderSetNode {
            registry: kind,
            tag: None,
            ids: ids.into(),
            rows: rows.into(),
        })
    }

    pub(super) fn b_list<T>(
        &mut self,
        v: &Value,
        p: &str,
        max: usize,
        non_empty: bool,
        mut f: impl FnMut(&mut Self, &Value, &str) -> Result<T, BindError>,
    ) -> Result<Box<[T]>, BindError> {
        let Value::Array(items) = v else {
            return Err(wrong(p, "a list", v));
        };
        if items.len() > max {
            return Err(fail(
                p,
                BindErrorKind::TooLong {
                    max,
                    len: items.len(),
                },
            ));
        }
        if non_empty && items.is_empty() {
            return Err(fail(p, BindErrorKind::Empty));
        }
        let mut out = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            out.push(f(self, item, &format!("{p}[{index}]"))?);
        }
        Ok(out.into())
    }

    pub(super) fn b_map<K, V>(
        &mut self,
        v: &Value,
        p: &str,
        mut key: impl FnMut(&mut Self, &Value, &str) -> Result<K, BindError>,
        mut value: impl FnMut(&mut Self, &Value, &str) -> Result<V, BindError>,
    ) -> Result<Box<[(K, V)]>, BindError> {
        let Value::Object(entries) = v else {
            return Err(wrong(p, "an object", v));
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, entry) in entries {
            let path = at(p, name);
            let k = key(self, &Value::String(name.clone()), &path)?;
            let val = value(self, entry, &path)?;
            out.push((k, val));
        }
        Ok(out.into())
    }

    pub(super) fn b_standalone<T>(
        &mut self,
        v: &Value,
        p: &str,
        max: usize,
        f: impl FnMut(&mut Self, &Value, &str) -> Result<T, BindError>,
    ) -> Result<StandAlone<T>, BindError> {
        let obj = self.b_obj(v, p)?;
        let values = self.b_list(req(obj, "values", p)?, &at(p, "values"), max, false, f)?;
        let operation = self.b_list_op(obj, p, max)?;
        Ok(StandAlone { values, operation })
    }

    pub(super) fn b_list_op(
        &mut self,
        obj: &Obj,
        p: &str,
        max: usize,
    ) -> Result<ListOp, BindError> {
        let mode = self.b_enum::<ListMode>(req(obj, "mode", p)?, &at(p, "mode"))?;
        let offset = match (mode, opt(obj, "offset")) {
            (ListMode::Insert | ListMode::ReplaceSection, Some(v)) => {
                self.b_int_in(v, &at(p, "offset"), 0, i32::MAX)?
            }
            _ => 0,
        };
        Ok(match mode {
            ListMode::ReplaceAll => ListOp::ReplaceAll,
            ListMode::Append => ListOp::Append,
            ListMode::Insert => ListOp::Insert { offset },
            ListMode::ReplaceSection => {
                let size = match opt(obj, "size") {
                    Some(v) => {
                        let path = at(p, "size");
                        let size = self.b_int_in(v, &path, 0, i32::MAX)?;
                        if usize::try_from(size).is_ok_and(|size| size > max) {
                            return Err(fail(
                                &path,
                                BindErrorKind::OutOfRange {
                                    detail: format!(
                                        "Size value too large: {size}, max size is {max}"
                                    ),
                                },
                            ));
                        }
                        Some(size)
                    }
                    None => None,
                };
                ListOp::ReplaceSection { offset, size }
            }
        })
    }

    fn b_set<T>(
        &mut self,
        v: &Value,
        p: &str,
        mut f: impl FnMut(&mut Self, &Value, &str) -> Result<T, BindError>,
    ) -> Result<Box<[T]>, BindError> {
        match v {
            Value::String(text) if text.starts_with('#') => Err(fail(
                p,
                BindErrorKind::Unsupported {
                    what: "a tag of a loot data registry",
                },
            )),
            Value::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for (index, item) in items.iter().enumerate() {
                    out.push(f(self, item, &format!("{p}[{index}]"))?);
                }
                Ok(out.into())
            }
            single => Ok(Box::new([f(self, single, p)?])),
        }
    }

    pub(super) fn const_int(&mut self, value: i32) -> IntId {
        IntId::at(self.arenas.ints.push(IntBody::Constant { value }))
    }

    pub(super) fn const_float(&mut self, value: f32) -> FloatId {
        FloatId::at(self.arenas.floats.push(FloatBody::Constant { value }))
    }

    pub(super) fn b_int_provider(&mut self, v: &Value, p: &str) -> Result<IntId, BindError> {
        match v {
            Value::String(text) => Ok(IntId::at(self.named(NamedFamily::IntProvider, text, p)?)),
            other => self.int_direct(other, p),
        }
    }

    fn int_direct(&mut self, v: &Value, p: &str) -> Result<IntId, BindError> {
        match v {
            Value::Number(_) | Value::Bool(_) => {
                let value = self.b_int(v, p)?;
                Ok(self.const_int(value))
            }
            Value::Object(obj) => {
                let id = type_id(obj, p)?;
                let kind = IntProviderKind::from_id(id.as_str()).ok_or_else(|| {
                    fail(
                        &at(p, "type"),
                        BindErrorKind::UnknownKind {
                            registry: "int provider type",
                            id: id.to_string(),
                        },
                    )
                })?;
                let body = self.bind_int_body(kind, obj, p)?;
                Ok(IntId::at(self.arenas.ints.push(body)))
            }
            other => Err(wrong(p, "an int provider (number, object or id)", other)),
        }
    }

    pub(super) fn b_float_provider(&mut self, v: &Value, p: &str) -> Result<FloatId, BindError> {
        match v {
            Value::String(text) => Ok(FloatId::at(self.named(
                NamedFamily::FloatProvider,
                text,
                p,
            )?)),
            other => self.float_direct(other, p),
        }
    }

    fn float_direct(&mut self, v: &Value, p: &str) -> Result<FloatId, BindError> {
        match v {
            Value::Number(_) | Value::Bool(_) => {
                let value = self.b_float(v, p)?;
                Ok(self.const_float(value))
            }
            Value::Object(obj) => {
                let kind = if opt(obj, "type").is_none() {
                    FloatProviderKind::Uniform
                } else {
                    let id = type_id(obj, p)?;
                    FloatProviderKind::from_id(id.as_str()).ok_or_else(|| {
                        fail(
                            &at(p, "type"),
                            BindErrorKind::UnknownKind {
                                registry: "float provider type",
                                id: id.to_string(),
                            },
                        )
                    })?
                };
                let body = self.bind_float_body(kind, obj, p)?;
                Ok(FloatId::at(self.arenas.floats.push(body)))
            }
            other => Err(wrong(p, "a float provider (number, object or id)", other)),
        }
    }

    pub(super) fn b_int_providers(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[IntId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.b_int_provider(v, p))
    }

    pub(super) fn b_float_providers(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[FloatId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.b_float_provider(v, p))
    }

    pub(super) fn b_color_provider(&mut self, v: &Value, p: &str) -> Result<IntId, BindError> {
        let Value::Array(items) = v else {
            return self.b_int_provider(v, p);
        };
        if items.len() != 3 {
            return Err(fail(
                p,
                BindErrorKind::OutOfRange {
                    detail: format!("a color vector needs 3 floats, got {}", items.len()),
                },
            ));
        }
        let mut channels = [0_i32; 3];
        for (index, item) in items.iter().enumerate() {
            channels[index] = color_channel(self.b_float(item, &format!("{p}[{index}]"))?);
        }
        let [red, green, blue] = channels;
        let argb = (255 << 24) | ((red & 0xFF) << 16) | ((green & 0xFF) << 8) | (blue & 0xFF);
        Ok(self.const_int(argb))
    }

    pub(super) fn b_int_range(&mut self, v: &Value, p: &str) -> Result<IntRange, BindError> {
        let mark = self.mark();
        let first = match self.b_int_provider(v, p) {
            Ok(id) => return Ok(IntRange::Point(id)),
            Err(error) => error,
        };
        self.rewind(mark);
        let mark = self.mark();
        match self.int_line(v, p) {
            Ok(line) => Ok(line),
            Err(second) => {
                self.rewind(mark);
                Err(fail(
                    p,
                    BindErrorKind::Either {
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                ))
            }
        }
    }

    fn int_line(&mut self, v: &Value, p: &str) -> Result<IntRange, BindError> {
        let obj = self.b_obj(v, p)?;
        let min = match opt(obj, "min") {
            Some(v) => Some(self.b_int_provider(v, &at(p, "min"))?),
            None => None,
        };
        let max = match opt(obj, "max") {
            Some(v) => Some(self.b_int_provider(v, &at(p, "max"))?),
            None => None,
        };
        Ok(IntRange::Line { min, max })
    }

    pub(super) fn b_float_range(&mut self, v: &Value, p: &str) -> Result<FloatRange, BindError> {
        if matches!(v, Value::Object(obj) if opt(obj, "type").is_none()) {
            return self.float_line(v, p);
        }
        let mark = self.mark();
        let first = match self.b_float_provider(v, p) {
            Ok(id) => return Ok(FloatRange::Point(id)),
            Err(error) => error,
        };
        self.rewind(mark);
        let mark = self.mark();
        match self.float_line(v, p) {
            Ok(line) => Ok(line),
            Err(second) => {
                self.rewind(mark);
                Err(fail(
                    p,
                    BindErrorKind::Either {
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                ))
            }
        }
    }

    fn float_line(&mut self, v: &Value, p: &str) -> Result<FloatRange, BindError> {
        let obj = self.b_obj(v, p)?;
        let min = match opt(obj, "min") {
            Some(v) => Some(self.b_float_provider(v, &at(p, "min"))?),
            None => None,
        };
        let max = match opt(obj, "max") {
            Some(v) => Some(self.b_float_provider(v, &at(p, "max"))?),
            None => None,
        };
        Ok(FloatRange::Line { min, max })
    }

    pub(super) fn b_level_value(&mut self, v: &Value, p: &str) -> Result<LevelValueId, BindError> {
        let body = match v {
            Value::Number(_) | Value::Bool(_) => LevelValueBody::Constant {
                value: self.b_float(v, p)?,
            },
            Value::Object(obj) => {
                let id = type_id(obj, p)?;
                let kind = if id.as_str() == LevelBasedValueKind::Constant.id() {
                    Some(LevelBasedValueKind::Constant)
                } else {
                    LevelBasedValueKind::from_id(id.as_str())
                };
                let kind = kind.ok_or_else(|| {
                    fail(
                        &at(p, "type"),
                        BindErrorKind::UnknownKind {
                            registry: "level based value type",
                            id: id.to_string(),
                        },
                    )
                })?;
                self.bind_level_body(kind, obj, p)?
            }
            other => return Err(wrong(p, "a level based value (number or object)", other)),
        };
        Ok(LevelValueId::at(self.arenas.levels.push(body)))
    }

    pub(super) fn b_value_effect(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<ValueEffectId, BindError> {
        let obj = self.b_obj(v, p)?;
        let id = type_id(obj, p)?;
        let Some(kind) = ValueEffectKind::from_id(id.as_str()) else {
            if id.namespace() == "minecraft" {
                return Err(fail(
                    &at(p, "type"),
                    BindErrorKind::UnknownKind {
                        registry: "enchantment value effect type",
                        id: id.to_string(),
                    },
                ));
            }
            // A mod's value effect is bound and run by its codec in sunrise-items, so the loot tree holds an identity node.
            let identity = ValueEffectBody::AllOf {
                effects: Box::default(),
            };
            return Ok(ValueEffectId::at(self.arenas.effects.push(identity)));
        };
        let body = self.bind_effect_body(kind, obj, p)?;
        Ok(ValueEffectId::at(self.arenas.effects.push(body)))
    }

    pub(super) fn b_condition(&mut self, v: &Value, p: &str) -> Result<ConditionId, BindError> {
        match v {
            Value::String(text) => Ok(ConditionId::at(self.named(
                NamedFamily::Predicate,
                text,
                p,
            )?)),
            other => self.condition_direct(other, p),
        }
    }

    fn condition_direct(&mut self, v: &Value, p: &str) -> Result<ConditionId, BindError> {
        let obj = self.b_obj(v, p)?;
        let id = type_id(obj, p)?;
        let body = match LootConditionKind::from_id(id.as_str()) {
            Some(kind) => self.bind_condition_body(kind, obj, p)?,
            None => {
                let registry = self.registry(&id, false, p, "loot condition type")?;
                let decoded = registry
                    .decode_condition(id.as_str(), v)
                    .map_err(|reason| {
                        fail(
                            p,
                            BindErrorKind::Registered {
                                kind: id.to_string(),
                                reason,
                            },
                        )
                    })?;
                ConditionBody::Registered(RegisteredCondition {
                    kind: id,
                    location: Arc::from(p),
                    referenced_params: decoded.referenced_params.into(),
                    rule: decoded.rule,
                })
            }
        };
        Ok(ConditionId::at(
            self.arenas.conditions.push(ConditionNode { body }),
        ))
    }

    pub(super) fn b_conditions(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[ConditionId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.b_condition(v, p))
    }

    pub(super) fn b_modifier(&mut self, v: &Value, p: &str) -> Result<FunctionId, BindError> {
        match v {
            Value::String(text) => Ok(FunctionId::at(self.named(
                NamedFamily::Modifier,
                text,
                p,
            )?)),
            other => self.modifier_direct(other, p),
        }
    }

    fn modifier_direct(&mut self, v: &Value, p: &str) -> Result<FunctionId, BindError> {
        match v {
            Value::Object(_) => self.function_direct(v, p),
            Value::Array(_) => {
                let functions = self.b_modifiers(v, p)?;
                Ok(self.push_function(FunctionNode {
                    condition: None,
                    body: FunctionBody::Sequence { functions },
                }))
            }
            other => Err(wrong(p, "an item modifier (object, list or id)", other)),
        }
    }

    fn push_function(&mut self, node: FunctionNode) -> FunctionId {
        FunctionId::at(self.arenas.functions.push(node))
    }

    fn function_element(&mut self, v: &Value, p: &str) -> Result<FunctionId, BindError> {
        match v {
            Value::String(text) => Ok(FunctionId::at(self.named(
                NamedFamily::Modifier,
                text,
                p,
            )?)),
            other => self.function_direct(other, p),
        }
    }

    pub(super) fn b_modifiers(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[FunctionId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.function_element(v, p))
    }

    fn function_direct(&mut self, v: &Value, p: &str) -> Result<FunctionId, BindError> {
        let obj = self.b_obj(v, p)?;
        let id = type_id(obj, p)?;
        let node = match LootFunctionKind::from_id(id.as_str()) {
            Some(kind) => {
                let condition = self.function_condition(obj, p)?;
                FunctionNode {
                    condition,
                    body: self.bind_function_body(kind, obj, p)?,
                }
            }
            None => {
                let registry = self.registry(&id, true, p, "loot function type")?;
                let condition = if registry.conditional(id.as_str()) {
                    self.function_condition(obj, p)?
                } else {
                    None
                };
                let decoded = registry.decode_function(id.as_str(), v).map_err(|reason| {
                    fail(
                        p,
                        BindErrorKind::Registered {
                            kind: id.to_string(),
                            reason,
                        },
                    )
                })?;
                FunctionNode {
                    condition,
                    body: FunctionBody::Registered(RegisteredFunction {
                        kind: id,
                        location: Arc::from(p),
                        referenced_params: decoded.referenced_params.into(),
                        rule: decoded.rule,
                    }),
                }
            }
        };
        Ok(self.push_function(node))
    }

    fn function_condition(&mut self, obj: &Obj, p: &str) -> Result<Option<ConditionId>, BindError> {
        match opt(obj, "condition") {
            Some(v) => Ok(Some(self.b_condition(v, &at(p, "condition"))?)),
            None => Ok(None),
        }
    }

    fn entry_direct(&mut self, v: &Value, p: &str) -> Result<EntryId, BindError> {
        let obj = self.b_obj(v, p)?;
        let id = type_id(obj, p)?;
        let kind = LootEntryKind::from_id(id.as_str()).ok_or_else(|| {
            fail(
                &at(p, "type"),
                BindErrorKind::UnknownKind {
                    registry: "loot pool entry type",
                    id: id.to_string(),
                },
            )
        })?;
        let condition = match opt(obj, "condition") {
            Some(v) => Some(self.b_condition(v, &at(p, "condition"))?),
            None => None,
        };
        let modifier = match opt(obj, "modifier") {
            Some(v) => Some(self.b_modifier(v, &at(p, "modifier"))?),
            None => None,
        };
        let body = self.bind_entry_body(kind, obj, p)?;
        Ok(EntryId::at(self.arenas.entries.push(EntryNode {
            condition,
            modifier,
            body,
        })))
    }

    pub(super) fn b_entries(&mut self, v: &Value, p: &str) -> Result<Box<[EntryId]>, BindError> {
        self.b_list(v, p, usize::MAX, false, |s, v, p| s.entry_direct(v, p))
    }

    fn pool_direct(&mut self, v: &Value, p: &str) -> Result<PoolId, BindError> {
        let obj = self.b_obj(v, p)?;
        let entries = self.b_entries(req(obj, "entries", p)?, &at(p, "entries"))?;
        let condition = match opt(obj, "condition") {
            Some(v) => Some(self.b_condition(v, &at(p, "condition"))?),
            None => None,
        };
        let modifier = match opt(obj, "modifier") {
            Some(v) => Some(self.b_modifier(v, &at(p, "modifier"))?),
            None => None,
        };
        let rolls = self.b_int_provider(req(obj, "rolls", p)?, &at(p, "rolls"))?;
        let bonus_rolls = match opt(obj, "bonus_rolls") {
            Some(v) => self.b_float_provider(v, &at(p, "bonus_rolls"))?,
            None => self.const_float(0.0),
        };
        Ok(PoolId::at(self.arenas.pools.push(PoolNode {
            entries,
            condition,
            modifier,
            rolls,
            bonus_rolls,
        })))
    }

    fn table_direct(&mut self, v: &Value, p: &str) -> Result<TableId, BindError> {
        let obj = self.b_obj(v, p)?;
        let param_set = match opt(obj, "type") {
            Some(Value::String(text)) => Identifier::parse(text)
                .ok()
                .filter(|id| self.sources.has_param_set(id)),
            _ => None,
        };
        let random_sequence = match opt(obj, "random_sequence") {
            Some(v) => Some(self.b_id(v, &at(p, "random_sequence"))?),
            None => None,
        };
        let pools = match opt(obj, "pools") {
            Some(v) => self.b_list(v, &at(p, "pools"), usize::MAX, false, |s, v, p| {
                s.pool_direct(v, p)
            })?,
            None => Box::new([]),
        };
        let modifier = match opt(obj, "modifier") {
            Some(v) => Some(self.b_modifier(v, &at(p, "modifier"))?),
            None => None,
        };
        Ok(TableId::at(self.arenas.tables.push(TableNode {
            param_set,
            random_sequence,
            pools,
            modifier,
        })))
    }

    fn table_ref_or_direct(&mut self, v: &Value, p: &str) -> Result<TableId, BindError> {
        match v {
            Value::String(text) => Ok(TableId::at(self.named(NamedFamily::Table, text, p)?)),
            other => self.table_direct(other, p),
        }
    }

    pub(super) fn b_tables(&mut self, v: &Value, p: &str) -> Result<Box<[TableId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.table_ref_or_direct(v, p))
    }

    pub(super) fn b_slot_source(&mut self, v: &Value, p: &str) -> Result<SlotSourceId, BindError> {
        match v {
            Value::String(text) => Ok(SlotSourceId::at(self.named(
                NamedFamily::SlotSource,
                text,
                p,
            )?)),
            other => self.slot_direct(other, p),
        }
    }

    fn slot_direct(&mut self, v: &Value, p: &str) -> Result<SlotSourceId, BindError> {
        let body = match v {
            Value::Array(_) => SlotSourceBody::Group {
                terms: self.b_slot_sources(v, p)?,
            },
            Value::Object(obj) => {
                let id = type_id(obj, p)?;
                let kind = SlotSourceKind::from_id(id.as_str()).ok_or_else(|| {
                    fail(
                        &at(p, "type"),
                        BindErrorKind::UnknownKind {
                            registry: "slot source type",
                            id: id.to_string(),
                        },
                    )
                })?;
                self.bind_slot_body(kind, obj, p)?
            }
            other => return Err(wrong(p, "a slot source (object, list or id)", other)),
        };
        Ok(SlotSourceId::at(self.arenas.slots.push(body)))
    }

    fn slot_element(&mut self, v: &Value, p: &str) -> Result<SlotSourceId, BindError> {
        match v {
            Value::Array(_) => Err(wrong(p, "a slot source object or id", v)),
            other => self.b_slot_source(other, p),
        }
    }

    pub(super) fn b_slot_sources(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<Box<[SlotSourceId]>, BindError> {
        self.b_set(v, p, |s, v, p| s.slot_element(v, p))
    }

    fn cooking_fuel(&mut self, v: &Value, p: &str) -> Result<CookingFuelId, BindError> {
        let obj = self.b_obj(v, p)?;
        let burn_path = at(p, "burn_time");
        let burn_time = match req(obj, "burn_time", p)? {
            Value::String(text) => ResolvableInt::Reference(IntId::at(self.named(
                NamedFamily::IntProvider,
                text,
                &burn_path,
            )?)),
            other => ResolvableInt::Constant(self.b_int(other, &burn_path)?),
        };
        let speed_path = at(p, "speed_multiplier");
        let speed_multiplier = match req(obj, "speed_multiplier", p)? {
            Value::String(text) => ResolvableFloat::Reference(FloatId::at(self.named(
                NamedFamily::FloatProvider,
                text,
                &speed_path,
            )?)),
            other => ResolvableFloat::Constant(self.b_float(other, &speed_path)?),
        };
        Ok(CookingFuelId::at(self.arenas.fuels.push(CookingFuelNode {
            burn_time,
            speed_multiplier,
        })))
    }

    pub(super) fn b_nbt_provider(&mut self, v: &Value, p: &str) -> Result<NbtProvider, BindError> {
        match v {
            Value::String(_) => Ok(NbtProvider::Context(self.b_context_arg(
                v,
                p,
                ArgSet::EntityOrBlock,
            )?)),
            Value::Object(obj) => {
                let id = type_id(obj, p)?;
                match id.as_str() {
                    "minecraft:storage" => Ok(NbtProvider::Storage(
                        self.b_id(req(obj, "source", p)?, &at(p, "source"))?,
                    )),
                    "minecraft:context" => Ok(NbtProvider::Context(self.b_context_arg(
                        req(obj, "target", p)?,
                        &at(p, "target"),
                        ArgSet::EntityOrBlock,
                    )?)),
                    _ => Err(fail(
                        &at(p, "type"),
                        BindErrorKind::UnknownKind {
                            registry: "nbt provider type",
                            id: id.to_string(),
                        },
                    )),
                }
            }
            other => Err(wrong(p, "an NBT provider (string or object)", other)),
        }
    }

    pub(super) fn b_score_name(&mut self, v: &Value, p: &str) -> Result<ScoreName, BindError> {
        match v {
            Value::String(_) => Ok(ScoreName::Context(self.b_enum::<EntityTarget>(v, p)?)),
            Value::Object(obj) => {
                let id = type_id(obj, p)?;
                match id.as_str() {
                    "minecraft:fixed" => Ok(ScoreName::Fixed(self.b_str(
                        req(obj, "name", p)?,
                        &at(p, "name"),
                        None,
                    )?)),
                    "minecraft:context" => Ok(ScoreName::Context(
                        self.b_enum::<EntityTarget>(req(obj, "target", p)?, &at(p, "target"))?,
                    )),
                    _ => Err(fail(
                        &at(p, "type"),
                        BindErrorKind::UnknownKind {
                            registry: "score provider type",
                            id: id.to_string(),
                        },
                    )),
                }
            }
            other => Err(wrong(p, "a score name provider (string or object)", other)),
        }
    }

    pub(super) fn b_stored_number(
        &mut self,
        obj: &Obj,
        p: &str,
    ) -> Result<StoredNumber, BindError> {
        Ok(StoredNumber {
            storage: self.b_id(req(obj, "storage", p)?, &at(p, "storage"))?,
            path: self.b_nbt_path(req(obj, "path", p)?, &at(p, "path"))?,
        })
    }

    pub(super) fn b_bonus_formula(
        &mut self,
        obj: &Obj,
        p: &str,
    ) -> Result<BonusFormula, BindError> {
        let kind = self.b_enum::<BonusFormulaKind>(req(obj, "formula", p)?, &at(p, "formula"))?;
        let params_path = at(p, "parameters");
        let empty = Obj::new();
        let params = match opt(obj, "parameters") {
            Some(v) => self.b_obj(v, &params_path)?,
            None => &empty,
        };
        Ok(match kind {
            BonusFormulaKind::OreDrops => BonusFormula::OreDrops,
            BonusFormulaKind::UniformBonusCount => BonusFormula::UniformBonusCount {
                bonus_multiplier: self.b_int(
                    req(params, "bonusMultiplier", &params_path)?,
                    &at(&params_path, "bonusMultiplier"),
                )?,
            },
            BonusFormulaKind::BinomialWithBonusCount => BonusFormula::BinomialWithBonusCount {
                extra: self.b_int(
                    req(params, "extra", &params_path)?,
                    &at(&params_path, "extra"),
                )?,
                probability: self.b_float(
                    req(params, "probability", &params_path)?,
                    &at(&params_path, "probability"),
                )?,
            },
        })
    }

    pub(super) fn b_offsets(&mut self, obj: &Obj, p: &str) -> Result<BlockOffset, BindError> {
        let mut axis = |name: &str| -> Result<i32, BindError> {
            match opt(obj, name) {
                Some(v) => self.b_int(v, &at(p, name)),
                None => Ok(0),
            }
        };
        Ok(BlockOffset {
            x: axis("offsetX")?,
            y: axis("offsetY")?,
            z: axis("offsetZ")?,
        })
    }

    /// `BlockPredicate.MAP_CODEC`, read from the fields of the object that inlines it.
    pub(super) fn b_block_predicate(
        &mut self,
        obj: &Obj,
        p: &str,
    ) -> Result<BlockPredicate, BindError> {
        let blocks = match opt(obj, "blocks") {
            Some(v) => Some(self.b_block_set(v, &at(p, "blocks"))?),
            None => None,
        };
        let state = match opt(obj, "state") {
            Some(v) => self.b_map(
                v,
                &at(p, "state"),
                |s, v, p| s.b_str(v, p, None),
                |s, v, p| s.b_state_value(v, p),
            )?,
            None => Box::new([]),
        };
        let nbt = match opt(obj, "nbt") {
            Some(v) => Some(self.b_compound_lenient(v, &at(p, "nbt"))?),
            None => None,
        };
        Ok(BlockPredicate {
            blocks,
            state: state
                .into_vec()
                .into_iter()
                .map(|(name, value)| StatePropertyMatcher { name, value })
                .collect(),
            nbt,
            components: self.b_component_matchers(obj, p)?,
        })
    }

    /// `DataComponentMatchers`: its `components` and `predicates` maps, or `None` when both are absent or empty.
    fn b_component_matchers(&mut self, obj: &Obj, p: &str) -> Result<Option<Value>, BindError> {
        let mut matchers = Obj::new();
        for name in ["components", "predicates"] {
            if let Some(v) = opt(obj, name) {
                let map = self.b_obj(v, &at(p, name))?;
                if !map.is_empty() {
                    matchers.insert(name.to_owned(), v.clone());
                }
            }
        }
        Ok((!matchers.is_empty()).then_some(Value::Object(matchers)))
    }

    /// `RegistryCodecs.holderSet(BLOCK)`: `#tag`, one id or a list of ids, each bound to its row.
    fn b_block_set(&mut self, v: &Value, p: &str) -> Result<BlockSet, BindError> {
        match v {
            Value::String(text) => match text.strip_prefix('#') {
                Some(tag) => {
                    let tag = identifier(tag, p)?;
                    if self.sources.has_row_tag(RowRegistry::BLOCK, &tag) {
                        Ok(BlockSet::Tag(tag))
                    } else {
                        Err(fail(
                            p,
                            BindErrorKind::UnknownRow {
                                registry: "block tag",
                                id: tag.to_string(),
                            },
                        ))
                    }
                }
                None => Ok(BlockSet::Rows(Box::new([self.b_block(v, p)?]))),
            },
            Value::Array(_) => Ok(BlockSet::Rows(self.b_list(
                v,
                p,
                usize::MAX,
                false,
                |s, v, p| s.b_block(v, p),
            )?)),
            other => Err(wrong(p, "a block set (id, #tag or list of ids)", other)),
        }
    }

    /// `ValueMatcher.CODEC`: `Codec.either(ExactMatcher, RangedMatcher)`, exact first.
    fn b_state_value(&mut self, v: &Value, p: &str) -> Result<StateValueMatcher, BindError> {
        let first = match self.b_str(v, p, None) {
            Ok(value) => return Ok(StateValueMatcher::Exact(value)),
            Err(error) => error,
        };
        let range = self.b_obj(v, p).and_then(|obj| {
            let min = match opt(obj, "min") {
                Some(v) => Some(self.b_str(v, &at(p, "min"), None)?),
                None => None,
            };
            let max = match opt(obj, "max") {
                Some(v) => Some(self.b_str(v, &at(p, "max"), None)?),
                None => None,
            };
            Ok(StateValueMatcher::Range { min, max })
        });
        range.map_err(|second| {
            fail(
                p,
                BindErrorKind::Either {
                    first: Box::new(first),
                    second: Box::new(second),
                },
            )
        })
    }

    /// `TagParser.LENIENT_CODEC`: an SNBT string that parses fully to a compound, else a compound object.
    fn b_compound_lenient(&mut self, v: &Value, p: &str) -> Result<Compound, BindError> {
        match v {
            Value::String(text) => {
                let invalid = |detail: String| fail(p, BindErrorKind::OutOfRange { detail });
                let (tag, used) = parse_snbt(text).map_err(invalid)?;
                let rest = text.get(used..).unwrap_or_default();
                if !rest.chars().all(|c| snbt_whitespace(u32::from(c))) {
                    return Err(invalid(format!("trailing data after SNBT: {rest}")));
                }
                match tag {
                    Tag::Compound(compound) => Ok(compound),
                    _ => Err(invalid(format!("Expected compound tag, got {text}"))),
                }
            }
            Value::Object(obj) => json_to_compound(obj).map_err(|error| {
                fail(
                    p,
                    BindErrorKind::OutOfRange {
                        detail: error.to_string(),
                    },
                )
            }),
            other => Err(wrong(p, "an SNBT string or a compound", other)),
        }
    }

    fn b_conditional_effect(
        &mut self,
        v: &Value,
        p: &str,
    ) -> Result<ConditionalValueEffect, BindError> {
        let obj = self.b_obj(v, p)?;
        let effect = self.b_value_effect(req(obj, "effect", p)?, &at(p, "effect"))?;
        let requirements = match opt(obj, "requirements") {
            Some(v) => Some(self.b_condition(v, &at(p, "requirements"))?),
            None => None,
        };
        Ok(ConditionalValueEffect {
            effect,
            requirements,
        })
    }

    fn b_targeted_effect(&mut self, v: &Value, p: &str) -> Result<TargetedValueEffect, BindError> {
        let obj = self.b_obj(v, p)?;
        let enchanted_path = at(p, "enchanted");
        let enchanted =
            self.b_enum::<EnchantmentTarget>(req(obj, "enchanted", p)?, &enchanted_path)?;
        if enchanted == EnchantmentTarget::DamagingEntity {
            return Err(fail(
                &enchanted_path,
                BindErrorKind::UnknownValue {
                    name: "non-damage EnchantmentTarget",
                    value: enchanted.id().to_owned(),
                },
            ));
        }
        let effect = self.b_value_effect(req(obj, "effect", p)?, &at(p, "effect"))?;
        let requirements = match opt(obj, "requirements") {
            Some(v) => Some(self.b_condition(v, &at(p, "requirements"))?),
            None => None,
        };
        Ok(TargetedValueEffect {
            enchanted,
            affected: EnchantmentTarget::Victim,
            effect,
            requirements,
        })
    }

    /// Binds the 19 value-effect components of an enchantment's `effects` object, in its own order.
    fn bind_enchantment_effects(
        &mut self,
        effects: &Value,
        p: &str,
    ) -> Result<EnchantmentEffects, BindError> {
        let obj = self.b_obj(effects, p)?;
        let mut components = Vec::new();
        for (name, value) in obj {
            let Some((_, shape)) = VALUE_EFFECT_COMPONENTS
                .iter()
                .find(|(id, _)| *id == name.as_str())
            else {
                continue;
            };
            let path = at(p, name);
            let component =
                match shape {
                    ValueEffectShape::Conditional => EnchantmentValueComponent::Conditional(
                        self.b_list(value, &path, usize::MAX, false, |s, v, p| {
                            s.b_conditional_effect(v, p)
                        })?,
                    ),
                    ValueEffectShape::Targeted => EnchantmentValueComponent::Targeted(
                        self.b_list(value, &path, usize::MAX, false, |s, v, p| {
                            s.b_targeted_effect(v, p)
                        })?,
                    ),
                    ValueEffectShape::Direct => {
                        EnchantmentValueComponent::Direct(self.b_value_effect(value, &path)?)
                    }
                };
            components.push((identifier(name, &path)?, component));
        }
        Ok(EnchantmentEffects {
            components: components.into(),
        })
    }
}

#[cfg(test)]
mod read_needs_tests {
    use super::*;
    use serde_json::json;

    struct NoRows;

    impl RegistryRows for NoRows {
        fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
            None
        }
        fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
            false
        }
    }

    impl GenerationSources for NoRows {
        fn rows(&self) -> &dyn RegistryRows {
            self
        }
        fn has_entry(&self, _: RegistryKind, _: &Identifier) -> bool {
            false
        }
        fn has_tag(&self, _: RegistryKind, _: &Identifier) -> bool {
            false
        }
        fn has_row_tag(&self, _: RowRegistry, _: &Identifier) -> bool {
            false
        }
        fn has_param_set(&self, _: &Identifier) -> bool {
            false
        }
        fn registered(&self) -> Option<&dyn LootRegistry> {
            None
        }
    }

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).expect("a test id")
    }

    fn entity(predicate: Value) -> Value {
        json!({"type": "minecraft:entity_properties", "entity": "this", "predicate": predicate})
    }

    fn table(condition: Option<Value>, modifier: Option<Value>) -> Value {
        let mut entry = json!({"type": "minecraft:empty"});
        if let Some(condition) = condition {
            entry["condition"] = condition;
        }
        if let Some(modifier) = modifier {
            entry["modifier"] = modifier;
        }
        json!({"pools": [{"rolls": 1, "entries": [entry]}]})
    }

    fn bound(tables: &[(&str, Value)], predicates: &[(&str, Value)]) -> LootGeneration {
        let mut named = NamedValues::default();
        for (name, value) in tables {
            named.insert(NamedFamily::Table, &id(name), value.clone());
        }
        for (name, value) in predicates {
            named.insert(NamedFamily::Predicate, &id(name), value.clone());
        }
        LootGeneration::bind(&named, &NoRows).expect("the test data binds")
    }

    fn table_needs(generation: &LootGeneration, name: &str) -> LootReadNeeds {
        let table = generation.table_id(&id(name)).expect("a bound table");
        generation.table_read_needs(table)
    }

    fn predicate_needs(generation: &LootGeneration, name: &str) -> LootReadNeeds {
        let predicate = generation
            .predicate_id(&id(name))
            .expect("a bound predicate");
        generation.predicate_read_needs(predicate)
    }

    const NBT_AND_RELATIONS: LootReadNeeds = LootReadNeeds::ALL;

    #[test]
    fn plain_tables_and_predicates_read_nothing_past_live_facts() {
        let generation = bound(
            &[(
                "test:plain",
                table(
                    Some(json!({"type": "minecraft:random_chance", "chance": 0.5})),
                    Some(
                        json!([{"type": "minecraft:set_count", "count": {"type": "minecraft:uniform", "min": 1, "max": 3}},
                           {"type": "minecraft:copy_name", "source": "block_entity"}]),
                    ),
                ),
            )],
            &[
                ("test:killed", json!({"type": "minecraft:killed_by_player"})),
                (
                    "test:typed",
                    entity(
                        json!({"minecraft:entity_type": "minecraft:zombie", "flags": {"is_on_fire": true}}),
                    ),
                ),
            ],
        );
        assert_eq!(table_needs(&generation, "test:plain"), LootReadNeeds::NONE);
        assert_eq!(
            predicate_needs(&generation, "test:killed"),
            LootReadNeeds::NONE
        );
        assert_eq!(
            predicate_needs(&generation, "test:typed"),
            LootReadNeeds::NONE
        );
    }

    #[test]
    fn entity_predicates_read_nbt_and_relations_by_their_parts() {
        let generation = bound(
            &[],
            &[
                ("test:nbt", entity(json!({"minecraft:nbt": "{Silent:1b}"}))),
                (
                    "test:vehicle",
                    entity(json!({"vehicle": {"minecraft:entity_type": "minecraft:oak_boat"}})),
                ),
                ("test:passenger", entity(json!({"passenger": {}}))),
                (
                    "test:targeted",
                    entity(
                        json!({"targeted_entity": {"minecraft:entity_type": "minecraft:player"}}),
                    ),
                ),
                (
                    "test:rider_nbt",
                    entity(json!({"vehicle": {"nbt": "{Silent:1b}"}})),
                ),
                (
                    "test:damage",
                    json!({"type": "minecraft:damage_source_properties",
                           "predicate": {"source_entity": {"nbt": "{Silent:1b}"}}}),
                ),
                (
                    "test:damage_direct",
                    json!({"type": "minecraft:damage_source_properties",
                           "predicate": {"direct_entity": {"passenger": {}}}}),
                ),
                (
                    "test:inverted",
                    json!({"type": "minecraft:inverted", "term": "test:nbt"}),
                ),
                (
                    "test:any",
                    json!({"type": "minecraft:any_of", "terms": ["test:vehicle", "test:nbt"]}),
                ),
            ],
        );
        let expect = [
            ("test:nbt", LootReadNeeds::NBT),
            ("test:vehicle", LootReadNeeds::RELATIONS),
            ("test:passenger", LootReadNeeds::RELATIONS),
            ("test:targeted", LootReadNeeds::RELATIONS),
            ("test:rider_nbt", NBT_AND_RELATIONS),
            ("test:damage", LootReadNeeds::NBT),
            ("test:damage_direct", LootReadNeeds::RELATIONS),
            ("test:inverted", LootReadNeeds::NBT),
            ("test:any", NBT_AND_RELATIONS),
        ];
        for (name, needs) in expect {
            assert_eq!(predicate_needs(&generation, name), needs, "{name}");
        }
    }

    #[test]
    fn copy_functions_from_an_entity_read_its_saved_compound() {
        let copy_data = json!({"type": "minecraft:copy_custom_data", "source": "this",
            "ops": [{"source": "Silent", "target": "loud", "op": "replace"}]});
        let copy_storage = json!({"type": "minecraft:copy_custom_data",
            "source": {"type": "minecraft:storage", "source": "test:store"},
            "ops": [{"source": "a", "target": "b", "op": "replace"}]});
        let generation = bound(
            &[
                (
                    "test:name",
                    table(
                        None,
                        Some(json!([{"type": "minecraft:copy_name", "source": "this"}])),
                    ),
                ),
                ("test:data", table(None, Some(json!([copy_data])))),
                ("test:storage", table(None, Some(json!([copy_storage])))),
                (
                    "test:components",
                    table(
                        None,
                        Some(json!([{"type": "minecraft:copy_components", "source": "attacker"}])),
                    ),
                ),
                (
                    "test:nested",
                    table(
                        None,
                        Some(json!([{"type": "minecraft:sequence", "functions": [
                        {"type": "minecraft:filtered", "item_filter": {},
                         "on_pass": {"type": "minecraft:copy_name", "source": "this"}}]}])),
                    ),
                ),
            ],
            &[],
        );
        assert_eq!(table_needs(&generation, "test:name"), LootReadNeeds::NBT);
        assert_eq!(table_needs(&generation, "test:data"), LootReadNeeds::NBT);
        assert_eq!(
            table_needs(&generation, "test:storage"),
            LootReadNeeds::NONE
        );
        assert_eq!(
            table_needs(&generation, "test:components"),
            LootReadNeeds::NBT
        );
        assert_eq!(table_needs(&generation, "test:nested"), LootReadNeeds::NBT);
    }

    #[test]
    fn needs_flow_through_sub_tables_and_named_predicates() {
        let generation = bound(
            &[
                ("test:inner", table(Some(json!("test:rides")), None)),
                (
                    "test:outer",
                    json!({"pools": [{"rolls": 1, "entries": [
                        {"type": "minecraft:loot_table", "value": "test:inner"}]}]}),
                ),
                (
                    "test:rolls",
                    json!({"pools": [{"rolls": {"type": "minecraft:conditional",
                        "condition": "test:saved", "on_true": 2, "on_false": 1},
                        "entries": [{"type": "minecraft:empty"}]}]}),
                ),
            ],
            &[
                ("test:rides", entity(json!({"vehicle": {}}))),
                ("test:saved", entity(json!({"nbt": "{Silent:1b}"}))),
            ],
        );
        assert_eq!(
            table_needs(&generation, "test:inner"),
            LootReadNeeds::RELATIONS
        );
        assert_eq!(
            table_needs(&generation, "test:outer"),
            LootReadNeeds::RELATIONS
        );
        assert_eq!(table_needs(&generation, "test:rolls"), LootReadNeeds::NBT);
    }

    #[test]
    fn inline_predicates_read_what_they_reference() {
        let generation = bound(
            &[],
            &[("test:saved", entity(json!({"nbt": "{Silent:1b}"})))],
        );
        let inline = |value: Value| {
            generation
                .bind_inline(InlineKind::Condition, &value, &NoRows, "inline")
                .expect("the inline predicate binds")
                .read_needs()
        };
        assert_eq!(inline(json!("test:saved")), LootReadNeeds::NBT);
        assert_eq!(
            inline(json!({"type": "minecraft:all_of",
                "terms": ["test:saved", entity(json!({"passenger": {}}))]})),
            NBT_AND_RELATIONS
        );
        assert_eq!(
            inline(json!({"type": "minecraft:weather_check", "raining": true})),
            LootReadNeeds::NONE
        );
    }

    #[test]
    fn a_reference_that_names_nothing_or_itself_does_not_bind() {
        let mut named = NamedValues::default();
        named.insert(
            NamedFamily::Predicate,
            &id("test:missing"),
            json!({"type": "minecraft:inverted", "term": "test:nowhere"}),
        );
        let missing = LootGeneration::bind(&named, &NoRows)
            .err()
            .map(|error| error.kind);
        assert!(matches!(
            missing,
            Some(BindErrorKind::UnknownReference { .. })
        ));
        let mut named = NamedValues::default();
        named.insert(
            NamedFamily::Predicate,
            &id("test:loop"),
            json!({"type": "minecraft:inverted", "term": "test:loop"}),
        );
        let cyclic = LootGeneration::bind(&named, &NoRows)
            .err()
            .map(|error| error.kind);
        assert!(matches!(cyclic, Some(BindErrorKind::ReferenceCycle { .. })));
    }
}
