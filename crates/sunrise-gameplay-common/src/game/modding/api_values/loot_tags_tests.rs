struct TagReader;
#[mod_api::__subscriptions]
impl Hooks for TagReader {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_loot_function_type(
            &mod_api::Identifier::parse("tag_reader:count").unwrap(),
            TagReader,
        );
        r.register_loot_condition_type(
            &mod_api::Identifier::parse("tag_reader:member").unwrap(),
            TagReader,
        );
        r.register_loot_function_type(
            &mod_api::Identifier::parse("tag_reader:bound").unwrap(),
            BoundTagReader,
        );
    }
}
struct BoundTagReader;
struct BoundTagRule {
    tag: String,
}
impl mod_api::ModLootFunctionCodec for BoundTagReader {
    fn decode(
        &self,
        data: &serde_json::Value,
    ) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
        Ok(std::sync::Arc::new(BoundTagRule {
            tag: data["tag"].as_str().unwrap().to_owned(),
        }))
    }
}
impl ModLootFunction for BoundTagRule {
    fn apply(
        &self,
        stack: &mut mod_api::LootStackEditor<'_>,
        context: &mut dyn LootTypeContext,
    ) -> Result<(), String> {
        let tags = context.tags();
        let tag = tags
            .key(&mod_api::Identifier::parse(&self.tag).unwrap())
            .unwrap()
            .typed();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        stack.set_count(match tags.is_in_tag(stick, tag) {
            Some(true) => 2,
            Some(false) => 1,
            None => 0,
        });
        Ok(())
    }
}
struct TagReaderRule {
    tag: String,
}
impl mod_api::ModLootFunctionCodec for TagReader {
    fn decode(
        &self,
        data: &serde_json::Value,
    ) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
        Ok(std::sync::Arc::new(TagReaderRule {
            tag: data["tag"]
                .as_str()
                .unwrap_or("test:ingredients")
                .to_owned(),
        }))
    }
}
impl ModLootFunction for TagReaderRule {
    fn apply(
        &self,
        stack: &mut mod_api::LootStackEditor<'_>,
        context: &mut dyn LootTypeContext,
    ) -> Result<(), String> {
        assert!(context.params().tool().is_none());
        let tags = context.tags();
        let tag = tags
            .key(&mod_api::Identifier::parse(&self.tag).unwrap())
            .unwrap()
            .typed();
        let count = match tags.items(tag) {
            mod_api::TagMembers::Members(members) if members.is_empty() => 1,
            mod_api::TagMembers::Members(members) => {
                assert_eq!(
                    members
                        .iter()
                        .map(|key| mod_api::__private::item_key_id(*key).unwrap())
                        .collect::<Vec<_>>(),
                    ["minecraft:potion", "minecraft:stick"]
                );
                2
            }
            mod_api::TagMembers::Missing => 0,
            mod_api::TagMembers::Unavailable => panic!("loot has a loaded item table"),
            other => panic!("unexpected tag lookup result: {other:?}"),
        };
        stack.set_count(count);
        Ok(())
    }
}
impl mod_api::ModLootConditionCodec for TagReader {
    fn decode(
        &self,
        _: &serde_json::Value,
    ) -> Result<std::sync::Arc<dyn mod_api::ModLootCondition>, String> {
        Ok(std::sync::Arc::new(TagReader))
    }
}
impl mod_api::ModLootCondition for TagReader {
    fn test(&self, context: &mut dyn LootTypeContext) -> Result<bool, String> {
        let tags = context.tags();
        let tag = tags
            .key(&mod_api::Identifier::parse("test:ingredients").unwrap())
            .unwrap()
            .typed();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        let holds = tags.is_in_tag(stick, tag).unwrap();
        let missing = tags
            .key(&mod_api::Identifier::parse("test:missing").unwrap())
            .unwrap()
            .typed();
        assert_eq!(tags.is_in_tag(stick, missing), Some(false));
        assert_eq!(tags.items(missing), mod_api::TagMembers::Missing);
        Ok(holds)
    }
}
/// Item rows `minecraft:potion` then `minecraft:stick`, with `test:ingredients` holding `members`.
fn ingredient_generation(members: Option<&[String]>) -> sunrise_game_data::tags::TagGeneration {
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    let names = ["minecraft:potion", "minecraft:stick"];
    let ids = names
        .iter()
        .map(|name| mod_api::Identifier::parse(name).unwrap())
        .collect();
    let tags = members.map_or_else(Vec::new, |members| {
        let members = members
            .iter()
            .map(|member| mod_api::Identifier::parse(member).unwrap())
            .collect();
        vec![(
            mod_api::Identifier::parse("test:ingredients").unwrap(),
            members,
        )]
    });
    TagGeneration::bind_with_rows(
        names
            .iter()
            .enumerate()
            .map(|(row, name)| (sunrise_world::rows::RowRegistry::ITEM, *name, row as u32)),
        &TagSources {
            item: RegistrySource { ids, tags },
            ..TagSources::default()
        },
    )
}

