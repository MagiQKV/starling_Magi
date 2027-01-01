//! Immutable biome identities and resolved holder sets for world predicates.
use super::{DecodeError, biome::BiomeId, density::identifier};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub struct BiomePredicateBindings {
    names: BTreeMap<String, BiomeId>,               // LOOKUP
    tags: BTreeMap<String, Arc<BTreeSet<BiomeId>>>, // LOOKUP
    tag_keys: BTreeMap<String, Vec<String>>,        // LOOKUP
}
impl BiomePredicateBindings {
    /// IDs must belong to the same registry snapshot as the world's biome query.
    pub fn new(
        names: &BTreeMap<String, BiomeId>,    // LOOKUP
        tags: &BTreeMap<String, Vec<String>>, // LOOKUP
    ) -> Result<Self, DecodeError> {
        let mut canonical = BTreeMap::new(); // LOOKUP
        let mut ids = BTreeSet::new(); // LOOKUP
        // ORDER-FREE: sorted keys; first bad entry sets the error
        for (name, id) in names {
            if canonical.insert(identifier(name)?, *id).is_some() || !ids.insert(*id) {
                return Err(DecodeError::Field("duplicate predicate biome identity"));
            }
        }
        let mut bound_tags = BTreeMap::new(); // LOOKUP
        let mut bound_tag_keys = BTreeMap::new(); // LOOKUP
        // ORDER-FREE: sorted keys; first bad entry sets the error
        for (name, entries) in tags {
            let mut values = BTreeSet::new(); // LOOKUP
            let mut keys = Vec::with_capacity(entries.len());
            for entry in entries {
                let key = identifier(entry)?;
                let id = canonical
                    .get(&key)
                    .copied()
                    .ok_or_else(|| DecodeError::Registry(format!("unknown biome {entry}")))?;
                values.insert(id);
                keys.push(key);
            }
            let tag_id = super::tags::identifier(name)?;
            if bound_tags
                .insert(tag_id.clone(), Arc::new(values))
                .is_some()
            {
                return Err(DecodeError::Field("duplicate predicate biome tag"));
            }
            bound_tag_keys.insert(tag_id, keys);
        }
        Ok(Self {
            names: canonical,
            tags: bound_tags,
            tag_keys: bound_tag_keys,
        })
    }
    /// A biome holder set in any form `crate::holder_set` reads; a plain
    /// `#tag` shares the bound tag's set.
    pub fn resolve(&self, json: &str) -> Result<Arc<BTreeSet<BiomeId>>, DecodeError> {
        let set: serde_json::Value = serde_json::from_str(json)?;
        if let Some(tag) = set.as_str().and_then(|name| name.strip_prefix('#')) {
            return self.bound_tag(tag);
        }
        crate::holder_set::resolve(&set, self)
            .map(|ids| Arc::new(ids.into_iter().collect())) // ORDER-FREE: collected into a BTreeSet
            .map_err(DecodeError::Registry)
    }
    fn bound_tag(&self, tag: &str) -> Result<Arc<BTreeSet<BiomeId>>, DecodeError> {
        self.tags
            .get(&super::tags::identifier(tag)?)
            .cloned()
            .ok_or_else(|| DecodeError::Registry(format!("unknown biome tag {tag}")))
    }
    fn biome(&self, name: &str) -> Result<BiomeId, DecodeError> {
        self.names
            .get(&identifier(name)?)
            .copied()
            .ok_or_else(|| DecodeError::Registry(format!("unknown biome {name}")))
    }
}

impl crate::holder_set::HolderLookup for BiomePredicateBindings {
    type Id = BiomeId;
    fn what(&self) -> &str {
        "biome"
    }
    fn registry_key(&self) -> Option<&str> {
        Some("minecraft:worldgen/biome")
    }
    fn entry(&self, id: &str) -> Result<Vec<BiomeId>, String> {
        self.biome(id).map(|b| vec![b]).map_err(|e| e.to_string())
    }
    fn tag(&self, tag: &str) -> Result<Vec<BiomeId>, String> {
        self.bound_tag(tag)
            .map(|set| set.iter().copied().collect())
            .map_err(|e| e.to_string())
    }
    fn all(&self) -> Result<Vec<BiomeId>, String> {
        Ok(self.names.values().copied().collect())
    }
    fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
        let mut ordered: Vec<(&String, BiomeId)> =
            self.names.iter().map(|(k, &id)| (k, id)).collect(); // ORDER-FREE: sorted by id below
        ordered.sort_by_key(|(_, id)| id.0);
        Some(Ok(ordered.into_iter().map(|(k, _)| k.clone()).collect()))
    }
    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
        let name = match super::tags::identifier(tag) {
            Ok(name) => name,
            Err(err) => return Some(Err(err.to_string())),
        };
        Some(Ok(self.tag_keys.get(&name)?.clone()))
    }
}

