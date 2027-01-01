//! Loot conditions: one exhaustive match over the bound condition bodies, drawing in vanilla order.
#![deny(clippy::wildcard_enum_match_arm)]
use super::MAX_LOOT_LEVEL;
use super::access::{
    BlockFacts, BlockPropertyKind, BorrowedSession, DamageFacts, EnvValue, LevelRead, LootCx,
    LootEntityFacts, LootError, LootFacts, LootItems, LootLevelReads, LootParam, LootRegistries,
    LootSession, RegisteredCall,
};
use super::bind::LootGeneration;
use super::eval::registered_failure;
use super::functions::count::tool_level;
use super::functions::{contains_tag, stored_components};
use super::item_predicates::{self, ComponentStack};
use super::kinds::EntityTarget;
use super::pool::{empty_stack, slot_range_ids, slot_span};
use super::providers::{eval_float_in, eval_int_in, level_calc};
use super::schema::ConditionBody;
use super::tree::{
    BlockPredicate, BlockSet, ConditionId, FloatRange, IntRange, StatePropertyMatcher,
    StateValueMatcher,
};
use super::visit::VisitStack;
use super::{LootStackAccess, components_match};
use crate::environment_attributes::{self, Entry as EnvEntry, Value as EnvSetting};
use crate::rows::RowRegistry;
use serde_json::Value;
use sunrise_core::{
    equipment_slot::EquipmentSlot,
    geometry::Vec3,
    identifier::Identifier,
    nbt::{Compound, compare_nbt},
    text::parse_java_integer,
};

/// Tests one bound predicate; a predicate already on the visit stack is false.
pub fn test_condition<I: LootItems>(
    gen_: &LootGeneration,
    id: ConditionId,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    test_condition_in(gen_, id, &mut BorrowedSession::new(cx, None), visit)
}

/// [`test_condition`] on a session.
pub fn test_condition_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: ConditionId,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    if !visit.enter_predicate(id) {
        return Ok(false);
    }
    let held = evaluate(gen_, &gen_.condition(id).body, session, visit);
    visit.exit_predicate(id);
    held
}

/// Every id holds, in order, stopping at the first that does not; an empty list holds.
pub fn test_all<I: LootItems>(
    gen_: &LootGeneration,
    ids: &[ConditionId],
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    test_all_in(gen_, ids, &mut BorrowedSession::new(cx, None), visit)
}

/// [`test_all`] on a session.
pub fn test_all_in<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    ids: &[ConditionId],
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    for &id in ids {
        if !test_condition_in(gen_, id, session, visit)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// An absent condition holds.
pub(super) fn test_optional<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: Option<ConditionId>,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    match id {
        None => Ok(true),
        Some(id) => test_condition_in(gen_, id, session, visit),
    }
}

