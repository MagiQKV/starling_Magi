//! Count-shaping loot functions: `set_count`, `limit_count`, `apply_bonus`, `enchanted_count_increase`, `explosion_decay`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::LootToolAccess;
use super::super::MAX_LOOT_LEVEL;
use super::super::access::{LevelRead, LootError, LootItems, LootSession};
use super::super::bind::LootGeneration;
use super::super::pool::{stack_count, stack_is_empty};
use super::super::providers::{eval_float_in, eval_int_in};
use super::super::roll_random::RollRandom;
use super::super::schema::FunctionBody;
use super::super::tree::BonusFormula;
use super::super::visit::VisitStack;
use sunrise_core::identifier::Identifier;
use sunrise_core::jmath::round_f32;

/// `ApplyBonusCount.Formula.calculateNewCount`, with Java `int` wrapping.
fn bonus_count(
    formula: BonusFormula,
    random: &mut dyn RollRandom,
    count: i32,
    level: i32,
) -> Result<i32, LootError> {
    Ok(match formula {
        BonusFormula::BinomialWithBonusCount { extra, probability } => {
            let mut count = count;
            for _ in 0..level.wrapping_add(extra) {
                if random.next_float() < probability {
                    count = count.wrapping_add(1);
                }
            }
            count
        }
        BonusFormula::UniformBonusCount { bonus_multiplier } => {
            let bound = bonus_multiplier.wrapping_mul(level).wrapping_add(1);
            count.wrapping_add(random.next_int_bound(bound)?)
        }
        BonusFormula::OreDrops => {
            if level > 0 {
                let bonus = (random.next_int_bound(level.wrapping_add(2))? - 1).max(0);
                count.wrapping_mul(bonus + 1)
            } else {
                count
            }
        }
    })
}

/// `ItemEnchantments.getLevel` over the tool's stored enchantments, 0 when absent.
pub(in crate::loot) fn tool_level(tool: &dyn LootToolAccess, enchantment: &Identifier) -> i32 {
    (0..)
        .map_while(|index| tool.enchantment_at(index))
        .find(|(id, _)| *id == enchantment.as_str())
        .map_or(0, |(_, level)| level)
}

pub(super) fn apply<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = session.items();
    match body {
        FunctionBody::SetCount { count, add } => {
            let value = eval_int_in(gen_, *count, session, visit)?;
            let edit = items.edit(&mut stack);
            let base = if *add { stack_count(edit.as_view()) } else { 0 };
            edit.set_count(base.wrapping_add(value));
        }
        FunctionBody::LimitCount { limit } => {
            let min = limit
                .min
                .map(|id| eval_int_in(gen_, id, session, visit))
                .transpose()?;
            let max = limit
                .max
                .map(|id| eval_int_in(gen_, id, session, visit))
                .transpose()?;
            let edit = items.edit(&mut stack);
            let count = stack_count(edit.as_view());
            edit.set_count(match (min, max) {
                (None, None) => count,
                (None, Some(max)) => max.min(count),
                (Some(min), None) => min.max(count),
                (Some(min), Some(max)) => count.max(min).min(max),
            });
        }
        FunctionBody::ApplyBonus {
            enchantment,
            formula,
        } => {
            let held = session
                .with(|cx| Ok(cx.ops.facts.tool.map(|tool| tool_level(tool, enchantment))))?;
            if let Some(level) = held {
                let level = session
                    .level(LevelRead::Tool { enchantment, level })?
                    .min(MAX_LOOT_LEVEL);
                session.with(|cx| {
                    let edit = items.edit(&mut stack);
                    let count = bonus_count(
                        *formula,
                        &mut *cx.stream,
                        stack_count(edit.as_view()),
                        level,
                    )?;
                    edit.set_count(count);
                    Ok(())
                })?;
            }
        }
        FunctionBody::EnchantedCountIncrease {
            enchantment,
            count,
            limit,
        } => {
            let level = session.with(|cx| {
                Ok(cx
                    .ops
                    .facts
                    .attacker
                    .filter(|attacker| attacker.lazy.kind_facts().living)
                    .map_or(0, |attacker| items.enchantment_level(enchantment, attacker)))
            })?;
            let level = session
                .level(LevelRead::Attacker { enchantment, level })?
                .min(MAX_LOOT_LEVEL);
            if level > 0 {
                let addition = level as f32 * eval_float_in(gen_, *count, session, visit)?;
                let edit = items.edit(&mut stack);
                edit.set_count(stack_count(edit.as_view()).wrapping_add(round_f32(addition)));
                if *limit > 0
                    && !stack_is_empty(edit.as_view())
                    && stack_count(edit.as_view()) > *limit
                {
                    edit.set_count(*limit);
                }
            }
        }
        FunctionBody::ExplosionDecay => {
            session.with(|cx| {
                if let Some(radius) = cx.ops.facts.explosion_radius {
                    let keep_chance = 1.0 / radius;
                    let edit = items.edit(&mut stack);
                    let mut kept = 0;
                    for _ in 0..stack_count(edit.as_view()) {
                        if cx.stream.next_float() <= keep_chance {
                            kept += 1;
                        }
                    }
                    edit.set_count(kept);
                }
                Ok(())
            })?;
        }
        FunctionBody::SetItem { .. }
        | FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. }
        | FunctionBody::SetCustomData { .. }
        | FunctionBody::SetComponents { .. }
        | FunctionBody::FurnaceSmelt { .. }
        | FunctionBody::SetDamage { .. }
        | FunctionBody::SetAttributes { .. }
        | FunctionBody::SetName { .. }
        | FunctionBody::ExplorationMap { .. }
        | FunctionBody::SetStewEffect { .. }
        | FunctionBody::CopyName { .. }
        | FunctionBody::SetContents { .. }
        | FunctionBody::ModifyContents { .. }
        | FunctionBody::Filtered { .. }
        | FunctionBody::SetLootTable { .. }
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
                "function {:?} was routed to the count module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
