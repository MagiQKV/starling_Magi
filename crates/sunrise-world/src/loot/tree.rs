//! The bound loot tree: arenas of typed nodes addressed by ids, shared by every evaluator lane.
use super::access::{HolderSetRef, LootRegisteredCondition, LootRegisteredFunction};
use super::kinds::{ContextArg, EnchantmentTarget, EntityTarget, RegistryKind};
use super::schema::{
    ConditionBody, EntryBody, FloatBody, FunctionBody, IntBody, LevelValueBody, SlotSourceBody,
    ValueEffectBody,
};
use crate::rows::BlockRow;
use serde_json::Value;
use std::fmt;
use std::sync::Arc;
use sunrise_core::{
    identifier::Identifier,
    nbt::{Compound, Tag},
};

macro_rules! arena_ids {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);
        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }
            pub(super) fn at(index: usize) -> Self {
                Self(u32::try_from(index).expect("loot arena fits u32"))
            }
        }
    )+};
}

arena_ids!(
    /// A bound loot table; valid only with the generation (or inline derivation) that issued it.
    TableId,
    PoolId,
    EntryId,
    /// A bound item modifier (function) node.
    FunctionId,
    /// A bound predicate (condition) node.
    ConditionId,
    IntId,
    FloatId,
    LevelValueId,
    ValueEffectId,
    SlotSourceId,
    CookingFuelId,
);

pub type ModifierRef = FunctionId;
pub type PredicateRef = ConditionId;
pub type IntProviderRef = IntId;
pub type FloatProviderRef = FloatId;

/// Append-only arena: a frozen shared head plus a private tail that an inline derivation extends.
pub struct Arena<T> {
    head: Arc<[T]>,
    tail: Vec<T>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self {
            head: Arc::from(Vec::new()),
            tail: Vec::new(),
        }
    }
}

impl<T> Arena<T> {
    pub fn len(&self) -> usize {
        self.head.len() + self.tail.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        match index.checked_sub(self.head.len()) {
            None => self.head.get(index),
            Some(at) => self.tail.get(at),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.head.iter().chain(self.tail.iter())
    }

    /// Panics on an id issued by another generation.
    pub(super) fn at(&self, index: usize) -> &T {
        self.get(index)
            .expect("loot id belongs to another generation")
    }

    pub(super) fn push(&mut self, node: T) -> usize {
        let index = self.len();
        self.tail.push(node);
        index
    }

    /// True while no inline tail exists, so this arena may be derived from.
    pub(super) fn is_frozen(&self) -> bool {
        self.tail.is_empty()
    }

    /// Drops every node past `len`, which must not reach into the shared head.
    pub(super) fn truncate(&mut self, len: usize) {
        self.tail.truncate(len.saturating_sub(self.head.len()));
    }

    /// Moves a freshly built arena (empty head) into its shared, frozen form.
    pub(super) fn freeze(self) -> Self {
        debug_assert!(self.head.is_empty());
        Self {
            head: self.tail.into(),
            tail: Vec::new(),
        }
    }

    /// Shares this frozen arena's head and starts an empty tail.
    pub(super) fn derive(&self) -> Self {
        debug_assert!(self.tail.is_empty());
        Self {
            head: Arc::clone(&self.head),
            tail: Vec::new(),
        }
    }
}

/// `LootTable`: `type` is lenient (an unknown or malformed name is `None`, the all-parameters default).
#[derive(Debug)]
pub struct TableNode {
    pub param_set: Option<Identifier>,
    pub random_sequence: Option<Identifier>,
    pub pools: Box<[PoolId]>,
    pub modifier: Option<FunctionId>,
}

impl TableNode {
    pub fn random_sequence(&self) -> Option<&Identifier> {
        self.random_sequence.as_ref()
    }
}

#[derive(Debug)]
pub struct PoolNode {
    pub entries: Box<[EntryId]>,
    pub condition: Option<ConditionId>,
    pub modifier: Option<FunctionId>,
    pub rolls: IntId,
    pub bonus_rolls: FloatId,
}

/// `condition` and `modifier` are the fields every pool entry kind shares.
#[derive(Debug)]
pub struct EntryNode {
    pub condition: Option<ConditionId>,
    pub modifier: Option<FunctionId>,
    pub body: EntryBody,
}

/// `condition` is the shared `LootItemConditionalFunction` field.
#[derive(Debug)]
pub struct FunctionNode {
    pub condition: Option<ConditionId>,
    pub body: FunctionBody,
}

#[derive(Debug)]
pub struct ConditionNode {
    pub body: ConditionBody,
}

pub type IntNode = IntBody;
pub type FloatNode = FloatBody;
pub type LevelValueNode = LevelValueBody;
pub type ValueEffectNode = ValueEffectBody;
pub type SlotSourceNode = SlotSourceBody;

/// One bound holder set: a `#tag`, or a list of ids resolved to rows where the registry has rows.
#[derive(Debug)]
pub struct HolderSetNode {
    pub registry: RegistryKind,
    pub tag: Option<Identifier>,
    pub ids: Box<[Identifier]>,
    pub rows: Box<[u32]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResolvableInt {
    Constant(i32),
    Reference(IntId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResolvableFloat {
    Constant(f32),
    Reference(FloatId),
}

/// `cooking_fuel` data: both fields are required, each a constant or a named provider.
#[derive(Debug)]
pub struct CookingFuelNode {
    pub burn_time: ResolvableInt,
    pub speed_multiplier: ResolvableFloat,
}

#[derive(Debug)]
pub struct ConditionalValueEffect {
    pub effect: ValueEffectId,
    pub requirements: Option<ConditionId>,
}

/// `equipment_drops`: its codec reads no `affected`, vanilla fixes it to `victim`.
#[derive(Debug)]
pub struct TargetedValueEffect {
    pub enchanted: EnchantmentTarget,
    pub affected: EnchantmentTarget,
    pub effect: ValueEffectId,
    pub requirements: Option<ConditionId>,
}

#[derive(Debug)]
pub enum EnchantmentValueComponent {
    Conditional(Box<[ConditionalValueEffect]>),
    Targeted(Box<[TargetedValueEffect]>),
    Direct(ValueEffectId),
}

/// The bound value-effect components of one enchantment, in the enchantment's own component order.
#[derive(Debug, Default)]
pub struct EnchantmentEffects {
    pub components: Box<[(Identifier, EnchantmentValueComponent)]>,
}

impl EnchantmentEffects {
    pub fn component(&self, id: &Identifier) -> Option<&EnchantmentValueComponent> {
        self.components
            .iter()
            .find_map(|(name, component)| (name == id).then_some(component))
    }
}

/// A mod-registered function node: the callback is generation-owned and never outlives its generation.
pub struct RegisteredFunction {
    pub kind: Identifier,
    pub location: Arc<str>,
    pub referenced_params: Arc<[String]>,
    pub rule: Arc<dyn LootRegisteredFunction>,
}

/// A mod-registered condition node.
pub struct RegisteredCondition {
    pub kind: Identifier,
    pub location: Arc<str>,
    pub referenced_params: Arc<[String]>,
    pub rule: Arc<dyn LootRegisteredCondition>,
}

/// `BlockPredicate.blocks`: a block tag, or listed blocks bound to their rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockSet {
    Tag(Identifier),
    Rows(Box<[BlockRow]>),
}

/// `StatePropertiesPredicate.ValueMatcher`: an exact value, or a `min`/`max` range, both still in serialized form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateValueMatcher {
    Exact(Box<str>),
    Range {
        min: Option<Box<str>>,
        max: Option<Box<str>>,
    },
}

/// `StatePropertiesPredicate.PropertyMatcher`: one named property and its value test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatePropertyMatcher {
    pub name: Box<str>,
    pub value: StateValueMatcher,
}

/// `BlockPredicate`: blocks, state properties, the block entity's NBT and its component matchers.
#[derive(Clone, Debug)]
pub struct BlockPredicate {
    pub blocks: Option<BlockSet>,
    pub state: Box<[StatePropertyMatcher]>,
    pub nbt: Option<Compound>,
    pub components: Option<Value>,
}

impl BlockPredicate {
    /// `BlockPredicate.willMatchBlockEntity`.
    pub fn will_match_block_entity(&self) -> bool {
        self.nbt.is_some() || self.components.is_some()
    }
}

impl fmt::Debug for RegisteredFunction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RegisteredFunction({} at {})", self.kind, self.location)
    }
}

