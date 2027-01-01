//! NeoForge's built-in block and block-transformer data maps (`NeoForgeDataMaps`):
//! `neoforge:flammable`, `neoforge:oxidizables`, `neoforge:waxables`,
//! `neoforge:transformables`, and `neoforge:block_transform_appenders`, merged
//! from the world's data packs and mods' files as a mod's own data maps are.
use crate::game::ServerGame;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use sunrise_core::{identifier::Identifier, nbt::Tag};
use sunrise_gameplay_common::game::native_data_maps_common::{MapRegistries, load_maps};
use sunrise_sim::block_transform::{
    Transform, assemble_extra_transformers, parse_transform_bound, provider_bindings,
};
use sunrise_world::{
    level::{BlockMapValue, BlockMaps},
    registry::BlockRegistry,
};

/// The three block-behaviour maps, derived from the single built-in inventory.
const MAPS: [mod_api::__private::BuiltinDataMapSpec; 3] = [
    mod_api::__private::builtin_data_map("neoforge:flammable"),
    mod_api::__private::builtin_data_map("neoforge:oxidizables"),
    mod_api::__private::builtin_data_map("neoforge:waxables"),
];

const TRANSFORMABLES_SPEC: mod_api::__private::BuiltinDataMapSpec =
    mod_api::__private::builtin_data_map("neoforge:transformables");
const BLOCK_TRANSFORM_APPENDERS_SPEC: mod_api::__private::BuiltinDataMapSpec =
    mod_api::__private::builtin_data_map("neoforge:block_transform_appenders");
const TRANSFORMABLES_ID: &str = TRANSFORMABLES_SPEC.id;
const BLOCK_TRANSFORM_APPENDERS_ID: &str = BLOCK_TRANSFORM_APPENDERS_SPEC.id;

#[derive(Clone)]
enum TransformMapValue {
    Transformable(BTreeMap<String, Transform>),
    Appender(Vec<Transform>),
}

/// Loaded `neoforge:transformables` and `neoforge:block_transform_appenders` data maps
/// alongside the extra `Transform`s appended to each `BlockTransformer` in NeoForge's
/// `DataMapHooks.appendDatamapTransformers` order (appenders first, then transformables).
pub(in crate::game::server_side) struct LoadedTransformMaps {
    pub values: Vec<(&'static str, &'static str, Vec<(String, Tag)>)>,
    pub extra_transformers: HashMap<String, Vec<Transform>>,
}

