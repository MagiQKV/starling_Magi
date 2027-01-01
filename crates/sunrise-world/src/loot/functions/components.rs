//! Component-patch loot functions: `set_components`, `set_custom_data`, `copy_custom_data`, `copy_components`, `copy_state`, `set_attributes`, `set_instrument`, `set_custom_model_data`.
#![deny(clippy::wildcard_enum_match_arm)]
use super::super::access::{
    LootCx, LootEntityFacts, LootError, LootFacts, LootItems, LootLevelReads,
};
use super::super::bind::LootGeneration;
use super::super::kinds::{ContextArg, EntityTarget, MergeStrategy};
use super::super::nbt_predicate_tag;
use super::super::providers::{eval_float, eval_int};
use super::super::schema::{CopyOperation, FunctionBody};
use super::super::tree::{ComponentEdit, ListOp, NbtProvider};
use super::super::visit::VisitStack;
use super::super::{LootStackAccess, LootStackEditAccess};
use crate::nbt_path::{NbtPath, merge_compound};
use serde_json::Value;
use sunrise_core::identifier::Identifier;
use sunrise_core::nbt::{Compound, Tag};

const CUSTOM_DATA: &str = "minecraft:custom_data";
const BLOCK_STATE: &str = "minecraft:block_state";
const ATTRIBUTE_MODIFIERS: &str = "minecraft:attribute_modifiers";
const CUSTOM_MODEL_DATA: &str = "minecraft:custom_model_data";
const INSTRUMENT: &str = "minecraft:instrument";

/// What the candidate's ordered component patch says about one component.
pub(super) enum Patched<'a> {
    Untouched,
    Removed,
    Set(&'a Tag),
}

/// The latest patch entry for `id`, where `!id` and a `None` value both remove it.
pub(super) fn patched<'a>(view: &'a dyn LootStackAccess, id: &str) -> Patched<'a> {
    for (key, value) in view.components().iter().rev() {
        if key == id {
            return value.as_ref().map_or(Patched::Removed, Patched::Set);
        }
        if key.strip_prefix('!') == Some(id) {
            return Patched::Removed;
        }
    }
    Patched::Untouched
}

pub(super) fn existing_compound(view: &dyn LootStackAccess, id: &str) -> Compound {
    if let Patched::Set(Tag::Compound(compound)) = patched(view, id) {
        compound.clone()
    } else {
        Compound::new()
    }
}

pub(super) fn existing_list(view: &dyn LootStackAccess, id: &str) -> Vec<Tag> {
    if let Patched::Set(Tag::List(list)) = patched(view, id) {
        list.clone()
    } else {
        Vec::new()
    }
}

/// Drops every patch entry for `id`, set or removed.
pub(super) fn clear_patch(edit: &mut dyn LootStackEditAccess, id: &str) {
    edit.retain_components(&mut |key, _| key != id && key.strip_prefix('!') != Some(id));
}

/// Drops the name entry a name function stored under the component's id.
fn drop_name(edit: &mut dyn LootStackEditAccess, id: &str) {
    if edit.as_view().names().iter().any(|(name, _)| name == id) {
        let kept = edit
            .as_view()
            .names()
            .iter()
            .filter(|(name, _)| name != id)
            .cloned()
            .collect();
        edit.set_names_values(kept);
    }
}

/// Sets (`Some`) or removes (`None`) a component; a name function's entry for the same id is superseded.
pub(super) fn put_component(edit: &mut dyn LootStackEditAccess, id: &str, value: Option<Tag>) {
    clear_patch(edit, id);
    drop_name(edit, id);
    edit.push_component(id.to_owned(), value);
}

/// Removes a component from the item as vanilla's `!id` patch entry does.
fn remove_component(edit: &mut dyn LootStackEditAccess, id: &str) {
    clear_patch(edit, id);
    drop_name(edit, id);
    edit.push_component(format!("!{id}"), Some(Tag::Compound(Compound::new())));
}

pub(super) fn json_tag(what: &str, value: &Value) -> Result<Tag, LootError> {
    sunrise_core::json_nbt::json_to_tag(value)
        .map_err(|error| LootError::Effect(format!("{what}: {error}")))
}

