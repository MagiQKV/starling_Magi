use std::sync::Arc;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::spawn_rules::Reason;
use {sunrise_gameplay::game::wind::Source, sunrise_gameplay_common::game::creatures::SpawnSite};

fn end_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    let game = fixture.game_mut();
    game.build_registries();
    game.set_allow_commands(true);
    assert_eq!(
        game.enter_command_level(crate::game::Dim::End),
        Some(crate::game::Dim::Overworld)
    );
    assert!(game.dimension_type().has_ender_dragon_fight, "the End");
    let layout = game.world.layout();
    for x in -1..2 {
        for z in -1..2 {
            game.world
                .chunks
                .insert((x, z), Arc::new(Chunk::with_layout(x, z, layout)));
        }
    }
    // Direct insertion bypasses the streamer's light queue. /forceload waits
    // for the center column to be lit; the surrounding eight are already resident.
    game.world.dirty_light.insert((0, 0));
    assert!(game.run_command("forceload add 0 0"));
    fixture
}

#[test]
#[ignore = "daily"]
fn a_wind_burst_pushes_the_dragon_without_damage() {
    let mut resources = None;
    let mut fixture = end_game(&mut resources);
    let game = fixture.game_mut();
    game.spawn_dragon_spawned(
        [0.0, 70.0, 0.0],
        SpawnSite::Finalizing(Reason::SpawnItemUse),
    )
    .expect("spawned dragon");
    game.entities.dragon.as_mut().expect("dragon").velocity = Vec3::ZERO;

    game.wind_burst([0.0, 66.0, 0.0], 5.0, 1.0, Source::WIND_BURST)
        .unwrap();

    let dragon = game.entities.dragon.as_ref().expect("dragon");
    assert_eq!(dragon.health, 200.0);
    assert!(
        dragon.velocity.y > 0.0,
        "Wind Burst did not push the dragon"
    );
}

#[test]
#[ignore = "daily"]
fn a_wind_burst_scales_the_dragons_push_by_its_multiplier() {
    let mut resources = None;
    let mut fixture = end_game(&mut resources);
    let game = fixture.game_mut();
    game.spawn_dragon_spawned(
        [0.0, 70.0, 0.0],
        SpawnSite::Finalizing(Reason::SpawnItemUse),
    )
    .expect("spawned dragon");
    game.entities.dragon.as_mut().expect("dragon").velocity = Vec3::ZERO;
    game.wind_burst([0.0, 66.0, 0.0], 5.0, 1.22, Source::WIND_BURST)
        .unwrap();

    let push = game.entities.dragon.as_ref().expect("dragon").velocity.y;
    assert!(push > 0.0, "Wind Burst did not push the dragon");
    assert!(push > 0.6, "Wind Burst multiplier was not applied: {push}");
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
