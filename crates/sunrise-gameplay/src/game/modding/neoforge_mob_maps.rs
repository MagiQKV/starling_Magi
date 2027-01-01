//! Build a complete immutable builtin generation alongside its common-store values.
use crate::game::ServerGame;
use indexmap::IndexSet;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use sunrise_core::{identifier::Identifier, nbt::Tag};
use sunrise_gameplay_common::game::native_data_maps_common::Loaded;
use sunrise_sim::neoforge_mob_maps::{self as builtin, BuiltinMap, Kind, MAPS, NeoForgeMobMaps};

type Tags = HashMap<String, HashSet<String>>;

/// A registry's bound tags, read as each tag's member ids: the items' own tag sets and the
/// world packs' ordered ones both serve a built-in data map.
pub(in crate::game::server_side) trait TagMembers {
    fn members<'s>(&'s self, tag: &str) -> Box<dyn Iterator<Item = &'s String> + 's>;
}
impl TagMembers for Tags {
    fn members<'s>(&'s self, tag: &str) -> Box<dyn Iterator<Item = &'s String> + 's> {
        Box::new(self.get(tag).into_iter().flatten())
    }
}
impl TagMembers for HashMap<String, IndexSet<String>> {
    fn members<'s>(&'s self, tag: &str) -> Box<dyn Iterator<Item = &'s String> + 's> {
        Box::new(self.get(tag).into_iter().flatten())
    }
}

