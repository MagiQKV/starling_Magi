//! `BlockItem.place` loads an item's `minecraft:block_entity_data` into the command block it
//! places (`updateCustomBlockEntityTag`, `CommandBlockEntity.loadAdditional`) before
//! `CommandBlock.setPlacedBy`. The load ends in `setAutomatic`, which schedules the first tick of a
//! block that turns automatic while unpowered, chains aside (`scheduleTick`, after
//! `markConditionMet`). So an Always Active block from Ctrl + Pick Block or `/give` runs once it is
//! placed.
use crate::game::{
    ServerGame, game_tests::tests::server_game,
    native_entity_refs::tests::prepare_entity_ticking_neighborhood,
};
use sunrise_command::args::GameMode;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::{
    GameGameExt1 as _, Hit, block_items::BlockItemsGameExt1 as _,
    chat_common::ChatCommonGameExt1 as _,
};
use sunrise_items::items::ItemStack;

const Y: i32 = 200;
/// What each block's command does: a gold block above it.
const COMMAND: &str = "setblock ~ ~1 ~ minecraft:gold_block";

/// The block ticks pending in the test's chunk: position, block and delay.
fn pending(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
) -> Vec<((i32, i32, i32), String, i64)> {
    let table = &game.res.behaviours().table;
    let mut rows: Vec<_> = lp
        .common
        .lv
        .block_ticks
        .blocks
        .chunk(BlockPos::new(0, 0, 0).chunk())
        .map_or(&[][..], |chunk| chunk.queued())
        .iter()
        .map(|t| {
            let block = sunrise_world::level::BlockId(t.kind.0 as u16);
            (
                (t.pos.x, t.pos.y, t.pos.z),
                table.info(block).name.to_string(),
                t.trigger_tick - game.level_data.game_time,
            )
        })
        .collect();
    rows.sort();
    rows
}

