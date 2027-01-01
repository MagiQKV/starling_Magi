//! What a loot roll reads of its block entity and its place (`MatchBlock`, `LocationCheck`),
//! through the game's own rolls: a block's drops (`Block.getDrops`) and a table rolled at a
//! position (`LevelRef::roll_loot`, `/loot … fish`).
use super::*;
use crate::game::ServerGame;
use std::sync::Arc;
use sunrise_core::{
    nbt::Tag,
    position::ChunkPos,
    prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS},
};
use sunrise_gameplay_common::game::{
    chat_common::ChatCommonGameExt1 as _,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
};
use sunrise_level::chunk::Chunk;

/// Runs `test` in a game whose world pack adds `tables` (`namespace/path` and JSON), with
/// the chunk at the origin loaded and a stone floor at y 99.
fn with_tables(
    name: &str,
    tables: &[(&str, &str)],
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    crate::game::native_entity_refs::tests::with_game(|game| {
        run_with_tables(game, name, tables, test);
    });
}

fn with_tables_at(
    root: std::path::PathBuf,
    name: &str,
    tables: &[(&str, &str)],
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    crate::game::native_entity_refs::tests::with_game_at(root, |game| {
        run_with_tables(game, name, tables, test);
    });
}

fn run_with_tables(
    game: &mut ServerGame<'_>,
    name: &str,
    tables: &[(&str, &str)],
    test: impl FnOnce(&mut ServerGame<'_>, &mut crate::game::server_side::ServerTurn),
) {
    game.with_turn(|game, lp| {
        let root = std::env::temp_dir().join(format!("loot-context-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        game.options.game_dir = Some(root.join("game"));
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let world_dir = root.join("world");
        game.server.session.install_fixture_root(&world_dir);
        let pack = world_dir.join("datapacks/context");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"loot context fixture"}}"#,
        )
        .unwrap();
        for (id, json) in tables {
            let (namespace, path) = id.split_once('/').unwrap();
            let file = pack.join(format!("data/{namespace}/loot_table/{path}.json"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, json).unwrap();
        }
        std::fs::write(
            world_dir.join("datapacks.json"),
            r#"{"enabled":["vanilla","file/context"],"disabled":[]}"#,
        )
        .unwrap();
        let stack = game.reload_datapacks(lp, false, &[]).unwrap();
        game.server.world_tables.0 = game
            .stage_world_tables(lp, &stack, false, &game.options.resources.clone())
            .unwrap()
            .tables;
        game.ensure_datapacks(lp);
        assert!(game.run_command(lp, "forceload add 0 0 15 15"));
        assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
        test(game, lp);
        let _ = std::fs::remove_dir_all(&root);
    });
}

fn names(stacks: &[ItemStack]) -> Vec<&str> {
    let mut names: Vec<_> = stacks.iter().map(|s| &*s.item).collect();
    names.sort_unstable();
    names
}

/// `MatchBlock` tests the block state, then the predicate's NBT against the block entity's
/// `saveWithFullMetadata` (its id and position, its stored components, no `keepPacked`) and
/// its components against `collectComponents`.
#[test]
#[ignore = "daily"]
fn match_block_reads_the_block_entitys_full_data() {
    const CHEST: &str = r#"{"type":"minecraft:block","pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
         "condition":{"type":"minecraft:match_block","blocks":"minecraft:chest",
            "predicates":{"minecraft:custom_data":"{k:1b}"}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
         "condition":{"type":"minecraft:match_block",
            "nbt":"{id:\"minecraft:chest\",x:4,y:100,z:4,components:{\"minecraft:custom_data\":{k:1b}}}"}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
         "condition":{"type":"minecraft:match_block","nbt":"{keepPacked:0b}"}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:apple"}],
         "condition":{"type":"minecraft:match_block","blocks":"minecraft:stone"}}
    ]}"#;
    with_tables("match", &[("minecraft/blocks/chest", CHEST)], |game, lp| {
        assert!(game.run_command(lp, "setblock 4 100 4 minecraft:chest"));
        assert!(game.run_command(lp, "setblock 6 100 4 minecraft:chest"));
        // The chest at 4 was loaded from a save that kept a stored component patch, as a
        // chest placed from an item with custom data keeps it (`BlockEntity.components`).
        let stored = Tag::compound([
            ("id", Tag::String("minecraft:chest".into())),
            ("x", Tag::Int(4)),
            ("y", Tag::Int(100)),
            ("z", Tag::Int(4)),
            ("Items", Tag::List(Vec::new())),
            (
                "components",
                Tag::compound([(
                    "minecraft:custom_data",
                    Tag::compound([("k", Tag::Byte(1))]),
                )]),
            ),
        ]);
        lp.common.lv.world.with_chunk_extras((4, 100, 4), |extras| {
            extras.block_entity_sources.push(((4, 100, 4), stored))
        });
        let drops =
            |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn, x: i32| {
                let at = BlockPos::new(x, 100, 4);
                let state = lp.common.lv.world.block(x, 100, 4);
                game.with_level(lp, |_, level, _| {
                    block_drops_of(level, at, state, None, None)
                })
            };
        assert_eq!(
            names(&drops(game, lp, 4)),
            ["minecraft:diamond", "minecraft:gold_ingot"]
        );
        assert!(drops(game, lp, 6).is_empty());
    });
}

