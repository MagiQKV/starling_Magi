//! Pools and entries: lazy expansion into weighted offers, luck and quality, and creating the chosen offer.
#![deny(clippy::wildcard_enum_match_arm)]
use super::LootStackAccess;
use super::access::{
    HolderSetRef, LootError, LootFacts, LootItems, LootSession, LootSlotSource, SlotRange,
};
use super::bind::LootGeneration;
use super::conditions::{target_facts, test_optional};
use super::eval::{self, Out};
use super::functions::{contains_tag, filter_holds, stored_components};
use super::item_predicates::{self, ComponentStack};
use super::kinds::{ContextArg, EntityTarget};
use super::luck::{entry_weight, pool_rolls, weight_draw};
use super::providers::{eval_float_in, eval_int_in};
use super::schema::{EntryBody, SlotSourceBody};
use super::tree::{EntryId, EntryNode, FunctionId, PoolId, PoolNode, SlotSourceId, TableId};
use super::visit::VisitStack;
use crate::rows::{ItemRow, RowRegistry};
use std::borrow::Cow;
use sunrise_core::{identifier::Identifier, nbt::Compound};

const AIR: &str = "minecraft:air";

/// Where an expanded entry sends each offer, with the session it must keep using.
pub(super) type Emit<'o, 'g, S> =
    &'o mut dyn FnMut(&mut S, &mut VisitStack, Offered<'g>) -> Result<(), LootError>;

#[derive(Clone, Copy)]
enum Source<'g> {
    Empty,
    Item(ItemRow),
    Dynamic(&'g Identifier),
    Slots(SlotSourceId),
    Table(TableId),
    Tables(&'g [TableId]),
    Members(HolderSetRef),
}

/// A `LootPoolEntry`: its weight at the roll's luck, what it creates and the modifiers it passes through.
pub(super) struct Offered<'g> {
    weight: i32,
    source: Source<'g>,
    modifiers: Box<[FunctionId]>,
}

/// `LootPool::addRandomItems`: the pool condition, the pool modifier, then `rolls + floor(bonus_rolls * luck)` weighted picks.
pub(super) fn roll_pool<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: PoolId,
    session: &mut S,
    visit: &mut VisitStack,
    out: Out<'_, S, I>,
) -> Result<(), LootError> {
    let node = gen_.pool(id);
    if !test_optional(gen_, node.condition, session, visit)? {
        return Ok(());
    }
    eval::chain(gen_, node.modifier.as_slice(), out, |out| {
        let rolls = eval_int_in(gen_, node.rolls, session, visit)?;
        let bonus = eval_float_in(gen_, node.bonus_rolls, session, visit)?;
        let luck = session.with(|cx| Ok(cx.ops.facts.luck))?;
        let count = pool_rolls(rolls, bonus, luck);
        for _ in 0..count {
            add_random_item(gen_, node, session, visit, out)?;
        }
        Ok(())
    })
}

/// `LootPool.addRandomItem`: expand every entry, then pick one by weight; a single offer is made without a draw.
fn add_random_item<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    pool: &PoolNode,
    session: &mut S,
    visit: &mut VisitStack,
    out: Out<'_, S, I>,
) -> Result<(), LootError> {
    let mut offered = Vec::new();
    let mut parents = Vec::new();
    for &entry in pool.entries.iter() {
        expand_into(
            gen_,
            entry,
            session,
            visit,
            &mut parents,
            &mut |_, _, offer| {
                if offer.weight > 0 {
                    offered.push(offer);
                }
                Ok(())
            },
        )?;
    }
    let total: i64 = offered.iter().map(|offer| i64::from(offer.weight)).sum();
    if offered.is_empty() {
        return Ok(());
    }
    if let [only] = offered.as_slice() {
        return create(gen_, only, session, visit, out);
    }
    let mut index = session.with(|cx| Ok(weight_draw(&mut *cx.stream, total)))?;
    for offer in &offered {
        index -= i64::from(offer.weight);
        if index < 0 {
            return create(gen_, offer, session, visit, out);
        }
    }
    Ok(())
}

/// `LootPoolEntryContainer.expand`: the entry condition, then its offers; the result says whether the entry ran.
pub(super) fn expand_into<'g, 'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &'g LootGeneration,
    id: EntryId,
    session: &mut S,
    visit: &mut VisitStack,
    parents: &mut Vec<FunctionId>,
    emit: Emit<'_, 'g, S>,
) -> Result<bool, LootError> {
    let node = gen_.entry(id);
    if !test_optional(gen_, node.condition, session, visit)? {
        return Ok(false);
    }
    let depth = parents.len();
    parents.extend(node.modifier);
    let ran = expand_body(gen_, node, session, visit, parents, emit);
    parents.truncate(depth);
    ran
}

