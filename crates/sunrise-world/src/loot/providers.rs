//! Context int and float providers, level-based values, value effects and cooking fuel over the bound loot tree.
#![deny(clippy::wildcard_enum_match_arm)]
use super::access::{BorrowedSession, LootCx, LootError, LootItems, LootSession};
use super::bind::{InlineKind, InlineNode, InlineRoot, LootGeneration};
use super::conditions::target_facts;
use super::number::{self, Arithmetic};
use super::roll_random::{InvalidBound, RollRandom};
use super::schema::{FloatBody, IntBody, LevelValueBody, ValueEffectBody};
use super::tree::{
    ConditionId, CookingFuelId, FloatId, IntId, LevelValueId, ResolvableFloat, ResolvableInt,
    ScoreName, StoredNumber, ValueEffectId,
};
use super::visit::VisitStack;
use crate::nbt_path::NbtPath as ParsedNbtPath;
use serde_json::Value;
use std::cmp::Ordering;
use std::marker::PhantomData;
use sunrise_core::identifier::Identifier;
use sunrise_core::java_number::float_to_string;
use sunrise_core::nbt::{Compound, Tag};
use sunrise_core::{jmath, mth};

/// Why an unsafe provider evaluation stopped: Java's `ArithmeticException`, or a failure that always propagates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderFailure {
    Arithmetic(Arithmetic),
    Loot(LootError),
}

impl From<Arithmetic> for ProviderFailure {
    fn from(error: Arithmetic) -> Self {
        Self::Arithmetic(error)
    }
}

impl From<LootError> for ProviderFailure {
    fn from(error: LootError) -> Self {
        Self::Loot(error)
    }
}

impl From<InvalidBound> for ProviderFailure {
    fn from(error: InvalidBound) -> Self {
        Self::Loot(error.into())
    }
}

/// `ContextIntProvider.getInt`: an `ArithmeticException` reads as 0.
pub fn eval_int<I: LootItems>(
    gen_: &LootGeneration,
    id: IntId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<i32, LootError> {
    eval_int_in(gen_, id, &mut BorrowedSession::new(cx, None), visit)
}

/// [`eval_int`] on a session.
pub fn eval_int_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: IntId,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<i32, LootError> {
    match eval_int_unsafe_in(gen_, id, session, visit) {
        Ok(value) => Ok(value),
        Err(ProviderFailure::Arithmetic(_)) => Ok(0),
        Err(ProviderFailure::Loot(error)) => Err(error),
    }
}

/// `ContextFloatProvider.getFloat`: an `ArithmeticException` or a non-finite result reads as 0.
pub fn eval_float<I: LootItems>(
    gen_: &LootGeneration,
    id: FloatId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    eval_float_in(gen_, id, &mut BorrowedSession::new(cx, None), visit)
}

/// [`eval_float`] on a session.
pub fn eval_float_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: FloatId,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    match eval_float_unsafe_in(gen_, id, session, visit) {
        Ok(value) if value.is_finite() => Ok(value),
        Ok(_) | Err(ProviderFailure::Arithmetic(_)) => Ok(0.0),
        Err(ProviderFailure::Loot(error)) => Err(error),
    }
}

