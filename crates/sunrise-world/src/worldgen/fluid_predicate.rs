//! Resolved fluid holder sets bound to immutable vanilla block-state identities.
use super::{DecodeError, density::identifier};
use crate::{
    fluid::{FluidKind, FluidSet, FluidStateTable},
    registry::{BlockRegistry, BlockStateId},
};
use std::{collections::BTreeMap, sync::Arc};
#[derive(Clone)]
pub struct FluidPredicateBindings {
    table: Arc<FluidStateTable>,
    tags: BTreeMap<String, FluidSet>,        // LOOKUP
    tag_keys: BTreeMap<String, Vec<String>>, // LOOKUP
}
impl FluidPredicateBindings {
    pub fn new(registry: &BlockRegistry) -> Result<Self, DecodeError> {
        Ok(Self {
            table: Arc::new(
                FluidStateTable::new(registry).map_err(|e| DecodeError::Registry(e.to_string()))?,
            ),
            tags: BTreeMap::new(),
            tag_keys: BTreeMap::new(),
        })
    }
    pub fn with_resolved_tags(
        mut self,
        tags: &BTreeMap<String, Vec<String>>, // LOOKUP
    ) -> Result<Self, DecodeError> {
        let mut resolved = BTreeMap::new(); // LOOKUP
        let mut resolved_keys = BTreeMap::new(); // LOOKUP
        // ORDER-FREE: sorted keys
        for (tag, names) in tags {
            let mut set = FluidSet::default();
            let mut canonical_names = Vec::with_capacity(names.len());
            for name in names {
                let canonical = identifier(name)?;
                set.insert(fluid(&canonical)?);
                canonical_names.push(canonical);
            }
            let tag_id = super::tags::identifier(tag)?;
            if resolved.insert(tag_id.clone(), set).is_some() {
                return Err(DecodeError::Field("duplicate fluid tag"));
            }
            resolved_keys.insert(tag_id, canonical_names);
        }
        self.tags = resolved;
        self.tag_keys = resolved_keys;
        Ok(self)
    }
    pub(crate) fn table(&self) -> &Arc<FluidStateTable> {
        &self.table
    }
    pub fn state(&self, block: BlockStateId) -> Option<crate::fluid::FluidState> {
        self.table.get(block)
    }
    /// Missing tags have no members, as for a native tag-key membership query.
    pub fn state_matches_tag(&self, block: BlockStateId, tag: &str) -> bool {
        self.table
            .get(block)
            .is_some_and(|state| self.tag_contains(tag, state.kind()))
    }
    /// `FluidState.is(TagKey)` for `kind`, matching both vanilla and mod fluids.
    pub fn tag_contains(&self, tag: &str, kind: FluidKind) -> bool {
        self.tags.get(tag).is_some_and(|set| set.contains(kind))
    }
    /// A fluid holder set in any form `crate::holder_set` reads.
    pub fn resolve(&self, json: &str) -> Result<BoundFluidSet, DecodeError> {
        let set: serde_json::Value = serde_json::from_str(json)?;
        let mut fluids = FluidSet::default();
        for index in crate::holder_set::resolve(&set, self).map_err(DecodeError::Registry)? {
            fluids.insert_index(index);
        }
        Ok(BoundFluidSet {
            table: self.table.clone(),
            fluids: Arc::new(fluids),
        })
    }
}
/// Members are fluid registry indices (`FluidKind::registry_index`), mods' fluids included.
impl crate::holder_set::HolderLookup for FluidPredicateBindings {
    type Id = u32;
    fn what(&self) -> &str {
        "fluid"
    }
    fn registry_key(&self) -> Option<&str> {
        Some("minecraft:fluid")
    }
    fn entry(&self, id: &str) -> Result<Vec<u32>, String> {
        fluid(id)
            .map(|kind| vec![kind.registry_index()])
            .map_err(|e| e.to_string())
    }
    fn tag(&self, tag: &str) -> Result<Vec<u32>, String> {
        let tag = super::tags::identifier(tag).map_err(|e| e.to_string())?;
        self.tags
            .get(&tag)
            .map(FluidSet::indices)
            .ok_or_else(|| format!("unknown fluid tag {tag}"))
    }
    fn all(&self) -> Result<Vec<u32>, String> {
        Ok(FluidSet::every().indices())
    }
    fn entry_keys(&self) -> Option<Result<Vec<String>, String>> {
        // Vanilla registration order followed by each mod fluid's source and flowing ids.
        let mut keys: Vec<String> = vec![
            "minecraft:empty".into(),
            "minecraft:flowing_water".into(),
            "minecraft:water".into(),
            "minecraft:flowing_lava".into(),
            "minecraft:lava".into(),
        ];
        for (_, fluid) in crate::fluid::mod_fluids() {
            keys.push(fluid.id.clone());
            keys.push(fluid.flowing_id.clone());
        }
        Some(Ok(keys))
    }
    fn defined_tag_keys(&self, tag: &str) -> Option<Result<Vec<String>, String>> {
        let tag = match super::tags::identifier(tag) {
            Ok(tag) => tag,
            Err(err) => return Some(Err(err.to_string())),
        };
        Some(Ok(self.tag_keys.get(&tag)?.clone()))
    }
}
fn fluid(name: &str) -> Result<FluidKind, DecodeError> {
    FluidKind::from_name(&identifier(name)?)
        .ok_or_else(|| DecodeError::Registry(format!("unknown fluid {name}")))
}

