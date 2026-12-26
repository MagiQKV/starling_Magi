//! The shared ItemStack.canBeHurtBy component rule.
use crate::items::ItemStack;

/// Pre-resolved membership of a single damage type (such as `minecraft:in_fire`) against
/// a synced `minecraft:damage_type` registry and its tags. Built once when synced registries
/// or tags arrive so hot render/lighting paths never scan the registry or all tag lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedDamageType {
    present: bool,
    /// Sorted canonical tag identifiers (`namespace:path`) that contain this damage type.
    tags: Box<[Box<str>]>,
}

impl ResolvedDamageType {
    /// Resolve `name` once against a synced `Dynamic` registry and tag map.
    /// Returns `None` when the server did not sync `minecraft:damage_type` so callers fall back
    /// to the local damage catalog.
    pub fn from_synced(synced: &sunrise_protocol::registry::Dynamic, name: &str) -> Option<Self> {
        let entries = synced.registries.get("minecraft:damage_type")?;
        let Some(id) = entries.iter().position(|(k, _)| k == name) else {
            return Some(Self {
                present: false,
                tags: Box::new([]),
            });
        };
        let id = id as i32;
        let mut tags: Vec<Box<str>> = synced
            .tags
            .get("minecraft:damage_type")
            .into_iter()
            .flatten()
            .filter(|(_, members)| members.contains(&id))
            .map(|(tag_id, _)| tag_id.clone().into_boxed_str())
            .collect();
        tags.sort();
        Some(Self {
            present: true,
            tags: tags.into_boxed_slice(),
        })
    }
}

/// Borrow defaults and the preserved NBT patch instead of materializing a render stack.
pub fn stack_can_be_hurt_by(
    default: Option<&serde_json::Value>,
    catalog: &sunrise_world::damage_source::Catalog,
    stack: &ItemStack,
    name: &str,
) -> Option<bool> {
    stack_can_be_hurt_by_with_synced(default, catalog, None, stack, name)
}

/// [`stack_can_be_hurt_by`] using pre-resolved synced damage-type membership (zero allocations
/// and no per-call registry or full-tag-table scans).
pub fn stack_can_be_hurt_by_resolved(
    default: Option<&serde_json::Value>,
    resolved: &ResolvedDamageType,
    stack: &ItemStack,
    name: &str,
) -> Option<bool> {
    if !resolved.present {
        return None;
    }
    eval_damage_resistance(
        default,
        stack,
        name,
        |units| {
            resolved
                .tags
                .iter()
                .any(|tag_id| utf16_id_eq(units, tag_id))
        },
        |id| {
            if id.contains(':') {
                resolved
                    .tags
                    .binary_search_by(|tag_id| tag_id.as_ref().cmp(id))
                    .is_ok()
            } else {
                resolved.tags.iter().any(|tag_id| str_id_eq(id, tag_id))
            }
        },
    )
}

/// [`stack_can_be_hurt_by`] using the connected client's synced `minecraft:damage_type`
/// registry and tags when present, falling back to `catalog` otherwise. Allocates nothing
/// on the hot path.
pub fn stack_can_be_hurt_by_with_synced(
    default: Option<&serde_json::Value>,
    catalog: &sunrise_world::damage_source::Catalog,
    synced: Option<&sunrise_protocol::registry::Dynamic>,
    stack: &ItemStack,
    name: &str,
) -> Option<bool> {
    enum DamageLookup<'a> {
        Synced(Option<&'a std::collections::HashMap<String, Vec<i32>>>, i32),
        Local(sunrise_world::damage_source::DamageTypeId),
    }
    let damage = if let Some((d, entries)) = synced.and_then(|d| {
        d.registries
            .get("minecraft:damage_type")
            .map(|entries| (d, entries))
    }) {
        let id = entries.iter().position(|(k, _)| k == name)? as i32;
        DamageLookup::Synced(d.tags.get("minecraft:damage_type"), id)
    } else {
        DamageLookup::Local(catalog.id(name)?)
    };
    eval_damage_resistance(
        default,
        stack,
        name,
        |units| match damage {
            DamageLookup::Synced(tags, id) => tags.is_some_and(|tags| {
                tags.iter()
                    .any(|(tag_id, members)| utf16_id_eq(units, tag_id) && members.contains(&id))
            }),
            DamageLookup::Local(id) => catalog
                .tags()
                .any(|tag_id| utf16_id_eq(units, tag_id) && catalog.in_tag(id, tag_id)),
        },
        |id| match damage {
            DamageLookup::Synced(tags, damage_id) => tags.is_some_and(|tags| {
                if id.contains(':') {
                    tags.get(id)
                        .is_some_and(|members| members.contains(&damage_id))
                } else {
                    tags.iter().any(|(tag_id, members)| {
                        str_id_eq(id, tag_id) && members.contains(&damage_id)
                    })
                }
            }),
            DamageLookup::Local(damage_id) => {
                if id.contains(':') {
                    catalog.in_tag(damage_id, id)
                } else {
                    catalog
                        .tags()
                        .any(|tag_id| str_id_eq(id, tag_id) && catalog.in_tag(damage_id, tag_id))
                }
            }
        },
    )
}

