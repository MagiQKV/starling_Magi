#[cfg(test)]
use mod_api::ClientHost;
use sunrise_client::level_loading::Reason;
use sunrise_client_gameplay::game::client_side::remote_client::session_state::RemoteDimensionEntry;
use sunrise_core::geometry::Vec3;
use sunrise_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound as C, SpawnInfo},
};
use sunrise_sim::motion::PlayerMotion;
use {
    crate::game::server_side::native_entity_refs::tests::with_client_game,
    sunrise_gameplay_common::game::native_lifecycle_common::NativeLifecycle,
};

#[test]
#[ignore = "run by tools/test_camera_parity.py"]
fn a_named_mob_the_server_camera_is_attached_to_shows_no_name_tag() {
    run_a_named_mob_the_server_camera_is_attached_to_shows_no_name_tag();
}

#[test]
#[ignore = "daily"]
fn client_camera_entity_returns_to_player_after_removal() {
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let camera = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                          lp: &sunrise_client_gameplay::game::ClientTurn| {
                (&sunrise_client_gameplay::game::client_side::ClientAtRef { g: game, lp }
                    as &dyn ClientHost)
                    .camera_entity()
            };
            assert!(camera(game, lp).is_none(), "the fixture has no player");
            game.native_lifecycle = NativeLifecycle::default();
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "CameraReadTest").unwrap();
            let mut spawn = SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 0,
                game_type: 3,
                previous_game_type: None,
                debug: false,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(lp, &spawn, RemoteDimensionEntry::Login, Reason::Other);
            let remote = game.client.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            assert!(camera(game, lp).is_none(), "a level alone has no player");
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            let local = camera(game, lp).unwrap();
            assert_eq!(
                local.id().get(),
                7,
                "use the remote identity, not PlayerMotion's default"
            );
            assert_eq!(
                local.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([0.0; 3])
            );

            let creeper = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:creeper")
                .unwrap();
            game.handle_packet(
                lp,
                C::AddEntity(play::AddEntity {
                    id: 31,
                    uuid: 9,
                    kind: creeper,
                    position: [10.0, 64.0, 12.0],
                    velocity: [0.0; 3],
                    pitch: 0,
                    yaw: 0,
                    head_yaw: 0,
                    data: 0,
                }),
            )
            .unwrap();
            game.remote_set_camera(lp, 31);
            assert!(!game.controls_camera());
            assert!(game.hides_as_camera(lp, 31));
            assert!(game.client.spectated_post_effect.is_some());
            let attached = camera(game, lp).unwrap();
            game.handle_packet(
                lp,
                C::RemoveEntities(play::RemoveEntities { ids: vec![99] }),
            )
            .unwrap();
            assert_eq!(camera(game, lp), Some(attached));
            assert_eq!(attached.id().get(), 31);
            assert_eq!(
                attached.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([10.0, 64.0, 12.0])
            );
            game.handle_packet(lp, C::SetCamera(play::SetCamera { camera_id: 99 }))
                .unwrap();
            assert_eq!(
                camera(game, lp),
                Some(attached),
                "unknown packet targets are ignored"
            );
            game.handle_packet(
                lp,
                C::RemoveEntities(play::RemoveEntities { ids: vec![31] }),
            )
            .unwrap();
            // Vanilla 26.3 retains the removed camera entity and post effect until SetCamera replaces it.
            assert_eq!(camera(game, lp), Some(attached));
            assert_eq!(
                attached.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None,
                "removed camera entity is no longer in the level"
            );
            assert!(
                !game.controls_camera(),
                "movement stays paused while camera remains detached"
            );
            assert!(!game.hides_as_camera(lp, 31));
            assert!(game.client.spectated_post_effect.is_some());
            game.handle_packet(lp, C::SetCamera(play::SetCamera { camera_id: 7 }))
                .unwrap();
            assert_eq!(camera(game, lp), Some(local));
            assert!(
                game.controls_camera(),
                "movement input and position packets are enabled after SetCamera restores player"
            );
            assert!(game.client.spectated_post_effect.is_none());

            game.client.title.0 =
                Some(game.new_title(std::env::current_dir().unwrap_or_default().join("saves")));
            assert!(
                camera(game, lp).is_none(),
                "the title screen has no camera entity"
            );
            game.client.title.0 = None;
            assert_eq!(camera(game, lp), Some(local));

            spawn.dimension = "test:other_overworld".into();
            game.handle_packet(lp, C::Respawn(play::Respawn { spawn, keep: 0 }))
                .unwrap();
            assert!(
                camera(game, lp).is_none(),
                "replacement waits for its new player"
            );
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            let fresh = camera(game, lp).unwrap();
            assert_eq!(fresh.id(), local.id());
            assert_ne!(fresh.epoch(), local.epoch());
            assert_eq!(
                local.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None,
                "old level handles stay stale"
            );
            assert_eq!(
                fresh.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                Some([0.0; 3])
            );
            game.client_logging_out(lp);
            assert!(camera(game, lp).is_none());
            assert_eq!(
                fresh.position(&sunrise_client_gameplay::game::client_side::ClientAtRef {
                    g: game,
                    lp: &*lp
                }),
                None
            );
        });
    });
}

