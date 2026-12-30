// Adapted from Horizon Android 0.7.8 (tag v0.7.8, crates/sunrise-client/src/android_main.rs and
// android/), written by Vasysik and the Horizon Android contributors (MIT). Copyright (c) 2026
// Ludovic Marie and the Horizon contributors. See THIRD_PARTY_NOTICES.md and LICENSE.
//! Horizon Android's launcher, drawn by the game's renderer before the game starts: Play with its
//! instances, the mods, packs and shaders catalogs, what is installed (with the file manager), the
//! settings and the wardrobe. The files are Horizon Android's own, with their paths pointed here:
//! `crate::` is this module, `sunrise_client::` is [`client`], the game's library under the names
//! Horizon Android knew it by.
//!
//! A process runs the launcher or the game, never both: winit's event loop is made once a process
//! (`android::main`). Play keeps the chosen instance in `android-launcher.json` and starts the app
//! again into the game ([`play`]); the Launcher button of the title screen and the pause menu
//! starts it again into the launcher ([`back_to_launcher`]). An instance can open directly, which
//! skips the launcher until the player turns that off there.
#![allow(dead_code, clippy::all)]

pub mod catalog;
pub mod device_preferences;
pub mod display;
pub mod document_bridge;
pub mod document_store;
pub mod documents;
pub mod gallery;
pub mod launcher;
pub mod native_ime;
pub mod notices;
pub mod platform;
pub mod search_queue;
pub mod shader_catalog;
// Sunrise's desktop launcher's catalog search, downloads and skins, as Horizon Android shared them
// (launcher/src at v0.7.8).
pub mod browser;
pub mod port_net;
pub mod proxy;
pub mod skins;
// Starling's accounts under the names Sunrise's launcher gave them (account.rs).
pub mod account;
pub mod content_files;
// The wardrobe's choice for Starling's game (own_skin).
pub mod appearance;
// The account's head on the header and the account pages (Horizon Android's game had it).
pub mod skin_head;
/// Horizon Android's documents provider told the launcher when the Files app changed a file;
/// Starling's (GameFolderProvider) is the system's, which tells it nothing.
pub mod document_provider {
    pub fn take_changes() -> bool {
        false
    }
}
// The game's own, which Horizon Android's had beside these.

/// Starling's diagnostics, the ZIP players attach to their reports (`crate::diagnostics`, as the
/// game's Diagnostics exports it): kept in the app's private files, where Horizon Android named
/// the launcher's folder.
pub mod diagnostics {
    pub use crate::diagnostics::{heartbeat, record_error, redact};
    use std::path::{Path, PathBuf};
    fn private() -> PathBuf {
        sunrise_client::logging::private_home()
    }
    pub fn previous_unclean(_home: &Path) -> bool {
        crate::diagnostics::previous_unclean(&private())
    }
    pub fn summary(_home: &Path) -> String {
        crate::diagnostics::summary(&private())
    }
    /// The chosen instance's logs and crash reports with the app's diagnostics, in one ZIP.
    pub fn export(home: &Path) -> Result<PathBuf, String> {
        let player = super::catalog::Config::load(home).game_home(home);
        crate::diagnostics::export_from(&private(), &player)
    }
}
/// The game's performance recording, which the game starts (Play turns it on for its run).
pub mod performance {
    pub use crate::performance::stop;
    pub fn export(_home: &std::path::Path) -> Result<(), String> {
        crate::performance::export(&sunrise_client::logging::private_home())
    }
}
// What its launcher drew with from Horizon Android's game, over Starling's boot renderer.
pub mod game;

/// The game's library as Horizon Android 0.7.8 named it. Starling has the same code under other
/// names: Horizon Android's touch controls, their editor, its theme and its keyboard came over as
/// `android_controls`, `android_control_ui`, `android_control_theme` and
/// `android_control_keyboard`.
pub mod client {
    pub use super::{content_files, skin_head};
    pub use sunrise_client::android_control_keyboard as osk;
    pub use sunrise_client::android_control_theme as ui_theme;
    pub use sunrise_client::android_control_ui as touch_ui;
    pub use sunrise_client::android_controls as touch;
    pub use sunrise_client::*;
    pub use sunrise_client_render::android_gamepad;

