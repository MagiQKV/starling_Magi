#![cfg(test)]

use crate::game::server_side::native_entity_refs::tests::with_client_game;
use mod_api::{ClientHost, MoveCause, MoveWriteError};
use sunrise_core::{geometry::Vec3, random::RandomSource};
use sunrise_gameplay_common::game::{
    SideGame, boats_common::Boat, native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    player_identity::PlayerIdentityGameExt1 as _, tnt_common::PrimedTnt,
};
use sunrise_protocol::{
    entity_data::{Value, serializer},
    item::Stack,
    packets::play::{self, Clientbound as C},
};
use sunrise_sim::store::key::EntityKey;

fn entity_key(lp: &sunrise_client_gameplay::game::ClientTurn, id: u32) -> Option<EntityKey> {
    lp.common
        .lv
        .store
        .by_id(mod_api::EntityId::new(id)?)?
        .entity_key()
}

/// A client of a server whose local player is loaded, in the air over an empty chunk.
fn loaded_client(
    game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
    lp: &mut sunrise_client_gameplay::game::ClientTurn,
) {
    game.options.execution_role =
        sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
    game.connect_local(lp, client, "movement-writes").unwrap();
    let remote = game.client.remote.as_mut().unwrap();
    remote.logged_in = true;
    remote.profile = 456;
    remote.entity_id = 42;
    remote.loaded_sent = true;
    let mut player =
        sunrise_sim::motion::PlayerMotion::new(game.common.motion, Vec3::new(0.5, 64.0, 0.5));
    player.entity_id = remote.entity_id;
    lp.common.pl.player.set_live(player);
    game.client.streaming.insert_remote(
        &mut lp.common.lv.world,
        sunrise_level::chunk::Chunk::empty(0, 0),
    );
}