struct Loader<'a, 'p> {
    definition: BuiltinMap,
    id: Identifier,
    overlay: &'a sunrise_world::loot::PackOverlay<'p>,
    tags: &'a dyn TagMembers,
    known: &'a dyn Fn(&str, &str) -> bool,
    snapshot: &'a mut NeoForgeMobMaps,
}
impl Loader<'_, '_> {
    fn encode_values<T>(
        &self,
        values: &BTreeMap<String, T>, // LOOKUP
        encode: impl Fn(&T) -> Tag,
    ) -> BTreeMap<String, Tag> {
        let field = self.definition.kind.field();
        values
            .iter()
            .map(|(id, value)| {
                let tag = if matches!(self.definition.kind, Kind::MonsterRoomMobs) {
                    // NeoForge `MonsterRoomMob.WEIGHT_CODEC` encodes the scalar int weight
                    // directly for both stored and synced representations.
                    encode(value)
                } else {
                    Tag::compound([(field, encode(value))])
                };
                (id.clone(), tag)
            })
            .collect()
    }
    fn install_and_encode<T>(
        &mut self,
        values: BTreeMap<String, T>, // LOOKUP
        applied: bool,
        install: impl FnOnce(&mut NeoForgeMobMaps, BTreeMap<String, T>), // LOOKUP
        encode: impl Fn(&T) -> Tag,
    ) -> BTreeMap<String, Tag> {
        let encoded = self.encode_values(&values, encode);
        if applied {
            install(self.snapshot, values);
        }
        encoded
    }
    fn merge<T: Clone>(
        &mut self,
        codec: impl Fn(&Value) -> Result<T, String>,
        install: impl FnOnce(&mut NeoForgeMobMaps, BTreeMap<String, T>), // LOOKUP
        encode: impl Fn(&T) -> Tag,
    ) -> Result<BTreeMap<String, Tag>, String> {
        let definition = self.definition;
        let base = builtin::vanilla_layer(definition.kind)
            .into_iter()
            .map(|(id, raw)| {
                codec(&raw)
                    .map(|value| (id, value))
                    .map_err(|error| format!("{} vanilla seed: {error}", definition.id))
            })
            .collect::<Result<_, _>>()?;
        let tags = self.tags;
        let (values, applied) = super::data_map_files::load(
            &self.id,
            definition.registry,
            base,
            self.overlay,
            move |tag| tags.members(tag),
            |raw| codec(super::data_map_files::entry_value(raw)?),
            |id| (self.known)(definition.registry, id),
        );
        Ok(self.install_and_encode(values, applied, install, encode))
    }
    fn merge_number<T: Clone + PartialEq>(
        &mut self,
        codec: impl Fn(&serde_json::value::RawValue) -> Result<T, String>,
        install: impl FnOnce(&mut NeoForgeMobMaps, BTreeMap<String, T>) -> Result<(), String>,
        encode: impl Fn(&T) -> Tag,
        install_only_if_changed: bool,
    ) -> Result<BTreeMap<String, Tag>, String> {
        let definition = self.definition;
        let field = definition.kind.field();
        let base: BTreeMap<String, T> = builtin::vanilla_layer(definition.kind) // LOOKUP
            .into_iter()
            .map(|(id, raw)| {
                let number = serde_json::value::RawValue::from_string(raw[field].to_string())
                    .expect("static JSON number");
                codec(&number)
                    .map(|value| (id, value))
                    .map_err(|error| format!("{} vanilla seed: {error}", definition.id))
            })
            .collect::<Result<_, _>>()?;
        let tags = self.tags;
        let (values, applied) = super::data_map_files::load_numeric(
            &self.id,
            definition.registry,
            base.clone(),
            self.overlay,
            move |tag| tags.members(tag),
            super::data_map_files::NumberCodec {
                field,
                decode: codec,
            },
            |id| (self.known)(definition.registry, id),
        );
        let should_install = if install_only_if_changed {
            values != base
        } else {
            applied
        };
        let encoded = self.encode_values(&values, encode);
        if should_install {
            install(self.snapshot, values)?;
        }
        Ok(encoded)
    }
}
pub(in crate::game::server_side) fn load<'a>(
    overlay: &sunrise_world::loot::PackOverlay<'_>,
    tags: impl Fn(&str) -> Option<&'a dyn TagMembers>,
    known: impl Fn(&str, &str) -> bool,
) -> Result<Loaded, String> {
    let none = Tags::new();
    let mut snapshot = NeoForgeMobMaps::default();
    let mut values = Vec::with_capacity(MAPS.len());
    for definition in MAPS {
        let mut loader = Loader {
            definition,
            id: Identifier::parse(definition.id).expect("built-in data map ID"),
            overlay,
            tags: tags(definition.directory).unwrap_or(&none),
            known: &known,
            snapshot: &mut snapshot,
        };
        let encoded = match definition.kind {
            Kind::VillagerDistances => loader.merge_number(
                builtin::decode_distance,
                |s, v| {
                    s.set_distances(v);
                    Ok(())
                },
                |value| Tag::Float(value.to_bits()),
                false,
            ),
            Kind::MonsterRoomMobs => loader.merge_number(
                builtin::decode_monster_room_weight,
                NeoForgeMobMaps::set_monster_room_mobs,
                |value| Tag::Int(*value),
                true,
            ),
            Kind::ParrotImitations => loader.merge(
                |value| builtin::decode_sound(value, |id| known("minecraft:sound_event", id)),
                NeoForgeMobMaps::set_parrots,
                |sound| {
                    Tag::String(if sound.is_empty() {
                        "minecraft:intentionally_empty".into()
                    } else {
                        sunrise_sim::mobs::entity_sounds::full_id(sound)
                            .as_ref()
                            .into()
                    })
                },
            ),
            Kind::VillagerTypes => loader.merge(
                builtin::decode_villager_type,
                NeoForgeMobMaps::set_villager_types,
                |value| {
                    let id = format!(
                        "minecraft:{}",
                        sunrise_sim::mobs::villager::VILLAGER_TYPES[*value as usize]
                    );
                    Tag::String(id.as_str().into())
                },
            ),
            Kind::RaidHeroGifts => {
                loader.merge(builtin::decode_gift, NeoForgeMobMaps::set_gifts, |value| {
                    Tag::String(value.as_str().into())
                })
            }
            Kind::VibrationFrequencies => loader.merge_number(
                builtin::decode_frequency,
                |s, v| {
                    s.set_frequencies(v);
                    Ok(())
                },
                |value| Tag::Int(*value),
                false,
            ),
            Kind::VillagerCompostables => loader.merge(
                builtin::decode_compostable,
                NeoForgeMobMaps::set_compostables,
                |value| Tag::Byte(i8::from(*value)),
            ),
        };
        values.push((definition, encoded?));
    }
    Ok(Loaded {
        values,
        snapshot: Arc::new(snapshot),
    })
}
impl ServerGame<'_> {
    /// Generation workers pin one world-owned snapshot per finalization, not
    /// a process-global last-loaded world. In-flight work retains its snapshot.
    pub(in crate::game::server_side) fn share_mob_maps(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) {
        if !self.common.options.execution_role.is_logical_server() {
            return;
        }
        let snapshot = self.mob_map_snapshot();
        self.common
            .res
            .behaviours()
            .monster_room_mobs()
            .publish(snapshot.monster_room_mobs());
        for terrain in lp.common.lv.end.locator().into_iter().chain(
            self.server
                .levels
                .0
                .iter_home()
                .filter_map(|(_, l)| l.common.end.locator()),
        ) {
            terrain.set_mob_maps(snapshot);
        }
    }
}

