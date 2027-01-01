//! The `template` and `fossil` configured features.
use crate::{
    heightmap::HeightmapType,
    worldgen::{
        DecodeError,
        block_feature::FeatureBlockBindings,
        feature::FeatureWorld,
        placement::{PlacementContext, PlacementQueryError},
        weighted::WeightedList,
    },
};
use serde_json::{Value, value::RawValue};
use std::sync::Arc;
use sunrise_core::random::RandomSource;
use {
    super::{
        Mirror, Rotation, StructureResources, StructureTemplate,
        processor::{PlaceSettings, ProcessorList, place_in_world},
    },
    sunrise_core::bounding_box::BoundingBox,
};

fn resources(bindings: &FeatureBlockBindings<'_>) -> Result<Arc<StructureResources>, DecodeError> {
    bindings
        .structures
        .clone()
        .ok_or(DecodeError::Field("structure template bindings"))
}
fn template(
    resources: &StructureResources,
    id: &str,
) -> Result<Arc<StructureTemplate>, DecodeError> {
    resources
        .template(id)
        .ok_or_else(|| DecodeError::Registry(format!("missing structure template {id}")))
}

#[derive(Clone, Debug)]
pub struct TemplateFeature {
    templates: WeightedList<(Arc<StructureTemplate>, Vec<Rotation>)>,
    processors: ProcessorList,
    resources: Arc<StructureResources>,
}
impl TemplateFeature {
    pub fn decode(json: &str, bindings: &FeatureBlockBindings<'_>) -> Result<Self, DecodeError> {
        let resources = resources(bindings)?;
        let value: Value = serde_json::from_str(json)?;
        let raw: Box<RawValue> = serde_json::from_str(&value["templates"].to_string())?;
        let templates = WeightedList::decode(&raw, |entry| {
            let entry: Value = serde_json::from_str(entry.get())?;
            let id = entry["id"]
                .as_str()
                .ok_or(DecodeError::Field("template id"))?;
            let rotations = match entry.get("rotations").and_then(Value::as_array) {
                Some(list) => list
                    .iter()
                    .map(|r| {
                        r.as_str()
                            .and_then(Rotation::from_name)
                            .ok_or(DecodeError::Field("rotation"))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                None => Rotation::ALL.to_vec(),
            };
            Ok((template(&resources, id)?, rotations))
        })?;
        let processors = match value.get("processors") {
            Some(p) => ProcessorList::decode(&p.to_string(), &resources, bindings)?,
            None => ProcessorList::default(),
        };
        Ok(Self {
            templates,
            processors,
            resources,
        })
    }
    pub fn place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let invalid = |_| PlacementQueryError::Failed("template weights".into());
        let (template, rotations) = self.templates.sample(random).map_err(invalid)?;
        let rotation = rotations[random
            .next_int_bound(rotations.len() as i32)
            .map_err(invalid)? as usize];
        // rotation.rotate(axis.getNegative()) * (size along axis / 2), for X then Z.
        let mut pos = origin;
        for (axis, negative) in [
            (0, sunrise_core::geometry::Direction::West),
            (2, sunrise_core::geometry::Direction::North),
        ] {
            let step = rotation.rotate_direction(negative).normal();
            let length = template.size[axis] / 2;
            for i in 0..3 {
                pos[i] += step[i] * length;
            }
        }
        let mut settings = PlaceSettings::new(rotation).with_processors(&self.processors);
        settings.random = Some(random);
        place_in_world(
            world,
            &self.resources,
            template,
            pos,
            pos,
            &mut settings,
            None,
            3,
        )
    }
}

#[derive(Clone, Debug)]
pub struct FossilFeature {
    fossils: Vec<(Arc<StructureTemplate>, Arc<StructureTemplate>)>,
    fossil_processors: ProcessorList,
    overlay_processors: ProcessorList,
    max_empty_corners: i32,
    resources: Arc<StructureResources>,
}
impl FossilFeature {
    pub fn decode(json: &str, bindings: &FeatureBlockBindings<'_>) -> Result<Self, DecodeError> {
        let resources = resources(bindings)?;
        let value: Value = serde_json::from_str(json)?;
        let list = |key: &'static str| -> Result<Vec<Arc<StructureTemplate>>, DecodeError> {
            value[key]
                .as_array()
                .ok_or(DecodeError::Field(key))?
                .iter()
                .map(|id| {
                    id.as_str()
                        .ok_or(DecodeError::Field(key))
                        .and_then(|id| template(&resources, id))
                })
                .collect()
        };
        let (base, overlay) = (list("fossil_structures")?, list("overlay_structures")?);
        if base.is_empty() || base.len() != overlay.len() {
            return Err(DecodeError::Field("fossil structure lists"));
        }
        Ok(Self {
            fossils: base.into_iter().zip(overlay).collect(),
            fossil_processors: ProcessorList::decode(
                &value["fossil_processors"].to_string(),
                &resources,
                bindings,
            )?,
            overlay_processors: ProcessorList::decode(
                &value["overlay_processors"].to_string(),
                &resources,
                bindings,
            )?,
            max_empty_corners: value["max_empty_corners_allowed"]
                .as_i64()
                .ok_or(DecodeError::Field("max_empty_corners_allowed"))?
                as i32,
            resources,
        })
    }
    pub fn place<W: FeatureWorld + PlacementContext>(
        &self,
        world: &mut W,
        random: &mut impl RandomSource,
        origin: [i32; 3],
    ) -> Result<bool, PlacementQueryError> {
        let invalid = |_| PlacementQueryError::Failed("fossil bounds".into());
        let rotation = Rotation::random(random);
        let index = random
            .next_int_bound(self.fossils.len() as i32)
            .map_err(invalid)? as usize;
        let (base, overlay) = &self.fossils[index];
        let (cx, cz) = (origin[0] >> 4, origin[2] >> 4);
        let bounds = BoundingBox::new(
            [cx * 16 - 16, world.min_y()?, cz * 16 - 16],
            [cx * 16 + 15 + 16, world.max_y()?, cz * 16 + 15 + 16],
        );
        let size = base.size(rotation);
        let low = [origin[0] - size[0] / 2, 0, origin[2] - size[2] / 2];
        let mut lowest = origin[1];
        for x in 0..size[0] {
            for z in 0..size[2] {
                lowest = lowest.min(world.height(
                    HeightmapType::OceanFloorWg,
                    low[0] + x,
                    low[2] + z,
                )?);
            }
        }
        let y =
            (lowest - 15 - random.next_int_bound(10).map_err(invalid)?).max(world.min_y()? + 10);
        let target = StructureTemplate::zero_position_with_transform(
            [low[0], y, low[2]],
            Mirror::None,
            rotation,
            base.size[0],
            base.size[2],
        );
        let mut empty = 0;
        for corner in base
            .bounding_box(target, rotation, [0; 3], Mirror::None)
            .corners()
        {
            let state = world.block_state(corner)?;
            let name = &self.resources.registry.state(state).unwrap().name;
            if matches!(
                name.as_str(),
                "minecraft:air"
                    | "minecraft:cave_air"
                    | "minecraft:void_air"
                    | "minecraft:lava"
                    | "minecraft:water"
            ) {
                empty += 1;
            }
        }
        if empty > self.max_empty_corners {
            return Ok(false);
        }
        for (template, processors) in [
            (base, &self.fossil_processors),
            (overlay, &self.overlay_processors),
        ] {
            let mut settings = PlaceSettings::new(rotation).with_processors(processors);
            settings.bounding_box = Some(bounds);
            settings.random = Some(random);
            place_in_world(
                world,
                &self.resources,
                template,
                target,
                target,
                &mut settings,
                None,
                260,
            )?;
        }
        Ok(true)
    }
}

