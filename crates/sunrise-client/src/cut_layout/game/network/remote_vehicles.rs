#![cfg(any(test, feature = "parity-fixtures"))]
#[cfg(test)]
use sunrise_client_gameplay::game::client_side::remote_vehicles::{mount_move, riding_jump};
use sunrise_core::geometry::Vec3;
use sunrise_protocol::packets::play;
use sunrise_protocol::packets::play::Serverbound as S;
use sunrise_sim::mobs::Mob;
use sunrise_sim::mobs::equine;
use sunrise_sim::sprint::Keys;

#[cfg(feature = "client")]
const ME: i32 = 42;

#[cfg(feature = "client")]
fn login(me: i32) -> play::Clientbound {
    play::Clientbound::Login(play::Login {
        player_id: me,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn: play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            seed: 1,
            game_type: 0,
            previous_game_type: None,
            debug: false,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
        online_mode: false,
        enforces_secure_chat: false,
    })
}

#[cfg(feature = "client")]
fn key_of(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    wire: i32,
) -> sunrise_sim::store::key::EntityKey {
    game.client.replicas.key_by_wire_i32(wire).unwrap()
}

#[cfg(feature = "client")]
fn position_of(
    game: &sunrise_client_gameplay::game::ClientGame<'_>,
    key: sunrise_sim::store::key::EntityKey,
) -> Vec3 {
    game.client
        .replica_store
        .view()
        .base(key)
        .unwrap()
        .position()
}

#[cfg(feature = "client")]
#[cfg(any(test, feature = "parity-fixtures"))]
pub(crate) mod tests {
    #[test]
    fn local_player_on_block_display_and_interaction() {
        for kind in ["minecraft:block_display", "minecraft:interaction"] {
            let at = glam::DVec3::new(10.5, -59.5, 0.5);
            let before = glam::DVec3::new(10.0, -59.0, 0.5);
            let (seat, previous) =
                sunrise_client_gameplay::game::client_side::remote_vehicles::generic_player_seat(
                    at, before, 1.0,
                );
            assert_eq!(
                seat,
                sunrise_core::geometry::Vec3::new(10.5, -60.1, 0.5),
                "{kind}"
            );
            assert_eq!(
                previous,
                sunrise_core::geometry::Vec3::new(10.0, -59.6, 0.5),
                "{kind}"
            );
            let (scaled, _) =
                sunrise_client_gameplay::game::client_side::remote_vehicles::generic_player_seat(
                    at, before, 2.0,
                );
            assert_eq!(scaled.y, -60.7, "{kind}");
        }
    }

    use super::*;
    use sunrise_sim::mobs::MobTypes;
    use sunrise_sim::store::base::{BaseFlags, DEFAULT_MAX_AIR, EntityBase};
    use sunrise_sim::store::cold::ColdBase;

