//! Immutable feature resource snapshots. Requested roots resolve named feature
//! and placed-feature holders and tags into bounded executable inline trees.
//! This is not a complete datapack registry loader or live-reload implementation.
use super::{
    DecodeError, Object,
    block_feature::FeatureBlockBindings,
    density::identifier,
    feature_graph::{FeatureDefinition, PlacedFeatureDefinition},
    required,
    tags::TagDefinitions,
};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub struct FeatureCatalog {
    features: BTreeMap<String, Box<RawValue>>, // LOOKUP
    placed: BTreeMap<String, Box<RawValue>>,   // LOOKUP
    tags: BTreeMap<String, Vec<String>>,       // LOOKUP
    empty_tags: BTreeSet<String>,              // LOOKUP
}
/// A placed-feature holder in a biome decoration step. Direct holders keep
/// their own identity, unlike references to a named registry entry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum BiomePlacedFeature {
    Named(String),
    Direct(String),
}

/// A biome can point at already-admitted holders, or at prepared biome data
/// whose roots the generator resolves on demand.
pub(super) type BiomeFeatureSteps =
    Vec<Vec<(BiomePlacedFeature, Option<Arc<PlacedFeatureDefinition>>)>>;

struct Expansion {
    remaining: usize,
    active: Vec<(bool, String)>,
}
impl Expansion {
    fn visit(&mut self, depth: usize) -> Result<(), DecodeError> {
        if depth > 128 || self.remaining == 0 {
            return Err(DecodeError::Field("feature resource expansion limit"));
        }
        self.remaining -= 1;
        Ok(())
    }
}
fn resources(
    source: &BTreeMap<String, String>, // LOOKUP
) -> Result<BTreeMap<String, Box<RawValue>>, DecodeError> {
    let mut result = BTreeMap::new(); // LOOKUP
    // ORDER-FREE: sorted keys
    for (name, json) in source {
        if result
            .insert(identifier(name)?, serde_json::from_str(json)?)
            .is_some()
        {
            return Err(DecodeError::Field("duplicate feature resource"));
        }
    }
    Ok(result)
}
fn raw(json: String) -> Result<Box<RawValue>, DecodeError> {
    Ok(RawValue::from_string(json)?)
}
fn entries(value: &RawValue) -> Result<Vec<Box<RawValue>>, DecodeError> {
    let values: Vec<Box<RawValue>> = serde_json::from_str(value.get())?;
    if values.len() > 8192 {
        return Err(DecodeError::Field("feature resource list"));
    }
    Ok(values)
}
impl FeatureCatalog {
    /// Stores source JSON without validating unused feature algorithms. Resolving
    /// a root validates its entire reachable tree, including unselected children.
    pub fn from_resources(
        features: &BTreeMap<String, String>, // LOOKUP
        placed: &BTreeMap<String, String>,   // LOOKUP
        tags: &TagDefinitions,
    ) -> Result<Self, DecodeError> {
        let features = resources(features)?;
        let placed = resources(placed)?;
        let built = tags.bind(|name, _| placed.contains_key(name).then(|| name.to_owned()));
        for (tag, missing) in &built.missing {
            log::warn!("placed feature tag {tag} has missing entries: {missing:?}");
        }
        Ok(Self {
            features,
            placed,
            empty_tags: built
                .tags
                .iter()
                .filter_map(|(name, values)| values.is_empty().then_some(name.clone()))
                .collect(),
            tags: built.tags,
        })
    }
    pub(super) fn feature_names(&self) -> impl Iterator<Item = &str> {
        self.features.keys().map(String::as_str) // ORDER-FREE: sorted keys
    }
    pub(super) fn placed_names(&self) -> impl Iterator<Item = &str> {
        self.placed.keys().map(String::as_str) // ORDER-FREE: sorted keys
    }
    pub(super) fn placed_source(&self, id: &str) -> Result<&str, DecodeError> {
        self.placed
            .get(id)
            .map(|source| source.get())
            .ok_or_else(|| DecodeError::Registry(format!("unknown placed feature {id}")))
    }
    /// `PlacedFeature.LIST_OF_LISTS_CODEC`: each step is a tag or a list of
    /// placed-feature holders, not a single compact holder.
    pub(super) fn biome_steps(
        &self,
        value: &serde_json::Value,
        bind: &dyn Fn(&BiomePlacedFeature) -> Result<(), DecodeError>,
    ) -> Result<Vec<Vec<BiomePlacedFeature>>, DecodeError> {
        value
            .as_array()
            .ok_or(DecodeError::Field("features"))?
            .iter()
            .map(|step| {
                crate::holder_set::resolve_with_inline(
                    step,
                    &PlacedFeatureHolders {
                        catalog: self,
                        bind,
                    },
                    true,
                    &|holder| {
                        let holder = BiomePlacedFeature::Direct(holder.to_string());
                        bind(&holder)?;
                        Ok(holder)
                    },
                )
            })
            .collect()
    }

