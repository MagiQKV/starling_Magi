//! A projectile that strikes an item frame hurts it (#11383): `ItemFrame.hurtServer`
//! gives the item up, an empty frame breaks, and a fixed one refuses the hit.
use crate::game::load_resources;
use crate::settings::Settings;
use std::sync::Arc;
use sunrise_core::position::ChunkPos;
use sunrise_level::chunk::Chunk;
use {
    sunrise_gameplay_common::game::Options, sunrise_gameplay_common::game::Progress,
    sunrise_gameplay_common::game::execution_role,
};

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
        sunrise_gameplay_common::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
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
        for command in [
            "forceload add 0 0",
            "fill 0 63 0 15 63 15 stone",
            "fill 4 64 0 4 66 15 stone",
        ] {
            assert!(game.run_command(lp, command), "{command}");
        }
    });
    game
}

/// An arrow from `(0.5, 64.5, z)` flying east into the wall at x = 4.
fn shoot(
    game: &mut sunrise_gameplay::game::ServerGame<'_>,
    lp: &mut sunrise_gameplay::game::server_side::ServerTurn,
    z: f64,
) {
    assert!(game.run_command(
        lp,
        &format!("summon minecraft:arrow 0.5 64.5 {z} {{Motion:[1.0d,0.0d,0.0d]}}")
    ));
    for _ in 0..10 {
        game.tick_projectiles(lp).unwrap();
    }
}

fn dropped(
    _game: &sunrise_gameplay::game::ServerGame<'_>,
    lp: &sunrise_gameplay::game::server_side::ServerTurn,
    item: &str,
) -> usize {
    lp.common
        .lv
        .bodies
        .items
        .iter()
        .filter(|(_, d)| &*d.stack.item == item)
        .count()
}

#[test]
#[ignore = "daily"]
fn an_arrow_knocks_the_item_out_then_breaks_the_frame() {
    let mut resources = None;
    let mut game = game(&mut resources);
    // On the wall's west face (Facing 4: west).
    game.with_turn(|game, lp| {assert!(game.run_command(
        lp, "summon minecraft:item_frame 3.5 64.5 6.5 {Facing:4b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    assert_eq!(lp.common.lv.bodies.item_frames.iter().len(), 1);
    shoot(game, lp, 6.5);
    assert_eq!(
        lp.common.lv.bodies.item_frames.iter().len(),
        1,
        "the first hit leaves the frame"
    );
    assert!(
        lp.common
            .lv
            .bodies
            .item_frames
            .iter()
            .next()
            .unwrap()
            .1
            .item
            .is_none(),
        "the item came out"
    );
    assert_eq!(dropped(game, lp, "minecraft:diamond"), 1);
    // The empty frame breaks and drops itself.
    shoot(game, lp, 6.5);
    assert!(lp.common.lv.bodies.item_frames.iter().len() == 0);
    assert_eq!(dropped(game, lp, "minecraft:item_frame"), 1);});
}

#[test]
#[ignore = "daily"]
fn a_fixed_frame_refuses_the_arrow() {
    let mut resources = None;
    let mut game = game(&mut resources);
    game.with_turn(|game, lp| {assert!(game.run_command(
        lp, "summon minecraft:item_frame 3.5 64.5 9.5 {Facing:4b,Fixed:1b,Item:{id:\"minecraft:diamond\",count:1}}"
    ));
    shoot(game, lp, 9.5);
    assert_eq!(lp.common.lv.bodies.item_frames.iter().len(), 1);
    assert!(
        lp.common
            .lv
            .bodies
            .item_frames
            .iter()
            .next()
            .unwrap()
            .1
            .item
            .is_some(),
        "a fixed frame keeps its item"
    );
    assert_eq!(dropped(game, lp, "minecraft:diamond"), 0);
    // The frame took the arrow's hit and refused it, so the arrow turned back
    // (`AbstractArrow.onHitEntity`'s deflection) instead of reaching the wall.
    assert!(
        lp.common
            .lv
            .bodies
            .projectiles
            .iter()
            .all(|(key, _)| lp.common.lv.store.base(key).unwrap().position().x < 3.9),
        "the arrow went through the frame"
    );});
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
