//! Level view `LevelHost::game_time` and host-free `BlockEntityRef::level` tests (#7556, prepared resources).
use crate::game::journal_level_write::JournalLevelWrite;
use crate::game::native_entity_refs::tests::with_game_at;
use mod_api::{BlockSide, DimensionKey, LevelHost};
use std::sync::Arc;
use sunrise_core::position::BlockPos;
use sunrise_core::prepared_test_support::{SERVER_INPUTS, WORLDGEN_INPUTS};
use sunrise_gameplay_common::game::{
    Dim, GameGameExt1 as _, chat_common::ChatCommonGameExt1 as _,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    native_level_signals::ReadLevel, transactions::TransactionsGameExt as _,
};
use sunrise_level::chunk::Chunk;

const CHEST: [i32; 3] = [0, 64, 0];
const TIME: i64 = 4_321;

#[test]
#[ignore = "daily"]
fn a_scheduled_ticks_level_view_reads_its_game_time_and_the_block_entity_it_lends() {
    let root = crate::prepared_test_root::prepared_root(&[SERVER_INPUTS, WORLDGEN_INPUTS]);
    with_game_at(root, |game| {
        game.with_turn(|game, lp| {
            game.build_registries();
            game.set_allow_commands(true);
            for x in -1..=1 {
                for z in -1..=1 {
                    let mut chunk = Chunk::empty(x, z);
                    chunk.lit = true;
                    lp.common.lv.world.chunks.insert((x, z), Arc::new(chunk));
                    lp.common
                        .lv
                        .block_ticks
                        .add_empty_chunk(BlockPos::new(x * 16, 0, z * 16).chunk())
                        .unwrap();
                }
            }
            for command in [
                "forceload add 0 0",
                "fill -2 63 -2 2 63 2 stone",
                "setblock 0 64 0 minecraft:chest",
                "item replace block 0 64 0 container.0 with minecraft:diamond 5",
            ] {
                assert!(game.run_command(lp, command), "{command}");
            }
            game.update_chunk_tickets(lp);
            game.level_data.game_time = TIME;

            let level = game.level(lp, "minecraft:overworld").unwrap();

            let (time, view_time, entity_level, slots, stack) =
                game.with_level(lp, |_, level, ticks| {
                    let view = level.view(&*ticks);
                    let entity =
                        LevelHost::block_entity(level, CHEST).expect("the chest's block entity");
                    let at = BlockSide {
                        level: entity.level(),
                        pos: CHEST,
                        side: None,
                    };
                    let read: &dyn LevelHost = level;
                    (
                        LevelHost::game_time(level),
                        LevelHost::game_time(&view),
                        entity.level(),
                        LevelHost::container_size(level, at),
                        read.with_container_stack(at, 0, |stack| {
                            (
                                mod_api::__private::item_key_id(stack.item()).map(str::to_owned),
                                stack.count(),
                            )
                        }),
                    )
                });

            assert_eq!(time, Some(TIME), "the level view reads the live game time");
            assert_eq!(view_time, Some(TIME), "a tick's own view reads it too");
            assert_eq!(entity_level, level, "the handle names the level it is in");
            assert_eq!(slots, Some(27), "the chest's own container is reachable");
            assert_eq!(
                stack,
                Some((Some("minecraft:diamond".into()), 5)),
                "its first slot is readable"
            );

            let journal_time = game.storage_scope(lp, |game, lp, _| {
                let writer =
                    JournalLevelWrite::new(lp, game, level).expect("the level transaction is open");
                (LevelHost::game_time(&writer), true)
            });
            assert_eq!(journal_time, Some(TIME));

            // Parked levels read the shared active server clock, not a clock of their own.
            game.set_root_dim(lp, Dim::Nether).unwrap();
            lp.common
                .lv
                .world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            game.set_root_dim(lp, Dim::Overworld).unwrap();
            let advanced = TIME + 200;
            game.level_data.game_time = advanced;
            let nether = game.level(lp, "minecraft:the_nether").unwrap();
            let parked = game.handle_parts(lp, nether).expect("nether is parked");
            let parked_read = ReadLevel::new(lp, game, nether, &parked.common.world);
            assert_eq!(
                LevelHost::dimension(&parked_read),
                Some(DimensionKey::NETHER)
            );
            assert_eq!(LevelHost::game_time(&parked_read), Some(advanced));
        });
    });
}
