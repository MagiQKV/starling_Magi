#![cfg(test)]
use sunrise_core::geometry::Aabb;
use sunrise_core::geometry::Vec3;
use sunrise_gameplay_common::game::piston_push::Lid;
#[cfg(test)]
mod client_lid_tests {
    use super::*;
    use crate::game::server_side::native_entity_refs::tests::with_client_game;
    use mod_api::__private::entity_types as vt;
    use std::sync::Arc;
    use sunrise_gameplay_common::game::boats_common::Boat;
    use sunrise_level::chunk::Chunk;
    use sunrise_sim::{mobs::Mob, motion::PlayerMotion};

    /// `isPassengerOfSameVehicle` on a client's own player: a shulker riding a
    /// boat spares the player riding the same boat; once the shulker rides
    /// nothing, the same lid lifts the player by the whole 0.25.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_lid_spares_what_shares_its_vehicle_on_client() {
        with_client_game(|game| {
            game.with_here(|game, lp| {
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "LidTest").unwrap();
                crate::game::remote::tests::spawn_menu_test(game, lp);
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
                for x in 0..8 {
                    for z in 0..8 {
                        lp.common.lv.world.set(x, 199, z, stone).unwrap();
                    }
                }
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(2.5, 200.0, 2.5)));
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:shulker")
                    .unwrap()
                    .clone();
                let shell_at = Vec3::new(6.5, 200.0, 6.5);
                let shell = Mob::new(kind, 0.0);
                let boat_at = Vec3::new(2.5, 200.0, 6.5);
                let boat = Boat::new("oak".into(), boat_at, 0.0);
                let boat_key = game.admit_object_replica(
                    lp,
                    71,
                    boat.kind(),
                    boat_at,
                    [0.0, 0.0],
                    boat.bounds_at(boat_at),
                );
                lp.common.lv.bodies.boats.insert(boat_key, boat);
                let shell_key = game.admit_object_replica(
                    lp,
                    72,
                    vt::SHULKER,
                    shell_at,
                    [0.0, 0.0],
                    shell.bounds_at(shell_at),
                );
                lp.common.lv.bodies.mobs.insert(shell_key, shell);
                game.remote_set_passengers(lp, 71, vec![72]);
                game.seat_local_on(71);

                let around = Aabb::new(Vec3::new(1.0, 200.0, 1.0), Vec3::new(4.0, 201.0, 8.0));
                let lift = Vec3::new(0.0, 0.25, 0.0);
                let player_y =
                    |_game: &sunrise_client_gameplay::game::ClientGame<'_>,
                     lp: &sunrise_client_gameplay::game::ClientTurn| {
                        lp.common.pl.player.as_ref().unwrap().position.y
                    };
                game.lid_push_local(lp, Lid::Shulker(72), around, lift);
                assert_eq!(
                    game.client
                        .replica_store
                        .view()
                        .base(boat_key)
                        .unwrap()
                        .position()
                        .y,
                    200.0,
                    "the shulker's vehicle stays"
                );
                assert_eq!(player_y(game, lp), 200.0, "a client's own player stays too");

                game.remote_set_passengers(lp, 71, vec![]);
                game.seat_local_on(71);
                game.lid_push_local(lp, Lid::Shulker(72), around, lift);
                assert_eq!(
                    player_y(game, lp),
                    200.25,
                    "nothing shared: the lid lifts it"
                );
            });
        });
    }
}