use sunrise_gameplay_common::game::tables::WorldTablesExt as _;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invalid_values_refuse_replace_and_removals_before_unknown_target_filtering() {
        let files = vec![("data_maps/neoforge:entity_type/acceptable_villager_distances".into(), vec![
            serde_json::to_vec(&json!({"values": {"test:wraith": {"acceptable_villager_distance": 21}}})).unwrap(),
            serde_json::to_vec(&json!({"replace": true, "values": {"test:unknown": {"acceptable_villager_distance": "bad"}}, "remove": ["minecraft:zombie", "test:wraith"]})).unwrap(),
            serde_json::to_vec(&json!({"values": {"test:unknown": {"acceptable_villager_distance": 40}}, "remove": ["test:absent"]})).unwrap(),
        ])];
        let loaded = load(
            &sunrise_world::loot::PackOverlay {
                files: &files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            |_| None,
            |_, id| id.starts_with("minecraft:") || id == "test:wraith",
        )
        .unwrap();
        assert_eq!(loaded.snapshot.villager_distance("test:wraith"), Some(21.0));
        let values = &loaded
            .values
            .iter()
            .find(|(definition, _)| definition.id == "neoforge:acceptable_villager_distances")
            .unwrap()
            .1;
        assert_eq!(
            values.get("test:wraith"),
            Some(&Tag::compound([(
                "acceptable_villager_distance",
                Tag::Float(21.0f32.to_bits())
            )]))
        );
        assert_eq!(
            values.get("minecraft:zombie"),
            Some(&Tag::compound([(
                "acceptable_villager_distance",
                Tag::Float(8.0f32.to_bits())
            )]))
        );
        assert!(!values.contains_key("test:unknown"));
    }

    #[test]
    fn lexical_numeric_files_keep_infinity_and_exact_decimal_truncation_in_both_views() {
        let files = vec![
            ("data_maps/neoforge:entity_type/acceptable_villager_distances".into(), vec![br#"{"values": {
                "test:overflow": {"value": {"acceptable_villager_distance": 1e500}},
                "test:negative": -3, "test:zero": -0.0,
                "test:disabled": {"neoforge:conditions": [{"type":"neoforge:mod_loaded","modid":"absent"}], "value":"bad"}
            }}"#.to_vec()]),
            ("data_maps/neoforge:game_event/vibration_frequencies".into(), vec![br#"{"values": {
                "test:wrap": 4294967297, "test:top": {"frequency":4294967311},
                "test:decimal": {"frequency":15.999999999999999999999}
            }}"#.to_vec()]),
        ];
        let loaded = load(
            &sunrise_world::loot::PackOverlay {
                files: &files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            |_| None,
            |_, _| true,
        )
        .unwrap();
        assert_eq!(
            loaded.snapshot.villager_distance("test:overflow"),
            Some(f32::INFINITY)
        );
        assert_eq!(
            loaded.snapshot.villager_distance("test:negative"),
            Some(-3.0)
        );
        assert_eq!(
            loaded
                .snapshot
                .villager_distance("test:zero")
                .unwrap()
                .to_bits(),
            0x8000_0000
        );
        assert_eq!(loaded.snapshot.villager_distance("test:disabled"), None);
        assert_eq!(loaded.snapshot.vibration_frequency("test:wrap"), 1);
        assert_eq!(loaded.snapshot.vibration_frequency("test:top"), 15);
        assert_eq!(loaded.snapshot.vibration_frequency("test:decimal"), 15);
        let tables: HashMap<_, _> = loaded
            .values
            .into_iter()
            .map(|(definition, values)| (definition.id, values))
            .collect();
        let distances = &tables["neoforge:acceptable_villager_distances"];
        assert_eq!(
            distances.get("test:overflow"),
            Some(&Tag::compound([(
                "acceptable_villager_distance",
                Tag::Float(f32::INFINITY.to_bits())
            )]))
        );
        let frequencies = &tables["neoforge:vibration_frequencies"];
        assert_eq!(
            frequencies.get("test:decimal"),
            Some(&Tag::compound([("frequency", Tag::Int(15))]))
        );
    }

    #[test]
    fn profession_and_event_tags_use_their_own_registry_and_unknown_sounds_refuse_files() {
        let files: Vec<_> = [
            ("data_maps/neoforge:villager_profession/raid_hero_gifts", json!({"values": {"#test:workers": {"loot_table": "test:gifts"}}})),
            ("data_maps/neoforge:game_event/vibration_frequencies", json!({"values": {"#test:steps": {"frequency": 7.9}}})),
            ("data_maps/neoforge:entity_type/parrot_imitations", json!({"replace": true, "values": {"test:unknown": {"sound": "test:missing"}}, "remove": ["minecraft:zombie"]})),
        ].into_iter().map(|(path, value)| (path.to_owned(), vec![serde_json::to_vec(&value).unwrap()])).collect();
        let professions = HashMap::from([(
            "test:workers".into(),
            HashSet::from(["test:artisan".into()]),
        )]);
        let events = HashMap::from([("test:steps".into(), HashSet::from(["test:rustle".into()]))]);
        let loaded = load(
            &sunrise_world::loot::PackOverlay {
                files: &files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            |directory| match directory {
                "villager_profession" => Some(&professions),
                "game_event" => Some(&events),
                _ => None,
            },
            |_, id| id.starts_with("minecraft:") || matches!(id, "test:artisan" | "test:rustle"),
        )
        .unwrap();
        assert_eq!(
            loaded.snapshot.hero_gift("test:artisan"),
            Some("test:gifts".into())
        );
        assert_eq!(loaded.snapshot.vibration_frequency("test:rustle"), 7);
        assert!(loaded.snapshot.parrot_sounds().is_none());
        assert_eq!(
            loaded.snapshot.parrot_imitation("minecraft:zombie"),
            Some("entity.parrot.imitate.zombie")
        );
    }

    #[test]
    fn monster_room_mobs_keeps_vanilla_when_unchanged_and_overrides_when_modified() {
        // Re-declaring the exact built-in entries (or adding then removing an entry)
        // leaves the merged map equal to the built-in seed, so monster_room_mobs stays None.
        let unchanged_files = vec![(
            "data_maps/neoforge:entity_type/monster_room_mobs".to_owned(),
            vec![
                serde_json::to_vec(&json!({"values": {"minecraft:creeper": 50}})).unwrap(),
                serde_json::to_vec(&json!({"values": {"minecraft:zombie": {"weight": 200}}, "remove": ["minecraft:creeper"]})).unwrap(),
            ],
        )];
        let unchanged = load(
            &sunrise_world::loot::PackOverlay {
                files: &unchanged_files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            |_| None,
            |_, id| id.starts_with("minecraft:"),
        )
        .unwrap();
        assert!(unchanged.snapshot.monster_room_mobs().is_none());
        let values = &unchanged
            .values
            .iter()
            .find(|(definition, _)| definition.id == "neoforge:monster_room_mobs")
            .unwrap()
            .1;
        assert_eq!(values.get("minecraft:zombie"), Some(&Tag::Int(200)));
        assert_eq!(values.get("minecraft:skeleton"), Some(&Tag::Int(100)));
        assert_eq!(values.get("minecraft:spider"), Some(&Tag::Int(100)));

        // Overriding with a valid layer (both bare int and {"weight": N}) installs the
        // weighted table; a negative weight in a later layer refuses that layer atomically.
        let modified_files = vec![(
            "data_maps/neoforge:entity_type/monster_room_mobs".to_owned(),
            vec![
                serde_json::to_vec(&json!({
                    "replace": true,
                    "values": {
                        "minecraft:creeper": 75,
                        "minecraft:blaze": {"weight": 25}
                    }
                }))
                .unwrap(),
                serde_json::to_vec(&json!({
                    "replace": true,
                    "values": {"minecraft:zombie": -1}
                }))
                .unwrap(),
            ],
        )];
        let modified = load(
            &sunrise_world::loot::PackOverlay {
                files: &modified_files,
                ..sunrise_world::loot::PackOverlay::default()
            },
            |_| None,
            |_, id| id.starts_with("minecraft:"),
        )
        .unwrap();
        let table = modified
            .snapshot
            .monster_room_mobs()
            .expect("modified map installs weighted table");
        assert_eq!(
            table.entries(),
            &[
                ("minecraft:blaze".to_owned(), 25),
                ("minecraft:creeper".to_owned(), 75),
            ]
        );
    }

    #[test]
    fn monster_room_mobs_refuses_overflow_empty_or_all_zero_and_allows_over_8192_entries() {
        let run = |layers: &[serde_json::Value]| {
            let files = vec![(
                "data_maps/neoforge:entity_type/monster_room_mobs".to_owned(),
                layers
                    .iter()
                    .map(|v| serde_json::to_vec(v).unwrap())
                    .collect(),
            )];
            load(
                &sunrise_world::loot::PackOverlay {
                    files: &files,
                    ..sunrise_world::loot::PackOverlay::default()
                },
                |_| None,
                |_, _| true,
            )
        };

        // 1. Overflow across layers (sum > i32::MAX) is refused before publishing.
        let Err(overflow_err) = run(&[
            json!({"replace": true, "values": {"minecraft:zombie": i32::MAX - 10}}),
            json!({"values": {"minecraft:skeleton": 100}}),
        ]) else {
            panic!("an overflowing table must be refused");
        };
        assert!(
            overflow_err.contains("neoforge:monster_room_mobs")
                && overflow_err.contains("2147483647"),
            "expected overflow refusal, got: {overflow_err}"
        );

        // 2. Empty table is refused at load.
        let Err(empty_err) = run(&[json!({"replace": true, "values": {}})]) else {
            panic!("an empty table must be refused");
        };
        assert!(
            empty_err.contains("neoforge:monster_room_mobs") && empty_err.contains("empty"),
            "expected empty refusal, got: {empty_err}"
        );

        // 3. All-zero table is refused at load.
        let Err(zero_err) = run(&[json!({"replace": true, "values": {"minecraft:zombie": 0}})])
        else {
            panic!("an all-zero table must be refused");
        };
        assert!(
            zero_err.contains("neoforge:monster_room_mobs") && zero_err.contains("empty"),
            "expected all-zero refusal, got: {zero_err}"
        );

        // 4. More than 8192 entries are accepted (no artificial 8192 cap).
        let mut many = serde_json::Map::new();
        for i in 0..8200 {
            many.insert(format!("mod:mob_{i:05}"), json!(1));
        }
        let large = run(&[json!({"replace": true, "values": Value::Object(many)})]).unwrap();
        assert_eq!(
            large.snapshot.monster_room_mobs().unwrap().entries().len(),
            8200
        );

        // 5. Staging refusal through production `load` keeps the previously published holder intact.
        let holder = sunrise_world::worldgen::cave::MonsterRoomMobs::default();
        let initial =
            run(&[json!({"replace": true, "values": {"minecraft:creeper": 100}})]).unwrap();
        holder.publish(initial.snapshot.monster_room_mobs());
        for bad_layers in [
            vec![json!({"replace": true, "values": {}})],
            vec![json!({"replace": true, "values": {"minecraft:zombie": 0}})],
        ] {
            let staged = run(&bad_layers);
            assert!(staged.is_err());
            if let Ok(loaded) = staged {
                holder.publish(loaded.snapshot.monster_room_mobs());
            }
        }
        assert_eq!(
            holder.current().unwrap().entries(),
            &[("minecraft:creeper".to_owned(), 100)]
        );
    }
}