    /// `AbstractBoat.getControllingPassenger` (#6003): only a boat the player rides first is
    /// the boat this client steers; a ridden minecart is not, though the player rides it first.
    #[test]
    #[ignore = "daily"]
    fn only_a_boat_is_the_driven_boat() {
        sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                const CART: i32 = 5;
                const BOAT: i32 = 6;
                let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                game.connect_local(lp, client, "BoatDriver").unwrap();
                game.handle_packet(lp, login(ME)).unwrap();
                assert!(game.spawn_remote_object(
                    lp,
                    CART,
                    "minecraft:minecart",
                    [0.5, 64.0, 0.5],
                    [0.0; 3],
                    0
                ));
                assert!(game.spawn_remote_object(
                    lp,
                    BOAT,
                    "minecraft:oak_boat",
                    [2.5, 64.0, 0.5],
                    [0.0; 3],
                    0
                ));
                let (cart_key, boat_key) = (key_of(game, CART), key_of(game, BOAT));
                for (riding, cart, boat) in [
                    (None, false, false),
                    (Some(CART), false, false),
                    (Some(BOAT), false, true),
                ] {
                    match riding {
                        Some(vehicle) => game.remote_set_passengers(lp, vehicle, vec![ME]),
                        None => {
                            game.remote_set_passengers(lp, CART, vec![]);
                            game.remote_set_passengers(lp, BOAT, vec![]);
                        }
                    }
                    assert_eq!(
                        game.controls_boat(cart_key),
                        cart,
                        "the cart, riding {riding:?}"
                    );
                    assert_eq!(
                        game.controls_boat(boat_key),
                        boat,
                        "the boat, riding {riding:?}"
                    );
                }
                assert_eq!(
                    game.driven_mount_key(),
                    Some(boat_key),
                    "riding the boat steers it"
                );
                game.remote_set_passengers(lp, CART, vec![ME]);
                assert!(
                    !game.controls_boat(boat_key) && game.driven_mount_key() != Some(boat_key),
                    "riding the cart steers no boat"
                );
            });
        });
    }

    /// handleTeleportEntity and handleMoveVehicle for the vehicle this client moves (a saddled pig steered with a
    /// carrot on a stick): a relative teleport counts from where the pig is on this client and eases it there,
    /// reported as the spot it is going to; a server move puts it there and is answered at once with a
    /// ServerboundMoveVehiclePacket from that spot.
    #[test]
    #[ignore = "daily"]
    fn the_driven_vehicle_takes_the_servers_teleports_and_moves() {
        sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
            game.with_here(|game, lp| {
                use sunrise_items::items::ItemStack;
                use sunrise_protocol::packets::play::Clientbound as C;
                use sunrise_sim::motion::PlayerMotion;
                const PIG: i32 = 7;
                let (mut peer, _writer) = crate::game::remote::tests::connect_menu_test(game, lp);
                peer.set_read_timeout(Some(std::time::Duration::from_millis(50)))
                    .unwrap();
                game.handle_packet(lp, login(ME)).unwrap();
                lp.common
                    .pl
                    .player
                    .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)));
                game.spawn_entity(lp, PIG, "minecraft:pig", [3.5, 64.0, 2.5], [0.0; 3]);
                let pig = key_of(game, PIG);
                lp.common
                    .lv
                    .bodies
                    .mobs
                    .get_mut(pig)
                    .unwrap()
                    .set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
                lp.common.pl.inventory[lp.common.pl.selected] =
                    Some(ItemStack::new("minecraft:carrot_on_a_stick", 1));
                game.client.endpoint_facts.get_mut(pig).unwrap().saddled = true;
                let local = key_of(game, ME);
                game.client
                    .endpoint_facts
                    .get_mut(local)
                    .unwrap()
                    .holding_carrot_on_a_stick = true;
                game.remote_set_passengers(lp, PIG, vec![ME]);
                assert!(game.driven_mount_key().is_some());
                use sunrise_protocol::packets::play::relative as rel;
                game.apply_packet(
                    lp,
                    C::TeleportEntity(play::TeleportEntity {
                        id: PIG,
                        position: [0.0, 0.0, 4.0],
                        delta: [0.0; 3],
                        yaw: 0.0,
                        pitch: 0.0,
                        relatives: rel::X | rel::Y | rel::Z | rel::Y_ROT | rel::X_ROT,
                        on_ground: false,
                    }),
                )
                .unwrap();
                // The pig eases there (its SteppedInterpolationHandler) and reports the spot
                // it is going to.
                assert_eq!(position_of(game, pig), Vec3::new(3.5, 64.0, 2.5));
                match game
                    .remote_vehicle_packets(lp)
                    .into_iter()
                    .find(|p| matches!(p, play::Serverbound::MoveVehicle(_)))
                {
                    Some(play::Serverbound::MoveVehicle(p)) => {
                        assert_eq!(p.position, [3.5, 64.0, 6.5])
                    }
                    other => panic!("{other:?}"),
                }
                while peer.recv().is_ok() {}
                game.apply_packet(
                    lp,
                    C::MoveVehicle(play::MoveVehicle {
                        position: [1.5, 64.0, 1.5],
                        yaw: 90.0,
                        pitch: 0.0,
                    }),
                )
                .unwrap();
                assert_eq!(position_of(game, pig), Vec3::new(1.5, 64.0, 1.5));
                let mut answers = Vec::new();
                while let Ok((id, bytes)) = peer.recv() {
                    if let Ok(play::Serverbound::MoveVehicle(p)) =
                        play::Serverbound::decode(id, &bytes)
                    {
                        answers.push(p.position);
                    }
                }
                assert_eq!(answers, [[1.5, 64.0, 1.5]]);
            });
        });
    }

    /// A mount whose angles all differ, so only its view (`yHeadRotO`, `xRotO` past 90) passes.
    fn distinct_mount_view(
        game: &mut sunrise_client_gameplay::game::ClientGame<'_>,
        lp: &mut sunrise_client_gameplay::game::ClientTurn,
        id: i32,
    ) {
        let key = key_of(game, id);
        let mut edit = game.client.replica_store.edit();
        if let Some((mut actor, _)) = edit.turn_view(key) {
            actor.set_rotation(10.0, 5.0);
        }
        edit.commit();
        let m = lp.common.lv.bodies.mobs.get_mut(key).unwrap();
        (m.body_yaw, m.head_yaw) = (20.0, 30.0);
        let pose = game.client.replicas.live_pose_mut(key).unwrap();
        (pose.old_yaw, pose.old_head_yaw, pose.old_pitch) = (10.0, -170.5, 95.0);
    }

    /// `AbstractHorse::addPassenger` snaps the local player and its old look to the horse's view.
    #[test]
    #[ignore = "daily"]
    fn a_rider_turns_to_its_horses_view_on_the_passenger_list() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "HorseRider").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    lp.common
                        .pl
                        .player
                        .set_live(sunrise_sim::motion::PlayerMotion::new(
                            game.motion,
                            Vec3::new(0.5, 64.0, 0.5),
                        ));
                    game.tick_player_model(lp);
                    game.spawn_entity(lp, 8, "minecraft:horse", [0.5, 64.0, 2.5], [0.0; 3]);
                    distinct_mount_view(game, lp, 8);
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 25.0);
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (-170.5, 90.0));
                    assert_eq!(game.client.rope_rot_old, (-170.5, 90.0));
                    let model_old_pitch = game.client.player_model_old.as_ref().unwrap().pitch;
                    let local_pitch = game
                        .client
                        .replicas
                        .local()
                        .and_then(|(k, _)| game.client.replica_store.view().base(k))
                        .unwrap()
                        .pitch;
                    assert_eq!((model_old_pitch, local_pitch), (90.0, 90.0));
                    // A second list snaps again, to the view the horse reports now.
                    let mount_key = key_of(game, 8);
                    let mount_yaw = game
                        .client
                        .replica_store
                        .view()
                        .base(mount_key)
                        .unwrap()
                        .yaw;
                    let mut edit = game.client.replica_store.edit();
                    if let Some((mut actor, _)) = edit.turn_view(mount_key) {
                        actor.set_rotation(mount_yaw, -40.0);
                    }
                    edit.commit();
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(mount_key)
                        .unwrap()
                        .head_yaw = 30.0;
                    let pose = game.client.replicas.live_pose_mut(mount_key).unwrap();
                    (pose.old_head_yaw, pose.old_pitch) = (30.0, -40.0);
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 25.0);
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (30.0, -40.0));
                });
            });
        });
    }

    /// `AbstractHorse::addPassenger` snaps every listed rider (including a camel's second mob rider).
    #[test]
    #[ignore = "daily"]
    fn every_rider_on_the_list_turns_to_its_camels_view() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "CamelRiders").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    game.spawn_entity(lp, 8, "minecraft:camel", [0.5, 64.0, 2.5], [0.0; 3]);
                    game.spawn_entity(lp, 9, "minecraft:zombie", [0.5, 65.0, 2.5], [0.0; 3]);
                    // The packet path: `spawn_entity` tracks, `spawn_remote_object` builds the body.
                    for (id, kind) in [
                        (10, "minecraft:armor_stand"),
                        (11, "minecraft:text_display"),
                        (12, "minecraft:interaction"),
                    ] {
                        game.spawn_entity(lp, id, kind, [0.5, 65.0, 2.5], [0.0; 3]);
                        game.spawn_remote_object(lp, id, kind, [0.5, 65.0, 2.5], [0.0; 3], 0);
                    }
                    // An orb lives in its own store and the camera reads its tracked angles.
                    game.spawn_entity(
                        lp,
                        13,
                        "minecraft:experience_orb",
                        [0.5, 65.0, 2.5],
                        [3.0; 3],
                    );
                    // Distinct previous position and rotation: a full snap-to would reset them.
                    let display_key = key_of(game, 11);
                    let display = game.client.replicas.live_pose_mut(display_key).unwrap();
                    display.old_pos.x += 9.0;
                    (display.old_yaw, display.old_pitch) = (7.0, 8.0);
                    let display_previous_x = display.old_pos.x;
                    let interaction = game.client.interactions.get_mut(&12).unwrap();
                    interaction.previous.x += 9.0;
                    let interaction_previous_x = interaction.previous.x;
                    (interaction.previous_yaw, interaction.previous_pitch) = (7.0, 8.0);
                    distinct_mount_view(game, lp, 8);
                    let rider_key = key_of(game, 9);
                    let rider_yaw = game
                        .client
                        .replica_store
                        .view()
                        .base(rider_key)
                        .unwrap()
                        .yaw;
                    let mut edit = game.client.replica_store.edit();
                    if let Some((mut actor, _)) = edit.turn_view(rider_key) {
                        actor.set_rotation(rider_yaw, -40.0);
                    }
                    edit.commit();
                    game.client
                        .replicas
                        .live_pose_mut(rider_key)
                        .unwrap()
                        .old_pitch = -40.0;
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 25.0);
                    game.remote_set_passengers(lp, 8, vec![7, 9, 10, 11, 12, 13]);
                    assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (-170.5, 90.0));
                    let rider = game.client.replicas.live_pose(rider_key).unwrap();
                    let rider_base = game.client.replica_store.view().base(rider_key).unwrap();
                    assert_eq!(
                        (
                            rider_base.yaw,
                            rider.old_yaw,
                            rider_base.pitch,
                            rider.old_pitch
                        ),
                        (-170.5, -170.5, 90.0, 90.0)
                    );
                    let view = game.client.replica_store.view();
                    let stand = view.base(key_of(game, 10)).unwrap();
                    assert_eq!((stand.yaw, stand.pitch), (-170.5, 90.0));
                    let orb_key = key_of(game, 13);
                    let orb = view.base(orb_key).unwrap();
                    let orb_pose = game.client.replicas.live_pose(orb_key).unwrap();
                    assert_eq!((orb.yaw, orb_pose.old_yaw), (-170.5, -170.5));
                    assert_eq!((orb.pitch, orb_pose.old_pitch), (90.0, 90.0));
                    // Displays and interactions take the rotation only; the old position stays.
                    let display = view.base(display_key).unwrap();
                    let display_pose = game.client.replicas.live_pose(display_key).unwrap();
                    assert_eq!((display.yaw, display.pitch), (-170.5, 90.0));
                    assert_eq!(
                        (display_pose.old_yaw, display_pose.old_pitch),
                        (-170.5, 90.0)
                    );
                    assert_eq!(display_pose.old_pos.x, display_previous_x);
                    let interaction = game.client.interactions.get(&12).unwrap();
                    assert_eq!((interaction.yaw, interaction.pitch), (-170.5, 90.0));
                    assert_eq!(
                        (interaction.previous_yaw, interaction.previous_pitch),
                        (-170.5, 90.0)
                    );
                    assert_eq!(interaction.previous.x, interaction_previous_x);
                });
            });
        });
    }

    /// `AbstractHorse::addPassenger` snaps dragon, armor-stand, and arrow bodies while living cameras keep head yaw.
    #[test]
    #[ignore = "daily"]
    fn a_rider_whose_camera_reads_its_own_body_turns_with_it() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "DragonRider").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    game.spawn_entity(lp, 8, "minecraft:horse", [0.5, 64.0, 2.5], [0.0; 3]);
                    game.spawn_entity(
                        lp,
                        9,
                        "minecraft:ender_dragon",
                        [0.5, 65.0, 2.5],
                        [25.0, 15.0, 40.0],
                    );
                    game.spawn_entity(lp, 10, "minecraft:arrow", [0.5, 65.0, 2.5], [40.0; 3]);
                    assert!(game.spawn_remote_projectile(
                        lp,
                        "minecraft:arrow",
                        &play::AddEntity {
                            id: 10,
                            uuid: 10,
                            kind: 0,
                            position: [0.5, 65.0, 2.5],
                            velocity: [0.0; 3],
                            pitch: 0,
                            yaw: 0,
                            head_yaw: 0,
                            data: 0,
                        },
                        (40.0, 20.0),
                    ));
                    game.spawn_entity(
                        lp,
                        11,
                        "minecraft:armor_stand",
                        [0.5, 65.0, 2.5],
                        [25.0, 15.0, 40.0],
                    );
                    assert!(game.spawn_remote_object(
                        lp,
                        11,
                        "minecraft:armor_stand",
                        [0.5, 65.0, 2.5],
                        [25.0, 15.0, 40.0],
                        0,
                    ));
                    distinct_mount_view(game, lp, 8);
                    game.remote_set_passengers(lp, 8, vec![9, 10, 11]);
                    let dragon = lp.common.lv.bodies.dragons.get(key_of(game, 9)).unwrap();
                    assert_eq!(
                        (dragon.yaw, dragon.previous_yaw, dragon.pitch),
                        (-170.5, -170.5, 90.0)
                    );
                    let arrow = lp
                        .common
                        .lv
                        .bodies
                        .projectiles
                        .get(key_of(game, 10))
                        .unwrap();
                    assert_eq!(
                        (
                            arrow.yaw,
                            arrow.previous_yaw,
                            arrow.pitch,
                            arrow.previous_pitch
                        ),
                        (-170.5, -170.5, 90.0, 90.0)
                    );
                    let stand_key = key_of(game, 11);
                    let view = game.client.replica_store.view();
                    let stand_base = view.base(stand_key).unwrap();
                    let stand = lp.common.lv.bodies.armor_stands.get(stand_key).unwrap();
                    assert_eq!(
                        (
                            stand_base.yaw,
                            stand.previous_yaw,
                            stand_base.pitch,
                            stand.previous_pitch
                        ),
                        (-170.5, -170.5, 90.0, 90.0)
                    );
                    // Living riders (dragon and armor stand) keep head yaw in Camera.getViewYRot; arrow uses entity yaw.
                    for id in [9, 11] {
                        game.remote_set_camera(lp, id);
                        let camera = game.camera_subject(lp).unwrap().camera;
                        assert_eq!(
                            (camera.y_rot, camera.y_rot_o, camera.x_rot, camera.x_rot_o),
                            (40.0, 40.0, 90.0, 90.0),
                            "{id}"
                        );
                    }
                    game.remote_set_camera(lp, 10);
                    let camera = game.camera_subject(lp).unwrap().camera;
                    assert_eq!(
                        (camera.y_rot, camera.y_rot_o, camera.x_rot, camera.x_rot_o),
                        (-170.5, -170.5, 90.0, 90.0)
                    );
                });
            });
        });
    }

    /// `AbstractHorse::addPassenger` turns hanging riders' tracked rotation without changing their facing.
    #[test]
    #[ignore = "daily"]
    fn a_hanging_rider_turns_with_its_horse() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "FrameRider").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    game.spawn_entity(lp, 8, "minecraft:horse", [0.5, 64.0, 2.5], [0.0; 3]);
                    for (id, kind) in [(9, "minecraft:item_frame"), (10, "minecraft:painting")] {
                        game.spawn_entity(lp, id, kind, [0.5, 65.0, 2.5], [40.0, 20.0, 0.0]);
                        // Direction 4: west, 90 degrees.
                        assert!(game.spawn_remote_object(
                            lp,
                            id,
                            kind,
                            [0.5, 65.0, 2.5],
                            [40.0, 20.0, 0.0],
                            4
                        ));
                    }
                    game.remote_set_camera(lp, 9);
                    let camera = game.camera_subject(lp).unwrap().camera;
                    assert_eq!((camera.y_rot, camera.x_rot), (90.0, 0.0));
                    distinct_mount_view(game, lp, 8);
                    game.remote_set_passengers(lp, 8, vec![9, 10]);
                    for id in [9, 10] {
                        game.remote_set_camera(lp, id);
                        let camera = game.camera_subject(lp).unwrap().camera;
                        assert_eq!(
                            (camera.y_rot, camera.y_rot_o, camera.x_rot, camera.x_rot_o),
                            (-170.5, -170.5, 90.0, 90.0),
                            "{id}"
                        );
                    }
                });
            });
        });
    }

    /// `Entity.setXRot` discards a non-finite mount pitch so the rider keeps a finite angle.
    #[test]
    #[ignore = "daily"]
    fn a_non_finite_mount_pitch_is_not_passed_to_the_rider() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "NaNRider").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    game.spawn_entity(lp, 8, "minecraft:horse", [0.5, 64.0, 2.5], [0.0; 3]);
                    game.spawn_entity(lp, 9, "minecraft:zombie", [0.5, 65.0, 2.5], [0.0; 3]);
                    distinct_mount_view(game, lp, 8);
                    game.handle_packet(
                        lp,
                        play::Clientbound::EntityPositionSync(play::EntityPositionSync {
                            id: 8,
                            path: play::PositionPath::Linear([0.5, 64.0, 2.5]),
                            yaw: 60.0,
                            pitch: f32::NAN,
                            on_ground: false,
                        }),
                    )
                    .unwrap();
                    let mount_key = key_of(game, 8);
                    let mount_base = game.client.replica_store.view().base(mount_key).unwrap();
                    assert_eq!((mount_base.yaw, mount_base.pitch), (60.0, 5.0));
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(mount_key)
                        .unwrap()
                        .head_yaw = 60.0;
                    game.client
                        .replicas
                        .live_pose_mut(mount_key)
                        .unwrap()
                        .old_head_yaw = 60.0;
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (0.0, 25.0);
                    game.remote_set_passengers(lp, 8, vec![7, 9]);
                    assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (60.0, 5.0));
                    // `setOldRot` keeps a non-finite old pitch, so `absSnapRotationTo` keeps each rider's pitch.
                    game.client
                        .replicas
                        .live_pose_mut(mount_key)
                        .unwrap()
                        .old_pitch = f32::NAN;
                    lp.common.pl.pitch = 25.0;
                    game.remote_set_passengers(lp, 8, vec![7, 9]);
                    assert_eq!((lp.common.pl.yaw, lp.common.pl.pitch), (60.0, 25.0));
                    assert_eq!(game.client.rope_rot_old, (60.0, 25.0));
                    let rider_key = key_of(game, 9);
                    let rider = game.client.replicas.live_pose(rider_key).unwrap();
                    let rider_base = game.client.replica_store.view().base(rider_key).unwrap();
                    assert_eq!(
                        (
                            rider_base.yaw,
                            rider.old_yaw,
                            rider_base.pitch,
                            rider.old_pitch
                        ),
                        (60.0, 60.0, 5.0, 5.0)
                    );
                });
            });
        });
    }

    /// First boat boarding copies finite live boat yaw into local look once; repeats keep player look.
    #[test]
    #[ignore = "daily"]
    fn boarding_a_boat_faces_its_way_once() {
        mod_platform::testing::with_mods(Vec::new().into(), || {
            sunrise_client_gameplay::game::native_entity_refs::tests::with_client_game(|game| {
                game.with_here(|game, lp| {
                    let (client, _server) = sunrise_protocol::connection::Pipe::pair();
                    game.connect_local(lp, client, "BoatRider").unwrap();
                    game.handle_packet(lp, login(7)).unwrap();
                    game.spawn_entity(lp, 8, "minecraft:oak_boat", [0.5, 64.0, 2.5], [200.0; 3]);
                    let boat = key_of(game, 8);
                    // The headless client has no boat models, so seed the boat body itself.
                    lp.common.lv.bodies.boats.insert(
                        boat,
                        sunrise_gameplay_common::game::boats_common::Boat::new(
                            "oak".into(),
                            Vec3::new(0.5, 64.0, 2.5),
                            200.0,
                        ),
                    );
                    (lp.common.pl.yaw, lp.common.pl.pitch) = (40.0, 25.0);
                    game.remote_set_passengers(lp, 8, vec![7]);
                    // Yaw only, raw: the pitch is not the boat's.
                    assert_eq!(
                        (lp.common.pl.yaw, game.client.rope_rot_old.0),
                        (200.0, 200.0)
                    );
                    assert_eq!(lp.common.pl.pitch, 25.0);
                    lp.common.pl.yaw = 40.0;
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!(lp.common.pl.yaw, 40.0);
                    // A rider already on the boat through another vehicle keeps its yaw.
                    game.spawn_entity(lp, 9, "minecraft:zombie", [0.5, 65.0, 2.5], [0.0; 3]);
                    game.remote_set_passengers(lp, 8, vec![9]);
                    game.remote_set_passengers(lp, 9, vec![7]);
                    lp.common.pl.yaw = 40.0;
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!(lp.common.pl.yaw, 40.0);
                    // A chain longer than any fixed depth is still indirect.
                    for id in 100..=120 {
                        game.spawn_entity(lp, id, "minecraft:zombie", [0.5, 65.0, 2.5], [0.0; 3]);
                    }
                    for hop in 0..20 {
                        game.remote_set_passengers(lp, 101 + hop, vec![100 + hop]);
                    }
                    game.remote_set_passengers(lp, 8, vec![120]);
                    game.remote_set_passengers(lp, 100, vec![7]);
                    lp.common.pl.yaw = 40.0;
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!(lp.common.pl.yaw, 40.0);
                    game.unseat_local();
                    // A non-finite boat position sync cannot poison the live boat or first-boarding local yaw.
                    game.handle_packet(
                        lp,
                        play::Clientbound::EntityPositionSync(play::EntityPositionSync {
                            id: 8,
                            path: play::PositionPath::Linear([0.5, 64.0, 2.5]),
                            yaw: f32::NAN,
                            pitch: 0.0,
                            on_ground: true,
                        }),
                    )
                    .unwrap();
                    for _ in 0..3 {
                        game.tick_remote_entities(lp, true);
                    }
                    assert_eq!(lp.common.lv.bodies.boats.get(boat).unwrap().yaw, 200.0);
                    lp.common.lv.bodies.boats.get_mut(boat).unwrap().yaw = f32::NAN;
                    lp.common.pl.yaw = 40.0;
                    game.client.rope_rot_old.0 = 40.0;
                    game.remote_set_passengers(lp, 8, vec![7]);
                    assert_eq!((lp.common.pl.yaw, game.client.rope_rot_old.0), (40.0, 40.0));
                    game.unseat_local();
                });
            });
        });
    }

    #[test]
    #[ignore = "requires prepared resources and the vanilla mount-control reference"]
    fn steering_mount_control_matches_vanilla() {
        run_steering_mount_control_matches_vanilla();
    }

    pub(crate) fn run_steering_mount_control_matches_vanilla() {
        use crate::game::load_resources;
        use crate::settings::Settings;
        use sunrise_client_lib::audio::Audio;
        use sunrise_gameplay_common::game::{Options, Progress, execution_role::ExecutionRole};
        use sunrise_items::items::ItemStack;
        use sunrise_protocol::connection::Pipe;
        use sunrise_sim::motion::PlayerMotion;
        const MOUNT: i32 = 7;
        const OTHER: i32 = 8;
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let reference = std::env::var_os("SUNRISE_MOUNT_CONTROL_REFERENCE").unwrap();
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(reference).unwrap()).unwrap();
        assert_eq!(rows.len(), 32, "missing vanilla control cases");
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let mut game = sunrise_client_gameplay::game::ClientGame::new(
            &loaded.resources,
            loaded.client_res.unwrap(),
            loaded.pack,
            loaded.client_pack.unwrap(),
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
            sunrise_gameplay::game::server_side::integrated::serve,
            sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
            crate::game::session_verifier(),
            crate::game::profile_resolver,
        )
        .unwrap();
        let (client, _server) = Pipe::pair();
        game.with_here(|game, lp| {
            game.connect_local(lp, client, "SteeringTest").unwrap();
            game.client.remote.as_mut().unwrap().joined = true;
            game.handle_packet(lp, login(ME)).unwrap();
            let local = key_of(game, ME);
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::new(0.5, 300.0, 0.5)));
            let types = MobTypes::load(&root).unwrap();
            for row in &rows {
                let kind = row["kind"].as_str().unwrap();
                game.spawn_entity(lp, OTHER, "minecraft:chicken", [0.5, 300.0, 0.5], [0.0; 3]);
                game.spawn_entity(
                    lp,
                    MOUNT,
                    &format!("minecraft:{kind}"),
                    [0.5, 300.0, 0.5],
                    [0.0; 3],
                );
                let mount = key_of(game, MOUNT);
                let saddled = row["saddled"].as_bool().unwrap();
                if saddled {
                    lp.common
                        .lv
                        .bodies
                        .mobs
                        .get_mut(mount)
                        .unwrap()
                        .set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
                }
                let stick = if kind == "pig" {
                    "minecraft:carrot_on_a_stick"
                } else {
                    "minecraft:warped_fungus_on_a_stick"
                };
                let wrong = if kind == "pig" {
                    "minecraft:warped_fungus_on_a_stick"
                } else {
                    "minecraft:carrot_on_a_stick"
                };
                let hand = row["hand"].as_str().unwrap();
                lp.common.pl.inventory[lp.common.pl.selected] = match hand {
                    "main" => Some(ItemStack::new(stick, 1)),
                    "wrong" => Some(ItemStack::new(wrong, 1)),
                    _ => None,
                };
                lp.common.pl.offhand = (hand == "off").then(|| ItemStack::new(stick, 1));
                let held = match hand {
                    "main" | "off" => Some(stick),
                    "wrong" => Some(wrong),
                    _ => None,
                };
                game.client.endpoint_facts.get_mut(mount).unwrap().saddled = saddled;
                let fact = game.client.endpoint_facts.get_mut(local).unwrap();
                fact.holding_carrot_on_a_stick = held == Some("minecraft:carrot_on_a_stick");
                fact.holding_warped_fungus_on_a_stick =
                    held == Some("minecraft:warped_fungus_on_a_stick");
                let riders = if row["first"].as_bool().unwrap() {
                    vec![ME]
                } else {
                    vec![OTHER, ME]
                };
                game.remote_set_passengers(lp, MOUNT, riders);
                let controlled = row["controlled"].as_bool().unwrap();
                assert_eq!(game.driven_mount_key().is_some(), controlled, "{row}");
                let packets = game.remote_vehicle_packets(lp);
                let moves: Vec<_> = packets
                    .iter()
                    .filter(|p| matches!(p, S::MoveVehicle(_)))
                    .collect();
                assert_eq!(moves.len(), usize::from(controlled), "{row}");
                if let Some(S::MoveVehicle(p)) = moves.first() {
                    let at = position_of(game, mount);
                    assert_eq!(p.position, [at.x, at.y, at.z], "{row}");
                }
            }
            let _ = game;
            let settings = Settings::default();
            let loaded = load_resources(
                sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
                Vec::new(),
                None,
                &root,
                &settings,
                std::time::Instant::now(),
                false,
                ExecutionRole::IntegratedServer,
                &Progress::new(),
                &mut |_, _| unreachable!("no menu handoff"),
            )
            .unwrap();
            let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
            options.resources = root.clone();
            options.execution_role = ExecutionRole::IntegratedServer;
            let mut server = sunrise_gameplay::game::ServerGame::new(
                &loaded.resources,
                loaded.pack,
                options,
                settings.sim_settings(),
                None,
                crate::game::profile_resolver,
            )
            .unwrap();
            server.with_turn(|server, lp2| {
                server.hold_console_body(
                    lp2,
                    Box::new(PlayerMotion::new(server.motion, Vec3::new(0.5, 300.0, 0.5))),
                );
                for (index, row) in rows.iter().enumerate() {
                    let wire = 100 + index as u32;
                    let kind = row["kind"].as_str().unwrap();
                    let t = std::sync::Arc::new(types.types[&format!("minecraft:{kind}")].clone());
                    let mut m = Mob::new(t, 0.0);
                    if row["saddled"].as_bool().unwrap() {
                        m.set_saddle(Some(ItemStack::new("minecraft:saddle", 1)));
                    }
                    let stick = if kind == "pig" {
                        "minecraft:carrot_on_a_stick"
                    } else {
                        "minecraft:warped_fungus_on_a_stick"
                    };
                    let wrong = if kind == "pig" {
                        "minecraft:warped_fungus_on_a_stick"
                    } else {
                        "minecraft:carrot_on_a_stick"
                    };
                    let hand = row["hand"].as_str().unwrap();
                    lp2.common.pl.inventory[lp2.common.pl.selected] = match hand {
                        "main" => Some(ItemStack::new(stick, 1)),
                        "wrong" => Some(ItemStack::new(wrong, 1)),
                        _ => None,
                    };
                    lp2.common.pl.offhand = (hand == "off").then(|| ItemStack::new(stick, 1));
                    let base = EntityBase::new(
                        mod_api::EntityId::new(wire).unwrap(),
                        m.kind.type_key,
                        [0, 0, 0, wire as i32],
                        Vec3::new(0.5, 300.0, 0.5),
                        DEFAULT_MAX_AIR,
                    );
                    let key = server.admit_new_mob(lp2, base, ColdBase::new(), m);
                    server.start_riding(lp2, wire);
                    let controlled = row["controlled"].as_bool().unwrap();
                    // The server reads the same held-item requirement, then waits for
                    // this controlling client's MoveVehicle rather than traveling twice.
                    if row["first"].as_bool().unwrap() {
                        assert!(server.tick_mount_riding(lp2, Keys::default()));
                        lp2.common.lv.bodies.mobs.get_mut(key).unwrap().rider =
                            Some(equine::Rider {
                                steer: matches!(hand, "main" | "off"),
                                client: true,
                                ..Default::default()
                            });
                    } else {
                        lp2.common.lv.bodies.mobs.get_mut(key).unwrap().rider = None;
                    }
                    assert_eq!(
                        {
                            let mount = lp2.common.lv.bodies.mobs.get(key).unwrap();
                            mount.rider.is_some_and(|r| r.client) && equine::controlled(mount)
                        },
                        !row["server_simulates"].as_bool().unwrap(),
                        "{row}"
                    );
                    if controlled {
                        let mut server_mount = lp2.common.lv.bodies.mobs.get(key).unwrap().clone();
                        let mut base = lp2.common.lv.store.base(key).copied().unwrap();
                        let before = base.position();
                        let mut test_level = sunrise_sim::health::TestLevel::new(0);
                        *test_level.random() = lp2.common.lv.world.random.get().clone();
                        let mut events = Vec::new();
                        let mut synced = sunrise_sim::mobs::MobSyncedWork::lend(
                            &base,
                            lp2.common.lv.store.cold(key).unwrap(),
                            lp2.common.lv.store.body(key).unwrap(),
                        )
                        .unwrap();
                        server_mount.tick(
                            &mut base,
                            &mut synced,
                            &sunrise_gameplay::game::server_side::ServerAtRef {
                                g: &*server,
                                lp: &*lp2,
                            }
                            .mob_world_base(&[]),
                            &mut test_level.level(),
                            &mut events,
                        );
                        assert_eq!(base.position(), before, "server traveled twice: {row}");
                    }
                }
            })
        })
    }

    /// A mob of the prepared resources' type `kind` (None without them).
    #[cfg(test)]
    fn mob(kind: &str) -> Option<Mob> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/sunrise-client")
            .join(sunrise_core::VANILLA_VERSION);
        let types = MobTypes::load(&root).ok()?;
        let t = std::sync::Arc::new(types.types.get(kind)?.clone());
        Some(Mob::new(t, 0.0))
    }

    /// #2920: the client reports where it moved the mount, and a released
    /// jump with the bar's percentage (`sendRidingJump`).
    #[test]
    fn the_rider_sends_its_mounts_moves_and_jumps() {
        let Some(m) = mob("minecraft:horse") else {
            return;
        };
        let mut base = EntityBase::new(
            mod_api::EntityId::new(7).unwrap(),
            m.kind.type_key,
            [0, 0, 0, 7],
            Vec3::new(1.5, 64.0, -2.5),
            DEFAULT_MAX_AIR,
        );
        (base.yaw, base.pitch) = (90.0, 10.0);
        base.flags.set(BaseFlags::ON_GROUND, true);
        match mount_move(&base) {
            S::MoveVehicle(p) => {
                assert_eq!(p.position, [1.5, 64.0, -2.5]);
                assert_eq!((p.yaw, p.pitch, p.on_ground), (90.0, 10.0, true));
            }
            other => panic!("{other:?}"),
        }
        match riding_jump(42, 0.75) {
            S::PlayerCommand(p) => assert_eq!((p.id, p.action, p.data), (42, 3, 75)),
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(feature = "client")]
#[cfg(test)]
mod plugin_seat_tests {
    use super::{key_of, login};

    #[test]
    #[ignore = "daily"]
    fn local_rider_uses_attachments_and_follows_a_moving_seat_chain() {
        use sunrise_core::geometry::Vec3;
        use sunrise_sim::{motion::PlayerMotion, store::occupant::ClientOccupant};
        use {
            crate::game::load_resources, crate::settings::Settings,
            sunrise_client_lib::audio::Audio, sunrise_gameplay_common::game::Options,
            sunrise_gameplay_common::game::Progress,
        };
        const STAND: i32 = 42;
        const RIDDEN: i32 = 43;
        const LOCAL: i32 = 50;
        let root = std::path::PathBuf::from(std::env::var_os("SUNRISE_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            sunrise_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role =
            sunrise_gameplay_common::game::execution_role::ExecutionRole::Client;
        let mut game = sunrise_client_gameplay::game::ClientGame::new(
            &loaded.resources,
            loaded.client_res.unwrap(),
            loaded.pack,
            loaded.client_pack.unwrap(),
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&sunrise_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
            sunrise_gameplay::game::server_side::integrated::serve,
            sunrise_gameplay::game::server_side::integrated::run_component_harness_on_server,
            crate::game::session_verifier(),
            crate::game::profile_resolver,
        )
        .unwrap();
        let (client, _server) = sunrise_protocol::connection::Pipe::pair();
        game.with_here(|game, lp| {
            game.connect_local(lp, client, "SeatChain").unwrap();
            game.handle_packet(lp, login(LOCAL)).unwrap();
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            assert!(game.spawn_remote_object(
                lp,
                STAND,
                "minecraft:armor_stand",
                [2.0, 64.0, 3.0],
                [0.0; 3],
                0
            ));
            let stand = key_of(game, STAND);
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand)
                .unwrap()
                .marker = true;
            game.remote_set_passengers(lp, STAND, vec![LOCAL]);
            game.tick_remote_level(lp).unwrap();
            assert!(game.remote_riding());
            let close = |actual: f64, expected: f64| {
                assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}")
            };
            // EntityAttachments: zero-height marker minus Avatar's 0.6 attachment.
            close(lp.common.pl.player.as_ref().unwrap().position.y, 63.4);
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand)
                .unwrap()
                .marker = false;
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand)
                .unwrap()
                .small = true;
            game.tick_remote_level(lp).unwrap();
            close(lp.common.pl.player.as_ref().unwrap().position.y, 64.3875);
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand)
                .unwrap()
                .small = false;
            game.tick_remote_level(lp).unwrap();
            close(lp.common.pl.player.as_ref().unwrap().position.y, 65.375);
            game.spawn_entity(lp, RIDDEN, "minecraft:player", [5.0, 70.0, 6.0], [0.0; 3]);
            let ridden = key_of(game, RIDDEN);
            lp.common
                .lv
                .bodies
                .armor_stands
                .get_mut(stand)
                .unwrap()
                .marker = true;
            game.remote_set_passengers(lp, RIDDEN, vec![STAND]);
            game.remote_set_passengers(lp, STAND, vec![LOCAL]);
            for at in [Vec3::new(5.0, 70.0, 6.0), Vec3::new(12.0, 72.0, -4.0)] {
                let mut edit = game.client.replica_store.edit();
                edit.set_position(ClientOccupant(ridden), at);
                edit.commit();
                // No manual position_riders call: local ride must resolve the chain itself.
                game.tick_remote_level(lp).unwrap();
                let p = lp.common.pl.player.as_ref().unwrap().position;
                close(p.x, at.x);
                close(p.z, at.z);
                close(p.y, at.y + 1.2);
            }
            // Direct riding and a scaled avatar share the same attachment calculation.
            game.remote_set_passengers(lp, RIDDEN, vec![LOCAL]);
            lp.common
                .lv
                .bodies
                .mobs
                .get_mut(ridden)
                .unwrap()
                .extra
                .model_scale = 1.5;
            game.tick_remote_level(lp).unwrap();
            close(lp.common.pl.player.as_ref().unwrap().position.y, 74.1);
            game.handle_packet(
                lp,
                sunrise_protocol::packets::play::Clientbound::RemoveEntities(
                    sunrise_protocol::packets::play::RemoveEntities {
                        ids: vec![STAND, RIDDEN],
                    },
                ),
            )
            .unwrap();
            game.tick_remote_level(lp).unwrap();
            assert!(!game.remote_riding());
            assert_eq!(game.local_vehicle(), None);
        });
    }
}
