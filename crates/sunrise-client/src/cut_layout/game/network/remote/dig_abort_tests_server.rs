use crate::game::remote::tests::dig_abort_tests::CountActions;
use mod_api::ModEntry;
use mod_platform::testing::with_mods;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use sunrise_core::geometry::Vec3;
use sunrise_level::chunk::Chunk;
use sunrise_protocol::connection::Pipe;
use sunrise_sim::motion::PlayerMotion;
#[cfg(feature = "client")]
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay_common::game::Hit,
};

#[cfg(feature = "client")]
#[test]
#[ignore = "daily"]
fn stopping_a_retained_client_dig_aborts_only_once() {
    let count = Arc::new(AtomicUsize::new(0));
    let vetoes = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new(
        "count_actions",
        Box::new(CountActions {
            packets: count.clone(),
            vetoes: vetoes.clone(),
        }),
    )]
    .into();
    with_mods(mods, || {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = Pipe::pair();
                game.connect_local(lp, client, "MiningTest").unwrap();
                let pos = [0, 64, 0];
                game.set_local_mode(lp, sunrise_command::args::GameMode::Survival);
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.5)));
                lp.common
                    .lv
                    .world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let stone = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:stone")
                    .unwrap();
                lp.common.lv.world.set(0, 64, 0, stone).unwrap();
                game.set_test_forced_hit(Some(Hit {
                    pos,
                    face: [0, 1, 0],
                    point: [0.5, 65.0, 0.5],
                    inside: false,
                }));
                game.refresh_client_pick(lp, 1.0);
                game.set_test_forced_hit(None);
                let held = game.main_hand_key(&lp.common);
                let remote = game.client.remote.as_mut().unwrap();
                remote.destroying = Some((pos, 1, 0.5));
                remote.destroying_item = held;
                remote.is_destroying = true;
                game.remote_continue_attack(lp, true);
                assert_eq!(vetoes.load(Ordering::Relaxed), 1);
                let remote = game.client.remote.as_ref().unwrap();
                assert!(remote.is_destroying);
                assert_eq!(remote.destroying, Some((pos, 1, 0.5)));
                assert_eq!(count.load(Ordering::Relaxed), 0);
                game.remote_continue_attack(lp, false);
                game.remote_continue_attack(lp, false);
                assert_eq!(
                    game.client.remote.as_ref().unwrap().destroying,
                    Some((pos, 1, 0.0))
                );
            });
        })
    });
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
