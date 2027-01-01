//! `DecoratedPotBlock.getAnalogOutputSignal` (`getRedstoneSignalFromBlockEntity`
//! → `getRedstoneSignalFromContainer`): a pot's one slot lives in the chunk's
//! saved block entity, so a comparator beside it has to read that tag.
use sunrise_core::geometry::Direction;
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::hoppers::Pos;
use sunrise_sim::save;
use sunrise_world::level::LevelAccess;
use {
    sunrise_gameplay::game::game_tests::tests::server_game,
    sunrise_gameplay_common::game::spill_common as spill,
};

/// `getRedstoneSignalFromBlockEntity` for the block at `pos`, the path a
/// comparator's `getAnalogOutputSignal` takes.
fn signal(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    pos: Pos,
) -> i32 {
    let state = lp.common.lv.world.block(pos.0, pos.1, pos.2);
    game.with_level(lp, |_, level, _| {
        level.block_entity_analog_signal(BlockPos::new(pos.0, pos.1, pos.2), state, Direction::West)
    })
}

fn saved_count(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    pos: Pos,
) -> u32 {
    let tag = spill::saved_entity(&lp.common.lv.world, [pos.0, pos.1, pos.2]).expect("a saved pot");
    save::item_from_nbt(tag.get("item").expect("the pot's item"))
        .expect("a decodable pot item")
        .count
}

#[test]
#[ignore = "daily"]
fn a_pot_feeds_a_comparator_from_its_saved_slot_like_a_chest() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
        let pot = (8, 200, 8);
        let chest = (8, 200, 10);
        assert!(game.run_command(lp, "setblock 8 200 8 minecraft:decorated_pot"));
        // Vanilla's signal for one slot (`Mth.lerpDiscrete(count / 64, 0, 15)`); a
        // chest at the same fill fraction in all 27 slots reads the same.
        for (count, expected) in [(64, 15), (32, 8), (1, 1)] {
            assert!(game.run_command(
                lp,
                &format!(
                    "data merge block 8 200 8 {{item:{{id:\"minecraft:stone\",count:{count}}}}}"
                )
            ));
            let items: Vec<String> = (0..27)
                .map(|slot| format!("{{Slot:{slot}b,id:\"minecraft:stone\",count:{count}}}"))
                .collect();
            assert!(game.run_command(
                lp,
                &format!(
                    "setblock 8 200 10 minecraft:chest{{Items:[{}]}}",
                    items.join(",")
                )
            ));
            assert_eq!(signal(game, lp, pot), expected, "a pot holding {count}");
            assert_eq!(
                signal(game, lp, chest),
                expected,
                "a chest holding {count} in every slot"
            );
        }
        assert!(game.run_command(lp, "data remove block 8 200 8 item"));
        assert!(game.run_command(lp, "data merge block 8 200 10 {Items:[]}"));
        assert_eq!(signal(game, lp, pot), 0, "an empty pot");
        assert_eq!(signal(game, lp, chest), 0, "an empty chest");
    });
}

#[test]
#[ignore = "daily"]
fn a_hopper_inserted_item_updates_the_comparator_beside_the_pot() {
    let mut resources = None;
    let mut fixture = server_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {game.build_registries();
    game.set_allow_commands(true);
    assert!(game.run_command(lp, "fill 0 199 0 15 199 15 stone"));
    let hopper = (7, 200, 8);
    let pot = (8, 200, 8);
    let comparator = BlockPos::new(9, 200, 8);
    assert!(game.run_command(
        lp, "setblock 7 200 8 minecraft:hopper[facing=east,enabled=true]{Items:[{Slot:0b,id:\"minecraft:stone\",count:1}],TransferCooldown:0}"
    ));
    assert!(game.run_command(
        lp, "setblock 8 200 8 minecraft:decorated_pot{item:{id:\"minecraft:stone\",count:63}}"
    ));
    assert!(game.run_command(lp, "setblock 9 200 8 minecraft:comparator[facing=west]"));
    let output = |_game: &sunrise_gameplay::game::ServerGame<'_>, lp: &sunrise_gameplay::game::server_side::ServerTurn| {
        lp.common.lv
            .block_ticks
            .comparator_outputs
            .get(&comparator)
            .copied()
            .unwrap_or(0)
    };
    // `ComparatorBlock.tick` on the read side of the comparator.
    let tick = |game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut sunrise_gameplay::game::server_side::ServerTurn| {
        game.with_level(lp, |b, level, ticks| b.scheduled_block_tick(level, ticks, comparator));
    };
    tick(game, lp);
    assert_eq!(output(&*game, lp), 14, "63 items: lerpDiscrete(63/64, 0, 15)");
    for _ in 0..8 {
        game.level_data.game_time += 1;
        game.tick_hopper(lp, hopper);
    }
    assert_eq!(saved_count(&*game, lp, pot), 64, "the hopper filled the pot");
    tick(game, lp);
    assert_eq!(output(&*game, lp), 15, "the comparator re-read the saved pot");});
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
