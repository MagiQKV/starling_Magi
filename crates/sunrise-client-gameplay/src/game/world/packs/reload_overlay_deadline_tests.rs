//! Reload overlay deadline and fade-in gates through the window pack pump.
use super::{OVERLAY_FADE_IN_DEADLINE, OVERLAY_HOLD, ReloadKind};
use crate::game::ClientGame;
use crate::game::native_entity_refs::tests::with_client_game;
use std::time::{Duration, Instant};
use sunrise_client::level_loading::{OVERLAY_FADE_IN, OverlayFade};
use sunrise_client::server_packs::{Prompt, action};

const SERVER_PACK: u128 = 7;

/// The first frame of the fade-in: 15% background, no logo, a full bar.
const FIRST_FADE_IN_FRAME: OverlayFade = OverlayFade {
    background: 39,
    logo: 0.0,
    bar: Some(1.0),
};

/// Waits for the reload's worker, so only the overlay's gate can hold it.
fn wait_for_worker(game: &ClientGame<'_>) {
    let started = Instant::now();
    while !game
        .client
        .pack_reload
        .0
        .as_ref()
        .and_then(|reload| reload.handle.as_ref())
        .is_some_and(|handle| handle.is_finished())
    {
        assert!(
            started.elapsed().as_secs() < 300,
            "the worker never finished"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Moves the reload's worker start `ago` into the past.
fn started_ago(game: &mut ClientGame<'_>, ago: Duration) {
    game.client.pack_reload.0.as_mut().unwrap().started = Instant::now() - ago;
}

fn reload_kind(game: &ClientGame<'_>) -> Option<ReloadKind> {
    game.client
        .pack_reload
        .0
        .as_ref()
        .map(|reload| reload.kind())
}

/// Checks that a late first frame starts at fade-in and clamps fade-out past it.
fn assert_late_first_frame_fades_in(game: &mut ClientGame<'_>) {
    let overlay = game.client.reload_overlay.as_ref().unwrap();
    assert_eq!(overlay.fade_in, None, "no frame was drawn");
    assert!(overlay.fade_out.is_some(), "the reload was applied");
    let (_, fade) = game.reload_overlay_frame().unwrap();
    assert_eq!(fade, FIRST_FADE_IN_FRAME);
    let overlay = game.client.reload_overlay.as_ref().unwrap();
    assert_eq!(
        overlay.fade_out_at(),
        Some(overlay.fade_in.unwrap() + OVERLAY_FADE_IN)
    );
}

#[test]
#[ignore = "daily"]
fn a_players_reload_with_no_frames_applies_at_the_deadline_and_still_fades_in() {
    assert_eq!(OVERLAY_FADE_IN_DEADLINE, Duration::from_secs(1));
    with_client_game(|game| {
        game.with_here(|game, lp| {
            game.spawn_pack_reload(lp, ReloadKind::Selection).unwrap();
            wait_for_worker(game);
            started_ago(game, Duration::from_millis(800));
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                Some(ReloadKind::Selection),
                "waits for a frame"
            );
            started_ago(game, Duration::from_secs(1));
            game.tick_server_packs(lp);
            assert_eq!(reload_kind(game), None, "applied at the deadline");
            assert_late_first_frame_fades_in(game);

            // Pre-deadline first extraction holds for fade-in, then applies without waiting a second.
            game.client.reload_overlay = None;
            game.spawn_pack_reload(lp, ReloadKind::Selection).unwrap();
            wait_for_worker(game);
            started_ago(game, Duration::from_millis(200));
            let (_, fade) = game.reload_overlay_frame().unwrap();
            assert_eq!(fade, FIRST_FADE_IN_FRAME);
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                Some(ReloadKind::Selection),
                "holds while fade-in is in progress"
            );
            game.client.reload_overlay.as_mut().unwrap().fade_in =
                Some(Instant::now() - OVERLAY_FADE_IN);
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                None,
                "applies once fade-in finishes before the deadline"
            );
        });
    });
}

#[test]
#[ignore = "daily"]
fn a_players_stalled_reload_releases_the_servers_pack_which_replies_before_a_frame() {
    let dir = tempfile::tempdir().unwrap();
    let zip_path = dir.path().join("server.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(
        &mut zip,
        br#"{"pack": {"description": "server", "pack_format": 97, "min_format": [97, 0], "max_format": [97, 1]}}"#,
    )
    .unwrap();
    zip.finish().unwrap();
    with_client_game(|game| {
        game.with_here(|game, lp| {
            let packs = &mut game.client.server_packs.0.packs;
            packs.connect(Prompt::Allowed);
            packs.record_feedback();
            game.spawn_pack_reload(lp, ReloadKind::Selection).unwrap();
            game.client
                .server_packs
                .0
                .packs
                .push_local(SERVER_PACK, zip_path.clone());
            wait_for_worker(game);

            started_ago(game, OVERLAY_FADE_IN_DEADLINE - Duration::from_millis(200));
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                Some(ReloadKind::Selection),
                "waits for a frame"
            );
            assert!(
                game.client.server_packs.0.active.is_empty(),
                "the server's pack waits"
            );

            started_ago(game, OVERLAY_FADE_IN_DEADLINE);
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                Some(ReloadKind::Server),
                "the player's reload applied and the server's started in the same pump"
            );
            assert_eq!(game.client.server_packs.0.active.len(), 1);

            wait_for_worker(game);
            started_ago(game, OVERLAY_HOLD - Duration::from_millis(200));
            game.tick_server_packs(lp);
            assert_eq!(
                reload_kind(game),
                Some(ReloadKind::Server),
                "sunrise's worker-relative gate holds"
            );
            started_ago(game, OVERLAY_HOLD);
            game.tick_server_packs(lp);
            assert_eq!(reload_kind(game), None);
            assert_eq!(
                game.client.server_packs.0.packs.take_recorded_feedback(),
                [
                    (SERVER_PACK, action::ACCEPTED),
                    (SERVER_PACK, action::SUCCESSFULLY_LOADED)
                ]
            );
            assert_late_first_frame_fades_in(game);
        });
    });
}
