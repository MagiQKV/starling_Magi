#![cfg(feature = "client")]
use sunrise_gameplay_common::game::remote::Vec3;
use sunrise_sim::motion::PlayerMotion;

/// ClientLevel ticks entities in the order they joined: a boat added after the
/// player pushes it after its move, one the level held when the player respawned
/// pushes it before.
#[test]
#[ignore = "daily"]
fn a_boat_pushes_the_player_in_the_level_tick_order() {
    crate::game::server_side::native_entity_refs::tests::with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_peer, _writer) = super::tests::connect_menu_test(game, lp);
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 3.7));
            player.client_side = true;
            lp.common.pl.player.set_live(player);
            lp.common.lv.bodies.mobs = Default::default();
            let boat_at = Vec3::new(0.5, 64.0, 3.5);
            let boat =
                sunrise_gameplay_common::game::boats_common::Boat::new("oak".into(), boat_at, 0.0);
            let boat_key = game.admit_object_replica(
                lp,
                9,
                boat.kind(),
                boat_at,
                [0.0, 0.0],
                boat.bounds_at(boat_at),
            );
            lp.common.lv.bodies.boats.insert(boat_key, boat);
            let after = game.remote_pushes(lp, false);
            assert_eq!(game.remote_pushes(lp, true), Vec3::ZERO);
            assert!(after.z > 0.0, "{after:?}");
            game.client
                .remote
                .as_mut()
                .unwrap()
                .ticked_before_player
                .insert(9);
            assert_eq!(game.remote_pushes(lp, false), Vec3::ZERO);
            assert_eq!(game.remote_pushes(lp, true), after);
        });
    });
}
