//! `ChunkMap.forEachBlockTickingChunk`: the order chunks random tick in must
//! not follow the order they finished loading in, or the level random's draws
//! land on other blocks from one run of a world to the next (#15164).

use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;

/// A game whose player stands in chunk (0, 0), with lit chunks loaded in
/// `order`.
fn game_loading<'a>(
    resources: &'a mut Option<Arc<sunrise_gameplay_common::game::Resources>>,
    order: &[(i32, i32)],
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
        game.server.settings.simulation_distance = 5;
        game.server.settings.render_distance = 8;
        lp.common
            .pl
            .player
            .set_live(sunrise_sim::motion::PlayerMotion::new(
                game.motion,
                Vec3::new(8.5, 65.0, 8.5),
            ));
        lp.common.lv.world.chunks.clear();
        for &(x, z) in order {
            let mut chunk = Chunk::empty(x, z);
            chunk.lit = true;
            lp.common.lv.world.chunks.insert((x, z), Arc::new(chunk));
        }
        game.update_chunk_tickets(lp);
    });
    fixture
}

#[test]
#[ignore = "daily"]
fn chunks_random_tick_in_the_same_order_however_they_loaded() {
    let mut loaded: Vec<(i32, i32)> = (-8..=8)
        .flat_map(|x| (-8..=8).map(move |z| (x, z)))
        .collect();
    let mut first_resources = None;
    let mut first_fixture = game_loading(&mut first_resources, &loaded);
    // The streaming workers finish in another order on another run.
    loaded.reverse();
    loaded.rotate_left(97);
    let mut second_resources = None;
    let mut second_fixture = game_loading(&mut second_resources, &loaded);

    let (mut a, mut b) = (Vec::new(), Vec::new());
    first_fixture
        .game_mut()
        .with_turn(|game, lp| game.random_tick_chunks(lp, &mut a));
    second_fixture
        .game_mut()
        .with_turn(|game, lp| game.random_tick_chunks(lp, &mut b));
    assert!(
        a.contains(&(0, 0)) && a.contains(&(4, -4)),
        "the simulation distance's chunks random tick: {a:?}"
    );
    assert!(
        !a.contains(&(8, 0)),
        "a chunk past the simulation distance doesn't"
    );
    assert_eq!(a, b);
    let mut sorted = a.clone();
    sorted.sort_unstable();
    assert_eq!(a, sorted, "chunk position order");
}
