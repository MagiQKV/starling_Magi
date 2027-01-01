//! Item-shaping loot functions: `set_item`, `set_damage`, `furnace_smelt`, `set_potion`, `set_random_potion`, `set_stew_effect`, `set_ominous_bottle_amplifier`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::access::{LootCx, LootError, LootItems};
use super::super::bind::LootGeneration;
use super::super::pool::{empty_candidate, stack_count, stack_is_empty};
use super::super::providers::{eval_float, eval_int};
use super::super::schema::FunctionBody;
use super::super::visit::VisitStack;
use crate::rows::{ItemRow, RowRegistry};

const SUSPICIOUS_STEW: &str = "minecraft:suspicious_stew";
const POTION_REGISTRY: &str = "minecraft:potion";

pub(super) fn apply<I: LootItems>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = cx.ops.items;
    match body {
        FunctionBody::SetItem { item } => {
            let id = items.registries().item_id(*item).ok_or_else(|| {
                LootError::Effect(format!(
                    "set_item: item row {} has no registered id",
                    item.0
                ))
            })?;
            if stack_is_empty(items.edit(&mut stack).as_view()) {
                stack = empty_candidate(items)?;
            } else {
                items.edit(&mut stack).set_item_id(id.as_str());
            }
        }
        FunctionBody::SetDamage { damage, add } => {
            if let Some(max) = items.max_damage(&stack).filter(|max| *max > 0) {
                let base = if *add {
                    1.0_f32 - items.edit(&mut stack).damage() as f32 / max as f32
                } else {
                    0.0_f32
                };
                let drawn = eval_float(gen_, *damage, cx, visit)?;
                let pct = 1.0_f32 - (drawn + base).clamp(0.0_f32, 1.0_f32);
                items
                    .edit(&mut stack)
                    .set_damage((pct * max as f32).floor() as i32);
            }
        }
        FunctionBody::FurnaceSmelt { use_input_count } => {
            let input = items.edit(&mut stack);
            if !stack_is_empty(input.as_view()) {
                let input_count = stack_count(input.as_view());
                if let Some((result_id, result_count)) =
                    cx.ops.reads.smelting_result(input.as_view())?
                    && result_count > 0
                {
                    let row = items
                        .registries()
                        .row(RowRegistry::ITEM, &result_id)
                        .ok_or_else(|| {
                            LootError::Effect(format!(
                                "furnace_smelt: smelting result {result_id} is not an item"
                            ))
                        })?;
                    let target = if *use_input_count {
                        input_count.wrapping_mul(result_count)
                    } else {
                        result_count
                    };
                    let mut out = items.candidate(ItemRow(row), target);
                    let max = items.max_stack(&out);
                    if target > max {
                        items.edit(&mut out).set_count(max);
                    }
                    stack = out;
                }
            }
        }
        FunctionBody::SetPotion { id } => {
            items
                .edit(&mut stack)
                .set_potion_id(Some(id.as_str().to_owned()));
        }
        FunctionBody::SetRandomPotion { options } => {
            let mut list = match options {
                Some(set) => {
                    let node = gen_.holder_set(*set);
                    match &node.tag {
                        Some(tag) => items.tag_members(POTION_REGISTRY, tag).unwrap_or_default(),
                        None => node.ids.iter().map(|id| id.as_str().to_owned()).collect(),
                    }
                }
                None => items.registry_ids(POTION_REGISTRY).unwrap_or_default(),
            };
            if !list.is_empty() {
                let size = i32::try_from(list.len()).map_err(|_| {
                    LootError::Effect("set_random_potion: option list exceeds i32".into())
                })?;
                let pick = cx.stream.next_int_bound(size)?;
                let potion = list.swap_remove(pick as usize);
                items.edit(&mut stack).set_potion_id(Some(potion));
            }
        }
        FunctionBody::SetStewEffect { effects } => {
            if items.edit(&mut stack).item_id() == SUSPICIOUS_STEW && !effects.is_empty() {
                let size = i32::try_from(effects.len())
                    .map_err(|_| LootError::Effect("set_stew_effect: effects exceed i32".into()))?;
                let entry = &effects[cx.stream.next_int_bound(size)? as usize];
                let duration = eval_int(gen_, entry.duration, cx, visit)?;
                let instant = items
                    .effect_instantaneous(&entry.r#type)
                    .unwrap_or_else(|| {
                        matches!(
                            entry.r#type.as_str(),
                            "minecraft:saturation"
                                | "minecraft:instant_health"
                                | "minecraft:instant_damage"
                        )
                    });
                let ticks = if instant {
                    duration
                } else {
                    duration.wrapping_mul(20)
                };
                items
                    .edit(&mut stack)
                    .push_stew_effect(entry.r#type.as_str().to_owned(), ticks);
            }
        }
        FunctionBody::SetOminousBottleAmplifier { amplifier } => {
            let value = eval_int(gen_, *amplifier, cx, visit)?.clamp(0, 4);
            items.edit(&mut stack).set_ominous_amplifier(Some(value));
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. }
        | FunctionBody::SetCustomData { .. }
        | FunctionBody::SetComponents { .. }
        | FunctionBody::EnchantedCountIncrease { .. }
        | FunctionBody::SetAttributes { .. }
        | FunctionBody::SetName { .. }
        | FunctionBody::ExplorationMap { .. }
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
        | FunctionBody::SetRandomDyes { .. }
        | FunctionBody::SetInstrument { .. }
        | FunctionBody::Sequence { .. }
        | FunctionBody::CopyComponents { .. }
        | FunctionBody::SetFireworks { .. }
        | FunctionBody::SetFireworkExplosion { .. }
        | FunctionBody::SetBookCover { .. }
        | FunctionBody::SetWrittenBookPages { .. }
        | FunctionBody::SetWritableBookPages { .. }
        | FunctionBody::ToggleTooltips { .. }
        | FunctionBody::SetCustomModelData { .. }
        | FunctionBody::Discard
        | FunctionBody::Registered(_) => {
            return Err(LootError::Effect(format!(
                "function {:?} was routed to the item module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
