use super::*;
use crate::loot_predicate_tests::{Nbt, Rows, StubReads, blank_facts, roll_inline, roll_named};
use serde_json::json;
use sunrise_core::{
    equipment_slot::EquipmentSlot,
    geometry::Vec3,
    nbt::{Compound, Tag},
    random::LegacyRandom,
};
use sunrise_world::loot::{
    self, LootStackAccess,
    access::{
        BlockFacts, EffectFacts, EntityKindFacts, LootEffectsRead, LootEntityFacts,
        LootEntityReads, LootFacts, LootLevelReads, LootNbtRead, LootSlotSource, SlotRange,
    },
};
use sunrise_world::rows::EntityTypeRow;

struct NoEffects;

impl LootEffectsRead for NoEffects {
    fn effect(&self, _id: &Identifier) -> Option<EffectFacts> {
        None
    }
}

struct NoSlots;

impl LootSlotSource for NoSlots {
    fn stack(&self, _slot: i32) -> Option<&dyn LootStackAccess> {
        None
    }
}

struct Entity(Nbt);

impl LootEntityReads for Entity {
    fn kind_facts(&self) -> EntityKindFacts<'_> {
        EntityKindFacts::default()
    }

    fn equipment(&self, _slot: EquipmentSlot) -> Option<&dyn LootStackAccess> {
        None
    }

    fn effects(&self) -> &dyn LootEffectsRead {
        &NoEffects
    }

    fn vehicle(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn passenger(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn targeted(&self) -> Option<LootEntityFacts<'_>> {
        None
    }

    fn nbt(&self) -> Option<&dyn LootNbtRead> {
        Some(&self.0)
    }

    fn slots(&self, _range: SlotRange) -> &dyn LootSlotSource {
        &NoSlots
    }

    fn team(&self) -> Option<&str> {
        None
    }

    fn score(&self, _objective: &str) -> Option<i32> {
        None
    }
}