fn evaluate<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    body: &ConditionBody,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<bool, LootError> {
    match body {
        ConditionBody::Inverted { term } => Ok(!test_condition_in(gen_, *term, session, visit)?),
        ConditionBody::AnyOf { terms } => {
            for &term in terms.iter() {
                if test_condition_in(gen_, term, session, visit)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ConditionBody::AllOf { terms } => test_all_in(gen_, terms, session, visit),
        ConditionBody::RandomChance { chance } => {
            let chance = eval_float_in(gen_, *chance, session, visit)?;
            session.with(|cx| Ok(cx.stream.next_float() < chance))
        }
        ConditionBody::RandomChanceWithEnchantedBonus {
            unenchanted_chance,
            enchanted_chance,
            enchantment,
        } => {
            let level = session.with(|cx| {
                Ok(match cx.ops.facts.attacker {
                    Some(attacker) if attacker.lazy.kind_facts().living => {
                        cx.ops.items.enchantment_level(enchantment, attacker)
                    }
                    Some(_) | None => 0,
                })
            })?;
            let level = session
                .level(LevelRead::Attacker { enchantment, level })?
                .min(MAX_LOOT_LEVEL);
            let chance = if level > 0 {
                level_calc(gen_, *enchanted_chance, level)?
            } else {
                *unenchanted_chance
            };
            session.with(|cx| Ok(cx.stream.next_float() < chance))
        }
        ConditionBody::EntityProperties { predicate, entity } => match predicate {
            None => Ok(true),
            Some(predicate) => session.with(|cx| {
                EntityMatch::of(cx).matches(predicate, target_facts(cx.ops.facts, *entity))
            }),
        },
        ConditionBody::KilledByPlayer => {
            session.with(|cx| Ok(cx.ops.facts.set.contains(LootParam::LastDamagePlayer)))
        }
        ConditionBody::EntityScores { scores, entity } => {
            if !session.with(|cx| Ok(target_facts(cx.ops.facts, *entity).is_some()))? {
                return Ok(false);
            }
            for (objective, range) in scores.iter() {
                let score = session.with(|cx| {
                    Ok(target_facts(cx.ops.facts, *entity)
                        .and_then(|target| target.lazy.score(objective)))
                })?;
                let Some(score) = score else {
                    return Ok(false);
                };
                if !int_range_holds(gen_, range, session, visit, |_, _| Ok(score))? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        ConditionBody::MatchBlock { predicate } => session.with(|cx| match cx.ops.facts.block {
            None => Ok(false),
            Some(block) => block_predicate_holds(predicate, block, cx.ops.items),
        }),
        ConditionBody::MatchTool { predicate } => {
            session.with(|cx| match (cx.ops.facts.tool, predicate) {
                (None, _) => Ok(false),
                (Some(_), None) => Ok(true),
                (Some(tool), Some(predicate)) => {
                    let items = cx.ops.items;
                    let extra = cx.ops.facts.tool_extra;
                    let components = items.tool_components(tool, extra)?;
                    let count = extra
                        .and_then(|extra| extra.resident_scalars())
                        .map_or(1, |(count, _)| {
                            i32::try_from(count.get()).unwrap_or(i32::MAX)
                        });
                    let stack = ComponentStack::new(tool.item_id(), count, &components);
                    Ok(item_predicates::matches_effective(
                        predicate,
                        &stack,
                        &|id, patch| stored_components(items, id, patch),
                        |r, t, i| contains_tag(items, r, t, i),
                    ))
                }
            })
        }
        ConditionBody::TableBonus {
            enchantment,
            chances,
        } => {
            let level = session.with(|cx| {
                Ok(cx
                    .ops
                    .facts
                    .tool
                    .map_or(0, |tool| tool_level(tool, enchantment)))
            })?;
            let level = session
                .level(LevelRead::Tool { enchantment, level })?
                .min(MAX_LOOT_LEVEL);
            let chance = usize::try_from(level)
                .ok()
                .and_then(|level| chances.get(level.min(chances.len().wrapping_sub(1))))
                .copied()
                .ok_or_else(|| {
                    LootError::Effect(format!(
                        "table_bonus for {enchantment} has no chance at level {level}"
                    ))
                })?;
            session.with(|cx| Ok(cx.stream.next_float() < chance))
        }
        ConditionBody::SurvivesExplosion => {
            session.with(|cx| match cx.ops.facts.explosion_radius {
                Some(radius) => Ok(cx.stream.next_float() <= 1.0_f32 / radius),
                None => Ok(true),
            })
        }
        ConditionBody::DamageSourceProperties { predicate } => session.with(|cx| {
            let facts = cx.ops.facts;
            match (facts.origin, facts.damage, predicate) {
                (None, _, _) | (_, None, _) => Ok(false),
                (Some(_), Some(_), None) => Ok(true),
                (Some(_), Some(damage), Some(predicate)) => {
                    EntityMatch::of(cx).damage(predicate, damage)
                }
            }
        }),
        ConditionBody::LocationCheck { predicate, offset } => {
            session.with(|cx| match (cx.ops.facts.origin, predicate) {
                (None, _) => Ok(false),
                (Some(_), None) => Ok(true),
                (Some(origin), Some(predicate)) => {
                    let at = Vec3::new(
                        origin.x + f64::from(offset.x),
                        origin.y + f64::from(offset.y),
                        origin.z + f64::from(offset.z),
                    );
                    cx.ops.reads.location_matches(predicate, at)
                }
            })
        }
        ConditionBody::WeatherCheck {
            raining,
            thundering,
        } => {
            let weather = session.with(|cx| Ok(cx.ops.reads.weather()))?;
            Ok(!raining.is_some_and(|want| want != weather.raining)
                && thundering.is_none_or(|want| want == weather.thundering))
        }
        ConditionBody::TimeCheck {
            clock,
            period,
            value,
        } => {
            let total =
                session.with(|cx| Ok(cx.ops.reads.clocks().total_by_name(clock.as_str())))?;
            let Some(total) = total else {
                return Ok(false);
            };
            let Some(time) = clock_time(total, *period) else {
                return Ok(false);
            };
            int_range_holds(gen_, value, session, visit, |_, _| Ok(time as i32))
        }
        ConditionBody::IntValueCheck { value, test } => {
            int_range_holds(gen_, test, session, visit, |session, visit| {
                eval_int_in(gen_, *value, session, visit)
            })
        }
        ConditionBody::FloatValueCheck { value, test } => {
            float_range_holds(gen_, test, session, visit, |session, visit| {
                eval_float_in(gen_, *value, session, visit)
            })
        }
        ConditionBody::EnchantmentActiveCheck { active } => {
            session.with(|cx| Ok(cx.ops.facts.enchantment_active == Some(*active)))
        }
        ConditionBody::EnvironmentAttributeCheck { attribute, value } => session
            .with(|cx| environment_holds(cx.ops.reads, cx.ops.facts.origin, attribute, value)),
        ConditionBody::Registered(rule) => session.with(|cx| {
            let call = RegisteredCall {
                facts: cx.ops.facts,
                rows: cx.ops.items.registries(),
                reads: cx.ops.reads,
                stream: &mut *cx.stream,
            };
            rule.rule
                .test(call)
                .map_err(|error| registered_failure(error, "condition", &rule.kind, &rule.location))
        }),
    }
}

/// `MatchBlock.test` once `BLOCK_STATE` is present: `matchesState`, then `matchesBlockEntity` on `BLOCK_ENTITY`.
fn block_predicate_holds<I: LootItems>(
    predicate: &BlockPredicate,
    block: BlockFacts<'_>,
    items: &I,
) -> Result<bool, LootError> {
    let rows = items.registries();
    if let Some(blocks) = &predicate.blocks {
        let listed = match blocks {
            BlockSet::Tag(tag) => rows.has_tag(RowRegistry::BLOCK, tag, block.block.0),
            BlockSet::Rows(listed) => listed.contains(&block.block),
        };
        if !listed {
            return Ok(false);
        }
    }
    for matcher in predicate.state.iter() {
        if !state_property_holds(matcher, block)? {
            return Ok(false);
        }
    }
    if let Some(expected) = &predicate.nbt {
        let Some(entity) = block.entity else {
            return Ok(false);
        };
        if !compound_holds(expected, entity.compound()) {
            return Ok(false);
        }
    }
    match (&predicate.components, block.entity) {
        (None, _) => Ok(true),
        (Some(_), None) => Ok(false),
        (Some(matchers), Some(entity)) => {
            let empty = Compound::new();
            let components = entity.components().unwrap_or(&empty);
            Ok(components_match(
                matchers,
                components,
                &|id, patch| stored_components(items, id, patch),
                &|r, t, i| contains_tag(items, r, t, i),
            ))
        }
    }
}

/// `NbtUtils.compareNbt` of a compound pattern against a saved compound.
fn compound_holds(expected: &Compound, actual: &Compound) -> bool {
    actual.len() >= expected.len()
        && expected
            .iter()
            .all(|(key, value)| compare_nbt(value, actual.get(key)))
}

/// `PropertyMatcher.match`: a property the block's definition lacks fails; values compare as their property type.
fn state_property_holds(
    matcher: &StatePropertyMatcher,
    block: BlockFacts<'_>,
) -> Result<bool, LootError> {
    let name = &*matcher.name;
    let Some(kind) = block.definition.property(name) else {
        return Ok(false);
    };
    let actual = block
        .properties
        .iter()
        .find(|(property, _)| *property == name)
        .and_then(|&(_, value)| property_order(kind, value))
        .ok_or_else(|| {
            LootError::Effect(format!(
                "block {} declares property {name} but its state has no valid value for it",
                block.definition.id()
            ))
        })?;
    match &matcher.value {
        StateValueMatcher::Exact(expected) => Ok(property_order(kind, expected) == Some(actual)),
        StateValueMatcher::Range { min, max } => {
            let within = |bound: &Option<Box<str>>, holds: fn(i64, i64) -> bool| match bound {
                None => true,
                Some(text) => property_order(kind, text).is_some_and(|bound| holds(actual, bound)),
            };
            Ok(within(min, |value, min| value >= min) && within(max, |value, max| value <= max))
        }
    }
}

/// `Property.getValue(text)` as a key that orders like the typed value's `compareTo`; `None` when it does not parse.
fn property_order(kind: BlockPropertyKind<'_>, text: &str) -> Option<i64> {
    match kind {
        BlockPropertyKind::Boolean => match text {
            "false" => Some(0),
            "true" => Some(1),
            _ => None,
        },
        BlockPropertyKind::Integer { min, max } => parse_java_integer(text)
            .filter(|value| (min..=max).contains(value))
            .map(i64::from),
        BlockPropertyKind::Enum { values } => values
            .iter()
            .position(|value| *value == text)
            .and_then(|ordinal| i64::try_from(ordinal).ok()),
    }
}

fn clock_time(total: i64, period: Option<i64>) -> Option<i64> {
    match period {
        None => Some(total),
        Some(0) => None,
        Some(period) => Some(total.wrapping_rem(period)),
    }
}

/// `LootContext.EntityTarget`: the entity its parameter names, when the roll has one.
pub(super) fn target_facts<'a>(
    facts: &LootFacts<'a>,
    target: EntityTarget,
) -> Option<LootEntityFacts<'a>> {
    match target {
        EntityTarget::This => facts.this,
        EntityTarget::Attacker => facts.attacker,
        EntityTarget::DirectAttacker => facts.direct_attacker,
        EntityTarget::AttackingPlayer => facts.last_damage_player,
        EntityTarget::TargetEntity => facts.target,
        EntityTarget::InteractingEntity => facts.interacting,
    }
}

/// `EntityPredicate` and `DamageSourcePredicate` over one roll's items, level and origin; they draw nothing.
struct EntityMatch<'c, I> {
    items: &'c I,
    reads: &'c dyn LootLevelReads,
    origin: Option<Vec3>,
}

impl<'c, I: LootItems> EntityMatch<'c, I> {
    fn of(cx: &LootCx<'c, '_, I>) -> Self {
        Self {
            items: cx.ops.items,
            reads: cx.ops.reads,
            origin: cx.ops.facts.origin,
        }
    }

    /// `EntityPredicate.matches`: no entity fails, else every sub-predicate holds in `PREDICATE_TYPE_ORDER`.
    fn matches(
        &self,
        predicate: &Value,
        entity: Option<LootEntityFacts<'_>>,
    ) -> Result<bool, LootError> {
        let Some(entity) = entity else {
            return Ok(false);
        };
        let parts = predicate
            .as_object()
            .ok_or_else(|| malformed("entity predicate", predicate))?;
        let mut ordered: Vec<(u8, &str, &Value)> = parts
            .iter()
            .map(|(key, part)| {
                let key = key.strip_prefix("minecraft:").unwrap_or(key);
                (part_order(key), key, part)
            })
            .collect();
        ordered.sort_by_key(|&(order, ..)| order);
        for (_, key, part) in ordered {
            if !self.part(key, part, entity)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn part(
        &self,
        key: &str,
        part: &Value,
        entity: LootEntityFacts<'_>,
    ) -> Result<bool, LootError> {
        let rows = self.items.registries();
        let kind = entity.lazy.kind_facts();
        match key {
            "entity_type" => holder_set_holds(rows, RowRegistry::ENTITY_TYPE, part, entity.row.0),
            "location" => self.reads.location_matches(part, entity.pos),
            "distance" => match self.origin {
                Some(origin) => distance_holds(part, origin, entity.pos),
                None => Ok(false),
            },
            "effects" => self.effects_hold(part, entity),
            "nbt" => nbt_holds(part, entity),
            "flags" => flags_hold(part, entity),
            "equipment" => self.equipment_holds(part, entity),
            "vehicle" => self.matches(part, entity.lazy.vehicle()),
            "passenger" => self.matches(part, entity.lazy.passenger()),
            "targeted_entity" => self.matches(part, entity.lazy.targeted()),
            "team" => {
                let team = part.as_str().ok_or_else(|| malformed("team", part))?;
                Ok(entity.lazy.team() == Some(team))
            }
            "slots" => self.slots_hold(part, entity),
            "components" => components_hold(part, entity),
            "type_specific/fishing_hook" => match bool_field(part, "in_open_water")? {
                None => Ok(true),
                Some(want) => match entity.lazy.fishing_hook_in_open_water() {
                    Some(open) => Ok(open == want),
                    None if is_type(rows, entity, "minecraft:fishing_bobber") => {
                        Err(not_supplied(key, "whether the hook fishes in open water"))
                    }
                    None => Ok(false),
                },
            },
            "type_specific/cube_mob" => match kind.cube_size {
                Some(size) => ints_hold(part.get("size"), size),
                None => Ok(false),
            },
            "type_specific/raider" => match kind.captain {
                Some(captain) => {
                    let has_raid = bool_field(part, "has_raid")?.unwrap_or(false);
                    let is_captain = bool_field(part, "is_captain")?.unwrap_or(false);
                    // LootEntityReads carries no raid, so a raider counts as outside one, as before the rework.
                    Ok(!has_raid && captain == is_captain)
                }
                None => Ok(false),
            },
            "type_specific/sheep" => match kind.sheep {
                Some((_, sheared)) => {
                    Ok(bool_field(part, "sheared")?.is_none_or(|want| want == sheared))
                }
                None => Ok(false),
            },
            "type_specific/player" => {
                if !is_type(rows, entity, "minecraft:player") {
                    Ok(false)
                } else if part.as_object().is_some_and(serde_json::Map::is_empty) {
                    Ok(true)
                } else {
                    Err(not_supplied(
                        key,
                        "the player's game mode, stats, recipes and advancements",
                    ))
                }
            }
            "type_specific/lightning" => {
                if is_type(rows, entity, "minecraft:lightning_bolt") {
                    Err(not_supplied(key, "the bolt's struck entities and fires"))
                } else {
                    Ok(false)
                }
            }
            "stepping_on" | "movement_affected_by" => Err(not_supplied(
                key,
                "whether the entity is on the ground and where",
            )),
            "movement" => Err(not_supplied(key, "the entity's movement")),
            "periodic_tick" => Err(not_supplied(key, "the entity's tick count")),
            "predicates" => Err(not_supplied(key, "the entity's data components")),
            "entity_tags" => Err(not_supplied(key, "the entity's command tags")),
            unknown => Err(LootError::Effect(format!(
                "entity predicate names an unknown sub-predicate {unknown}"
            ))),
        }
    }

    /// `MobEffectsPredicate.matches`: a living entity with every listed effect inside its bounds.
    fn effects_hold(&self, part: &Value, entity: LootEntityFacts<'_>) -> Result<bool, LootError> {
        let wanted = part.as_object().ok_or_else(|| malformed("effects", part))?;
        if !entity.lazy.kind_facts().living {
            return Ok(false);
        }
        let active = entity.lazy.effects();
        for (id, want) in wanted {
            let Some(have) = active.effect(&parse_id(id)?) else {
                return Ok(false);
            };
            let held = ints_hold(want.get("amplifier"), have.amplifier)?
                && ints_hold(want.get("duration"), have.duration)?
                && bool_field(want, "ambient")?.is_none_or(|ambient| ambient == have.ambient)
                && bool_field(want, "visible")?.is_none_or(|visible| visible == have.visible);
            if !held {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `EntityEquipmentPredicate.matches`: a living entity whose listed slots pass, an empty slot as `ItemStack.EMPTY`.
    fn equipment_holds(
        &self,
        part: &Value,
        entity: LootEntityFacts<'_>,
    ) -> Result<bool, LootError> {
        if !part.is_object() {
            return Err(malformed("equipment", part));
        }
        if !entity.lazy.kind_facts().living {
            return Ok(false);
        }
        let slots = [
            ("head", EquipmentSlot::Head),
            ("chest", EquipmentSlot::Chest),
            ("legs", EquipmentSlot::Legs),
            ("feet", EquipmentSlot::Feet),
            ("body", EquipmentSlot::Body),
            ("mainhand", EquipmentSlot::MainHand),
            ("offhand", EquipmentSlot::OffHand),
        ];
        for (name, slot) in slots {
            let Some(want) = part.get(name) else {
                continue;
            };
            let held = match entity.lazy.equipment(slot) {
                Some(stack) => self.item_holds(want, stack)?,
                None => self.item_holds(want, &empty_stack())?,
            };
            if !held {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// `SlotsPredicate.matches`: each range has a slot whose stack passes its item predicate.
    fn slots_hold(&self, part: &Value, entity: LootEntityFacts<'_>) -> Result<bool, LootError> {
        let ranges = part.as_object().ok_or_else(|| malformed("slots", part))?;
        for (name, want) in ranges {
            let ids = slot_range_ids(name).ok_or_else(|| {
                LootError::Effect(format!(
                    "slots predicate names an unknown slot range {name}"
                ))
            })?;
            let Some(span) = slot_span(&ids) else {
                return Ok(false);
            };
            let source = entity.lazy.slots(span);
            let mut held = false;
            for &slot in &ids {
                if let Some(stack) = source.stack(slot)
                    && self.item_holds(want, stack)?
                {
                    held = true;
                    break;
                }
            }
            if !held {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn item_holds(
        &self,
        predicate: &Value,
        stack: &dyn LootStackAccess,
    ) -> Result<bool, LootError> {
        let items = self.items;
        item_predicates::matches(
            predicate,
            stack,
            &|s| items.stack_components(s),
            &|id, patch| stored_components(items, id, patch),
            |r, t, i| contains_tag(items, r, t, i),
        )
    }

    /// `DamageSourcePredicate.matches`: its type tags, then the direct and causing entities, then `isDirect`.
    fn damage(&self, predicate: &Value, damage: DamageFacts<'_>) -> Result<bool, LootError> {
        let rows = self.items.registries();
        if let Some(tags) = predicate.get("tags") {
            for tag in tags.as_array().ok_or_else(|| malformed("tags", tags))? {
                let set = tag
                    .get("id")
                    .ok_or_else(|| malformed("tag predicate", tag))?;
                let expected =
                    bool_field(tag, "expected")?.ok_or_else(|| malformed("tag predicate", tag))?;
                if holder_set_holds(rows, RowRegistry::DAMAGE_TYPE, set, damage.row.0)? != expected
                {
                    return Ok(false);
                }
            }
        }
        if let Some(direct) = predicate.get("direct_entity")
            && !self.matches(direct, damage.direct)?
        {
            return Ok(false);
        }
        if let Some(source) = predicate.get("source_entity")
            && !self.matches(source, damage.causing)?
        {
            return Ok(false);
        }
        let is_direct = match (damage.direct, damage.causing) {
            (None, None) => true,
            (Some(direct), Some(causing)) => direct.uuid == causing.uuid,
            (Some(_), None) | (None, Some(_)) => false,
        };
        Ok(bool_field(predicate, "is_direct")?.is_none_or(|want| want == is_direct))
    }
}

/// `EntityPredicate.PREDICATE_TYPE_ORDER`: the type first, then the plain parts, the nested entities, the NBT last.
fn part_order(key: &str) -> u8 {
    match key {
        "entity_type" => 0,
        "vehicle"
        | "passenger"
        | "targeted_entity"
        | "type_specific/lightning"
        | "type_specific/player" => 2,
        "nbt" => 3,
        _ => 1,
    }
}

/// `RegistryCodecs.holderSet`: a `#tag`, one id or a list of ids, holding when `row` is a member.
fn holder_set_holds(
    rows: &dyn LootRegistries,
    registry: RowRegistry,
    set: &Value,
    row: u32,
) -> Result<bool, LootError> {
    let listed = |id: &str| -> Result<bool, LootError> {
        Ok(rows.row(registry, &parse_id(id)?) == Some(row))
    };
    if let Some(text) = set.as_str() {
        return match text.strip_prefix('#') {
            Some(tag) => Ok(rows.has_tag(registry, &parse_id(tag)?, row)),
            None => listed(text),
        };
    }
    for id in set.as_array().ok_or_else(|| malformed("holder set", set))? {
        if listed(id.as_str().ok_or_else(|| malformed("holder set", set))?)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_type(rows: &dyn LootRegistries, entity: LootEntityFacts<'_>, id: &str) -> bool {
    Identifier::parse(id)
        .ok()
        .and_then(|id| rows.row(RowRegistry::ENTITY_TYPE, &id))
        == Some(entity.row.0)
}

/// `DistancePredicate.matches`: per-axis float distances, then the squared horizontal and absolute ones.
fn distance_holds(part: &Value, origin: Vec3, at: Vec3) -> Result<bool, LootError> {
    let x = (origin.x - at.x) as f32;
    let y = (origin.y - at.y) as f32;
    let z = (origin.z - at.z) as f32;
    Ok(doubles_hold(part.get("x"), f64::from(x.abs()), false)?
        && doubles_hold(part.get("y"), f64::from(y.abs()), false)?
        && doubles_hold(part.get("z"), f64::from(z.abs()), false)?
        && doubles_hold(part.get("horizontal"), f64::from(x * x + z * z), true)?
        && doubles_hold(part.get("absolute"), f64::from(x * x + y * y + z * z), true)?)
}

/// `EntityNbtPredicate`: the entity's saved compound holds the pattern.
fn nbt_holds(part: &Value, entity: LootEntityFacts<'_>) -> Result<bool, LootError> {
    let Some(sunrise_core::nbt::Tag::Compound(pattern)) = super::nbt_predicate_tag(part) else {
        return Err(malformed("nbt", part));
    };
    let saved = entity
        .lazy
        .nbt()
        .ok_or_else(|| not_supplied("nbt", "the entity's saved NBT"))?;
    Ok(compound_holds(&pattern, saved.compound()))
}

/// `EntityFlagsPredicate.matches`, in its field order; a flag the entity facts do not carry is refused.
fn flags_hold(part: &Value, entity: LootEntityFacts<'_>) -> Result<bool, LootError> {
    let flags = entity.flags;
    let living = entity.lazy.kind_facts().living;
    if bool_field(part, "is_on_ground")?.is_some() {
        return Err(not_supplied("flags", "whether the entity is on the ground"));
    }
    let plain = [
        ("is_on_fire", flags.on_fire),
        ("is_sneaking", flags.crouching),
        ("is_sprinting", flags.sprinting),
        ("is_swimming", flags.swimming),
    ];
    for (name, have) in plain {
        if bool_field(part, name)?.is_some_and(|want| want != have) {
            return Ok(false);
        }
    }
    if let Some(want) = bool_field(part, "is_flying")? {
        if living {
            return Err(not_supplied("flags", "whether the entity flies"));
        }
        if want {
            return Ok(false);
        }
    }
    if bool_field(part, "is_in_water")?.is_some() {
        return Err(not_supplied("flags", "whether the entity is in water"));
    }
    if living && bool_field(part, "is_fall_flying")?.is_some() {
        return Err(not_supplied("flags", "whether the entity is fall flying"));
    }
    Ok(!(living && bool_field(part, "is_baby")?.is_some_and(|want| want != flags.baby)))
}

/// `EntityExactDataComponentsPredicate` over the entity's type-specific facts; an entity without the component fails.
fn components_hold(part: &Value, entity: LootEntityFacts<'_>) -> Result<bool, LootError> {
    let wanted = part
        .as_object()
        .ok_or_else(|| malformed("components", part))?;
    let kind = entity.lazy.kind_facts();
    for (id, want) in wanted {
        let want = want.as_str().ok_or_else(|| malformed(id, want))?;
        let held = match id.strip_prefix("minecraft:").unwrap_or(id) {
            "sheep/color" => kind.sheep.is_some_and(|(color, _)| color == want),
            "frog/variant" => kind.frog_variant.is_some_and(|have| same_id(have, want)),
            "chicken/variant" => kind.chicken_variant.is_some_and(|have| same_id(have, want)),
            other => {
                return Err(not_supplied(
                    "components",
                    &format!("the entity's {other} component"),
                ));
            }
        };
        if !held {
            return Ok(false);
        }
    }
    Ok(true)
}

fn same_id(a: &str, b: &str) -> bool {
    a.strip_prefix("minecraft:").unwrap_or(a) == b.strip_prefix("minecraft:").unwrap_or(b)
}

/// `EnvironmentAttributeCheck.test`: the attribute's value at the origin equals the expected one (`Object.equals`).
fn environment_holds(
    reads: &dyn LootLevelReads,
    origin: Option<Vec3>,
    attribute: &Identifier,
    value: &Value,
) -> Result<bool, LootError> {
    let declared = environment_attributes::attribute(attribute.as_str()).ok_or_else(|| {
        LootError::Effect(format!(
            "environment_attribute_check names an unknown attribute {attribute}"
        ))
    })?;
    let Ok(EnvEntry::Override(expected)) = EnvEntry::parse(declared, value) else {
        return Err(malformed("environment_attribute_check value", value));
    };
    let attr = reads.env_attr_id(attribute).ok_or_else(|| {
        LootError::Effect(format!(
            "environment_attribute_check on {attribute}: the level resolves no attribute for it"
        ))
    })?;
    let at = origin.ok_or_else(|| {
        LootError::Effect(format!(
            "environment_attribute_check on {attribute}: the roll has no origin to read it at"
        ))
    })?;
    let have = reads.env(attr, at);
    let same = |have: &[f32], want: &[f32]| {
        have.iter()
            .map(|c| c.to_bits())
            .eq(want.iter().map(|c| c.to_bits()))
    };
    let held = match (&expected, have) {
        (EnvSetting::Bool(want), EnvValue::Bool(have)) => *want == have,
        (EnvSetting::Float(want), EnvValue::Float(have)) => want.to_bits() == have.to_bits(),
        (EnvSetting::Rgb(want), EnvValue::Color(have)) => {
            same(&color_channels(have)[..3], &want[..])
        }
        (EnvSetting::Argb(want), EnvValue::Color(have)) => {
            same(&color_channels(have)[..], &want[..])
        }
        (
            EnvSetting::Bool(_)
            | EnvSetting::Float(_)
            | EnvSetting::Rgb(_)
            | EnvSetting::Argb(_)
            | EnvSetting::AmbientParticles(_)
            | EnvSetting::Other(_),
            EnvValue::Bool(_) | EnvValue::Float(_) | EnvValue::Color(_),
        ) => {
            return Err(LootError::Effect(format!(
                "environment_attribute_check on {attribute}: the level answers {have:?}, not a value of its type"
            )));
        }
    };
    Ok(held)
}

/// `ARGB.from8BitChannel` of each byte, in `vector4fFromARGB32` order: red, green, blue, alpha.
fn color_channels(color: i32) -> [f32; 4] {
    let c = color as u32;
    let byte = |shift: u32| (c >> shift & 255) as f32 / 255.0;
    [byte(16), byte(8), byte(0), byte(24)]
}

/// `MinMaxBounds.Ints.matches`: an absent bound holds; a number is exact.
fn ints_hold(bounds: Option<&Value>, value: i32) -> Result<bool, LootError> {
    let int = |v: &Value| -> Result<i64, LootError> {
        v.as_number()
            .map(|n| i64::from(super::number::int_value(n) as i32))
            .ok_or_else(|| malformed("int bounds", v))
    };
    let (min, max) = read_bounds(bounds, int)?;
    let value = i64::from(value);
    Ok(min.is_none_or(|min| min <= value) && max.is_none_or(|max| max >= value))
}

/// `MinMaxBounds.Doubles.matches`, or `matchesSqr` against the squared bounds.
fn doubles_hold(bounds: Option<&Value>, value: f64, squared: bool) -> Result<bool, LootError> {
    let double = |v: &Value| v.as_f64().ok_or_else(|| malformed("double bounds", v));
    let (min, max) = read_bounds(bounds, double)?;
    let bound = |b: f64| if squared { b * b } else { b };
    Ok(!min.is_some_and(|min| bound(min) > value) && !max.is_some_and(|max| bound(max) < value))
}

/// `MinMaxBounds.Bounds.createCodec`: a bare number is both bounds, else an object with optional `min` and `max`.
fn read_bounds<T: Copy>(
    bounds: Option<&Value>,
    read: impl Fn(&Value) -> Result<T, LootError>,
) -> Result<(Option<T>, Option<T>), LootError> {
    let Some(bounds) = bounds else {
        return Ok((None, None));
    };
    if bounds.is_number() {
        let point = read(bounds)?;
        return Ok((Some(point), Some(point)));
    }
    let object = bounds
        .as_object()
        .ok_or_else(|| malformed("bounds", bounds))?;
    let min = object.get("min").map(&read).transpose()?;
    let max = object.get("max").map(&read).transpose()?;
    Ok((min, max))
}

fn bool_field(object: &Value, name: &str) -> Result<Option<bool>, LootError> {
    object
        .get(name)
        .map(|value| value.as_bool().ok_or_else(|| malformed(name, value)))
        .transpose()
}

fn parse_id(text: &str) -> Result<Identifier, LootError> {
    Identifier::parse(text)
        .map_err(|error| LootError::Effect(format!("invalid id {text}: {error}")))
}

fn malformed(what: &str, value: &Value) -> LootError {
    LootError::Effect(format!("malformed {what}: {value}"))
}

fn not_supplied(what: &str, fact: &str) -> LootError {
    LootError::Effect(format!(
        "entity predicate {what} reads {fact}, which LootEntityReads does not supply"
    ))
}

/// `IntRangePredicate.test`: a bare line holds without reading the input; a point reads input, then bound.
fn int_range_holds<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    range: &IntRange,
    session: &mut S,
    visit: &mut VisitStack,
    input: impl FnOnce(&mut S, &mut VisitStack) -> Result<i32, LootError>,
) -> Result<bool, LootError> {
    match *range {
        IntRange::Point(point) => {
            let input = input(session, visit)?;
            Ok(eval_int_in(gen_, point, session, visit)? == input)
        }
        IntRange::Line {
            min: None,
            max: None,
        } => Ok(true),
        IntRange::Line { min, max } => {
            let input = input(session, visit)?;
            if let Some(min) = min
                && input < eval_int_in(gen_, min, session, visit)?
            {
                return Ok(false);
            }
            if let Some(max) = max
                && input > eval_int_in(gen_, max, session, visit)?
            {
                return Ok(false);
            }
            Ok(true)
        }
    }
}

/// `FloatRangePredicate.test`, with the same evaluation order as the int form.
fn float_range_holds<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    range: &FloatRange,
    session: &mut S,
    visit: &mut VisitStack,
    input: impl FnOnce(&mut S, &mut VisitStack) -> Result<f32, LootError>,
) -> Result<bool, LootError> {
    match *range {
        FloatRange::Point(point) => {
            let input = input(session, visit)?;
            Ok(eval_float_in(gen_, point, session, visit)? == input)
        }
        FloatRange::Line {
            min: None,
            max: None,
        } => Ok(true),
        FloatRange::Line { min, max } => {
            let input = input(session, visit)?;
            if let Some(min) = min
                && input < eval_float_in(gen_, min, session, visit)?
            {
                return Ok(false);
            }
            if let Some(max) = max
                && input > eval_float_in(gen_, max, session, visit)?
            {
                return Ok(false);
            }
            Ok(true)
        }
    }
}
