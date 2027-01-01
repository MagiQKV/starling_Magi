use std::sync::Arc;
use sunrise_gameplay::game::server_side::{ServerAt, ServerTurn};
use sunrise_gameplay_common::game::GameGameExt1;
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
use sunrise_level::chunk::Chunk;
use sunrise_sim::mobs::spawn_rules::Reason;
use {sunrise_gameplay::game::wind::Source, sunrise_gameplay_common::game::creatures::SpawnSite};

fn end_game<'a>(
    resources: &'a mut Option<std::sync::Arc<sunrise_gameplay_common::game::Resources>>,
) -> sunrise_gameplay::game::game_tests::tests::TestServerGame<'a> {
    let mut fixture = sunrise_gameplay::game::game_tests::tests::server_game(resources);
    fixture.game_mut().with_turn(|game, lp| {
        game.build_registries();
        game.set_allow_commands(true);
        assert_eq!(
            (lp.common.lv.dim() != crate::game::Dim::End
                && !game.common.options.execution_role.is_client())
            .then_some(lp.common.lv.dim())
            .filter(|_| game.set_root_dim(lp, crate::game::Dim::End).is_ok()),
            Some(crate::game::Dim::Overworld)
        );
        assert!(game.dimension_type(lp).has_ender_dragon_fight, "the End");
        let layout = lp.common.lv.world.layout();
        for x in -1..2 {
            for z in -1..2 {
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((x, z), Arc::new(Chunk::with_layout(x, z, layout)));
            }
        }
        // Direct insertion bypasses the streamer's light queue. /forceload waits
        // for the center column to be lit; the surrounding eight are already resident.
        lp.common.lv.world.dirty_light.insert((0, 0));
        assert!(game.run_command(lp, "forceload add 0 0"));
    });
    fixture
}

fn stop_dragon(game: &mut sunrise_gameplay::game::ServerGame<'_>, lp: &mut ServerTurn) {
    let (key, _) = lp.common.lv.bodies.dragons.iter().next().expect("dragon");
    let id = lp.common.lv.store.base(key).expect("dragon base").id.get();
    game.entity(lp, id)
        .expect("dragon entity")
        .set_delta_movement(&mut ServerAt { g: game, lp }, [0.0; 3])
        .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_wind_burst_pushes_the_dragon_without_damage() {
    let mut resources = None;
    let mut fixture = end_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.spawn_dragon_spawned(
            lp,
            [0.0, 70.0, 0.0],
            SpawnSite::Finalizing(Reason::SpawnItemUse),
        )
        .expect("spawned dragon");
        stop_dragon(game, lp);

        game.wind_burst(lp, [0.0, 66.0, 0.0], 5.0, 1.0, Source::WIND_BURST)
            .unwrap();

        let (key, dragon) = lp.common.lv.bodies.dragons.iter().next().expect("dragon");
        let velocity = lp.common.lv.store.base(key).expect("dragon base").velocity;
        assert_eq!(dragon.health, 200.0);
        assert!(velocity.y > 0.0, "Wind Burst did not push the dragon");
    });
}

#[test]
#[ignore = "daily"]
fn a_wind_burst_scales_the_dragons_push_by_its_multiplier() {
    let mut resources = None;
    let mut fixture = end_game(&mut resources);
    let game = fixture.game_mut();
    game.with_turn(|game, lp| {
        game.spawn_dragon_spawned(
            lp,
            [0.0, 70.0, 0.0],
            SpawnSite::Finalizing(Reason::SpawnItemUse),
        )
        .expect("spawned dragon");
        stop_dragon(game, lp);
        game.wind_burst(lp, [0.0, 66.0, 0.0], 5.0, 1.22, Source::WIND_BURST)
            .unwrap();

        let (key, _) = lp.common.lv.bodies.dragons.iter().next().expect("dragon");
        let push = lp
            .common
            .lv
            .store
            .base(key)
            .expect("dragon base")
            .velocity
            .y;
        assert!(push > 0.0, "Wind Burst did not push the dragon");
        assert!(push > 0.6, "Wind Burst multiplier was not applied: {push}");
    });
}

use sunrise_gameplay_common::game::chat_common::ChatCommonGameExt1 as _;
