//! An experience orb is a score holder: `execute as <orb> store … score @s`
//! stores into the score named by the orb's UUID, as an armor stand's does
//! (tools/test_orb_score_store_parity.py measures the same on vanilla 26.3).
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::{Options, Progress, execution_role};
use sunrise_level::chunk::Chunk;

const ORB: &str = "00000000-0000-0000-0000-0000000000a7";
const STAND: &str = "00000000-0000-0000-0000-0000000000a8";

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::ServerGame<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("SUNRISE_TEST_RESOURCES")
            .expect("set SUNRISE_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = crate::game::load_resources(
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
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    lp.common.lv
        .world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    lp.common.lv
        .block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
    assert!(game.run_command(lp, "scoreboard objectives add os dummy"));
    assert!(game.run_command(
        lp, "summon experience_orb 4.5 100 8.5 {UUID:[I;0,0,0,167],Value:7s,Count:2,Age:0s,Health:5s,NoGravity:1b,Motion:[0d,0d,0d]}"
    ));
    assert!(game.run_command(lp, "summon armor_stand 10.5 100 8.5 {UUID:[I;0,0,0,168],NoGravity:1b}"));
    // The orb is the source, and its getter works.
    assert!(game.run_command(lp, &format!(
        "execute as {ORB} if entity @s[type=experience_orb]"
    )));
    assert!(game.run_command(lp, &format!("execute as {ORB} run data get entity @s Value")));});
    game
}

fn score(game: &sunrise_gameplay::game::ServerGame<'_>, name: &str) -> Option<i32> {
    game.score.board.score(name, "os").map(|s| s.value)
}

/// `execute as <subject> store <kind> score @s os run data get entity @s <getter>`
/// from 31: whether it ran and the subject's score after it.
fn store(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    subject: &str,
    kind: &str,
    getter: &str,
) -> (bool, Option<i32>) {
    assert!(game.run_command(lp, &format!("scoreboard players set {subject} os 31")));
    let ok = game.run_command(
        lp,
        &format!("execute as {subject} store {kind} score @s os run data get entity @s {getter}"),
    );
    (ok, score(game, subject))
}

#[test]
#[ignore = "daily"]
fn an_orb_stores_into_its_own_score() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // The supported holder: the armor stand's own score.
    game.with_turn(|game, lp| {
        assert_eq!(store(game, lp, STAND, "result", "Air"), (true, Some(300)));
        assert_eq!(store(game, lp, STAND, "success", "Air"), (true, Some(1)));
        // The orb's own score, by its UUID.
        assert_eq!(store(game, lp, ORB, "result", "Value"), (true, Some(7)));
        assert_eq!(store(game, lp, ORB, "success", "Value"), (true, Some(1)));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
