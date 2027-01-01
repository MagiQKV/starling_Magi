//! K-P1 entry 5: enchantment value effects, bound conditions, and menu selection over the bound loot tree.
#![deny(clippy::wildcard_enum_match_arm)]
use crate::loot::access::{LootCx, LootEntityFacts, LootError, LootFacts, LootItems};
use crate::loot::bind::{BindError, GenerationSources, InlineKind, InlineRoot, LootGeneration};
use crate::loot::conditions::test_condition;
use crate::loot::kinds::{EnchantmentTarget, EntityTarget};
use crate::loot::providers::{eval_level_value, eval_value_effect, level_calc, run_value_effect};
use crate::loot::roll_random::RollRandom;
use crate::loot::schema::ConditionBody;
use crate::loot::tree::{ConditionId, EnchantmentValueComponent, LevelValueId, ValueEffectId};
use crate::loot::visit::VisitStack;
use serde_json::{Map, Value};
use std::fmt;
use std::sync::Arc;
use sunrise_core::jmath;

/// Failure binding or evaluating a JSON enchantment value, value effect, or condition.
#[derive(Clone, Debug, PartialEq)]
pub enum EnchantValueError {
    Bind(BindError),
    Eval(LootError),
}

impl From<BindError> for EnchantValueError {
    fn from(error: BindError) -> Self {
        Self::Bind(error)
    }
}

impl From<LootError> for EnchantValueError {
    fn from(error: LootError) -> Self {
        Self::Eval(error)
    }
}

impl fmt::Display for EnchantValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bind(error) => write!(f, "bind error: {error}"),
            Self::Eval(error) => write!(f, "evaluation error: {error}"),
        }
    }
}

impl std::error::Error for EnchantValueError {}

/// `LevelBasedValue.calculate` through the provider engine.
pub fn level_value<I: LootItems>(
    gen_: &LootGeneration,
    id: LevelValueId,
    level: i32,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    eval_level_value(gen_, id, level, cx, visit)
}

/// A JSON `LevelBasedValue` bound once against its generation sources for repeated evaluation.
#[derive(Clone)]
pub struct BoundJsonLevelValue(JsonLevelValue);

#[derive(Clone)]
enum JsonLevelValue {
    Constant(f32),
    Bound(Arc<(LootGeneration, LevelValueId)>),
}

impl BoundJsonLevelValue {
    /// Binds `value` against `sources`, failing on malformed JSON or unknown value kinds.
    pub fn try_bind_with(
        value: &Value,
        sources: &dyn GenerationSources,
    ) -> Result<Self, BindError> {
        if let Some(constant) = value.as_f64() {
            return Ok(Self(JsonLevelValue::Constant(constant as f32)));
        }
        LootGeneration::bind_level_value(value, sources, "level_value")
            .map(|bound| Self(JsonLevelValue::Bound(Arc::new(bound))))
    }

    /// `LevelBasedValue.calculate`, surfacing any evaluator error.
    pub fn try_calculate(&self, level: u32) -> Result<f32, LootError> {
        match &self.0 {
            JsonLevelValue::Constant(constant) => Ok(*constant),
            JsonLevelValue::Bound(bound) => {
                let level = i32::try_from(level).unwrap_or(i32::MAX);
                level_calc(&bound.0, bound.1, level)
            }
        }
    }
}

/// Binds and calculates a JSON `LevelBasedValue` against `sources`.
pub fn eval_json_level_value(
    v: &Value,
    level: u32,
    sources: &dyn GenerationSources,
) -> Result<f32, EnchantValueError> {
    Ok(BoundJsonLevelValue::try_bind_with(v, sources)?.try_calculate(level)?)
}

/// A JSON enchantment value effect bound once against its generation sources for repeated `try_process`.
#[derive(Clone)]
pub struct BoundJsonValueEffect(Arc<(LootGeneration, ValueEffectId)>);

impl BoundJsonValueEffect {
    /// Binds `effect` against `sources`, failing on malformed JSON or unknown effect kinds.
    pub fn try_bind_with(
        effect: &Value,
        sources: &dyn GenerationSources,
    ) -> Result<Self, BindError> {
        LootGeneration::bind_value_effect(effect, sources, "effect")
            .map(|bound| Self(Arc::new(bound)))
    }