/// `ContextIntProvider.getIntUnsafe`: the arithmetic failure is returned, as `/compute` reports it.
pub fn eval_int_unsafe<I: LootItems>(
    gen_: &LootGeneration,
    id: IntId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<i32, ProviderFailure> {
    eval_int_unsafe_in(gen_, id, &mut BorrowedSession::new(cx, None), visit)
}

/// [`eval_int_unsafe`] on a session.
pub fn eval_int_unsafe_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: IntId,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<i32, ProviderFailure> {
    if let IntBody::Constant { value } = gen_.int(id) {
        return Ok(*value);
    }
    let mut machine = Machine::new(gen_, session, visit, Frame::Int(id));
    machine.run()?;
    Ok(machine
        .ints
        .pop()
        .expect("an int provider leaves one result"))
}

/// `ContextFloatProvider.getFloatUnsafe`: the arithmetic failure is returned and a non-finite result is kept.
pub fn eval_float_unsafe<I: LootItems>(
    gen_: &LootGeneration,
    id: FloatId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<f32, ProviderFailure> {
    eval_float_unsafe_in(gen_, id, &mut BorrowedSession::new(cx, None), visit)
}

/// [`eval_float_unsafe`] on a session.
pub fn eval_float_unsafe_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: FloatId,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<f32, ProviderFailure> {
    if let FloatBody::Constant { value } = gen_.float(id) {
        return Ok(*value);
    }
    let mut machine = Machine::new(gen_, session, visit, Frame::Float(id));
    machine.run()?;
    Ok(machine
        .floats
        .pop()
        .expect("a float provider leaves one result"))
}

/// A provider value with no roll around it: a constant, or a named or inline provider over a fixed seed-0 stream and no entity, block or level state; a value that fails to bind or evaluate reads as 0.
pub fn eval_const_int(gen_: &LootGeneration, value: &Value) -> i32 {
    let Some(node) = bind_provider(gen_, InlineKind::IntProvider, value) else {
        return 0;
    };
    let InlineRoot::Int(id) = node.root else {
        return 0;
    };
    context_free::with_cx(|cx| {
        eval_int(&node.generation, id, cx, &mut VisitStack::default()).unwrap_or(0)
    })
}

/// Evaluates a context-free float provider against `gen_`, returning `default` on refusal.
pub fn eval_const_float(gen_: &LootGeneration, value: &Value, default: f32) -> f32 {
    let Some(node) = bind_provider(gen_, InlineKind::FloatProvider, value) else {
        return default;
    };
    let InlineRoot::Float(id) = node.root else {
        return default;
    };
    context_free::with_cx(|cx| {
        eval_float(&node.generation, id, cx, &mut VisitStack::default()).unwrap_or(default)
    })
}

/// The chance a `compostable` layers provider adds a layer: a plain number as it is, a constant as its value, a weighted list as the weight of its positive constants over the total weight, anything else 0.
pub fn eval_layer_chance(gen_: &LootGeneration, value: &Value) -> f32 {
    if value.is_number() {
        let Some(node) = bind_provider(gen_, InlineKind::FloatProvider, value) else {
            return 0.0;
        };
        let InlineRoot::Float(id) = node.root else {
            return 0.0;
        };
        let FloatBody::Constant { value } = node.generation.float(id) else {
            return 0.0;
        };
        return *value;
    }
    let Some(node) = bind_provider(gen_, InlineKind::IntProvider, value) else {
        return 0.0;
    };
    let InlineRoot::Int(id) = node.root else {
        return 0.0;
    };
    let layers = &node.generation;
    if let IntBody::Constant { value } = layers.int(id) {
        return *value as f32;
    }
    let IntBody::WeightedList { distribution } = layers.int(id) else {
        return 0.0;
    };
    let total: f64 = distribution.iter().map(|e| f64::from(e.weight)).sum();
    if total <= 0.0 {
        return 0.0;
    }
    let raising: f64 = distribution
        .iter()
        .filter(|e| matches!(layers.int(e.data), IntBody::Constant { value } if *value > 0))
        .map(|e| f64::from(e.weight))
        .sum();
    (raising / total) as f32
}

fn bind_provider(gen_: &LootGeneration, kind: InlineKind, value: &Value) -> Option<InlineNode> {
    gen_.bind_inline(kind, value, &crate::loot::EmptySources, "$")
        .ok()
}

mod context_free {
    use super::super::access::{
        BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef,
        LevelFacts, LootBlockDefinition, LootCx, LootEffects, LootError, LootFacts, LootItems,
        LootLevelReads, LootNbtRead, LootOps, LootRegistries, LootRootModifier, MapId, MapSpec,
        ParamSet, WeatherFacts,
    };
    use crate::loot::LootStackEditAccess;
    use crate::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};
    use std::sync::Arc;
    use sunrise_core::{
        geometry::Vec3,
        identifier::Identifier,
        position::BlockPos,
        random::{LegacyRandom, SeededLootRandom},
    };

    pub(super) enum NoCandidate {}

    pub(super) struct NoItems;

    impl RegistryRows for NoItems {
        fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
            None
        }
        fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
            false
        }
    }

    impl LootRegistries for NoItems {
        fn item_id(&self, _: ItemRow) -> Option<&Identifier> {
            None
        }
        fn id_of(&self, _: RowRegistry, _: u32) -> Option<&Identifier> {
            None
        }
    }

    impl LootItems for NoItems {
        type Stack = NoCandidate;
        type Candidate = NoCandidate;
        fn registries(&self) -> &dyn LootRegistries {
            self
        }
        fn candidate(&self, _: ItemRow, _: i32) -> NoCandidate {
            unreachable!("a provider evaluation rolls no table")
        }
        fn from_stack(&self, stack: NoCandidate) -> NoCandidate {
            stack
        }
        fn edit<'c>(&self, c: &'c mut NoCandidate) -> &'c mut dyn LootStackEditAccess {
            match *c {}
        }
        fn max_stack(&self, c: &NoCandidate) -> i32 {
            match *c {}
        }
        fn split(&self, c: NoCandidate, _: i32) -> (NoCandidate, NoCandidate) {
            match c {}
        }
        fn into_stack(&self, c: NoCandidate) -> NoCandidate {
            c
        }
        fn root_modifiers(&self) -> &[Arc<dyn LootRootModifier<Self>>] {
            &[]
        }
    }

    struct Stone(Identifier);

    impl LootBlockDefinition for Stone {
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
        block: Stone,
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
            Err(LootError::Effect(
                "a provider evaluation has no level".into(),
            ))
        }
    }

    pub(super) fn with_cx<R>(run: impl FnOnce(&mut LootCx<'_, '_, NoItems>) -> R) -> R {
        let layout = ClockLayout::builtin();
        let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
        let reads = Reads {
            level: Identifier::parse("minecraft:overworld").expect("valid level id"),
            clocks: ClockValues::new(layout, totals).expect("zero totals match the layout"),
            block: Stone(Identifier::parse("minecraft:stone").expect("valid block id")),
        };
        let facts = LootFacts {
            set: ParamSet::default(),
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
        let mut effects = NoEffects;
        let mut stream = SeededLootRandom::for_loot(LegacyRandom::new(0));
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &reads,
                items: &NoItems,
                dynamic: None,
                effects: &mut effects,
            },
            stream: &mut stream,
        };
        run(&mut cx)
    }
}