impl Entity {
    fn facts(&self) -> LootEntityFacts<'_> {
        LootEntityFacts {
            row: EntityTypeRow(0),
            uuid: [0; 4],
            pos: Vec3::default(),
            flags: Default::default(),
            lazy: self,
        }
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "sunrise-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

fn catalog(root: &std::path::Path) -> Items {
    let defaults = sunrise_world::item_defaults::read(root).unwrap();
    Items::catalog(root, &loot::PackOverlay::NONE, &defaults).unwrap()
}

fn compound(tag: Tag) -> Compound {
    let Tag::Compound(compound) = tag else {
        unreachable!("a compound literal")
    };
    compound
}

fn custom_data(stack: &ItemStack) -> Tag {
    Tag::Compound(stack.custom_data().unwrap().clone())
}

#[test]
fn copy_components_reads_entity_sources_and_honours_include_and_exclude() {
    let root = scratch("copy-components");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        json!({"minecraft:stick":{"minecraft:max_stack_size":64}}).to_string(),
    )
    .unwrap();
    let base = Tag::compound([("minecraft:oak_log", Tag::String("axis".into()))]);
    let flag = Tag::compound([("flag", Tag::Long(7))]);
    let entity = Entity(Nbt(compound(Tag::compound([
        ("data", flag.clone()),
        ("CustomName", Tag::String("Bob".into())),
    ]))));
    let bare = Entity(Nbt(Compound::new()));
    let cases = [
        (
            "custom_data",
            json!({"source":"this","include":["minecraft:custom_data"]}),
            true,
            true,
            vec![("minecraft:custom_data", flag.clone())],
        ),
        (
            "custom_name",
            json!({"source":"this","include":["minecraft:custom_name"]}),
            true,
            true,
            vec![("minecraft:custom_name", Tag::String("Bob".into()))],
        ),
        (
            "exclude_wins",
            json!({"source":"this","include":["minecraft:custom_data","minecraft:custom_name"],"exclude":["minecraft:custom_name"]}),
            true,
            true,
            vec![("minecraft:custom_data", flag.clone())],
        ),
        (
            "without_include",
            json!({"source":"this","exclude":["minecraft:custom_name"]}),
            true,
            true,
            vec![("minecraft:custom_data", flag)],
        ),
        (
            "empty_custom_data",
            json!({"source":"this","include":["minecraft:custom_data"]}),
            false,
            true,
            vec![("minecraft:custom_data", Tag::Compound(Compound::new()))],
        ),
        (
            "missing_entity",
            json!({"source":"this"}),
            true,
            false,
            vec![],
        ),
        (
            "missing_attacker",
            json!({"source":"attacker"}),
            true,
            true,
            vec![],
        ),
    ];
    for (name, function, _, _, _) in &cases {
        let mut function = function.clone();
        function["type"] = json!("minecraft:copy_components");
        let table = json!({"type":"minecraft:empty","pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:sequence","functions":[
                {"type":"minecraft:set_components","components":{"minecraft:debug_stick_state":{"minecraft:oak_log":"axis"}}}, function
            ]}
        }]}]});
        std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    for (name, _, rich, has_entity, copied) in cases {
        let mut expected: Compound = [("minecraft:debug_stick_state".into(), base.clone())]
            .into_iter()
            .collect();
        expected.extend(copied.into_iter().map(|(id, tag)| (id.into(), tag)));
        let source = if rich { &entity } else { &bare };
        let facts = LootFacts {
            this: has_entity.then(|| source.facts()),
            ..blank_facts()
        };
        let mut random = LegacyRandom::new(1234);
        let mut output = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            &format!("test:{name}"),
            &mut random,
        )
        .unwrap();
        assert_eq!(output.len(), 1, "{name}");
        assert_eq!(
            crate::item_data::component_snapshot(&output.remove(0)).unwrap(),
            Tag::Compound(expected),
            "{name}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn copy_custom_data_runs_ordered_nbt_operations_over_every_source() {
    let root = scratch("copy-custom");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{"minecraft:max_stack_size":64}}"#,
    )
    .unwrap();
    let base_text = "{keep:13L,list:[\"old\"],array:[I;5,6],dst:{nested:{old:1b}},same:3b,rows:[{id:\"a\"},{id:\"b\"}]}";
    let base = sunrise_core::nbt::parse_snbt(base_text).unwrap().0;
    let opaque = Tag::Compound(
        [
            (
                sunrise_core::nbt::JavaString(vec![0xd800]),
                Tag::LongArray(vec![i64::MIN, i64::MAX]),
            ),
            ("bytes".into(), Tag::ByteArray(vec![0, 255])),
        ]
        .into_iter()
        .collect(),
    );
    let source_tag = Tag::compound([
        (
            "picks",
            Tag::List(vec![
                Tag::compound([("id", Tag::String("a".into())), ("n", Tag::Byte(3))]),
                Tag::compound([("id", Tag::String("b".into())), ("n", Tag::Long(9))]),
            ]),
        ),
        ("values", Tag::List(vec![Tag::Int(3), Tag::Long(4)])),
        (
            "merge",
            Tag::List(vec![
                Tag::compound([("nested", Tag::compound([("new", Tag::Long(2))]))]),
                Tag::Int(7),
                Tag::compound([("last", Tag::ByteArray(vec![1, 255]))]),
            ]),
        ),
        ("ints", Tag::IntArray(vec![6, 7])),
        ("opaque", opaque.clone()),
        ("data", Tag::compound([("entity_flag", Tag::Long(7))])),
    ]);
    let block_nbt = Nbt(compound(source_tag.clone()));
    let entity = Entity(Nbt(compound(source_tag.clone())));
    let mut reads = StubReads::new();
    for id in ["test:cache", "minecraft:cache"] {
        reads.storage.push((
            Identifier::parse(id).unwrap(),
            Nbt(compound(source_tag.clone())),
        ));
    }
    let op = |source: &str, target: &str, strategy: &str| json!({"source":source,"target":target,"op":strategy});
    let deep_target = vec!["new"; 512].join(".");
    let cases = [
        (
            "depth_refusal_is_atomic",
            json!("block_entity"),
            vec![
                op("values[]", &deep_target, "append"),
                op("merge[]", &deep_target, "merge"),
            ],
            None,
        ),
        (
            "replace_last",
            json!("block_entity"),
            vec![op("picks[].n", "result", "replace")],
            Some("{result:9L}"),
        ),
        (
            "append_all",
            json!("block_entity"),
            vec![op("values[]", "list", "append")],
            Some("{list:[\"old\",3,4L]}"),
        ),
        (
            "append_array_refused",
            json!("block_entity"),
            vec![op("values[]", "array", "append")],
            None,
        ),
        (
            "append_created",
            json!("block_entity"),
            vec![op("values[]", "new.child", "append")],
            Some("{new:{child:[3,4L]}}"),
        ),
        (
            "merge_compounds",
            json!("block_entity"),
            vec![op("merge[]", "dst", "merge")],
            Some("{dst:{nested:{old:1b,new:2L},last:[B;1b,-1b]}}"),
        ),
        (
            "merge_created_without_compound",
            json!("block_entity"),
            vec![op("picks[].n", "made", "merge")],
            Some("{made:{}}"),
        ),
        (
            "merge_array_refused",
            json!("block_entity"),
            vec![op("merge[]", "array", "merge")],
            None,
        ),
        (
            "ordered",
            json!("block_entity"),
            vec![
                op("picks[].n", "dst", "replace"),
                op("merge[]", "dst", "merge"),
                op("picks[0].n", "list", "append"),
            ],
            Some("{dst:9L,list:[\"old\",3b]}"),
        ),
        (
            "selectors",
            json!("block_entity"),
            vec![
                op("picks[{id:b}].n", "rows[{id:b}].added", "replace"),
                op("ints[-1]", "tail", "replace"),
            ],
            Some("{rows:[{id:a},{id:b,added:9L}],tail:7}"),
        ),
        (
            "opaque",
            json!("block_entity"),
            vec![op("opaque", "opaque", "replace")],
            None,
        ),
        (
            "no_match",
            json!("block_entity"),
            vec![op("absent.field", "never.created", "replace")],
            None,
        ),
        (
            "same_value",
            json!("block_entity"),
            vec![op("picks[0].n", "same", "replace")],
            None,
        ),
        (
            "missing_block",
            json!("block_entity"),
            vec![op("picks[].n", "result", "replace")],
            None,
        ),
        (
            "entity",
            json!("this"),
            vec![op("picks[].n", "result", "replace")],
            Some("{result:9L}"),
        ),
        (
            "entity_object",
            json!({"type":"context","target":"this"}),
            vec![op("picks[].n", "result", "replace")],
            Some("{result:9L}"),
        ),
        (
            "missing_entity",
            json!("this"),
            vec![op("picks[].n", "result", "replace")],
            None,
        ),
        (
            "missing_attacker",
            json!("attacker"),
            vec![op("picks[].n", "result", "replace")],
            None,
        ),
        (
            "storage",
            json!({"type":"minecraft:storage","source":"test:cache"}),
            vec![op("picks[].n", "result", "replace")],
            Some("{result:9L}"),
        ),
        (
            "storage_default_namespace",
            json!({"type":"storage","source":":cache"}),
            vec![op("picks[].n", "result", "replace")],
            Some("{result:9L}"),
        ),
        (
            "unset_storage_is_empty",
            json!({"type":"storage","source":"test:unset"}),
            vec![op("{}", "empty", "replace")],
            Some("{empty:{}}"),
        ),
        (
            "component_then_custom",
            json!("this"),
            vec![op("picks[].n", "added", "replace")],
            Some("{entity_flag:7L,added:9L}"),
        ),
    ];
    for (name, provider, operations, _) in &cases {
        let mut functions = vec![
            json!({"type":"minecraft:set_components","components":{"minecraft:debug_stick_state":{"minecraft:oak_log":"axis"}}}),
            json!({"type":"minecraft:set_components","components":{"minecraft:custom_data":base_text}}),
        ];
        if *name == "component_then_custom" {
            functions.push(json!({"type":"minecraft:copy_components","source":"this","include":["minecraft:custom_data"]}));
        }
        functions
            .push(json!({"type":"minecraft:copy_custom_data","source":provider,"ops":operations}));
        let table = json!({"type":"minecraft:empty","pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:stick","modifier":{"type":"minecraft:sequence","functions":functions}
        }]}]});
        std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let block = reads.block(sunrise_core::position::BlockPos::new(0, 0, 0));
    for (name, _, _, patch) in cases {
        let mut expected = if name == "component_then_custom" {
            Compound::new()
        } else {
            let Tag::Compound(base) = &base else {
                unreachable!()
            };
            base.clone()
        };
        if let Some(patch) = patch {
            let Tag::Compound(patch) = sunrise_core::nbt::parse_snbt(patch).unwrap().0 else {
                unreachable!()
            };
            expected.extend(patch);
        }
        if name == "opaque" {
            expected.insert("opaque".into(), opaque.clone());
        }
        let expected = Tag::compound([
            (
                "minecraft:debug_stick_state",
                Tag::compound([("minecraft:oak_log", Tag::String("axis".into()))]),
            ),
            ("minecraft:custom_data", Tag::Compound(expected)),
        ]);
        let facts = LootFacts {
            this: (name != "missing_entity").then(|| entity.facts()),
            block: (name != "missing_block").then_some(BlockFacts {
                entity: Some(&block_nbt),
                ..block
            }),
            ..blank_facts()
        };
        let mut random = LegacyRandom::new(45);
        let mut output = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            &format!("test:{name}"),
            &mut random,
        )
        .unwrap();
        assert_eq!(output.len(), 1, "{name}");
        let stack = output.remove(0);
        assert_eq!(
            crate::item_data::component_snapshot(&stack).unwrap(),
            expected,
            "{name}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn copy_custom_data_respects_removed_prototype_data() {
    let root = scratch("copy-removed");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{"minecraft:max_stack_size":64,"minecraft:custom_data":{"old":1}}}"#,
    )
    .unwrap();
    let names = ["null", "bang"];
    for (name, removal) in names.into_iter().zip([
        json!({"minecraft:custom_data":null}),
        json!({"!minecraft:custom_data":{}}),
    ]) {
        let table = json!({"type":"minecraft:empty","pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:sequence","functions":[
                {"type":"minecraft:set_components","components":removal},
                {"type":"minecraft:copy_custom_data","source":"block_entity","ops":[
                    {"source":"fresh","target":"new","op":"replace"}
                ]}
            ]}
        }]}]});
        std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    let source = Nbt(compound(Tag::compound([("fresh", Tag::Long(7))])));
    let block = reads.block(sunrise_core::position::BlockPos::new(0, 0, 0));
    let facts = LootFacts {
        block: Some(BlockFacts {
            entity: Some(&source),
            ..block
        }),
        ..blank_facts()
    };
    let expected = Tag::compound([("new", Tag::Long(7))]);
    for name in names {
        let mut random = LegacyRandom::new(45);
        let mut output = roll_named(
            &items,
            &rows,
            &reads,
            &facts,
            &format!("test:{name}"),
            &mut random,
        )
        .unwrap();
        assert_eq!(output.len(), 1, "{name}");
        assert_eq!(custom_data(&output.remove(0)), expected, "{name}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn set_custom_data_preserves_nbt_types_and_nested_merges() {
    let root = scratch("set-custom-data");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(root.join("items.json"), r#"{"minecraft:stick":{}}"#).unwrap();
    let table = json!({"type":"minecraft:empty","pools":[{"rolls":1,"entries":[{
        "type":"minecraft:item","name":"minecraft:stick",
        "modifier":{"type":"minecraft:sequence","functions":[
            {"type":"minecraft:set_components","components":{
                "minecraft:custom_data":"{nested:{left:3L}}"
            }},
            {"type":"minecraft:set_custom_data","tag":"{keep:13L,array:[I;5,6]}"},
            {"type":"minecraft:set_custom_data","tag":{"nested":{"right":4}}}
        ]}
    }]}]});
    std::fs::write(folder.join("typed.json"), table.to_string()).unwrap();
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let expected = Tag::compound([
        ("keep", Tag::Long(13)),
        ("array", Tag::IntArray(vec![5, 6])),
        (
            "nested",
            Tag::compound([("left", Tag::Long(3)), ("right", Tag::Byte(4))]),
        ),
    ]);
    let mut random = LegacyRandom::new(45);
    let mut output = roll_named(
        &items,
        &rows,
        &StubReads::new(),
        &blank_facts(),
        "test:typed",
        &mut random,
    )
    .unwrap();
    assert_eq!(output.len(), 1);
    assert_eq!(custom_data(&output.remove(0)), expected);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn set_custom_data_removes_empty_effective_results() {
    let root = scratch("set-empty");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{
        "minecraft:stick":{},
        "minecraft:paper":{"minecraft:custom_data":{}},
        "minecraft:book":{"minecraft:custom_data":{"old":1}}
    }"#,
    )
    .unwrap();
    for (name, item, remove) in [
        ("absent", "minecraft:stick", false),
        ("empty", "minecraft:paper", false),
        ("removed", "minecraft:book", true),
        ("retained", "minecraft:book", false),
    ] {
        let mut functions = Vec::new();
        if remove {
            functions.push(json!({"type":"minecraft:set_components",
                "components":{"!minecraft:custom_data":{}}}));
        }
        functions.push(json!({"type":"minecraft:set_custom_data","tag":{}}));
        let table = json!({"pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":item,
            "modifier":{"type":"minecraft:sequence","functions":functions}
        }]}]});
        std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    for name in ["absent", "empty", "removed", "retained"] {
        let expected = (name == "retained").then(|| Tag::compound([("old", Tag::Byte(1))]));
        let mut random = LegacyRandom::new(45);
        let output = roll_named(
            &items,
            &rows,
            &StubReads::new(),
            &blank_facts(),
            &format!("test:{name}"),
            &mut random,
        )
        .unwrap();
        assert_eq!(output.len(), 1, "{name}");
        let mut components = loot::copy::components_with_patch(
            items.component_defaults.get(output[0].item.as_ref()),
            crate::item_data::component_snapshot(&output[0]).as_ref(),
        );
        assert_eq!(
            components.remove(&"minecraft:custom_data".into()),
            expected,
            "{name}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn set_custom_data_merges_effective_prototypes_and_respects_removal() {
    let root = scratch("set-prototype");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:stick":{"minecraft:custom_data":{"old":1}}}"#,
    )
    .unwrap();
    let mut inline = None;
    for (name, removal) in [
        ("prototype", None),
        ("removed", Some(json!({"!minecraft:custom_data":{}}))),
        ("null", Some(json!({"minecraft:custom_data":null}))),
    ] {
        let mut functions = Vec::new();
        if let Some(removal) = removal {
            functions.push(json!({"type":"minecraft:set_components","components":removal}));
        }
        functions.push(json!({"type":"minecraft:set_custom_data","tag":"{fresh:2L}"}));
        functions.push(json!({"type":"minecraft:set_custom_data","tag":"{later:3L}"}));
        let table = json!({"pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":"minecraft:stick",
            "modifier":{"type":"minecraft:sequence","functions":functions}
        }]}]});
        if name == "null" {
            inline = Some(table);
        } else {
            std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
        }
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let reads = StubReads::new();
    let facts = blank_facts();
    for name in ["prototype", "removed", "null"] {
        let expected = if name == "prototype" {
            Tag::compound([
                ("old", Tag::Byte(1)),
                ("fresh", Tag::Long(2)),
                ("later", Tag::Long(3)),
            ])
        } else {
            Tag::compound([("fresh", Tag::Long(2)), ("later", Tag::Long(3))])
        };
        let mut random = LegacyRandom::new(45);
        let mut output = if name == "null" {
            let table = inline.as_ref().unwrap();
            roll_inline(&items, &rows, &reads, &facts, table, &mut random)
        } else {
            roll_named(
                &items,
                &rows,
                &reads,
                &facts,
                &format!("test:{name}"),
                &mut random,
            )
        }
        .unwrap();
        assert_eq!(output.len(), 1, "{name}");
        assert_eq!(custom_data(&output.remove(0)), expected, "{name}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn filtered_item_filters_read_prototype_components_under_the_patch() {
    let root = scratch("filter-prototype");
    let folder = root.join("data/test/loot_table");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        root.join("items.json"),
        r#"{"minecraft:ender_pearl":{"minecraft:max_stack_size":16},
            "minecraft:chest":{"minecraft:max_stack_size":64,"minecraft:container":[]},
            "minecraft:iron_sword":{"minecraft:damage":0,"minecraft:max_damage":250}}"#,
    )
    .unwrap();
    let size = |n: i32| json!({"components":{"minecraft:max_stack_size":n}});
    let bin = json!({"predicates":{"minecraft:container":{}}});
    let patch = |id: &str, value: serde_json::Value| Some(json!({id: value}));
    let grown = patch("minecraft:max_stack_size", json!(17));
    let bare = patch("!minecraft:max_stack_size", json!({}));
    // A stored stack is its own patch over its prototype.
    let holds = |id: &str, value: i32| json!({"predicates":{"minecraft:container":{"items":{"contains":[{"components":{id:value}}]}}}});
    let sword = patch(
        "minecraft:container",
        json!([{"slot":0,"item":{"id":"minecraft:iron_sword","count":1,
            "components":{"minecraft:damage":7}}}]),
    );
    let cases = [
        (
            "nested",
            "minecraft:chest",
            sword.clone(),
            holds("minecraft:damage", 7),
            true,
        ),
        (
            "nested_reset",
            "minecraft:chest",
            sword.clone(),
            holds("minecraft:damage", 0),
            false,
        ),
        (
            "nested_default",
            "minecraft:chest",
            sword,
            holds("minecraft:max_damage", 250),
            true,
        ),
        ("default", "minecraft:ender_pearl", None, size(16), true),
        ("wrong", "minecraft:ender_pearl", None, size(17), false),
        (
            "override",
            "minecraft:ender_pearl",
            grown.clone(),
            size(17),
            true,
        ),
        ("replaced", "minecraft:ender_pearl", grown, size(16), false),
        ("removed", "minecraft:ender_pearl", bare, size(16), false),
        ("container", "minecraft:chest", None, bin, true),
    ];
    for (name, item, components, filter, _) in &cases {
        let mut functions = Vec::new();
        if let Some(components) = components {
            functions.push(json!({"type":"minecraft:set_components","components":components}));
        }
        functions.push(json!({"type":"minecraft:filtered","item_filter":filter,
            "on_pass":{"type":"minecraft:set_count","count":3}}));
        let table = json!({"pools":[{"rolls":1,"entries":[{
            "type":"minecraft:item","name":item,
            "modifier":{"type":"minecraft:sequence","functions":functions}
        }]}]});
        std::fs::write(folder.join(format!("{name}.json")), table.to_string()).unwrap();
    }
    let items = catalog(&root);
    let rows = Rows::of_items(&items);
    let mut failed = Vec::new();
    for (name, .., pass) in &cases {
        let mut random = LegacyRandom::new(45);
        let output = roll_named(
            &items,
            &rows,
            &StubReads::new(),
            &blank_facts(),
            &format!("test:{name}"),
            &mut random,
        )
        .unwrap();
        if (output[0].count == 3) != *pass {
            failed.push(*name);
        }
    }
    assert!(failed.is_empty(), "filter mismatches: {failed:?}");
    std::fs::remove_dir_all(root).unwrap();
}
