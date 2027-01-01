#![cfg(test)]
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::server_side::advancements::View;
use sunrise_items::items::ItemStack;
use sunrise_sim::advancements as adv;
use sunrise_sim::advancements::Tree;
use sunrise_sim::mobs::Mob;
use sunrise_sim::store::base::{DEFAULT_MAX_AIR, EntityBase};
use sunrise_sim::store::cold::ColdBase;
use sunrise_sim::store::key::EntityKey;

struct NoSources;

impl sunrise_world::rows::RegistryRows for NoSources {
    fn row(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
    ) -> Option<u32> {
        None
    }
    fn has_tag(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
        _: u32,
    ) -> bool {
        false
    }
}

impl sunrise_world::loot::bind::GenerationSources for NoSources {
    fn rows(&self) -> &dyn sunrise_world::rows::RegistryRows {
        self
    }
    fn has_entry(
        &self,
        _: sunrise_world::loot::kinds::RegistryKind,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_tag(
        &self,
        _: sunrise_world::loot::kinds::RegistryKind,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_row_tag(
        &self,
        _: sunrise_world::rows::RowRegistry,
        _: &sunrise_core::identifier::Identifier,
    ) -> bool {
        false
    }
    fn has_param_set(&self, _: &sunrise_core::identifier::Identifier) -> bool {
        false
    }
    fn registered(&self) -> Option<&dyn sunrise_world::loot::bind::LootRegistry> {
        None
    }
}

fn entity_key(lp: &sunrise_gameplay::game::server_side::ServerTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

fn admit_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
) -> EntityKey {
    let base = EntityBase::new(
        mod_api::EntityId::new(id).unwrap(),
        mob.kind.type_key,
        [0, 0, 0, id as i32],
        Vec3::new(4.5, 200.0, 4.5),
        DEFAULT_MAX_AIR,
    );
    game.admit_new_mob(lp, base, ColdBase::new(), mob)
}

fn admit_inert_mob(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    id: u32,
    mob: Mob,
) -> EntityKey {
    let key = admit_mob(game, lp, id, mob);
    game.with_mob_synced(lp, key, |w| {
        w.set_no_ai(true);
        w.set_no_gravity(true);
    });
    key
}

#[cfg(test)]
#[path = "inventory_changed_tests.rs"]
pub(crate) mod inventory_changed_tests;

#[cfg(test)]
pub(crate) mod progress_tests;

#[cfg(test)]
pub(crate) mod tests {

    use super::*;

    #[test]
    #[ignore = "daily"]
    fn helmet_wear_reports_the_old_stack_and_the_unclamped_damage() {
        const ID: &str = "testmod:wear";
        let scratch = std::env::temp_dir().join(format!("helmet-wear-{}", std::process::id()));
        let dir = scratch.join("data/testmod/advancement");
        std::fs::create_dir_all(&dir).unwrap();
        // An iron helmet has 165 points. At 164, a hit of 8 takes 2: damage 166, one past the
        // maximum, so durability -1, and a delta of -2 from the damage the stack had.
        std::fs::write(
            dir.join("wear.json"),
            r#"{
            "criteria": {
                "worn": {
                    "trigger": "minecraft:item_durability_changed",
                    "conditions": {
                        "durability": {"min": -1, "max": -1},
                        "delta": {"min": -2, "max": -2}
                    }
                }
            },
            "requirements": [["worn"]]
        }"#,
        )
        .unwrap();
        super::super::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
                game.adv.tree = Arc::new(Tree::load(
                    &scratch.join("data"),
                    sunrise_world::loot::default_generation(),
                    &NoSources,
                ));
                let origin = sunrise_core::geometry::Vec3::ZERO;
                lp.common
                    .pl
                    .player
                    .set_live(sunrise_sim::motion::PlayerMotion::new(game.motion, origin));
                let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
                helmet.damage = 164;
                lp.common.pl.armor[0] = Some(helmet);
                let source =
                    sunrise_sim::health::NO_ATTACK.player_source("minecraft:falling_anvil", 0);
                game.hurt_helmet(lp, &source, 8.0);
                assert_eq!(lp.common.pl.armor[0], None);
                assert!(lp.common.pl.adv_progress.has(ID, "worn"));
            });
        });
        std::fs::remove_dir_all(scratch).unwrap();
    }
    #[test]
    #[ignore = "daily"]
    fn mob_name_components_read_live_text_without_saved_nbt() {
        use {
            crate::game::load_resources, crate::settings::Settings,
            sunrise_gameplay_common::game::Options,
            sunrise_gameplay_common::game::commands_common::Target,
        };
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &sunrise_gameplay_common::game::Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.build_registries();
            let kind = game.res.mob_types()["minecraft:pig"].clone();
            let mob_key = admit_mob(game, lp, 12500, Mob::new(kind, 0.0));
            let matches = |game: &sunrise_gameplay::game::ServerGame<'_>,
                           lp: &sunrise_gameplay::game::server_side::ServerTurn,
                           key: &str,
                           want: Value| {
                let view = game.entity_view_of(lp, Target::Mob(12500));
                assert_eq!(view.kind, "minecraft:pig");
                assert!(view.nbt.is_none());
                let mut predicate = serde_json::Map::new();
                predicate.insert(
                    key.into(),
                    serde_json::json!({"minecraft:custom_name": want}),
                );
                adv::entity(
                    &Value::Object(predicate),
                    &view,
                    &View(game, lp),
                    [4.5, 200.0, 4.5],
                )
            };
            for key in ["components", "minecraft:components"] {
                assert!(!matches(game, lp, key, serde_json::json!("Bob")));
            }
            for (name, unequal) in [
                (serde_json::json!("Bob"), serde_json::json!("minecraft:Bob")),
                (serde_json::json!("minecraft:Bob"), serde_json::json!("Bob")),
                (
                    serde_json::json!({"text": "Bob", "color": "red", "bold": true}),
                    serde_json::json!("Bob"),
                ),
                (
                    serde_json::json!({"text": "B", "extra": [{"text": "ob"}]}),
                    serde_json::json!("Bob"),
                ),
            ] {
                let text = sunrise_game_data::scoreboard::comp_text(&name);
                let tag = sunrise_game_data::scoreboard::component_tag(&text.component());
                game.with_mob_synced(lp, mob_key, |w| {
                    w.set_custom_name(Some(sunrise_sim::store::synced::types::SlotComponent(tag)));
                });
                for key in ["components", "minecraft:components"] {
                    assert!(matches(game, lp, key, name.clone()), "{key}: {name}");
                    assert!(!matches(game, lp, key, unequal.clone()), "{key}: {unequal}");
                }
            }
            game.with_mob_synced(lp, mob_key, |w| w.set_custom_name(None));
            for key in ["components", "minecraft:components"] {
                assert!(!matches(game, lp, key, serde_json::json!("Bob")));
            }
        })
    }
    #[test]
    #[ignore = "daily"]
    fn mob_predicate_view_reads_active_effect_instances() {
        use {
            crate::game::load_resources, crate::settings::Settings,
            sunrise_gameplay_common::game::Options,
            sunrise_gameplay_common::game::commands_common::Target,
        };
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &sunrise_gameplay_common::game::Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {
            game.build_registries();
            let kind = game.res.mob_types()["minecraft:zombie"].clone();
            let actor = || Mob::new(kind.clone(), 0.0);
            let mob_key = admit_inert_mob(game, lp, 32300, actor());
            let matches = |game: &sunrise_gameplay::game::ServerGame<'_>,
                           lp: &sunrise_gameplay::game::server_side::ServerTurn,
                           id,
                           effects: Value| {
                let view = game.entity_view_of(lp, Target::Mob(id));
                assert_eq!(view.kind, "minecraft:zombie");
                adv::entity(
                    &serde_json::json!({"minecraft:effects": effects}),
                    &view,
                    &View(game, lp),
                    [4.5, 200.0, 4.5],
                )
            };
            let speed_two = serde_json::json!({"minecraft:speed": {"amplifier": 2}});
            assert!(!matches(game, lp, 32300, speed_two.clone()));
            game.with_mob_turn(lp, mob_key, |t| {
                t.mob
                    .add_effect_with(t.synced, "minecraft:speed", -1, 2, false, false)
            });
            // Vanilla's five-argument effect constructor uses particle visibility for the icon.
            let mut hidden_speed = sunrise_sim::mobs::StoredEffect::new("minecraft:speed", -1, 2);
            hidden_speed.show_icon = false;
            assert_eq!(
                lp.common.lv.bodies.mobs.get(mob_key).unwrap().extra.effects,
                vec![hidden_speed]
            );
            assert_eq!(
                game.entity_view_of(lp, Target::Mob(32300)).effects,
                vec![("minecraft:speed".to_owned(), 2, -1)]
            );
            assert!(matches(game, lp, 32300, speed_two));
            assert!(!matches(
                game,
                lp,
                32300,
                serde_json::json!({"minecraft:speed": {"amplifier": 5}})
            ));
            game.with_mob_turn(lp, mob_key, |t| {
                t.mob
                    .add_effect(t.synced, "minecraft:fire_resistance", 400, 0)
            });
            assert!(matches(
                game,
                lp,
                32300,
                serde_json::json!({
                    "minecraft:speed": {"amplifier": 2},
                    "minecraft:fire_resistance": {"amplifier": 0, "duration": 400}
                })
            ));
            let finite = admit_inert_mob(game, lp, 32301, actor());
            game.with_mob_turn(lp, finite, |t| {
                t.mob.add_effect(t.synced, "minecraft:speed", 400, 0)
            });
            assert!(matches(
                game,
                lp,
                32301,
                serde_json::json!({
                    "minecraft:speed": {"amplifier": 0, "duration": 400}
                })
            ));
            assert!(!matches(
                game,
                lp,
                32301,
                serde_json::json!({
                    "minecraft:speed": {"amplifier": 0, "duration": {"max": 399}}
                })
            ));
        });
    }
}

