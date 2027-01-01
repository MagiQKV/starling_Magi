//! Exhaustive routing of every bound loot function body to its owning submodule.
#![deny(clippy::wildcard_enum_match_arm)]
pub mod books;
pub mod components;
pub mod contents;
pub mod count;
pub mod display;
pub mod enchant;
pub mod item;

use super::access::{LootError, LootItems, LootRegistries, LootSession, RegisteredCall};
use super::bind::LootGeneration;
use super::eval::{apply_function_in, registered_failure};
use super::item_predicates;
use super::schema::FunctionBody;
use super::visit::VisitStack;
use crate::rows::RowRegistry;
use sunrise_core::{
    identifier::Identifier,
    nbt::{Compound, Tag},
};

/// Applies one function body to a candidate; its condition and visit-stack entry were handled by `apply_function_in`.
pub(super) fn route<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = session.items();
    match body {
        FunctionBody::Sequence { functions } => {
            let mut stack = stack;
            for &function in functions.iter() {
                stack = apply_function_in(gen_, function, stack, session, visit)?;
            }
            Ok(stack)
        }
        FunctionBody::Filtered {
            item_filter,
            on_pass,
            on_fail,
        } => {
            let mut stack = stack;
            let held = filter_holds(item_filter, &mut stack, items)?;
            let branch = if held { on_pass } else { on_fail };
            match branch {
                Some(function) => apply_function_in(gen_, *function, stack, session, visit),
                None => Ok(stack),
            }
        }
        FunctionBody::Discard => super::pool::empty_candidate(items),
        FunctionBody::Registered(rule) => {
            let mut stack = stack;
            session.with(|cx| {
                let call = RegisteredCall {
                    facts: cx.ops.facts,
                    rows: items.registries(),
                    reads: cx.ops.reads,
                    stream: &mut *cx.stream,
                };
                rule.rule
                    .apply(call, items.edit(&mut stack))
                    .map_err(|error| {
                        registered_failure(error, "function", &rule.kind, &rule.location)
                    })
            })?;
            Ok(stack)
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::LimitCount { .. }
        | FunctionBody::ApplyBonus { .. }
        | FunctionBody::EnchantedCountIncrease { .. }
        | FunctionBody::ExplosionDecay => count::apply(gen_, body, stack, session, visit),
        FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. } => {
            session.with(|cx| enchant::apply(gen_, body, stack, cx, visit))
        }
        FunctionBody::SetItem { .. }
        | FunctionBody::SetDamage { .. }
        | FunctionBody::FurnaceSmelt { .. }
        | FunctionBody::SetPotion { .. }
        | FunctionBody::SetRandomPotion { .. }
        | FunctionBody::SetStewEffect { .. }
        | FunctionBody::SetOminousBottleAmplifier { .. } => {
            session.with(|cx| item::apply(gen_, body, stack, cx, visit))
        }
        FunctionBody::SetComponents { .. }
        | FunctionBody::SetCustomData { .. }
        | FunctionBody::CopyCustomData { .. }
        | FunctionBody::CopyComponents { .. }
        | FunctionBody::CopyState { .. }
        | FunctionBody::SetAttributes { .. }
        | FunctionBody::SetInstrument { .. }
        | FunctionBody::SetCustomModelData { .. } => {
            session.with(|cx| components::apply(gen_, body, stack, cx, visit))
        }
        FunctionBody::SetContents { .. }
        | FunctionBody::ModifyContents { .. }
        | FunctionBody::SetLootTable { .. } => contents::apply(gen_, body, stack, session, visit),
        FunctionBody::SetBookCover { .. }
        | FunctionBody::SetWrittenBookPages { .. }
        | FunctionBody::SetWritableBookPages { .. }
        | FunctionBody::SetBannerPattern { .. }
        | FunctionBody::SetFireworks { .. }
        | FunctionBody::SetFireworkExplosion { .. } => {
            session.with(|cx| books::apply(gen_, body, stack, cx, visit))
        }
        FunctionBody::SetName { .. }
        | FunctionBody::CopyName { .. }
        | FunctionBody::SetLore { .. }
        | FunctionBody::FillPlayerHead { .. }
        | FunctionBody::ExplorationMap { .. }
        | FunctionBody::SetRandomDyes { .. }
        | FunctionBody::ToggleTooltips { .. } => {
            session.with(|cx| display::apply(gen_, body, stack, cx, visit))
        }
    }
}

/// `FilteredFunction`'s `item_filter`, with tag membership answered by the registry rows, else by the items' tags.
pub(super) fn filter_holds<I: LootItems>(
    filter: &serde_json::Value,
    stack: &mut I::Candidate,
    items: &I,
) -> Result<bool, LootError> {
    let view = items.edit(stack).as_view();
    item_predicates::matches(
        filter,
        view,
        &|s| items.stack_components(s),
        &|id, patch| stored_components(items, id, patch),
        |registry, tag, id| contains_tag(items, registry, tag, id),
    )
}

/// A stored stack's components over `items`' prototype of its item.
pub(super) fn stored_components<I: LootItems>(
    items: &I,
    id: &str,
    patch: &[(String, Option<Tag>)],
) -> Compound {
    super::copy::stack_components(items.item_prototype(id), patch)
}

/// Whether `id` is in `tag` of `registry`: the row tables where the registry has rows, else `LootItems::in_tag`.
pub(super) fn contains_tag<I: LootItems>(items: &I, registry: &str, tag: &str, id: &str) -> bool {
    member(items.registries(), registry, tag, id)
        .unwrap_or_else(|| items.in_tag(registry, tag, id).unwrap_or(false))
}

/// Whether `id` is in `tag` of `registry`, or `None` for a registry that has no row table.
fn member(registries: &dyn LootRegistries, registry: &str, tag: &str, id: &str) -> Option<bool> {
    let registry = match registry.strip_prefix("minecraft:").unwrap_or(registry) {
        "item" => RowRegistry::ITEM,
        "block" => RowRegistry::BLOCK,
        "entity_type" => RowRegistry::ENTITY_TYPE,
        "damage_type" => RowRegistry::DAMAGE_TYPE,
        _ => return None,
    };
    let tag = Identifier::parse(tag.strip_prefix('#').unwrap_or(tag)).ok()?;
    let id = Identifier::parse(id).ok()?;
    match registries.row(registry, &id) {
        Some(row) => Some(registries.has_tag(registry, &tag, row)),
        None => Some(false),
    }
}