struct TagSourcesFixture<'a> {
    rows: &'a sunrise_game_data::tags::TagGeneration,
    rules: std::sync::Arc<dyn sunrise_world::loot::bind::LootRegistry>,
}
impl sunrise_world::loot::bind::GenerationSources for TagSourcesFixture<'_> {
    fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
        self.rows
    }
    fn has_entry(
        &self,
        _registry: sunrise_world::loot::kinds::RegistryKind,
        _id: &mod_api::Identifier,
    ) -> bool {
        false
    }
    fn has_tag(
        &self,
        _registry: sunrise_world::loot::kinds::RegistryKind,
        _tag: &mod_api::Identifier,
    ) -> bool {
        false
    }
    fn has_row_tag(&self, _registry: RowRegistry, _tag: &mod_api::Identifier) -> bool {
        false
    }
    fn has_param_set(&self, _id: &mod_api::Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
        Some(&*self.rules)
    }
}
struct NoMaps;
impl sunrise_world::loot::access::LootEffects for NoMaps {
    fn nearest_structure(
        &mut self,
        _tag: sunrise_world::loot::access::HolderSetRef,
        _from: sunrise_core::position::BlockPos,
        _radius: i32,
        _skip_known: bool,
    ) -> Option<sunrise_core::position::BlockPos> {
        None
    }
    fn create_map(
        &mut self,
        _spec: sunrise_world::loot::access::MapSpec,
    ) -> Result<sunrise_world::loot::access::MapId, LootError> {
        Err(LootError::Effect("no maps".into()))
    }
}
/// Binds `table` as `proof:table` over `generation` with the mod rules and rolls it on a `Given` stream.
fn roll_tag_table(
    generation: &sunrise_game_data::tags::TagGeneration,
    table: serde_json::Value,
) -> Result<Vec<sunrise_items::items::ItemStack>, LootError> {
    use sunrise_world::loot::{
        access::{LootOps, LootStreams},
        bind::{LootGeneration, NamedFamily, NamedValues},
        eval::roll_root,
    };
    let registries = ItemRegistries::bind(generation);
    let defaults = sunrise_world::item_defaults::ItemDefaults::decode(
        br#"{"minecraft:stick":{"minecraft:max_stack_size":64}}"#,
    )
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let items = sunrise_items::items::Items::catalog(
        root.path(),
        &sunrise_world::loot::PackOverlay::NONE,
        &defaults,
    )
    .unwrap();
    let caps = sunrise_items::loot_caps::ItemCaps::new(&items, &registries);
    let id = mod_api::Identifier::parse("proof:table").unwrap();
    let mut named = NamedValues::default();
    named.insert(NamedFamily::Table, &id, table);
    let loot = LootGeneration::bind(
        &named,
        &TagSourcesFixture {
            rows: generation,
            rules: crate::game::loot_types::registry(),
        },
    )
    .unwrap();
    let (reads, facts) = (Reads::new(), context());
    let mut effects = NoMaps;
    let mut random = LegacyRandom::new(0);
    roll_root(
        &loot,
        loot.table_id(&id).unwrap(),
        LootStreams::Given(&mut random),
        LootOps {
            facts: &facts,
            reads: &reads,
            items: &caps,
            dynamic: None,
            effects: &mut effects,
        },
    )
    .map(|root| root.stacks)
}
fn stick_table(modifier: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick"}]}],
        "modifier": modifier
    })
}