fn expand_body<'g, 'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &'g LootGeneration,
    node: &'g EntryNode,
    session: &mut S,
    visit: &mut VisitStack,
    parents: &mut Vec<FunctionId>,
    emit: Emit<'_, 'g, S>,
) -> Result<bool, LootError> {
    match &node.body {
        EntryBody::Empty { weight, quality } => leaf(
            session,
            visit,
            parents,
            emit,
            *weight,
            *quality,
            Source::Empty,
        ),
        EntryBody::Item {
            name,
            weight,
            quality,
        } => leaf(
            session,
            visit,
            parents,
            emit,
            *weight,
            *quality,
            Source::Item(*name),
        ),
        EntryBody::LootTable {
            value,
            expand,
            weight,
            quality,
        } => {
            if *expand {
                for &table in value.iter() {
                    leaf(
                        session,
                        visit,
                        parents,
                        emit,
                        *weight,
                        *quality,
                        Source::Table(table),
                    )?;
                }
                Ok(true)
            } else {
                leaf(
                    session,
                    visit,
                    parents,
                    emit,
                    *weight,
                    *quality,
                    Source::Tables(&value[..]),
                )
            }
        }
        EntryBody::Dynamic {
            name,
            weight,
            quality,
        } => leaf(
            session,
            visit,
            parents,
            emit,
            *weight,
            *quality,
            Source::Dynamic(name),
        ),
        EntryBody::Tag {
            items,
            expand,
            weight,
            quality,
        } => {
            if *expand {
                let rows = member_rows(gen_, session.items(), *items);
                for &row in rows.iter() {
                    leaf(
                        session,
                        visit,
                        parents,
                        emit,
                        *weight,
                        *quality,
                        Source::Item(ItemRow(row)),
                    )?;
                }
                Ok(true)
            } else {
                leaf(
                    session,
                    visit,
                    parents,
                    emit,
                    *weight,
                    *quality,
                    Source::Members(*items),
                )
            }
        }
        EntryBody::Slots {
            slot_source,
            weight,
            quality,
        } => leaf(
            session,
            visit,
            parents,
            emit,
            *weight,
            *quality,
            Source::Slots(*slot_source),
        ),
        EntryBody::Alternatives { children } => {
            for &child in children.iter() {
                if expand_into(gen_, child, session, visit, parents, emit)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        EntryBody::Sequence { children } => {
            for &child in children.iter() {
                if !expand_into(gen_, child, session, visit, parents, emit)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        EntryBody::Group { children } => {
            for &child in children.iter() {
                expand_into(gen_, child, session, visit, parents, emit)?;
            }
            Ok(true)
        }
    }
}

/// Emits one offer, carrying the enclosing containers' modifiers innermost first.
fn leaf<'g, 'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    session: &mut S,
    visit: &mut VisitStack,
    parents: &[FunctionId],
    emit: Emit<'_, 'g, S>,
    weight: i32,
    quality: i32,
    source: Source<'g>,
) -> Result<bool, LootError> {
    let luck = session.with(|cx| Ok(cx.ops.facts.luck))?;
    let offer = Offered {
        weight: entry_weight(i64::from(weight), i64::from(quality), luck),
        source,
        modifiers: parents.iter().rev().copied().collect(),
    };
    emit(session, visit, offer)?;
    Ok(true)
}

/// The item rows of a holder set; a `#tag` lists its members as `Registry.getTagOrEmpty` does.
fn member_rows<'g, I: LootItems>(
    gen_: &'g LootGeneration,
    items: &I,
    set: HolderSetRef,
) -> Cow<'g, [u32]> {
    let node = gen_.holder_set(set);
    match &node.tag {
        Some(tag) => Cow::Owned(items.tag_rows(RowRegistry::ITEM, tag).unwrap_or_default()),
        None => Cow::Borrowed(&node.rows[..]),
    }
}

/// `LootPoolEntry.createItemStack`: every stack the offer makes passes through its modifiers before `out`.
pub(super) fn create<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    offer: &Offered<'_>,
    session: &mut S,
    visit: &mut VisitStack,
    out: Out<'_, S, I>,
) -> Result<(), LootError> {
    eval::chain(gen_, &offer.modifiers, out, |out| {
        produce(gen_, offer.source, session, visit, out)
    })
}

