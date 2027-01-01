//! Data maps for native mods (`docs/modding/src/how-to/items/data-maps.md`): values a data pack
//! attaches to the entries of a registry, under the maps a mod registered during startup
//! (`Registrar::register_data_map` / `Registrar::register_data_map_by_name`). Vanilla has no
//! data maps; the contract is NeoForge's `DataMapType` / `AdvancedDataMapType`: files at
//! `data/<map namespace>/data_maps/<registry folder>/<map path>.json` hold
//! `replace`, `values` (entry ids and `#tags` to values, each value optionally
//! guarded by its own `neoforge:conditions` and optional per-entry `replace`) and `remove`
//! (full or partial removers), merged in pack order via the map's merger. A registry's folder
//! is its path for a `minecraft` registry and `<namespace>/<path>` otherwise. Any registry
//! the game names takes maps: built in, the packs' and content mods', custom static registries,
//! and the datapack registries mods declare. The files are the world's data packs' and
//! what mods contribute through `native_data_pack_files` (key
//! `data_maps/<ns>:<registry folder>/<map path>`), merged each time the
//! server's tables are built: a world's first open and every `/reload`.
use crate::game::ServerGame;

/// The winning JSON by registry, then map id, then entry id in sorted order.
#[cfg(test)]
pub(in crate::game) type MergedDataMaps = LoadedMaps<Value>;

#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use sunrise_core::identifier::Identifier;
#[cfg(test)]
use sunrise_gameplay_common::game::native_data_maps_common::{
    LoadedMaps, MapRegistries, load_maps,
};

/// Merge the types' raw JSON values in unit tests that do not test a specific codec.
#[cfg(test)]
fn load_json_maps(
    types: &[Arc<mod_api::__private::RegisteredDataMap>],
    overlay: &sunrise_world::loot::PackOverlay<'_>,
    registries: &dyn MapRegistries,
) -> MergedDataMaps {
    load_maps(
        types,
        overlay,
        registries,
        |_, value| Ok(value.clone()),
        |_, rem| Ok(rem.clone()),
        |_, _, _, _, incoming| Ok(incoming.clone()),
        |_, _, _, _, _| Err("data map does not support partial removers".into()),
    )
}

impl ServerGame<'_> {
    /// Tell the mods the data maps of every registry with a type were merged
    /// (`DataMapsUpdatedEvent`), once the server's tables hold them.
    pub(in crate::game::server_side) fn announce_data_maps_updated(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        cause: mod_api::DataMapsUpdateCause,
    ) {
        for registry in self.server.data_map_registries.clone() {
            self.native_data_maps_updated(lp, &registry, cause);
        }
    }
}

