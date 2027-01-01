//! World-owned loot capabilities: items, level reads, sequences and effects are supplied by their owners.
use super::kinds::ContainerComponent;
use super::query::LootAbilityTool;
use super::roll_random::{InvalidBound, RollRandom};
use super::tree::HolderSetNode;
use super::{LootStackAccess, LootStackEditAccess, LootToolAccess};
use crate::rows::{BlockRow, DamageTypeRow, EntityTypeRow, ItemRow, RegistryRows, RowRegistry};
use std::num::NonZeroI64;
use std::sync::Arc;
use sunrise_core::{
    equipment_slot::EquipmentSlot,
    geometry::Vec3,
    identifier::Identifier,
    nbt::{Compound, Tag},
    position::BlockPos,
};

/// Which loot context parameters a roll was given, one bit per parameter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParamSet(pub u32);

/// One of the vanilla 26.3 loot context parameters, in `LootContextParams` order; its bit in a `ParamSet` is its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LootParam {
    ThisEntity,
    InteractingEntity,
    TargetEntity,
    LastDamagePlayer,
    DamageSource,
    AttackingEntity,
    DirectAttackingEntity,
    Origin,
    BlockState,
    BlockEntity,
    Tool,
    ExplosionRadius,
    EnchantmentLevel,
    EnchantmentActive,
    AdditionalCostComponentAllowed,
    Container,
}

impl LootParam {
    pub const ALL: [Self; 16] = [
        Self::ThisEntity,
        Self::InteractingEntity,
        Self::TargetEntity,
        Self::LastDamagePlayer,
        Self::DamageSource,
        Self::AttackingEntity,
        Self::DirectAttackingEntity,
        Self::Origin,
        Self::BlockState,
        Self::BlockEntity,
        Self::Tool,
        Self::ExplosionRadius,
        Self::EnchantmentLevel,
        Self::EnchantmentActive,
        Self::AdditionalCostComponentAllowed,
        Self::Container,
    ];

    pub const fn bit(self) -> u32 {
        1 << self as u32
    }

    /// The bare vanilla name, as a context-set `required` or `optional` list spells it.
    pub const fn id(self) -> &'static str {
        match self {
            Self::ThisEntity => "this_entity",
            Self::InteractingEntity => "interacting_entity",
            Self::TargetEntity => "target_entity",
            Self::LastDamagePlayer => "last_damage_player",
            Self::DamageSource => "damage_source",
            Self::AttackingEntity => "attacking_entity",
            Self::DirectAttackingEntity => "direct_attacking_entity",
            Self::Origin => "origin",
            Self::BlockState => "block_state",
            Self::BlockEntity => "block_entity",
            Self::Tool => "tool",
            Self::ExplosionRadius => "explosion_radius",
            Self::EnchantmentLevel => "enchantment_level",
            Self::EnchantmentActive => "enchantment_active",
            Self::AdditionalCostComponentAllowed => "additional_cost_component_allowed",
            Self::Container => "container",
        }
    }

    /// Accepts the bare name or `minecraft:name`.
    pub fn from_id(id: &str) -> Option<Self> {
        let bare = id.strip_prefix("minecraft:").unwrap_or(id);
        Self::ALL.into_iter().find(|param| param.id() == bare)
    }
}

impl ParamSet {
    pub const fn contains(self, param: LootParam) -> bool {
        self.0 & param.bit() != 0
    }

    #[must_use]
    pub const fn with(self, param: LootParam) -> Self {
        Self(self.0 | param.bit())
    }
}

/// An arena id of a bound holder set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HolderSetRef(pub u32);