/// `LocationCheck` needs an origin, holds with no predicate, and reads the level at the
/// origin moved by its offsets: a block there, and a dimension even where nothing is loaded.
#[test]
#[ignore = "daily"]
fn location_check_reads_the_level_at_the_roll_origin() {
    const WHERE: &str = r#"{"pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
         "condition":{"type":"minecraft:location_check","offsetY":-1,
            "predicate":{"block":{"blocks":"minecraft:stone"}}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
         "condition":{"type":"minecraft:location_check"}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:apple"}],
         "condition":{"type":"minecraft:location_check",
            "predicate":{"dimension":"minecraft:overworld"}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
         "condition":{"type":"minecraft:location_check",
            "predicate":{"position":{"y":{"min":1000}}}}}
    ]}"#;
    with_tables("where", &[("test/where", WHERE)], |game, lp| {
        let mut roll = |origin| {
            names(
                &game
                    .roll_table_at(lp, "test:where", origin, None, None, 0.0)
                    .unwrap(),
            )
            .join(",")
        };
        assert_eq!(roll(None), "");
        assert_eq!(
            roll(Some([2.5, 100.5, 2.5])),
            "minecraft:apple,minecraft:diamond,minecraft:emerald"
        );
        assert_eq!(
            roll(Some([2.5, 101.5, 2.5])),
            "minecraft:apple,minecraft:emerald"
        );
        assert_eq!(
            roll(Some([4000.5, 100.5, 2.5])),
            "minecraft:apple,minecraft:emerald"
        );
    });
}

