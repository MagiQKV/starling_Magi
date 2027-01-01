//! The camera read after leaving a world (#6731): no level, no camera.
use super::native_entity_refs::tests::{run_fresh_cases, with_client_game};
use glam::Mat4;
use sunrise_gameplay_common::game::SideGame as _;
use sunrise_protocol::packets::play::{self, Clientbound as C};

fn camera() -> mod_api::Camera {
    mod_api::Camera {
        position: [100.0, 64.0, 100.0],
        eye_height: 1.62,
        partial_tick: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        roll: 0.0,
        fov_degrees: 70.0,
        near: 0.05,
        far: 128.0,
        view: Mat4::IDENTITY.to_cols_array(),
        projection: Mat4::IDENTITY.to_cols_array(),
        dimension: "minecraft:overworld".into(),
    }
}

fn spawn() -> play::SpawnInfo {
    play::SpawnInfo {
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
    }
}

/// Log in to a local pipe and take a position, so the game has a level and a player. The
/// returned end of the pipe keeps the connection open.
fn log_in(
    game: &mut crate::game::ClientGame<'_>,
    lp: &mut crate::game::ClientTurn,
) -> sunrise_protocol::connection::Pipe {
    let (pipe, server) = sunrise_protocol::connection::Pipe::pair();
    game.connect_local(lp, pipe, "Steve").unwrap();
    game.handle_packet(
        lp,
        C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn(),
            online_mode: false,
            enforces_secure_chat: false,
        }),
    )
    .unwrap();
    game.handle_packet(
        lp,
        C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [0.5, 65.0, 0.5],
            delta: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            relatives: 0,
        }),
    )
    .unwrap();
    assert!(lp.common.pl.player.is_some(), "in a world");
    server
}

/// A populated camera, then the server left: the camera reads `None`, and stays `None` through
/// the title frame that follows (it extracts no camera), until the next world's first frame.
#[test]
#[ignore = "daily"]
fn leaving_a_server_leaves_no_camera_behind() {
    if run_fresh_cases(
        "game::client_side::camera_read_tests::leaving_a_server_leaves_no_camera_behind",
        "SUNRISE_CAMERA_READ_LEAVE_CHILD",
        &["game"],
    ) {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let _server = log_in(game, lp);
            game.client.native_camera_frame = Some(camera());
            assert_eq!(
                game.camera(lp).map(|c| c.position),
                Some([100.0, 64.0, 100.0])
            );

            game.leave_server(lp, None).unwrap();
            assert!(lp.common.pl.player.is_none(), "out of the world");
            assert!(game.camera(lp).is_none());
            assert!(
                game.client.native_camera_frame.is_none(),
                "the snapshot went too"
            );
        });
    });
}

/// With no level, a snapshot left from any path still reads `None`.
#[test]
#[ignore = "daily"]
fn no_level_reads_no_camera() {
    if run_fresh_cases(
        "game::client_side::camera_read_tests::no_level_reads_no_camera",
        "SUNRISE_CAMERA_READ_NO_LEVEL_CHILD",
        &["game"],
    ) {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            lp.common.pl.player.clear();
            game.client.native_camera_frame = Some(camera());
            assert!(game.camera(lp).is_none());
        });
    });
}

const FRESH: &str = "SUNRISE_CAMERA_READ_FRESH_CASE";

/// #7335: a frame drawn with no level after teardown exposes no camera through the host. A
/// renderer draws it, as the window does; the frame returns before camera extraction, and
/// `ClientViewClientHost::camera` (the `ClientHost` read) is `None`.
#[test]
#[ignore = "daily"]
fn a_frame_drawn_without_a_level_after_teardown_shows_no_camera() {
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases_with_env(
        "game::client_side::camera_read_tests::a_frame_drawn_without_a_level_after_teardown_shows_no_camera",
        FRESH,
        &["frame"],
        1,
        &[("WGPU_BACKEND", "vulkan")],
    ) {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let (_event_loop, window) = super::native_entity_refs::tests::test_window([854, 480]);
            game.common.options.offscreen = true;
            game.client.settings.sunrise.api = sunrise_client::graphics::GraphicsApi::Vulkan;
            let renderer = game.new_renderer(window.clone()).unwrap();
            game.set_renderer(renderer);
            game.client.window.0 = Some(window.clone());
            let _server = log_in(game, lp);
            game.client.native_camera_frame = Some(camera());
            assert!(
                mod_api::prelude::ClientViewClientHost::camera(&game.at_ref(lp)).is_some(),
                "in a world"
            );

            game.leave_server(lp, None).unwrap();
            assert!(lp.common.pl.player.is_none(), "out of the world");
            game.render(lp).unwrap();
            assert!(
                mod_api::prelude::ClientViewClientHost::camera(&game.at_ref(lp)).is_none(),
                "the frame drawn without a level shows no camera"
            );
            assert!(game.client.native_camera_frame.is_none());
        });
    });
}

/// #7335: leaving a local world (`finish_close_world`) clears the camera snapshot itself, apart
/// from the read's guard: the snapshot, not only `camera()`, is gone.
#[test]
#[ignore = "daily"]
fn closing_a_local_world_clears_the_camera_snapshot() {
    if sunrise_gameplay_common::game::test_fixtures::run_fresh_cases(
        "game::client_side::camera_read_tests::closing_a_local_world_clears_the_camera_snapshot",
        FRESH,
        &["local"],
    ) {
        return;
    }
    with_client_game(|game| {
        game.with_here(|game, lp| {
            assert!(game.client.remote.is_none(), "a local game");
            game.client.native_camera_frame = Some(camera());
            game.finish_close_world(lp).unwrap();
            assert!(lp.common.pl.player.is_none(), "out of the world");
            assert!(
                game.client.native_camera_frame.is_none(),
                "the local close cleared the snapshot"
            );
        });
    });
}