fn index(value: i32) -> usize {
    usize::try_from(value).unwrap_or(0)
}

/// `ListOperation.apply`: an offset past the end or a result over `max` keeps the original list.
pub(super) fn list_op<T>(
    operation: ListOp,
    original: Vec<T>,
    replacement: Vec<T>,
    max: usize,
) -> Vec<T> {
    let size = original.len();
    match operation {
        ListOp::ReplaceAll => replacement,
        ListOp::Append => {
            if size.saturating_add(replacement.len()) > max {
                return original;
            }
            let mut out = original;
            out.extend(replacement);
            out
        }
        ListOp::Insert { offset } => {
            let offset = index(offset);
            if offset > size || size.saturating_add(replacement.len()) > max {
                return original;
            }
            let mut out = original;
            let tail = out.split_off(offset);
            out.extend(replacement);
            out.extend(tail);
            out
        }
        ListOp::ReplaceSection {
            offset,
            size: section,
        } => {
            let offset = index(offset);
            if offset > size {
                return original;
            }
            let resume = offset.saturating_add(section.map_or(replacement.len(), index));
            let tail_len = size.saturating_sub(resume);
            if offset
                .saturating_add(replacement.len())
                .saturating_add(tail_len)
                > max
            {
                return original;
            }
            let mut out = original;
            let tail = if resume < size {
                out.split_off(resume)
            } else {
                Vec::new()
            };
            out.truncate(offset);
            out.extend(replacement);
            out.extend(tail);
            out
        }
    }
}

/// The entity a `LootContext.EntityTarget` names, when the roll was given one.
pub(super) fn target_entity<'a>(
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

/// The entity a `LootContextArg` names; block entity, tool and container are not entities.
pub(super) fn arg_entity<'a>(
    facts: &LootFacts<'a>,
    arg: ContextArg,
) -> Option<LootEntityFacts<'a>> {
    match arg {
        ContextArg::This => target_entity(facts, EntityTarget::This),
        ContextArg::Attacker => target_entity(facts, EntityTarget::Attacker),
        ContextArg::DirectAttacker => target_entity(facts, EntityTarget::DirectAttacker),
        ContextArg::AttackingPlayer => target_entity(facts, EntityTarget::AttackingPlayer),
        ContextArg::TargetEntity => target_entity(facts, EntityTarget::TargetEntity),
        ContextArg::InteractingEntity => target_entity(facts, EntityTarget::InteractingEntity),
        ContextArg::BlockEntity | ContextArg::Tool | ContextArg::Container => None,
    }
}

/// Effective `CUSTOM_DATA` for a stack: the patch's compound, nothing once removed, else the item prototype's.
fn effective_custom_data<I: LootItems>(
    items: &I,
    view: &dyn LootStackAccess,
) -> Result<Option<Compound>, LootError> {
    let owned = |tag: &Tag| {
        crate::custom_data::borrow(tag)
            .map(|data| Some(data.into_owned()))
            .map_err(LootError::Effect)
    };
    match patched(view, CUSTOM_DATA) {
        Patched::Set(tag) => owned(tag),
        Patched::Removed => Ok(None),
        Patched::Untouched => match items.stack_components(view)?.get_str(CUSTOM_DATA) {
            Some(tag) => owned(tag),
            None => Ok(None),
        },
    }
}

fn context_nbt<'a>(facts: &LootFacts<'a>, arg: ContextArg) -> Option<&'a Compound> {
    match arg {
        ContextArg::BlockEntity => facts
            .block
            .and_then(|block| block.entity)
            .map(|entity| entity.compound()),
        ContextArg::Tool | ContextArg::Container => None,
        ContextArg::This
        | ContextArg::Attacker
        | ContextArg::DirectAttacker
        | ContextArg::AttackingPlayer
        | ContextArg::TargetEntity
        | ContextArg::InteractingEntity => arg_entity(facts, arg)
            .and_then(|entity| entity.lazy.nbt())
            .map(|nbt| nbt.compound()),
    }
}