    /// Horizon Android's input runtime, over Starling's: the controllers come through the input
    /// hook (`android::pad_state`), not winit's device events.
    pub mod android_runtime {
        use sunrise_client::gamepad::PadState;
        pub use sunrise_client_render::android_runtime::*;

        /// The active controller's state; Starling's input hook keeps it.
        pub fn gamepad_state() -> PadState {
            crate::android::pad_state()
                .map(|(_, state)| state)
                .unwrap_or_default()
        }
        /// The controller in use, for its motors.
        pub fn active_gamepad_id() -> Option<i32> {
            crate::android::pad_state().map(|(id, _)| id)
        }
        /// Starling's input hook takes a controller's events before winit.
        pub fn gamepad_event(_id: i32, _event: &winit::event::DeviceEvent) -> bool {
            false
        }
        pub fn retain_gamepads(_ids: &[i32]) {}
        pub fn clear_gamepads() {}
        // Horizon Android's engine knobs, which its launcher set in its own process. Starling's
        // game runs in another: the launcher writes these choices into the instance's options
        // (`Config::apply_experimental_to_game`), where the game reads them.
        pub fn configure_gpu(_batching: bool) {}
        pub fn set_experimental_leaf_culling(_enabled: bool) {}
        /// The launcher's start-up marker, as the game's (`graphics::RENDERER_MARKER`): written
        /// beside `android-launcher.json` before Vulkan opens and removed with the first frame
        /// presented (`Renderer::forget_start_marker`). Left behind, the driver died before that
        /// frame, and the next start opens with OpenGL ES (`Launcher::new`). Without it a driver
        /// that dies in the first submit closed the launcher at every start (PowerVR BXM-8-256 on
        /// a HONOR BRC-NX1, 29/11).
        pub mod graphics_startup {
            pub const MARKER: &str = "sunrise-launcher-renderer-pending";
            pub fn configure(_home: std::path::PathBuf) {}
            /// Whether the last start died before its first frame (the marker was still there).
            /// A start closed or killed before its first frame, not in a crash or an ANR, is not
            /// the driver's doing (`graphics::ended_without_crash`).
            pub fn recover(home: &std::path::Path) -> bool {
                let marker = home.join(MARKER);
                let written = std::fs::metadata(&marker).and_then(|m| m.modified()).ok();
                std::fs::remove_file(&marker).is_ok()
                    && !crate::ha_launcher::client::graphics::ended_without_crash(written)
            }
        }
    }

    /// Horizon Android installed the game's files itself. Starling's game does it on its setup
    /// screen (the official files from Mojang, then the preparing on the phone: `accounts`,
    /// `preparer`), so the launcher only asks whether that is done, and Play starts the game
    /// there when it is not.
    pub mod official_install {
        use std::path::Path;

        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum InstallStage {
            #[default]
            Metadata,
            Download,
            Extract,
            WorldData,
            Controls,
            Finalize,
        }
        impl InstallStage {
            pub const ALL: [Self; 6] = [
                Self::Metadata,
                Self::Download,
                Self::Extract,
                Self::WorldData,
                Self::Controls,
                Self::Finalize,
            ];
            pub fn label(self) -> &'static str {
                match self {
                    Self::Metadata => "Checking Minecraft version",
                    Self::Download => "Downloading game resources and sound",
                    Self::Extract => "Unpacking verified files",
                    Self::WorldData => "Preparing worlds and registries",
                    Self::Controls => "Downloading touch controls",
                    Self::Finalize => "Finishing installation",
                }
            }
        }
        #[derive(Clone, Copy, Debug, Default)]
        pub struct InstallProgress {
            pub stage: InstallStage,
            pub done: u64,
            pub total: u64,
        }
        /// Whether the game's prepared files are in place (their manifest, as the game checks).
        pub fn ready(_home: &Path) -> bool {
            sunrise_client::logging::private_home()
                .join("resources/sunrise-resources.json")
                .is_file()
        }
        pub fn cleanup_completed_downloads(_home: &Path) -> sunrise_client::Result<()> {
            Ok(())
        }
    }

    /// The game's mod list. Horizon Android's game carried mods of its own, which its Mods page
    /// listed beside the installed ones; Starling's has none.
    pub mod mod_list {
        pub use sunrise_client::mod_list::*;
        pub const ANDROID_BUNDLED: [(&str, &str, &str); 0] = [];
    }

    /// Horizon Android mended its own engine data's structure files; Starling's prepared files
    /// need nothing of the kind.
    pub mod android_resources {
        pub fn repair_structure_transforms(
            _engine: &std::path::Path,
            _resources: &std::path::Path,
        ) -> sunrise_client::Result<()> {
            Ok(())
        }
    }
}