    /// `EnchantmentValueEffect.process`, surfacing any evaluator error.
    pub fn try_process(
        &self,
        level: u32,
        random: &mut dyn RollRandom,
        value: f32,
    ) -> Result<f32, LootError> {
        let level = i32::try_from(level).unwrap_or(i32::MAX);
        run_value_effect(&self.0.0, self.0.1, level, value, random)
    }
}

/// Binds and runs a JSON `EnchantmentValueEffect` against `sources`.
pub fn eval_json_value_effect(
    effect: &Value,
    level: u32,
    random: &mut dyn RollRandom,
    value: f32,
    sources: &dyn GenerationSources,
) -> Result<f32, EnchantValueError> {
    Ok(BoundJsonValueEffect::try_bind_with(effect, sources)?.try_process(level, random, value)?)
}

/// Extra entity facts for enchantment entity sub-predicates that `LootEntityReads` does not yet carry.
#[derive(Clone, Copy, Default)]
pub struct EnchantmentEntityExtra<'a> {
    pub on_ground: Option<bool>,
    pub flying: Option<bool>,
    pub fall_distance: Option<f64>,
    pub horizontal_speed: Option<f64>,
    pub movement_affected_by: Option<&'a str>,
    pub periodic_tick: Option<u32>,
}

/// Enchantment-only facts paired with a K-P1 `LootCx` when evaluating bound enchantment conditions.
pub trait EnchantmentConditionExtra {
    fn entity_extra(&self, target: EntityTarget) -> EnchantmentEntityExtra<'_>;
    fn block_matches(&self, block_predicate: &Value, block: &str) -> Result<bool, LootError>;
    fn damage_is_direct(&self) -> Option<bool> {
        None
    }
}

/// A JSON loot condition bound once through K-P1 `LootGeneration::bind_inline`.
#[derive(Clone)]
pub struct BoundJsonCondition(Arc<(LootGeneration, ConditionId)>);

impl BoundJsonCondition {
    /// Binds `condition` on top of `base` using `sources` via the canonical K-P1 loot binder.
    pub fn try_bind_in(
        base: &LootGeneration,
        condition: &Value,
        sources: &dyn GenerationSources,
    ) -> Result<Self, BindError> {
        let node = base.bind_inline(InlineKind::Condition, condition, sources, "condition")?;
        let InlineRoot::Condition(id) = node.root else {
            unreachable!("InlineKind::Condition binds to InlineRoot::Condition");
        };
        Ok(Self(Arc::new((node.generation, id))))
    }

    /// Binds an inline condition with no named predicate references against `sources`.
    pub fn try_bind_with(
        condition: &Value,
        sources: &dyn GenerationSources,
    ) -> Result<Self, BindError> {
        let base = crate::loot::default_generation();
        Self::try_bind_in(&base, condition, sources)
    }

    /// Evaluates this bound condition directly through `loot::conditions::test_condition`.
    pub fn try_test<I: LootItems>(&self, cx: &mut LootCx<'_, '_, I>) -> Result<bool, LootError> {
        let mut visit = VisitStack::default();
        test_condition(&self.0.0, self.0.1, cx, &mut visit)
    }

    /// Evaluates this bound condition through K-P1, supplying `extra` for enchantment-only entity fields.
    pub fn try_test_with_extra<I: LootItems>(
        &self,
        cx: &mut LootCx<'_, '_, I>,
        extra: &dyn EnchantmentConditionExtra,
        sources: &dyn GenerationSources,
    ) -> Result<bool, LootError> {
        let mut visit = VisitStack::default();
        eval_condition_with_extra(&self.0.0, self.0.1, cx, extra, sources, &mut visit)
    }
}

fn target_entity<'a>(facts: &LootFacts<'a>, target: EntityTarget) -> Option<LootEntityFacts<'a>> {
    match target {
        EntityTarget::This => facts.this,
        EntityTarget::Attacker => facts.attacker,
        EntityTarget::DirectAttacker => facts.direct_attacker,
        EntityTarget::AttackingPlayer => facts.last_damage_player,
        EntityTarget::TargetEntity => facts.target,
        EntityTarget::InteractingEntity => facts.interacting,
    }
}

fn strip_mc(key: &str) -> &str {
    key.strip_prefix("minecraft:").unwrap_or(key)
}

