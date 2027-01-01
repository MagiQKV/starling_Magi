//! Container loot functions: `set_contents`, `modify_contents`, `set_loot_table`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::access::{LootError, LootItems, LootSession};
use super::super::bind::LootGeneration;
use super::super::eval;
use super::super::pool::stack_is_empty;
use super::super::schema::FunctionBody;
use super::super::visit::VisitStack;
use super::components::put_component;
use sunrise_core::nbt::{Compound, Tag};

const CONTAINER_LOOT: &str = "minecraft:container_loot";

pub(super) fn apply<'i, I: LootItems + 'i, S: LootSession<'i, I>>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    session: &mut S,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = session.items();
    match body {
        FunctionBody::SetContents { component, entries } => {
            if stack_is_empty(items.edit(&mut stack).as_view()) {
                return Ok(stack);
            }
            let mut raw = Vec::new();
            for &entry in entries.iter() {
                eval::expand_entry_in(gen_, entry, session, visit, &mut raw)?;
            }
            let contents = eval::split_candidates(raw, items);
            items.set_contents(&mut stack, *component, contents)?;
        }
        FunctionBody::ModifyContents {
            component,
            modifier,
        } => {
            if stack_is_empty(items.edit(&mut stack).as_view()) {
                return Ok(stack);
            }
            items.modify_contents(&mut stack, *component, &mut |inner| {
                eval::apply_function_in(gen_, *modifier, inner, session, visit)
            })?;
        }
        FunctionBody::SetLootTable {
            loot_table_id,
            seed,
        } => {
            let edit = items.edit(&mut stack);
            if stack_is_empty(edit.as_view()) {
                return Ok(stack);
            }
            let mut loot = Compound::new();
            loot.insert(
                "loot_table".into(),
                Tag::String(loot_table_id.as_str().into()),
            );
            if *seed != 0 {
                loot.insert("seed".into(), Tag::Long(*seed));
            }
            put_component(edit, CONTAINER_LOOT, Some(Tag::Compound(loot)));
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::SetItem { .. }
        | FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. }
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
        | FunctionBody::Filtered { .. }
        | FunctionBody::LimitCount { .. }
        | FunctionBody::ApplyBonus { .. }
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
                "function {:?} was routed to the contents module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
