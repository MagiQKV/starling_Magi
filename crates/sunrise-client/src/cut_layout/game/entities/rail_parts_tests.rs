//! A rail's parts decide its track: the shape a cart reads (`rail_direction`), and as it
//! connects, whether it curves (`rail_flexible`), climbs (`rail_can_make_slopes`) or takes a
//! shape at all (`rail_valid_shape`).
use std::sync::Arc;
use sunrise_core::{geometry::Vec3, position::ChunkPos};
use sunrise_gameplay::game::native_entity_refs::tests::with_game;
use sunrise_gameplay_common::game::minecarts::Shape;
use sunrise_level::chunk::Chunk;
use sunrise_sim::motion::PlayerMotion;

/// A serving world with commands, a stone floor at y 63 and its chunk ticking. Returns the
/// scratch world folder to remove.
fn rail_world(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
) -> std::path::PathBuf {
    game.options.dedicated = Some(Vec::new());
    let scratch = std::env::temp_dir().join(format!(
        "sunrise-rail-parts-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&scratch).unwrap();
    game.server.session.install_fixture_root(scratch.clone());
    lp.common
        .pl
        .player
        .set_live(PlayerMotion::new(game.motion, Vec3::new(8.5, 64.0, 12.5)));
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
    assert!(game.run_command(lp, "fill 0 63 0 15 63 15 minecraft:stone"));
    scratch
}

fn shape(
    game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    [x, y, z]: [i32; 3],
) -> String {
    let state = lp.common.lv.world.block(x, y, z);
    let state = game.pack.assets.registry.state(state).unwrap();
    state.properties["shape"].clone()
}

/// Installs mods and block parts into the process-global registries, so it runs in a fresh child
/// process: no other test sees its parts, whatever the order or shard (#7128).
#[test]
#[ignore = "daily"]
fn rail_parts_decide_the_track_carts_and_connections_follow() {
    const NAME: &str = "cut_layout::game::server_side::rail_parts_tests::rail_parts_decide_the_track_carts_and_connections_follow";
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
        NAME,
        "SUNRISE_RAIL_PARTS_CASE",
        &["run"],
    ) {
        return;
    }
    // The fixture's parts: a plain rail lays east-west for a cart and can't curve, a powered
    // rail can't climb, and an activator rail refuses east-west.
    mod_platform::__private::part_tests::rail_parts_game_thread();
    with_game(|game| {
        game.with_turn(|game, lp| {
            let scratch = rail_world(game, lp);
            // A rail south and one east of a plain rail would curve it south-east; it stays
            // straight.
            assert!(game.run_command(lp, "setblock 2 64 3 minecraft:rail"));
            assert!(game.run_command(lp, "setblock 3 64 2 minecraft:rail"));
            assert!(game.run_command(lp, "setblock 2 64 2 minecraft:rail"));
            assert_ne!(shape(game, lp, [2, 64, 2]), "south_east");
            // A cart reads the plain rail's part, a rail read for itself its stored shape.
            let (stored, carried) = (
                game.rail(lp, None, 2, 64, 2).unwrap().shape,
                game.rail(lp, Some(1), 2, 64, 2).unwrap().shape,
            );
            assert_eq!(carried, Shape::EastWest);
            assert_eq!(stored, Shape::parse(&shape(game, lp, [2, 64, 2])));
            // A powered rail beside a raised one stays flat.
            assert!(game.run_command(lp, "setblock 6 64 8 minecraft:stone"));
            assert!(game.run_command(
                lp,
                "setblock 6 65 8 minecraft:powered_rail[shape=east_west]"
            ));
            assert!(game.run_command(lp, "setblock 5 64 8 minecraft:powered_rail"));
            assert_eq!(shape(game, lp, [5, 64, 8]), "east_west");
            // Two activator rails side by side east-west keep their north-south shape.
            assert!(game.run_command(lp, "setblock 2 64 12 minecraft:activator_rail"));
            assert!(game.run_command(lp, "setblock 3 64 12 minecraft:activator_rail"));
            assert_eq!(shape(game, lp, [3, 64, 12]), "north_south");
            assert_eq!(shape(game, lp, [2, 64, 12]), "north_south");
            // An activator rail that refuses east-west lays no connection toward the detector rail
            // east of it, so the detector keeps its own shape too.
            assert!(game.run_command(lp, "setblock 9 64 12 minecraft:detector_rail"));
            assert!(game.run_command(lp, "setblock 8 64 12 minecraft:activator_rail"));
            assert_eq!(shape(game, lp, [8, 64, 12]), "north_south");
            assert_eq!(shape(game, lp, [9, 64, 12]), "north_south");
            std::fs::remove_dir_all(scratch).ok();
        });
    });
}

use sunrise_gameplay_common::game::cart_rails::CartRailsGameExt1 as _;

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
