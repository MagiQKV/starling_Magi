//! `LevelChunk.registerTickContainerInLevel`: a chunk's block and fluid tick
//! containers are registered when it becomes a full chunk, before a command
//! can reach it. Water placed in a newly loaded chunk of a frozen level,
//! before the level's next world tick, keeps its flow tick
//! (tools/test_frozen_first_tick_water_parity.py measures the same on
//! vanilla 26.3: it flows 5 ticks after placement).
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::Options;
use sunrise_gameplay_common::game::Progress;
use sunrise_gameplay_common::game::Resources;
use sunrise_level::chunk::Chunk;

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
    options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer;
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
    game.build_registries();
    game.set_allow_commands(true);
    game
}

/// The fluid ticks queued in chunk `key`, or None when the chunk has no
/// fluid tick container.
fn fluid_ticks(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    key: (i32, i32),
) -> Option<usize> {
    lp.common
        .lv
        .block_ticks
        .fluids
        .chunk(ChunkPos::new(key.0, key.1))
        .map(|c| c.count())
}

/// A chunk that becomes resident is registered with both tick schedulers by
/// the time the next command runs, with no world tick in between.
#[test]
#[ignore = "daily"]
fn water_placed_before_the_first_world_tick_keeps_its_flow_tick() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let key = (80, 80);
    // Queue the ticket without a load barrier: the test supplies the worker result below.
    game.with_turn(|game, lp| {
        assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
        // The streaming worker's chunk, made resident as `streaming.update` does.
        lp.common
            .lv
            .world
            .chunks
            .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        assert_eq!(fluid_ticks(game, lp, key), None, "not registered yet");
        let time = game.level_data.game_time;
        game.server_update_world(lp);
        assert!(
            lp.common.lv.world.chunks.contains_key(&key),
            "the chunk stays loaded"
        );
        assert_eq!(game.level_data.game_time, time, "no world tick ran");
        assert!(game.run_command(lp, "setblock 1283 100 1283 stone"));
        assert!(game.run_command(lp, "setblock 1283 101 1283 water"));
        assert_eq!(
            fluid_ticks(game, lp, key),
            Some(1),
            "the water's flow tick is queued"
        );
        assert!(
            lp.common
                .lv
                .block_ticks
                .blocks
                .chunk(ChunkPos::new(key.0, key.1))
                .is_some(),
            "the block tick container too"
        );
    });
}

/// Registration takes a chunk's saved ticks with their saved delays (they
/// count down from the first world tick that unpacks them, as before), runs
/// no world tick and draws nothing from the level random, and a second
/// `update_world` registers nothing again.
#[test]
#[ignore = "daily"]
fn early_registration_keeps_saved_ticks_and_ticks_nothing() {
    use sunrise_core::random::RandomSource;
    use sunrise_core::ticks::{SavedTick, TickPriority, TickTypeId};
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let key = (80, 80);
    // Queue the ticket without a load barrier: the test supplies the worker result below.
    game.with_turn(|game, lp| {
        assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
        let saved = SavedTick {
            kind: TickTypeId(sunrise_world::fluid::FluidKind::Water.tick_id()),
            pos: sunrise_core::position::BlockPos::new(1285, 101, 1285),
            delay: 3,
            priority: TickPriority::Normal,
        };
        let mut chunk = Chunk::empty(key.0, key.1);
        chunk.saved = Some(Arc::new(sunrise_level::chunk::ChunkExtras {
            fluid_ticks: vec![saved],
            ..Default::default()
        }));
        lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
        let time = game.level_data.game_time;
        let random = lp.common.lv.world.random.get().clone().next_long();
        game.server_update_world(lp);
        game.server_update_world(lp);
        assert_eq!(game.level_data.game_time, time, "no world tick ran");
        assert_eq!(
            lp.common.lv.world.random.get().clone().next_long(),
            random,
            "no level random draw"
        );
        let ticks = lp
            .common
            .lv
            .block_ticks
            .fluids
            .chunk(sunrise_core::position::ChunkPos::new(key.0, key.1))
            .expect("registered");
        assert_eq!(
            ticks.pack(time),
            vec![saved],
            "the saved tick, its delay unchanged"
        );
        let extras = lp.common.lv.world.chunks[&key].saved.clone().unwrap();
        assert!(
            extras.fluid_ticks.is_empty(),
            "the scheduler holds the saved tick now"
        );
    });
}