/// The command block's `auto`, `powered` and `conditionMet`.
fn flags(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> (bool, bool, bool) {
    let c = game
        .command_block(&lp.common, pos)
        .expect("a command block entity");
    (c.auto, c.powered, c.condition_met)
}

fn name_at(
    game: &ServerGame<'_>,
    lp: &crate::game::server_side::ServerTurn,
    pos: (i32, i32, i32),
) -> String {
    game.res
        .facts()
        .get(lp.common.lv.world.block(pos.0, pos.1, pos.2))
        .name
        .to_string()
}

/// A `/give` stack: `block` with `data` as its block entity data, or none, and `conditional` as
/// its block state.
fn item(block: &str, data: Option<&str>, conditional: bool) -> ItemStack {
    let mut components = Vec::new();
    if let Some(data) = data {
        components.push(format!(
            "\"minecraft:block_entity_data\":{{id:\"minecraft:command_block\",{data}}}"
        ));
    }
    if conditional {
        components.push("\"minecraft:block_state\":{conditional:\"true\"}".to_owned());
    }
    let patch = if components.is_empty() {
        String::new()
    } else {
        format!(",components:{{{}}}", components.join(","))
    };
    sunrise_items::item_data::parse_stack(&format!("{{id:\"minecraft:{block}\",count:1{patch}}}"))
        .unwrap()
        .unwrap()
}

/// Right-click the top of `ground` at column `x`, `z` holding `stack`; the block goes above it.
fn place(
    game: &mut ServerGame<'_>,
    lp: &mut crate::game::server_side::ServerTurn,
    [x, z]: [i32; 2],
    ground: &str,
    stack: ItemStack,
) -> (i32, i32, i32) {
    assert!(game.run_command(lp, &format!("setblock {x} {Y} {z} minecraft:{ground}")));
    let hit = Hit {
        pos: [x, Y, z],
        face: [0, 1, 0],
        point: [f64::from(x) + 0.5, f64::from(Y) + 1.0, f64::from(z) + 0.5],
        inside: false,
    };
    *game.held_mut(&mut lp.common) = Some(stack);
    assert!(game.use_hand(lp, Some(&hit)).unwrap());
    (x, Y + 1, z)
}

/// What one row places and what it should leave.
struct Row {
    block: &'static str,
    data: Option<String>,
    conditional: bool,
    ground: &'static str,
    /// `auto`, `powered` and `conditionMet` once placed.
    flags: (bool, bool, bool),
    /// Placing scheduled the block's first tick.
    first_tick: bool,
    /// That tick ran the command.
    runs: bool,
}

/// Each row: the block, data and state an item carries, the block it is placed on, and the flags
/// and first tick placing it leaves (`VanillaDispenserOracle` prints the same for these items in
/// tools/test_use_item_on_parity.py's command block cases). After that tick the impulse and
/// repeating blocks have run their command, but a conditional one with nothing that succeeded
/// behind it has not (`CommandBlock.tick`'s `markConditionMet`), and only the repeating ones are
/// due again. A block that is powered, not automatic or a chain gets no tick and runs nothing.
#[test]
#[ignore = "daily"]
fn a_placed_command_block_ticks_as_its_loaded_data_asks() {
    sunrise_gameplay_common::game::in_own_process(
        "game::server_side::block_items_server::command_block_placement_tests::a_placed_command_block_ticks_as_its_loaded_data_asks",
        || {
            let mut resources = None;
            let mut fixture = server_game(&mut resources);
            let game = fixture.game_mut();
            game.with_turn(|game, lp| {
                game.build_registries();
                game.set_allow_commands(true);
                game.set_mode(lp, GameMode::Creative);
                // A forced, lit chunk with its neighbours loaded runs its due block ticks
                // (`ChunkMap.prepareTickingChunk`, `ServerLevel.isPositionTickingWithEntitiesLoaded`).
                let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
                chunk.lit = true;
                lp.common.lv
                    .world
                    .chunks
                    .insert((0, 0), std::sync::Arc::new(chunk));
                lp.common.lv
                    .block_ticks
                    .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                    .unwrap();
                prepare_entity_ticking_neighborhood(game, lp, BlockPos::new(0, 0, 0).chunk());
                assert!(game.run_command(lp, "forceload add 0 0"));
                game.update_chunk_tickets(lp);
                assert!(game.can_use_game_master_blocks(&lp.common));

                // Ctrl + Pick Block of an Always Active repeating block (`addBlockDataToItem`).
                assert!(game.run_command(lp, &format!(
                    "setblock 14 {Y} 8 minecraft:repeating_command_block{{auto:1b,Command:\"{COMMAND}\"}}"
                )));
                let picked = game
                    .picked_stack(lp, [14, Y, 8], true)
                    .expect("the repeating block's item");
                let auto = || Some(format!("auto:1b,Command:\"{COMMAND}\""));
                let row = |block, data, ground, flags, first_tick, runs| Row {
                    block,
                    data,
                    conditional: false,
                    ground,
                    flags,
                    first_tick,
                    runs,
                };
                let rows = [
                    row("picked", None, "stone", (true, false, true), true, true),
                    row(
                        "repeating_command_block",
                        auto(),
                        "stone",
                        (true, false, true),
                        true,
                        true,
                    ),
                    row(
                        "command_block",
                        auto(),
                        "stone",
                        (true, false, true),
                        true,
                        true,
                    ),
                    row(
                        "chain_command_block",
                        auto(),
                        "stone",
                        (true, false, false),
                        false,
                        false,
                    ),
                    row(
                        "repeating_command_block",
                        Some(format!("auto:1b,powered:1b,Command:\"{COMMAND}\"")),
                        "stone",
                        (true, false, false),
                        false,
                        false,
                    ),
                    row(
                        "repeating_command_block",
                        Some(format!("auto:0b,Command:\"{COMMAND}\"")),
                        "stone",
                        (false, false, false),
                        false,
                        false,
                    ),
                    // Powered from the start: the load's tick, and setPlacedBy adds none.
                    row(
                        "repeating_command_block",
                        auto(),
                        "redstone_block",
                        (true, true, true),
                        true,
                        true,
                    ),
                    // No data: setPlacedBy's defaults, auto off for all but a chain.
                    row(
                        "repeating_command_block",
                        None,
                        "stone",
                        (false, false, false),
                        false,
                        false,
                    ),
                    // Conditional with air behind it: due, but its condition is not met.
                    Row {
                        conditional: true,
                        ..row(
                            "repeating_command_block",
                            auto(),
                            "stone",
                            (true, false, false),
                            true,
                            false,
                        )
                    },
                ];
                let mut placed = Vec::new();
                for (i, r) in rows.iter().enumerate() {
                    let stack = if r.block == "picked" {
                        picked.clone()
                    } else {
                        item(r.block, r.data.as_deref(), r.conditional)
                    };
                    // Two blocks apart, eight to a line, all in chunk (0, 0).
                    let column = [2 * (i % 8) as i32, 4 + 6 * (i / 8) as i32];
                    placed.push(place(game, lp, column, r.ground, stack));
                }
                // The picked block's own first tick, from `/setblock` (`BlockInput.place`'s load).
                let source = (
                    (14, Y, 8),
                    "minecraft:repeating_command_block".to_owned(),
                    1,
                );
                let mut due = vec![source.clone()];
                for (r, &pos) in rows.iter().zip(&placed) {
                    assert_eq!(
                        flags(game, lp, pos),
                        r.flags,
                        "{} on {} at {pos:?}",
                        r.block,
                        r.ground
                    );
                    if r.first_tick {
                        due.push((pos, name_at(game, lp, pos), 1));
                    }
                }
                due.sort();
                assert_eq!(pending(game, lp), due, "the first ticks placing scheduled");

                game.level_data.game_time += 1;
                game.tick_scheduled(lp).unwrap();
                assert_eq!(name_at(game, lp, (14, Y + 1, 8)), "minecraft:gold_block");
                let mut again = vec![source];
                for (r, &pos) in rows.iter().zip(&placed) {
                    let above = (pos.0, pos.1 + 1, pos.2);
                    let expected = if r.runs {
                        "minecraft:gold_block"
                    } else {
                        "minecraft:air"
                    };
                    assert_eq!(
                        name_at(game, lp, above),
                        expected,
                        "what {} at {pos:?} ran",
                        r.block
                    );
                    if r.first_tick && name_at(game, lp, pos) == "minecraft:repeating_command_block" {
                        again.push((pos, name_at(game, lp, pos), 1));
                    }
                }
                again.sort();
                assert_eq!(
                    pending(game, lp),
                    again,
                    "only the repeating blocks are due again"
                );
            });
        },
    );
}