pub use crate::clock_layout::{ClockId, ClockLayout, ClockValues, ClockValuesMismatch};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeatherFacts {
    pub raining: bool,
    pub thundering: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EnvAttr(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EnvValue {
    Bool(bool),
    Float(f32),
    Color(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MapId(pub i32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapSpec {
    pub destination: HolderSetRef,
    pub centre: BlockPos,
    pub decoration: Identifier,
    pub zoom: u8,
    pub search_radius: i32,
    pub skip_known: bool,
}

pub trait LootNbtRead {
    fn compound(&self) -> &Compound;
    fn components(&self) -> Option<&Compound> {
        match self.compound().get_str("components") {
            Some(Tag::Compound(map)) => Some(map),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectFacts {
    pub amplifier: i32,
    pub duration: i32,
    pub ambient: bool,
    pub visible: bool,
}

pub trait LootEffectsRead {
    fn effect(&self, id: &Identifier) -> Option<EffectFacts>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotRange {
    pub first: i32,
    pub count: i32,
}

pub trait LootSlotSource {
    fn stack(&self, slot: i32) -> Option<&dyn LootStackAccess>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityFlagFacts {
    pub on_fire: bool,
    pub crouching: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub baby: bool,
}

/// The type-specific facts a mod's entity view reads beyond the shared flags, borrowed from the entity's owner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntityKindFacts<'a> {
    /// A `LivingEntity`.
    pub living: bool,
    /// `AbstractCubeMob.getSize`.
    pub cube_size: Option<i32>,
    /// A sheep's colour name and whether it is sheared.
    pub sheep: Option<(&'a str, bool)>,
    /// A raider's captain flag.
    pub captain: Option<bool>,
    pub frog_variant: Option<&'a str>,
    pub chicken_variant: Option<&'a str>,
    /// `Creeper.isPowered`.
    pub powered: bool,
}

pub trait LootEntityReads {
    fn kind_facts(&self) -> EntityKindFacts<'_>;
    fn equipment(&self, slot: EquipmentSlot) -> Option<&dyn LootStackAccess>;
    fn effects(&self) -> &dyn LootEffectsRead;
    fn vehicle(&self) -> Option<LootEntityFacts<'_>>;
    fn passenger(&self) -> Option<LootEntityFacts<'_>>;
    fn targeted(&self) -> Option<LootEntityFacts<'_>>;
    fn nbt(&self) -> Option<&dyn LootNbtRead>;
    fn slots(&self, range: SlotRange) -> &dyn LootSlotSource;
    fn team(&self) -> Option<&str>;
    fn score(&self, objective: &str) -> Option<i32>;
    fn game_profile(&self) -> Option<Tag> {
        None
    }
    fn fishing_hook_in_open_water(&self) -> Option<bool> {
        None
    }
    fn resolve_text(&self, _text: &serde_json::Value) -> Result<serde_json::Value, LootError> {
        Err(LootError::Effect(
            "text component resolution is not supplied".into(),
        ))
    }
}

#[derive(Clone, Copy)]
pub struct LootEntityFacts<'a> {
    pub row: EntityTypeRow,
    pub uuid: [i32; 4],
    pub pos: Vec3,
    pub flags: EntityFlagFacts,
    pub lazy: &'a dyn LootEntityReads,
}

#[derive(Clone, Copy)]
pub struct DamageFacts<'a> {
    pub row: DamageTypeRow,
    pub direct: Option<LootEntityFacts<'a>>,
    pub causing: Option<LootEntityFacts<'a>>,
    pub source_pos: Option<Vec3>,
}

/// A vanilla `Property` type: how a serialized value parses and how two values order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockPropertyKind<'a> {
    /// `BooleanProperty`: `true`/`false`, ordered as `Boolean.compareTo`.
    Boolean,
    /// `IntegerProperty`: `Integer.parseInt` inside `min..=max`, ordered numerically.
    Integer { min: i32, max: i32 },
    /// `EnumProperty`: the allowed serialized names, in `Enum.ordinal` order.
    Enum { values: &'a [&'a str] },
}

/// The block's `StateDefinition`: its id and the type of each property it declares.
pub trait LootBlockDefinition {
    fn id(&self) -> &Identifier;
    fn property(&self, name: &str) -> Option<BlockPropertyKind<'_>>;
}

/// `BLOCK_STATE` (and `BLOCK_ENTITY`): the state's values in serialized form, read through `definition`.
#[derive(Clone, Copy)]
pub struct BlockFacts<'a> {
    pub block: BlockRow,
    pub properties: &'a [(&'a str, &'a str)],
    pub definition: &'a dyn LootBlockDefinition,
    /// The block entity saved with full metadata, as `NbtPredicate` reads it.
    pub entity: Option<&'a dyn LootNbtRead>,
}

/// One registered rule's operands: the roll's facts, its rows and reads, and the selected stream.
pub struct RegisteredCall<'c> {
    pub facts: &'c LootFacts<'c>,
    pub rows: &'c dyn LootRegistries,
    pub reads: &'c dyn LootLevelReads,
    pub stream: &'c mut dyn RollRandom,
}

/// A mod-registered item function, bound once per generation and run over K-P1 operands.
pub trait LootRegisteredFunction: Send + Sync {
    fn apply(
        &self,
        call: RegisteredCall<'_>,
        stack: &mut dyn LootStackEditAccess,
    ) -> Result<(), LootError>;
}

/// A mod-registered condition, bound once per generation and run over K-P1 operands.
pub trait LootRegisteredCondition: Send + Sync {
    fn test(&self, call: RegisteredCall<'_>) -> Result<bool, LootError>;
}

#[derive(Clone, Copy)]
pub struct LootFacts<'a> {
    pub set: ParamSet,
    pub origin: Option<Vec3>,
    pub this: Option<LootEntityFacts<'a>>,
    pub interacting: Option<LootEntityFacts<'a>>,
    pub target: Option<LootEntityFacts<'a>>,
    pub attacker: Option<LootEntityFacts<'a>>,
    pub direct_attacker: Option<LootEntityFacts<'a>>,
    pub last_damage_player: Option<LootEntityFacts<'a>>,
    pub damage: Option<DamageFacts<'a>>,
    pub tool: Option<&'a dyn LootToolAccess>,
    pub tool_extra: Option<&'a dyn LootAbilityTool>,
    pub explosion_radius: Option<f32>,
    pub block: Option<BlockFacts<'a>>,
    pub enchantment_level: Option<i32>,
    pub enchantment_active: Option<bool>,
    pub container: Option<&'a dyn LootSlotSource>,
    pub luck: f32,
}

pub trait LootRegistries: RegistryRows {
    fn item_id(&self, row: ItemRow) -> Option<&Identifier>;
    /// The entry `row` names in `registry`, the inverse of `RegistryRows::row` over the same generation.
    fn id_of(&self, registry: RowRegistry, row: u32) -> Option<&Identifier>;
}

/// Used generically (`I: LootItems`), never as `dyn`; world names neither `ItemStack` nor `LootCandidate`.
pub trait LootItems {
    type Stack;
    type Candidate;
    fn registries(&self) -> &dyn LootRegistries;
    fn candidate(&self, item: ItemRow, count: i32) -> Self::Candidate;
    #[allow(clippy::wrong_self_convention)]
    fn from_stack(&self, stack: Self::Stack) -> Self::Candidate;
    fn edit<'c>(&self, c: &'c mut Self::Candidate) -> &'c mut dyn LootStackEditAccess;
    fn max_stack(&self, c: &Self::Candidate) -> i32;
    fn split(&self, c: Self::Candidate, at: i32) -> (Self::Candidate, Self::Candidate);
    #[allow(clippy::wrong_self_convention)]
    fn into_stack(&self, c: Self::Candidate) -> Self::Stack;
    /// The installed root modifiers in application order; single-stack `BoundFunction`s stay in their own role.
    fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<Self>>]
    where
        Self: Sized;
    fn max_damage(&self, _c: &Self::Candidate) -> Option<i32> {
        None
    }
    fn enchantment_level(&self, _enchantment: &Identifier, _holder: LootEntityFacts<'_>) -> i32 {
        0
    }
    fn tag_rows(&self, _registry: RowRegistry, _tag: &Identifier) -> Option<Vec<u32>> {
        None
    }
    fn tag_members(&self, _registry: &str, _tag: &Identifier) -> Option<Vec<String>> {
        None
    }
    fn registry_ids(&self, _registry: &str) -> Option<Vec<String>> {
        None
    }
    fn in_tag(&self, _registry: &str, _tag: &str, _id: &str) -> Option<bool> {
        None
    }
    fn effect_instantaneous(&self, _id: &Identifier) -> Option<bool> {
        None
    }
    fn select_enchantments(
        &self,
        _c: &Self::Candidate,
        _cost: i32,
        _options: Option<&HolderSetNode>,
        _random: &mut dyn RollRandom,
    ) -> Result<Vec<(String, i32)>, LootError> {
        Err(LootError::Effect(
            "select_enchantments is not supplied".into(),
        ))
    }
    fn random_enchant_options(
        &self,
        _c: &Self::Candidate,
        _options: Option<&HolderSetNode>,
        _only_compatible: bool,
    ) -> Result<Vec<(String, i32, i32)>, LootError> {
        Err(LootError::Effect(
            "random_enchant_options is not supplied".into(),
        ))
    }
    fn stack_components(&self, _s: &dyn LootStackAccess) -> Result<Compound, LootError> {
        Err(LootError::Effect("stack_components is not supplied".into()))
    }
    /// The default components of `item`, where this source knows them.
    fn item_prototype(&self, _item: &str) -> Option<&Compound> {
        None
    }
    fn tool_components(
        &self,
        _tool: &dyn LootToolAccess,
        _extra: Option<&dyn LootAbilityTool>,
    ) -> Result<Compound, LootError> {
        Err(LootError::Effect("tool_components is not supplied".into()))
    }
    #[allow(clippy::wrong_self_convention)]
    fn from_view(&self, _view: &dyn LootStackAccess) -> Result<Self::Candidate, LootError> {
        Err(LootError::Effect("from_view is not supplied".into()))
    }
    fn set_contents(
        &self,
        _c: &mut Self::Candidate,
        _component: ContainerComponent,
        _contents: Vec<Self::Candidate>,
    ) -> Result<(), LootError> {
        Err(LootError::Effect("set_contents is not supplied".into()))
    }
    fn modify_contents(
        &self,
        _c: &mut Self::Candidate,
        _component: ContainerComponent,
        _modify: &mut dyn FnMut(Self::Candidate) -> Result<Self::Candidate, LootError>,
    ) -> Result<(), LootError> {
        Err(LootError::Effect("modify_contents is not supplied".into()))
    }
    fn slot_contents(
        &self,
        _view: &dyn LootStackAccess,
        _component: ContainerComponent,
    ) -> Result<Vec<Self::Candidate>, LootError> {
        Err(LootError::Effect("slot_contents is not supplied".into()))
    }
}

/// A list-level root modifier: it sees the whole post-split candidate list and draws from the active roll.
pub trait LootRootModifier<I: LootItems> {
    fn apply(
        &self,
        list: &mut Vec<I::Candidate>,
        cx: &mut LootCx<'_, '_, I>,
    ) -> Result<(), RootModifierError>;
    fn apply_for_table(
        &self,
        _queried_table_id: Option<&str>,
        list: &mut Vec<I::Candidate>,
        cx: &mut LootCx<'_, '_, I>,
    ) -> Result<(), RootModifierError> {
        self.apply(list, cx)
    }
}

/// `Refused` is the callback declining and stays local to it; `Fatal` is an evaluator failure that ends the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootModifierError {
    Refused(String),
    Fatal(LootError),
}

impl From<LootError> for RootModifierError {
    fn from(error: LootError) -> Self {
        Self::Fatal(error)
    }
}

impl From<InvalidBound> for RootModifierError {
    fn from(error: InvalidBound) -> Self {
        Self::Fatal(error.into())
    }
}

/// A modifier that declined, by its position in application order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootModifierRefusal {
    pub index: usize,
    pub reason: String,
}