/// A `location_check`'s block predicate reads the block entity at the offset position
/// through the same `saveWithFullMetadata` as `match_block`: a chest loaded with a stored
/// `custom_data` patch answers it, by components and by NBT, whether the table is rolled by
/// the game (`/loot … fish`'s roll), by `LevelRef::roll_loot` or by `LevelRef::block_drops`
/// of the stone beside it.
#[test]
#[ignore = "daily"]
fn location_check_reads_the_offset_block_entitys_full_data() {
    const POOLS: &str = r#"[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
         "condition":{"type":"minecraft:location_check","offsetX":-1,
            "predicate":{"block":{"blocks":"minecraft:chest",
                "predicates":{"minecraft:custom_data":"{k:1b}"}}}}},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
         "condition":{"type":"minecraft:location_check","offsetX":-1,
            "predicate":{"block":{
                "nbt":"{components:{\"minecraft:custom_data\":{k:1b}}}"}}}}
    ]"#;
    let near = format!(r#"{{"pools":{POOLS}}}"#);
    let stone = format!(r#"{{"type":"minecraft:block","pools":{POOLS}}}"#);
    with_tables(
        "offset",
        &[("test/near", &near), ("minecraft/blocks/stone", &stone)],
        |game, lp| {
            assert!(game.run_command(lp, "setblock 4 100 4 minecraft:chest"));
            assert!(game.run_command(lp, "setblock 5 100 4 minecraft:stone"));
            assert!(game.run_command(lp, "setblock 4 100 8 minecraft:chest"));
            assert!(game.run_command(lp, "setblock 5 100 8 minecraft:stone"));
            let stored = Tag::compound([
                ("id", Tag::String("minecraft:chest".into())),
                ("x", Tag::Int(4)),
                ("y", Tag::Int(100)),
                ("z", Tag::Int(4)),
                ("Items", Tag::List(Vec::new())),
                (
                    "components",
                    Tag::compound([(
                        "minecraft:custom_data",
                        Tag::compound([("k", Tag::Byte(1))]),
                    )]),
                ),
            ]);
            lp.common.lv.world.with_chunk_extras((4, 100, 4), |extras| {
                extras.block_entity_sources.push(((4, 100, 4), stored))
            });
            let level = game.level(lp, "minecraft:overworld").unwrap();
            let both = ["minecraft:diamond", "minecraft:gold_ingot"];
            for (z, expected) in [(4, &both[..]), (8, &[][..])] {
                let origin = [5.5, 100.5, f64::from(z) + 0.5];
                let rolled = game.roll_table_at(lp, "test:near", Some(origin), None, None, 0.0);
                assert_eq!(
                    names(&rolled.unwrap()),
                    expected,
                    "the game's roll at z {z}"
                );
                let rolled = game.level_roll_loot(lp, level, "test:near", origin, None, None, 0.0);
                assert_eq!(
                    names(&rolled.unwrap()),
                    expected,
                    "LevelRef::roll_loot at z {z}"
                );
                let dropped = game.level_block_drops(lp, level, [5, 100, z], None, None);
                assert_eq!(
                    names(&dropped.unwrap()),
                    expected,
                    "LevelRef::block_drops at z {z}"
                );
            }
        },
    );
}

/// Reads whose weather is `weather`, over the proof reads' level, clocks and blocks.
struct WeatherReads {
    inner: sunrise_world::proof::k_p1::ProofReads,
    weather: sunrise_world::loot::access::WeatherFacts,
}

impl sunrise_world::loot::access::LootLevelReads for WeatherReads {
    fn level(&self) -> sunrise_world::loot::access::LevelFacts<'_> {
        self.inner.level()
    }
    fn clocks(&self) -> &sunrise_world::loot::access::ClockValues {
        self.inner.clocks()
    }
    fn weather(&self) -> sunrise_world::loot::access::WeatherFacts {
        self.weather
    }
    fn block(
        &self,
        at: sunrise_core::position::BlockPos,
    ) -> sunrise_world::loot::access::BlockFacts<'_> {
        self.inner.block(at)
    }
    fn biome_in(
        &self,
        at: sunrise_core::position::BlockPos,
        set: sunrise_world::loot::access::HolderSetRef,
    ) -> bool {
        self.inner.biome_in(at, set)
    }
    fn env(
        &self,
        attr: sunrise_world::loot::access::EnvAttr,
        at: sunrise_core::geometry::Vec3,
    ) -> sunrise_world::loot::access::EnvValue {
        self.inner.env(attr, at)
    }
    fn storage(
        &self,
        id: &sunrise_core::identifier::Identifier,
    ) -> Option<&dyn sunrise_world::loot::access::LootNbtRead> {
        self.inner.storage(id)
    }
    fn score(&self, holder: &str, objective: &str) -> Option<i32> {
        self.inner.score(holder, objective)
    }
}

