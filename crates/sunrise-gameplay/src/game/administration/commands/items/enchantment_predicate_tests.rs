//! `execute if items ... *[enchantments~[...]]`: `EnchantmentsPredicate`.

#[test]
#[ignore = "daily"]
fn if_items_matches_enchantment_sub_predicates() {
    use crate::game::game_tests::tests::server_game;
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(sunrise_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0 15 15"));
        assert!(game.run_command(lp, "setblock 4 199 4 stone"));
        assert!(game.run_command(lp, "setblock 4 200 4 chest{Items:[{Slot:0b,id:\"minecraft:diamond_sword\",count:1,components:{\"minecraft:enchantments\":{\"minecraft:sharpness\":3,\"minecraft:unbreaking\":1}}},{Slot:1b,id:\"minecraft:diamond_sword\",count:1},{Slot:2b,id:\"minecraft:enchanted_book\",count:1,components:{\"minecraft:stored_enchantments\":{\"minecraft:mending\":1}}},{Slot:3b,id:\"minecraft:diamond_sword\",count:1,components:{\"!minecraft:enchantments\":{}}}]}"));
        let cases: &[(&str, [bool; 4])] = &[
            (r#"enchantments~[{enchantments:"minecraft:sharpness",levels:3}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness",levels:{min:2,max:3}}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness",levels:3b}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness",levels:2}]"#, [false; 4]),
            (r#"enchantments~[{enchantments:"sharpness",levels:{min:4}}]"#, [false; 4]),
            (r#"enchantments~[{enchantments:["minecraft:smite","unbreaking"]}]"#, [true, false, false, false]),
            (r##"enchantments~[{enchantments:"#minecraft:exclusive_set/damage"}]"##, [true, false, false, false]),
            (r##"enchantments~[{enchantments:"#minecraft:exclusive_set/mining"}]"##, [false; 4]),
            (r#"enchantments~[{enchantments:"sharpness"},{enchantments:"unbreaking"}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness"},{enchantments:"mending"}]"#, [false; 4]),
            (r#"enchantments~[{levels:{min:3}}]"#, [true, false, false, false]),
            (r#"enchantments~[{}]"#, [true, false, false, false]),
            (r#"enchantments~[]"#, [true, true, true, false]),
            (r#"!enchantments~[{enchantments:"sharpness"}]"#, [false, true, true, true]),
            (r#"stored_enchantments~[{enchantments:"mending",levels:1}]"#, [false, false, true, false]),
            (r#"stored_enchantments~[]"#, [false, false, true, false]),
            (r#"enchantments~[{enchantments:"mending"}]"#, [false; 4]),
            (r#"enchantments~[{enchantments:"sharpness",levels:3.9f}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness",levels:{min:3.9f,max:3.9d}}]"#, [true, false, false, false]),
            (r#"enchantments~[{enchantments:"sharpness",levels:{max:2.9f}}]"#, [false; 4]),
            (r#"enchantments~[{enchantments:[]}]"#, [false; 4]),
        ];
        let mut failed = Vec::new();
        for (term, expected) in cases {
            for (slot, expected) in expected.iter().enumerate() {
                let matched = game.run_command(
                    lp,
                    &format!("execute if items block 4 200 4 container.{slot} *[{term}]"),
                );
                if matched != *expected {
                    failed.push(format!("slot{slot} {term}: {matched}, expected {expected}"));
                }
            }
        }
        for term in [
            r#"enchantments~[{levels:{min:"3"}}]"#,
            r#"stored_enchantments~[{levels:{max:"3"}}]"#,
            r#"enchantments~[{levels:"3"}]"#,
            r#"enchantments~[{levels:{min:3,max:2}}]"#,
            r#"enchantments~[{enchantments:"minecraft:nope"}]"#,
            r##"enchantments~[{enchantments:"#minecraft:nope"}]"##,
            r##"enchantments~[{enchantments:["#minecraft:curse"]}]"##,
            r#"stored_enchantments~[{enchantments:5}]"#,
            r#"enchantments~[5]"#,
            r#"enchantments~{}"#,
        ] {
            let predicate = format!("*[{term}]");
            let mut reader = sunrise_command::Reader::new(&predicate);
            if sunrise_command::item::parse_predicate(&mut reader, &game.ui.registries).is_ok() {
                failed.push(format!("parsed: {term}"));
            }
        }
        assert!(failed.is_empty(), "mismatches: {failed:#?}");
    });
}

#[test]
#[ignore = "daily"]
fn if_items_reads_a_packs_enchantment_tag_and_an_empty_stored_component() {
    use crate::game::game_tests::tests::server_game;
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-enchantment-tag-pack-{}",
            std::process::id()
        ));
        let pack = dir.join("datapacks/tag_pack");
        let write = |path: &str, body: &str| {
            let path = pack.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        let (major, minor) = sunrise_core::version::DATA_PACK_FORMAT;
        write(
            "pack.mcmeta",
            &serde_json::json!({"pack": {
                "description": "Enchantment tag", "pack_format": major,
                "min_format": [major, minor], "max_format": [major, minor],
            }})
            .to_string(),
        );
        write(
            "data/p/tags/enchantment/blades.json",
            r#"{"values":["minecraft:sharpness"]}"#,
        );
        write(
            "data/p/function/t.mcfunction",
            "execute if items block 4 200 4 container.0 *[enchantments~[{enchantments:\"#p:blades\"}]] run scoreboard players add #tag p 1\n",
        );
        game.server.session.install_fixture_root(dir.clone());
        game.build_registries();
        game.set_allow_commands(true);
        lp.common
            .lv
            .block_ticks
            .add_empty_chunk(sunrise_core::position::BlockPos::new(0, 0, 0).chunk())
            .unwrap();
        assert!(game.run_command(lp, "forceload add 0 0 15 15"));
        assert!(game.run_command(lp, "scoreboard objectives add p dummy"));
        assert!(game.run_command(lp, "reload"));
        assert!(
            game.server.fns.0.store.functions.contains_key("p:t"),
            "{:?}",
            game.server.fns.0.store.errors
        );
        assert!(game.run_command(lp, "setblock 4 199 4 stone"));
        assert!(game.run_command(lp, "setblock 4 200 4 chest{Items:[{Slot:0b,id:\"minecraft:diamond_sword\",count:1,components:{\"minecraft:enchantments\":{\"minecraft:sharpness\":1}}},{Slot:1b,id:\"minecraft:diamond_sword\",count:1,components:{\"minecraft:enchantments\":{\"minecraft:unbreaking\":1},\"minecraft:stored_enchantments\":{}}}]}"));
        assert!(game.run_command(lp, "function p:t"));
        assert_eq!(
            game.score.board.score("#tag", "p").map(|s| s.value),
            Some(1)
        );
        let mut failed = Vec::new();
        for (slot, term, expected) in [
            (0, r##"enchantments~[{enchantments:"#p:blades"}]"##, true),
            (1, r##"enchantments~[{enchantments:"#p:blades"}]"##, false),
            (0, "stored_enchantments~[]", false),
            (1, "stored_enchantments~[]", true),
            (1, "stored_enchantments~[{}]", false),
        ] {
            let command = format!("execute if items block 4 200 4 container.{slot} *[{term}]");
            if game.run_command(lp, &command) != expected {
                failed.push(format!("slot{slot} {term}: expected {expected}"));
            }
        }
        assert!(failed.is_empty(), "mismatches: {failed:#?}");
        let _ = std::fs::remove_dir_all(&dir);
    });
}

#[test]
#[ignore = "daily"]
fn a_live_tag_snapshot_replaces_the_exported_vanilla_tags() {
    use crate::game::game_tests::tests::server_game;
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let predicate = r##"*[enchantments~[{enchantments:"#minecraft:tooltip_order"}]]"##;
        let parses = |game: &crate::game::ServerGame<'_>| {
            let mut reader = sunrise_command::Reader::new(predicate);
            sunrise_command::item::parse_predicate(&mut reader, &game.ui.registries).is_ok()
        };
        let unless = format!("execute unless items block 4 200 4 container.0 {predicate}");
        game.build_registries();
        game.set_allow_commands(true);
        assert!(
            parses(game),
            "the exported vanilla tag binds before any pack"
        );
        let dir = std::env::temp_dir().join(format!(
            "sunrise-enchantment-live-tags-{}",
            std::process::id()
        ));
        let pack = dir.join("datapacks/tag_pack");
        let write = |path: &str, body: &str| {
            let path = pack.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        let (major, minor) = sunrise_core::version::DATA_PACK_FORMAT;
        write(
            "pack.mcmeta",
            &serde_json::json!({"pack": {
                "description": "Replaced tag", "pack_format": major,
                "min_format": [major, minor], "max_format": [major, minor],
            }})
            .to_string(),
        );
        write(
            "data/minecraft/tags/enchantment/tooltip_order.json",
            r#"{"replace":true,"values":["p:missing"]}"#,
        );
        game.server.session.install_fixture_root(dir.clone());
        assert!(game.run_command(lp, "reload"));
        assert!(
            game.ui
                .registries
                .tags("minecraft:enchantment")
                .iter()
                .any(|tag| tag == "minecraft:tooltip_order"),
            "the static export still lists the tag"
        );
        assert!(!parses(game), "the live snapshot omits the unbound tag");
        assert!(
            !game.run_command(lp, &unless),
            "an unparsed command runs no branch"
        );
        let _ = std::fs::remove_dir_all(&dir);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