/// Load `neoforge:transformables` (`minecraft:block`, `supports_tags = false`, map merger,
/// transformer-id partial remover) and `neoforge:block_transform_appenders`
/// (`minecraft:block_transformer`, list merger) reusing `block_transform::parse_transform`.
pub(in crate::game::server_side) fn load_transform_maps<'providers>(
    overlay: &sunrise_world::loot::PackOverlay<'_>,
    registries: &dyn MapRegistries,
    block_registry: &BlockRegistry,
    block_tags: Option<&HashMap<String, HashSet<String>>>,
    block_maps: Option<&BlockMaps>,
    named_providers: &dyn Fn(&str) -> Option<&'providers Value>,
    sound_exists: &dyn Fn(&str) -> bool,
) -> LoadedTransformMaps {
    let block_reg = Identifier::parse_namespaced(TRANSFORMABLES_SPEC.registry).unwrap();
    let transformer_reg =
        Identifier::parse_namespaced(BLOCK_TRANSFORM_APPENDERS_SPEC.registry).unwrap();
    let types = vec![
        Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "neoforge",
            block_reg,
            Identifier::parse_namespaced(TRANSFORMABLES_SPEC.id).unwrap(),
            mod_api::RawDataMap::new(TRANSFORMABLES_SPEC.registry, TRANSFORMABLES_SPEC.id)
                .supports_tags(false),
        )),
        Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "neoforge",
            transformer_reg,
            Identifier::parse_namespaced(BLOCK_TRANSFORM_APPENDERS_SPEC.id).unwrap(),
            mod_api::RawDataMap::new(
                BLOCK_TRANSFORM_APPENDERS_SPEC.registry,
                BLOCK_TRANSFORM_APPENDERS_SPEC.id,
            ),
        )),
    ];

    let Ok(bindings) = provider_bindings(block_registry, block_tags) else {
        return LoadedTransformMaps {
            values: vec![
                (
                    TRANSFORMABLES_SPEC.registry,
                    TRANSFORMABLES_SPEC.id,
                    Vec::new(),
                ),
                (
                    BLOCK_TRANSFORM_APPENDERS_SPEC.registry,
                    BLOCK_TRANSFORM_APPENDERS_SPEC.id,
                    Vec::new(),
                ),
            ],
            extra_transformers: HashMap::new(),
        };
    };

    let mut loaded = load_maps(
        &types,
        overlay,
        registries,
        |id, value| match id {
            TRANSFORMABLES_ID => {
                let Some(object) = value.as_object() else {
                    return Err("transformable must be an object".into());
                };
                let mut entries = BTreeMap::new(); // LOOKUP
                if let (Some(transformer), Some(data)) =
                    (object.get("transformer"), object.get("transform_data"))
                {
                    let raw_id = transformer
                        .as_str()
                        .ok_or("transformer must be a block transformer identifier")?;
                    let transformer_id = Identifier::parse(raw_id)
                        .map_err(|error| format!("transformer: {error}"))?
                        .to_string();
                    let parsed =
                        parse_transform_bound(data, &bindings, named_providers, sound_exists)?;
                    entries.insert(transformer_id, parsed);
                } else if let Some(transformers) = object.get("transformers") {
                    let Some(map) = transformers.as_object() else {
                        return Err("transformers must be an object".into());
                    };
                    for (raw_id, data) in map {
                        let transformer_id = Identifier::parse(raw_id)
                            .map_err(|error| format!("transformers.{raw_id}: {error}"))?
                            .to_string();
                        let parsed =
                            parse_transform_bound(data, &bindings, named_providers, sound_exists)?;
                        entries.insert(transformer_id, parsed);
                    }
                } else {
                    return Err(
                        "transformable requires {transformer, transform_data} or {transformers}"
                            .into(),
                    );
                }
                Ok(TransformMapValue::Transformable(entries))
            }
            BLOCK_TRANSFORM_APPENDERS_ID => {
                let Some(items) = value.as_array() else {
                    return Err("block_transform_appenders value must be an array".into());
                };
                let mut entries = Vec::with_capacity(items.len());
                for item in items {
                    let parsed =
                        parse_transform_bound(item, &bindings, named_providers, sound_exists)?;
                    entries.push(parsed);
                }
                Ok(TransformMapValue::Appender(entries))
            }
            _ => unreachable!("only transformables and block_transform_appenders are loaded here"),
        },
        |id, rem| match id {
            // NeoForge `Transformable.Remover.CODEC`: `ResourceKey.codec(Registries.BLOCK_TRANSFORMER)`.
            TRANSFORMABLES_ID => {
                let raw = rem.as_str().ok_or_else(|| {
                    "transformables remover must be a block transformer identifier".to_owned()
                })?;
                Ok(Identifier::parse(raw)
                    .map_err(|error| format!("transformables remover: {error}"))?
                    .to_string())
            }
            _ => Err("data map does not support partial removers".into()),
        },
        |_reg, _context, _entry, existing, incoming| match (existing, incoming) {
            (
                TransformMapValue::Transformable(existing),
                TransformMapValue::Transformable(incoming),
            ) => {
                let mut merged = existing.clone();
                for (k, v) in incoming {
                    merged.insert(k.clone(), v.clone());
                }
                Ok(TransformMapValue::Transformable(merged))
            }
            (TransformMapValue::Appender(existing), TransformMapValue::Appender(incoming)) => {
                let mut merged = existing.clone();
                merged.extend(incoming.iter().cloned());
                Ok(TransformMapValue::Appender(merged))
            }
            _ => Err("mismatched transform data map value kinds".into()),
        },
        |_reg, _context, _entry, existing, remover| match existing {
            TransformMapValue::Transformable(map) => {
                if !map.contains_key(remover) {
                    return Ok(Some(TransformMapValue::Transformable(map.clone())));
                }
                let mut reduced = map.clone();
                reduced.remove(remover);
                if reduced.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(TransformMapValue::Transformable(reduced)))
                }
            }
            TransformMapValue::Appender(_) => {
                Err("data map does not support partial removers".into())
            }
        },
    );

    let mut appender_tags = Vec::new();
    let mut appenders = Vec::new();
    if let Some(mut by_map) = loaded.remove("minecraft:block_transformer")
        && let Some(entries) = by_map.remove(BLOCK_TRANSFORM_APPENDERS_ID)
    {
        // ORDER-FREE: sorted keys
        for (transformer_id, value) in entries {
            if let TransformMapValue::Appender(items) = value {
                let tag = Tag::List(items.iter().map(Transform::to_tag).collect());
                appender_tags.push((transformer_id.clone(), tag));
                appenders.push((transformer_id, items));
            }
        }
    }

    let (oxidizables, waxables) = block_maps
        .map(BlockMaps::generated_axe_transforms)
        .unwrap_or((&[], &[]));

    let mut transformable_tags = Vec::new();
    let mut transformables = Vec::new();
    if let Some(mut by_map) = loaded.remove("minecraft:block")
        && let Some(entries) = by_map.remove(TRANSFORMABLES_ID)
    {
        // ORDER-FREE: sorted keys
        for (block_id, value) in entries {
            if let TransformMapValue::Transformable(map) = value {
                let tag = if map.len() == 1 {
                    let (id, transform) = map.iter().next().unwrap();
                    Tag::compound([
                        ("transformer", Tag::String(id.as_str().into())),
                        ("transform_data", transform.to_tag()),
                    ])
                } else {
                    let obj = Tag::compound(
                        map.iter()
                            .map(|(id, transform)| (id.as_str(), transform.to_tag())),
                    );
                    Tag::compound([("transformers", obj)])
                };
                transformable_tags.push((block_id, tag));
                transformables.extend(map);
            }
        }
    }

    let extra_transformers =
        assemble_extra_transformers(appenders, oxidizables, waxables, transformables, &bindings);

    LoadedTransformMaps {
        values: vec![
            ("minecraft:block", TRANSFORMABLES_ID, transformable_tags),
            (
                "minecraft:block_transformer",
                BLOCK_TRANSFORM_APPENDERS_ID,
                appender_tags,
            ),
        ],
        extra_transformers,
    }
}