impl fmt::Debug for RegisteredCondition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RegisteredCondition({} at {})", self.kind, self.location)
    }
}

/// A validated NBT path (`NbtPathArgument.NbtPath` codec); parsing it into steps is the reader's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NbtPath(pub Box<str>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOp {
    Append,
    Insert { offset: i32 },
    ReplaceAll,
    ReplaceSection { offset: i32, size: Option<i32> },
}

/// `ListOperation.StandAlone`: the `values` list plus its flattened list operation.
#[derive(Debug)]
pub struct StandAlone<T> {
    pub values: Box<[T]>,
    pub operation: ListOp,
}

/// One entry of a `DataComponentPatch`.
#[derive(Debug)]
pub enum ComponentEdit {
    Remove,
    /// A vanilla type's value, read when the function runs.
    Vanilla(Value),
    /// A mod's type takes any NBT, so its value is read and checked when the table binds.
    Mod(Tag),
}

/// `IntRangePredicate`: a bare provider is a point, an object is a line with optional bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntRange {
    Point(IntId),
    Line {
        min: Option<IntId>,
        max: Option<IntId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloatRange {
    Point(FloatId),
    Line {
        min: Option<FloatId>,
        max: Option<FloatId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NbtProvider {
    Context(ContextArg),
    Storage(Identifier),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScoreName {
    Fixed(Box<str>),
    Context(EntityTarget),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BonusFormula {
    BinomialWithBonusCount { extra: i32, probability: f32 },
    UniformBonusCount { bonus_multiplier: i32 },
    OreDrops,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockOffset {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredNumber {
    pub storage: Identifier,
    pub path: NbtPath,
}

/// A bound holder set is addressed by `HolderSetRef`; this is its arena index.
pub(super) fn holder_set_index(set: HolderSetRef) -> usize {
    set.0 as usize
}