    pub fn feature(&self, json: &str) -> Result<FeatureDefinition, DecodeError> {
        self.feature_with_optional_blocks(json, None)
    }
    pub fn feature_with_blocks(
        &self,
        json: &str,
        blocks: &FeatureBlockBindings<'_>,
    ) -> Result<FeatureDefinition, DecodeError> {
        self.feature_with_optional_blocks(json, Some(blocks))
    }
    fn feature_with_optional_blocks(
        &self,
        json: &str,
        blocks: Option<&FeatureBlockBindings<'_>>,
    ) -> Result<FeatureDefinition, DecodeError> {
        let value: Box<RawValue> = serde_json::from_str(json)?;
        let expanded = self.expand_feature(
            &value,
            0,
            &mut Expansion {
                remaining: 65536,
                active: vec![],
            },
        )?;
        FeatureDefinition::from_catalog_json(&expanded, &self.empty_tags, blocks)
    }
    pub fn placed_feature(&self, json: &str) -> Result<PlacedFeatureDefinition, DecodeError> {
        self.placed_with_optional_blocks(json, None)
    }
    pub fn placed_feature_with_blocks(
        &self,
        json: &str,
        blocks: &FeatureBlockBindings<'_>,
    ) -> Result<PlacedFeatureDefinition, DecodeError> {
        self.placed_with_optional_blocks(json, Some(blocks))
    }
    fn placed_with_optional_blocks(
        &self,
        json: &str,
        blocks: Option<&FeatureBlockBindings<'_>>,
    ) -> Result<PlacedFeatureDefinition, DecodeError> {
        let value: Box<RawValue> = serde_json::from_str(json)?;
        let expanded = self.expand_placed(
            &value,
            0,
            &mut Expansion {
                remaining: 65536,
                active: vec![],
            },
        )?;
        PlacedFeatureDefinition::from_catalog_json(&expanded, &self.empty_tags, blocks)
    }
    fn named(
        &self,
        name: &str,
        placed: bool,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        let name = identifier(name)?;
        let key = (placed, name.clone());
        if work.active.contains(&key) {
            return Err(DecodeError::Registry(format!(
                "cyclic feature reference {name}"
            )));
        }
        let value = if placed { &self.placed } else { &self.features }
            .get(&name)
            .ok_or_else(|| DecodeError::Registry(format!("unknown feature reference {name}")))?;
        work.active.push(key);
        let result = if placed {
            self.expand_placed(value, depth + 1, work)
        } else {
            self.expand_feature(value, depth + 1, work)
        };
        work.active.pop();
        result
    }
    fn expand_placed(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        work.visit(depth)?;
        if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            return self.named(&name, true, depth, work);
        }
        let mut object: Object = serde_json::from_str(value.get())?;
        let feature = self.expand_feature(required(&object, "feature")?, depth + 1, work)?;
        object.insert("feature".into(), raw(feature)?);
        Ok(serde_json::to_string(&object)?)
    }
    fn expand_set(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        let values = if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            if let Some(tag) = name.strip_prefix('#') {
                let tag = identifier(tag)?;
                let names = self.tags.get(&tag).ok_or_else(|| {
                    DecodeError::Registry(format!("unknown placed-feature tag {tag}"))
                })?;
                // Native nonEmptyHolderSet validates direct lists, but permits
                // a named tag whose bound contents are empty.
                if names.is_empty() {
                    return Ok(serde_json::to_string(&format!("#{tag}"))?);
                }
                // Expand each member as it is read: a tag whose expansion
                // exceeds the work budget fails before a whole copy of the tag
                // is materialised, and a tag has no member ceiling of its own.
                let mut expanded = Vec::with_capacity(names.len());
                for name in names {
                    let member = raw(serde_json::to_string(name)?)?;
                    expanded.push(raw(self.expand_placed(&member, depth + 1, work)?)?);
                }
                return Ok(serde_json::to_string(&expanded)?);
            } else {
                return Ok(serde_json::to_string(&[value.to_owned()])?);
            }
        } else if value.get().trim_start().starts_with('[') {
            entries(value)?
        } else {
            vec![value.to_owned()]
        };
        let expanded = values
            .iter()
            .map(|v| raw(self.expand_placed(v, depth + 1, work)?))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::to_string(&expanded)?)
    }
    fn expand_feature(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        work.visit(depth)?;
        if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            return self.named(&name, false, depth, work);
        }
        let mut object: Object = serde_json::from_str(value.get())?;
        let kind = identifier(&serde_json::from_str::<String>(
            required(&object, "type")?.get(),
        )?)?;
        match kind.as_str() {
            "minecraft:single_block_pillar" => {
                if let Some(value) = super::optional(&object, "cap_feature") {
                    let expanded = self.expand_placed(value, depth + 1, work)?;
                    object.insert("cap_feature".into(), raw(expanded)?);
                }
            }
            "minecraft:vegetation_patch" | "minecraft:waterlogged_vegetation_patch" => {
                let expanded =
                    self.expand_placed(required(&object, "vegetation_feature")?, depth + 1, work)?;
                object.insert("vegetation_feature".into(), raw(expanded)?);
            }
            "minecraft:coral_tree" | "minecraft:coral_claw" | "minecraft:root_system" => {
                let expanded =
                    self.expand_placed(required(&object, "feature")?, depth + 1, work)?;
                object.insert("feature".into(), raw(expanded)?);
            }
            "minecraft:tree" => {
                // PaleMossDecorator places the registry's pale_moss_patch by key.
                let pale_moss = super::optional(&object, "decorators")
                    .map(|raw| serde_json::from_str::<Vec<Object>>(raw.get()))
                    .transpose()?
                    .unwrap_or_default()
                    .iter()
                    .any(|d| {
                        d.get("type").is_some_and(|t| {
                            serde_json::from_str::<String>(t.get())
                                .ok()
                                .and_then(|t| identifier(&t).ok())
                                .as_deref()
                                == Some("minecraft:pale_moss")
                        })
                    });
                const PATCH: &str = "minecraft:pale_moss_patch";
                if pale_moss && self.features.contains_key(PATCH) {
                    let expanded = self.named(PATCH, false, depth, work)?;
                    object.insert(super::tree::GROUND_FEATURE_KEY.into(), raw(expanded)?);
                }
            }
            "minecraft:sequence" | "minecraft:overlay" | "minecraft:simple_random_selector" => {
                let expanded = self.expand_set(required(&object, "features")?, depth + 1, work)?;
                object.insert("features".into(), raw(expanded)?);
            }
            "minecraft:random_boolean_selector" => {
                for name in ["feature_true", "feature_false"] {
                    let expanded = self.expand_placed(required(&object, name)?, depth + 1, work)?;
                    object.insert(name.into(), raw(expanded)?);
                }
            }
            "minecraft:random_selector" | "minecraft:weighted_random_selector" => {
                let key = if kind == "minecraft:random_selector" {
                    "feature"
                } else {
                    "data"
                };
                let values = entries(required(&object, "features")?)?;
                let mut expanded = Vec::with_capacity(values.len());
                for value in values {
                    let mut entry: Object = serde_json::from_str(value.get())?;
                    let child = self.expand_placed(required(&entry, key)?, depth + 1, work)?;
                    entry.insert(key.into(), raw(child)?);
                    expanded.push(entry);
                }
                object.insert("features".into(), raw(serde_json::to_string(&expanded)?)?);
                if kind == "minecraft:random_selector" {
                    let child =
                        self.expand_placed(required(&object, "default")?, depth + 1, work)?;
                    object.insert("default".into(), raw(child)?);
                }
            }
            _ => {}
        }
        Ok(serde_json::to_string(&object)?)
    }
}