/// Load the world's block maps. Resolve targets against `block_id` before merging each layer,
/// as NeoForge's `Waxable` and `Oxidizable` codecs do. The block id also orders inverse ties.
pub(in crate::game) fn load(
    overlay: &sunrise_world::loot::PackOverlay<'_>,
    registries: &dyn MapRegistries,
    block_id: impl Fn(&str) -> Option<u32>,
) -> Option<Arc<BlockMaps>> {
    let types: Vec<_> = MAPS
        .into_iter()
        .map(|spec| {
            Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
                "neoforge",
                Identifier::parse_namespaced(spec.registry).unwrap(),
                Identifier::parse_namespaced(spec.id).unwrap(),
                mod_api::RawDataMap::new(spec.registry, spec.id),
            ))
        })
        .collect();
    let mut maps = load_maps(
        &types,
        overlay,
        registries,
        |id, value| {
            let (field, is_oxidizable) = match id {
                "neoforge:flammable" => {
                    let read_odds = |field| {
                        value
                            .get(field)
                            .and_then(Value::as_i64)
                            .and_then(|odds| i32::try_from(odds).ok())
                            .ok_or_else(|| format!("expected an integer in {field}"))
                    };
                    return Ok(BlockMapValue::Flammable {
                        ignite_odds: read_odds("ignite_odds")?,
                        burn_odds: read_odds("burn_odds")?,
                    });
                }
                "neoforge:oxidizables" => ("next_oxidation_stage", true),
                "neoforge:waxables" => ("waxed", false),
                _ => unreachable!("only the built-in block map types are registered here"),
            };
            let generate_block_transform = match value.get("generate_block_transform") {
                None => true,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err("expected a boolean in generate_block_transform".into()),
            };
            let target = value
                .get(field)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("expected a block identifier in {field}"))?;
            let name = Identifier::parse(target)
                .map_err(|error| format!("{field}: {error}"))?
                .to_string();
            if block_id(&name).is_none() {
                return Err(format!("{field}: unknown block {name}"));
            }
            Ok(if is_oxidizable {
                BlockMapValue::Oxidizable {
                    next_oxidation_stage: name,
                    generate_block_transform,
                }
            } else {
                BlockMapValue::Waxable {
                    waxed: name,
                    generate_block_transform,
                }
            })
        },
        |_, _| -> Result<(), String> { Err("data map does not support partial removers".into()) },
        |_, _, _, _, incoming| Ok(incoming.clone()),
        |_, _, _, _, _| Err("data map does not support partial removers".into()),
    );
    let blocks = maps.remove("minecraft:block")?;
    let block_maps = BlockMaps::from_values(blocks.into_values().flatten(), |name| {
        block_id(name).unwrap_or(u32::MAX)
    });
    (!block_maps.is_empty()).then(|| Arc::new(block_maps))
}

