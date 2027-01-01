//! A mob or boat whose `leash` names a leash knot by UUID is tied to that knot
//! (#13113): `Leashable.restoreLeashFromSave` finds it with
//! `ServerLevel.getEntity`, as any other holder.
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::leash::Holder;

fn game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    {
        let game = fixture.game_mut();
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
            lp.common.load_ticking_neighbourhood(0, 0);
            for command in [
                "forceload add 0 0",
                "fill 0 63 0 15 63 15 stone",
                "setblock 4 64 6 minecraft:oak_fence",
                "summon minecraft:leash_knot 4.5 64 6.5 {UUID:[I;7193,0,0,1]}",
            ] {
                assert!(game.run_command(lp, command), "{command}");
            }
        });
    }
    fixture
}

#[test]
#[ignore = "daily"]
fn a_mob_leashed_to_a_knots_uuid_is_tied_to_its_post() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "summon minecraft:wolf 2.5 64 6.5 {NoAI:1b,leash:{UUID:[I;7193,0,0,1]}}"
        ));
        let wolf_key = lp.common.lv.bodies.mobs.iter().last().unwrap().0;
        let dropped = lp.common.lv.bodies.items.iter().len();
        for _ in 0..150 {
            game.tick_server(lp, false).unwrap();
        }
        let wolf = lp.common.lv.bodies.mobs.get(wolf_key).unwrap();
        assert_eq!(wolf.extra.leash, Some(Holder::Knot([4, 64, 6])));
        assert!(wolf.extra.leash_pending.is_none());
        // Past the 100 ticks an unfound holder gets, no lead was dropped.
        assert_eq!(lp.common.lv.bodies.items.iter().len(), dropped);
    });
}

#[test]
#[ignore = "daily"]
fn a_boat_leashed_to_a_knots_uuid_is_tied_to_its_post() {
    let mut resources = None;
    let mut fixture = game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        assert!(game.run_command(
            lp,
            "summon minecraft:oak_boat 2.5 64 9.5 {leash:{UUID:[I;7193,0,0,1]}}"
        ));
        for _ in 0..150 {
            game.tick_server(lp, false).unwrap();
        }
        let boat = lp.common.lv.bodies.boats.iter().last().unwrap().1;
        assert_eq!(boat.leash, Some(Holder::Knot([4, 64, 6])));
        assert!(boat.leash_pending.is_none());
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
