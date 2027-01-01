//! Starling's tests of startup_menu.rs, out of Sunrise's file (tools/starling/move_out.py).
#![allow(clippy::wildcard_imports)]

#[allow(unused_imports)]
use super::*;
use crate::game::resource_loader::LoaderFailure;

/// A `Loading` reading `receiver`, with nothing open: no window, renderer, sound, or world to
/// serve (Sunrise's own helper left with its loading tests; these are Starling's).
fn loading(receiver: std::sync::mpsc::Receiver<LoaderMsg>) -> Loading {
    Loading {
        serve_integrated: |_, _, _, _, _, _, _, _, _| {
            unreachable!("a loading test serves no world")
        },
        run_component_harness: |_, _, _, _, _, _| unreachable!("a loading test runs no harness"),
        session_verifier: std::sync::Arc::new(|_: &str, _: &str, _: Option<std::net::IpAddr>| {
            Err(sunrise_sim::lan::SessionVerifyError::Unavailable)
        }),
        profile_resolver: || unreachable!("a loading test looks up no profile"),
        window: None,
        renderer: None,
        boot_renderer: None,
        world_renderer: None,
        pick_hdr: Default::default(),
        max_atlas_size: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(
            sunrise_client::hud::MAX_ATLAS_SIZE,
        )),
        boot: sunrise_client::hud::HudAtlas::boot(),
        gui: None,
        settings: Default::default(),
        fullscreen: sunrise_client::window::FullscreenState::new(false),
        video_modes: Default::default(),
        options: None,
        vanilla_root: std::path::PathBuf::new(),
        pack_error: None,
        started: std::time::Instant::now(),
        panorama_rotation: Default::default(),
        progress: Progress::new(),
        bar: Default::default(),
        receiver,
        loaded: None,
        delivered: false,
        handle: None,
        shown: false,
        ui_at: None,
        title_drawn: false,
        menu: StartupMenu::default(),
        error: None,
        failure: None,
        setup: Default::default(),
        touch_pointer: Default::default(),
        imports: Default::default(),
        audio: None,
        sound_registry: None,
        suspended: false,
    }
}

#[test]
fn retry_after_a_delivered_failure_reads_the_new_loader_result() {
    let (sender, receiver) = std::sync::mpsc::channel();
    sender
        .send(LoaderMsg::Done(Err(LoaderFailure::Other(
            "first failure".into(),
        ))))
        .unwrap();
    drop(sender);
    let mut loading = loading(receiver);
    loading.poll_menu_resources().unwrap();
    assert!(loading.loaded.take().unwrap().is_err());
    loading.failure = Some("first failure".into());
    let scratch = std::env::temp_dir().join(format!(
        "starling-retry-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    loading.vanilla_root = scratch.clone();
    loading.options =
        Options::parse(["--resources".to_owned(), scratch.display().to_string()].into_iter())
            .unwrap();
    loading.retry().unwrap();
    loading.handle.take().unwrap().join().unwrap();
    loading.poll_menu_resources().unwrap();
    assert!(
        matches!(loading.loaded, Some(Err(_))),
        "the replacement loader's result must be delivered even if the first attempt failed"
    );
}

#[test]
fn a_new_loader_is_read_after_a_failed_generation() {
    // No game files yet: the first generation fails, and the setup shows.
    let (sender, receiver) = std::sync::mpsc::channel();
    sender
        .send(LoaderMsg::Done(Err(LoaderFailure::Other(
            "no game files".into(),
        ))))
        .unwrap();
    let mut loading = loading(receiver);
    loading.poll_menu_resources().unwrap();
    assert!(
        matches!(loading.loaded.take(), Some(Err(LoaderFailure::Other(e))) if e == "no game files")
    );
    // Prepared: a loader of its own, whose result has to arrive (Loading::retry).
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        sender
            .send(LoaderMsg::Done(Err(LoaderFailure::Other(
                "second generation".into(),
            ))))
            .unwrap();
    });
    worker.join().unwrap();
    loading.follow_loader(receiver, std::thread::spawn(|| {}));
    loading.poll_menu_resources().unwrap();
    assert!(
        matches!(loading.loaded.take(), Some(Err(LoaderFailure::Other(e))) if e == "second generation")
    );
}