/// Applies every installed root modifier in order; a refusal is recorded and keeps its edits and draws, a fatal error aborts.
pub fn apply_root_modifiers<I: LootItems>(
    list: &mut Vec<I::Candidate>,
    cx: &mut LootCx<'_, '_, I>,
) -> Result<Vec<RootModifierRefusal>, LootError> {
    apply_root_modifiers_for(None, list, cx)
}

/// Applies every installed root modifier in order with the root roll's queried table id.
pub fn apply_root_modifiers_for<I: LootItems>(
    queried_table_id: Option<&str>,
    list: &mut Vec<I::Candidate>,
    cx: &mut LootCx<'_, '_, I>,
) -> Result<Vec<RootModifierRefusal>, LootError> {
    let items = cx.ops.items;
    let mut refusals = Vec::new();
    for (index, modifier) in items.root_modifiers().iter().enumerate() {
        match modifier.apply_for_table(queried_table_id, list, cx) {
            Ok(()) => {}
            Err(RootModifierError::Refused(reason)) => {
                refusals.push(RootModifierRefusal { index, reason });
            }
            Err(RootModifierError::Fatal(error)) => return Err(error),
        }
    }
    Ok(refusals)
}

/// The level a roll takes place in: its dimension id and `Level.getGameTime` / `Level.getDayTime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelFacts<'a> {
    pub id: &'a Identifier,
    pub game_time: i64,
    /// Counts on from day to day, so the time of day is `day_time % 24000`.
    pub day_time: i64,
}