/// A fluid set over one shared immutable state table with indexed lookup.
#[derive(Clone, Debug)]
pub struct BoundFluidSet {
    table: Arc<FluidStateTable>,
    fluids: Arc<FluidSet>,
}
impl BoundFluidSet {
    pub fn contains(&self, state: BlockStateId) -> bool {
        self.table
            .get(state)
            .is_some_and(|value| self.fluids.contains(value.kind()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::{
        block_feature::FeatureBlockBindings, block_predicate::BlockPredicate,
        generator::data::load_fluid_tags, overrides::WorldgenOverrides,
    };
    use std::collections::BTreeSet;

    /// Air, the two air variants the bindings need, and one source state per fluid
    /// family, so a tag can name a member and a non-member.
    fn registry() -> BlockRegistry {
        let mut rows = Vec::new();
        let mut defaults = std::collections::BTreeMap::new();
        for name in ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"] {
            defaults.insert(name.to_owned(), rows.len() as i64);
            rows.push(serde_json::json!([name, true, false, "",
                {"id": name, "properties": {}}]));
        }
        for name in ["minecraft:water", "minecraft:lava"] {
            defaults.insert(name.to_owned(), rows.len() as i64);
            rows.push(serde_json::json!([name, false, true, "",
                {"id": name, "properties": {"level": "0"}}]));
        }
        BlockRegistry::from_facts_json(
            serde_json::json!({"states": rows, "defaults": defaults})
                .to_string()
                .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn a_mod_fluid_in_a_fluid_tag_matches_it() {
        let creosote = crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
            id: "test:creosote_7383".into(),
            flowing_id: "test:flowing_creosote_7383".into(),
            block_id: "test:creosote_7383".into(),
            bucket: None,
            rules: crate::fluid::ModFluidRules {
                tick_delay: 5,
                drop_off: 1,
                slope_find_distance: 4,
                converts_to_source: false,
            },
        })
        .unwrap();
        let (source, flowing) = (FluidKind::Mod(creosote), FluidKind::ModFlowing(creosote));
        let mut rows = Vec::new();
        let mut defaults = BTreeMap::new();
        for name in ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"] {
            defaults.insert(name.to_owned(), rows.len() as i64);
            rows.push(serde_json::json!([name, true, false, "",
                {"id": name, "properties": {}}]));
        }
        for name in ["minecraft:water", "minecraft:lava"] {
            defaults.insert(name.to_owned(), rows.len() as i64);
            rows.push(serde_json::json!([name, false, true, "",
                {"id": name, "properties": {"level": "0"}}]));
        }
        let mod_source_id = BlockStateId(rows.len() as u32);
        defaults.insert("test:creosote_7383".to_owned(), rows.len() as i64);
        rows.push(serde_json::json!(["test:creosote_7383", false, true, "",
            {"id": "test:creosote_7383", "properties": {"level": "0"}}]));
        let mod_flowing_id = BlockStateId(rows.len() as u32);
        rows.push(serde_json::json!(["test:creosote_7383", false, true, "",
            {"id": "test:creosote_7383", "properties": {"level": "1"}}]));
        let registry = BlockRegistry::from_facts_json(
            serde_json::json!({"states": rows, "defaults": defaults})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();

        let tags = BTreeMap::from([
            (
                "minecraft:water".to_owned(),
                vec![
                    "minecraft:water".to_owned(),
                    "minecraft:flowing_water".to_owned(),
                    "test:creosote_7383".to_owned(),
                ],
            ),
            (
                "minecraft:lava".to_owned(),
                vec!["minecraft:lava".to_owned()],
            ),
        ]);
        let blocks = FeatureBlockBindings::new(&registry, BTreeSet::new())
            .and_then(|bindings| bindings.with_fluid_tags(&tags))
            .unwrap();
        let bindings = &blocks.fluids;
        assert!(bindings.tag_contains("minecraft:water", source));
        assert!(!bindings.tag_contains("minecraft:water", flowing));
        assert!(!bindings.tag_contains("minecraft:lava", source));
        assert!(bindings.state_matches_tag(mod_source_id, "minecraft:water"));
        assert!(!bindings.state_matches_tag(mod_flowing_id, "minecraft:water"));
        assert!(!bindings.state_matches_tag(mod_source_id, "minecraft:lava"));
        assert!(bindings.state_matches_tag(water, "minecraft:water"));
        assert!(!bindings.state_matches_tag(lava, "minecraft:water"));

        let BlockPredicate::MatchingFluids { fluids, .. } = BlockPredicate::from_json_with_blocks(
            r##"{"type":"minecraft:matching_fluids","fluids":"#minecraft:water"}"##,
            &blocks,
        )
        .unwrap() else {
            panic!("expected matching_fluids");
        };
        assert!(fluids.contains(mod_source_id));
        assert!(fluids.contains(water));
        assert!(!fluids.contains(mod_flowing_id));
        assert!(!fluids.contains(lava));

        let BlockPredicate::MatchingFluids { fluids: direct, .. } =
            BlockPredicate::from_json_with_blocks(
                r#"{"type":"minecraft:matching_fluids","fluids":["test:flowing_creosote_7383"]}"#,
                &blocks,
            )
            .unwrap()
        else {
            panic!("expected matching_fluids");
        };
        assert!(direct.contains(mod_flowing_id));
        assert!(!direct.contains(mod_source_id));

        let BlockPredicate::MatchingFluids { fluids: negated, .. } =
            BlockPredicate::from_json_with_blocks(
                r##"{"type":"minecraft:matching_fluids","fluids":{"type":"neoforge:not","value":"#minecraft:water"}}"##,
                &blocks,
            )
            .unwrap()
        else {
            panic!("expected matching_fluids");
        };
        assert!(!negated.contains(mod_source_id));
        assert!(negated.contains(mod_flowing_id));
        assert!(negated.contains(lava));
    }

    #[test]
    fn fluid_tags_above_8192_load_and_match_through_the_real_loader() {
        let registry = registry();
        let water = registry.default_state("minecraft:water").unwrap();
        let lava = registry.default_state("minecraft:lava").unwrap();

        // A prepared `fluid_tags.json` of more definitions than 8,192, read by the
        // production loader. The last tag names lava, every other one water.
        let mut prepared = BTreeMap::new();
        for i in 0..8200 {
            let values = if i == 8199 {
                r#"["minecraft:lava"]"#
            } else {
                r#"["minecraft:water"]"#
            };
            prepared.insert(format!("test:tag_{i}"), format!(r#"{{"values":{values}}}"#));
        }
        let scratch = tempfile::tempdir().unwrap();
        std::fs::write(
            scratch.path().join("fluid_tags.json"),
            serde_json::to_string(&prepared).unwrap(),
        )
        .unwrap();
        // A pack appends lava to the first tag, so override merging is on the path.
        let mut overrides = WorldgenOverrides::default();
        overrides.add_tag(
            "fluid_tags",
            "test:tag_0",
            "pack",
            r#"{"values":["minecraft:lava"]}"#.to_owned(),
        );
        let mut warnings = Vec::new();
        let tags = load_fluid_tags(scratch.path(), &overrides, &mut warnings)
            .expect("the real loader accepts past 8,192 fluid tag definitions");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(tags.len() >= 8200);

        let blocks = FeatureBlockBindings::new(&registry, BTreeSet::new())
            .and_then(|bindings| bindings.with_fluid_tags(&tags))
            .unwrap();

        // `matching_fluids` decodes the high-numbered tag into a bound set that
        // then answers membership exactly, through the predicate decoder.
        let decode = |tag: &str| {
            let json = format!(r##"{{"type":"minecraft:matching_fluids","fluids":"#{tag}"}}"##);
            BlockPredicate::from_json_with_blocks(&json, &blocks).unwrap()
        };
        for (tag, member, non_member) in [
            ("test:tag_8198", water, Some(lava)),
            ("test:tag_8199", lava, Some(water)),
            ("test:tag_0", water, None),
            ("test:tag_0", lava, None),
        ] {
            let BlockPredicate::MatchingFluids { fluids, .. } = decode(tag) else {
                panic!("{tag} did not decode to matching_fluids");
            };
            assert!(fluids.contains(member), "{tag} matches its member");
            if let Some(non_member) = non_member {
                assert!(!fluids.contains(non_member), "{tag} rejects a non-member");
            }
        }
        assert!(blocks.fluids.resolve("\"#test:tag_8200\"").is_err());

        // An explicit holder list past 8,192 entries still resolves to the same
        // exact membership as a tag would.
        let explicit = format!(
            "[{}]",
            (0..8200)
                .map(|_| "\"minecraft:water\"")
                .collect::<Vec<_>>()
                .join(",")
        );
        let set = blocks.fluids.resolve(&explicit).unwrap();
        assert!(set.contains(water));
        assert!(!set.contains(lava));
    }

    #[test]
    fn fluid_holder_lookup_preserves_registry_and_tag_order() {
        use crate::holder_set::HolderLookup;

        let registry = registry();
        let tags = BTreeMap::from([(
            "test:hot_then_cold".to_owned(),
            vec!["minecraft:lava".to_owned(), "minecraft:water".to_owned()],
        )]);
        let bindings = FluidPredicateBindings::new(&registry)
            .unwrap()
            .with_resolved_tags(&tags)
            .unwrap();
        let _ = crate::fluid::register_mod_fluid(crate::fluid::ModFluidType {
            id: "test:order_probe_7383".into(),
            flowing_id: "test:flowing_order_probe_7383".into(),
            block_id: "test:order_probe_7383".into(),
            bucket: None,
            rules: crate::fluid::ModFluidRules {
                tick_delay: 5,
                drop_off: 1,
                slope_find_distance: 4,
                converts_to_source: false,
            },
        })
        .unwrap();
        let observed = bindings.entry_keys().unwrap().unwrap();
        assert_eq!(
            &observed[..5],
            [
                "minecraft:empty",
                "minecraft:flowing_water",
                "minecraft:water",
                "minecraft:flowing_lava",
                "minecraft:lava",
            ]
        );
        let mod_tail = &observed[5..];
        assert_eq!(mod_tail.len() % 2, 0);
        let pair_pos = mod_tail.as_chunks::<2>().0.iter().position(|pair| {
            pair[0] == "test:order_probe_7383" && pair[1] == "test:flowing_order_probe_7383"
        });
        assert!(
            pair_pos.is_some(),
            "missing test mod fluid pair in {mod_tail:?}"
        );
        assert_eq!(
            bindings
                .defined_tag_keys("test:hot_then_cold")
                .unwrap()
                .unwrap(),
            vec!["minecraft:lava", "minecraft:water"]
        );
        assert!(bindings.defined_tag_keys("test:missing").is_none());
    }
}