#[cfg(test)]
mod ceiling_tests {
    use super::*;
    #[test]
    fn biome_registry_ceiling() {
        let names = (0..8193)
            .map(|i| (format!("test:b{i}"), BiomeId(i)))
            .collect();
        let tags = (0..8193)
            .map(|i| (format!("test:t{i}"), vec!["test:b0".into()]))
            .collect();
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        assert_eq!(bindings.resolve(r##""#test:t8192""##).unwrap().len(), 1);
        assert_eq!(bindings.resolve(r#""test:b8192""#).unwrap().len(), 1);
    }
    #[test]
    fn a_neoforge_not_set_filters_to_land_biomes() {
        let names = BTreeMap::from([
            ("minecraft:plains".into(), BiomeId(0)),
            ("minecraft:ocean".into(), BiomeId(1)),
            ("minecraft:desert".into(), BiomeId(2)),
        ]);
        let tags = BTreeMap::from([("minecraft:is_ocean".into(), vec!["minecraft:ocean".into()])]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        let land = bindings
            .resolve(r##"{"type":"neoforge:not","value":"#minecraft:is_ocean"}"##)
            .unwrap();
        assert_eq!(*land, BTreeSet::from([BiomeId(0), BiomeId(2)]));
    }
    #[test]
    fn biome_tag_ceiling() {
        let names = BTreeMap::from([("test:b".into(), BiomeId(0))]);
        let tags = BTreeMap::from([("test:t".into(), vec!["test:b".into(); 8193])]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        assert_eq!(bindings.resolve(r##""#test:t""##).unwrap().len(), 1);
    }
    #[test]
    fn biome_holder_ceiling() {
        let names = BTreeMap::from([("test:b".into(), BiomeId(0))]);
        let bindings = BiomePredicateBindings::new(&names, &BTreeMap::new()).unwrap();
        let json = serde_json::to_string(&vec!["test:b"; 8193]).unwrap();
        assert_eq!(bindings.resolve(&json).unwrap().len(), 1);
    }

    #[test]
    fn custom_kind_in_biome_predicate_sees_registry_and_tag_order() {
        use crate::holder_set::{HolderLookup, HolderSetKinds, resolve_with_kinds};
        use mod_api::{
            __private::{ErasedHolderSetKind, RegisteredHolderSetKind, game::CallbackOwner},
            DatapackValue, HolderSetError, HolderSetLookup, Identifier,
        };

        struct FirstTwoInTag;
        impl ErasedHolderSetKind for FirstTwoInTag {
            fn resolve_data(
                &self,
                data: &DatapackValue,
                lookup: &dyn HolderSetLookup,
            ) -> Result<Vec<Identifier>, HolderSetError> {
                let tag = data
                    .get("tag")
                    .and_then(DatapackValue::as_text)
                    .and_then(|s| Identifier::parse_namespaced(s.trim_start_matches('#')))
                    .ok_or_else(|| HolderSetError::field("tag", "expected tag"))?;
                Ok(lookup.tag(&tag)?.into_iter().take(2).collect())
            }
        }

        // Registry order (0=savanna, 1=desert, 2=plains) differs from alphabetical order.
        let names = BTreeMap::from([
            ("minecraft:savanna".into(), BiomeId(0)),
            ("minecraft:desert".into(), BiomeId(1)),
            ("minecraft:plains".into(), BiomeId(2)),
        ]);
        let tags = BTreeMap::from([(
            "test:warm".into(),
            vec![
                "minecraft:plains".into(),
                "minecraft:savanna".into(),
                "minecraft:desert".into(),
            ],
        )]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        assert_eq!(
            bindings.entry_keys().unwrap().unwrap(),
            vec!["minecraft:savanna", "minecraft:desert", "minecraft:plains"]
        );
        assert_eq!(
            bindings.defined_tag_keys("test:warm").unwrap().unwrap(),
            vec!["minecraft:plains", "minecraft:savanna", "minecraft:desert"]
        );

        let kinds = HolderSetKinds::from_slice(&[RegisteredHolderSetKind::new(
            Identifier::parse_namespaced("test:first_two").unwrap(),
            "test",
            CallbackOwner::for_mod("test"),
            Arc::new(FirstTwoInTag),
        )]);
        let ids = resolve_with_kinds(
            &serde_json::json!({"type": "test:first_two", "tag": "#test:warm"}),
            &bindings,
            &kinds,
        )
        .unwrap();
        assert_eq!(ids, vec![BiomeId(2), BiomeId(0)]);
    }
}
