use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_items::items::ItemStack;
use sunrise_level::{brewing::BrewingStand, containers::BlockEntity};

/// `BrewingStandBlockEntity.serverTick` sets changed when a brew starts
/// (the fuel is taken and the timer begins); the block state only carries
/// the bottle bits, so nothing else marked this start.
#[test]
#[ignore = "daily"]
fn starting_a_brew_marks_the_chunk() {
    let mut game_resources = None;
    let mut fixture = server_game(&mut game_resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        let state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:brewing_stand")
            .unwrap();
        let pos = (8, 64, 8);
        lp.common.lv.world.set(pos.0, pos.1, pos.2, state).unwrap();
        lp.common.lv.world.block_entities.insert(
            pos,
            BlockEntity::Brewing(Box::new(BrewingStand {
                items: [
                    Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water")),
                    None,
                    None,
                    Some(ItemStack::new("minecraft:nether_wart", 1)),
                    None,
                ],
                brew_time: 0,
                total_brew_time: 400,
                fuel: 10,
                total_fuel: 20,
                speed: 1.0,
                ingredient: None,
                // The bottle bits the block state already shows: this tick
                // changes only the fuel and the timer.
                last_bottles: Some([true, false, false]),
            })),
        );
        lp.common.lv.world.modified.clear();

        game.tick_brewing_stand(lp, pos).expect("the stand ticks");

        let Some(BlockEntity::Brewing(b)) = lp.common.lv.world.block_entities.get(&pos) else {
            panic!("no brewing stand");
        };
        assert_eq!((b.fuel, b.brew_time), (9, 400), "the brew started");
        assert!(
            lp.common.lv.world.modified.contains(&(0, 0)),
            "a started brew left the chunk unmarked"
        );
    });
}