/// Rolls the `minecraft:weather_check` table `table` once, as a level whose weather is `weather` reads it.
fn roll_weather_table(
    table: &str,
    weather: sunrise_world::loot::access::WeatherFacts,
) -> Vec<ItemStack> {
    use sunrise_core::identifier::Identifier;
    use sunrise_game_data::tags::{RegistrySource, TagGeneration, TagSources};
    use sunrise_items::loot_caps::{ItemCaps, ItemRegistries};
    use sunrise_world::loot::access::{
        ClockLayout, ClockValues, LootFacts, LootOps, LootStreams, ParamSet,
    };
    use sunrise_world::loot::{LootData, PackOverlay, eval};
    use sunrise_world::proof::k_p1::{ProofEffects, ProofReads};
    use sunrise_world::rows::RowRegistry;

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let dir = root.join("data/minecraft/loot_table");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("weather_check.json"), table).unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = sunrise_world::item_defaults::read(root).unwrap();
    let ids = ["minecraft:diamond", "minecraft:gold_ingot"];
    let sources = TagSources {
        item: RegistrySource {
            ids: ids.map(|id| Identifier::parse(id).unwrap()).to_vec(),
            tags: Vec::new(),
        },
        ..Default::default()
    };
    let tags = TagGeneration::bind_with_rows(
        ids.into_iter()
            .zip(0..)
            .map(|(id, row)| (RowRegistry::ITEM, id, row)),
        &sources,
    );
    let items = sunrise_items::items::Items::for_tests(Default::default());
    let loot = LootData::load(
        root,
        &PackOverlay::NONE,
        &defaults,
        |_| {},
        &crate::game::loot_facts::generation_sources(&tags, &items),
    )
    .unwrap();
    let id = loot
        .table_id(&Identifier::parse("minecraft:weather_check").unwrap())
        .unwrap();
    let registries = ItemRegistries::bind(&tags);
    let caps = ItemCaps::new(&items, &registries);
    let layout = ClockLayout::builtin();
    let totals: std::sync::Arc<[i64]> = layout.ids().map(|_| 0).collect();
    let reads = WeatherReads {
        inner: ProofReads::new(ClockValues::new(layout, totals).unwrap()),
        weather,
    };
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
    let mut effects = ProofEffects::default();
    let mut random = sunrise_core::random::LegacyRandom::new(1);
    eval::roll_root(
        loot.generation(),
        id,
        LootStreams::Given(&mut random),
        LootOps {
            facts: &facts,
            reads: &reads,
            items: &caps,
            dynamic: None,
            effects: &mut effects,
        },
    )
    .unwrap()
    .stacks
}

const WEATHER_TABLE: &str = r#"{"pools":[
    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
     "condition":{"type":"minecraft:weather_check","raining":true}},
    {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:gold_ingot"}],
     "condition":{"type":"minecraft:weather_check","raining":false}}
]}"#;

/// At exactly `0.2_f32` the widened compare of `loot_weather` says raining, so the rainy pool drops.
#[test]
fn weather_check_at_exact_f32_threshold_picks_the_vanilla_drop() {
    let (raining, thundering) =
        sunrise_gameplay_common::game::weather::loot_weather((0.2_f32, 0.9_f32), true);
    assert_eq!((raining, thundering), (true, false));
    let weather = sunrise_world::loot::access::WeatherFacts {
        raining,
        thundering,
    };
    let drops = roll_weather_table(WEATHER_TABLE, weather);
    assert_eq!(names(&drops), ["minecraft:diamond"]);
}

/// The game's roll reads the level's `f32` rain level widened to `f64` against 0.2, as `Level.isRaining` does.
#[test]
#[ignore = "daily"]
fn weather_check_through_the_game_roll_picks_the_vanilla_drop() {
    use crate::game::native_entity_refs::tests::run_fresh_cases;

    // Game setup touches process-wide save metadata; leave the test runner's state alone.
    if run_fresh_cases(
        "game::server_side::spill::loot_context_tests::weather_check_through_the_game_roll_picks_the_vanilla_drop",
        "SUNRISE_WEATHER_LOOT_CONTEXT_CHILD",
        &["weather_check"],
    ) {
        return;
    }

    with_tables("weather", &[("test/weather", WEATHER_TABLE)], |game, lp| {
        lp.common.lv.world.weather.rain_level = (0.2_f32, 0.2_f32);
        let drops = game
            .roll_table_at(lp, "test:weather", Some([2.5, 100.5, 2.5]), None, None, 0.0)
            .unwrap();
        assert_eq!(names(&drops), ["minecraft:diamond"]);
    });
}