/// Shared `&self` reads only: no method reaches a random stream.
pub trait LootLevelReads {
    fn level(&self) -> LevelFacts<'_>;
    fn clocks(&self) -> &ClockValues;
    fn weather(&self) -> WeatherFacts;
    fn block(&self, at: BlockPos) -> BlockFacts<'_>;
    fn biome_in(&self, at: BlockPos, set: HolderSetRef) -> bool;
    fn env(&self, attr: EnvAttr, at: Vec3) -> EnvValue;
    fn storage(&self, id: &Identifier) -> Option<&dyn LootNbtRead>;
    fn score(&self, holder: &str, objective: &str) -> Option<i32>;
    fn smelting_result(
        &self,
        _input: &dyn LootStackAccess,
    ) -> Result<Option<(Identifier, i32)>, LootError> {
        Err(LootError::Effect("smelting_result is not supplied".into()))
    }
    fn location_matches(
        &self,
        _predicate: &serde_json::Value,
        _at: Vec3,
    ) -> Result<bool, LootError> {
        Err(LootError::Effect("location_matches is not supplied".into()))
    }
    fn env_attr_id(&self, _attribute: &Identifier) -> Option<EnvAttr> {
        None
    }
}

/// The sequence pool as its own `&mut` operand, apart from the reads.
pub trait LootSequences {
    fn sequence(&mut self, id: &Identifier) -> &mut dyn RollRandom;
}