/// Sunrise's launcher's account and catalog code asks the launcher for its version and folders.
pub mod backend {
    pub const VERSION: &str = env!("CARGO_PKG_VERSION");
    static HOME: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    pub fn initialize(home: std::path::PathBuf) {
        let _ = HOME.set(home);
    }
    pub fn game_home() -> std::path::PathBuf {
        data_dir()
    }
    pub fn game_mod_api_level() -> Option<u32> {
        None
    }
    pub fn data_dir() -> std::path::PathBuf {
        HOME.get()
            .cloned()
            .unwrap_or_else(sunrise_client::logging::private_home)
    }
}

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use winit::platform::android::activity::AndroidApp;

thread_local! {
    pub static APP: RefCell<Option<AndroidApp>> = const { RefCell::new(None) };
}

pub const PUBLIC_BUILD: bool = true;

pub fn configure_input_mode(mode: catalog::InputHost) {
    client::android_runtime::configure_input(mode);
}

/// Written by Play: the next start is the game's, in the instance `android-launcher.json` names.
const PLAY: &str = "launcher-play";
/// Written by the Launcher button: the next start is the launcher's, even for an instance that
/// opens directly.
const OPEN: &str = "launcher-open";

/// What this start of the app runs.
pub enum Start {
    /// The launcher, over the game folder.
    Launcher,
    /// The game, in this instance's folder.
    Game(PathBuf),
}

/// The start's choice, from the app's private files and the game folder `home`: the launcher
/// after its button, the game after Play (or a restart the game asked for), else the launcher
/// unless the chosen instance opens directly.
pub fn start(private: &Path, home: &Path) -> Start {
    let open = std::fs::remove_file(private.join(OPEN)).is_ok();
    let play = private.join(PLAY).is_file();
    if open {
        acknowledge_play(private);
    }
    let mut config = catalog::Config::load(home);
    // `Chosen`: the destination the setup dialog asked for. Its Play starts the game this once
    // (`PLAY`), then the switch decides. The game never marked it done here (its setup reads the
    // app's private folder), so a launcher chosen there, or switched to later, still opened the
    // game at every start.
    if config.onboarding == catalog::OnboardingState::Chosen {
        config.onboarding = catalog::OnboardingState::Complete;
        if let Err(error) = config.save(home) {
            log::warn!("Launcher: could not save the setup's choice: {error}");
        }
    }
    display::migrate_preferences(&config, home);
    // The online build starts the game only for an account that owns it: without one, the
    // launcher opens, whose Play asks for it (`Launcher::action`), as Sunrise's does.
    let owner = crate::accounts::has_owner_in(&private.join("accounts"));
    // A message from the team opens the launcher once, where it shows: an instance that opens
    // directly would never show it.
    let directly =
        config.open_directly && (play || notices::unread(private, "en", &app_version()).is_empty());
    if !open && owner && (play || directly) {
        let instance = config.profile_home(home);
        let _ = std::fs::create_dir_all(&instance);
        return Start::Game(instance);
    }
    Start::Launcher
}

/// The app's version name, empty when Android doesn't say.
fn app_version() -> String {
    crate::android::app_version().map_or_else(String::new, |(version, _)| version)
}

/// The instance the launcher chose in the game folder `folder` (`android-launcher.json`'s profile),
/// as the game's start enters it: for the recovery screen, which runs in a process of its own.
pub fn chosen_instance(folder: &Path) -> PathBuf {
    catalog::Config {
        profile: document_store::profile(folder),
        ..Default::default()
    }
    .profile_home(folder)
}

/// Keep the Play request until the game draws, so Android recovery retries the same startup.
pub fn acknowledge_play(private: &Path) {
    if let Err(error) = std::fs::remove_file(private.join(PLAY))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("Launcher: could not clear the launch request: {error}");
    }
}