fn parse_path(text: &str) -> Result<NbtPath, LootError> {
    NbtPath::parse(text)
        .map_err(|_| LootError::Effect(format!("copy_custom_data: invalid nbt path {text}")))
}

/// `CopyCustomDataFunction`: each operation reads the source and edits one lazily copied custom-data compound.
fn copy_custom_data<I: LootItems>(
    source: &NbtProvider,
    operations: &[CopyOperation],
    stack: &mut I::Candidate,
    items: &I,
    facts: &LootFacts<'_>,
    reads: &dyn LootLevelReads,
) -> Result<(), LootError> {
    let root = match source {
        NbtProvider::Context(arg) => match context_nbt(facts, *arg) {
            Some(nbt) => Tag::Compound(nbt.clone()),
            None => return Ok(()),
        },
        NbtProvider::Storage(id) => Tag::Compound(
            reads
                .storage(id)
                .map_or_else(Compound::new, |storage| storage.compound().clone()),
        ),
    };
    let parsed = operations
        .iter()
        .map(|operation| -> Result<_, LootError> {
            Ok((
                parse_path(&operation.source.0)?,
                parse_path(&operation.target.0)?,
                operation.op,
            ))
        })
        .collect::<Result<Vec<_>, LootError>>()?;
    let edit = items.edit(stack);
    let original = effective_custom_data(items, edit.as_view())?;
    let mut edited: Option<Tag> = None;
    for (from, to, strategy) in &parsed {
        let Ok(values) = from.get(&root) else {
            continue;
        };
        let Some(last) = values.last() else {
            continue;
        };
        if matches!(strategy, MergeStrategy::Append | MergeStrategy::Merge)
            && to.check_depth(&values).is_err()
        {
            continue;
        }
        let target =
            edited.get_or_insert_with(|| Tag::Compound(original.clone().unwrap_or_default()));
        match strategy {
            MergeStrategy::Replace => {
                let _ = to.set(target, last);
            }
            MergeStrategy::Append => {
                let _ = to.get_or_create(target, &|| Tag::List(Vec::new()), &mut |target| {
                    if let Tag::List(list) = target {
                        list.extend(values.iter().cloned());
                    }
                });
            }
            MergeStrategy::Merge => {
                let _ =
                    to.get_or_create(target, &|| Tag::Compound(Compound::new()), &mut |target| {
                        if let Tag::Compound(compound) = target {
                            for value in &values {
                                if let Tag::Compound(source) = value {
                                    merge_compound(compound, source);
                                }
                            }
                        }
                    });
            }
        }
    }
    let Some(Tag::Compound(edited)) = edited else {
        return Ok(());
    };
    let changed = original
        .as_ref()
        .map_or(!edited.is_empty(), |before| *before != edited);
    if changed {
        let value = (!edited.is_empty()).then_some(Tag::Compound(edited));
        put_component(edit, CUSTOM_DATA, value);
    }
    Ok(())
}

/// An entity's component getter: `custom_data` (always present) then `custom_name`, as `Entity.get` answers.
fn entity_components(entity: &LootEntityFacts<'_>) -> Result<Vec<(String, Tag)>, LootError> {
    let nbt = entity.lazy.nbt().map(|nbt| nbt.compound());
    let custom_data = match nbt.and_then(|nbt| nbt.get_str("data")) {
        Some(saved) => crate::custom_data::borrow(saved)
            .map_err(LootError::Effect)?
            .into_owned(),
        None => Compound::new(),
    };
    let mut components = vec![(CUSTOM_DATA.to_owned(), Tag::Compound(custom_data))];
    if let Some(name) = nbt.and_then(|nbt| nbt.get_str("CustomName")) {
        components.push(("minecraft:custom_name".to_owned(), name.clone()));
    }
    Ok(components)
}

fn component_entries(map: &Compound) -> Vec<(String, Tag)> {
    map.iter()
        .map(|(key, value)| (key.to_string_lossy(), value.clone()))
        .collect()
}