pub trait LootDynamic<C> {
    fn drops(&mut self, name: &Identifier, out: &mut dyn FnMut(C));
}

/// Mutating level operations: a structure search may load structure-start chunks.
pub trait LootEffects {
    fn nearest_structure(
        &mut self,
        tag: HolderSetRef,
        from: BlockPos,
        radius: i32,
        skip_known: bool,
    ) -> Option<BlockPos>;
    fn create_map(&mut self, spec: MapSpec) -> Result<MapId, LootError>;
}

/// `facts`, `reads` and `items` are shared; `dynamic` and `effects` are unique.
pub struct LootOps<'a, I: LootItems> {
    pub facts: &'a LootFacts<'a>,
    pub reads: &'a dyn LootLevelReads,
    pub items: &'a I,
    pub dynamic: Option<&'a mut dyn LootDynamic<I::Candidate>>,
    pub effects: &'a mut dyn LootEffects,
}

/// `'s` is the selected stream's own lifetime, so pairing it with `ops` never shortens `'a`.
pub struct LootCx<'a, 's, I: LootItems> {
    pub ops: LootOps<'a, I>,
    pub stream: &'s mut dyn RollRandom,
}

/// An enchantment level a roll reads mid-roll, carrying the level the roll's own facts give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LevelRead<'a> {
    /// The living attacker's level of `enchantment`, 0 without a living attacker.
    Attacker {
        enchantment: &'a Identifier,
        level: i32,
    },
    /// The tool's stored level of `enchantment`, 0 without a tool.
    Tool {
        enchantment: &'a Identifier,
        level: i32,
    },
}

