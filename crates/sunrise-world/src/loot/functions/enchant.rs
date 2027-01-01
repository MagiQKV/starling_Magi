//! Enchantment loot functions: `enchant_with_levels`, `enchant_randomly`, `set_enchantments`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::LootStackEditAccess;
use super::super::access::{LootCx, LootError, LootItems, LootParam};
use super::super::bind::LootGeneration;
use super::super::pool::stack_is_empty;
use super::super::providers::eval_int;
use super::super::schema::FunctionBody;
use super::super::visit::VisitStack;
use super::components::put_component;
use crate::rows::{ItemRow, RowRegistry};
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::Tag;

const BOOK: &str = "minecraft:book";
const ENCHANTED_BOOK: &str = "minecraft:enchanted_book";
const ADDITIONAL_TRADE_COST: &str = "minecraft:additional_trade_cost";

/// `new ItemStack(Items.ENCHANTED_BOOK)`: a single book carrying none of the replaced stack's state.
fn fresh_enchanted_book<I: LootItems>(items: &I) -> Result<I::Candidate, LootError> {
    let row = Identifier::parse(ENCHANTED_BOOK)
        .ok()
        .and_then(|id| items.registries().row(RowRegistry::ITEM, &id))
        .ok_or_else(|| LootError::Effect(format!("{ENCHANTED_BOOK} has no item row")))?;
    Ok(items.candidate(ItemRow(row), 1))
}

/// `ItemEnchantments.Mutable.upgrade`: a positive level, capped at 255, never lowers an existing one.
fn upgrade(edit: &mut dyn LootStackEditAccess, id: String, level: i32) {
    if level > 0 {
        let level = level.min(255);
        let kept = edit
            .as_view()
            .enchantments()
            .iter()
            .find(|(name, _)| *name == id)
            .map_or(0, |(_, existing)| *existing);
        edit.set_enchantment(id, level.max(kept));
    }
}

pub(super) fn apply<I: LootItems>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = cx.ops.items;
    match body {
        FunctionBody::EnchantWithLevels {
            levels,
            options,
            include_additional_cost_component,
        } => {
            let cost = eval_int(gen_, *levels, cx, visit)?;
            let node = options.map(|set| gen_.holder_set(set));
            let chosen = items.select_enchantments(&stack, cost, node, &mut *cx.stream)?;
            if items.edit(&mut stack).item_id() == BOOK {
                stack = fresh_enchanted_book(items)?;
            }
            let edit = items.edit(&mut stack);
            for (id, level) in chosen {
                upgrade(edit, id, level);
            }
            if *include_additional_cost_component
                && cx
                    .ops
                    .facts
                    .set
                    .contains(LootParam::AdditionalCostComponentAllowed)
                && !stack_is_empty(edit.as_view())
                && cost > 0
            {
                put_component(edit, ADDITIONAL_TRADE_COST, Some(Tag::Int(cost)));
            }
        }
        FunctionBody::EnchantRandomly {
            options,
            only_compatible,
            include_additional_cost_component,
        } => {
            let node = options.map(|set| gen_.holder_set(set));
            let list = items.random_enchant_options(&stack, node, *only_compatible)?;
            if !list.is_empty() {
                let size = i32::try_from(list.len()).map_err(|_| {
                    LootError::Effect("enchant_randomly: option list exceeds i32".into())
                })?;
                let (id, min, max) = &list[cx.stream.next_int_bound(size)? as usize];
                let level = if min >= max {
                    *min
                } else {
                    cx.stream
                        .next_int_bound(max.wrapping_sub(*min).wrapping_add(1))?
                        + min
                };
                if items.edit(&mut stack).item_id() == BOOK {
                    stack = fresh_enchanted_book(items)?;
                }
                upgrade(items.edit(&mut stack), id.clone(), level);
                if *include_additional_cost_component
                    && cx
                        .ops
                        .facts
                        .set
                        .contains(LootParam::AdditionalCostComponentAllowed)
                {
                    let bound = level.wrapping_mul(10).wrapping_add(5);
                    let cost = 2_i32
                        .wrapping_add(cx.stream.next_int_bound(bound)?)
                        .wrapping_add(level.wrapping_mul(3));
                    put_component(
                        items.edit(&mut stack),
                        ADDITIONAL_TRADE_COST,
                        Some(Tag::Int(cost)),
                    );
                }
            }
        }
        FunctionBody::SetEnchantments { enchantments, add } => {
            if items.edit(&mut stack).item_id() == BOOK {
                items.edit(&mut stack).set_item_id(ENCHANTED_BOOK);
            }
            let mut levels = items.edit(&mut stack).enchantments().to_vec();
            // Map.copyOf order is salted per JVM run, so the bound order is the stable choice.
            for (id, provider) in enchantments.iter() {
                let drawn = eval_int(gen_, *provider, cx, visit)?;
                let slot = levels.iter().position(|(name, _)| name == id.as_str());
                let base = if *add {
                    slot.map_or(0, |at| levels[at].1)
                } else {
                    0
                };
                let level = base.wrapping_add(drawn).clamp(0, 255);
                match (slot, level) {
                    (Some(at), 0) => {
                        levels.remove(at);
                    }
                    (Some(at), level) => levels[at].1 = level,
                    (None, 0) => {}
                    (None, level) => levels.push((id.as_str().to_owned(), level)),
                }
            }
            items.edit(&mut stack).set_enchantments(levels);
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::SetItem { .. }
        | FunctionBody::SetCustomData { .. }
        | FunctionBody::SetComponents { .. }
        | FunctionBody::FurnaceSmelt { .. }
        | FunctionBody::EnchantedCountIncrease { .. }
        | FunctionBody::SetDamage { .. }
        | FunctionBody::SetAttributes { .. }
        | FunctionBody::SetName { .. }
        | FunctionBody::ExplorationMap { .. }
        | FunctionBody::SetStewEffect { .. }
        | FunctionBody::CopyName { .. }
        | FunctionBody::SetContents { .. }
        | FunctionBody::ModifyContents { .. }
        | FunctionBody::Filtered { .. }
        | FunctionBody::LimitCount { .. }
        | FunctionBody::ApplyBonus { .. }
        | FunctionBody::SetLootTable { .. }
        | FunctionBody::ExplosionDecay
        | FunctionBody::SetLore { .. }
        | FunctionBody::FillPlayerHead { .. }
        | FunctionBody::CopyCustomData { .. }
        | FunctionBody::CopyState { .. }
        | FunctionBody::SetBannerPattern { .. }
        | FunctionBody::SetPotion { .. }
        | FunctionBody::SetRandomDyes { .. }
        | FunctionBody::SetRandomPotion { .. }
        | FunctionBody::SetInstrument { .. }
        | FunctionBody::Sequence { .. }
        | FunctionBody::CopyComponents { .. }
        | FunctionBody::SetFireworks { .. }
        | FunctionBody::SetFireworkExplosion { .. }
        | FunctionBody::SetBookCover { .. }
        | FunctionBody::SetWrittenBookPages { .. }
        | FunctionBody::SetWritableBookPages { .. }
        | FunctionBody::ToggleTooltips { .. }
        | FunctionBody::SetOminousBottleAmplifier { .. }
        | FunctionBody::SetCustomModelData { .. }
        | FunctionBody::Discard
        | FunctionBody::Registered(_) => {
            return Err(LootError::Effect(format!(
                "function {:?} was routed to the enchant module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