#[cfg(test)]
pub(crate) mod structure_tag_tests {
    use serde_json::json;
    use sunrise_gameplay::game::server_side::advancements::View;
    use sunrise_sim::advancements::{World, id_matches};
    use {
        crate::game::load_resources, crate::settings::Settings,
        sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    };

    /// `LocationPredicate.structures` names a `#tag`: the game's own
    /// `worldgen/structure` tags, and with a world's data packs theirs over
    /// the game's.
    #[test]
    #[ignore = "daily"]
    fn location_structure_tags_hold_their_structures() {
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        let set = |s: &str| json!(s);
        game.with_turn(|game, lp| {
            let holds = |game: &sunrise_gameplay::game::ServerGame<'_>,
                         lp: &sunrise_gameplay::game::server_side::ServerTurn,
                         tag: &str,
                         id: &str| {
                id_matches(&set(tag), "worldgen/structure", id, &View(game, lp))
            };
            // A world without packs: the game's own tags.
            assert!(game.server.world_tables.0.is_none());
            assert!(holds(
                game,
                lp,
                "#minecraft:village",
                "minecraft:village_taiga"
            ));
            assert!(holds(game, lp, "#shipwreck", "minecraft:shipwreck_beached"));
            assert!(!holds(
                game,
                lp,
                "#minecraft:village",
                "minecraft:shipwreck"
            ));
            assert!(!View(game, lp).in_tag(
                "worldgen/structure",
                "mypack:village",
                "minecraft:igloo"
            ));

            // A pack's own tag (nesting the game's) and an addition to the game's.
            let dir =
                std::env::temp_dir().join(format!("sunrise-structure-tags-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let pack = dir.join("datapacks").join("mypack");
            let tags = pack.join("data/mypack/tags/worldgen/structure");
            let game_tags = pack.join("data/minecraft/tags/worldgen/structure");
            std::fs::create_dir_all(&tags).unwrap();
            std::fs::create_dir_all(&game_tags).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                tags.join("village.json"),
                r##"{"values": ["#minecraft:village", "minecraft:igloo"]}"##,
            )
            .unwrap();
            std::fs::write(
                game_tags.join("shipwreck.json"),
                r#"{"values": ["minecraft:ocean_ruin_cold"]}"#,
            )
            .unwrap();
            let settings = json!({"enabled": ["file/mypack"], "disabled": []});
            std::fs::write(dir.join("datapacks.json"), settings.to_string()).unwrap();
            game.server.session.install_fixture_root(dir.clone());
            let stack = sunrise_gameplay::game::functions::pack_stack(
                &dir,
                &root,
                &sunrise_assets::resource_source::ResourceSource::directory(root.clone()),
                &Default::default(),
                false,
                &[],
                &[],
            );
            game.server.world_tables.0 = game
                .stage_world_tables(lp, &stack, false, &root)
                .unwrap()
                .tables;
            assert!(game.server.world_tables.0.is_some());
            assert!(holds(game, lp, "#mypack:village", "minecraft:igloo"));
            assert!(holds(
                game,
                lp,
                "#mypack:village",
                "minecraft:village_plains"
            ));
            assert!(!holds(game, lp, "#mypack:village", "minecraft:shipwreck"));
            assert!(holds(
                game,
                lp,
                "#minecraft:shipwreck",
                "minecraft:ocean_ruin_cold"
            ));
            assert!(holds(
                game,
                lp,
                "#minecraft:shipwreck",
                "minecraft:shipwreck"
            ));
            let _ = std::fs::remove_dir_all(&dir);
        });
    }
}

#[cfg(test)]
pub(crate) mod random_chance_command_tests {
    use super::*;
    use sunrise_core::nbt::Tag;
    use sunrise_core::random::RandomSource;
    use sunrise_gameplay_common::game::commands_common::Target;
    #[test]
    #[ignore = "daily"]
    fn registered_named_random_chance_uses_real_source_and_world_draws() {
        use std::time::Instant;
        use {
            crate::game::load_resources, crate::settings::Settings,
            sunrise_gameplay_common::game::Options,
        };
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
            &sunrise_gameplay_common::game::Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = sunrise_gameplay::game::ServerGame::new(
            &loaded.resources,
            loaded.pack,
            options,
            settings.sim_settings(),
            None,
            crate::game::profile_resolver,
        )
        .unwrap();
        game.with_turn(|game, lp| {game.build_registries();
        game.set_allow_commands(true);

        let dir = std::env::temp_dir().join(format!("sunrise-h122-unit-{}", std::process::id()));
        assert!(!dir.exists());
        let pack = dir.join("datapacks/chance");
        let folder = pack.join("data/h122/predicate");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(pack.join("pack.mcmeta"),r#"{"pack":{"description":"Chance","pack_format":121,"min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let function = pack.join("data/h122/function");
        std::fs::create_dir_all(&function).unwrap();
        std::fs::write(
            function.join("admit.mcfunction"),
            "scoreboard players set pack h122 17\n",
        )
        .unwrap();
        let rows: Vec<Value> = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/parity/random-chance-seeded.jsonl"
        ))
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
        for row in &rows {
            std::fs::write(
                folder.join(format!("case_{}.json", row["case"])),
                row["input"].to_string(),
            )
            .unwrap();
        }
        std::fs::write(folder.join("pig.json"),r#"{"type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:pig"}}"#).unwrap();
        game.server.session.install_fixture_root(dir.clone());
        game.reload_datapacks(lp, false, &[]).unwrap();
        assert!(game.run_command(lp, "scoreboard objectives add h122 dummy"));
        assert!(game.run_command(lp, "function h122:admit"));
        assert_eq!(game.score.board.score("pack", "h122").unwrap().value, 17);
        let tag = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(vec![122, 0, 0, 1])),
            (
                "Pos",
                Tag::List(vec![
                    Tag::Double(4.5_f64.to_bits()),
                    Tag::Double(200.0_f64.to_bits()),
                    Tag::Double(4.5_f64.to_bits()),
                ]),
            ),
            ("Health", Tag::Float(10_f32.to_bits())),
            ("NoAI", Tag::Byte(1)),
            ("NoGravity", Tag::Byte(1)),
        ]);
        let id = game.load_mob(lp, tag, None).unwrap();
        assert_eq!(sunrise_gameplay_common::game::commands_common::entity_uuid_of(&lp.common.lv.store, id), Some([122, 0, 0, 1]));
        assert_eq!(game.entity_view_of(lp, Target::Mob(id)).kind, "minecraft:pig");
        let clock = game.level_data.game_time;
        assert!(game.run_command(lp, "execute as 0000007a-0000-0000-0000-000000000001 if predicate h122:pig run scoreboard players set identity h122 1"));
        assert_eq!(game.score.board.score("identity", "h122").unwrap().value, 1);
        for row in &rows {
            let seed = row["seed"].as_i64().unwrap();
            let name = format!("h122:case_{}", row["case"]);
            assert!(game.server.fns.0.store.predicates.contains_key(&name));
            lp.common.lv.world.random.get_mut().set_seed(seed);
            game.run_command(lp, "scoreboard players set branch h122 -99");
            game.server.exec.0 = Default::default();
            let source = game.player_source(lp);
            game.execute_line(lp, &format!("execute as 0000007a-0000-0000-0000-000000000001 if predicate {name} run scoreboard players set branch h122 1"),source).unwrap();
            assert_eq!(
                game.score.board.score("branch", "h122").unwrap().value,
                if row["result"].as_bool().unwrap() {
                    1
                } else {
                    -99
                },
                "{row}"
            );
            let continuation: Vec<i64> = (0..4).map(|_| lp.common.lv.world.random.get_mut().next_long()).collect();
            let expected: Vec<i64> = row["continuation"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_i64().unwrap())
                .collect();
            assert_eq!(continuation, expected, "actual world RNG {row}");
        }
        assert_eq!(game.level_data.game_time, clock);
        std::fs::remove_dir_all(dir).unwrap();});
    }
}