impl LevelRead<'_> {
    /// The level the roll's own facts give, used when no owner is asked.
    pub const fn level(self) -> i32 {
        match self {
            Self::Attacker { level, .. } | Self::Tool { level, .. } => level,
        }
    }
}

/// An owner that answers a roll's enchantment-level reads; the roll uses the answer.
pub trait LootLevels {
    fn level(&mut self, read: LevelRead<'_>) -> i32;
}

/// A roll in progress: the operands are lent for one step at a time, so an owner can be asked between steps.
pub trait LootSession<'i, I: LootItems> {
    fn items(&self) -> &'i I;
    /// Lends the roll's operands for one step; nothing borrowed from them outlives `f`.
    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut LootCx<'_, '_, I>) -> Result<R, LootError>,
    ) -> Result<R, LootError>;
    /// Asks the owner for the level `read` names, with no operand lent.
    fn level(&mut self, read: LevelRead<'_>) -> Result<i32, LootError>;
}

/// A session over operands the caller already holds; without `levels` every read keeps its own level.
pub struct BorrowedSession<'c, 'a, 's, I: LootItems> {
    cx: &'c mut LootCx<'a, 's, I>,
    levels: Option<&'c mut dyn LootLevels>,
}

impl<'c, 'a, 's, I: LootItems> BorrowedSession<'c, 'a, 's, I> {
    pub fn new(cx: &'c mut LootCx<'a, 's, I>, levels: Option<&'c mut dyn LootLevels>) -> Self {
        Self { cx, levels }
    }
}

impl<'a, I: LootItems> LootSession<'a, I> for BorrowedSession<'_, 'a, '_, I> {
    fn items(&self) -> &'a I {
        self.cx.ops.items
    }

    fn with<R>(
        &mut self,
        f: impl FnOnce(&mut LootCx<'_, '_, I>) -> Result<R, LootError>,
    ) -> Result<R, LootError> {
        f(self.cx)
    }

    fn level(&mut self, read: LevelRead<'_>) -> Result<i32, LootError> {
        Ok(match self.levels.as_deref_mut() {
            Some(levels) => levels.level(read),
            None => read.level(),
        })
    }
}

/// `Seeded` is a non-zero container seed, `Given` ignores the table's sequence, `Level` selects it.
pub enum LootStreams<'r> {
    Seeded(NonZeroI64),
    Given(&'r mut dyn RollRandom),
    Level {
        level: &'r mut dyn RollRandom,
        sequences: &'r mut dyn LootSequences,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LootError {
    Bound(InvalidBound),
    Weight {
        total: i64,
    },
    Registered(String),
    Effect(String),
    /// The owner a session lends its operands from could not lend them or answer a read.
    Owner(String),
}

impl From<InvalidBound> for LootError {
    fn from(error: InvalidBound) -> Self {
        Self::Bound(error)
    }
}

impl std::fmt::Display for LootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bound(error) => write!(f, "loot draw: {error}"),
            Self::Weight { total } => write!(f, "loot weights total {total}, above i32::MAX"),
            Self::Registered(message) => write!(f, "registered loot callback: {message}"),
            Self::Effect(message) => write!(f, "loot effect: {message}"),
            Self::Owner(message) => write!(f, "loot owner: {message}"),
        }
    }
}

impl std::error::Error for LootError {}