/// The game's next start, in the instance the launcher chose: the app starts again
/// (`StarlingActivity.restart`).
pub fn play(installed: bool) -> Result<(), String> {
    let marker = sunrise_client::logging::private_home().join(PLAY);
    std::fs::write(&marker, b"")
        .map_err(|error| format!("Could not save the launch request. {error}"))?;
    let message = if installed {
        sunrise_client::lang::get_or("starling.restart.play", "Starting Starling…")
    } else {
        sunrise_client::lang::get_or("starling.restart.setup", "Opening setup…")
    };
    if !crate::android::call_restart(&message) {
        let _ = std::fs::remove_file(marker);
        return Err("Android could not start Starling. Try again.".into());
    }
    Ok(())
}

/// Set by the Launcher button: the game ends as Quit ends it (the world saved first), then the app
/// starts again into the launcher (`android::finish_and_exit`).
static LAUNCHER_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The title screen's and the pause menu's Launcher button, before the game quits.
pub fn back_to_launcher() {
    let _ = std::fs::write(sunrise_client::logging::private_home().join(OPEN), b"");
    LAUNCHER_NEXT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the game's end starts the launcher.
pub fn launcher_next() -> bool {
    LAUNCHER_NEXT.load(std::sync::atomic::Ordering::Relaxed)
}

/// A restart the game asks for (a build with other native mods, a file opened with Starling)
/// comes back to the game.
pub fn restart_into_game() {
    if !launcher_next() {
        let _ = std::fs::write(sunrise_client::logging::private_home().join(PLAY), b"");
    }
}

/// The game's process, in an instance of the game folder `folder`: what the launcher's settings
/// ask of the game's run that its options don't carry (the performance recording, the UI scale).
pub fn game_started(folder: &Path) {
    let config = catalog::Config::load(folder);
    if config.record_performance || config.device.gpu_profile {
        if let Err(error) = crate::performance::start(
            &sunrise_client::logging::private_home(),
            serde_json::json!({
                "renderer": config.renderer.label(),
                "resolution_percent": config.game_render_scale(folder).percent(),
                "instance": config.profile,
                "performance_recording": config.record_performance,
                "gpu_profiling": config.device.gpu_profile,
            }),
        ) {
            log::warn!("Launcher: cannot start the performance recording: {error}");
        }
    }
    // A player whose instance opens directly may never start the launcher, which asks for these.
    proxy::announce(config.proxy.clone());
    notices::fetch(sunrise_client::logging::private_home());
    // The theme and its motion came with Config::load.
    client::ui_theme::set_ui_scale_percent(config.ui_scale_percent);
}

/// `StarlingActivity.nativeDocumentResult`: the file the launcher's picker chose (android_lib.rs).
pub fn document_result(
    env: jni::JNIEnv<'_>,
    activity: jni::objects::JObject<'_>,
    request: i32,
    result: i32,
    uri: jni::objects::JString<'_>,
) {
    documents::document_result(env, activity, request, result, uri);
}

/// The launcher's run, from `android::main` once the process has its folders and platform hooks:
/// its window until the player leaves or presses Play.
pub fn run(app: AndroidApp, home: PathBuf) {
    use winit::event_loop::EventLoop;
    use winit::platform::android::EventLoopBuilderExtAndroid;
    backend::initialize(home.clone());
    // The launcher's process never reaches the game's entry, which loads the language: an account
    // error showed its key (#1464). English, as the launcher's own text is.
    sunrise_game_data::lang::install_crate_files(sunrise_hooks::lang::engine::all());
    sunrise_game_data::lang::set(sunrise_game_data::lang::Language::load(&[], "en_us"));
    APP.with(|slot| *slot.borrow_mut() = Some(app.clone()));
    notices::fetch(sunrise_client::logging::private_home());
    let mut launcher = launcher::Launcher::new(home);
    let result = EventLoop::builder()
        .with_android_app(app)
        .build()
        .map_err(|e| -> Box<dyn std::error::Error> { e.into() })
        .and_then(|events| events.run_app(&mut launcher).map_err(Into::into));
    if let Err(error) = result {
        log::error!("Launcher: {error}");
    }
    drop(launcher);
    APP.with(|slot| *slot.borrow_mut() = None);
}