/// `CopyComponentsFunction`: include is read in its own order, exclude always wins.
fn copy_components<I: LootItems>(
    source: ContextArg,
    include: Option<&[Identifier]>,
    exclude: Option<&[Identifier]>,
    stack: &mut I::Candidate,
    items: &I,
    facts: &LootFacts<'_>,
) -> Result<(), LootError> {
    let available = match source {
        ContextArg::This
        | ContextArg::Attacker
        | ContextArg::DirectAttacker
        | ContextArg::AttackingPlayer
        | ContextArg::TargetEntity
        | ContextArg::InteractingEntity => match arg_entity(facts, source) {
            Some(entity) => entity_components(&entity)?,
            None => return Ok(()),
        },
        ContextArg::Tool => match facts.tool {
            Some(tool) => component_entries(&items.tool_components(tool, facts.tool_extra)?),
            None => return Ok(()),
        },
        ContextArg::BlockEntity => match facts.block.and_then(|block| block.entity) {
            Some(entity) => entity.components().map_or_else(Vec::new, component_entries),
            None => return Ok(()),
        },
        ContextArg::Container => return Ok(()),
    };
    let selected: Vec<&(String, Tag)> = match include {
        Some(wanted) => wanted
            .iter()
            .filter_map(|id| available.iter().find(|(name, _)| name == id.as_str()))
            .collect(),
        None => available.iter().collect(),
    };
    let edit = items.edit(stack);
    for (id, value) in selected {
        let excluded = exclude.is_some_and(|list| list.iter().any(|name| name.as_str() == id));
        if !excluded {
            put_component(edit, id, Some(value.clone()));
        }
    }
    Ok(())
}

/// `ItemAttributeModifiers` entries from either of the component's two encodings.
fn attribute_entries(view: &dyn LootStackAccess) -> Vec<Tag> {
    match patched(view, ATTRIBUTE_MODIFIERS) {
        Patched::Set(Tag::List(list)) => list.clone(),
        Patched::Set(Tag::Compound(compound)) => {
            if let Some(Tag::List(list)) = compound.get_str("modifiers") {
                list.clone()
            } else {
                Vec::new()
            }
        }
        Patched::Set(_) | Patched::Removed | Patched::Untouched => Vec::new(),
    }
}

/// The slot groups of a modifier: `compactListCodec` takes a bare name or a list of names.
fn slot_names(slot: &Value) -> Result<Vec<&str>, LootError> {
    let bad =
        || LootError::Effect("set_attributes: `slot` is not a slot group or a list of them".into());
    match slot {
        Value::String(name) => Ok(vec![name.as_str()]),
        Value::Array(list) => list
            .iter()
            .map(|name| name.as_str().ok_or_else(bad))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => Err(bad()),
    }
}

/// A `CustomModelData` list as stored: floats and colours normalised, flags and strings as written.
fn model_list(content: &Compound, key: &str) -> Vec<Tag> {
    let Some(Tag::List(values)) = content.get_str(key) else {
        return Vec::new();
    };
    values
        .iter()
        .map(|value| {
            let number = match value {
                Tag::Byte(v) => Some(f64::from(*v)),
                Tag::Short(v) => Some(f64::from(*v)),
                Tag::Int(v) => Some(f64::from(*v)),
                Tag::Long(v) => Some(*v as f64),
                Tag::Float(v) => Some(f64::from(f32::from_bits(*v))),
                Tag::Double(v) => Some(f64::from_bits(*v)),
                Tag::End
                | Tag::ByteArray(_)
                | Tag::String(_)
                | Tag::List(_)
                | Tag::Compound(_)
                | Tag::IntArray(_)
                | Tag::LongArray(_) => None,
            };
            match (key, number) {
                ("floats", Some(v)) => Tag::Float((v as f32).to_bits()),
                ("colors", Some(v)) => Tag::Int(v as i32),
                _ => value.clone(),
            }
        })
        .collect()
}