/// `ServerLevel.startTickingChunk` unpacks a chunk's saved ticks at the
/// game time it starts ticking (`unpackTicks(getGameTime())`; Sunrise reads
/// it as `game_time - 1` inside the world tick). Registering the chunk
/// earlier, in `update_world`, leaves that unpack where it was: a saved block
/// tick with delay 2 and a saved fluid tick with delay 3, registered at game
/// time T, trigger at T - 1 + 2 and T - 1 + 3 once the chunk starts ticking.
#[test]
#[ignore = "daily"]
fn saved_block_and_fluid_ticks_unpack_when_the_chunk_starts_ticking() {
    use sunrise_core::ticks::{SavedTick, TickPriority, TickTypeId};
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let key = (80, 80);
    // Queue the ticket without a load barrier: the test supplies the worker result below.
    game.with_turn(|game, lp| {
        assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
        let at = |y| sunrise_core::position::BlockPos::new(1285, y, 1285);
        let block = SavedTick {
            kind: TickTypeId(1),
            pos: at(100),
            delay: 2,
            priority: TickPriority::Normal,
        };
        let fluid = SavedTick {
            kind: TickTypeId(sunrise_world::fluid::FluidKind::Water.tick_id()),
            pos: at(101),
            delay: 3,
            priority: TickPriority::Normal,
        };
        let mut chunk = Chunk::empty(key.0, key.1);
        chunk.saved = Some(Arc::new(sunrise_level::chunk::ChunkExtras {
            block_ticks: vec![block],
            fluid_ticks: vec![fluid],
            ..Default::default()
        }));
        // `ticking_chunk`: a lit chunk whose 3x3 neighbours are loaded.
        chunk.lit = true;
        for dx in -1..=1 {
            for dz in -1..=1 {
                if (dx, dz) != (0, 0) {
                    let (x, z) = (key.0 + dx, key.1 + dz);
                    lp.common
                        .lv
                        .world
                        .chunks
                        .insert((x, z), Arc::new(Chunk::empty(x, z)));
                }
            }
        }
        lp.common.lv.world.chunks.insert(key, Arc::new(chunk));
        game.level_data.game_time = 500;
        game.server_update_world(lp);
        game.update_chunk_tickets(lp);
        assert!(
            sunrise_gameplay_common::game::ticking_chunk(&lp.common.lv.world, key.0, key.1),
            "a ticking chunk"
        );
        assert!(
            lp.lv
                .chunk_ticking
                .tickets
                .levels()
                .loaded_ticking(key.0, key.1),
            "a ticking ticket level"
        );
        let pos = ChunkPos::new(key.0, key.1);
        assert_eq!(
            lp.common
                .lv
                .block_ticks
                .blocks
                .chunk(pos)
                .unwrap()
                .pack(500),
            vec![block],
            "waiting"
        );
        game.start_ticking_chunks(lp);
        let triggers = |ticks: &sunrise_core::ticks::ChunkTicks| {
            ticks
                .queued()
                .iter()
                .map(|t| (t.pos, t.trigger_tick))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            triggers(lp.common.lv.block_ticks.blocks.chunk(pos).unwrap()),
            vec![(at(100), 501)]
        );
        assert_eq!(
            triggers(lp.common.lv.block_ticks.fluids.chunk(pos).unwrap()),
            vec![(at(101), 502)]
        );
    });
}

/// The unload route saves a chunk's queued ticks before its queue goes
/// (`with_entities` -> `attach_save_data`, then the removal), and the chunk
/// loaded back from that save gets them again. Registering twice, or a chunk
/// that left and came back before `update_world`, queues nothing twice.
#[test]
#[ignore = "daily"]
fn an_unloaded_chunk_saves_its_ticks_and_a_reloaded_one_gets_them_back() {
    let mut game_resources = None;
    let mut game = game(&mut game_resources);
    let key = (80, 80);
    let pos = ChunkPos::new(key.0, key.1);
    // Queue the ticket without a load barrier: the test supplies the worker result below.
    game.with_turn(|game, lp| {
        assert!(lp.lv.streaming.set_forced(key.0, key.1, true));
        lp.common
            .lv
            .world
            .chunks
            .insert(key, Arc::new(Chunk::empty(key.0, key.1)));
        game.server_update_world(lp);
        assert!(game.run_command(lp, "setblock 1283 100 1283 stone"));
        assert!(game.run_command(lp, "setblock 1283 101 1283 water"));
        assert_eq!(fluid_ticks(game, lp, key), Some(1));
        // Left and back before the next update_world: the same queue, once.
        let resident = lp.common.lv.world.chunks.remove(&key).unwrap();
        lp.common.lv.world.chunks.insert(key, resident);
        game.server_update_world(lp);
        game.server_update_world(lp);
        assert_eq!(
            fluid_ticks(game, lp, key),
            Some(1),
            "no second registration"
        );
        // The save an unloaded chunk is written with.
        let mut saved = (*lp.common.lv.world.chunks[&key]).clone();
        game.attach_save_data(lp, &mut saved);
        let ticks = saved.saved.as_deref().unwrap().fluid_ticks.clone();
        assert_eq!(ticks.len(), 1, "the water's tick goes into the save");
        assert_eq!(
            ticks[0].pos,
            sunrise_core::position::BlockPos::new(1283, 101, 1283)
        );
        assert_eq!(ticks[0].delay, 5, "saved relative to the save time");
        // Unloaded: the queue goes with the chunk.
        lp.common.lv.world.chunks.remove(&key);
        game.server_update_world(lp);
        assert!(
            lp.common.lv.block_ticks.fluids.chunk(pos).is_none(),
            "dropped after the save"
        );
        // Loaded back from that save.
        lp.common.lv.world.chunks.insert(key, Arc::new(saved));
        game.server_update_world(lp);
        assert_eq!(
            lp.common
                .lv
                .block_ticks
                .fluids
                .chunk(pos)
                .unwrap()
                .pack(game.level_data.game_time),
            ticks
        );
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