struct PlacedFeatureHolders<'a> {
    catalog: &'a FeatureCatalog,
    bind: &'a dyn Fn(&BiomePlacedFeature) -> Result<(), DecodeError>,
}
impl PlacedFeatureHolders<'_> {
    fn named(&self, id: String) -> Result<BiomePlacedFeature, DecodeError> {
        let holder = BiomePlacedFeature::Named(id);
        (self.bind)(&holder)?;
        Ok(holder)
    }
}
impl crate::holder_set::HolderLookup<DecodeError> for PlacedFeatureHolders<'_> {
    type Id = BiomePlacedFeature;
    fn what(&self) -> &str {
        "placed feature"
    }
    fn registry_key(&self) -> Option<&str> {
        Some("minecraft:worldgen/placed_feature")
    }
    fn entry(&self, id: &str) -> Result<Vec<Self::Id>, DecodeError> {
        let id = identifier(id)?;
        self.catalog.placed_source(&id)?;
        Ok(vec![self.named(id)?])
    }
    fn tag(&self, tag: &str) -> Result<Vec<Self::Id>, DecodeError> {
        let tag = super::tags::identifier(tag)?;
        self.catalog
            .tags
            .get(&tag)
            .ok_or_else(|| DecodeError::Registry(format!("unknown placed-feature tag {tag}")))?
            .iter()
            .cloned()
            .map(|id| self.named(id))
            .collect()
    }
    fn all(&self) -> Result<Vec<Self::Id>, DecodeError> {
        self.catalog
            .placed_names()
            .map(|id| self.named(id.to_owned()))
            .collect()
    }
    fn entry_keys(&self) -> Option<Result<Vec<String>, DecodeError>> {
        Some(Ok(self.catalog.placed_names().map(str::to_owned).collect()))
    }
    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, DecodeError>> {
        let tag = match super::tags::identifier(tag) {
            Ok(tag) => tag,
            Err(err) => return Some(Err(err)),
        };
        self.catalog.tags.get(&tag).cloned().map(Ok)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A placed-feature tag has no member ceiling (`HolderSetCodec.lookupTag`
    /// returns the registered set); what bounds a large tag is the shared
    /// expansion work budget. 8,193 members whose features each expand eight
    /// times run past 65,536 visits, reported as the expansion limit and never
    /// as the removed placed-feature tag size.
    #[test]
    fn a_placed_feature_tag_is_bounded_by_expansion_not_by_member_count() {
        // Distinct members: the tag binder deduplicates repeated ids, so a
        // single id repeated does not model a mod's large shared tag.
        let members = (0..8193)
            .map(|i| format!(r#""sunrise:bush{i}""#))
            .collect::<Vec<_>>()
            .join(",");
        let mut tags = TagDefinitions::default();
        tags.apply_json(
            "sunrise:many",
            "test",
            &format!(r#"{{"values":[{members}]}}"#),
        )
        .unwrap();
        let choices = [r#"{"feature":"sunrise:leaf","chance":0.5}"#; 8].join(",");
        let mut features = BTreeMap::from([(
            "sunrise:leaf_feature".to_owned(),
            r#"{"type":"no_op"}"#.to_owned(),
        )]);
        let mut placed = BTreeMap::from([(
            "sunrise:leaf".to_owned(),
            r#"{"feature":"sunrise:leaf_feature","placement":[]}"#.to_owned(),
        )]);
        for i in 0..8193 {
            features.insert(
                format!("sunrise:bush{i}"),
                format!(
                    r#"{{"type":"random_selector","features":[{choices}],"default":"sunrise:leaf"}}"#
                ),
            );
            placed.insert(
                format!("sunrise:bush{i}"),
                format!(r#"{{"feature":"sunrise:bush{i}","placement":[]}}"#),
            );
        }
        let catalog = FeatureCatalog::from_resources(&features, &placed, &tags).unwrap();
        let value: Box<RawValue> = serde_json::from_str(r##""#sunrise:many""##).unwrap();
        let error = catalog
            .expand_set(
                &value,
                0,
                &mut Expansion {
                    remaining: 65536,
                    active: Vec::new(),
                },
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid world generation field: feature resource expansion limit"
        );
    }
}
