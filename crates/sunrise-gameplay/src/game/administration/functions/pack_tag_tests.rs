//! A data pack's own item and block tags, at load and at run time.
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_level::chunk::Chunk;

/// `ReloadableServerRegistries.reload` binds the packs' tags before
/// `ServerFunctionLibrary` compiles the functions (`ReloadableServerResources`
/// creates the commands from `lookupWithUpdatedTags`, then reloads the
/// function library), so a function whose `if items`/`if block` names a tag
/// its own pack defines loads and, run, tests the tag's members.
#[test]
#[ignore = "daily"]
fn a_packs_own_item_and_block_tags_admit_and_match_its_functions() {
    use crate::game::server_side::game_tests::tests::server_game;
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-pack-tags-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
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
                "description": "Own tags", "pack_format": major,
                "min_format": [major, minor], "max_format": [major, minor],
            }})
            .to_string(),
        );
        write(
            "data/p/tags/item/shiny.json",
            r#"{"values":["minecraft:diamond"]}"#,
        );
        write(
            "data/p/tags/block/stopper.json",
            r#"{"values":["minecraft:stone"]}"#,
        );
        write(
            "data/p/function/t.mcfunction",
            "execute if items entity @s weapon.mainhand #p:shiny run scoreboard players add #item p 1\n\
             execute if block ~ ~ ~ #p:stopper run scoreboard players add #block p 1\n",
        );
        game.server.session.install_fixture_root(dir.clone());
        let console_body = Box::new(sunrise_sim::motion::PlayerMotion::new(
            game.motion,
            Vec3::new(4.5, 200.0, 4.5),
        ));
        game.with_console_body(lp, console_body, |game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            lp.common.lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            lp.common.lv
                .block_ticks
                .add_empty_chunk(ChunkPos::new(0, 0))
                .unwrap();
            assert!(game.run_command(lp, "scoreboard objectives add p dummy"));
            assert!(game.run_command(lp, "reload"));
            assert!(
                game.server.fns.0.store.errors.is_empty(),
                "{:?}",
                game.server.fns.0.store.errors
            );
            assert!(
                game.server.fns.0.store.functions.contains_key("p:t"),
                "the pack's function loaded against its own tags"
            );
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let dirt = game
                .pack
                .assets
                .registry
                .default_state("minecraft:dirt")
                .unwrap();
            lp.common.lv.world.set(4, 200, 4, stone).unwrap();
            let score = |game: &crate::game::ServerGame<'_>, key: &str| {
                game.score
                    .board
                    .score(key, "p")
                    .map(|s| s.value)
                    .unwrap_or(0)
            };
            assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with minecraft:diamond"));
            assert!(game.run_command(lp, "function p:t"));
            assert_eq!(score(&*game, "#item"), 1, "the diamond is in #p:shiny");
            assert_eq!(score(&*game, "#block"), 1, "the stone is in #p:stopper");
            // The same tag, a member it doesn't hold: the function still runs, and
            // neither test matches.
            lp.common.lv.world.set(4, 200, 4, dirt).unwrap();
            assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with minecraft:stick"));
            assert!(game.run_command(lp, "function p:t"));
            assert_eq!(score(&*game, "#item"), 1, "a stick is not in #p:shiny");
            assert_eq!(score(&*game, "#block"), 1, "dirt is not in #p:stopper");
            // Both match again.
            lp.common.lv.world.set(4, 200, 4, stone).unwrap();
            assert!(game.run_command(lp, "item replace entity @s weapon.mainhand with minecraft:diamond"));
            assert!(game.run_command(lp, "function p:t"));
            assert_eq!(score(&*game, "#item"), 2);
            assert_eq!(score(&*game, "#block"), 2);
            let _ = std::fs::remove_dir_all(&dir);
        })
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