/// A mod's own loot condition and function types, loaded from a world pack's block table.
mod mod_loot_types {
    use super::*;
    use mod_api::{
        Hooks, Identifier, LootStackEditor, LootTypeContext, ModEntry, ModLootCondition,
        ModLootConditionCodec, ModLootFunction, ModLootFunctionCodec, Registrar,
        RegistrationContext,
    };

    struct Flag(bool);
    impl ModLootCondition for Flag {
        fn test(&self, _: &mut dyn LootTypeContext) -> Result<bool, String> {
            Ok(self.0)
        }
    }

    struct SetCount(i32);
    impl ModLootFunction for SetCount {
        fn apply(
            &self,
            stack: &mut LootStackEditor<'_>,
            _: &mut dyn LootTypeContext,
        ) -> Result<(), String> {
            stack.set_count(self.0);
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    struct Types;
    struct DirectSetCount;
    #[mod_api::__subscriptions]
    impl Hooks for Types {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            r.register_loot_condition_type(&Identifier::parse("proof:flag").unwrap(), Types);
            r.register_loot_function_type(&Identifier::parse("proof:set_count").unwrap(), Types);
            r.register_loot_function_type(
                &Identifier::parse("proof:direct_set_count").unwrap(),
                DirectSetCount,
            );
        }
    }
    impl ModLootConditionCodec for Types {
        fn decode(&self, data: &serde_json::Value) -> Result<Arc<dyn ModLootCondition>, String> {
            let pass = data["pass"].as_bool().ok_or("pass: expected boolean")?;
            Ok(Arc::new(Flag(pass)))
        }
    }
    impl ModLootFunctionCodec for Types {
        fn decode(&self, data: &serde_json::Value) -> Result<Arc<dyn ModLootFunction>, String> {
            let count = data["count"].as_i64().ok_or("count: expected integer")?;
            Ok(Arc::new(SetCount(count as i32)))
        }
    }
    impl ModLootFunctionCodec for DirectSetCount {
        fn conditional(&self) -> bool {
            false
        }
        fn decode(&self, data: &serde_json::Value) -> Result<Arc<dyn ModLootFunction>, String> {
            let count = data["condition"]["count"]
                .as_i64()
                .ok_or("condition.count: expected integer")?;
            Ok(Arc::new(SetCount(count as i32)))
        }
    }

    /// The mod overrides stone's drops: conditional sticks, no diamond behind its failing flag, and iron sized by a direct codec owning `condition`.
    const STONE: &str = r#"{"type":"minecraft:block","pools":[
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
            "condition":{"type":"proof:flag","pass":true},
            "modifier":{"type":"proof:set_count","count":7}}]},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
            "condition":{"type":"proof:flag","pass":false}}]},
        {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:iron_ingot",
            "modifier":{"type":"proof:direct_set_count","condition":{"count":7}}}]}
    ]}"#;

    /// A table naming a mod's registered loot condition and function types must load on the server and drop through both.
    #[test]
    #[ignore = "daily"]
    fn a_mods_loot_condition_and_function_types_load_and_drive_block_drops() {
        use crate::game::native_entity_refs::tests::run_fresh_cases;

        if run_fresh_cases(
            "game::server_side::spill::loot_context_tests::mod_loot_types::a_mods_loot_condition_and_function_types_load_and_drive_block_drops",
            "SUNRISE_MOD_LOOT_TYPES_CHILD",
            &["block_drops"],
        ) {
            return;
        }

        let mods = vec![ModEntry::new("proof", Box::new(Types))].into();
        mod_platform::testing::with_mods(mods, || {
            mod_platform::__private::part_tests::install_parts_fixture(mod_api::__private::mods())
                .unwrap();
            sunrise_gameplay_common::game::native_data_bound::tests::install_default_component_loads();
            let root = crate::prepared_test_root::prepared_root(&[
                sunrise_core::prepared_test_support::SERVER_INPUTS,
            ]);
            with_tables_at(
                root,
                "mod-types",
                &[("minecraft/blocks/stone", STONE)],
                |game, lp| {
                    assert!(game.run_command(lp, "setblock 4 100 4 minecraft:stone"));
                    let at = BlockPos::new(4, 100, 4);
                    let state = lp.common.lv.world.block(4, 100, 4);
                    let drops = game.with_level(lp, |_, level, _| {
                        block_drops_of(level, at, state, None, None)
                    });
                    let counted: Vec<_> = drops.iter().map(|s| (&*s.item, s.count)).collect();
                    assert_eq!(
                        counted,
                        [("minecraft:stick", 7), ("minecraft:iron_ingot", 7)]
                    );
                },
            );
        });
    }
}