#[inline]
fn utf16_id_eq(units: &[u16], candidate: &str) -> bool {
    if units.contains(&(b':' as u16)) {
        units.iter().copied().eq(candidate.encode_utf16())
    } else {
        candidate
            .strip_prefix("minecraft:")
            .is_some_and(|path| units.iter().copied().eq(path.encode_utf16()))
    }
}

#[inline]
fn str_id_eq(id: &str, candidate: &str) -> bool {
    candidate == id || (!id.contains(':') && candidate.strip_prefix("minecraft:") == Some(id))
}

fn eval_damage_resistance(
    default: Option<&serde_json::Value>,
    stack: &ItemStack,
    name: &str,
    match_utf16_tag: impl Fn(&[u16]) -> bool,
    match_str_tag: impl Fn(&str) -> bool,
) -> Option<bool> {
    use sunrise_core::nbt::Tag;
    // Identifiers are ASCII. Compare UTF-16 patch strings directly, including
    // the implicit minecraft namespace, without allocating a conversion.
    let matches = |units: &[u16]| {
        let tag = units.first() == Some(&(b'#' as u16));
        let units = if tag { &units[1..] } else { units };
        let units = units.strip_prefix(&[b':' as u16]).unwrap_or(units);
        if tag {
            match_utf16_tag(units)
        } else {
            utf16_id_eq(units, name)
        }
    };
    if let Some(data) = stack.data() {
        if data
            .preserved_components()
            .iter()
            .any(|(key, _)| key == "!minecraft:damage_resistant")
        {
            return Some(true);
        }
        if let Some((_, component)) = data
            .preserved_components()
            .iter()
            .find(|(key, _)| key == "minecraft:damage_resistant")
        {
            let types = match component {
                Tag::Compound(fields) => fields
                    .iter()
                    .find(|(key, _)| key.0.iter().copied().eq("types".encode_utf16()))
                    .map(|(_, value)| value),
                _ => None,
            };
            let resistant = match types {
                Some(Tag::String(id)) => matches(&id.0),
                Some(Tag::List(ids)) => ids
                    .iter()
                    .any(|id| matches!(id, Tag::String(id) if matches(&id.0))),
                _ => false,
            };
            return Some(!resistant);
        }
    }
    let types = default.and_then(|component| component.get("types"));
    let matches_json = |id: &str| {
        let (tag, id) = id.strip_prefix('#').map_or((false, id), |id| (true, id));
        let id = id.strip_prefix(':').unwrap_or(id);
        if tag {
            match_str_tag(id)
        } else {
            str_id_eq(id, name)
        }
    };
    Some(!types.is_some_and(|types| {
        types.as_str().is_some_and(matches_json)
            || types.as_array().is_some_and(|ids| {
                ids.iter()
                    .filter_map(serde_json::Value::as_str)
                    .any(matches_json)
            })
    }))
}

#[cfg(test)]
#[path = "item_damage_tests.rs"]
mod tests;