fn produce<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    source: Source<'_>,
    session: &mut S,
    visit: &mut VisitStack,
    out: Out<'_, S, I>,
) -> Result<(), LootError> {
    let items = session.items();
    match source {
        Source::Empty => Ok(()),
        Source::Item(row) => {
            let candidate = items.candidate(row, 1);
            out(session, visit, candidate)
        }
        Source::Members(set) => {
            for &row in member_rows(gen_, items, set).iter() {
                let candidate = items.candidate(ItemRow(row), 1);
                out(session, visit, candidate)?;
            }
            Ok(())
        }
        Source::Dynamic(name) => {
            let drops = session.with(|cx| {
                let mut drops = Vec::new();
                if let Some(dynamic) = cx.ops.dynamic.as_deref_mut() {
                    dynamic.drops(name, &mut |candidate| drops.push(candidate));
                }
                Ok(drops)
            })?;
            for candidate in drops {
                out(session, visit, candidate)?;
            }
            Ok(())
        }
        Source::Slots(slot_source) => {
            let copies = provide_slots(gen_, slot_source, session)?;
            for candidate in copies.into_iter().flatten() {
                out(session, visit, candidate)?;
            }
            Ok(())
        }
        Source::Table(table) => eval::table_into(gen_, table, session, visit, out),
        Source::Tables(tables) => {
            for &table in tables {
                eval::table_into(gen_, table, session, visit, out)?;
            }
            Ok(())
        }
    }
}

/// `SlotSource.provide(...).itemCopies()`: one entry per slot in order, `None` for an empty stack's copy.
fn provide_slots<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    id: SlotSourceId,
    session: &mut S,
) -> Result<Vec<Option<I::Candidate>>, LootError> {
    let items = session.items();
    match gen_.slot_source(id) {
        SlotSourceBody::Empty => Ok(Vec::new()),
        SlotSourceBody::Group { terms } => {
            let mut copies = Vec::new();
            for &term in terms.iter() {
                copies.extend(provide_slots(gen_, term, session)?);
            }
            Ok(copies)
        }
        SlotSourceBody::Filtered {
            slot_source,
            item_filter,
        } => {
            let mut kept = Vec::new();
            for copy in provide_slots(gen_, *slot_source, session)? {
                let held = match copy {
                    Some(mut candidate) => {
                        filter_holds(item_filter, &mut candidate, items)?.then_some(Some(candidate))
                    }
                    None => item_predicates::matches(
                        item_filter,
                        &empty_stack(),
                        &|s| items.stack_components(s),
                        &|id, patch| stored_components(items, id, patch),
                        |r, t, i| contains_tag(items, r, t, i),
                    )?
                    .then_some(None),
                };
                kept.extend(held);
            }
            Ok(kept)
        }
        SlotSourceBody::LimitSlots { slot_source, limit } => {
            let mut copies = provide_slots(gen_, *slot_source, session)?;
            copies.truncate(usize::try_from(*limit).unwrap_or(0));
            Ok(copies)
        }
        SlotSourceBody::Contents {
            slot_source,
            component,
        } => {
            let mut contents = Vec::new();
            for mut candidate in provide_slots(gen_, *slot_source, session)?
                .into_iter()
                .flatten()
            {
                let view = items.edit(&mut candidate).as_view();
                for mut inner in items.slot_contents(view, *component)? {
                    let empty = stack_is_empty(items.edit(&mut inner).as_view());
                    contents.push((!empty).then_some(inner));
                }
            }
            Ok(contents)
        }
        SlotSourceBody::SlotRange { source, slots } => {
            let name = slots.as_str().ok_or_else(|| {
                LootError::Effect(format!(
                    "slot_range slots is not a slot range name: {slots}"
                ))
            })?;
            let ids = slot_range_ids(name).ok_or_else(|| {
                LootError::Effect(format!("slot_range names an unknown slot range {name}"))
            })?;
            session.with(|cx| slot_range_copies(cx.ops.facts, source, &ids, items))
        }
    }
}

