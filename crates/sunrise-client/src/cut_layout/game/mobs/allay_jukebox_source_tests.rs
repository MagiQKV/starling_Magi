//! An allay dances to the jukebox it heard first: `Allay.setJukeboxPlaying`
//! keeps that jukebox's position while it dances, and only a stop from there
//! ends the dance; another jukebox's `jukebox_play` (every 20 ticks of its
//! song) starts it again (tools/test_allay_jukebox_source_parity.py measures
//! the same on vanilla 26.3).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::{Options, Progress, execution_role};
use sunrise_level::chunk::Chunk;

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
    options.dedicated = Some(Vec::new());
    options.execution_role = execution_role::ExecutionRole::IntegratedServer;
    let res = &*resources.insert(loaded.resources);
    let mut game = sunrise_gameplay::game::ServerGame::new(
        res,
        loaded.pack,
        options,
        settings.sim_settings(),
        None,
        crate::game::profile_resolver,
    )
    .unwrap();
    game.with_turn(|game, lp| {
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
        sunrise_gameplay::game::native_entity_refs::tests::prepare_entity_ticking_neighborhood(
            game,
            lp,
            ChunkPos::new(0, 0),
        );
        for command in [
            "tick freeze",
            "forceload add 0 0",
            "fill 0 99 0 15 99 15 stone",
            "fill 7 99 7 9 102 9 glass",
            "fill 8 100 8 8 101 8 air",
            "setblock 5 100 8 jukebox",
            "setblock 12 100 8 jukebox",
            "summon allay 8.5 100 8.5 {PersistenceRequired:1b,UUID:[I;2577,0,0,1]}",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
        step(game, lp, 12);
    });
    game
}

fn step(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    ticks: usize,
) {
    for _ in 0..ticks {
        assert!(game.run_command(lp, "tick step 1"));
        game.tick_server(lp, false).unwrap();
    }
}

fn dancing(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
) -> bool {
    lp.common
        .lv
        .bodies
        .mobs
        .iter()
        .find(|(_, m)| m.species() == sunrise_sim::mobs::Species::Allay)
        .expect("the allay")
        .1
        .extra
        .flag
}

fn play(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
    item: &str,
) {
    assert!(game.run_command(
        lp,
        &format!("item replace block {x} 100 8 container.0 with {item}")
    ));
}

#[test]
#[ignore = "daily"]
fn stopping_the_first_jukebox_stops_the_dance_until_the_other_plays_again() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(!dancing(game, lp));
        play(game, lp, 5, "minecraft:music_disc_cat");
        step(game, lp, 5);
        assert!(dancing(game, lp), "jukebox A starts the dance");
        play(game, lp, 12, "minecraft:music_disc_cat");
        step(game, lp, 25);
        assert!(dancing(game, lp));
        // B has played for 25 ticks: its next jukebox_play is 15 ticks away.
        play(game, lp, 5, "minecraft:air");
        step(game, lp, 1);
        assert!(
            !dancing(game, lp),
            "the stop of A, the dance's jukebox, ends it though B still plays"
        );
        step(game, lp, 20);
        assert!(dancing(game, lp), "B's next jukebox_play starts it again");
    });
}

// Controls added after the baseline: the source through an in-place load, a
// NoAI allay, and the out-of-reach check of `aiStep`.

const ALLAY: &str = "00000a11-0000-0000-0000-000000000001";

#[test]
#[ignore = "daily"]
fn control_data_merge_keeps_the_dance_and_its_jukebox() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        play(game, lp, 5, "minecraft:music_disc_cat");
        step(game, lp, 5);
        play(game, lp, 12, "minecraft:music_disc_cat");
        step(game, lp, 5);
        assert!(game.run_command(
            lp,
            &format!("data merge entity {ALLAY} {{CustomName:\"x\"}}")
        ));
        step(game, lp, 1);
        assert!(dancing(game, lp), "Entity.load keeps DATA_DANCING");
        // The kept jukebox is still A: B's stop does not end the dance, A's does.
        play(game, lp, 12, "minecraft:air");
        step(game, lp, 1);
        assert!(dancing(game, lp));
        play(game, lp, 5, "minecraft:air");
        step(game, lp, 1);
        assert!(!dancing(game, lp));
    });
}

#[test]
#[ignore = "daily"]
fn control_a_no_ai_allay_never_dances() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        assert!(game.run_command(lp, &format!("data merge entity {ALLAY} {{NoAI:1b}}")));
        play(game, lp, 5, "minecraft:music_disc_cat");
        step(game, lp, 25);
        assert!(!dancing(game, lp));
    });
}

#[test]
#[ignore = "daily"]
fn control_an_allay_out_of_reach_stops_on_a_twentieth_tick() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        play(game, lp, 5, "minecraft:music_disc_cat");
        step(game, lp, 2);
        assert!(dancing(game, lp));
        assert!(game.run_command(lp, "fill 7 99 7 9 102 9 air"));
        assert!(game.run_command(lp, &format!("tp {ALLAY} 5.5 112 8.5")));
        // Farther than 10 blocks from A's centre: stopped by the next tickCount % 20.
        step(game, lp, 20);
        assert!(!dancing(game, lp));
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