#[cfg(test)]
pub(crate) mod custom_data_equipment_tests {
    use super::*;
    use sunrise_core::nbt::{Tag, parse_snbt};
    use sunrise_core::position::BlockPos;
    use sunrise_sim::{mobs::finalize, save};

    fn item_predicate(pattern: &str) -> Value {
        serde_json::json!({"items":"minecraft:stick","count":1,
            "predicates":{"minecraft:custom_data":pattern}})
    }
    fn condition(pattern: &str) -> Value {
        serde_json::json!({"type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:entity_type":"minecraft:pig",
                "minecraft:equipment":{"mainhand":item_predicate(pattern)}}})
    }

    #[test]
    #[ignore = "daily"]
    fn actual_mob_equipment_projects_typed_custom_data_into_named_predicate_evaluation() {
        sunrise_gameplay::game::native_entity_refs::tests::with_game(|game| {
            game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.lv.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(sunrise_level::chunk::Chunk::empty(0, 0)),
            );
            lp.common.lv
                .block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            assert!(game.run_command(lp, "forceload add 0 0"));
            assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
            let clock = game.level_data.game_time;
            let rich = r#"{h289:1b,nested:{k:7,extra:9},entries:[{k:1b,extra:2b},{k:2b}],wide:9007199254740993L,spare:"keep"}"#;
            let mut failures = Vec::new();
            for (i, data) in [(1, Some(rich)), (2, None)] {
                let uuid = [289, 1, 0, i];
                let actor = format!("00000121-0000-0001-0000-{i:012x}");
                let components = data.map_or(String::new(), |d| {
                    format!(",components:{{\"minecraft:custom_data\":{d}}}")
                });
                let x = f64::from(i) + 0.5;
                assert!(game.run_command(lp, &format!(
                "summon minecraft:pig {x} 200 4.5 {{UUID:[I;289,1,0,{i}],NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b,Health:10f,equipment:{{mainhand:{{id:\"minecraft:stick\",count:1{components}}}}}}}"
            )));
                assert!(lp.common.lv.world.loaded(i, 4));
                assert_eq!(
                    &*game.res.facts().get(lp.common.lv.world.block(i, 199, 4)).name,
                    "minecraft:stone"
                );
                assert!(game.run_command(lp, &format!("execute as {actor} if entity @s[type=pig,nbt={{UUID:[I;289,1,0,{i}],NoAI:1b,Health:10f,Pos:[{x}d,200d,4.5d]}}]")));
                let id = lp.common.lv.store.iter_live_bases().find(|(_, b)| b.uuid == uuid).map(|(_, b)| b.id.get()).expect("actual admitted UUID");
                let mob = lp.common.lv.bodies.mobs.get(entity_key(lp, id).unwrap()).unwrap();
                assert!(
                    sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, entity_key(lp, id).unwrap())
                        .unwrap()
                        .no_ai()
                );
                let stack = finalize::item_stack(mob, finalize::MAINHAND)
                    .expect("actual loaded equipment stack");
                assert_eq!((&*stack.item, stack.count), ("minecraft:stick", 1));
                let saved = save::item_to_nbt(&stack, &Default::default());
                if let Some(data) = data {
                    let (expected, used) = parse_snbt(data).unwrap();
                    assert_eq!(used, data.len());
                    assert_eq!(
                        saved
                            .get("components")
                            .and_then(|t| t.get("minecraft:custom_data")),
                        Some(&expected)
                    );
                    assert_eq!(
                        stack.custom_data().unwrap().get_str("h289"),
                        Some(&Tag::Byte(1))
                    );
                    assert_eq!(
                        stack.custom_data().unwrap().get_str("wide"),
                        Some(&Tag::Long(9_007_199_254_740_993))
                    );
                    // Contradictory retained raw equipment must not replace actual stack state.
                    let (wrong, _) = parse_snbt(r#"{equipment:{mainhand:{id:"minecraft:stick",count:1,components:{"minecraft:custom_data":{h289:2b}}}}}"#).unwrap();
                    let mut raw = lp
                        .common
                        .lv
                        .store
                        .raw(entity_key(lp, id).unwrap())
                        .cloned()
                        .unwrap_or_else(|| Tag::Compound(Default::default()));
                    let Tag::Compound(compound) = &mut raw else {
                        panic!("actual raw compound")
                    };
                    compound.insert("equipment".into(), wrong.get("equipment").unwrap().clone());
                    game.replace_persist_raw(lp, id, Some(raw));
                    assert!(game.run_command(lp, &format!("execute if data entity {actor} equipment.mainhand.components{{\"minecraft:custom_data\":{{h289:1b}}}}")));
                } else {
                    assert!(stack.custom_data().is_none());
                    assert!(game.run_command(lp, &format!("execute unless data entity {actor} equipment.mainhand.components.\"minecraft:custom_data\"")));
                }
                let mob = lp.common.lv.bodies.mobs.get(entity_key(lp, id).unwrap()).unwrap();
                let mob_base = lp
                    .common
                    .lv
                    .store
                    .base(entity_key(lp, id).unwrap())
                    .unwrap();
                let synced = sunrise_sim::mobs::mob_synced_ref(
                    &lp.common.lv.store,
                    entity_key(lp, id).unwrap(),
                )
                .unwrap();
                let view = game.mob_entity(lp, mob, mob_base, synced);
                assert_eq!(
                    (
                        &*view.equipment[0].as_ref().unwrap().id,
                        view.equipment[0].as_ref().unwrap().count
                    ),
                    ("minecraft:stick", 1)
                );
                let probes: Vec<(&str, bool)> = if data.is_some() {
                    vec![
                        ("{h289:1b}", true),
                        ("{nested:{k:7}}", true),
                        ("{entries:[{k:2b}]}", true),
                        ("{entries:[{k:2b},{k:1b}]}", true),
                        ("{wide:9007199254740993L}", true),
                        ("{}", true),
                        ("{h289:2b}", false),
                        ("{h289:1}", false),
                        ("{missing:1b}", false),
                        ("{entries:[]}", false),
                        ("{wide:9007199254740992L}", false),
                    ]
                } else {
                    vec![("{}", true), ("{h289:1b}", false)]
                };
                for (pattern, want) in probes {
                    let actual =
                        game.conditions_hold(lp, &condition(pattern), Some(&view), [x, 200.0, 4.5]);
                    if actual != want {
                        failures.push((i, pattern, actual, want));
                    }
                }
                // A stack's own view reads its effective custom_data.
                assert!(!game.loot_item_filter(lp, &item_predicate("{h289:99b}"), &stack));
                assert_eq!(game.level_data.game_time, clock, "zero observation ticks");
            }
            assert!(
                failures.is_empty(),
                "actual mob-equipment custom_data mismatch: {failures:?}"
            );
        });
        });
    }
}