#[test]
#[ignore = "daily"]
fn loot_types_read_current_membership_and_order_after_tag_reload() {
    use crate::game::{loot_tags::LootTags, native_entity_refs::tests::run_fresh_cases};
    use mod_api::{Identifier, Tags};
    use std::collections::HashMap;
    use sunrise_items::items::{Items, TagRegistry};

    if run_fresh_cases(
        "game::api_values::loot_values::tests::loot_types_read_current_membership_and_order_after_tag_reload",
        "SUNRISE_LOOT_TAG_LIST_FIXTURE",
        &["reload"],
    ) {
        return;
    }
    super::super::prepare_stack_boundary_tests();
    let mut items = Items::for_tests(HashMap::new());
    with_mods(
        vec![ModEntry::new("tag_reader", Box::new(TagReader))].into(),
        || {
            super::super::prepare_stack_boundary_tests();
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            super::super::resolve_stack_boundary_test_items();
            let name = Identifier::parse("test:ingredients").unwrap();
            let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
            for (members, expected_count, expected_holds, item_tags, tag_names) in [
                (
                    Some(vec![
                        "minecraft:potion".to_owned(),
                        "minecraft:stick".to_owned(),
                    ]),
                    2,
                    true,
                    vec![name.clone()],
                    vec![name.clone()],
                ),
                (Some(Vec::new()), 1, false, vec![], vec![name]),
                (None, 0, false, vec![], vec![]),
            ] {
                let generation = ingredient_generation(members.as_deref());
                items.set_tags(
                    TagRegistry::Item,
                    members
                        .into_iter()
                        .map(|members| ("test:ingredients".into(), members))
                        .collect(),
                );
                let tags = LootTags(&items);
                assert_eq!(tags.item_tags(stick), Some(item_tags));
                assert_eq!(tags.item_tag_names(), Some(tag_names));

                let mut value = stack();
                let mut holds = false;
                apply_type(
                    "tag_reader:count",
                    &serde_json::json!({}),
                    &context(),
                    &mut value,
                    &generation,
                );
                test_type(
                    "tag_reader:member",
                    &serde_json::json!({}),
                    &context(),
                    &mut holds,
                    &generation,
                );
                assert_eq!(value.count(), expected_count);
                assert_eq!(holds, expected_holds);
            }
        },
    );
}

#[test]
fn registered_loot_function_reads_tag_membership_from_the_bound_generation() {
    with_mods(
        vec![ModEntry::new("tag_reader", Box::new(TagReader))].into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            mod_api::__private::resolve_items(["minecraft:stick"]).unwrap();
            for (members, expected) in [(vec!["minecraft:stick".to_owned()], 2), (Vec::new(), 1)] {
                let generation = ingredient_generation(Some(&members));
                let table = stick_table(
                    serde_json::json!({"type": "tag_reader:bound", "tag": "test:ingredients"}),
                );
                let drops = roll_tag_table(&generation, table).unwrap();
                assert_eq!(
                    drops.iter().map(|stack| stack.count as i32).sum::<i32>(),
                    expected,
                    "{members:?}"
                );
            }
        },
    );
}

/// Records damage type tag reads: in a tag, out of it, an absent tag and an unknown type.
struct DamageTagReader(std::sync::Arc<std::sync::Mutex<Vec<[Option<bool>; 4]>>>);
#[mod_api::__subscriptions]
impl Hooks for DamageTagReader {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_loot_function_type(
            &mod_api::Identifier::parse("damage_tag_reader:probe").unwrap(),
            DamageTagReader(self.0.clone()),
        );
    }
}

impl mod_api::ModLootFunctionCodec for DamageTagReader {
    fn decode(&self, _: &serde_json::Value) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
        Ok(std::sync::Arc::new(DamageTagReader(self.0.clone())))
    }
}
impl ModLootFunction for DamageTagReader {
    fn apply(
        &self,
        _: &mut mod_api::LootStackEditor<'_>,
        context: &mut dyn LootTypeContext,
    ) -> Result<(), String> {
        let tags = context.tags();
        let key = |id| {
            tags.key(&mod_api::Identifier::parse(id).unwrap())
                .unwrap()
                .typed()
        };
        let (heat, absent) = (key("dmg:heat"), key("dmg:absent"));
        self.0.lock().unwrap().push([
            tags.damage_type_in_tag("dmg:hot", heat),
            tags.damage_type_in_tag("dmg:cold", heat),
            tags.damage_type_in_tag("dmg:hot", absent),
            tags.damage_type_in_tag("dmg:unknown", heat),
        ]);
        Ok(())
    }
}