#[test]
#[ignore = "daily"]
fn client_move_by_enforces_can_simulate_movement_and_other_writes_accept_remote_bodies() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            loaded_client(game, lp);
            let local = game
                .local_player()
                .unwrap()
                .body(&game.at_ref(lp))
                .unwrap()
                .entity();

            game.spawn_entity(lp, 50, "minecraft:player", [2.5, 64.0, 0.5], [0.0; 3]);
            let remote_player = game.entity(lp, 50).unwrap();

            game.spawn_entity(lp, 51, "minecraft:pig", [4.5, 64.0, 0.5], [0.0; 3]);
            let pig = game.entity(lp, 51).unwrap();

            game.spawn_entity(lp, 52, "minecraft:oak_boat", [6.5, 64.0, 0.5], [0.0; 3]);
            let boat_key = entity_key(lp, 52).unwrap();
            lp.common.lv.bodies.boats.insert(
                boat_key,
                Boat::new("oak".into(), Vec3::new(6.5, 64.0, 0.5), 0.0),
            );
            let boat = game.entity(lp, 52).unwrap();

            game.spawn_entity(lp, 53, "minecraft:item", [8.5, 64.0, 0.5], [0.0; 3]);
            let stone = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:item")
                .unwrap()
                .id("minecraft:stone")
                .unwrap();
            game.handle_packet(
                lp,
                C::SetEntityData(play::SetEntityData {
                    id: 53,
                    values: vec![(
                        8,
                        serializer::ITEM_STACK,
                        Value::Item(Some(Stack::new(stone, 1))),
                    )],
                }),
            )
            .unwrap();
            let item = game.entity(lp, 53).unwrap();

            game.spawn_entity(lp, 54, "minecraft:tnt", [10.5, 64.0, 0.5], [0.0; 3]);
            let tnt_pos = Vec3::new(10.5, 64.0, 0.5);
            let tnt_key = entity_key(lp, 54).unwrap();
            lp.common.lv.bodies.tnts.insert(
                tnt_key,
                PrimedTnt {
                    attachment_lifetime: Default::default(),
                    rotation: [0.0; 2],
                    previous: tnt_pos,
                    fuse: 80,
                    ticks: 0,
                    ground: Default::default(),
                    fall_distance: 0.0,
                    stuck: Vec3::ZERO,
                    in_water: false,
                    owner: None,
                    guest: None,
                    no_gravity: false,
                    power: 4.0,
                    used_portal: false,
                    block_state: None,
                    size_answer: None,
                },
            );
            let tnt = game.entity(lp, 54).unwrap();

            // `move_by(SelfMovement)` is refused on bodies the client does not simulate.
            let host: &mut dyn ClientHost =
                &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
            assert_eq!(
                remote_player.move_by(host, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Err(MoveWriteError::NotSimulatedHere)
            );
            assert_eq!(remote_player.position(host), Some([2.5, 64.0, 0.5]));
            assert_eq!(
                pig.move_by(host, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Err(MoveWriteError::NotSimulatedHere)
            );
            assert_eq!(pig.position(host), Some([4.5, 64.0, 0.5]));
            assert_eq!(
                boat.move_by(host, [1.0, 0.0, 0.0], MoveCause::SelfMovement),
                Err(MoveWriteError::NotSimulatedHere)
            );
            assert_eq!(boat.position(host), Some([6.5, 64.0, 0.5]));

            // Non-Self causes are simulated on both sides even on a non-simulated remote mob.
            // Vanilla `Entity.limitPistonMovement`: `Mth.clamp(1.0 + 0.0, -0.51, 0.51) - 0.0 = 0.51`;
            // `move_by` returns `(4.5 + 0.51) - 4.5 = 0.5099999999999998` in IEEE-754 double.
            let pig_piston = pig
                .move_by(host, [1.0, 0.0, 0.0], MoveCause::Piston)
                .unwrap();
            assert_eq!(pig_piston[0].to_bits(), 0.5099999999999998_f64.to_bits());
            assert_eq!(pig_piston[1].to_bits(), 0.0_f64.to_bits());
            assert_eq!(pig_piston[2].to_bits(), 0.0_f64.to_bits());

            // `move_by(SelfMovement)` is accepted on the local player, a driven boat, an item and TNT.
            assert_eq!(
                local.move_by(host, [0.5, 0.0, 0.0], MoveCause::SelfMovement),
                Ok([0.5, 0.0, 0.0])
            );
            assert_eq!(
                item.move_by(host, [0.5, 0.0, 0.0], MoveCause::SelfMovement),
                Ok([0.5, 0.0, 0.0])
            );
            assert_eq!(
                tnt.move_by(host, [0.5, 0.0, 0.0], MoveCause::SelfMovement),
                Ok([0.5, 0.0, 0.0])
            );

            game.seat_local_on(52);
            assert_eq!(
                boat.move_by(
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp }
                        as &mut dyn ClientHost,
                    [0.5, 0.0, 0.0],
                    MoveCause::SelfMovement,
                ),
                Ok([0.5, 0.0, 0.0])
            );
            game.unseat_local();

            // `set_pos`, velocity, `push`, `set_on_ground` and `reset_fall_distance` accept remote bodies.
            for target in [remote_player, pig] {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                assert_eq!(target.set_pos(host, [3.0, 65.0, 1.0]), Ok(()));
                assert_eq!(target.position(host), Some([3.0, 65.0, 1.0]));
                assert_eq!(target.set_delta_movement(host, [0.25, 0.5, -0.25]), Ok(()));
                assert_eq!(target.push(host, [0.25, 0.0, 0.25]), Ok(()));
                assert_eq!(target.delta_movement(host), Some([0.5, 0.5, 0.0]));
                assert_eq!(target.set_on_ground(host, true), Ok(()));
                assert_eq!(target.on_ground(host), Some(true));
                assert_eq!(target.reset_fall_distance(host), Ok(()));
            }
        })
    });
}

