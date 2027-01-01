use super::*;
use mod_api::{Hooks, ItemPart, Registrar, RegistrationContext};
use sunrise_world::loot::access::{
    BlockPropertyKind, ClockLayout, ClockValues, EnvAttr, EnvValue, HolderSetRef, LevelFacts,
    LootBlockDefinition, LootItems, LootNbtRead, ParamSet,
};
use sunrise_world::rows::BlockRow;

struct NoBlock(mod_api::Identifier);
impl LootBlockDefinition for NoBlock {
    fn id(&self) -> &mod_api::Identifier {
        &self.0
    }
    fn property(&self, _: &str) -> Option<BlockPropertyKind<'_>> {
        None
    }
}
struct QueryReads {
    clocks: ClockValues,
    level: mod_api::Identifier,
    block: NoBlock,
}
impl QueryReads {
    fn new() -> Self {
        let layout = ClockLayout::builtin();
        let totals: std::sync::Arc<[i64]> = layout.ids().map(|_| 0).collect();
        Self {
            clocks: ClockValues::new(layout, totals).unwrap(),
            level: mod_api::Identifier::parse("test:level").unwrap(),
            block: NoBlock(mod_api::Identifier::parse("minecraft:air").unwrap()),
        }
    }
}
impl LootLevelReads for QueryReads {
    fn level(&self) -> LevelFacts<'_> {
        LevelFacts {
            id: &self.level,
            game_time: 0,
            day_time: 0,
        }
    }
    fn clocks(&self) -> &ClockValues {
        &self.clocks
    }
    fn weather(&self) -> WeatherFacts {
        WeatherFacts::default()
    }
    fn block(&self, _: sunrise_core::position::BlockPos) -> BlockFacts<'_> {
        BlockFacts {
            block: BlockRow(0),
            properties: &[],
            definition: &self.block,
            entity: None,
        }
    }
    fn biome_in(&self, _: sunrise_core::position::BlockPos, _: HolderSetRef) -> bool {
        false
    }
    fn env(&self, _: EnvAttr, _: sunrise_core::geometry::Vec3) -> EnvValue {
        EnvValue::Bool(false)
    }
    fn storage(&self, _: &mod_api::Identifier) -> Option<&dyn LootNbtRead> {
        None
    }
    fn score(&self, _: &str, _: &str) -> Option<i32> {
        None
    }
}
fn read_query(params: &mod_api::LootParamsView<'_>) {
    assert_eq!(params.queried_table_id(), "minecraft:blocks/short_grass");
    let stack = params.queried_stack().unwrap();
    assert_eq!(
        mod_api::__private::item_key_id(stack.item()).unwrap(),
        "minecraft:stick"
    );
    assert_eq!(stack.count(), 3);
    assert_eq!(stack.damage(), 2);
    let retained = stack.project().unwrap();
    assert_eq!((retained.count(), retained.damage()), (3, 2));
}
#[test]
fn queried_parameters_reach_native_mod_condition() {
    crate::game::api_values::prepare_stack_boundary_tests();
    mod_platform::testing::with_mods(Vec::<mod_api::ModEntry>::new().into(), || {
        crate::game::api_values::prepare_stack_boundary_tests();
        mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
            .unwrap();
        crate::game::api_values::resolve_stack_boundary_test_items();
        let items = sunrise_items::items::Items::default();
        let tags = empty_tags();
        let registries = sunrise_items::loot_caps::ItemRegistries::bind(&tags);
        let caps = sunrise_items::loot_caps::ItemCaps::new(&items, &registries);
        let mut candidate =
            caps.from_stack(sunrise_items::items::ItemStack::new("minecraft:stick", 3));
        caps.edit(&mut candidate).set_damage(2);
        let facts = LootFacts {
            set: ParamSet::default(),
            origin: None,
            this: None,
            interacting: None,
            target: None,
            attacker: None,
            direct_attacker: None,
            last_damage_player: None,
            damage: None,
            tool: None,
            tool_extra: None,
            explosion_radius: None,
            block: None,
            enchantment_level: None,
            enchantment_active: None,
            container: None,
            luck: 0.0,
        };
        let reads = QueryReads::new();
        let rows = LootParamRows::new(&facts, &registries, &reads)
            .unwrap()
            .with_query(Some("minecraft:blocks/short_grass"), Some(&candidate));
        read_query(&loot_params(&rows));
    });
}
#[derive(Clone)]
struct Ability {
    answer: bool,
    expected_item: &'static str,
    expected_initial: bool,
}
#[mod_api::sunrise_part]
impl ItemPart for Ability {
    fn can_perform_action(
        &self,
        context: &mod_api::ItemAbilityContext<'_>,
        event: &mut mod_api::CanPerformActionEvent<'_>,
    ) {
        assert_eq!(
            mod_api::__private::item_key_id(event.stack.item()),
            Some(self.expected_item)
        );
        let tag = context
            .tags()
            .key(&mod_api::Identifier::parse("test:ability_tools").unwrap())
            .expect("tag key resolves");
        assert_eq!(
            context.tags().is_in_tag(event.stack.item(), tag.typed()),
            Some(true)
        );
        if event.ability == "shears_dig" {
            assert_eq!(event.can_perform, self.expected_initial);
            event.can_perform = self.answer;
        }
    }
}
struct Abilities;
#[mod_api::__subscriptions]
impl Hooks for Abilities {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let grant = r.item_key("minecraft:stick");
        let deny = r.item_key("minecraft:shears");
        r.item_part(
            grant,
            Ability {
                answer: true,
                expected_item: "minecraft:stick",
                expected_initial: false,
            },
        );
        r.item_part(
            deny,
            Ability {
                answer: false,
                expected_item: "minecraft:shears",
                expected_initial: true,
            },
        );
    }
}
#[test]
#[ignore = "daily"]
fn queried_ability_parts_grant_and_deny() {
    crate::game::in_own_process(
        "game::api_values::loot_values::query_tests::queried_ability_parts_grant_and_deny",
        queried_ability_parts_grant_and_deny_isolated,
    );
}
fn queried_ability_parts_grant_and_deny_isolated() {
    crate::game::api_values::prepare_stack_boundary_tests();
    assert!(
        sunrise_world::native_load_hooks::install(
            sunrise_world::native_load_hooks::NativeLoadHooks {
                item_ability_default: sunrise_items::item_abilities::vanilla_can_perform,
                loot_ability: dispatch_loot_ability,
                loot_table_load: |_, _, _| {},
                modify_default_components: |_, _, _| {},
                loot_registry: || None,
            }
        )
        .is_ok()
    );
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("abilities", Box::new(Abilities))].into();
    mod_platform::testing::with_mods(mods.clone(), || {
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_api::__private::mark_game_thread();
        mod_api::__private::resolve_items([
            "minecraft:stick",
            "minecraft:shears",
            "minecraft:stone_pickaxe",
        ])
        .unwrap();
        for (item, initial, expected) in [
            ("minecraft:stick", false, true),
            ("minecraft:shears", true, false),
            ("minecraft:stone_pickaxe", false, false),
        ] {
            let tool = sunrise_items::items::ItemStack::new(item, 1);
            let items = sunrise_items::items::Items::for_tests(Default::default());
            let mut holds = items.vanilla_can_perform(item, "shears_dig");
            assert_eq!(holds, initial);
            dispatch_loot_ability(&tool, "shears_dig", &Tags, &mut holds);
            assert_eq!(holds, expected);

            let query = engine::query::LootQuery::default();
            query.set_id("minecraft:blocks/short_grass");
            for ability in ["shears_dig", "unknown_ability", "minecraft:shears_dig"] {
                let condition = serde_json::json!({"type":"neoforge:can_item_perform_ability","ability":ability});
                let answer = engine::query::condition(
                    &condition,
                    &query,
                    Some(&tool as &dyn engine::LootAbilityTool),
                    &Tags,
                    |item, ability| items.vanilla_can_perform(item, ability),
                );
                assert_eq!(answer, Some(ability == "shears_dig" && expected));
                assert_eq!(
                    engine::query::condition(&condition, &query, None, &Tags, |item, ability| {
                        items.vanilla_can_perform(item, ability)
                    },),
                    Some(false)
                );
            }
            // Empty or air tools and unrelated conditions never dispatch.
            let empty_tool = sunrise_items::items::ItemStack::new(item, 0);
            let air_tool = sunrise_items::items::ItemStack::new("minecraft:air", 1);
            let ability_condition = serde_json::json!({"type":"neoforge:can_item_perform_ability","ability":"shears_dig"});
            for skipped in [&empty_tool, &air_tool] {
                assert_eq!(
                    engine::query::condition(
                        &ability_condition,
                        &query,
                        Some(skipped as &dyn engine::LootAbilityTool),
                        &Tags,
                        |item, ability| items.vanilla_can_perform(item, ability),
                    ),
                    Some(false)
                );
            }
            let unrelated = serde_json::json!({"type":"minecraft:random_chance","chance":0.5});
            assert_eq!(
                engine::query::condition(
                    &unrelated,
                    &query,
                    Some(&tool as &dyn engine::LootAbilityTool),
                    &Tags,
                    |item, ability| items.vanilla_can_perform(item, ability),
                ),
                None
            );
        }
    });
}

struct Tags;
impl engine::LootTags for Tags {
    fn members(&self, registry: &str, tag: &str) -> Option<Vec<String>> {
        (registry == "item" && tag == "test:ability_tools")
            .then(|| vec!["minecraft:stick".into(), "minecraft:shears".into()])
    }
    fn item_tag_names(&self) -> Option<&engine::ItemTagNames> {
        None
    }
}
