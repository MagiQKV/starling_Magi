//! `/setblock` and `/fill` place a block with `UPDATE_CLIENTS | UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS`
//! and send the neighbours' notice themselves, after the block's shape updates (`BlockInput.place`,
//! `ServerLevel.updateNeighboursOnBlockSet`): what a block pops off in answer to that notice has
//! already been seen by the wire next to it, which then ends as a cross, not a dot
//! (tools/redstone_diff.py found it on vanilla 26.3 with two random circuits and reduced it to these
//! four commands).
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use {
    crate::game::*,
    sunrise_gameplay_common::game::{
        BlockPos, Direction, Options, Progress, Resources, execution_role,
    },
};

fn game(
    resources: &mut Option<std::sync::Arc<Resources>>,
) -> sunrise_gameplay::game::ServerGame<'_> {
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
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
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
        assert!(game.run_command(lp, "fill 0 99 0 15 99 15 stone"));
    });
    game
}

fn at(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    x: i32,
    y: i32,
    z: i32,
) -> String {
    game.state_string(lp.common.lv.world.block(x, y, z))
}

fn run(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    commands: &[&str],
) {
    for command in commands {
        assert!(game.run_command(lp, command), "{command}");
    }
}

/// A comparator with nothing under it breaks at the first notice, which takes the wall torch attached
/// to it with it. The wire between connected to the torch when it was placed, and loses it again: a
/// wire that has lost its connection is a cross, not a dot (`RedStoneWireBlock.getConnectionState`).
#[test]
#[ignore = "daily"]
fn a_block_that_pops_off_in_the_neighbours_notice_leaves_the_wire_a_cross() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        run(
            game,
            lp,
            &[
                "setblock 5 100 2 glass",
                "setblock 5 101 2 redstone_wire",
                "setblock 6 101 1 comparator[facing=east,mode=subtract]",
                "setblock 6 101 2 redstone_wall_torch[facing=south]",
            ],
        );
        assert_eq!(at(game, lp, 6, 101, 1), "minecraft:air", "the comparator");
        assert_eq!(at(game, lp, 6, 101, 2), "minecraft:air", "the torch");
        assert_eq!(
            at(game, lp, 5, 101, 2),
            "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]"
        );
    });
}

/// With nothing to take it off again the torch stays, and the wire is the line it connected.
#[test]
#[ignore = "daily"]
fn a_torch_that_stays_connects_the_wire_in_a_line_and_powers_it() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    game.with_turn(|game, lp| {
        run(
            game,
            lp,
            &[
                "setblock 5 100 2 glass",
                "setblock 5 101 2 redstone_wire",
                "setblock 6 101 2 redstone_wall_torch[facing=south]",
            ],
        );
        assert_eq!(
            at(game, lp, 6, 101, 2),
            "minecraft:redstone_wall_torch[facing=south,lit=true]"
        );
        assert_eq!(
            at(game, lp, 5, 101, 2),
            "minecraft:redstone_wire[east=side,north=none,power=15,south=none,west=side]"
        );
    });
}

/// `handleSetCommandBlock` edits the block entity through
/// `BaseCommandBlock.setCommand`/`onUpdated`: the command block is marked
/// changed and its update tag reaches the clients. Sunrise applied the edit
/// without marking the chunk.
#[test]
#[ignore = "daily"]
fn editing_a_command_block_marks_its_chunk() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        run(game, lp, &["setblock 5 100 2 command_block[facing=up]"]);
        lp.common.lv.world.modified.clear();
        if let Some(log) = lp.common.lv.world.block_log.as_mut() {
            log.clear();
        }
        game.apply_command_block(
            lp,
            &sunrise_gameplay_common::command_blocks::CommandBlockEdit {
                pos: (5, 100, 2),
                command: "say hi".into(),
                track_output: false,
                mode: sunrise_level::command_block::Mode::Redstone,
                conditional: false,
                auto: false,
            },
        );
        assert!(
            lp.common.lv.world.modified.contains(&(0, 0)),
            "the edited command block's chunk is dirty"
        );
    });
}

/// `TestBlock.ownSignal` reads the block state's `mode`, not the block
/// entity's saved copy: a `start` state with a powered block entity answers
/// 15 even when `/data merge` left a different mode in the entity.
#[test]
#[ignore = "daily"]
fn a_test_block_reads_the_state_mode_for_its_own_signal() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {
        run(game, lp, &["setblock 5 100 2 test_block[mode=start]"]);
        assert!(game.run_command(lp, "data merge block 5 100 2 {mode:\"fail\",powered:1b}"));
        let pos = BlockPos::new(5, 100, 2);
        let state = lp.common.lv.world.block(5, 100, 2);
        let signal = game.with_level(lp, |_, level, _| {
            level.block_entity_signal(pos, state, Direction::North)
        });
        assert_eq!(signal, 15, "the state says start and the entity is powered");
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