#[cfg(test)]
pub(crate) mod movement_predicate_tests {
    use super::entity_key;
    use serde_json::json;
    use sunrise_core::geometry::Vec3;
    use sunrise_core::position::BlockPos;
    use sunrise_gameplay::game::game_tests::tests::server_game;
    use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1;

    #[test]
    #[ignore = "daily"]
    fn actual_registered_movement_predicate_uses_admitted_mob() {
        let mut resources = None;
        let mut fixture = server_game(&mut resources);
        let game = fixture.game_mut();
        game.with_turn(|game, lp| {game.build_registries();
        game.set_allow_commands(true);
        lp.common.lv
            .block_ticks
            .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0"));
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        assert!(lp.common.lv.world.loaded(4, 4));
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("movement-world");
        let pack = root.join("datapacks/movement");
        let folder = pack.join("data/motion/predicate");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Movement fixture","min_format":[121,0],"max_format":[121,0]}}"#).unwrap();
        let entity =
            |p| json!({"type":"minecraft:entity_properties","entity":"this","predicate":p});
        let movement =
            |p| entity(json!({"minecraft:entity_type":"minecraft:pig","minecraft:movement":p}));
        let high = movement(json!({"x":{"min":100}}));
        let zero = movement(json!({"x":{"min":0,"max":0}}));
        let probes = [
            ("high", high.clone(), false),
            ("zero", zero.clone(), true),
            ("empty", movement(json!({})), true),
            (
                "not_high",
                json!({"type":"minecraft:inverted","term":high}),
                true,
            ),
            (
                "not_zero",
                json!({"type":"minecraft:inverted","term":zero}),
                false,
            ),
        ];
        for (name, p, _) in &probes {
            std::fs::write(folder.join(format!("{name}.json")), p.to_string()).unwrap();
        }
        std::fs::write(
            folder.join("identity.json"),
            entity(json!({"minecraft:entity_type":"minecraft:pig"})).to_string(),
        )
        .unwrap();
        std::fs::write(
            folder.join("always.json"),
            r#"{"type":"minecraft:all_of","terms":[]}"#,
        )
        .unwrap();
        game.server.session.install_fixture_root(root);
        game.reload_datapacks(lp, false, &[]).unwrap();
        assert!(game.run_command(lp, "scoreboard objectives add motion dummy"));
        assert!(game.run_command(lp, "execute if predicate motion:always"));
        let clock = game.level_data.game_time;
        let actor = "000002a1-0000-0000-0000-000000000001";
        assert!(game.run_command(lp, "summon pig 4.5 200 4.5 {UUID:[I;673,0,0,1],NoAI:1b,NoGravity:1b,Health:10f,Motion:[0d,0d,0d]}"));
        assert!(game.run_command(lp, &format!("execute as {actor} if entity @s[type=pig,nbt={{UUID:[I;673,0,0,1],Health:10f,Pos:[4.5d,200d,4.5d],Motion:[0d,0d,0d],NoAI:1b,NoGravity:1b}}]")));
        assert!(game.run_command(lp, &format!("execute as {actor} if predicate motion:identity")));
        let id = lp.common.lv.store.iter_live_bases().find(|(_, b)| b.uuid == [673, 0, 0, 1]).map(|(_, b)| b.id.get()).unwrap();
        let key = entity_key(lp, id).unwrap();
        assert_eq!(lp.common.lv.store.base(key).unwrap().velocity, Vec3::ZERO);
        assert_eq!(lp.common.lv.store.base(key).unwrap().fall_distance, 0.0);
        let synced = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key).unwrap();
        assert!(synced.no_ai() && synced.no_gravity());
        assert!(
            lp.common
                .lv
                .store
                .riding()
                .vehicle_of(sunrise_sim::store::occupant::ServerOccupant::Entity(key))
                .is_none()
        );
        let view = game.entity_view_of(
            lp, sunrise_gameplay_common::game::commands_common::Target::Mob(id),
        );
        assert_eq!(view.kind, "minecraft:pig");
        let mut failures = Vec::new();
        for (name, p, want) in probes {
            assert!(
                game.server
                    .fns
                    .0
                    .store
                    .predicates
                    .contains_key(&format!("motion:{name}"))
            );
            let direct = game.conditions_hold(lp, &p, Some(&view), [4.5, 200.0, 4.5]);
            if direct != want {
                failures.push(format!("direct {name}: {direct} != {want}"));
            }
            assert!(game.run_command(lp, "scoreboard players set result motion 91"));
            assert!(game.run_command(lp, "scoreboard players set success motion 17"));
            game.run_command(lp, &format!("execute store result score result motion store success score success motion as {actor} if predicate motion:{name}"));
            for key in ["result", "success"] {
                let value = game.score.board.score(key, "motion").unwrap().value;
                if value != i32::from(want) {
                    failures.push(format!("registered {name} {key}: {value}"));
                }
            }
        }
        assert_eq!(game.level_data.game_time, clock, "zero observation ticks");
        assert!(
            failures.is_empty(),
            "actual movement predicate mismatches: {failures:?}"
        );});
    }
}
use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