/// Loot functions name a mod's component types, and a destroyed block's item carries its block entity's values.
#[test]
#[ignore = "daily"]
fn a_destroyed_blocks_item_carries_a_mods_components() {
    use crate::game::native_entity_refs::tests::run_fresh_cases;
    use sunrise_core::nbt::Compound;
    use sunrise_gameplay_common::game::mods::register_components;
    use sunrise_level::containers::{BlockEntity, ModBlockEntity, ModBlockEntityFields};

    // Component types are registered once per process.
    if run_fresh_cases(
        "game::server_side::spill::loot_context_tests::a_destroyed_blocks_item_carries_a_mods_components",
        "SUNRISE_MOD_COMPONENT_LOOT_CHILD",
        &["components"],
    ) {
        return;
    }

    struct Pots;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Pots {
        fn component_types(
            &self,
            _: &mod_api::RegistrationContext,
            event: &mut mod_api::ComponentTypesEvent<'_>,
        ) {
            event.register("example:meal".into());
            event.register("example:lid".into());
        }
    }
    let prepared = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
    mod_platform::testing::with_mods(
        vec![mod_api::ModEntry::new("example", Box::new(Pots))].into(),
        || register_components(&prepared),
    )
    .unwrap();

    const SET: &str = r#"{"type":"minecraft:set_components",
        "components":{"example:meal":{"from":"table"},"!example:lid":{}}}"#;
    const HIDE: &str = r#"{"type":"minecraft:toggle_tooltips","toggles":{"example:meal":false}}"#;
    let copy = |lists: &str| {
        format!(r#"{{"type":"minecraft:copy_components","source":"block_entity"{lists}}}"#)
    };
    let with_meal = copy(r#","include":["minecraft:custom_name","example:meal"]"#);
    let (held, set) = (Some("block"), Some("table"));
    // The block, its table's functions, and where the drop's meal and lid come from.
    let cases = [
        ("barrel", with_meal.clone(), held, None),
        (
            "dropper",
            copy(r#","exclude":["example:meal"]"#),
            None,
            held,
        ),
        ("dispenser", copy(""), held, held),
        (
            "hopper",
            copy(r#","include":["example:meal","example:lid"],"exclude":["example:lid"]"#),
            held,
            None,
        ),
        // The copy puts both on the item first.
        ("furnace", format!("{},{SET},{HIDE}", copy("")), set, None),
        ("smoker", format!("{SET},{with_meal}"), held, None),
    ];
    let tables: Vec<_> = cases
        .iter()
        .map(|(block, functions, ..)| {
            let table = format!(
                r#"{{"type":"minecraft:block","pools":[{{"rolls":1,"entries":[
                    {{"type":"minecraft:item","name":"minecraft:{block}","modifier":[{functions}]}}]}}]}}"#
            );
            (format!("minecraft/blocks/{block}"), table)
        })
        .collect();
    let tables: Vec<_> = tables.iter().map(|(id, table)| (&**id, &**table)).collect();

    with_tables_at(prepared, "mod-components", &tables, |game, lp| {
        const AT: (i32, i32, i32) = (4, 100, 4);
        let from = |source: Option<&str>| {
            source.map(|source| Tag::compound([("from", Tag::String(source.into()))]))
        };
        let components =
            Tag::compound(["example:meal", "example:lid"].map(|id| (id, from(held).unwrap())));
        let carried = |stack: &ItemStack| {
            let data = stack.data();
            ["example:meal", "example:lid"].map(|id| data.and_then(|data| data.other(id)).cloned())
        };
        let destroy = |game: &mut ServerGame<'_>, lp: &mut crate::game::server_side::ServerTurn| {
            let before = lp.common.lv.bodies.items.iter().len();
            assert!(game.run_command(lp, "setblock 4 100 4 air destroy"));
            game.flush_spill(lp);
            let drops: Vec<_> = lp.common.lv.bodies.items.iter().skip(before).collect();
            assert_eq!(drops.len(), 1);
            drops[0].1.stack.clone()
        };
        // A mod's own block entity keeps its components in its saved compound.
        let place_pot = |game: &mut ServerGame<'_>,
                         lp: &mut crate::game::server_side::ServerTurn,
                         block: &str| {
            assert!(game.run_command(lp, &format!("setblock 4 100 4 {block}")));
            let fields = ModBlockEntityFields {
                nbt: Compound::from([("components".into(), components.clone())]),
                ..Default::default()
            };
            let pot = ModBlockEntity::new("example:pot".into(), fields);
            lp.common
                .lv
                .world
                .block_entities
                .insert(AT, BlockEntity::Mod(Box::new(pot)));
        };
        for (block, _, meal, lid) in &cases {
            place_pot(game, lp, block);
            let drop = destroy(game, lp);
            assert_eq!(carried(&drop), [from(*meal), from(*lid)], "{block}");
            let hidden = drop
                .data()
                .and_then(|data| data.other("minecraft:tooltip_display"))
                .and_then(|display| display.get("hidden_components"));
            let expected = Tag::List(vec![Tag::String("example:meal".into())]);
            assert_eq!(
                hidden,
                (*block == "furnace").then_some(&expected),
                "{block}"
            );
        }
        // A player's break takes its own path to the same table.
        place_pot(game, lp, "barrel");
        let mut kept = Vec::new();
        assert!(
            game.player_break_block(lp, [AT.0, AT.1, AT.2], Some(&mut kept))
                .unwrap()
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(carried(&kept[0]), [from(held), None]);

        // A vanilla block entity loaded from a save that kept them.
        assert!(game.run_command(lp, "setblock 4 100 4 barrel"));
        let stored = Tag::compound([
            ("id", Tag::String("minecraft:barrel".into())),
            ("x", Tag::Int(AT.0)),
            ("y", Tag::Int(AT.1)),
            ("z", Tag::Int(AT.2)),
            ("components", components.clone()),
        ]);
        lp.common
            .lv
            .world
            .with_chunk_extras(AT, |extras| extras.block_entity_sources.push((AT, stored)));
        assert_eq!(carried(&destroy(game, lp)), [from(held), None]);
        // One without them drops a plain item.
        assert!(game.run_command(lp, "setblock 4 100 4 barrel"));
        assert_eq!(carried(&destroy(game, lp)), [None, None]);

        // A name nobody registered still refuses the table, and so does a value NBT cannot hold.
        let unknown = "no DataComponentType entry `example:nope`";
        let too_long = format!(r#""{}""#, "x".repeat(65536));
        for (function, reason) in [
            (copy(r#","include":["example:nope"]"#), unknown),
            (copy(r#","exclude":["example:nope"]"#), unknown),
            (SET.replace("example:lid", "example:nope"), unknown),
            (HIDE.replace("example:meal", "example:nope"), unknown),
            (
                SET.replace(r#"{"from":"table"}"#, &too_long),
                "components.example:meal: invalid component value: ",
            ),
        ] {
            let table = format!(
                r#"{{"pools":[{{"rolls":1,"entries":[
                    {{"type":"minecraft:item","name":"minecraft:barrel","modifier":{function}}}]}}]}}"#
            );
            let files = [("loot_table/test:nope".to_owned(), vec![table.into_bytes()])];
            let error = game.install_test_loot_overlay(&files).err().expect(reason);
            assert!(error.to_string().contains(reason), "{error}");
        }
    });
}