/// `LevelBasedValue.calculate`; a `lookup` below level 1 is refused where vanilla throws `IndexOutOfBoundsException`.
pub fn eval_level_value<I: LootItems>(
    gen_: &LootGeneration,
    id: LevelValueId,
    level: i32,
    _cx: &mut LootCx<'_, '_, I>,
    _visit: &mut VisitStack,
) -> Result<f32, LootError> {
    level_calc(gen_, id, level)
}

/// `EnchantmentValueEffect.process`, drawing from `cx.stream`.
pub fn eval_value_effect<I: LootItems>(
    gen_: &LootGeneration,
    id: ValueEffectId,
    level: i32,
    value: f32,
    cx: &mut LootCx<'_, '_, I>,
    _visit: &mut VisitStack,
) -> Result<f32, LootError> {
    run_value_effect(gen_, id, level, value, &mut *cx.stream)
}

/// `EnchantmentValueEffect.process` drawing from `random`, for a caller with no roll context.
pub(crate) fn run_value_effect(
    gen_: &LootGeneration,
    id: ValueEffectId,
    level: i32,
    value: f32,
    random: &mut dyn RollRandom,
) -> Result<f32, LootError> {
    Ok(match gen_.value_effect(id) {
        ValueEffectBody::Add { value: amount } => value + level_calc(gen_, *amount, level)?,
        ValueEffectBody::AllOf { effects } => {
            let mut running = value;
            for effect in effects.iter() {
                running = run_value_effect(gen_, *effect, level, running, random)?;
            }
            running
        }
        ValueEffectBody::Multiply { factor } => value * level_calc(gen_, *factor, level)?,
        ValueEffectBody::RemoveBinomial { chance } => {
            remove_binomial(level_calc(gen_, *chance, level)?, value, random)
        }
        ValueEffectBody::Exponential { base, exponent } => {
            let base = level_calc(gen_, *base, level)?;
            let exponent = level_calc(gen_, *exponent, level)?;
            (f64::from(value) * jmath::pow(f64::from(base), f64::from(exponent))) as f32
        }
        ValueEffectBody::Set { value: amount } => level_calc(gen_, *amount, level)?,
    })
}