/// `SlotRangeSource.provide`: the copies of the context argument's stacks in `ids`, by absolute slot id.
fn slot_range_copies<I: LootItems>(
    facts: &LootFacts<'_>,
    source: &ContextArg,
    ids: &[i32],
    items: &I,
) -> Result<Vec<Option<I::Candidate>>, LootError> {
    let provider: Option<&dyn LootSlotSource> = match source {
        ContextArg::Container | ContextArg::BlockEntity => facts.container,
        ContextArg::Tool => None,
        ContextArg::This => entity_slots(facts, EntityTarget::This, ids),
        ContextArg::Attacker => entity_slots(facts, EntityTarget::Attacker, ids),
        ContextArg::DirectAttacker => entity_slots(facts, EntityTarget::DirectAttacker, ids),
        ContextArg::AttackingPlayer => entity_slots(facts, EntityTarget::AttackingPlayer, ids),
        ContextArg::TargetEntity => entity_slots(facts, EntityTarget::TargetEntity, ids),
        ContextArg::InteractingEntity => entity_slots(facts, EntityTarget::InteractingEntity, ids),
    };
    let Some(provider) = provider else {
        return Ok(Vec::new());
    };
    let mut copies = Vec::new();
    for &slot in ids {
        let Some(stack) = provider.stack(slot) else {
            continue;
        };
        copies.push(if stack_is_empty(stack) {
            None
        } else {
            Some(items.from_view(stack)?)
        });
    }
    Ok(copies)
}

/// `SlotProvider.getSlotsFromRange` on an entity: its slots spanning `ids`, addressed by absolute slot id.
fn entity_slots<'a>(
    facts: &LootFacts<'a>,
    target: EntityTarget,
    ids: &[i32],
) -> Option<&'a dyn LootSlotSource> {
    let entity = target_facts(facts, target)?;
    Some(entity.lazy.slots(slot_span(ids)?))
}

/// The contiguous `SlotRange` covering `ids`, whose stacks are then read by absolute slot id.
pub(super) fn slot_span(ids: &[i32]) -> Option<SlotRange> {
    let first = ids.iter().copied().min()?;
    let last = ids.iter().copied().max()?;
    Some(SlotRange {
        first,
        count: last - first + 1,
    })
}

/// `ItemStack.isEmpty`: air or a count of zero or less.
pub(in crate::loot) fn stack_is_empty(stack: &dyn LootStackAccess) -> bool {
    stack.count() <= 0 || stack.item_id() == AIR
}

/// `ItemStack.getCount`: 0 for an empty stack, whose stored count may be negative.
pub(in crate::loot) fn stack_count(stack: &dyn LootStackAccess) -> i32 {
    if stack_is_empty(stack) {
        0
    } else {
        stack.count()
    }
}

/// `ItemStack.EMPTY` as a fresh candidate: air, no count and no components.
pub(in crate::loot) fn empty_candidate<I: LootItems>(items: &I) -> Result<I::Candidate, LootError> {
    let row = Identifier::parse(AIR)
        .ok()
        .and_then(|id| items.registries().row(RowRegistry::ITEM, &id))
        .ok_or_else(|| LootError::Effect(format!("{AIR} has no item row")))?;
    Ok(items.candidate(ItemRow(row), 0))
}

/// `ItemStack.EMPTY` as an item predicate reads it.
pub(super) fn empty_stack() -> ComponentStack {
    ComponentStack::new(AIR, 0, &Compound::new())
}

/// `SlotRanges.nameToIds`: the slot ids a range name stands for, in vanilla order.
pub(super) fn slot_range_ids(name: &str) -> Option<Vec<i32>> {
    const RANGES: [(&str, i32, i32); 7] = [
        ("container.", 0, 54),
        ("hotbar.", 0, 9),
        ("inventory.", 9, 27),
        ("enderchest.", 200, 27),
        ("mob.inventory.", 300, 8),
        ("horse.", 500, 15),
        ("player.crafting.", 500, 4),
    ];
    const SINGLE: [(&str, &[i32]); 14] = [
        ("contents", &[0]),
        ("weapon", &[98]),
        ("weapon.mainhand", &[98]),
        ("weapon.offhand", &[99]),
        ("weapon.*", &[98, 99]),
        ("armor.head", &[103]),
        ("armor.chest", &[102]),
        ("armor.legs", &[101]),
        ("armor.feet", &[100]),
        ("armor.body", &[105]),
        ("armor.*", &[103, 102, 101, 100, 105]),
        ("saddle", &[106]),
        ("horse.chest", &[499]),
        ("player.cursor", &[499]),
    ];
    if let Some((_, ids)) = SINGLE.iter().find(|(single, _)| *single == name) {
        return Some(ids.to_vec());
    }
    RANGES.iter().find_map(|&(prefix, offset, size)| {
        let rest = name.strip_prefix(prefix)?;
        if rest == "*" {
            return Some((offset..offset + size).collect());
        }
        let index: i32 = rest.parse().ok()?;
        (rest == index.to_string() && (0..size).contains(&index)).then(|| vec![offset + index])
    })
}
