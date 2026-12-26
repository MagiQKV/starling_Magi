#![cfg(test)]

use super::native_guest_turn_tests::with_resident_guests;
use mod_api::{MoveCause, MoveWriteError, ServerHost};
use std::sync::{Arc, atomic::AtomicI32, mpsc};
use sunrise_core::{geometry::Vec3, position::ChunkPos, random::RandomSource};
use sunrise_gameplay::game::game_tests::tests::server_game;
use sunrise_gameplay_common::game::{
    boats_common::Boat, chat_common::ChatCommonGameExt1 as _,
    native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _,
    native_server::NativeServerGameExt1,
};
use sunrise_protocol::{
    buf::Reader,
    packets::{
        configuration::ClientInformation,
        play::{self, Clientbound as C, Serverbound as S},
    },
};
use sunrise_sim::{
    lan::{
        Joined, NetConfig, Out, PlayerSender,
        guest::{Guest, InboxItem},
        hub::HubConfig,
    },
    mobs::Mob,
};

fn take_play_packets(rx: &mpsc::Receiver<Out>) -> Vec<C> {
    rx.try_iter()
        .flat_map(|out| match out {
            Out::Packet(body) => vec![body],
            Out::Packets(bodies) => bodies,
            Out::Disconnect(_) => Vec::new(),
        })
        .filter_map(|body| {
            let mut reader = Reader::new(&body);
            let id = reader.varint().ok()?;
            C::decode(id, reader.rest()).ok()
        })
        .collect()
}

fn motion_packets(packets: &[C]) -> Vec<(i32, [f64; 3])> {
    packets
        .iter()
        .filter_map(|packet| match packet {
            C::SetEntityMotion(m) => Some((m.id, m.velocity)),
            _ => None,
        })
        .collect()
}

fn assert_vec_bits(actual: [f64; 3], expected: [f64; 3]) {
    for (axis, (&a, &e)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(
            a.to_bits(),
            e.to_bits(),
            "axis {axis}: actual={a} ({:#018x}), expected={e} ({:#018x}) (full={actual:?} vs {expected:?})",
            a.to_bits(),
            e.to_bits()
        );
    }
}

#[test]
#[ignore = "daily"]
fn server_move_by_refuses_self_on_client_driven_boat_and_accepts_piston_and_unridden() {
    with_resident_guests(|game| {
        game.server.next_entity += 1;
        let boat_id = game.server.next_entity;
        game.entities.boats.push(Boat::new(
            boat_id,
            "oak".into(),
            Vec3::new(3.0, 64.0, 5.0),
            0.0,
        ));
        let boat = game.entity(boat_id).unwrap();

        // An unridden boat is simulated on the server.
        assert_eq!(
            boat.move_by(
                game as &mut dyn ServerHost,
                [1.0, 0.0, 0.0],
                MoveCause::SelfMovement,
            ),
            Ok([1.0, 0.0, 0.0])
        );

        // Once a player drives the boat, the client is authoritative: SelfMovement is refused,
        // while non-Self causes (Piston) still move it.
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(12, |guest| {
                guest.vehicle = Some(boat_id);
                guest.vehicle_order = 1;
            })
            .unwrap();
        let before = game.entities.boats[0].core.position;
        assert_eq!(
            boat.move_by(
                game as &mut dyn ServerHost,
                [1.0, 0.0, 0.0],
                MoveCause::SelfMovement,
            ),
            Err(MoveWriteError::NotSimulatedHere)
        );
        assert_eq!(game.entities.boats[0].core.position, before);

        // Vanilla `Entity.limitPistonMovement`: `Mth.clamp(1.0 + 0.0, -0.51, 0.51) - 0.0 = 0.51`;
        // `move_by` returns `(4.0 + 0.51) - 4.0 = 0.5099999999999998` in IEEE-754 double.
        let pushed = boat
            .move_by(
                game as &mut dyn ServerHost,
                [1.0, 0.0, 0.0],
                MoveCause::Piston,
            )
            .unwrap();
        assert_vec_bits(pushed, [0.5099999999999998, 0.0, 0.0]);
        assert_eq!(
            boat.move_by(
                game as &mut dyn ServerHost,
                [1.0, 0.0, 0.0],
                MoveCause::Piston,
            ),
            Ok([0.0; 3])
        );
    });
}

