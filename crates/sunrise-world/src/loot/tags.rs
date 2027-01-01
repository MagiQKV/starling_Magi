//! Engine-owned tag reads passed only while evaluating custom loot kinds.
use crate::tag_layers::TagLayers;
use std::collections::HashMap;
use std::{io, sync::Arc};
use sunrise_core::fast_hash::FxHashSet;
use sunrise_core::identifier::{Identifier, IdentifierError};

pub(super) type BoundTags = HashMap<String, HashMap<String, Vec<String>>>;

/// Typed names for one generation of bound item tags. The original spelling
/// lets enumeration reuse that generation's membership lookup without formatting.
#[derive(Clone)]
pub struct ItemTagNames(Arc<[(String, Result<Identifier, IdentifierError>)]>);

impl ItemTagNames {
    pub fn bind(tags: &super::RegistryTags) -> Self {
        Self(
            tags.keys()
                .map(|name| (name.clone(), Identifier::parse(name)))
                .collect(),
        )
    }

    /// Whether `other` is this same generation (one `bind`, and its clones), not only equal
    /// names: what a reader holding one knows the tags were not bound again by.
    pub fn same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Clone the matching names, or refuse the query if a matching name is invalid.
    pub fn matching(&self, mut matches: impl FnMut(&str) -> bool) -> Option<Vec<Identifier>> {
        self.0
            .iter()
            .filter(|(name, _)| matches(name))
            .map(|(_, id)| id.as_ref().ok().cloned())
            .collect()
    }
}

/// Authoritative tag reads without a game or registry borrow.
/// Registry names are vanilla directory names (`item`, `block`, `fluid`).
pub trait LootTags {
    /// Members of a loaded tag in its resolved order, or `None` if absent.
    fn members(&self, registry: &str, tag: &str) -> Option<Vec<String>>;
    /// The bound item tags, including empty tags, or `None` before the registry binds.
    fn item_tag_names(&self) -> Option<&ItemTagNames>;
    #[doc = "The names of every bound tag in `registry` (`item`, `block`, `fluid`) that contains `id`, excluding reserved engine-generated `sunrise:class/*` block tags (direct `contains` still supports them), or `None` if that registry's authoritative tags are unavailable or a matching tag name is not a valid identifier."]
    fn tags_containing(&self, _registry: &str, _id: &str) -> Option<Vec<Identifier>> {
        None
    }
    /// Whether one registry value belongs to a tag.
    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.members(registry, tag)
            .is_some_and(|members| members.iter().any(|member| member == id))
    }
    /// `DamageSource.is(TagKey)`: whether `damage_type` is in the bound damage type tag `tag`.
    /// An unbound tag is false; a damage type the bound registry lacks, or no bound damage
    /// type registry, answer None.
    fn damage_type_in_tag(&self, _damage_type: &str, _tag: &str) -> Option<bool> {
        None
    }
}

impl super::LootData {
    /// One registry's bound tags in their resolved order (`TagLoader.build`), if it was bound.
    pub fn registry_tags(&self, registry: &str) -> Option<&super::RegistryTags> {
        self.tags.get(registry)
    }
}

impl LootTags for super::LootData {
    fn members(&self, registry: &str, tag: &str) -> Option<Vec<String>> {
        self.tags.get(registry)?.get(tag).cloned()
    }

    fn item_tag_names(&self) -> Option<&ItemTagNames> {
        self.item_tag_names.as_ref()
    }

    fn tags_containing(&self, registry: &str, id: &str) -> Option<Vec<Identifier>> {
        let tags = self.tags.get(registry)?;
        tags.iter()
            .filter(|(name, members)| {
                !(registry == "block" && crate::level::classes::is_generated_tag(name))
                    && members.iter().any(|member| member == id)
            })
            .map(|(name, _)| Identifier::parse(name).ok())
            .collect()
    }

    fn contains(&self, registry: &str, tag: &str, id: &str) -> bool {
        self.tags
            .get(registry)
            .and_then(|tags| tags.get(tag))
            .is_some_and(|members| members.iter().any(|member| member == id))
    }
}

/// Unlike registry tags, cycles in a loot predicate or modifier tag are invalid.
pub(super) fn check_cycles(registry: &str, tags: &HashMap<String, TagLayers>) -> io::Result<()> {
    let mut active = FxHashSet::default(); // LOOKUP
    let mut done = FxHashSet::default(); // LOOKUP
    let mut pending = Vec::new();
    for name in tags.keys().map(String::as_str) {
        pending.push((name, false));
        while let Some((name, ready)) = pending.pop() {
            if ready {
                active.remove(name);
                done.insert(name);
            } else if !done.contains(name)
                && let Some(layers) = tags.get(name)
            {
                if !active.insert(name) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("tags/{registry} {name}: reference cycle"),
                    ));
                }
                pending.push((name, true));
                pending.extend(layers.tags().map(|tag| (tag, false)));
            }
        }
    }
    Ok(())
}