#[cfg(test)]
mod template_block_entity_tests {
    use super::*;
    use crate::{
        compression::Compression,
        fluid::FluidState,
        registry::{BlockRegistry, BlockStateId},
        worldgen::{anchor::WorldGenerationContext, structure::StateTransforms},
    };
    use std::collections::BTreeMap;
    use sunrise_core::{
        nbt::{Compound, Limits, NamedTag, Tag, write_named},
        random::LegacyRandom,
        version::DATA_VERSION,
    };

    fn registry() -> &'static BlockRegistry {
        let state = |name: &str| Tag::compound([("id", Tag::String(name.into()))]);
        let tag = Tag::compound([
            ("DataVersion", Tag::Int(DATA_VERSION)),
            (
                "states",
                Tag::List(vec![
                    state("minecraft:air"),
                    state("minecraft:cave_air"),
                    state("minecraft:void_air"),
                    state("minecraft:barrier"),
                    state("minecraft:sand"),
                    state("minecraft:suspicious_sand"),
                    state("minecraft:chest"),
                ]),
            ),
            (
                "defaults",
                Tag::compound([
                    ("minecraft:air", Tag::Int(0)),
                    ("minecraft:cave_air", Tag::Int(1)),
                    ("minecraft:void_air", Tag::Int(2)),
                    ("minecraft:barrier", Tag::Int(3)),
                    ("minecraft:sand", Tag::Int(4)),
                    ("minecraft:suspicious_sand", Tag::Int(5)),
                    ("minecraft:chest", Tag::Int(6)),
                ]),
            ),
        ]);
        Box::leak(Box::new(BlockRegistry::from_nbt(&tag).unwrap()))
    }

    fn transforms(registry: &BlockRegistry) -> StateTransforms {
        let states = registry.len();
        let table = serde_json::json!({
            "rotate": vec![serde_json::json!([0, 0, 0]); states],
            "mirror": vec![serde_json::json!([0, 0]); states],
            "full_block": vec![serde_json::json!(false); states],
        });
        StateTransforms::from_json(&table.to_string(), states).unwrap()
    }

    /// A world that keeps the states and the block entities a feature writes.
    #[derive(Default)]
    struct Recording {
        states: BTreeMap<[i32; 3], BlockStateId>,
        entities: Vec<([i32; 3], Compound)>,
        ensured: Vec<[i32; 3]>,
    }
    impl FeatureWorld for Recording {
        type Error = PlacementQueryError;
        fn block(&mut self, position: [i32; 3]) -> Result<BlockStateId, Self::Error> {
            Ok(self
                .states
                .get(&position)
                .copied()
                .unwrap_or(BlockStateId(0)))
        }
        fn set_block(
            &mut self,
            position: [i32; 3],
            state: BlockStateId,
            _flags: i32,
        ) -> Result<bool, Self::Error> {
            self.states.insert(position, state);
            Ok(true)
        }
    }
    impl PlacementContext for Recording {
        fn set_block_entity(
            &mut self,
            position: [i32; 3],
            nbt: Compound,
        ) -> Result<(), PlacementQueryError> {
            self.entities.push((position, nbt));
            Ok(())
        }
        fn ensure_template_block_entity(
            &mut self,
            position: [i32; 3],
        ) -> Result<(), PlacementQueryError> {
            self.ensured.push(position);
            Ok(())
        }
        fn block_state(&mut self, position: [i32; 3]) -> Result<BlockStateId, PlacementQueryError> {
            self.block(position)
                .map_err(|_| PlacementQueryError::Unavailable)
        }
        fn fluid_state(&mut self, _: [i32; 3]) -> Result<FluidState, PlacementQueryError> {
            Ok(FluidState::EMPTY)
        }
        fn generation(&self) -> WorldGenerationContext {
            WorldGenerationContext::new(0, 16, 8)
        }
        fn min_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(0)
        }
        fn max_y(&mut self) -> Result<i32, PlacementQueryError> {
            Ok(15)
        }
        fn height(&mut self, _: HeightmapType, _: i32, _: i32) -> Result<i32, PlacementQueryError> {
            Ok(0)
        }
    }

    /// Template block-entity NBT reaches the world's `set_block_entity` sink.
    #[test]
    fn a_template_features_block_entity_reaches_the_world() {
        let registry = registry();
        let resources = Arc::new(
            StructureResources::new(
                registry,
                transforms(registry),
                std::path::Path::new("/nonexistent"),
                Default::default(),
                &Default::default(),
            )
            .with_pack_templates(
                [(
                    "p:well".to_owned(),
                    Compression::Gzip
                        .encode(
                            &write_named(
                                &NamedTag {
                                    name: "".into(),
                                    tag: Tag::compound([
                                        (
                                            "size",
                                            Tag::List(vec![Tag::Int(1), Tag::Int(1), Tag::Int(1)]),
                                        ),
                                        (
                                            "palette",
                                            Tag::List(vec![Tag::compound([(
                                                "id",
                                                Tag::String("minecraft:suspicious_sand".into()),
                                            )])]),
                                        ),
                                        (
                                            "blocks",
                                            Tag::List(vec![Tag::compound([
                                                (
                                                    "pos",
                                                    Tag::List(vec![
                                                        Tag::Int(0),
                                                        Tag::Int(0),
                                                        Tag::Int(0),
                                                    ]),
                                                ),
                                                ("state", Tag::Int(0)),
                                                (
                                                    "nbt",
                                                    Tag::compound([(
                                                        "LootTable",
                                                        Tag::String(
                                                            "minecraft:archaeology/desert_well"
                                                                .into(),
                                                        ),
                                                    )]),
                                                ),
                                            ])]),
                                        ),
                                    ]),
                                },
                                Limits::templates(),
                            )
                            .unwrap(),
                        )
                        .unwrap()
                        .into(),
                )]
                .into(),
            ),
        );
        let bindings = FeatureBlockBindings::new(registry, Default::default())
            .unwrap()
            .with_structures(resources.clone());
        let feature = TemplateFeature::decode(
            r#"{"templates":[{"weight":1,"data":{"id":"p:well","rotations":["none"]}}]}"#,
            &bindings,
        )
        .unwrap();
        let mut world = Recording::default();
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(1), [0, 0, 0])
                .unwrap()
        );
        assert_eq!(
            world.entities.len(),
            1,
            "the template's block entity must reach the world"
        );
        let (pos, nbt) = &world.entities[0];
        assert_eq!(*pos, [0, 0, 0]);
        assert_eq!(
            nbt.get(&"LootTable".into()),
            Some(&Tag::String("minecraft:archaeology/desert_well".into()))
        );
    }

    /// Rule `append_loot` forwards ID-less NBT via `set_block_entity`, while NBT-free blocks ensure defaults.
    #[test]
    fn a_template_feature_processor_attaching_loot_to_suspicious_sand_reaches_the_world() {
        let registry = registry();
        let template_bytes = Compression::Gzip
            .encode(
                &write_named(
                    &NamedTag {
                        name: "".into(),
                        tag: Tag::compound([
                            (
                                "size",
                                Tag::List(vec![Tag::Int(2), Tag::Int(1), Tag::Int(1)]),
                            ),
                            (
                                "palette",
                                Tag::List(vec![
                                    Tag::compound([("id", Tag::String("minecraft:sand".into()))]),
                                    Tag::compound([(
                                        "id",
                                        Tag::String("minecraft:suspicious_sand".into()),
                                    )]),
                                ]),
                            ),
                            (
                                "blocks",
                                Tag::List(vec![
                                    Tag::compound([
                                        (
                                            "pos",
                                            Tag::List(vec![Tag::Int(0), Tag::Int(0), Tag::Int(0)]),
                                        ),
                                        ("state", Tag::Int(0)),
                                    ]),
                                    Tag::compound([
                                        (
                                            "pos",
                                            Tag::List(vec![Tag::Int(1), Tag::Int(0), Tag::Int(0)]),
                                        ),
                                        ("state", Tag::Int(1)),
                                    ]),
                                ]),
                            ),
                        ]),
                    },
                    Limits::templates(),
                )
                .unwrap(),
            )
            .unwrap();
        let resources = Arc::new(
            StructureResources::new(
                registry,
                transforms(registry),
                std::path::Path::new("/nonexistent"),
                Default::default(),
                &Default::default(),
            )
            .with_pack_templates([("p:desert_well".to_owned(), template_bytes.into())].into()),
        );
        let bindings = FeatureBlockBindings::new(registry, Default::default())
            .unwrap()
            .with_structures(resources);
        let feature = TemplateFeature::decode(
            r#"{
                "templates": [{"weight": 1, "data": {"id": "p:desert_well", "rotations": ["none"]}}],
                "processors": {
                    "processors": [{
                        "processor_type": "minecraft:rule",
                        "rules": [{
                            "input_predicate": {"predicate_type": "minecraft:block_match", "block": "minecraft:sand"},
                            "location_predicate": {"predicate_type": "minecraft:always_true"},
                            "output_state": {"id": "minecraft:suspicious_sand"},
                            "block_entity_modifier": {
                                "type": "minecraft:append_loot",
                                "loot_table": "minecraft:archaeology/desert_well"
                            }
                        }]
                    }]
                }
            }"#,
            &bindings,
        )
        .unwrap();
        let mut world = Recording::default();
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(1), [1, 0, 0])
                .unwrap()
        );
        let suspicious = registry.default_state("minecraft:suspicious_sand").unwrap();
        assert_eq!(world.states.get(&[0, 0, 0]), Some(&suspicious));
        assert_eq!(world.states.get(&[1, 0, 0]), Some(&suspicious));
        assert_eq!(world.entities.len(), 1);
        let (pos, nbt) = &world.entities[0];
        assert_eq!(*pos, [0, 0, 0]);
        assert_eq!(
            nbt.get(&"LootTable".into()),
            Some(&Tag::String("minecraft:archaeology/desert_well".into()))
        );
        assert!(matches!(
            nbt.get(&"LootTableSeed".into()),
            Some(Tag::Long(_))
        ));
        assert_eq!(nbt.get(&"id".into()), None);
        assert_eq!(world.ensured, vec![[1, 0, 0]]);
    }

    /// Rule `passthrough` replacing chest with `suspicious_sand` forwards its NBT to `set_block_entity`.
    #[test]
    fn a_template_feature_processor_carrying_a_chest_id_onto_suspicious_sand_reaches_the_world() {
        let registry = registry();
        let template_bytes = Compression::Gzip
            .encode(
                &write_named(
                    &NamedTag {
                        name: "".into(),
                        tag: Tag::compound([
                            (
                                "size",
                                Tag::List(vec![Tag::Int(1), Tag::Int(1), Tag::Int(1)]),
                            ),
                            (
                                "palette",
                                Tag::List(vec![Tag::compound([(
                                    "id",
                                    Tag::String("minecraft:chest".into()),
                                )])]),
                            ),
                            (
                                "blocks",
                                Tag::List(vec![Tag::compound([
                                    (
                                        "pos",
                                        Tag::List(vec![Tag::Int(0), Tag::Int(0), Tag::Int(0)]),
                                    ),
                                    ("state", Tag::Int(0)),
                                    (
                                        "nbt",
                                        Tag::compound([
                                            ("id", Tag::String("minecraft:chest".into())),
                                            (
                                                "LootTable",
                                                Tag::String("minecraft:chests/igloo_chest".into()),
                                            ),
                                        ]),
                                    ),
                                ])]),
                            ),
                        ]),
                    },
                    Limits::templates(),
                )
                .unwrap(),
            )
            .unwrap();
        let resources = Arc::new(
            StructureResources::new(
                registry,
                transforms(registry),
                std::path::Path::new("/nonexistent"),
                Default::default(),
                &Default::default(),
            )
            .with_pack_templates([("p:chest_to_sand".to_owned(), template_bytes.into())].into()),
        );
        let bindings = FeatureBlockBindings::new(registry, Default::default())
            .unwrap()
            .with_structures(resources);
        let feature = TemplateFeature::decode(
            r#"{
                "templates": [{"weight": 1, "data": {"id": "p:chest_to_sand", "rotations": ["none"]}}],
                "processors": {
                    "processors": [{
                        "processor_type": "minecraft:rule",
                        "rules": [{
                            "input_predicate": {"predicate_type": "minecraft:block_match", "block": "minecraft:chest"},
                            "location_predicate": {"predicate_type": "minecraft:always_true"},
                            "output_state": {"id": "minecraft:suspicious_sand"},
                            "block_entity_modifier": {"type": "minecraft:passthrough"}
                        }]
                    }]
                }
            }"#,
            &bindings,
        )
        .unwrap();
        let mut world = Recording::default();
        assert!(
            feature
                .place(&mut world, &mut LegacyRandom::new(1), [0, 0, 0])
                .unwrap()
        );
        let suspicious = registry.default_state("minecraft:suspicious_sand").unwrap();
        assert_eq!(world.states.get(&[0, 0, 0]), Some(&suspicious));
        assert_eq!(world.entities.len(), 1);
        let (pos, nbt) = &world.entities[0];
        assert_eq!(*pos, [0, 0, 0]);
        assert_eq!(
            nbt.get(&"id".into()),
            Some(&Tag::String("minecraft:chest".into()))
        );
        assert_eq!(
            nbt.get(&"LootTable".into()),
            Some(&Tag::String("minecraft:chests/igloo_chest".into()))
        );
    }
}