#[test]
#[ignore = "daily"]
fn a_loot_function_reads_the_bound_damage_type_tags() {
    use crate::game::native_entity_refs::tests::run_fresh_cases;
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    if run_fresh_cases(
        "game::api_values::loot_values::tests::a_loot_function_reads_the_bound_damage_type_tags",
        "SUNRISE_TEST_LOOT_DAMAGE_TYPE_TAGS",
        &["loot"],
    ) {
        return;
    }
    let ids = |names: &[&str]| -> Vec<mod_api::Identifier> {
        names
            .iter()
            .map(|name| mod_api::Identifier::parse(name).unwrap())
            .collect()
    };
    let generation = TagGeneration::bind_with_rows(
        [
            (RowRegistry::DAMAGE_TYPE, "dmg:hot", 0),
            (RowRegistry::DAMAGE_TYPE, "dmg:cold", 1),
            (RowRegistry::ITEM, "minecraft:stick", 0),
        ],
        &TagSources {
            damage_type: RegistrySource {
                ids: ids(&["dmg:hot", "dmg:cold"]),
                tags: vec![(
                    mod_api::Identifier::parse("dmg:heat").unwrap(),
                    ids(&["dmg:hot"]),
                )],
            },
            item: RegistrySource {
                ids: ids(&["minecraft:stick"]),
                tags: Vec::new(),
            },
            ..TagSources::default()
        },
    );
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "damage_tag_reader",
            Box::new(DamageTagReader(seen.clone())),
        )]
        .into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            mod_api::__private::resolve_items(["minecraft:stick"]).unwrap();
            let drops = roll_tag_table(
                &generation,
                stick_table(serde_json::json!({"type": "damage_tag_reader:probe"})),
            )
            .unwrap();
            assert_eq!(drops.len(), 1, "the function ran and kept the stick");
        },
    );
    assert_eq!(
        *seen.lock().unwrap(),
        [[Some(true), Some(false), Some(false), None]]
    );
}

/// Records what `item_tags` and `item_tag_names` answer inside a loot callback.
struct ItemTagLister(std::sync::Arc<std::sync::Mutex<Vec<ItemTagLists>>>);
type ItemTagLists = (
    Option<Vec<mod_api::Identifier>>,
    Option<Vec<mod_api::Identifier>>,
);
#[mod_api::__subscriptions]
impl Hooks for ItemTagLister {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_loot_function_type(
            &mod_api::Identifier::parse("item_tag_lister:probe").unwrap(),
            ItemTagLister(self.0.clone()),
        );
    }
}

impl mod_api::ModLootFunctionCodec for ItemTagLister {
    fn decode(&self, _: &serde_json::Value) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
        Ok(std::sync::Arc::new(ItemTagLister(self.0.clone())))
    }
}
impl ModLootFunction for ItemTagLister {
    fn apply(
        &self,
        _: &mut mod_api::LootStackEditor<'_>,
        context: &mut dyn LootTypeContext,
    ) -> Result<(), String> {
        let tags = context.tags();
        let stick = mod_api::__private::item_key("minecraft:stick").unwrap();
        self.0
            .lock()
            .unwrap()
            .push((tags.item_tags(stick), tags.item_tag_names()));
        Ok(())
    }
}

/// The generation's rows answer membership only, so a rule's tag listings are `None`.
#[test]
#[ignore = "daily"]
fn a_loot_function_lists_the_loot_datas_item_tags() {
    use crate::game::native_entity_refs::tests::run_fresh_cases;
    if run_fresh_cases(
        "game::api_values::loot_values::tests::a_loot_function_lists_the_loot_datas_item_tags",
        "SUNRISE_TEST_LOOT_ITEM_TAG_LISTS",
        &["loot"],
    ) {
        return;
    }
    let generation = ingredient_generation(Some(&["minecraft:stick".to_owned()]));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "item_tag_lister",
            Box::new(ItemTagLister(seen.clone())),
        )]
        .into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            mod_api::__private::resolve_items(["minecraft:stick"]).unwrap();
            let drops = roll_tag_table(
                &generation,
                stick_table(serde_json::json!({"type": "item_tag_lister:probe"})),
            )
            .unwrap();
            assert_eq!(drops.len(), 1, "the function ran and kept the stick");
        },
    );
    assert_eq!(*seen.lock().unwrap(), [(None, None)]);
}

#[derive(Default)]
struct BlockFluidTagReads {
    tagged_block: Option<Vec<mod_api::Identifier>>,
    untagged_block: Option<Vec<mod_api::Identifier>>,
    class_member: Option<bool>,
    tagged_fluid: Option<Vec<mod_api::Identifier>>,
    untagged_fluid: Option<Vec<mod_api::Identifier>>,
}