pub(crate) fn run_a_named_mob_the_server_camera_is_attached_to_shows_no_name_tag() {
    let path = std::env::var("SUNRISE_NAME_TAG_CAMERA_WITNESS")
        .expect("run through tools/test_camera_parity.py, which records the witness");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| {
        panic!(
            "failed to read SUNRISE_NAME_TAG_CAMERA_WITNESS={path} (run through tools/test_camera_parity.py): {err}"
        )
    });
    let witness: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let shown = |camera_is_entity: bool| {
        witness["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["camera_is_entity"] == camera_is_entity)
            .unwrap()["name"]
            .as_bool()
            .unwrap()
    };
    with_client_game(|game| {
        game.with_here(|game, lp| {
            game.native_lifecycle = NativeLifecycle::default();
            let (client, _server) = Pipe::pair();
            game.connect_local(lp, client, "NameCameraTest").unwrap();
            let spawn = SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 0,
                game_type: 3,
                previous_game_type: None,
                debug: false,
                flat: true,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            };
            game.enter_remote_dimension(lp, &spawn, RemoteDimensionEntry::Login, Reason::Other);
            let remote = game.client.remote.as_mut().unwrap();
            remote.logged_in = true;
            remote.entity_id = 7;
            lp.common
                .pl
                .player
                .set_live(PlayerMotion::new(game.motion, Vec3::ZERO));
            let creeper = game
                .client
                .remote
                .as_ref()
                .unwrap()
                .builtin
                .get("minecraft:entity_type")
                .unwrap()
                .id("minecraft:creeper")
                .unwrap();
            for (id, x, name) in [(31, 10.0, "Attached"), (32, 12.0, "Other")] {
                game.handle_packet(
                    lp,
                    C::AddEntity(play::AddEntity {
                        id,
                        uuid: id as u128,
                        kind: creeper,
                        position: [x, 64.0, 12.0],
                        velocity: [0.0; 3],
                        pitch: 0,
                        yaw: 0,
                        head_yaw: 0,
                        data: 0,
                    }),
                )
                .unwrap();
                let key = lp
                    .common
                    .lv
                    .store
                    .by_id(mod_api::EntityId::new(id as u32).unwrap())
                    .unwrap()
                    .entity_key()
                    .unwrap();
                let store = &game.client.replica_store;
                let mut work = sunrise_sim::mobs::MobSyncedWork::lend(
                    store.base(key).unwrap(),
                    store.cold(key).unwrap(),
                    store.body(key).unwrap(),
                )
                .unwrap();
                work.set_custom_name(Some(sunrise_sim::store::synced::types::SlotComponent(
                    sunrise_protocol::text::literal(name),
                )));
                work.set_name_visible(true);
                let base = *game.client.replica_store.base(key).unwrap();
                let mut edit = game.client.replica_store.edit();
                let mut synced = edit
                    .synced(sunrise_sim::store::occupant::ClientOccupant(key))
                    .unwrap();
                work.write_back(
                    lp.common.lv.bodies.mobs.get(key).unwrap(),
                    &base,
                    &mut synced,
                );
            }
            let eye = glam::DVec3::new(11.0, 65.0, 10.0);
            let mut expected = Vec::new();
            if shown(true) {
                expected.push("Attached".to_owned());
            }
            if shown(false) {
                expected.push("Other".to_owned());
            }
            expected.sort();
            let tags = |game: &sunrise_client_gameplay::game::ClientGame<'_>,
                        lp: &mut sunrise_client_gameplay::game::ClientTurn| {
                let mut names = game.shown_name_tags(lp, eye);
                names.sort();
                names
            };
            assert_eq!(
                tags(game, lp),
                vec!["Attached".to_owned(), "Other".to_owned()]
            );
            game.remote_set_camera(lp, 31);
            assert!(
                game.hides_as_camera(lp, 31),
                "first person from the creeper"
            );
            assert_eq!(tags(game, lp), expected);
        });
    });
}
