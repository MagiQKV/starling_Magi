//! `ResourceOrIdArgument.lootTable` decodes an inline `/loot` table while the
//! command is parsed: a `minecraft:loot_table` entry's `value` is a
//! `HolderSet<LootTable>`, so an id the registry does not hold fails the
//! parse. The command never runs, an `execute store` around it stores
//! nothing and no item is given
//! (tools/test_inline_loot_reference_parity.py measures the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::execution_role;
use sunrise_gameplay_common::game::resource_load::Progress;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;

const MISSING_MESSAGE: &str = "Failed to parse structure: Failed to parse either. First: Not a tag id; \
     Second: Failed to parse either. First: Not a list: \"parity:il_none\"; \
     Second: Failed to get element parity:il_none from registry minecraft:loot_table";

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {game.set_allow_commands(true);
    lp.common.pl.player.set_live(PlayerMotion::new(
        game.motion,
        Vec3::new(8.5, 100.0, 8.5),
    ));
    lp.common.lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common.lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    // The world's pack: one diamond, and no pools.
    // One folder per fixture: the tests run in parallel.
    static FIXTURES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = FIXTURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "sunrise-inline-loot-ref-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let tables = dir.join("datapacks/il/data/parity/loot_table");
    std::fs::create_dir_all(&tables).unwrap();
    std::fs::write(
        dir.join("datapacks/il/pack.mcmeta"),
        r#"{"pack":{"description":"fixture"}}"#,
    )
    .unwrap();
    std::fs::write(
        tables.join("il_one.json"),
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
    )
    .unwrap();
    std::fs::write(tables.join("il_empty.json"), r#"{"pools":[]}"#).unwrap();
    std::fs::write(
        dir.join("datapacks.json"),
        r#"{"enabled":["file/il"],"disabled":[]}"#,
    )
    .unwrap();
    game.server.session.install_fixture_root(dir);
    let root = game.options.resources.clone();
    let stack = sunrise_gameplay::game::functions::pack_stack(
        &game.server.session.fixture_root_path(),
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
    game.load_server_loot();
    // As the world opens: its registries, with the packs' tables.
    game.build_registries();
    assert!(game.run_command(lp, "gamemode survival"));
    assert!(game.run_command(lp, "scoreboard objectives add il dummy"));});
    game
}

fn reference(value: &str) -> String {
    format!("{{pools:[{{rolls:1,entries:[{{type:\"minecraft:loot_table\",value:{value}}}]}}]}}")
}

fn score(game: &sunrise_gameplay::game::ServerGame<'_>, name: &str) -> i32 {
    game.score
        .board
        .score(name, "il")
        .map_or(i32::MIN, |s| s.value)
}

/// `/loot give @s loot <table>`: whether it ran and what it said first; then,
/// under `execute store` from 31, the stored result and success; then the
/// diamonds the player holds (cleared).
fn give(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    table: &str,
) -> (bool, Option<String>, i32, i32, i32) {
    game.server.chat_capture = Some(Vec::new());
    let ok = game.run_command(lp, &format!("loot give @s loot {table}"));
    let said = game.server.chat_capture.take().unwrap_or_default();
    assert!(game.run_command(lp, "scoreboard players set r il 31"));
    assert!(game.run_command(lp, "scoreboard players set s il 31"));
    let _ = game.run_command(
        lp,
        &format!(
            "execute store result score r il store success score s il run loot give @s loot {table}"
        ),
    );
    let _ = game.run_command(
        lp,
        "execute store result score d il run clear @s minecraft:diamond",
    );
    (
        ok,
        said.first().map(sunrise_game_data::text::Text::plain),
        score(game, "r"),
        score(game, "s"),
        score(game, "d"),
    )
}