use sunrise_gameplay_common::game::native_hooks::data_maps_updated::GameHooks as _;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use sunrise_core::nbt::Tag;
    use sunrise_gameplay_common::game::native_data_maps_common::{DataMaps, WorldRegistries};

    #[test]
    fn data_map_read_refuses_lossy_payloads_instead_of_successful_substitutes() {
        let registries =
            Fixture::with(&[("minecraft:item", "minecraft:logs", &["minecraft:oak_log"])]);
        for value in [
            json!(null),
            json!({"nested": [null]}),
            json!(9223372036854775809_u64),
            json!(u64::MAX),
        ] {
            let layers = files(&[(
                "data_maps/test:item/map",
                &[
                    json!({"values": {"minecraft:stick": 7, "minecraft:coal": 3}}),
                    json!({
                        "replace": true,
                        "values": {"minecraft:oak_log": 4, "minecraft:stone": value.clone()},
                        "remove": ["minecraft:coal"]
                    }),
                    json!({
                        "replace": true,
                        "values": {"#minecraft:logs": value}
                    }),
                    json!({"values": {"minecraft:birch_log": 6}}),
                ],
            )]);
            let maps = DataMaps::load(
                &[ty("test:map", "minecraft:item")],
                &sunrise_world::loot::PackOverlay {
                    files: &layers,
                    ..sunrise_world::loot::PackOverlay::default()
                },
                &registries,
            );
            assert_eq!(
                maps.value("minecraft:item", "test:map", "minecraft:stick"),
                Ok(Some(&Tag::Int(7)))
            );
            assert_eq!(
                maps.value("minecraft:item", "test:map", "minecraft:coal"),
                Ok(Some(&Tag::Int(3)))
            );
            assert_eq!(
                maps.value("minecraft:item", "test:map", "minecraft:oak_log"),
                Ok(None)
            );
            assert_eq!(
                maps.value("minecraft:item", "test:map", "minecraft:stone"),
                Ok(None)
            );
            assert_eq!(
                maps.value("minecraft:item", "test:map", "minecraft:birch_log"),
                Ok(Some(&Tag::Int(6)))
            );
            let expected = [
                ("minecraft:birch_log".to_owned(), Tag::Int(6)),
                ("minecraft:coal".to_owned(), Tag::Int(3)),
                ("minecraft:stick".to_owned(), Tag::Int(7)),
            ];
            assert_eq!(
                maps.entries("minecraft:item", "test:map"),
                Ok(expected.as_slice())
            );
        }
    }

    #[test]
    fn builtin_store_is_registered_without_mod_types() {
        let builtin = super::super::neoforge_mob_maps::load(
            &sunrise_world::loot::PackOverlay::NONE,
            |_| None,
            |_, _| true,
        )
        .unwrap();
        let maps = DataMaps::default().with_builtins(builtin);
        assert_eq!(maps.registries().len(), 5);
        assert_eq!(
            maps.value(
                "minecraft:item",
                "neoforge:villager_compostables",
                "minecraft:wheat_seeds"
            ),
            Ok(Some(&Tag::compound([(
                "can_villager_compost",
                Tag::Byte(1)
            )])))
        );
    }

    /// Registries for tests: items, blocks and entity types; entity type ids
    /// listed, item and block ids not, and the tags given by registry.
    #[derive(Default)]
    struct Fixture {
        tags: HashMap<(&'static str, &'static str), Vec<&'static str>>,
    }
    impl Fixture {
        fn with(tags: &[(&'static str, &'static str, &[&'static str])]) -> Self {
            Self {
                tags: tags
                    .iter()
                    .map(|(registry, tag, members)| ((*registry, *tag), members.to_vec()))
                    .collect(),
            }
        }
    }
    impl MapRegistries for Fixture {
        fn known(&self, registry: &str) -> bool {
            ["minecraft:item", "minecraft:block", "minecraft:entity_type"].contains(&registry)
        }
        fn contains(&self, registry: &str, entry: &str) -> bool {
            registry != "minecraft:entity_type"
                || [
                    "minecraft:pig",
                    "minecraft:stray",
                    "minecraft:skeleton",
                    "minecraft:cow",
                ]
                .contains(&entry)
        }
        fn tag(&self, registry: &str, tag: &str) -> Option<Vec<String>> {
            self.tags
                .get(&(registry, tag))
                .map(|members| members.iter().map(|m| (*m).to_owned()).collect())
        }
    }

    fn ty(id: &str, registry: &str) -> Arc<mod_api::__private::RegisteredDataMap> {
        Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced(registry).unwrap(),
            Identifier::parse_namespaced(id).unwrap(),
            mod_api::RawDataMap::new(registry, id),
        ))
    }

    fn files(list: &[(&str, &[Value])]) -> Vec<(String, Vec<Vec<u8>>)> {
        list.iter()
            .map(|(key, versions)| {
                (
                    (*key).to_owned(),
                    versions
                        .iter()
                        .map(|v| v.to_string().into_bytes())
                        .collect(),
                )
            })
            .collect()
    }

    fn load(files: &[(String, Vec<Vec<u8>>)]) -> MergedDataMaps {
        let registries = Fixture::with(&[(
            "minecraft:item",
            "minecraft:logs",
            &["minecraft:oak_log", "minecraft:birch_log"],
        )]);
        load_json_maps(
            &[ty("mymod:fuel", "minecraft:item")],
            &sunrise_world::loot::PackOverlay {
                files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &registries,
        )
    }

    fn get<'a>(maps: &'a MergedDataMaps, entry: &str) -> Option<&'a Value> {
        maps["minecraft:item"]["mymod:fuel"].get(entry)
    }

    #[test]
    fn a_value_reads_as_nbt_and_a_map_no_mod_registered_is_refused() {
        let f = files(&[
            (
                "data_maps/mymod:item/fuel",
                &[json!({"values": {
                    "minecraft:coal": 1600,
                    "minecraft:stick": {"burn": 3_000_000_000_i64}
                }})],
            ),
            (
                "data_maps/minecraft:item/fuel",
                &[json!({"values": {
                    "minecraft:coal": 800
                }})],
            ),
        ]);
        let maps = DataMaps::load(
            &[
                ty("mymod:fuel", "minecraft:item"),
                ty("minecraft:fuel", "minecraft:item"),
            ],
            &sunrise_world::loot::PackOverlay {
                files: &f,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        let value =
            |registry: &str, type_id: &str, entry: &str| maps.value(registry, type_id, entry);
        assert_eq!(
            value("minecraft:item", "mymod:fuel", "minecraft:coal"),
            Ok(Some(&Tag::Int(1600)))
        );
        assert_eq!(
            value("minecraft:item", "mymod:fuel", "minecraft:stick"),
            Ok(Some(&Tag::Compound(
                [("burn".into(), Tag::Long(3_000_000_000))]
                    .into_iter()
                    .collect()
            )))
        );
        assert_eq!(
            value("minecraft:item", "mymod:fuel", "minecraft:stone"),
            Ok(None)
        );
        assert_eq!(
            value("minecraft:item", "minecraft:fuel", "minecraft:coal"),
            Ok(Some(&Tag::Int(800)))
        );
        assert_eq!(
            value("minecraft:block", "mymod:fuel", "minecraft:coal"),
            Err(mod_api::DataMapError::UnknownType)
        );
        assert_eq!(
            value("minecraft:item", "mymod:other", "minecraft:coal"),
            Err(mod_api::DataMapError::UnknownType)
        );
    }

    #[test]
    fn registries_with_a_type_are_listed_once_in_id_order() {
        let maps = DataMaps::load(
            &[
                ty("mymod:b", "minecraft:block"),
                ty("mymod:a", "minecraft:item"),
                ty("mymod:c", "minecraft:block"),
                ty("mymod:d", "test:nowhere"),
            ],
            &sunrise_world::loot::PackOverlay::NONE,
            &Fixture::default(),
        );
        assert_eq!(maps.registries(), ["minecraft:block", "minecraft:item"]);
    }

    #[test]
    fn a_map_on_any_registry_resolves_ids_tags_and_lists_whole() {
        // `minecraft:ghost` is not in the fixture's entity types: a tag naming
        // an id the registry doesn't hold publishes nothing for it.
        let registries = Fixture::with(&[(
            "minecraft:entity_type",
            "minecraft:skeletons",
            &["minecraft:skeleton", "minecraft:stray", "minecraft:ghost"],
        )]);
        let f = files(&[(
            "data_maps/test:entity_type/weight",
            &[json!({"values": {
                "pig": 3,
                "#skeletons": 5,
                "minecraft:missing": 9
            }})],
        )]);
        let maps = DataMaps::load(
            &[ty("test:weight", "minecraft:entity_type")],
            &sunrise_world::loot::PackOverlay {
                files: &f,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &registries,
        );
        let value = |entry| maps.value("minecraft:entity_type", "test:weight", entry);
        let pig = value("minecraft:pig").unwrap().unwrap();
        assert_eq!(pig, &Tag::Int(3));
        assert_eq!(value("minecraft:stray"), Ok(Some(&Tag::Int(5))));
        assert_eq!(value("minecraft:cow"), Ok(None));
        // An id the registry doesn't hold is skipped.
        assert_eq!(value("minecraft:missing"), Ok(None));
        // A tag member the registry doesn't hold is skipped with the plain ids.
        assert_eq!(value("minecraft:ghost"), Ok(None));
        let entries = maps
            .entries("minecraft:entity_type", "test:weight")
            .unwrap();
        assert_eq!(
            entries,
            &[
                ("minecraft:pig".to_owned(), Tag::Int(3)),
                ("minecraft:skeleton".to_owned(), Tag::Int(5)),
                ("minecraft:stray".to_owned(), Tag::Int(5)),
            ]
        );
        assert!(std::ptr::eq(pig, &entries[0].1));
        assert_eq!(maps.registries(), ["minecraft:entity_type"]);
    }

    /// A mod-declared datapack registry the command ids do not list is checked
    /// against the world's loaded entries; a registry with no source of ids
    /// still accepts an entry, as before.
    #[test]
    fn a_declared_datapack_registry_rejects_unknown_ids() {
        // The declaration the process reads, as a registering mod's would be.
        mod_api::__private::install_process_datapack_registry_declarations(vec![
            mod_api::DatapackRegistryDeclaration {
                mod_id: "example".into(),
                key: "example:spell".into(),
                fields: vec![mod_api::DatapackField::required(
                    "power",
                    mod_api::DatapackFieldKind::Int { min: 0, max: 100 },
                )],
                sync: mod_api::DatapackRegistrySync::Required,
            },
        ]);
        let set = mod_api::DatapackRegistrySet::with_entries_for_testing(
            "example:spell",
            &["example:fire"],
        );
        let items = sunrise_items::items::Items::empty();
        let registries = WorldRegistries::new(
            [],
            Some(&set),
            &items,
            std::path::Path::new("unused"),
            &sunrise_world::loot::PackOverlay::NONE,
        );
        assert!(
            !registries.contains("example:spell", "example:ice"),
            "an id the world never loaded is refused"
        );
        assert!(registries.contains("example:spell", "example:fire"));
        // No source of ids, no refusal: a typed registry the sync did not
        // list (the ids branch above covers the listed ones).
        assert!(registries.contains("minecraft:some_typed", "whatever"));
    }

    #[test]
    fn a_value_counts_only_when_its_own_conditions_hold() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[json!({"values": {
                "minecraft:coal": 1,
                "minecraft:stick": {"neoforge:conditions": [
                    {"type": "neoforge:mod_loaded", "modid": "absent"}], "value": 2},
                "minecraft:planks": {"neoforge:conditions": [
                    {"type": "neoforge:always"}], "value": 3},
                "minecraft:coal_block": {"neoforge:conditions": [
                    {"type": "neoforge:always"}], "neoforge:value": 9},
                "minecraft:kelp": {"neoforge:conditions": [
                    {"type": "neoforge:always"}], "burn": 2}
            }})],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!(1)));
        assert_eq!(get(&maps, "minecraft:stick"), None);
        assert_eq!(get(&maps, "minecraft:planks"), Some(&json!(3)));
        assert_eq!(get(&maps, "minecraft:coal_block"), Some(&json!(9)));
        assert_eq!(get(&maps, "minecraft:kelp"), Some(&json!({"burn": 2})));
    }

    /// A value's own conditions are NeoForge's element conditions: a Fabric key there is
    /// ordinary data of the value, never evaluated (Fabric has no data maps).
    #[test]
    fn a_values_fabric_key_is_ordinary_data() {
        let value = json!({"fabric:load_conditions": {"condition": "fabric:false"}, "burn": 4});
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[json!({"values": {"minecraft:cod": value}})],
        )]);
        assert_eq!(get(&load(&f), "minecraft:cod"), Some(&value));
    }

    #[test]
    fn values_attach_to_entries_and_to_every_member_of_a_tag() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[json!({"values": {
                "minecraft:coal": {"burn": 1600},
                "stick": 100,
                "#minecraft:logs": {"burn": 300}
            }})],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!({"burn": 1600})));
        // An id without a namespace is a `minecraft` one.
        assert_eq!(get(&maps, "minecraft:stick"), Some(&json!(100)));
        assert_eq!(get(&maps, "minecraft:oak_log"), Some(&json!({"burn": 300})));
        assert_eq!(
            get(&maps, "minecraft:birch_log"),
            Some(&json!({"burn": 300}))
        );
        assert_eq!(get(&maps, "minecraft:stone"), None);
    }

    #[test]
    fn a_bad_value_condition_does_not_replace_or_apply_any_values_in_its_layer() {
        let layers = files(&[(
            "data_maps/mymod:item/fuel",
            &[
                json!({"values":{"minecraft:stick":2,"minecraft:coal":3}}),
                json!({"replace":true,"values":{"minecraft:oak_log":4,"minecraft:planks":{
                "value":5,"neoforge:conditions":[{"type":"neoforge:not","value":{"type":"minecraft:missing"}}]
            }},"remove":["minecraft:coal"]}),
                json!({"values":{"minecraft:birch_log":6}}),
            ],
        )]);
        let maps = load(&layers);
        assert_eq!(get(&maps, "minecraft:stick"), Some(&json!(2)));
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!(3)));
        assert_eq!(get(&maps, "minecraft:oak_log"), None);
        assert_eq!(get(&maps, "minecraft:planks"), None);
        assert_eq!(get(&maps, "minecraft:birch_log"), Some(&json!(6)));
    }

    #[test]
    fn a_malformed_layer_envelope_preserves_earlier_values() {
        let lower = json!({"values": {"minecraft:coal": 10}});
        for invalid in [
            json!({"replace": true, "values": {}, "remove": false}),
            json!({"replace": "true", "values": {"minecraft:coal": 20}}),
            json!({"values": {"minecraft:coal": 20}, "remove": ["minecraft:coal", {"key": false}]}),
        ] {
            let files = files(&[("data_maps/mymod:item/fuel", &[lower.clone(), invalid])]);
            assert_eq!(get(&load(&files), "minecraft:coal"), Some(&json!(10)));
        }
    }

    #[test]
    fn a_newer_file_overrides_and_replace_clears_what_came_before() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[
                json!({"values": {"minecraft:coal": 1, "minecraft:stick": 2}}),
                json!({"values": {"minecraft:coal": 10}}),
            ],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!(10)));
        assert_eq!(get(&maps, "minecraft:stick"), Some(&json!(2)));
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[
                json!({"values": {"minecraft:coal": 1, "minecraft:stick": 2}}),
                json!({"replace": true, "values": {"minecraft:coal": 10}}),
            ],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!(10)));
        assert_eq!(get(&maps, "minecraft:stick"), None);
    }

    #[test]
    fn remove_takes_entries_and_tags_away_after_the_files_own_values() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[
                json!({"values": {"#minecraft:logs": 5, "minecraft:coal": 1}}),
                // The file's own value for coal is attached, then removed.
                json!({"values": {"minecraft:coal": 9}, "remove": ["minecraft:coal", "#minecraft:logs"]}),
            ],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), None);
        assert_eq!(get(&maps, "minecraft:oak_log"), None);
    }

    #[test]
    fn the_wrapper_form_gives_its_value_and_a_plain_object_is_a_value() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[json!({"values": {
                "minecraft:coal": {"value": {"burn": 3}, "replace": true},
                "minecraft:stick": {"value": 1, "other": 2}
            }})],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!({"burn": 3})));
        // More than `value` and `replace`: the object is the data.
        assert_eq!(
            get(&maps, "minecraft:stick"),
            Some(&json!({"value": 1, "other": 2}))
        );
    }

    #[test]
    fn a_bad_file_is_skipped_alone_and_bad_types_are_left_out() {
        let mut f = files(&[(
            "data_maps/mymod:item/fuel",
            &[json!({"values": {"minecraft:coal": 1}})],
        )]);
        f[0].1.insert(0, b"{nope".to_vec());
        f[0].1
            .push(json!({"nothing": true}).to_string().into_bytes());
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:coal"), Some(&json!(1)));
        let mc_files = files(&[(
            "data_maps/minecraft:item/fuel",
            &[json!({"values": {"minecraft:coal": 2}})],
        )]);
        let maps = load_json_maps(
            &[
                ty("minecraft:fuel", "minecraft:item"),
                ty("mymod:x", "test:nowhere"),
                ty("mymod:a", "minecraft:block"),
                ty("mymod:a", "minecraft:block"),
            ],
            &sunrise_world::loot::PackOverlay {
                files: &mc_files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        // Both valid types are accepted (minecraft:fuel on item, mymod:a once on block);
        // unknown registries and duplicate registrations are left out.
        assert_eq!(maps.len(), 2);
        let items = &maps["minecraft:item"];
        assert_eq!(items.len(), 1);
        assert_eq!(
            items["minecraft:fuel"].get("minecraft:coal"),
            Some(&json!(2))
        );
        let blocks = &maps["minecraft:block"];
        assert_eq!(blocks.len(), 1);
        assert!(blocks["mymod:a"].is_empty());
    }

    #[test]
    fn top_level_conditions_do_not_suppress_map_layers() {
        let f = files(&[(
            "data_maps/mymod:item/fuel",
            &[
                json!({"values":{"minecraft:coal":1}}),
                json!({"neoforge:conditions":[{"type":"neoforge:never"}],"replace":true,"values":{
                    "minecraft:stick":2,
                    "minecraft:coal":{"neoforge:conditions":[{"type":"neoforge:never"}],"value":3}
                }}),
            ],
        )]);
        let maps = load(&f);
        assert_eq!(get(&maps, "minecraft:stick"), Some(&json!(2)));
        assert!(get(&maps, "minecraft:coal").is_none());
    }

    #[test]
    fn block_maps_read_the_block_tags() {
        let registries =
            Fixture::with(&[("minecraft:block", "minecraft:logs", &["minecraft:oak_log"])]);
        let f = files(&[(
            "data_maps/mymod:block/hardness",
            &[json!({"values": {"#minecraft:logs": 2}})],
        )]);
        let maps = load_json_maps(
            &[ty("mymod:hardness", "minecraft:block")],
            &sunrise_world::loot::PackOverlay {
                files: &f,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &registries,
        );
        let map = &maps["minecraft:block"]["mymod:hardness"];
        assert_eq!(map.get("minecraft:oak_log"), Some(&json!(2)));
    }

    #[test]
    fn empty_loaded_biome_registry_rejects_data_map_targets() {
        let biome_registry = sunrise_sim::lan::data::BIOME_REGISTRY;
        let command_biomes = [String::from("minecraft:plains")];
        let items = sunrise_items::items::Items::empty();
        let f = files(&[(
            "data_maps/mymod:worldgen/biome/climate",
            &[json!({"values": {
                "minecraft:plains": 1,
                "test:marsh": 2
            }})],
        )]);
        let overlay = sunrise_world::loot::PackOverlay {
            files: &f,
            ..sunrise_world::loot::PackOverlay::default()
        };

        // An explicitly empty loaded biome table must reject every target even when
        // the command registry still lists biome ids.
        let empty = WorldRegistries::new(
            [(biome_registry, command_biomes.as_slice())],
            None,
            &items,
            std::path::Path::new("unused"),
            &overlay,
        )
        .with_biome_keys(&[]);
        assert!(!empty.contains(biome_registry, "minecraft:plains"));
        let maps = DataMaps::load(&[ty("mymod:climate", biome_registry)], &overlay, &empty);
        assert_eq!(
            maps.value(biome_registry, "mymod:climate", "minecraft:plains"),
            Ok(None)
        );
        assert_eq!(maps.entries(biome_registry, "mymod:climate"), Ok(&[][..]));

        // Authoritative loaded biome keys override the command registry for populated tables too.
        let loaded_keys = [mod_api::BiomeKey::parse("test:marsh").unwrap()];
        let loaded = WorldRegistries::new(
            [(biome_registry, command_biomes.as_slice())],
            None,
            &items,
            std::path::Path::new("unused"),
            &overlay,
        )
        .with_biome_keys(&loaded_keys);
        let maps = DataMaps::load(&[ty("mymod:climate", biome_registry)], &overlay, &loaded);
        assert_eq!(
            maps.value(biome_registry, "mymod:climate", "minecraft:plains"),
            Ok(None)
        );
        assert_eq!(
            maps.value(biome_registry, "mymod:climate", "test:marsh"),
            Ok(Some(&Tag::Int(2)))
        );
    }

    #[test]
    fn custom_merge_combines_layers_and_entry_replace_bypasses_merge() {
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:tags_list").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:tags_list").merge(
                |_, _, existing, incoming| match (existing, incoming) {
                    (Tag::List(a), Tag::List(b)) => {
                        let mut combined = a.clone();
                        combined.extend(b.iter().cloned());
                        Ok(Tag::List(combined))
                    }
                    _ => Err("expected lists".into()),
                },
            ),
        ));
        let layers = files(&[(
            "data_maps/test:item/tags_list",
            &[
                json!({"values": {
                    "minecraft:coal": [1, 2],
                    "minecraft:stick": [10]
                }}),
                json!({"values": {
                    "minecraft:coal": [3],
                    "minecraft:stick": {"value": [20], "replace": true}
                }}),
            ],
        )]);
        let maps = DataMaps::load(
            &[reg],
            &sunrise_world::loot::PackOverlay {
                files: &layers,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        assert_eq!(
            maps.value("minecraft:item", "test:tags_list", "minecraft:coal"),
            Ok(Some(&Tag::List(vec![
                Tag::Int(1),
                Tag::Int(2),
                Tag::Int(3)
            ])))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:tags_list", "minecraft:stick"),
            Ok(Some(&Tag::List(vec![Tag::Int(20)])))
        );
    }

    /// Merge expands populated and bound-empty tags, validates direct IDs, and keeps unresolved values.
    #[test]
    fn merge_expands_a_tag_value_through_the_loads_tag_view() {
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:embers").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:embers").merge(
                |context, _, existing, incoming| {
                    let registry = context.registry();
                    let (Some(mut members), Some(more)) = (
                        context.holder_set(registry, existing),
                        context.holder_set(registry, incoming),
                    ) else {
                        return Ok(Tag::List(vec![existing.clone(), incoming.clone()]));
                    };
                    for member in more {
                        if !members.contains(&member) {
                            members.push(member);
                        }
                    }
                    Ok(Tag::List(
                        members
                            .iter()
                            .map(|member| Tag::String(member.as_str().into()))
                            .collect(),
                    ))
                },
            ),
        ));
        let layers = files(&[(
            "data_maps/test:item/embers",
            &[
                json!({"values": {
                    "minecraft:coal": "#minecraft:logs",
                    "minecraft:stick": "#minecraft:logs",
                    "minecraft:charcoal": "#test:empty",
                    "minecraft:flint": "#minecraft:logs"
                }}),
                json!({"values": {
                    "minecraft:coal": "minecraft:stone",
                    "minecraft:stick": "#minecraft:planks",
                    "minecraft:charcoal": "minecraft:stone",
                    "minecraft:flint": "test:missing_item"
                }}),
            ],
        )]);
        let mut items = sunrise_items::items::Items::empty();
        items.set_tags(
            sunrise_items::items::TagRegistry::Item,
            HashMap::from([
                (
                    "minecraft:logs".to_owned(),
                    vec![
                        "minecraft:oak_log".to_owned(),
                        "minecraft:birch_log".to_owned(),
                    ],
                ),
                ("test:empty".to_owned(), Vec::new()),
            ]),
        );
        let item_ids = [
            "minecraft:coal",
            "minecraft:stick",
            "minecraft:charcoal",
            "minecraft:flint",
            "minecraft:stone",
            "minecraft:oak_log",
            "minecraft:birch_log",
        ]
        .map(String::from);
        let overlay = sunrise_world::loot::PackOverlay {
            files: &layers,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let registries = WorldRegistries::new(
            [("minecraft:item", item_ids.as_slice())],
            None,
            &items,
            std::path::Path::new(""),
            &overlay,
        );
        let maps = DataMaps::load(&[reg], &overlay, &registries);
        assert_eq!(
            maps.value("minecraft:item", "test:embers", "minecraft:coal"),
            Ok(Some(&Tag::List(vec![
                Tag::String("minecraft:oak_log".into()),
                Tag::String("minecraft:birch_log".into()),
                Tag::String("minecraft:stone".into()),
            ])))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:embers", "minecraft:stick"),
            Ok(Some(&Tag::List(vec![
                Tag::String("#minecraft:logs".into()),
                Tag::String("#minecraft:planks".into()),
            ])))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:embers", "minecraft:charcoal"),
            Ok(Some(&Tag::List(vec![Tag::String(
                "minecraft:stone".into()
            )])))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:embers", "minecraft:flint"),
            Ok(Some(&Tag::List(vec![
                Tag::String("#minecraft:logs".into()),
                Tag::String("test:missing_item".into()),
            ])))
        );
    }

    /// A cross-registry map resolves tags and direct IDs against the value registry from the same candidate snapshot.
    #[test]
    fn cross_registry_merge_resolves_value_registry_from_same_snapshot() {
        let module_reg = Identifier::parse_namespaced("mekanism:module").unwrap();
        let value_reg = module_reg.clone();
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "mekanism",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("mekanism:supported_modules").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "mekanism:supported_modules").merge(
                move |context, _, existing, incoming| {
                    let (Some(mut members), Some(more)) = (
                        context.holder_set(&value_reg, existing),
                        context.holder_set(&value_reg, incoming),
                    ) else {
                        return Ok(Tag::List(vec![existing.clone(), incoming.clone()]));
                    };
                    for member in more {
                        if !members.contains(&member) {
                            members.push(member);
                        }
                    }
                    Ok(Tag::List(
                        members
                            .iter()
                            .map(|member| Tag::String(member.as_str().into()))
                            .collect(),
                    ))
                },
            ),
        ));
        let layers = files(&[(
            "data_maps/mekanism:item/supported_modules",
            &[
                json!({"values": {
                    "minecraft:iron_helmet": "#mekanism:shared",
                    "minecraft:gold_helmet": "#mekanism:empty_modules",
                    "minecraft:diamond_helmet": "#mekanism:shared",
                    "minecraft:netherite_helmet": "#mekanism:shared",
                    "minecraft:leather_helmet": "#mekanism:shared"
                }}),
                json!({"values": {
                    "minecraft:iron_helmet": "mekanism:energy_unit",
                    "minecraft:gold_helmet": "mekanism:energy_unit",
                    "minecraft:diamond_helmet": "#mekanism:missing_modules",
                    "minecraft:netherite_helmet": "mekanism:missing_unit",
                    "minecraft:leather_helmet": "minecraft:iron_helmet"
                }}),
            ],
        )]);
        let mut items = sunrise_items::items::Items::empty();
        items.set_tags(
            sunrise_items::items::TagRegistry::Item,
            HashMap::from([(
                "mekanism:shared".to_owned(),
                vec!["minecraft:stick".to_owned()],
            )]),
        );
        let mut view = sunrise_gameplay_common::game::load_conditions::RegistryView::default();
        view.ids.insert(
            "minecraft:item".to_owned(),
            [
                "minecraft:iron_helmet",
                "minecraft:gold_helmet",
                "minecraft:diamond_helmet",
                "minecraft:netherite_helmet",
                "minecraft:leather_helmet",
                "minecraft:stick",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        view.ids.insert(
            module_reg.to_string(),
            [
                "mekanism:jetpack_unit",
                "mekanism:vision_unit",
                "mekanism:energy_unit",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
        let mut pack_tags = sunrise_gameplay_common::game::native_data_maps_common::PackTags::new();
        pack_tags.insert(
            module_reg.to_string(),
            HashMap::from([
                (
                    "mekanism:shared".to_owned(),
                    [
                        "mekanism:jetpack_unit".to_owned(),
                        "mekanism:vision_unit".to_owned(),
                    ]
                    .into_iter()
                    .collect(),
                ),
                ("mekanism:empty_modules".to_owned(), Default::default()),
            ]),
        );
        let overlay = sunrise_world::loot::PackOverlay {
            files: &layers,
            ..sunrise_world::loot::PackOverlay::default()
        };
        let registries = WorldRegistries::new([], None, &items, std::path::Path::new(""), &overlay)
            .with_candidate(&view, &pack_tags);
        let maps = DataMaps::load(&[reg], &overlay, &registries);
        assert_eq!(
            maps.value(
                "minecraft:item",
                "mekanism:supported_modules",
                "minecraft:iron_helmet"
            ),
            Ok(Some(&Tag::List(vec![
                Tag::String("mekanism:jetpack_unit".into()),
                Tag::String("mekanism:vision_unit".into()),
                Tag::String("mekanism:energy_unit".into()),
            ])))
        );
        assert_eq!(
            maps.value(
                "minecraft:item",
                "mekanism:supported_modules",
                "minecraft:gold_helmet"
            ),
            Ok(Some(&Tag::List(vec![Tag::String(
                "mekanism:energy_unit".into()
            )])))
        );
        assert_eq!(
            maps.value(
                "minecraft:item",
                "mekanism:supported_modules",
                "minecraft:diamond_helmet"
            ),
            Ok(Some(&Tag::List(vec![
                Tag::String("#mekanism:shared".into()),
                Tag::String("#mekanism:missing_modules".into()),
            ])))
        );
        assert_eq!(
            maps.value(
                "minecraft:item",
                "mekanism:supported_modules",
                "minecraft:netherite_helmet"
            ),
            Ok(Some(&Tag::List(vec![
                Tag::String("#mekanism:shared".into()),
                Tag::String("mekanism:missing_unit".into()),
            ])))
        );
        assert_eq!(
            maps.value(
                "minecraft:item",
                "mekanism:supported_modules",
                "minecraft:leather_helmet"
            ),
            Ok(Some(&Tag::List(vec![
                Tag::String("#mekanism:shared".into()),
                Tag::String("minecraft:iron_helmet".into()),
            ])))
        );
    }

    /// Reloading updated tags and emptying a tag by removal updates partial-remover tag resolution cleanly.
    #[test]
    fn reload_and_partial_remover_resolve_updated_tags_and_emptied_tags() {
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:allowed").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:allowed").remove_partial(
                |context, _, existing, remover| {
                    let registry = context.registry();
                    let Some(current) = context.holder_set(registry, existing) else {
                        return Ok(Some(Tag::String("unresolved_existing".into())));
                    };
                    let Some(drop) = context.holder_set(registry, remover) else {
                        return Ok(Some(Tag::String("unresolved_remover".into())));
                    };
                    let kept: Vec<Tag> = current
                        .into_iter()
                        .filter(|id| !drop.contains(id))
                        .map(|id| Tag::String(id.as_str().into()))
                        .collect();
                    Ok((!kept.is_empty()).then_some(Tag::List(kept)))
                },
            ),
        ));
        let item_ids = [
            "minecraft:coal",
            "minecraft:stick",
            "minecraft:flint",
            "minecraft:oak_log",
            "minecraft:birch_log",
            "minecraft:spruce_log",
        ]
        .map(String::from);
        let load_with_tags = |tag_files: &[(&str, &[Value])]| {
            let mut all_layers = files(&[(
                "data_maps/test:item/allowed",
                &[
                    json!({"values": {
                        "minecraft:coal": ["minecraft:oak_log", "minecraft:birch_log", "minecraft:spruce_log"],
                        "minecraft:stick": ["minecraft:spruce_log"],
                        "minecraft:flint": ["minecraft:oak_log"]
                    }}),
                    json!({
                        "values": {},
                        "remove": {
                            "minecraft:coal": "#test:removable",
                            "minecraft:stick": "#test:emptied",
                            "minecraft:flint": "#test:missing"
                        }
                    }),
                ],
            )]);
            all_layers.extend(files(tag_files));
            let overlay = sunrise_world::loot::PackOverlay {
                files: &all_layers,
                ..sunrise_world::loot::PackOverlay::default()
            };
            let bound =
                sunrise_world::tag_layers::load(std::path::Path::new(""), "item", &overlay, |id| {
                    item_ids.iter().any(|known| known == id)
                })
                .unwrap();
            let mut items = sunrise_items::items::Items::empty();
            items.set_tags(sunrise_items::items::TagRegistry::Item, bound);
            let registries = WorldRegistries::new(
                [("minecraft:item", item_ids.as_slice())],
                None,
                &items,
                std::path::Path::new(""),
                &overlay,
            );
            DataMaps::load(&[Arc::clone(&reg)], &overlay, &registries)
        };

        let initial = load_with_tags(&[
            (
                "tags/test:item/removable",
                &[json!({"values": ["minecraft:oak_log", "minecraft:birch_log"]})],
            ),
            (
                "tags/test:item/emptied",
                &[json!({"values": ["minecraft:spruce_log"]})],
            ),
        ]);
        assert_eq!(
            initial.value("minecraft:item", "test:allowed", "minecraft:coal"),
            Ok(Some(&Tag::List(vec![Tag::String(
                "minecraft:spruce_log".into()
            )])))
        );
        assert_eq!(
            initial.value("minecraft:item", "test:allowed", "minecraft:stick"),
            Ok(None)
        );
        assert_eq!(
            initial.value("minecraft:item", "test:allowed", "minecraft:flint"),
            Ok(Some(&Tag::String("unresolved_remover".into())))
        );

        let reloaded = load_with_tags(&[
            (
                "tags/test:item/removable",
                &[
                    json!({"values": ["minecraft:oak_log", "minecraft:birch_log"]}),
                    json!({"values": [], "remove": ["minecraft:oak_log"]}),
                ],
            ),
            (
                "tags/test:item/emptied",
                &[
                    json!({"values": ["minecraft:spruce_log"]}),
                    json!({"values": [], "remove": ["minecraft:spruce_log"]}),
                ],
            ),
        ]);
        assert_eq!(
            reloaded.value("minecraft:item", "test:allowed", "minecraft:coal"),
            Ok(Some(&Tag::List(vec![
                Tag::String("minecraft:oak_log".into()),
                Tag::String("minecraft:spruce_log".into()),
            ])))
        );
        assert_eq!(
            reloaded.value("minecraft:item", "test:allowed", "minecraft:stick"),
            Ok(Some(&Tag::List(vec![Tag::String(
                "minecraft:spruce_log".into()
            )])))
        );
        assert_eq!(
            reloaded.value("minecraft:item", "test:allowed", "minecraft:flint"),
            Ok(Some(&Tag::String("unresolved_remover".into())))
        );
    }

    #[test]
    fn partial_removers_support_object_and_array_of_objects_forms() {
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:bag").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:bag").remove_partial(
                |_, _, existing, remover| match (existing, remover) {
                    (Tag::List(items), Tag::Int(drop_val)) => {
                        let kept: Vec<Tag> = items
                            .iter()
                            .filter(|item| !matches!(item, Tag::Int(v) if v == drop_val))
                            .cloned()
                            .collect();
                        if kept.is_empty() {
                            Ok(None)
                        } else {
                            Ok(Some(Tag::List(kept)))
                        }
                    }
                    _ => Err("expected list and int remover".into()),
                },
            ),
        ));
        let layers = files(&[(
            "data_maps/test:item/bag",
            &[
                json!({"values": {
                    "minecraft:coal": [1, 2],
                    "minecraft:stick": [5],
                    "minecraft:iron_ingot": [7, 8]
                }}),
                // Object-form remove: reduces coal, fully removes stick (returns Ok(None)).
                json!({
                    "values": {},
                    "remove": {
                        "minecraft:coal": 1,
                        "minecraft:stick": 5
                    }
                }),
                // Array-of-objects remove: reduces iron_ingot.
                json!({
                    "values": {},
                    "remove": [
                        {"key": "minecraft:iron_ingot", "remover": 7}
                    ]
                }),
            ],
        )]);
        let maps = DataMaps::load(
            &[reg],
            &sunrise_world::loot::PackOverlay {
                files: &layers,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        assert_eq!(
            maps.value("minecraft:item", "test:bag", "minecraft:coal"),
            Ok(Some(&Tag::List(vec![Tag::Int(2)])))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:bag", "minecraft:stick"),
            Ok(None)
        );
        assert_eq!(
            maps.value("minecraft:item", "test:bag", "minecraft:iron_ingot"),
            Ok(Some(&Tag::List(vec![Tag::Int(8)])))
        );
    }

    #[test]
    fn supports_tags_false_ignores_tag_entries_and_keeps_direct_entries() {
        let registries =
            Fixture::with(&[("minecraft:item", "minecraft:logs", &["minecraft:oak_log"])]);
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:direct_only").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:direct_only").supports_tags(false),
        ));
        let layers = files(&[(
            "data_maps/test:item/direct_only",
            &[json!({"values": {
                "#minecraft:logs": 99,
                "minecraft:coal": 42
            }})],
        )]);
        let maps = DataMaps::load(
            &[reg],
            &sunrise_world::loot::PackOverlay {
                files: &layers,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &registries,
        );
        assert_eq!(
            maps.value("minecraft:item", "test:direct_only", "minecraft:oak_log"),
            Ok(None)
        );
        assert_eq!(
            maps.value("minecraft:item", "test:direct_only", "minecraft:coal"),
            Ok(Some(&Tag::Int(42)))
        );
    }

    #[test]
    fn invalid_remover_json_rejects_file_atomically() {
        let reg = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "test",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("test:atomic").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "test:atomic")
                .remove_partial(|_, _, _, _| Ok(None)),
        ));
        let layers = files(&[(
            "data_maps/test:item/atomic",
            &[
                json!({"values": {"minecraft:coal": 10}}),
                json!({
                    "replace": true,
                    "values": {"minecraft:stick": 20},
                    "remove": {"minecraft:coal": null}
                }),
            ],
        )]);
        let maps = DataMaps::load(
            &[reg],
            &sunrise_world::loot::PackOverlay {
                files: &layers,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        // Second layer was rejected atomically due to `null` remover: earlier layer survives.
        assert_eq!(
            maps.value("minecraft:item", "test:atomic", "minecraft:coal"),
            Ok(Some(&Tag::Int(10)))
        );
        assert_eq!(
            maps.value("minecraft:item", "test:atomic", "minecraft:stick"),
            Ok(None)
        );
    }

    #[test]
    fn merger_and_remover_panics_are_contained_and_poison_only_that_map() {
        let panic_merge_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_ref = Arc::clone(&panic_merge_calls);
        let panicking = Arc::new(mod_api::__private::RegisteredDataMap::from_raw(
            "panicker",
            Identifier::parse_namespaced("minecraft:item").unwrap(),
            Identifier::parse_namespaced("panicker:bad_merge").unwrap(),
            mod_api::RawDataMap::new("minecraft:item", "panicker:bad_merge").merge(
                move |_, _, _, _| {
                    calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    panic!("boom in data map merger");
                },
            ),
        ));
        let healthy = ty("healthy:good", "minecraft:item");
        let layers = files(&[
            (
                "data_maps/panicker:item/bad_merge",
                &[
                    json!({"values": {"minecraft:coal": 1, "minecraft:stick": 2}}),
                    json!({"values": {"minecraft:coal": 99, "minecraft:stick": 88}}),
                ],
            ),
            (
                "data_maps/healthy:item/good",
                &[json!({"values": {"minecraft:coal": 7}})],
            ),
        ]);
        let maps = DataMaps::load(
            &[panicking, healthy],
            &sunrise_world::loot::PackOverlay {
                files: &layers,
                ..sunrise_world::loot::PackOverlay::default()
            },
            &Fixture::default(),
        );
        // Merger panicked once and was poisoned for subsequent entries; earlier layer survived.
        assert_eq!(
            panic_merge_calls.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            maps.value("minecraft:item", "panicker:bad_merge", "minecraft:coal"),
            Ok(Some(&Tag::Int(1)))
        );
        assert_eq!(
            maps.value("minecraft:item", "panicker:bad_merge", "minecraft:stick"),
            Ok(Some(&Tag::Int(2)))
        );
        assert_eq!(
            maps.value("minecraft:item", "healthy:good", "minecraft:coal"),
            Ok(Some(&Tag::Int(7)))
        );
    }
}