/// `AbstractFurnaceBlockEntity.getBurnDuration`: a constant, or the named provider through `getInt`.
pub fn eval_cooking_fuel<I: LootItems>(
    gen_: &LootGeneration,
    id: CookingFuelId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<i32, LootError> {
    match gen_.cooking_fuel(id).burn_time {
        ResolvableInt::Constant(value) => Ok(value),
        ResolvableInt::Reference(provider) => eval_int(gen_, provider, cx, visit),
    }
}

/// `AbstractFurnaceBlockEntity.getSpeedMultiplier`: a constant, or the named provider through `getFloat`.
pub fn eval_cooking_speed<I: LootItems>(
    gen_: &LootGeneration,
    id: CookingFuelId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    match gen_.cooking_fuel(id).speed_multiplier {
        ResolvableFloat::Constant(value) => Ok(value),
        ResolvableFloat::Reference(provider) => eval_float(gen_, provider, cx, visit),
    }
}

pub(crate) fn level_calc(
    gen_: &LootGeneration,
    id: LevelValueId,
    level: i32,
) -> Result<f32, LootError> {
    Ok(match gen_.level_value(id) {
        LevelValueBody::Constant { value } => *value,
        LevelValueBody::Clamped { value, min, max } => {
            let value = level_calc(gen_, *value, level)?;
            if value < *min {
                *min
            } else {
                jmath::min_f32(value, *max)
            }
        }
        LevelValueBody::Fraction {
            numerator,
            denominator,
        } => {
            let denominator = level_calc(gen_, *denominator, level)?;
            if denominator == 0.0 {
                0.0
            } else {
                level_calc(gen_, *numerator, level)? / denominator
            }
        }
        LevelValueBody::LevelsSquared { added } => level.wrapping_mul(level) as f32 + *added,
        LevelValueBody::Linear {
            base,
            per_level_above_first,
        } => *base + *per_level_above_first * (level.wrapping_sub(1) as f32),
        LevelValueBody::Exponent { base, power } => {
            let base = level_calc(gen_, *base, level)?;
            let power = level_calc(gen_, *power, level)?;
            jmath::pow(f64::from(base), f64::from(power)) as f32
        }
        LevelValueBody::Lookup { values, fallback } => {
            if i64::from(level) <= values.len() as i64 {
                let at = usize::try_from(level.wrapping_sub(1)).ok();
                *at.and_then(|at| values.get(at)).ok_or_else(|| {
                    LootError::Effect(format!("lookup level {level} is below the first value"))
                })?
            } else {
                level_calc(gen_, *fallback, level)?
            }
        }
    })
}

/// Java `!(a <= b)`: true for NaN.
fn not_le(a: f32, b: f32) -> bool {
    !matches!(a.partial_cmp(&b), Some(Ordering::Less | Ordering::Equal))
}

/// Java `!(a < b)`: true for NaN.
fn not_lt(a: f32, b: f32) -> bool {
    !matches!(a.partial_cmp(&b), Some(Ordering::Less))
}

fn remove_binomial(p: f32, n: f32, random: &mut dyn RollRandom) -> f32 {
    let mut drop = 0_i32;
    if not_le(n, 128.0) && not_lt(n * p, 20.0) && not_lt(n * (1.0 - p), 20.0) {
        let mean = f64::from(n * p).floor();
        let sigma = f64::from(n * p * (1.0 - p)).sqrt();
        let drawn = jmath::round_f64(mean + random.next_gaussian() * sigma) as i32;
        drop = drawn.max(0).min(n as i32);
    } else {
        let mut y = 0_i32;
        while (y as f32) < n {
            if random.next_float() < p {
                drop += 1;
            }
            y = y.wrapping_add(1);
        }
    }
    n - drop as f32
}

/// `WeightedList.getRandomOrThrow`: the total is checked at the pick, then one `nextInt(total)` selects.
fn weighted_pick(
    weights: impl Iterator<Item = i32> + Clone,
    random: &mut dyn RollRandom,
) -> Result<usize, LootError> {
    let sum: i64 = weights.clone().map(i64::from).sum();
    let total = i32::try_from(sum).map_err(|_| LootError::Weight { total: sum })?;
    if total == 0 {
        return Err(LootError::Weight { total: sum });
    }
    let mut selection = random.next_int_bound(total)?;
    for (index, weight) in weights.enumerate() {
        selection = selection.wrapping_sub(weight);
        if selection < 0 {
            return Ok(index);
        }
    }
    Err(LootError::Weight { total: sum })
}

fn sqrt_f32(value: f32) -> f32 {
    f64::from(value).sqrt() as f32
}

fn recursive_reference() -> ProviderFailure {
    Arithmetic("recursive number provider reference".to_owned()).into()
}

fn env_unavailable(attribute: &Identifier) -> ProviderFailure {
    ProviderFailure::Loot(LootError::Effect(format!(
        "environment_attribute {attribute}: LootLevelReads has no lookup from an attribute name to an EnvAttr"
    )))
}

#[derive(Clone, Copy)]
enum Numeric {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
}

impl Numeric {
    fn of(tag: &Tag) -> Option<Self> {
        match tag {
            Tag::Byte(value) => Some(Self::Byte(*value)),
            Tag::Short(value) => Some(Self::Short(*value)),
            Tag::Int(value) => Some(Self::Int(*value)),
            Tag::Long(value) => Some(Self::Long(*value)),
            Tag::Float(bits) => Some(Self::Float(f32::from_bits(*bits))),
            Tag::Double(bits) => Some(Self::Double(f64::from_bits(*bits))),
            Tag::End
            | Tag::ByteArray(_)
            | Tag::String(_)
            | Tag::List(_)
            | Tag::Compound(_)
            | Tag::IntArray(_)
            | Tag::LongArray(_) => None,
        }
    }

    /// Java `Number.intValue()` on the boxed tag value.
    fn int_value(self) -> i32 {
        match self {
            Self::Byte(value) => i32::from(value),
            Self::Short(value) => i32::from(value),
            Self::Int(value) => value,
            Self::Long(value) => value as i32,
            Self::Float(value) => value as i32,
            Self::Double(value) => value as i32,
        }
    }

    /// Java `Number.floatValue()` on the boxed tag value.
    fn float_value(self) -> f32 {
        match self {
            Self::Byte(value) => f32::from(value),
            Self::Short(value) => f32::from(value),
            Self::Int(value) => value as f32,
            Self::Long(value) => value as f32,
            Self::Float(value) => value,
            Self::Double(value) => value as f32,
        }
    }
}

#[derive(Clone, Copy)]
enum Operand {
    Int(IntId),
    Float(FloatId),
}

impl Operand {
    fn frame(self) -> Frame {
        match self {
            Self::Int(id) => Frame::Int(id),
            Self::Float(id) => Frame::Float(id),
        }
    }
}

/// The operand evaluated at position `at`, in vanilla's evaluation order; `None` once every operand is done.
fn int_operand(node: &IntBody, at: usize) -> Option<Operand> {
    let pair = |first: IntId, second: IntId| match at {
        0 => Some(Operand::Int(first)),
        1 => Some(Operand::Int(second)),
        _ => None,
    };
    match node {
        IntBody::Abs { input } | IntBody::Negate { input } => {
            (at == 0).then_some(Operand::Int(*input))
        }
        IntBody::Avg { inputs }
        | IntBody::Max { inputs }
        | IntBody::Min { inputs }
        | IntBody::Mul { inputs }
        | IntBody::Add { inputs } => inputs.get(at).map(|input| Operand::Int(*input)),
        IntBody::Binomial { n, p } => match at {
            0 => Some(Operand::Int(*n)),
            1 => Some(Operand::Float(*p)),
            _ => None,
        },
        IntBody::Sub { left, right }
        | IntBody::FloorMod { left, right }
        | IntBody::FloorDiv { left, right }
        | IntBody::Mod { left, right }
        | IntBody::Div { left, right } => pair(*left, *right),
        IntBody::Pow { base, exponent } => pair(*base, *exponent),
        IntBody::Uniform { min, max } => pair(*min, *max),
        IntBody::FromFloat { input } => (at == 0).then_some(Operand::Float(*input)),
        IntBody::Constant { .. }
        | IntBody::EnvironmentAttribute { .. }
        | IntBody::Conditional { .. }
        | IntBody::NumberDispatcher { .. }
        | IntBody::Score { .. }
        | IntBody::Storage { .. }
        | IntBody::WeightedList { .. } => None,
    }
}

/// As [`int_operand`]; float `mod` reads its divisor first, so its operands are `right`, then `left`.
fn float_operand(node: &FloatBody, at: usize) -> Option<Operand> {
    let pair = |first: FloatId, second: FloatId| match at {
        0 => Some(Operand::Float(first)),
        1 => Some(Operand::Float(second)),
        _ => None,
    };
    match node {
        FloatBody::Abs { input }
        | FloatBody::Ceil { input }
        | FloatBody::Cos { input }
        | FloatBody::Floor { input }
        | FloatBody::Negate { input }
        | FloatBody::Round { input }
        | FloatBody::Sin { input }
        | FloatBody::Sqrt { input }
        | FloatBody::Truncate { input } => (at == 0).then_some(Operand::Float(*input)),
        FloatBody::Avg { inputs }
        | FloatBody::Length { inputs }
        | FloatBody::Max { inputs }
        | FloatBody::Min { inputs }
        | FloatBody::Mul { inputs }
        | FloatBody::Add { inputs } => inputs.get(at).map(|input| Operand::Float(*input)),
        FloatBody::Sub { left, right } | FloatBody::Div { left, right } => pair(*left, *right),
        FloatBody::Mod { left, right } => pair(*right, *left),
        FloatBody::Pow { base, exponent } => pair(*base, *exponent),
        FloatBody::Uniform { min, max } => pair(*min, *max),
        FloatBody::FromInt { input } => (at == 0).then_some(Operand::Int(*input)),
        FloatBody::Constant { .. }
        | FloatBody::Conditional { .. }
        | FloatBody::EnchantmentLevel { .. }
        | FloatBody::EnvironmentAttribute { .. }
        | FloatBody::NumberDispatcher { .. }
        | FloatBody::Storage { .. }
        | FloatBody::WeightedList { .. } => None,
    }
}

#[derive(Clone, Copy)]
struct Bases {
    ints: usize,
    floats: usize,
}

#[derive(Clone, Copy)]
enum Frame {
    Int(IntId),
    Float(FloatId),
    LeaveInt(IntId),
    LeaveFloat(FloatId),
    IntOp {
        id: IntId,
        at: usize,
        bases: Bases,
    },
    FloatOp {
        id: FloatId,
        at: usize,
        bases: Bases,
    },
}

/// A suspended provider keeps its place here, so a long holder chain never grows the native stack.
struct Machine<'m, S, I> {
    gen_: &'m LootGeneration,
    session: &'m mut S,
    visit: &'m mut VisitStack,
    work: Vec<Frame>,
    ints: Vec<i32>,
    floats: Vec<f32>,
    items: PhantomData<fn() -> I>,
}