struct BlockFluidTagReader(std::sync::Arc<std::sync::Mutex<Vec<BlockFluidTagReads>>>);
#[mod_api::__subscriptions]
impl Hooks for BlockFluidTagReader {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        r.register_loot_function_type(
            &mod_api::Identifier::parse("block_fluid_tag_reader:probe").unwrap(),
            BlockFluidTagReader(self.0.clone()),
        );
    }
}

impl mod_api::ModLootFunctionCodec for BlockFluidTagReader {
    fn decode(&self, _: &serde_json::Value) -> Result<std::sync::Arc<dyn ModLootFunction>, String> {
        Ok(std::sync::Arc::new(BlockFluidTagReader(self.0.clone())))
    }
}

impl ModLootFunction for BlockFluidTagReader {
    fn apply(
        &self,
        _: &mut mod_api::LootStackEditor<'_>,
        context: &mut dyn LootTypeContext,
    ) -> Result<(), String> {
        let tags = context.tags();
        let tagged_block = mod_api::__private::block_key("test:custom_fence").unwrap();
        let untagged_block = mod_api::__private::block_key("test:plain_block").unwrap();
        let tagged_fluid = mod_api::__private::fluid_key("test:custom_water").unwrap();
        let untagged_fluid = mod_api::__private::fluid_key("test:plain_fluid").unwrap();
        let class_fence = tags
            .key(&mod_api::Identifier::parse("sunrise:class/fence").unwrap())
            .unwrap()
            .typed();
        self.0.lock().unwrap().push(BlockFluidTagReads {
            tagged_block: tags.block_tags(tagged_block),
            untagged_block: tags.block_tags(untagged_block),
            class_member: tags.block_in_tag(tagged_block, class_fence),
            tagged_fluid: tags.fluid_tags(tagged_fluid),
            untagged_fluid: tags.fluid_tags(untagged_fluid),
        });
        Ok(())
    }
}

/// Item row `minecraft:stick` and block rows `test:custom_fence`, `test:plain_block`, with the fence in `test:fences` and `sunrise:class/fence`.
fn block_class_generation() -> sunrise_game_data::tags::TagGeneration {
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    let id = |text: &str| mod_api::Identifier::parse(text).unwrap();
    let fence = vec![id("test:custom_fence")];
    let blocks = ["test:custom_fence", "test:plain_block"];
    let rows = std::iter::once((RowRegistry::ITEM, "minecraft:stick", 0)).chain(
        blocks
            .iter()
            .enumerate()
            .map(|(row, name)| (RowRegistry::BLOCK, *name, row as u32)),
    );
    TagGeneration::bind_with_rows(
        rows,
        &TagSources {
            item: RegistrySource {
                ids: vec![id("minecraft:stick")],
                tags: Vec::new(),
            },
            block: RegistrySource {
                ids: blocks.iter().map(|name| id(name)).collect(),
                tags: vec![
                    (id("test:fences"), fence.clone()),
                    (id("sunrise:class/fence"), fence),
                ],
            },
            ..TagSources::default()
        },
    )
}

/// The generation's rows answer membership only, so block and fluid tag listings are `None` while class membership reads through.
#[test]
fn loot_function_reads_block_class_membership_and_gets_no_tag_listings() {
    let generation = block_class_generation();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    with_mods(
        vec![ModEntry::new(
            "block_fluid_tag_reader",
            Box::new(BlockFluidTagReader(seen.clone())),
        )]
        .into(),
        || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            mod_api::__private::resolve_items(["minecraft:stick"]).unwrap();
            mod_api::__private::resolve_block_keys(
                ["test:custom_fence", "test:plain_block"],
                |_| {
                    let properties = std::collections::BTreeMap::new();
                    sunrise_mod_runtime::block_definitions::BlockDefinition::new(&[&properties], 0)
                        .map_err(|error| format!("{error:?}"))
                },
            )
            .unwrap();
            mod_api::__private::resolve_fluids(
                &["test:custom_water", "test:plain_fluid"],
                &sunrise_world::fluid::FluidKind::ALL.map(|kind| kind.name()),
            )
            .unwrap();
            let drops = roll_tag_table(
                &generation,
                stick_table(serde_json::json!({"type": "block_fluid_tag_reader:probe"})),
            )
            .unwrap();
            assert_eq!(drops.len(), 1, "the function ran and kept the stick");
        },
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the function ran once");
    assert_eq!(seen[0].tagged_block, None);
    assert_eq!(seen[0].untagged_block, None);
    assert_eq!(seen[0].class_member, Some(true));
    assert_eq!(seen[0].tagged_fluid, None);
    assert_eq!(seen[0].untagged_fluid, None);
}