pub(super) fn apply<I: LootItems>(
    gen_: &LootGeneration,
    body: &FunctionBody,
    mut stack: I::Candidate,
    cx: &mut LootCx<'_, '_, I>,
    visit: &mut VisitStack,
) -> Result<I::Candidate, LootError> {
    let items = cx.ops.items;
    let facts = cx.ops.facts;
    match body {
        FunctionBody::SetComponents { components } => {
            let edit = items.edit(&mut stack);
            for (id, change) in components.iter() {
                let id = id.as_str();
                let tag = match change {
                    ComponentEdit::Remove => {
                        remove_component(edit, id);
                        continue;
                    }
                    ComponentEdit::Mod(tag) => Some(tag.clone()),
                    ComponentEdit::Vanilla(Value::Null) => None,
                    ComponentEdit::Vanilla(value) => {
                        let decoded = if id == CUSTOM_DATA && value.is_string() {
                            nbt_predicate_tag(value).ok_or_else(|| {
                                LootError::Effect("set_components: custom_data is not SNBT".into())
                            })?
                        } else {
                            json_tag("set_components", value)?
                        };
                        if !edit.accepts_component(id, &decoded) {
                            return Err(LootError::Effect(format!(
                                "set_components: {id} refuses this value shape"
                            )));
                        }
                        Some(decoded)
                    }
                };
                put_component(edit, id, tag);
            }
        }
        FunctionBody::SetCustomData { tag } => {
            let encoded = nbt_predicate_tag(tag)
                .ok_or_else(|| LootError::Effect("set_custom_data: `tag` is not NBT".into()))?;
            let patch = crate::custom_data::borrow(&encoded).map_err(LootError::Effect)?;
            let edit = items.edit(&mut stack);
            let mut data = effective_custom_data(items, edit.as_view())?.unwrap_or_default();
            merge_compound(&mut data, &patch);
            put_component(
                edit,
                CUSTOM_DATA,
                (!data.is_empty()).then_some(Tag::Compound(data)),
            );
        }
        FunctionBody::CopyCustomData { source, ops } => {
            copy_custom_data(source, ops, &mut stack, items, facts, cx.ops.reads)?;
        }
        FunctionBody::CopyComponents {
            source,
            include,
            exclude,
        } => {
            copy_components(
                *source,
                include.as_deref(),
                exclude.as_deref(),
                &mut stack,
                items,
                facts,
            )?;
        }
        FunctionBody::CopyState { properties, .. } => {
            if let Some(state) = facts.block {
                let edit = items.edit(&mut stack);
                let mut content = existing_compound(edit.as_view(), BLOCK_STATE);
                for name in properties.iter() {
                    if let Some(&(_, value)) = state
                        .properties
                        .iter()
                        .find(|(property, _)| *property == &**name)
                    {
                        content.insert((&**name).into(), Tag::String(value.into()));
                    }
                }
                put_component(edit, BLOCK_STATE, Some(Tag::Compound(content)));
            }
        }
        FunctionBody::SetAttributes { modifiers, replace } => {
            let mut entries = if *replace {
                Vec::new()
            } else {
                attribute_entries(items.edit(&mut stack).as_view())
            };
            for modifier in modifiers.iter() {
                let slots = slot_names(&modifier.slot)?;
                let size = i32::try_from(slots.len()).map_err(|_| {
                    LootError::Effect("set_attributes: slot list exceeds i32".into())
                })?;
                let pick = index(cx.stream.next_int_bound(size)?);
                let slot = slots.get(pick).copied().ok_or_else(|| {
                    LootError::Effect("set_attributes: slot pick out of range".into())
                })?;
                let amount = eval_float(gen_, modifier.amount, cx, visit)?;
                let mut entry = Compound::new();
                entry.insert(
                    "type".into(),
                    Tag::String(modifier.attribute.as_str().into()),
                );
                entry.insert("id".into(), Tag::String(modifier.id.as_str().into()));
                entry.insert("amount".into(), Tag::Double(f64::from(amount).to_bits()));
                entry.insert(
                    "operation".into(),
                    Tag::String(modifier.operation.id().into()),
                );
                entry.insert("slot".into(), Tag::String(slot.into()));
                entries.push(Tag::Compound(entry));
            }
            let mut content = Compound::new();
            content.insert("modifiers".into(), Tag::List(entries));
            put_component(
                items.edit(&mut stack),
                ATTRIBUTE_MODIFIERS,
                Some(Tag::Compound(content)),
            );
        }
        FunctionBody::SetInstrument { options } => {
            let node = gen_.holder_set(*options);
            let candidates = match &node.tag {
                Some(tag) => items
                    .tag_members("minecraft:instrument", tag)
                    .unwrap_or_default(),
                None => node.ids.iter().map(|id| id.as_str().to_owned()).collect(),
            };
            if !candidates.is_empty() {
                let size = i32::try_from(candidates.len()).map_err(|_| {
                    LootError::Effect("set_instrument: option list exceeds i32".into())
                })?;
                let pick = index(cx.stream.next_int_bound(size)?);
                let instrument = candidates
                    .get(pick)
                    .ok_or_else(|| LootError::Effect("set_instrument: pick out of range".into()))?;
                put_component(
                    items.edit(&mut stack),
                    INSTRUMENT,
                    Some(Tag::String(instrument.as_str().into())),
                );
            }
        }
        FunctionBody::SetCustomModelData {
            floats,
            flags,
            strings,
            colors,
        } => {
            let mut content =
                existing_compound(items.edit(&mut stack).as_view(), CUSTOM_MODEL_DATA);
            if let Some(op) = floats {
                let mut values = Vec::with_capacity(op.values.len());
                for provider in op.values.iter() {
                    let value = eval_float(gen_, *provider, cx, visit)?;
                    values.push(Tag::Float(value.to_bits()));
                }
                let current = model_list(&content, "floats");
                content.insert(
                    "floats".into(),
                    Tag::List(list_op(op.operation, current, values, usize::MAX)),
                );
            }
            if let Some(op) = flags {
                let values = op
                    .values
                    .iter()
                    .map(|flag| Tag::Byte(i8::from(*flag)))
                    .collect();
                let current = model_list(&content, "flags");
                content.insert(
                    "flags".into(),
                    Tag::List(list_op(op.operation, current, values, usize::MAX)),
                );
            }
            if let Some(op) = strings {
                let values = op
                    .values
                    .iter()
                    .map(|text| Tag::String((&**text).into()))
                    .collect();
                let current = model_list(&content, "strings");
                content.insert(
                    "strings".into(),
                    Tag::List(list_op(op.operation, current, values, usize::MAX)),
                );
            }
            if let Some(op) = colors {
                let mut values = Vec::with_capacity(op.values.len());
                for provider in op.values.iter() {
                    values.push(Tag::Int(eval_int(gen_, *provider, cx, visit)?));
                }
                let current = model_list(&content, "colors");
                content.insert(
                    "colors".into(),
                    Tag::List(list_op(op.operation, current, values, usize::MAX)),
                );
            }
            put_component(
                items.edit(&mut stack),
                CUSTOM_MODEL_DATA,
                Some(Tag::Compound(content)),
            );
        }
        FunctionBody::SetCount { .. }
        | FunctionBody::SetItem { .. }
        | FunctionBody::EnchantWithLevels { .. }
        | FunctionBody::EnchantRandomly { .. }
        | FunctionBody::SetEnchantments { .. }
        | FunctionBody::FurnaceSmelt { .. }
        | FunctionBody::EnchantedCountIncrease { .. }
        | FunctionBody::SetDamage { .. }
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
        | FunctionBody::SetBannerPattern { .. }
        | FunctionBody::SetPotion { .. }
        | FunctionBody::SetRandomDyes { .. }
        | FunctionBody::SetRandomPotion { .. }
        | FunctionBody::Sequence { .. }
        | FunctionBody::SetFireworks { .. }
        | FunctionBody::SetFireworkExplosion { .. }
        | FunctionBody::SetBookCover { .. }
        | FunctionBody::SetWrittenBookPages { .. }
        | FunctionBody::SetWritableBookPages { .. }
        | FunctionBody::ToggleTooltips { .. }
        | FunctionBody::SetOminousBottleAmplifier { .. }
        | FunctionBody::Discard
        | FunctionBody::Registered(_) => {
            return Err(LootError::Effect(format!(
                "function {:?} was routed to the components module",
                body.kind()
            )));
        }
    }
    Ok(stack)
}