impl<'m, 'i, I: LootItems + 'i, S: LootSession<'i, I>> Machine<'m, S, I> {
    fn new(
        gen_: &'m LootGeneration,
        session: &'m mut S,
        visit: &'m mut VisitStack,
        start: Frame,
    ) -> Self {
        Self {
            gen_,
            session,
            visit,
            work: vec![start],
            ints: Vec::new(),
            floats: Vec::new(),
            items: PhantomData,
        }
    }

    fn run(&mut self) -> Result<(), ProviderFailure> {
        let result = self.drive();
        if result.is_err() {
            self.unwind();
        }
        result
    }

    fn unwind(&mut self) {
        while let Some(frame) = self.work.pop() {
            match frame {
                Frame::LeaveInt(id) => self.visit.exit_int(id),
                Frame::LeaveFloat(id) => self.visit.exit_float(id),
                Frame::Int(_) | Frame::Float(_) | Frame::IntOp { .. } | Frame::FloatOp { .. } => {}
            }
        }
    }

    fn drive(&mut self) -> Result<(), ProviderFailure> {
        while let Some(frame) = self.work.pop() {
            match frame {
                Frame::Int(id) => self.begin_int(id)?,
                Frame::Float(id) => self.begin_float(id)?,
                Frame::LeaveInt(id) => self.visit.exit_int(id),
                Frame::LeaveFloat(id) => self.visit.exit_float(id),
                Frame::IntOp { id, at, bases } => self.resume_int(id, at, bases)?,
                Frame::FloatOp { id, at, bases } => self.resume_float(id, at, bases)?,
            }
        }
        Ok(())
    }

    fn bases(&self) -> Bases {
        Bases {
            ints: self.ints.len(),
            floats: self.floats.len(),
        }
    }

    fn test(&mut self, condition: ConditionId) -> Result<bool, LootError> {
        super::conditions::test_condition_in(
            self.gen_,
            condition,
            &mut *self.session,
            &mut *self.visit,
        )
    }

    fn score(&mut self, target: &ScoreName, objective: &str) -> Result<Option<i32>, LootError> {
        self.session.with(|cx| {
            Ok(match target {
                ScoreName::Fixed(name) => cx.ops.reads.score(name, objective),
                ScoreName::Context(which) => target_facts(cx.ops.facts, *which)
                    .and_then(|entity| entity.lazy.score(objective)),
            })
        })
    }

    fn stored(&mut self, access: &StoredNumber) -> Result<Option<Numeric>, LootError> {
        let root = self.session.with(|cx| {
            let storage = cx.ops.reads.storage(&access.storage);
            Ok(Tag::Compound(
                storage.map_or_else(Compound::default, |nbt| nbt.compound().clone()),
            ))
        })?;
        let path = ParsedNbtPath::parse(&access.path.0).map_err(|error| {
            LootError::Effect(format!("storage path {}: {}", access.path.0, error.key))
        })?;
        Ok(match path.get(&root) {
            Ok(tags) => match tags.as_slice() {
                [only] => Numeric::of(only),
                _ => None,
            },
            Err(_) => None,
        })
    }

    fn begin_int(&mut self, id: IntId) -> Result<(), ProviderFailure> {
        let gen_ = self.gen_;
        let node = gen_.int(id);
        if !matches!(node, IntBody::Constant { .. }) {
            if !self.visit.enter_int(id) {
                return Err(recursive_reference());
            }
            self.work.push(Frame::LeaveInt(id));
        }
        match node {
            IntBody::Constant { value } => self.ints.push(*value),
            IntBody::EnvironmentAttribute { attribute } => return Err(env_unavailable(attribute)),
            IntBody::Conditional {
                condition,
                on_true,
                on_false,
            } => {
                let taken = self.test(*condition)?;
                self.work
                    .push(Frame::Int(if taken { *on_true } else { *on_false }));
            }
            IntBody::NumberDispatcher { cases, r#default } => {
                let mut chosen = *r#default;
                for case in cases.iter() {
                    if self.test(case.condition)? {
                        chosen = case.value;
                        break;
                    }
                }
                self.work.push(Frame::Int(chosen));
            }
            IntBody::WeightedList { distribution } => {
                let at = self.session.with(|cx| {
                    weighted_pick(
                        distribution.iter().map(|entry| entry.weight),
                        &mut *cx.stream,
                    )
                })?;
                self.work.push(Frame::Int(distribution[at].data));
            }
            IntBody::Score {
                target,
                score,
                fallback,
            } => match self.score(target, score)? {
                Some(value) => self.ints.push(value),
                None => self.work.push(Frame::Int(*fallback)),
            },
            IntBody::Storage { access, fallback } => match self.stored(access)? {
                Some(number) => self.ints.push(number.int_value()),
                None => self.work.push(Frame::Int(*fallback)),
            },
            IntBody::Abs { .. }
            | IntBody::Avg { .. }
            | IntBody::Binomial { .. }
            | IntBody::Sub { .. }
            | IntBody::Max { .. }
            | IntBody::Min { .. }
            | IntBody::FloorMod { .. }
            | IntBody::FloorDiv { .. }
            | IntBody::Mod { .. }
            | IntBody::Div { .. }
            | IntBody::Negate { .. }
            | IntBody::Pow { .. }
            | IntBody::Mul { .. }
            | IntBody::Add { .. }
            | IntBody::Uniform { .. }
            | IntBody::FromFloat { .. } => {
                let bases = self.bases();
                self.work.push(Frame::IntOp { id, at: 0, bases });
            }
        }
        Ok(())
    }

    fn begin_float(&mut self, id: FloatId) -> Result<(), ProviderFailure> {
        let gen_ = self.gen_;
        let node = gen_.float(id);
        if !matches!(node, FloatBody::Constant { .. }) {
            if !self.visit.enter_float(id) {
                return Err(recursive_reference());
            }
            self.work.push(Frame::LeaveFloat(id));
        }
        match node {
            FloatBody::Constant { value } => self.floats.push(*value),
            FloatBody::EnvironmentAttribute { attribute } => {
                return Err(env_unavailable(attribute));
            }
            FloatBody::EnchantmentLevel { amount } => {
                let level = self
                    .session
                    .with(|cx| Ok(cx.ops.facts.enchantment_level.unwrap_or(0)))?;
                let value = level_calc(gen_, *amount, level)?;
                self.floats.push(value);
            }
            FloatBody::Conditional {
                condition,
                on_true,
                on_false,
            } => {
                let taken = self.test(*condition)?;
                self.work
                    .push(Frame::Float(if taken { *on_true } else { *on_false }));
            }
            FloatBody::NumberDispatcher { cases, r#default } => {
                let mut chosen = *r#default;
                for case in cases.iter() {
                    if self.test(case.condition)? {
                        chosen = case.value;
                        break;
                    }
                }
                self.work.push(Frame::Float(chosen));
            }
            FloatBody::WeightedList { distribution } => {
                let at = self.session.with(|cx| {
                    weighted_pick(
                        distribution.iter().map(|entry| entry.weight),
                        &mut *cx.stream,
                    )
                })?;
                self.work.push(Frame::Float(distribution[at].data));
            }
            FloatBody::Storage { access, fallback } => match self.stored(access)? {
                Some(number) => self.floats.push(number.float_value()),
                None => self.work.push(Frame::Float(*fallback)),
            },
            FloatBody::Abs { .. }
            | FloatBody::Avg { .. }
            | FloatBody::Ceil { .. }
            | FloatBody::Cos { .. }
            | FloatBody::Sub { .. }
            | FloatBody::Floor { .. }
            | FloatBody::FromInt { .. }
            | FloatBody::Length { .. }
            | FloatBody::Max { .. }
            | FloatBody::Min { .. }
            | FloatBody::Mod { .. }
            | FloatBody::Negate { .. }
            | FloatBody::Pow { .. }
            | FloatBody::Mul { .. }
            | FloatBody::Div { .. }
            | FloatBody::Round { .. }
            | FloatBody::Sin { .. }
            | FloatBody::Sqrt { .. }
            | FloatBody::Add { .. }
            | FloatBody::Truncate { .. }
            | FloatBody::Uniform { .. } => {
                let bases = self.bases();
                self.work.push(Frame::FloatOp { id, at: 0, bases });
            }
        }
        Ok(())
    }

    fn resume_int(&mut self, id: IntId, at: usize, bases: Bases) -> Result<(), ProviderFailure> {
        let node = self.gen_.int(id);
        if let Some(operand) = int_operand(node, at) {
            self.work.push(Frame::IntOp {
                id,
                at: at + 1,
                bases,
            });
            self.work.push(operand.frame());
            return Ok(());
        }
        let value = self.apply_int(node, bases)?;
        self.ints.truncate(bases.ints);
        self.floats.truncate(bases.floats);
        self.ints.push(value);
        Ok(())
    }

    fn resume_float(
        &mut self,
        id: FloatId,
        at: usize,
        bases: Bases,
    ) -> Result<(), ProviderFailure> {
        let node = self.gen_.float(id);
        // Vanilla's float `mod` reads no dividend when the divisor is zero.
        if matches!(node, FloatBody::Mod { .. }) && at == 1 && self.floats.last() == Some(&0.0) {
            self.ints.truncate(bases.ints);
            self.floats.truncate(bases.floats);
            self.floats.push(f32::NAN);
            return Ok(());
        }
        if let Some(operand) = float_operand(node, at) {
            self.work.push(Frame::FloatOp {
                id,
                at: at + 1,
                bases,
            });
            self.work.push(operand.frame());
            return Ok(());
        }
        let value = self.apply_float(node, bases)?;
        self.ints.truncate(bases.ints);
        self.floats.truncate(bases.floats);
        self.floats.push(value);
        Ok(())
    }

    fn apply_int(&mut self, node: &IntBody, bases: Bases) -> Result<i32, ProviderFailure> {
        let ints = &self.ints[bases.ints..];
        let floats = &self.floats[bases.floats..];
        let sum = || {
            ints.iter()
                .map(|&v| i64::from(v))
                .fold(0_i64, i64::wrapping_add)
        };
        Ok(match node {
            IntBody::Abs { .. } => number::abs_exact(ints[0])?,
            IntBody::Avg { .. } => {
                if ints.is_empty() {
                    return Err(Arithmetic("/ by zero".to_owned()).into());
                }
                number::long_to_int_safe(sum() / ints.len() as i64)?
            }
            IntBody::Binomial { .. } => {
                let (n, p) = (ints[0], floats[0]);
                if !p.is_finite() {
                    return Err(Arithmetic(format!("Invalid value: {}", float_to_string(p))).into());
                }
                self.session.with(|cx| {
                    let mut hits = 0_i32;
                    for _ in 0..n.max(0) {
                        if cx.stream.next_float() < p {
                            hits += 1;
                        }
                    }
                    Ok(hits)
                })?
            }
            IntBody::Sub { .. } => number::sub_exact(ints[0], ints[1])?,
            IntBody::Max { .. } => ints.iter().copied().fold(i32::MIN, i32::max),
            IntBody::Min { .. } => ints.iter().copied().fold(i32::MAX, i32::min),
            IntBody::FloorMod { .. } => number::floor_mod(ints[0], ints[1])?,
            IntBody::FloorDiv { .. } => number::floor_div_exact(ints[0], ints[1])?,
            IntBody::Mod { .. } => number::rem(ints[0], ints[1])?,
            IntBody::Div { .. } => number::div(ints[0], ints[1])?,
            IntBody::Negate { .. } => number::negate_exact(ints[0])?,
            IntBody::Pow { .. } => {
                let (base, exponent) = (ints[0], ints[1]);
                if base == 0 && exponent == 0 {
                    return Err(Arithmetic(
                        "Result of 0 to the power of 0 is undefined".to_owned(),
                    )
                    .into());
                }
                number::pow_exact(base, exponent)?
            }
            IntBody::Mul { .. } => number::long_to_int_safe(
                ints.iter()
                    .fold(1_i64, |acc, &v| acc.wrapping_mul(i64::from(v))),
            )?,
            IntBody::Add { .. } => number::long_to_int_safe(sum())?,
            IntBody::Uniform { .. } => {
                let (min, max) = (ints[0], ints[1]);
                if min >= max {
                    min
                } else {
                    let bound = max.wrapping_sub(min).wrapping_add(1);
                    self.session
                        .with(|cx| Ok(cx.stream.next_int_bound(bound)?))?
                        .wrapping_add(min)
                }
            }
            IntBody::FromFloat { .. } => number::float_to_int_safe(floats[0])?,
            IntBody::Constant { .. }
            | IntBody::EnvironmentAttribute { .. }
            | IntBody::Conditional { .. }
            | IntBody::NumberDispatcher { .. }
            | IntBody::Score { .. }
            | IntBody::Storage { .. }
            | IntBody::WeightedList { .. } => {
                unreachable!("a leaf int provider resolves when it begins")
            }
        })
    }

    fn apply_float(&mut self, node: &FloatBody, bases: Bases) -> Result<f32, LootError> {
        let ints = &self.ints[bases.ints..];
        let floats = &self.floats[bases.floats..];
        Ok(match node {
            FloatBody::Abs { .. } => floats[0].abs(),
            FloatBody::Avg { .. } => {
                floats.iter().fold(0.0_f32, |sum, &v| sum + v) / floats.len() as f32
            }
            FloatBody::Ceil { .. } => mth::ceil_f32(floats[0]) as f32,
            FloatBody::Cos { .. } => mth::cos(f64::from(floats[0])),
            FloatBody::Sub { .. } => floats[0] - floats[1],
            FloatBody::Floor { .. } => floats[0].floor(),
            FloatBody::FromInt { .. } => ints[0] as f32,
            FloatBody::Length { .. } => {
                sqrt_f32(floats.iter().fold(0.0_f32, |sum, &v| sum + v * v))
            }
            FloatBody::Max { .. } => floats.iter().copied().fold(-f32::MAX, jmath::max_f32),
            FloatBody::Min { .. } => floats.iter().copied().fold(f32::MAX, jmath::min_f32),
            FloatBody::Mod { .. } => floats[1] % floats[0],
            FloatBody::Negate { .. } => -floats[0],
            FloatBody::Pow { .. } => {
                let (base, exponent) = (floats[0], floats[1]);
                if base == 0.0 && exponent == 0.0 {
                    f32::NAN
                } else {
                    jmath::pow(f64::from(base), f64::from(exponent)) as f32
                }
            }
            FloatBody::Mul { .. } => floats.iter().fold(1.0_f32, |product, &v| product * v),
            FloatBody::Div { .. } => floats[0] / floats[1],
            FloatBody::Round { .. } => jmath::round_f32(floats[0]) as f32,
            FloatBody::Sin { .. } => mth::sin(f64::from(floats[0])),
            FloatBody::Sqrt { .. } => sqrt_f32(floats[0]),
            FloatBody::Add { .. } => floats.iter().fold(0.0_f32, |sum, &v| sum + v),
            FloatBody::Truncate { .. } => {
                if floats[0] > 0.0 {
                    floats[0].floor()
                } else {
                    floats[0].ceil()
                }
            }
            FloatBody::Uniform { .. } => {
                let (min, max) = (floats[0], floats[1]);
                if min >= max {
                    min
                } else {
                    self.session.with(|cx| Ok(cx.stream.next_float()))? * (max - min) + min
                }
            }
            FloatBody::Constant { .. }
            | FloatBody::Conditional { .. }
            | FloatBody::EnchantmentLevel { .. }
            | FloatBody::EnvironmentAttribute { .. }
            | FloatBody::NumberDispatcher { .. }
            | FloatBody::Storage { .. }
            | FloatBody::WeightedList { .. } => {
                unreachable!("a leaf float provider resolves when it begins")
            }
        })
    }
}