#[test]
#[ignore = "daily"]
fn server_player_movement_writes_match_vanilla_packets_for_self_and_trackers() {
    with_resident_guests(|game| {
        let [a_rx, b_rx] = [12, 13].map(|conn| {
            let (tx, rx) = mpsc::channel();
            game.server
                .lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |guest| {
                    guest.sender = PlayerSender::new(tx, Arc::default());
                    guest.loaded = true;
                    guest.load_timeout = 0;
                    guest.dimension = "minecraft:overworld".into();
                    guest.sent_chunks.insert((0, 0));
                })
                .unwrap();
            game.as_guest(conn, |game| {
                let body = game.player.as_mut().unwrap();
                body.velocity = Vec3::ZERO;
                body.ground.on_ground = false;
            })
            .unwrap();
            rx
        });
        let tick_and_flush = |game: &mut sunrise_gameplay::game::ServerGame<'_>| {
            game.tick_lan(true);
            sunrise_sim::lan::flush_all(
                game.server
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .map(|g| &g.sender),
            );
        };
        // Pair guest 13 as a tracker of guest 12 and drain initial spawn packets.
        tick_and_flush(game);
        let _ = take_play_packets(&a_rx);
        let _ = take_play_packets(&b_rx);

        let a = NativeServerGameExt1::player(game, 12).unwrap().entity();

        // `set_pos`: moves in place, sends no teleport or motion packet.
        assert_eq!(
            a.set_pos(game as &mut dyn ServerHost, [4.0, 64.0, 5.0]),
            Ok(())
        );
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        assert_eq!(a.position(game), Some([4.0, 64.0, 5.0]));
        assert!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .awaiting_teleport
                .is_none()
        );
        assert!(!a_pkts.iter().any(|p| matches!(p, C::PlayerPosition(_))));
        assert!(motion_packets(&a_pkts).is_empty());
        assert!(motion_packets(&b_pkts).is_empty());

        // `move_by`: moves in place with collision, sends no teleport or motion packet.
        assert_eq!(
            a.move_by(
                game as &mut dyn ServerHost,
                [0.5, 0.0, 0.0],
                MoveCause::SelfMovement,
            ),
            Ok([0.5, 0.0, 0.0])
        );
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        assert_eq!(a.position(game), Some([4.5, 64.0, 5.0]));
        assert!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .awaiting_teleport
                .is_none()
        );
        assert!(!a_pkts.iter().any(|p| matches!(p, C::PlayerPosition(_))));
        assert!(motion_packets(&a_pkts).is_empty());
        assert!(motion_packets(&b_pkts).is_empty());

        // `set_delta_movement`: sets velocity, sends no motion packet to self or trackers.
        assert_eq!(
            a.set_delta_movement(game as &mut dyn ServerHost, [0.5, 0.25, -0.5]),
            Ok(())
        );
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        assert_eq!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .velocity,
            Vec3::new(0.5, 0.25, -0.5)
        );
        assert!(motion_packets(&a_pkts).is_empty());
        assert!(motion_packets(&b_pkts).is_empty());

        // `push`: adds to velocity and sets `needsSync`; trackers get SetEntityMotion, self does not.
        assert_eq!(
            a.push(game as &mut dyn ServerHost, [0.25, 0.0, 0.0]),
            Ok(())
        );
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        assert_eq!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .velocity,
            Vec3::new(0.75, 0.25, -0.5)
        );
        assert!(
            motion_packets(&a_pkts).is_empty(),
            "push must not send SetEntityMotion to the pushed player itself"
        );
        let b_motion = motion_packets(&b_pkts);
        assert_eq!(
            b_motion.len(),
            1,
            "push must send SetEntityMotion to trackers"
        );
        // Vanilla `Vec3.LP_STREAM_CODEC` (`LpVec3`, scale = ceil(0.75) = 1):
        //   x = 0.75: pack = round((0.75 * 0.5 + 0.5) * 32766) = 28670 -> 28670 * 2 / 32766 - 1 = 0.7499847402795581
        //   y = 0.25: pack = round((0.25 * 0.5 + 0.5) * 32766) = 20479 -> 20479 * 2 / 32766 - 1 = 0.2500152597204419
        //   z = -0.5: pack = round((-0.5 * 0.5 + 0.5) * 32766) = 8192  -> 8192  * 2 / 32766 - 1 = -0.49996948055911616
        let expected_lp = [
            0.7499847402795581_f64,
            0.2500152597204419_f64,
            -0.49996948055911616_f64,
        ];
        assert_eq!(b_motion[0].0, 12);
        assert_vec_bits(b_motion[0].1, expected_lp);

        // `sync_velocity`: sends SetEntityMotion to BOTH trackers and the player itself.
        assert_eq!(a.sync_velocity(game as &mut dyn ServerHost), Ok(()));
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        let a_motion = motion_packets(&a_pkts);
        let b_motion = motion_packets(&b_pkts);
        assert_eq!(
            a_motion.len(),
            1,
            "sync_velocity must send SetEntityMotion to the player itself"
        );
        assert_eq!(
            b_motion.len(),
            1,
            "sync_velocity must send SetEntityMotion to trackers"
        );
        assert_eq!(a_motion[0].0, 12);
        assert_eq!(b_motion[0].0, 12);
        assert_vec_bits(a_motion[0].1, expected_lp);
        assert_vec_bits(b_motion[0].1, expected_lp);

        // `set_on_ground` and `reset_fall_distance`: fields only, no packet.
        assert_eq!(a.set_on_ground(game as &mut dyn ServerHost, true), Ok(()));
        assert_eq!(a.reset_fall_distance(game as &mut dyn ServerHost), Ok(()));
        tick_and_flush(game);
        let a_pkts = take_play_packets(&a_rx);
        let b_pkts = take_play_packets(&b_rx);
        assert!(!a_pkts.iter().any(|p| matches!(p, C::PlayerPosition(_))));
        assert!(motion_packets(&a_pkts).is_empty());
        assert!(motion_packets(&b_pkts).is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn server_player_in_place_move_corrects_survival_and_lets_creative_win() {
    let mut resources = None;
    let mut test_game = server_game(&mut resources);
    let game = test_game.game_mut();
    game.build_registries();
    game.set_allow_commands(true);
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0;
    let mut chunk = sunrise_level::chunk::Chunk::empty(0, 0);
    for x in 0..16 {
        for z in 0..16 {
            chunk.set(x, 99, z, stone);
        }
    }
    // Solid wall at x = 2 between client's original position (0.5) and the server's in-place move (4.5).
    for y in 100..104 {
        for z in 0..16 {
            chunk.set(2, y, z, stone);
        }
    }
    game.world.chunks.insert((0, 0), Arc::new(chunk));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("forceload add 0 0"));
    assert!(game.run_command("tick freeze"));
    game.lan_host(
        sunrise_gameplay::game::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        },
        NetConfig {
            listen: false,
            announce: false,
            ..NetConfig::loopback(0, "in-place-move-unit".into(), 4)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 4,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();

    let add_guest = |game: &mut sunrise_gameplay::game::ServerGame<'_>,
                     conn: u32,
                     name: &str,
                     game_mode: i32| {
        let (tx, rx) = mpsc::channel();
        let entity_id = game.take_entity_id() as i32;
        let mut guest = Guest::new(
            Joined {
                conn,
                uuid: u128::from(conn),
                name: name.into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "unit".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            entity_id,
            [0.5, 100.0, 0.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.load_timeout = 0;
        guest.game_mode = game_mode;
        guest.dimension = "minecraft:overworld".into();
        game.server.lan.as_mut().unwrap().hub.guests.push(guest);
        game.as_guest(conn, |_| {}).unwrap();
        rx
    };

    let survival_rx = add_guest(game, 1, "Survival", 0);
    let creative_rx = add_guest(game, 2, "Creative", 1);
    game.sync_tick_chunks();
    game.server.ticked_entities_through = game.server.next_entity;

    let survival = NativeServerGameExt1::player(game, 1).unwrap().entity();
    let creative = NativeServerGameExt1::player(game, 2).unwrap().entity();

    // Move both guests in place to the far side of the wall: no teleport packet goes out.
    for player in [survival, creative] {
        assert_eq!(
            player.set_pos(&mut *game as &mut dyn ServerHost, [4.5, 100.0, 0.5]),
            Ok(())
        );
        assert_eq!(
            player.move_by(
                &mut *game as &mut dyn ServerHost,
                [0.5, 0.0, 0.0],
                MoveCause::SelfMovement,
            ),
            Ok([0.5, 0.0, 0.0])
        );
    }
    let _ = take_play_packets(&survival_rx);
    let _ = take_play_packets(&creative_rx);

    // Each client sends its next move packet from its own side of the wall.
    let client_reported = [0.6, 100.0, 0.5];
    for idx in [0, 1] {
        game.server
            .lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(idx, |g| {
                g.inbox.push_back(InboxItem::Packet(
                    S::MovePlayerPos(play::MovePlayerPos {
                        x: client_reported[0],
                        y: client_reported[1],
                        z: client_reported[2],
                        flags: 1,
                    }),
                    None,
                ));
            });
    }
    game.tick_lan_packets();
    sunrise_sim::lan::flush_all(
        game.server
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guests
            .iter()
            .map(|g| &g.sender),
    );

    let host = game.server.lan.as_ref().unwrap();
    // Survival fails "moved wrongly" across the wall and is corrected back to the server position.
    let surv_guest = &host.hub.guests[0];
    assert_eq!(surv_guest.position, [5.0, 100.0, 0.5]);
    assert!(surv_guest.awaiting_teleport.is_some());
    let surv_teleports: Vec<[f64; 3]> = take_play_packets(&survival_rx)
        .into_iter()
        .filter_map(|p| match p {
            C::PlayerPosition(pos) => Some(pos.position),
            _ => None,
        })
        .collect();
    assert_eq!(surv_teleports, vec![[5.0, 100.0, 0.5]]);

    // Creative skips the "moved wrongly" check and its reported open-air position wins.
    let crea_guest = &host.hub.guests[1];
    assert_eq!(crea_guest.position, client_reported);
    assert!(crea_guest.awaiting_teleport.is_none());
    let crea_teleports: Vec<[f64; 3]> = take_play_packets(&creative_rx)
        .into_iter()
        .filter_map(|p| match p {
            C::PlayerPosition(pos) => Some(pos.position),
            _ => None,
        })
        .collect();
    assert!(crea_teleports.is_empty());
}

#[test]
#[ignore = "daily"]
fn server_non_finite_movement_writes_refuse_without_drawing_random() {
    with_resident_guests(|game| {
        game.as_guest(12, |game| {
            game.player.as_mut().unwrap().velocity = Vec3::new(0.25, 0.5, -0.25);
        })
        .unwrap();
        let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
        game.server.next_entity += 1;
        let pig_id = game.server.next_entity;
        let mut mob = Mob::new(pig_id, kind, Vec3::new(3.0, 64.0, 5.0), 0.0);
        mob.core.velocity = Vec3::new(-0.5, 0.25, 0.5);
        game.entities.mobs.push(mob);

        let a = NativeServerGameExt1::player(game, 12).unwrap().entity();
        let pig = game.entity(pig_id).unwrap();

        let world_next = game.world.random.clone().next_long();
        let player_next = game
            .server
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .motion
            .as_ref()
            .unwrap()
            .random
            .clone()
            .next_long();
        let pig_next = game.entities.mobs[0].random.clone().next_long();

        let a_pos = a.position(game).unwrap();
        let a_vel = game
            .server
            .lan
            .as_ref()
            .unwrap()
            .hub
            .guest(12)
            .unwrap()
            .motion
            .as_ref()
            .unwrap()
            .velocity;
        let pig_pos = pig.position(game).unwrap();
        let pig_vel = pig.delta_movement(game).unwrap();

        for bad in [
            [f64::NAN, 0.0, 0.0],
            [0.0, f64::INFINITY, 0.0],
            [0.0, 0.0, f64::NEG_INFINITY],
        ] {
            for target in [a, pig] {
                assert_eq!(
                    target.set_pos(game as &mut dyn ServerHost, bad),
                    Err(MoveWriteError::NotFinite)
                );
                assert_eq!(
                    target.move_by(game as &mut dyn ServerHost, bad, MoveCause::SelfMovement),
                    Err(MoveWriteError::NotFinite)
                );
                assert_eq!(
                    target.move_by(game as &mut dyn ServerHost, bad, MoveCause::Piston),
                    Err(MoveWriteError::NotFinite)
                );
                assert_eq!(
                    target.set_delta_movement(game as &mut dyn ServerHost, bad),
                    Err(MoveWriteError::NotFinite)
                );
                assert_eq!(
                    target.push(game as &mut dyn ServerHost, bad),
                    Err(MoveWriteError::NotFinite)
                );
            }
        }

        assert_eq!(a.position(game), Some(a_pos));
        assert_eq!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .velocity,
            a_vel
        );
        assert_eq!(pig.position(game), Some(pig_pos));
        assert_eq!(pig.delta_movement(game), Some(pig_vel));

        // Overflowing finite `push` is also refused as `NotFinite` without modifying velocity.
        assert_eq!(
            a.set_delta_movement(game as &mut dyn ServerHost, [f64::MAX, 0.0, 0.0]),
            Ok(())
        );
        assert_eq!(
            a.push(game as &mut dyn ServerHost, [f64::MAX, 0.0, 0.0]),
            Err(MoveWriteError::NotFinite)
        );
        assert_eq!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .velocity,
            Vec3::new(f64::MAX, 0.0, 0.0)
        );
        assert_eq!(
            pig.set_delta_movement(game as &mut dyn ServerHost, [f64::MAX, 0.0, 0.0]),
            Ok(())
        );
        assert_eq!(
            pig.push(game as &mut dyn ServerHost, [f64::MAX, 0.0, 0.0]),
            Err(MoveWriteError::NotFinite)
        );
        assert_eq!(pig.delta_movement(game), Some([f64::MAX, 0.0, 0.0]));

        assert_eq!(game.world.random.clone().next_long(), world_next);
        assert_eq!(
            game.server
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .motion
                .as_ref()
                .unwrap()
                .random
                .clone()
                .next_long(),
            player_next
        );
        assert_eq!(game.entities.mobs[0].random.clone().next_long(), pig_next);
    });
}