#[test]
#[ignore = "daily"]
fn an_inline_reference_to_a_missing_table_fails_the_parse() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // The valid references run: one diamond each time, and nothing for the empty table.
    game.with_turn(|game, lp| {let (ok, said, r, s, d) = give(game, lp, &reference("\"parity:il_one\""));
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 1 [Diamond]"), 1, 1, 2)
    );
    let (ok, said, r, s, d) = give(game, lp, &reference("\"parity:il_empty\""));
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 0 items"), 0, 1, 0)
    );
    // A missing table, at the top, in a composite's child and in a nested
    // inline table: the parse fails, nothing runs, nothing is stored.
    for table in [
        reference("\"parity:il_none\""),
        "{pools:[{rolls:1,entries:[{type:\"minecraft:alternatives\",children:[{type:\"minecraft:loot_table\",value:\"parity:il_none\"}]}]}]}".to_owned(),
        reference(&reference("\"parity:il_none\"")),
    ] {
        let (ok, said, r, s, d) = give(game, lp, &table);
        assert_eq!(
            (ok, said.as_deref(), r, s, d),
            (false, Some(MISSING_MESSAGE), 31, 31, 0),
            "{table}"
        );
    }
    // The named table is unchanged.
    let (ok, said, r, s, d) = give(game, lp, "parity:il_one");
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 1 [Diamond]"), 1, 1, 2)
    );});
}

/// Added controls (after the frozen baseline above). Valid references in a
/// composite's child and in a nested inline table run. The check reads the
/// registry `/reload` refreshes: a table the pack adds is missing before and
/// found after, and the reloaded pack's function that names a missing table
/// inline is refused while the pack loads, as `CommandFunction.parseCommand`.
/// `[fail-before]` marks the assertions the pristine source fails.
#[test]
#[ignore = "daily"]
fn inline_references_follow_the_codec_and_the_reloaded_registry() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let child_one = "{pools:[{rolls:1,entries:[{type:\"minecraft:alternatives\",children:[{type:\"minecraft:loot_table\",value:\"parity:il_one\"}]}]}]}";
    game.with_turn(|game, lp| {let (ok, said, r, s, d) = give(game, lp, child_one);
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 1 [Diamond]"), 1, 1, 2)
    );
    let nested_empty = reference(&reference("\"parity:il_empty\""));
    let (ok, said, r, s, d) = give(game, lp, &nested_empty);
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 0 items"), 0, 1, 0)
    );
    // [fail-before] Not in the registry yet.
    let late = reference("\"parity:il_late\"");
    let (ok, _, r, s, d) = give(game, lp, &late);
    assert_eq!((ok, r, s, d), (false, 31, 31, 0), "before /reload");
    // The pack gains the table and two functions; /reload refreshes both.
    let pack = game.server.session.fixture_root_path().join("datapacks/il/data/parity");
    std::fs::write(
        pack.join("loot_table/il_late.json"),
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(pack.join("function")).unwrap();
    std::fs::write(
        pack.join("function/il_bad.mcfunction"),
        format!("loot give @s loot {}\n", reference("\"parity:il_none\"")),
    )
    .unwrap();
    std::fs::write(
        pack.join("function/il_good.mcfunction"),
        format!("loot give @s loot {late}\n"),
    )
    .unwrap();
    assert!(game.run_command(lp, "reload"));
    let (ok, said, r, s, d) = give(game, lp, &late);
    assert_eq!(
        (ok, said.as_deref(), r, s, d),
        (true, Some("Dropped 1 [Diamond]"), 1, 1, 2),
        "after /reload"
    );
    assert!(game.run_command(lp, "function parity:il_good"));
    assert!(game.run_command(lp, "execute store result score d il run clear @s minecraft:diamond"));
    assert_eq!(score(game, "d"), 1);
    // [fail-before] The function with the missing reference is not loaded.
    game.server.chat_capture = Some(Vec::new());
    assert!(!game.run_command(lp, "function parity:il_bad"));
    let said = game.server.chat_capture.take().unwrap_or_default();
    assert_eq!(
        said.first()
            .map(sunrise_game_data::text::Text::plain)
            .as_deref(),
        Some("Unknown function parity:il_bad")
    );});
}

#[test]
#[ignore = "daily"]
fn pack_functions_admit_inline_references_on_first_open() {
    let _publication = sunrise_sim::datapack_net::isolate_server_publication();
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        let functions = game
            .server
            .session
            .fixture_root_path()
            .join("datapacks/il/data/parity/function");
        std::fs::create_dir_all(&functions).unwrap();
        std::fs::write(
            functions.join("il_good.mcfunction"),
            format!("loot give @s loot {}\n", reference("\"parity:il_one\"")),
        )
        .unwrap();
        game.server.world_tables.0 = None;
        game.open_world_datapacks(lp, &[], None).unwrap();
        assert!(game.run_command(lp, "function parity:il_good"));
        assert!(game.run_command(
            lp,
            "execute store result score d il run clear @s minecraft:diamond"
        ));
        assert_eq!(score(game, "d"), 1);
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