impl ServerGame<'_> {
    /// Install the open world's tables' block maps, replacing the last
    /// load's: none for a world without tables.
    pub(in crate::game::server_side) fn install_block_maps(&self) {
        let maps = self
            .server
            .world_tables
            .0
            .as_ref()
            .and_then(|tables| tables.block_maps.clone());
        self.common.res.behaviours().set_block_maps(maps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sunrise_gameplay_common::game::native_data_maps_common::WorldRegistries;

    #[test]
    fn pack_files_give_the_block_maps() {
        let file = |value: serde_json::Value| vec![serde_json::to_vec(&value).unwrap()];
        let files = vec![
            (
                "data_maps/neoforge:block/flammable".to_owned(),
                file(json!({"values": {"minecraft:stone": {"ignite_odds": 5, "burn_odds": 20}}})),
            ),
            (
                "data_maps/neoforge:block/waxables".to_owned(),
                file(json!({"values": {
                    "test:tin": {"waxed": "test:waxed_tin"},
                    "minecraft:stone": {
                        "waxed": "test:waxed_tin",
                        "neoforge:conditions": [{"type": "neoforge:never"}]
                    }
                }})),
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let ids = ["minecraft:stone", "test:tin", "test:waxed_tin"].map(String::from);
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [("minecraft:block", ids.as_slice())],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let block_id = |name: &str| ids.iter().position(|id| id == name).map(|i| i as u32);
        let block_maps = load(&overlay, &registries, block_id).unwrap();
        assert_eq!(block_maps.flammable("minecraft:stone"), Some((5, 20)));
        assert_eq!(block_maps.waxed("test:tin"), Some("test:waxed_tin"));
        assert_eq!(block_maps.waxed("minecraft:stone"), None);
        assert_eq!(block_maps.next_oxidation("test:tin"), None);
        let none = load(
            &sunrise_world::loot::PackOverlay::NONE,
            &registries,
            block_id,
        );
        assert!(none.is_none());
    }

    #[test]
    fn an_undecodable_block_value_skips_the_entire_layer_even_with_replace() {
        let layers = |values: &[serde_json::Value]| {
            values
                .iter()
                .map(|value| serde_json::to_vec(value).unwrap())
                .collect::<Vec<_>>()
        };
        let files = vec![
            (
                "data_maps/neoforge:block/flammable".to_owned(),
                layers(&[
                    json!({"values": {"minecraft:stone": {"ignite_odds": 5, "burn_odds": 20}}}),
                    json!({"values": {"minecraft:stone": null}}),
                    json!({
                        "replace": true,
                        "values": {"test:tin": {"ignite_odds": 1, "burn_odds": 2}},
                        "remove": {"minecraft:stone": 1}
                    }),
                ]),
            ),
            (
                "data_maps/neoforge:block/oxidizables".to_owned(),
                layers(&[
                    json!({"values": {"test:tin": {"next_oxidation_stage": "test:weathered_tin"}}}),
                    json!({"replace": true, "values": {"test:tin": {
                        "next_oxidation_stage": "test:waxed_tin",
                        "generate_block_transform": "true"
                    }}}),
                ]),
            ),
            (
                "data_maps/neoforge:block/waxables".to_owned(),
                layers(&[
                    json!({"values": {"test:tin": {
                        "waxed": "test:waxed_tin", "generate_block_transform": false
                    }}}),
                    json!({"values": {"test:tin": {}}}),
                    json!({"replace": true, "values": {
                        "minecraft:stone": {"waxed": "test:waxed_tin"},
                        "test:tin": {"waxed": "test:not_registered"}
                    }}),
                ]),
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let ids = [
            "minecraft:stone",
            "test:tin",
            "test:weathered_tin",
            "test:waxed_tin",
        ]
        .map(String::from);
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [("minecraft:block", ids.as_slice())],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let block_id = |name: &str| ids.iter().position(|id| id == name).map(|i| i as u32);
        let block_maps = load(&overlay, &registries, block_id).unwrap();
        assert_eq!(block_maps.flammable("minecraft:stone"), Some((5, 20)));
        assert_eq!(block_maps.waxed("minecraft:stone"), None);
        assert_eq!(
            block_maps.next_oxidation("test:tin"),
            Some("test:weathered_tin")
        );
        assert_eq!(block_maps.waxed("test:tin"), Some("test:waxed_tin"));
    }

    #[test]
    fn block_maps_publish_and_sync_real_rows_across_reload() {
        use sunrise_core::nbt::Tag;
        use sunrise_gameplay_common::game::native_data_maps_common::DataMaps;

        let file = |value: serde_json::Value| vec![serde_json::to_vec(&value).unwrap()];
        let ids = [
            "minecraft:stone",
            "test:tin",
            "test:weathered_tin",
            "test:waxed_tin",
        ]
        .map(String::from);
        let items = sunrise_items::items::Items::empty();
        let block_id = |name: &str| ids.iter().position(|id| id == name).map(|i| i as u32);

        // Initial load: all three built-in block maps carry non-empty rows.
        let initial_files = vec![
            (
                "data_maps/neoforge:block/flammable".to_owned(),
                file(json!({"values": {"minecraft:stone": {"ignite_odds": 5, "burn_odds": 20}}})),
            ),
            (
                "data_maps/neoforge:block/oxidizables".to_owned(),
                file(
                    json!({"values": {"test:tin": {"next_oxidation_stage": "test:weathered_tin"}}}),
                ),
            ),
            (
                "data_maps/neoforge:block/waxables".to_owned(),
                file(json!({"values": {"test:tin": {"waxed": "test:waxed_tin"}}})),
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &initial_files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let registries = WorldRegistries::new(
            [("minecraft:block", ids.as_slice())],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let loaded = load(&overlay, &registries, block_id);
        let published = DataMaps::default().with_block_maps(loaded.as_deref());
        let snapshot = published.synced_snapshot();
        let block_sync = snapshot
            .registries
            .get("minecraft:block")
            .expect("minecraft:block synced rows");
        assert_eq!(
            block_sync.iter().find(|(id, _)| id == "neoforge:flammable"),
            Some(&(
                "neoforge:flammable".to_owned(),
                vec![(
                    "minecraft:stone".to_owned(),
                    Tag::compound([("ignite_odds", Tag::Int(5)), ("burn_odds", Tag::Int(20))]),
                )],
            ))
        );
        assert_eq!(
            block_sync
                .iter()
                .find(|(id, _)| id == "neoforge:oxidizables"),
            Some(&(
                "neoforge:oxidizables".to_owned(),
                vec![(
                    "test:tin".to_owned(),
                    Tag::compound([(
                        "next_oxidation_stage",
                        Tag::String("test:weathered_tin".into()),
                    )]),
                )],
            ))
        );
        assert_eq!(
            block_sync.iter().find(|(id, _)| id == "neoforge:waxables"),
            Some(&(
                "neoforge:waxables".to_owned(),
                vec![(
                    "test:tin".to_owned(),
                    Tag::compound([("waxed", Tag::String("test:waxed_tin".into()))]),
                )],
            ))
        );

        // Reload: replace waxables target and drop flammable/oxidizables.
        let reloaded_files = vec![(
            "data_maps/neoforge:block/waxables".to_owned(),
            file(json!({"values": {"minecraft:stone": {"waxed": "test:waxed_tin"}}})),
        )];
        let reloaded_overlay = sunrise_world::loot::PackOverlay {
            files: &reloaded_files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let reloaded = load(&reloaded_overlay, &registries, block_id);
        let republished = DataMaps::default().with_block_maps(reloaded.as_deref());
        let reloaded_snapshot = republished.synced_snapshot();
        let reloaded_block = reloaded_snapshot
            .registries
            .get("minecraft:block")
            .expect("reloaded minecraft:block synced rows");
        assert_eq!(
            reloaded_block
                .iter()
                .find(|(id, _)| id == "neoforge:flammable"),
            Some(&("neoforge:flammable".to_owned(), Vec::new()))
        );
        assert_eq!(
            reloaded_block
                .iter()
                .find(|(id, _)| id == "neoforge:oxidizables"),
            Some(&("neoforge:oxidizables".to_owned(), Vec::new()))
        );
        assert_eq!(
            reloaded_block
                .iter()
                .find(|(id, _)| id == "neoforge:waxables"),
            Some(&(
                "neoforge:waxables".to_owned(),
                vec![(
                    "minecraft:stone".to_owned(),
                    Tag::compound([("waxed", Tag::String("test:waxed_tin".into()))]),
                )],
            ))
        );
    }

    #[test]
    fn transformables_and_appenders_merge_partially_remove_enforce_no_tags_and_apply() {
        use sunrise_sim::block_transform::{Around, Transformers};
        use sunrise_world::chunk::BlockState;
        use sunrise_world::registry::BlockRegistry;

        let names = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:andesite",
            "minecraft:polished_andesite",
            "minecraft:cobblestone",
            "minecraft:quartz_block",
            "minecraft:chiseled_quartz_block",
        ];
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (*name, Tag::Int(i as i32))),
                ),
            ),
        ]))
        .unwrap();

        let rule = |from: &str, to: &str, sound: &str| {
            json!({
                "block_state_provider": {
                    "type": "minecraft:rule_based",
                    "rules": [{
                        "if_true": {
                            "type": "minecraft:matching_blocks",
                            "blocks": from
                        },
                        "then": { "id": to }
                    }]
                },
                "sound": sound
            })
        };

        let layers = |values: &[serde_json::Value]| {
            values
                .iter()
                .map(|value| serde_json::to_vec(value).unwrap())
                .collect::<Vec<_>>()
        };
        let files = vec![
            (
                "data_maps/neoforge:block/transformables".to_owned(),
                layers(&[
                    // Layer 1: single-form axe transform + disallowed #tag entry (must be ignored).
                    json!({
                        "values": {
                            "minecraft:andesite": {
                                "transformer": "minecraft:axe",
                                "transform_data": rule(
                                    "minecraft:andesite",
                                    "minecraft:polished_andesite",
                                    "minecraft:item.axe.strip"
                                )
                            },
                            "#test:stones": {
                                "transformer": "minecraft:axe",
                                "transform_data": rule(
                                    "minecraft:quartz_block",
                                    "minecraft:cobblestone",
                                    "minecraft:item.axe.strip"
                                )
                            }
                        }
                    }),
                    // Layer 2: merge shovel and hoe transforms onto minecraft:andesite (keeps axe too).
                    json!({
                        "values": {
                            "minecraft:andesite": {
                                "transformers": {
                                    "minecraft:shovel": rule(
                                        "minecraft:andesite",
                                        "minecraft:cobblestone",
                                        "minecraft:item.shovel.flatten"
                                    ),
                                    "minecraft:hoe": rule(
                                        "minecraft:andesite",
                                        "minecraft:cobblestone",
                                        "minecraft:item.hoe.till"
                                    )
                                }
                            }
                        }
                    }),
                    // Layer 3: partially remove only minecraft:shovel from minecraft:andesite.
                    json!({
                        "values": {},
                        "remove": {
                            "minecraft:andesite": "minecraft:shovel"
                        }
                    }),
                ]),
            ),
            (
                "data_maps/neoforge:block_transformer/block_transform_appenders".to_owned(),
                layers(&[
                    json!({
                        "values": {
                            // Overlaps base axe rule on stone (base must precede appender).
                            "minecraft:axe": [rule(
                                "minecraft:stone",
                                "minecraft:quartz_block",
                                "minecraft:item.axe.scrape"
                            )],
                            // First shovel layer handles quartz_block and overlaps layer 2 on andesite.
                            "minecraft:shovel": [
                                rule(
                                    "minecraft:quartz_block",
                                    "minecraft:chiseled_quartz_block",
                                    "minecraft:item.armor.equip_gold"
                                ),
                                rule(
                                    "minecraft:andesite",
                                    "minecraft:polished_andesite",
                                    "minecraft:item.shovel.flatten"
                                )
                            ],
                            // Overlaps transformables hoe rule on andesite (appender must precede transformable).
                            "minecraft:hoe": [rule(
                                "minecraft:andesite",
                                "minecraft:quartz_block",
                                "minecraft:item.hoe.till"
                            )]
                        }
                    }),
                    json!({
                        "values": {
                            "minecraft:shovel": [rule(
                                "minecraft:andesite",
                                "minecraft:cobblestone",
                                "minecraft:item.shovel.flatten"
                            )]
                        }
                    }),
                ]),
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let blocks = [
            "minecraft:stone",
            "minecraft:andesite",
            "minecraft:polished_andesite",
            "minecraft:cobblestone",
            "minecraft:quartz_block",
            "minecraft:chiseled_quartz_block",
        ]
        .map(String::from);
        let transformers_ids =
            ["minecraft:axe", "minecraft:shovel", "minecraft:hoe"].map(String::from);
        let mut items = sunrise_items::items::Items::empty();
        items.block_tags.insert(
            "test:stones".into(),
            ["minecraft:quartz_block".to_owned()].into_iter().collect(),
        );
        let registries = WorldRegistries::new(
            [
                ("minecraft:block", blocks.as_slice()),
                ("minecraft:block_transformer", transformers_ids.as_slice()),
            ],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );

        let loaded = load_transform_maps(
            &overlay,
            &registries,
            &registry,
            None,
            None,
            &|_| None,
            &|_| true,
        );

        // Published neoforge:transformables rows directly reflect merge + partial removal + no-tag refusal.
        let (_, _, transformable_rows) = loaded
            .values
            .iter()
            .find(|(reg, id, _)| *reg == "minecraft:block" && *id == "neoforge:transformables")
            .expect("published transformables map");
        assert_eq!(
            transformable_rows
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>(),
            vec!["minecraft:andesite"],
            "disallowed #test:stones tag entry must not appear in published transformables"
        );
        let Some(andesite_transformers) = transformable_rows[0].1.get("transformers") else {
            panic!("expected merged transformers compound on minecraft:andesite");
        };
        assert!(andesite_transformers.get("minecraft:axe").is_some());
        assert!(andesite_transformers.get("minecraft:hoe").is_some());
        assert!(
            andesite_transformers.get("minecraft:shovel").is_none(),
            "partial removal must delete minecraft:shovel from published transformables"
        );

        struct SingleBlock(&'static str);
        impl Around for SingleBlock {
            fn state(&self, _offset: [i32; 3]) -> BlockState {
                BlockState {
                    name: self.0.to_owned(),
                    properties: Default::default(),
                }
            }
        }

        let base_axe = json!([rule(
            "minecraft:stone",
            "minecraft:cobblestone",
            "minecraft:item.axe.strip"
        )]);
        let transformers = Transformers::build([("minecraft:axe", &base_axe)], &registry)
            .unwrap()
            .with_extra(loaded.extra_transformers, None);

        // Base transformer rule precedes appender on overlapping stone input.
        let (_, t, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:axe",
                "up",
                &SingleBlock("minecraft:stone"),
            )
            .expect("base axe rule applies");
        assert_eq!(state.name, "minecraft:cobblestone");
        assert_eq!(t.sound, "minecraft:item.axe.strip");

        // Axe on andesite -> polished_andesite (kept after shovel partial removal).
        let (_, t, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:axe",
                "up",
                &SingleBlock("minecraft:andesite"),
            )
            .expect("axe transformable applies");
        assert_eq!(state.name, "minecraft:polished_andesite");
        assert_eq!(t.sound, "minecraft:item.axe.strip");

        // Axe on quartz_block -> None (#test:stones tag entry was ignored).
        assert!(
            transformers
                .apply(
                    &items,
                    &registry,
                    "minecraft:axe",
                    "up",
                    &SingleBlock("minecraft:quartz_block"),
                )
                .is_none()
        );

        // Shovel appender layer 1 applies to quartz_block and precedes layer 2 on andesite.
        let (_, t, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:shovel",
                "up",
                &SingleBlock("minecraft:quartz_block"),
            )
            .expect("first shovel appender layer applies");
        assert_eq!(state.name, "minecraft:chiseled_quartz_block");
        assert_eq!(t.sound, "minecraft:item.armor.equip_gold");

        let (_, _, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:shovel",
                "up",
                &SingleBlock("minecraft:andesite"),
            )
            .expect("first shovel appender layer beats second on overlap");
        assert_eq!(state.name, "minecraft:polished_andesite");

        // Hoe appender precedes transformables on overlapping andesite input.
        let (_, _, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:hoe",
                "up",
                &SingleBlock("minecraft:andesite"),
            )
            .expect("hoe appender precedes transformable");
        assert_eq!(state.name, "minecraft:quartz_block");
    }

    #[test]
    fn out_of_range_predicate_offset_in_upper_layer_preserves_valid_lower_layer() {
        use sunrise_sim::block_transform::{Around, Transformers};
        use sunrise_world::chunk::BlockState;
        use sunrise_world::registry::BlockRegistry;

        let names = [
            "minecraft:air",
            "minecraft:andesite",
            "minecraft:cobblestone",
        ];
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (*name, Tag::Int(i as i32))),
                ),
            ),
        ]))
        .unwrap();
        let layers = |values: &[serde_json::Value]| {
            values
                .iter()
                .map(|value| serde_json::to_vec(value).unwrap())
                .collect::<Vec<_>>()
        };
        let files = vec![(
            "data_maps/neoforge:block_transformer/block_transform_appenders".to_owned(),
            layers(&[
                json!({
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": {
                                "type": "minecraft:rule_based",
                                "rules": [{
                                    "if_true": {
                                        "type": "minecraft:matching_blocks",
                                        "blocks": "minecraft:andesite",
                                        "offset": [0, 0, 0]
                                    },
                                    "then": { "id": "minecraft:cobblestone" }
                                }]
                            },
                            "sound": "minecraft:item.shovel.flatten"
                        }]
                    }
                }),
                json!({
                    "replace": true,
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": {
                                "type": "minecraft:rule_based",
                                "rules": [{
                                    "if_true": {
                                        "type": "minecraft:matching_blocks",
                                        "blocks": "minecraft:andesite",
                                        "offset": [17, 0, 0]
                                    },
                                    "then": { "id": "minecraft:air" }
                                }]
                            },
                            "sound": "minecraft:item.shovel.flatten"
                        }]
                    }
                }),
            ]),
        )];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let blocks = names.map(String::from);
        let transformer_ids = ["minecraft:shovel"].map(String::from);
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [
                ("minecraft:block", blocks.as_slice()),
                ("minecraft:block_transformer", transformer_ids.as_slice()),
            ],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let loaded = load_transform_maps(
            &overlay,
            &registries,
            &registry,
            None,
            None,
            &|_| None,
            &|_| true,
        );
        struct SingleBlock(&'static str);
        impl Around for SingleBlock {
            fn state(&self, _offset: [i32; 3]) -> BlockState {
                BlockState {
                    name: self.0.to_owned(),
                    properties: Default::default(),
                }
            }
        }
        let transformers = Transformers::default().with_extra(loaded.extra_transformers, None);
        let (_, _, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:shovel",
                "up",
                &SingleBlock("minecraft:andesite"),
            )
            .expect("valid lower layer must survive refused upper layer with out-of-range offset");
        assert_eq!(state.name, "minecraft:cobblestone");
    }

    #[test]
    fn transform_decode_resolves_named_providers_refuses_bad_predicates_or_sounds_and_accepts_ignored_null()
     {
        use sunrise_sim::block_transform::{Around, Transformers};
        use sunrise_world::chunk::BlockState;
        use sunrise_world::registry::BlockRegistry;

        let names = [
            "minecraft:air",
            "minecraft:andesite",
            "minecraft:cobblestone",
        ];
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (*name, Tag::Int(i as i32))),
                ),
            ),
        ]))
        .unwrap();
        let named_provider = json!({
            "type": "minecraft:rule_based",
            "fallback": {
                "type": "minecraft:simple",
                "state": "minecraft:cobblestone"
            },
            "rules": [{
                "if_true": {
                    "type": "minecraft:matching_blocks",
                    "blocks": "minecraft:andesite"
                },
                "then": {
                    "type": "minecraft:rule_based",
                    "rules": [{
                        "if_true": {
                            "type": "minecraft:matching_blocks",
                            "blocks": "minecraft:cobblestone"
                        },
                        "then": { "id": "minecraft:air" }
                    }]
                }
            }]
        });
        let named_providers =
            |id: &str| (id == "test:andesite_to_cobble").then_some(&named_provider);
        let sound_exists = |id: &str| id == "minecraft:item.shovel.flatten";
        let layers = |values: &[serde_json::Value]| {
            values
                .iter()
                .map(|value| serde_json::to_vec(value).unwrap())
                .collect::<Vec<_>>()
        };
        let files = vec![(
            "data_maps/neoforge:block_transformer/block_transform_appenders".to_owned(),
            layers(&[
                // Layer 1: valid named provider reference (with matched-rule exhaustion +
                // fallback `minecraft:simple`), unqualified canonical sound, and ignored null field.
                json!({
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": "test:andesite_to_cobble",
                            "sound": "item.shovel.flatten",
                            "unused_comment": null
                        }]
                    }
                }),
                // Layer 2: unregistered predicate block must refuse the replacing layer atomically.
                json!({
                    "replace": true,
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": {
                                "type": "minecraft:rule_based",
                                "rules": [{
                                    "if_true": {
                                        "type": "minecraft:matching_blocks",
                                        "blocks": "minecraft:nonexistent_block"
                                    },
                                    "then": { "id": "minecraft:air" }
                                }]
                            },
                            "sound": "minecraft:item.shovel.flatten"
                        }]
                    }
                }),
                // Layer 3: unknown sound holder must refuse the replacing layer atomically.
                json!({
                    "replace": true,
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": "test:andesite_to_cobble",
                            "sound": "minecraft:nonexistent_sound"
                        }]
                    }
                }),
            ]),
        )];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let blocks = names.map(String::from);
        let transformer_ids = ["minecraft:shovel"].map(String::from);
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [
                ("minecraft:block", blocks.as_slice()),
                ("minecraft:block_transformer", transformer_ids.as_slice()),
            ],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let loaded = load_transform_maps(
            &overlay,
            &registries,
            &registry,
            None,
            None,
            &named_providers,
            &sound_exists,
        );
        struct SingleBlock(&'static str);
        impl Around for SingleBlock {
            fn state(&self, _offset: [i32; 3]) -> BlockState {
                BlockState {
                    name: self.0.to_owned(),
                    properties: Default::default(),
                }
            }
        }
        let transformers = Transformers::default().with_extra(loaded.extra_transformers, None);
        let (_, t, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:shovel",
                "up",
                &SingleBlock("minecraft:andesite"),
            )
            .expect("named provider transform must survive refused bad-block/bad-sound layers");
        assert_eq!(state.name, "minecraft:cobblestone");
        assert_eq!(t.sound, "minecraft:item.shovel.flatten");
    }

    #[test]
    fn generate_block_transform_flag_and_order_between_appenders_and_transformables() {
        use sunrise_sim::block_transform::{Around, Transformers};
        use sunrise_world::chunk::BlockState;
        use sunrise_world::registry::BlockRegistry;

        let names = [
            "minecraft:air",
            "test:tin",
            "test:weathered_tin",
            "test:no_gen_tin",
            "test:weathered_no_gen_tin",
            "test:appender_win",
            "test:transformable_lose",
        ];
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (*name, Tag::Int(i as i32))),
                ),
            ),
        ]))
        .unwrap();
        let file = |v: serde_json::Value| vec![serde_json::to_vec(&v).unwrap()];
        let files = vec![
            (
                "data_maps/neoforge:block/oxidizables".to_owned(),
                file(json!({
                    "values": {
                        "test:tin": { "next_oxidation_stage": "test:weathered_tin" },
                        "test:no_gen_tin": {
                            "next_oxidation_stage": "test:weathered_no_gen_tin",
                            "generate_block_transform": false
                        }
                    }
                })),
            ),
            (
                "data_maps/neoforge:block/transformables".to_owned(),
                file(json!({
                    "values": {
                        "test:weathered_tin": {
                            "transformer": "minecraft:axe",
                            "transform_data": {
                                "block_state_provider": {
                                    "type": "minecraft:rule_based",
                                    "rules": [{
                                        "if_true": {
                                            "type": "minecraft:matching_blocks",
                                            "blocks": "test:weathered_tin"
                                        },
                                        "then": { "id": "test:transformable_lose" }
                                    }]
                                },
                                "sound": "minecraft:item.axe.strip"
                            }
                        }
                    }
                })),
            ),
        ];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let blocks = names.map(String::from);
        let transformer_ids = ["minecraft:axe"].map(String::from);
        let items = sunrise_items::items::Items::empty();
        let ids = [
            ("minecraft:block", blocks.as_slice()),
            ("minecraft:block_transformer", transformer_ids.as_slice()),
        ];
        let registries =
            WorldRegistries::new(ids, None, &items, std::path::Path::new(""), &overlay);
        let block_id = |name: &str| blocks.iter().position(|id| id == name).map(|i| i as u32);
        let block_maps = load(&overlay, &registries, block_id).unwrap();
        let loaded = load_transform_maps(
            &overlay,
            &registries,
            &registry,
            None,
            Some(&block_maps),
            &|_| None,
            &|_| true,
        );
        struct SingleBlock(&'static str);
        impl Around for SingleBlock {
            fn state(&self, _: [i32; 3]) -> BlockState {
                BlockState {
                    name: self.0.to_owned(),
                    properties: Default::default(),
                }
            }
        }
        let transformers = Transformers::default().with_extra(loaded.extra_transformers, None);

        // 1. generate_block_transform=false does NOT scrape with an axe.
        assert!(
            transformers
                .apply(
                    &items,
                    &registry,
                    "minecraft:axe",
                    "up",
                    &SingleBlock("test:weathered_no_gen_tin"),
                )
                .is_none()
        );

        // 2. Generated rule precedes neoforge:transformables on test:weathered_tin.
        let (_, t, state) = transformers
            .apply(
                &items,
                &registry,
                "minecraft:axe",
                "up",
                &SingleBlock("test:weathered_tin"),
            )
            .expect("generated rule applies before transformables");
        assert_eq!(state.name, "test:tin");
        assert_eq!(t.particle, "scrape");
        assert_eq!(t.damage, 1);

        // 3. Adding an appender on minecraft:axe precedes the generated rule.
        let mut with_appender = files;
        with_appender.push((
            "data_maps/neoforge:block_transformer/block_transform_appenders".to_owned(),
            file(json!({
                "values": {
                    "minecraft:axe": [{
                        "block_state_provider": {
                            "type": "minecraft:rule_based",
                            "rules": [{
                                "if_true": {
                                    "type": "minecraft:matching_blocks",
                                    "blocks": "test:weathered_tin"
                                },
                                "then": { "id": "test:appender_win" }
                            }]
                        },
                        "sound": "minecraft:item.axe.strip"
                    }]
                }
            })),
        ));
        let overlay2 = sunrise_world::loot::PackOverlay {
            files: &with_appender,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let registries =
            WorldRegistries::new(ids, None, &items, std::path::Path::new(""), &overlay2);
        let loaded2 = load_transform_maps(
            &overlay2,
            &registries,
            &registry,
            None,
            Some(&block_maps),
            &|_| None,
            &|_| true,
        );
        let transformers2 = Transformers::default().with_extra(loaded2.extra_transformers, None);
        let (_, _, state) = transformers2
            .apply(
                &items,
                &registry,
                "minecraft:axe",
                "up",
                &SingleBlock("test:weathered_tin"),
            )
            .expect("appender must precede generated rule");
        assert_eq!(state.name, "test:appender_win");
    }

    #[test]
    fn nested_ignored_null_inside_provider_projects_and_applies_without_panicking() {
        use sunrise_sim::block_transform::{Around, Transformers, parse_transform_tag};
        use sunrise_world::chunk::BlockState;
        use sunrise_world::registry::BlockRegistry;

        let names = ["minecraft:air", "minecraft:stone", "minecraft:dirt"];
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(sunrise_core::version::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|name| Tag::compound([("id", Tag::String((*name).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, name)| (*name, Tag::Int(i as i32))),
                ),
            ),
        ]))
        .unwrap();
        let files = vec![(
            "data_maps/neoforge:block_transformer/block_transform_appenders".to_owned(),
            vec![
                serde_json::to_vec(&json!({
                    "values": {
                        "minecraft:shovel": [{
                            "block_state_provider": {
                                "type": "minecraft:rule_based",
                                "ignored_top": null,
                                "rules": [{
                                    "ignored_rule": [null],
                                    "if_true": {
                                        "type": "minecraft:matching_blocks",
                                        "blocks": "minecraft:stone",
                                        "ignored_pred": {"nested": null}
                                    },
                                    "then": { "id": "minecraft:dirt", "ignored_state": null }
                                }]
                            },
                            "sound": "minecraft:item.shovel.flatten"
                        }]
                    }
                }))
                .unwrap(),
            ],
        )];
        let overlay = sunrise_world::loot::PackOverlay {
            files: &files,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let blocks = ["minecraft:stone", "minecraft:dirt"].map(String::from);
        let transformers_ids = ["minecraft:shovel"].map(String::from);
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [
                ("minecraft:block", blocks.as_slice()),
                ("minecraft:block_transformer", transformers_ids.as_slice()),
            ],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let loaded = load_transform_maps(
            &overlay,
            &registries,
            &registry,
            None,
            None,
            &|_| None,
            &|_| true,
        );
        let (_, _, appender_rows) = loaded
            .values
            .iter()
            .find(|(_, id, _)| *id == BLOCK_TRANSFORM_APPENDERS_ID)
            .expect("published appender rows");
        assert_eq!(appender_rows.len(), 1);
        let Tag::List(ref projected) = appender_rows[0].1 else {
            panic!("expected list tag");
        };
        let round_tripped = parse_transform_tag(&projected[0], &registry).unwrap();
        struct Stone;
        impl Around for Stone {
            fn state(&self, _: [i32; 3]) -> BlockState {
                BlockState {
                    name: "minecraft:stone".into(),
                    properties: Default::default(),
                }
            }
        }
        let transformers = Transformers::default().with_extra(
            HashMap::from([("minecraft:shovel".into(), vec![round_tripped])]),
            None,
        );
        let (_, _, state) = transformers
            .apply(&items, &registry, "minecraft:shovel", "up", &Stone)
            .expect("nested-null provider must round-trip and apply");
        assert_eq!(state.name, "minecraft:dirt");
    }
}