#[test]
#[ignore = "daily"]
fn client_non_finite_movement_writes_refuse_without_drawing_random() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            loaded_client(game, lp);
            let local = game
                .local_player()
                .unwrap()
                .body(&game.at_ref(lp))
                .unwrap()
                .entity();
            game.spawn_entity(lp, 51, "minecraft:pig", [4.5, 64.0, 0.5], [0.0; 3]);
            let pig = game.entity(lp, 51).unwrap();

            let pig_key = entity_key(lp, 51).unwrap();
            lp.common.pl.player.as_mut().unwrap().velocity = Vec3::new(0.25, 0.5, -0.25);
            {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                assert_eq!(pig.set_delta_movement(host, [-0.5, 0.25, 0.5]), Ok(()));
            }

            let world_next = lp.common.lv.world.random.get().clone().next_long();
            let player_next = lp
                .common
                .pl
                .player
                .as_ref()
                .unwrap()
                .random
                .clone()
                .next_long();
            let pig_next = lp
                .common
                .lv
                .bodies
                .mobs
                .get(pig_key)
                .unwrap()
                .random
                .clone()
                .next_long();

            let local_pos = lp.common.pl.player.as_ref().unwrap().position;
            let local_vel = lp.common.pl.player.as_ref().unwrap().velocity;
            let pig_pos = lp.common.lv.store.base(pig_key).unwrap().position();
            let pig_vel = lp.common.lv.store.base(pig_key).unwrap().velocity;

            for bad in [
                [f64::NAN, 0.0, 0.0],
                [0.0, f64::INFINITY, 0.0],
                [0.0, 0.0, f64::NEG_INFINITY],
            ] {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                for target in [local, pig] {
                    assert_eq!(target.set_pos(host, bad), Err(MoveWriteError::NotFinite));
                    assert_eq!(
                        target.move_by(host, bad, MoveCause::SelfMovement),
                        Err(MoveWriteError::NotFinite)
                    );
                    assert_eq!(
                        target.move_by(host, bad, MoveCause::Piston),
                        Err(MoveWriteError::NotFinite)
                    );
                    assert_eq!(
                        target.set_delta_movement(host, bad),
                        Err(MoveWriteError::NotFinite)
                    );
                    assert_eq!(target.push(host, bad), Err(MoveWriteError::NotFinite));
                }
            }

            assert_eq!(lp.common.pl.player.as_ref().unwrap().position, local_pos);
            assert_eq!(lp.common.pl.player.as_ref().unwrap().velocity, local_vel);
            assert_eq!(
                lp.common.lv.store.base(pig_key).unwrap().position(),
                pig_pos
            );
            assert_eq!(lp.common.lv.store.base(pig_key).unwrap().velocity, pig_vel);

            // Overflowing finite `push` is also refused as `NotFinite` without modifying velocity.
            for target in [local, pig] {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                assert_eq!(
                    target.set_delta_movement(host, [f64::MAX, 0.0, 0.0]),
                    Ok(())
                );
                assert_eq!(
                    target.push(host, [f64::MAX, 0.0, 0.0]),
                    Err(MoveWriteError::NotFinite)
                );
                assert_eq!(target.delta_movement(host), Some([f64::MAX, 0.0, 0.0]));
            }

            assert_eq!(
                lp.common.lv.world.random.get().clone().next_long(),
                world_next
            );
            assert_eq!(
                lp.common
                    .pl
                    .player
                    .as_ref()
                    .unwrap()
                    .random
                    .clone()
                    .next_long(),
                player_next
            );
            assert_eq!(
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get(pig_key)
                    .unwrap()
                    .random
                    .clone()
                    .next_long(),
                pig_next
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn client_piston_move_by_shares_tick_budget_and_resets_next_tick() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            loaded_client(game, lp);
            game.level_data.game_time = 10;
            let local = game
                .local_player()
                .unwrap()
                .body(&game.at_ref(lp))
                .unwrap()
                .entity();

            game.spawn_entity(lp, 51, "minecraft:pig", [4.5, 64.0, 4.5], [0.0; 3]);
            let pig = game.entity(lp, 51).unwrap();

            game.spawn_entity(lp, 52, "minecraft:oak_boat", [6.5, 64.0, 8.5], [0.0; 3]);
            let boat_key = entity_key(lp, 52).unwrap();
            lp.common.lv.bodies.boats.insert(
                boat_key,
                Boat::new("oak".into(), Vec3::new(6.5, 64.0, 8.5), 0.0),
            );
            let boat = game.entity(lp, 52).unwrap();

            let assert_x_bits = |actual: [f64; 3], expected_x: f64| {
                assert_eq!(
                    actual[0].to_bits(),
                    expected_x.to_bits(),
                    "expected x={expected_x} ({:#018x}), got {} ({:#018x})",
                    expected_x.to_bits(),
                    actual[0],
                    actual[0].to_bits()
                );
                assert_eq!(actual[1].to_bits(), 0.0_f64.to_bits());
                assert_eq!(actual[2].to_bits(), 0.0_f64.to_bits());
            };

            // Vanilla `Entity.limitPistonMovement`: clamps `delta + pistonDeltas[axis]` to
            // `[-0.51, 0.51]` and returns `clamped - previous`:
            //   write 1 (`+0.4`): `Mth.clamp(0.4 + 0.0, -0.51, 0.51) - 0.0 = 0.4`
            //   write 2 (`+0.4`): `Mth.clamp(0.4 + 0.4, -0.51, 0.51) - 0.4 = 0.51 - 0.4 = 0.10999999999999999`
            //   write 3 (`+0.4`): `Mth.clamp(0.4 + 0.51, -0.51, 0.51) - 0.51 = 0.0`
            //   next tick (`+0.4`): `pistonDeltasGameTime != 11` resets the budget, yielding `0.4`.
            // `move_by` returns `after - before` in IEEE-754 double:
            //   local (`x0 = 0.5`): `0.5 + 0.4 = 0.9` (`0.4`), `0.9 + (0.51 - 0.4) = 1.01`
            //     (`0.10999999999999999`), `1.01 + 0.4 = 1.4100000000000001` (`0.40000000000000013`).
            //   pig (`x0 = 4.5`) and boat (`x0 = 6.5`): `(x0 + 0.4) - x0 = 0.40000000000000036`,
            //     `((x0 + 0.4) + (0.51 - 0.4)) - (x0 + 0.4) = 0.11000000000000032`,
            //     `((x0 + 0.51) + 0.4) - (x0 + 0.51) = 0.40000000000000036`.
            let cases = [
                (
                    local,
                    0.4_f64,
                    0.10999999999999999_f64,
                    0.40000000000000013_f64,
                ),
                (
                    pig,
                    0.40000000000000036_f64,
                    0.11000000000000032_f64,
                    0.40000000000000036_f64,
                ),
                (
                    boat,
                    0.40000000000000036_f64,
                    0.11000000000000032_f64,
                    0.40000000000000036_f64,
                ),
            ];

            for (target, expected_first, expected_second, _) in cases {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                let first = target
                    .move_by(host, [0.4, 0.0, 0.0], MoveCause::Piston)
                    .unwrap();
                assert_x_bits(first, expected_first);
                let second = target
                    .move_by(host, [0.4, 0.0, 0.0], MoveCause::Piston)
                    .unwrap();
                assert_x_bits(second, expected_second);
                let third = target
                    .move_by(host, [0.4, 0.0, 0.0], MoveCause::Piston)
                    .unwrap();
                assert_x_bits(third, 0.0);
            }

            game.level_data.game_time = 11;
            for (target, _, _, expected_next) in cases {
                let host: &mut dyn ClientHost =
                    &mut sunrise_client_gameplay::game::client_side::ClientAt { g: game, lp };
                let next_tick = target
                    .move_by(host, [0.4, 0.0, 0.0], MoveCause::Piston)
                    .unwrap();
                assert_x_bits(next_tick, expected_next);
            }
        })
    });
}