fn entity_predicate_needs_extra(predicate: &Value) -> bool {
    let Some(obj) = predicate.as_object() else {
        return false;
    };
    obj.iter().any(|(key, value)| match strip_mc(key) {
        "movement" | "movement_affected_by" | "periodic_tick" => true,
        "flags" => value.as_object().is_some_and(|flags| {
            flags.contains_key("is_on_ground") || flags.contains_key("is_flying")
        }),
        _ => false,
    })
}

fn damage_predicate_needs_extra(
    predicate: &Value,
    facts: &LootFacts<'_>,
    extra: &dyn EnchantmentConditionExtra,
) -> bool {
    let Some(obj) = predicate.as_object() else {
        return false;
    };
    obj.get("direct_entity")
        .is_some_and(entity_predicate_needs_extra)
        || obj
            .get("source_entity")
            .is_some_and(entity_predicate_needs_extra)
        || (obj.contains_key("is_direct")
            && facts
                .damage
                .is_some_and(|damage| damage.direct.is_none() && damage.causing.is_none())
            && extra.damage_is_direct().is_some())
}

fn eval_condition_with_extra<I: LootItems>(
    gen_: &LootGeneration,
    id: ConditionId,
    cx: &mut LootCx<'_, '_, I>,
    extra: &dyn EnchantmentConditionExtra,
    sources: &dyn GenerationSources,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    match &gen_.condition(id).body {
        ConditionBody::Inverted { term } => {
            if !visit.enter_predicate(id) {
                return Ok(false);
            }
            let held = eval_condition_with_extra(gen_, *term, cx, extra, sources, visit);
            visit.exit_predicate(id);
            Ok(!held?)
        }
        ConditionBody::AnyOf { terms } => {
            if !visit.enter_predicate(id) {
                return Ok(false);
            }
            let mut result = Ok(false);
            for &term in terms.iter() {
                match eval_condition_with_extra(gen_, term, cx, extra, sources, visit) {
                    Ok(true) => {
                        result = Ok(true);
                        break;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            visit.exit_predicate(id);
            result
        }
        ConditionBody::AllOf { terms } => {
            if !visit.enter_predicate(id) {
                return Ok(false);
            }
            let mut result = Ok(true);
            for &term in terms.iter() {
                match eval_condition_with_extra(gen_, term, cx, extra, sources, visit) {
                    Ok(true) => {}
                    Ok(false) => {
                        result = Ok(false);
                        break;
                    }
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            }
            visit.exit_predicate(id);
            result
        }
        ConditionBody::EntityProperties { predicate, entity } => match predicate {
            Some(predicate) if entity_predicate_needs_extra(predicate) => {
                if !visit.enter_predicate(id) {
                    return Ok(false);
                }
                let held = eval_entity_predicate_with_extra(predicate, *entity, cx, extra, sources);
                visit.exit_predicate(id);
                held
            }
            Some(_) | None => test_condition(gen_, id, cx, visit),
        },
        ConditionBody::DamageSourceProperties { predicate } => match predicate {
            Some(predicate) if damage_predicate_needs_extra(predicate, cx.ops.facts, extra) => {
                if !visit.enter_predicate(id) {
                    return Ok(false);
                }
                let held = eval_damage_predicate_with_extra(predicate, cx, extra, sources);
                visit.exit_predicate(id);
                held
            }
            Some(_) | None => test_condition(gen_, id, cx, visit),
        },
        ConditionBody::RandomChance { .. }
        | ConditionBody::RandomChanceWithEnchantedBonus { .. }
        | ConditionBody::KilledByPlayer
        | ConditionBody::EntityScores { .. }
        | ConditionBody::MatchBlock { .. }
        | ConditionBody::MatchTool { .. }
        | ConditionBody::TableBonus { .. }
        | ConditionBody::SurvivesExplosion
        | ConditionBody::LocationCheck { .. }
        | ConditionBody::WeatherCheck { .. }
        | ConditionBody::TimeCheck { .. }
        | ConditionBody::IntValueCheck { .. }
        | ConditionBody::FloatValueCheck { .. }
        | ConditionBody::EnchantmentActiveCheck { .. }
        | ConditionBody::EnvironmentAttributeCheck { .. }
        | ConditionBody::Registered(_) => test_condition(gen_, id, cx, visit),
    }
}

fn eval_entity_predicate_with_extra<I: LootItems>(
    predicate: &Value,
    entity: EntityTarget,
    cx: &mut LootCx<'_, '_, I>,
    extra: &dyn EnchantmentConditionExtra,
    sources: &dyn GenerationSources,
) -> Result<bool, LootError> {
    if target_entity(cx.ops.facts, entity).is_none() {
        return Ok(false);
    }
    let obj = predicate
        .as_object()
        .ok_or_else(|| LootError::Effect(format!("malformed entity predicate: {predicate}")))?;
    let mut base = Map::new();
    let mut want_ground = None;
    let mut want_flying = None;
    let mut movement = None;
    let mut movement_affected_by = None;
    let mut periodic_tick = None;
    for (key, value) in obj {
        match strip_mc(key) {
            "movement" => movement = Some(value),
            "movement_affected_by" => movement_affected_by = Some(value),
            "periodic_tick" => periodic_tick = Some(value),
            "flags" => {
                let flags = value
                    .as_object()
                    .ok_or_else(|| LootError::Effect(format!("malformed flags: {value}")))?;
                let mut rest = Map::new();
                for (flag_key, flag_value) in flags {
                    match flag_key.as_str() {
                        "is_on_ground" => {
                            want_ground = Some(flag_value.as_bool().ok_or_else(|| {
                                LootError::Effect(format!("malformed is_on_ground: {flag_value}"))
                            })?);
                        }
                        "is_flying" => {
                            want_flying = Some(flag_value.as_bool().ok_or_else(|| {
                                LootError::Effect(format!("malformed is_flying: {flag_value}"))
                            })?);
                        }
                        _ => {
                            rest.insert(flag_key.clone(), flag_value.clone());
                        }
                    }
                }
                if !rest.is_empty() {
                    base.insert(key.clone(), Value::Object(rest));
                }
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
    if !base.is_empty() {
        let mut wrapped = Map::new();
        wrapped.insert(
            "type".to_owned(),
            Value::String("minecraft:entity_properties".to_owned()),
        );
        wrapped.insert("entity".to_owned(), Value::String(entity.id().to_owned()));
        wrapped.insert("predicate".to_owned(), Value::Object(base));
        let bound = BoundJsonCondition::try_bind_with(&Value::Object(wrapped), sources)
            .map_err(|error| LootError::Effect(error.to_string()))?;
        if !test_condition(&bound.0.0, bound.0.1, cx, &mut VisitStack::default())? {
            return Ok(false);
        }
    }
    let facts = extra.entity_extra(entity);
    if let Some(want) = want_ground
        && facts.on_ground != Some(want)
    {
        return Ok(false);
    }
    if let Some(want) = want_flying
        && facts.flying != Some(want)
    {
        return Ok(false);
    }
    if let Some(part) = movement {
        let map = part
            .as_object()
            .ok_or_else(|| LootError::Effect(format!("malformed movement: {part}")))?;
        for (key, bounds) in map {
            match key.as_str() {
                "fall_distance" => {
                    validate_double_bounds(bounds)?;
                    let Some(distance) = facts.fall_distance else {
                        return Ok(false);
                    };
                    if !doubles_match(bounds, distance)? {
                        return Ok(false);
                    }
                }
                "horizontal_speed" => {
                    validate_double_bounds(bounds)?;
                    let Some(speed) = facts.horizontal_speed else {
                        return Ok(false);
                    };
                    if !doubles_match(bounds, speed)? {
                        return Ok(false);
                    }
                }
                other => {
                    return Err(LootError::Effect(format!(
                        "entity predicate movement.{other} is not supplied"
                    )));
                }
            }
        }
    }
    if let Some(part) = movement_affected_by {
        let map = part
            .as_object()
            .ok_or_else(|| LootError::Effect(format!("malformed movement_affected_by: {part}")))?;
        for (key, value) in map {
            match key.as_str() {
                "block" => {
                    let Some(block) = facts.movement_affected_by else {
                        return Ok(false);
                    };
                    if !extra.block_matches(value, block)? {
                        return Ok(false);
                    }
                }
                other => {
                    return Err(LootError::Effect(format!(
                        "entity predicate movement_affected_by.{other} is not supplied"
                    )));
                }
            }
        }
    }
    if let Some(part) = periodic_tick {
        let period = part
            .as_u64()
            .ok_or_else(|| LootError::Effect(format!("malformed periodic_tick: {part}")))?;
        if period == 0
            || !facts
                .periodic_tick
                .is_some_and(|tick| u64::from(tick) % period == 0)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn eval_damage_predicate_with_extra<I: LootItems>(
    predicate: &Value,
    cx: &mut LootCx<'_, '_, I>,
    extra: &dyn EnchantmentConditionExtra,
    sources: &dyn GenerationSources,
) -> Result<bool, LootError> {
    if cx.ops.facts.origin.is_none() || cx.ops.facts.damage.is_none() {
        return Ok(false);
    }
    let obj = predicate.as_object().ok_or_else(|| {
        LootError::Effect(format!("malformed damage source predicate: {predicate}"))
    })?;
    let mut base = Map::new();
    let mut direct_extra = None;
    let mut source_extra = None;
    let mut direct_override = None;
    let override_is_direct = cx
        .ops
        .facts
        .damage
        .is_some_and(|damage| damage.direct.is_none() && damage.causing.is_none())
        .then(|| extra.damage_is_direct())
        .flatten();
    for (key, value) in obj {
        match key.as_str() {
            "direct_entity" if entity_predicate_needs_extra(value) => direct_extra = Some(value),
            "source_entity" if entity_predicate_needs_extra(value) => source_extra = Some(value),
            "is_direct" if override_is_direct.is_some() => {
                let want = value
                    .as_bool()
                    .ok_or_else(|| LootError::Effect(format!("malformed is_direct: {value}")))?;
                direct_override = Some((want, override_is_direct.unwrap_or(true)));
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
    if !base.is_empty() {
        let mut wrapped = Map::new();
        wrapped.insert(
            "type".to_owned(),
            Value::String("minecraft:damage_source_properties".to_owned()),
        );
        wrapped.insert("predicate".to_owned(), Value::Object(base));
        let bound = BoundJsonCondition::try_bind_with(&Value::Object(wrapped), sources)
            .map_err(|error| LootError::Effect(error.to_string()))?;
        if !test_condition(&bound.0.0, bound.0.1, cx, &mut VisitStack::default())? {
            return Ok(false);
        }
    }
    if let Some(direct) = direct_extra
        && !eval_entity_predicate_with_extra(
            direct,
            EntityTarget::DirectAttacker,
            cx,
            extra,
            sources,
        )?
    {
        return Ok(false);
    }
    if let Some(source) = source_extra
        && !eval_entity_predicate_with_extra(source, EntityTarget::Attacker, cx, extra, sources)?
    {
        return Ok(false);
    }
    if let Some((want, actual)) = direct_override
        && want != actual
    {
        return Ok(false);
    }
    Ok(true)
}

fn validate_double_bounds(bounds: &Value) -> Result<(), LootError> {
    let _ = doubles_match(bounds, 0.0)?;
    Ok(())
}

fn doubles_match(bounds: &Value, value: f64) -> Result<bool, LootError> {
    if let Some(point) = bounds.as_f64() {
        return Ok(point == value);
    }
    let obj = bounds
        .as_object()
        .ok_or_else(|| LootError::Effect(format!("malformed double bounds: {bounds}")))?;
    let min = obj
        .get("min")
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| LootError::Effect(format!("malformed double bounds: {v}")))
        })
        .transpose()?;
    let max = obj
        .get("max")
        .map(|v| {
            v.as_f64()
                .ok_or_else(|| LootError::Effect(format!("malformed double bounds: {v}")))
        })
        .transpose()?;
    Ok(!min.is_some_and(|min| min > value) && !max.is_some_and(|max| max < value))
}

fn requirements_hold<I: LootItems>(
    gen_: &LootGeneration,
    requirements: Option<ConditionId>,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    match requirements {
        None => Ok(true),
        Some(id) => test_condition(gen_, id, cx, visit),
    }
}

/// Runs one effect on `effect_stream` when given, then puts the context's own stream back even on error.
fn apply_effect<'s, I: LootItems>(
    gen_: &LootGeneration,
    effect: ValueEffectId,
    level: i32,
    value: f32,
    cx: &mut LootCx<'_, 's, I>,
    effect_stream: &mut Option<&'s mut dyn RollRandom>,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    let Some(stream) = effect_stream.as_mut() else {
        return eval_value_effect(gen_, effect, level, value, cx, visit);
    };
    std::mem::swap(&mut cx.stream, stream);
    let result = eval_value_effect(gen_, effect, level, value, cx, visit);
    std::mem::swap(&mut cx.stream, stream);
    result
}

/// One value component in vanilla order: each entry's requirements on `cx.stream`, then its effect on `effect_stream` (default `cx.stream`); `enchanted` selects `Targeted` entries.
pub fn process<'s, I: LootItems>(
    gen_: &LootGeneration,
    component: &EnchantmentValueComponent,
    enchanted: EnchantmentTarget,
    level: i32,
    mut value: f32,
    cx: &mut LootCx<'_, 's, I>,
    mut effect_stream: Option<&'s mut dyn RollRandom>,
    visit: &mut VisitStack,
) -> Result<f32, LootError> {
    match component {
        EnchantmentValueComponent::Conditional(entries) => {
            for entry in entries.iter() {
                if requirements_hold(gen_, entry.requirements, cx, visit)? {
                    value = apply_effect(
                        gen_,
                        entry.effect,
                        level,
                        value,
                        cx,
                        &mut effect_stream,
                        visit,
                    )?;
                }
            }
        }
        EnchantmentValueComponent::Targeted(entries) => {
            for entry in entries.iter().filter(|entry| entry.enchanted == enchanted) {
                if requirements_hold(gen_, entry.requirements, cx, visit)? {
                    value = apply_effect(
                        gen_,
                        entry.effect,
                        level,
                        value,
                        cx,
                        &mut effect_stream,
                        visit,
                    )?;
                }
            }
        }
        EnchantmentValueComponent::Direct(effect) => {
            value = apply_effect(gen_, *effect, level, value, cx, &mut effect_stream, visit)?;
        }
    }
    Ok(value)
}

/// `WeightedRandom.getRandomItem`: the index picked, `None` for a zero total (no draw); a total above `i32::MAX` is `LootError::Weight`.
pub fn weighted_pick(
    random: &mut dyn RollRandom,
    weights: &[u32],
) -> Result<Option<usize>, LootError> {
    let total: i64 = weights.iter().map(|&weight| i64::from(weight)).sum();
    if total > i64::from(i32::MAX) {
        return Err(LootError::Weight { total });
    }
    if total == 0 {
        return Ok(None);
    }
    let mut index = i64::from(random.next_int_bound(total as i32)?);
    for (at, &weight) in weights.iter().enumerate() {
        index -= i64::from(weight);
        if index < 0 {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

fn pick_weighted<T: Clone>(
    random: &mut dyn RollRandom,
    candidates: &[(T, u32)],
) -> Result<Option<T>, LootError> {
    let weights: Vec<u32> = candidates.iter().map(|(_, weight)| *weight).collect();
    Ok(weighted_pick(random, &weights)?.map(|at| candidates[at].0.clone()))
}

/// `EnchantmentHelper.selectEnchantment`: `available(cost)` lists the weighted picks at the final cost, `compatible(last, next)` filters after each pick.
pub fn select_enchantment<T: Clone>(
    random: &mut dyn RollRandom,
    cost: i32,
    enchantable: i32,
    available: impl FnOnce(i32) -> Vec<(T, u32)>,
    compatible: impl Fn(&T, &T) -> bool,
) -> Result<Vec<T>, LootError> {
    let mut results = Vec::new();
    if enchantable <= 0 {
        return Ok(results);
    }
    let bound = enchantable / 4 + 1;
    let first = random.next_int_bound(bound)?;
    let second = random.next_int_bound(bound)?;
    let mut cost = cost
        .wrapping_add(1)
        .wrapping_add(first)
        .wrapping_add(second);
    let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
    cost = jmath::round_f32(cost as f32 + cost as f32 * span).max(1);
    let mut candidates = available(cost);
    if candidates.is_empty() {
        return Ok(results);
    }
    if let Some(pick) = pick_weighted(random, &candidates)? {
        results.push(pick);
    }
    while random.next_int_bound(50)? <= cost {
        if let Some(last) = results.last() {
            candidates.retain(|(candidate, _)| compatible(last, candidate));
        }
        if candidates.is_empty() {
            break;
        }
        if let Some(pick) = pick_weighted(random, &candidates)? {
            results.push(pick);
        }
        cost /= 2;
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::{
        BoundJsonCondition, BoundJsonLevelValue, BoundJsonValueEffect, EnchantValueError,
        eval_json_level_value, eval_json_value_effect, weighted_pick,
    };
    use crate::loot::LootStackEditAccess;
    use crate::loot::access::{
        BlockFacts, BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef,
        LevelFacts, LootBlockDefinition, LootCx, LootEffects, LootError, LootFacts, LootItems,
        LootLevelReads, LootNbtRead, LootOps, LootRegistries, LootRootModifier, MapId, MapSpec,
        ParamSet, WeatherFacts,
    };
    use crate::loot::bind::{BindErrorKind, GenerationSources, LootRegistry};
    use crate::loot::kinds::RegistryKind;
    use crate::rows::{BlockRow, ItemRow, RegistryRows, RowRegistry};
    use serde_json::json;
    use std::sync::Arc;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::identifier::Identifier;
    use sunrise_core::position::BlockPos;
    use sunrise_core::random::{LegacyRandom, RandomSource};

    struct TestSources;

    impl RegistryRows for TestSources {
        fn row(&self, _: RowRegistry, _: &Identifier) -> Option<u32> {
            None
        }
        fn has_tag(&self, _: RowRegistry, _: &Identifier, _: u32) -> bool {
            false
        }
    }

    impl GenerationSources for TestSources {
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

    impl LootRegistries for TestSources {
        fn item_id(&self, _: ItemRow) -> Option<&Identifier> {
            None
        }
        fn id_of(&self, _: RowRegistry, _: u32) -> Option<&Identifier> {
            None
        }
    }

    enum NoCandidate {}

    impl LootItems for TestSources {
        type Stack = NoCandidate;
        type Candidate = NoCandidate;
        fn registries(&self) -> &dyn LootRegistries {
            self
        }
        fn candidate(&self, _: ItemRow, _: i32) -> NoCandidate {
            unreachable!("condition tests roll no items")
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

    struct StubBlock(Identifier);

    impl LootBlockDefinition for StubBlock {
        fn id(&self) -> &Identifier {
            &self.0
        }
        fn property(&self, _: &str) -> Option<BlockPropertyKind<'_>> {
            None
        }
    }

    struct StubReads {
        level: Identifier,
        clocks: ClockValues,
        block: StubBlock,
        weather: WeatherFacts,
    }

    impl LootLevelReads for StubReads {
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
            self.weather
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

    struct StubEffects;

    impl LootEffects for StubEffects {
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
            Err(LootError::Effect("no maps in unit test".into()))
        }
    }

    #[test]
    fn weighted_pick_draws_one_bounded_int_and_refuses_oversized_totals() {
        for weights in [[0, 0, 0], [1, 2, 3], [7, 0, 11]] {
            let total: i32 = weights.iter().sum::<u32>() as i32;
            for seed in 0..64 {
                let mut expected = LegacyRandom::new(seed);
                let pick = (total != 0).then(|| {
                    let mut at = i64::from(expected.next_int_bound(total).unwrap());
                    weights
                        .iter()
                        .position(|&w| {
                            at -= i64::from(w);
                            at < 0
                        })
                        .unwrap()
                });
                let mut random = LegacyRandom::new(seed);
                assert_eq!(weighted_pick(&mut random, &weights), Ok(pick));
                assert_eq!(random.next_long(), expected.next_long());
            }
        }
        for weights in [[i32::MAX as u32; 3], [u32::MAX; 3]] {
            let total: i64 = weights.iter().map(|&w| i64::from(w)).sum();
            let mut random = LegacyRandom::new(0);
            assert_eq!(
                weighted_pick(&mut random, &weights),
                Err(LootError::Weight { total })
            );
            assert_eq!(random.next_long(), LegacyRandom::new(0).next_long());
        }
        assert_eq!(weighted_pick(&mut LegacyRandom::new(0), &[]), Ok(None));
    }

    #[test]
    fn invalid_level_value_and_value_effect_return_errors() {
        let unknown_level = json!({"type": "minecraft:does_not_exist"});
        let err = BoundJsonLevelValue::try_bind_with(&unknown_level, &TestSources)
            .err()
            .expect("unknown level value kind must fail");
        let BindErrorKind::UnknownKind { .. } = &err.kind else {
            panic!("expected UnknownKind, got {:?}", err.kind);
        };
        assert!(BoundJsonLevelValue::try_bind_with(&json!("bad"), &TestSources).is_err());

        let lookup = json!({"type": "minecraft:lookup", "values": [1.0, 2.0], "fallback": 3.0});
        let err = eval_json_level_value(&lookup, 0, &TestSources)
            .expect_err("lookup below level 1 must fail instead of returning 0.0");
        let EnchantValueError::Eval(LootError::Effect(_)) = &err else {
            panic!("expected Eval(Effect), got {err:?}");
        };
        assert_eq!(eval_json_level_value(&lookup, 1, &TestSources), Ok(1.0));
        assert_eq!(eval_json_level_value(&lookup, 3, &TestSources), Ok(3.0));

        let unknown_effect = json!({"type": "minecraft:not_an_effect"});
        assert!(BoundJsonValueEffect::try_bind_with(&unknown_effect, &TestSources).is_err());
        let mut rng = LegacyRandom::new(0);
        let bad_nested = json!({"type": "minecraft:add", "value": {"type": "minecraft:unknown"}});
        let err = eval_json_value_effect(&bad_nested, 1, &mut rng, 5.0, &TestSources)
            .expect_err("invalid nested level value must fail instead of leaving value unchanged");
        let EnchantValueError::Bind(_) = &err else {
            panic!("expected Bind error, got {err:?}");
        };
        let bad_eval = json!({"type": "minecraft:add", "value": lookup});
        let err = eval_json_value_effect(&bad_eval, 0, &mut rng, 5.0, &TestSources)
            .expect_err("lookup error in value effect must propagate");
        let EnchantValueError::Eval(LootError::Effect(_)) = &err else {
            panic!("expected Eval(Effect), got {err:?}");
        };
    }

    #[test]
    fn bound_condition_rejects_invalid_and_evaluates_valid_via_kp1() {
        for invalid in [
            json!({"type": "minecraft:not_a_condition"}),
            json!({"type": "minecraft:block_state_property", "block": "minecraft:stone"}),
            json!({"condition": "minecraft:weather_check", "raining": true}),
            json!(42),
        ] {
            assert!(
                BoundJsonCondition::try_bind_with(&invalid, &TestSources).is_err(),
                "expected bind error for {invalid}"
            );
        }

        let condition = json!({
            "type": "minecraft:all_of",
            "terms": [
                {"type": "minecraft:weather_check", "thundering": true},
                {"type": "minecraft:inverted", "term": {"type": "minecraft:weather_check", "raining": false}}
            ]
        });
        let bound = BoundJsonCondition::try_bind_with(&condition, &TestSources).unwrap();
        let layout = ClockLayout::builtin();
        let totals: Arc<[i64]> = layout.ids().map(|_| 0).collect();
        let make_reads = |raining, thundering| StubReads {
            level: Identifier::parse("minecraft:overworld").unwrap(),
            clocks: ClockValues::new(Arc::clone(&layout), Arc::clone(&totals)).unwrap(),
            block: StubBlock(Identifier::parse("minecraft:stone").unwrap()),
            weather: WeatherFacts {
                raining,
                thundering,
            },
        };
        let facts = LootFacts {
            set: ParamSet::default(),
            origin: Some(Vec3::ZERO),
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
            enchantment_level: Some(2),
            enchantment_active: None,
            container: None,
            luck: 0.0,
        };
        let storm = make_reads(true, true);
        let mut effects = StubEffects;
        let mut stream = LegacyRandom::new(0);
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &storm,
                items: &TestSources,
                dynamic: None,
                effects: &mut effects,
            },
            stream: &mut stream,
        };
        assert_eq!(bound.try_test(&mut cx), Ok(true));

        let clear = make_reads(false, false);
        let mut effects = StubEffects;
        let mut cx = LootCx {
            ops: LootOps {
                facts: &facts,
                reads: &clear,
                items: &TestSources,
                dynamic: None,
                effects: &mut effects,
            },
            stream: &mut stream,
        };
        assert_eq!(bound.try_test(&mut cx), Ok(false));
    }
}
