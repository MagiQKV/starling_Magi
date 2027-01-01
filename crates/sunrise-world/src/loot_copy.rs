//! Shared loot source snapshots and copy-function evaluation.
#[path = "loot_copy/custom_data.rs"]
mod custom_data;
pub use custom_data::{NbtSource, copy_custom_data};

/// Command-storage namespaces and their named compounds, retained by copy-on-write snapshots.
pub type StorageData = std::collections::BTreeMap<String, std::collections::BTreeMap<String, Tag>>;
use serde_json::Value;
use std::borrow::Cow;
use std::sync::Arc;
use sunrise_core::nbt::{Compound, Tag};

/// Source captured before a block entity is removed. Copy policy belongs to the table.
#[derive(Clone, Debug)]
pub struct BlockSource {
    pub nbt: Tag,
    pub components: Compound,
}

impl super::LootData {
    pub(in crate::loot) fn refresh_copy_requirements(&mut self) {
        self.copies_entity_nbt = self
            .tables
            .ids()
            .map(|id| &self.tables[id])
            .chain(self.modifiers.values())
            .any(may_read_entity_nbt);
    }
}

/// Cold, conservative metadata: ordinary tables need no entity serialization.
fn may_read_entity_nbt(value: &Value) -> bool {
    let kind = value["type"]
        .as_str()
        .map(|kind| kind.strip_prefix("minecraft:").unwrap_or(kind));
    let reads_entity = match kind {
        Some("copy_components") => {
            !matches!(value["source"].as_str(), Some("block_entity" | "tool"))
        }
        Some("copy_custom_data") => {
            let source = &value["source"];
            source.as_str() != Some("block_entity")
                && !matches!(
                    source["type"].as_str(),
                    Some("storage" | "minecraft:storage")
                )
                && !(matches!(
                    source["type"].as_str(),
                    Some("context" | "minecraft:context")
                ) && source["target"].as_str() == Some("block_entity"))
        }
        _ => false,
    };
    reads_entity
        || match value {
            Value::Object(object) => object.values().any(may_read_entity_nbt),
            Value::Array(array) => array.iter().any(may_read_entity_nbt),
            _ => false,
        }
}

/// Copy only values the source has; include and exclude intersect, exclusion wins.
pub fn copy_components<'a>(
    function: &Value,
    source: impl FnOnce(&str) -> Option<Cow<'a, Compound>>,
    mut apply: impl FnMut(String, &Tag),
) {
    let filter = |field| -> Option<
        Option<sunrise_core::fast_hash::FxHashSet<sunrise_core::nbt::JavaString>>,
    > {
        // LOOKUP
        let Some(value) = function.get(field) else {
            return Some(None);
        };
        value
            .as_array()?
            .iter()
            .map(|value| {
                let id = sunrise_core::identifier::Identifier::parse(value.as_str()?).ok()?;
                Some(id.to_string().as_str().into())
            })
            .collect::<Option<_>>()
            .map(Some)
    };
    let (Some(includes), Some(excludes)) = (filter("include"), filter("exclude")) else {
        return;
    };
    let Some(source) = function["source"].as_str().and_then(source) else {
        return;
    };
    for (id, value) in source.iter() {
        if includes.as_ref().is_some_and(|list| !list.contains(id))
            || excludes.as_ref().is_some_and(|list| list.contains(id))
        {
            continue;
        }
        apply(id.to_string_lossy(), value);
    }
}

/// Preserve the exact loaded prototype, including native default-component changes.
pub fn component_defaults(
    defaults: &crate::item_defaults::ItemDefaults,
) -> Result<Arc<std::collections::HashMap<String, Compound>>, String> {
    defaults
        .entries()
        .iter()
        .map(|(id, value)| {
            let object = value
                .as_object()
                .ok_or_else(|| format!("{id}: component prototype is not an object"))?;
            Ok((
                id.clone(),
                sunrise_core::json_nbt::json_to_compound(object)
                    .map_err(|error| error.to_string())?,
            ))
        })
        .collect::<Result<_, String>>()
        .map(Arc::new)
}

impl super::LootData {
    pub fn component_defaults(&self) -> &Arc<std::collections::HashMap<String, Compound>> {
        &self.component_defaults
    }
}

/// Apply a saved component patch to its loaded prototype, including removals.
pub fn components_with_patch(prototype: Option<&Compound>, patch: Option<&Tag>) -> Compound {
    let mut components = prototype.cloned().unwrap_or_default();
    if let Some(Tag::Compound(patch)) = patch {
        for (id, value) in patch {
            let name = id.to_string_lossy();
            if let Some(base) = name.strip_prefix('!') {
                components.remove(&component_key(base));
            } else {
                components.insert(component_key(&name), value.clone());
            }
        }
    }
    components
}

/// `DataComponentPatch.CODEC` reads `damage` and `minecraft:damage` as one component.
fn component_key(id: &str) -> sunrise_core::java_string::JavaString {
    if id.contains(':') {
        id.into()
    } else {
        format!("minecraft:{id}").as_str().into()
    }
}

/// A stack's effective components: its item's prototype plus the ordered patch, where `None` removes.
pub fn stack_components(prototype: Option<&Compound>, patch: &[(String, Option<Tag>)]) -> Compound {
    let mut components = prototype.cloned().unwrap_or_default();
    for (id, value) in patch {
        match value {
            Some(value) => {
                components.insert(component_key(id), value.clone());
            }
            None => {
                components.remove(&component_key(id));
            }
        }
    }
    components
}
