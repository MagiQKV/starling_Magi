//! Starling: the start of the process on Android, from the cdylib's `android_main`
//! (android_lib.rs). The Android hooks are sunrise-client-lib's `android` (android.rs), below the
//! game, which calls them; this adds what of the start needs the game and the start above it.
use std::sync::OnceLock;
pub use sunrise_client_lib::android::*;
use winit::platform::android::activity::AndroidApp;

/// Before sunrise-android opens the native mod libraries (`native-libs`): they follow the native
/// mods folder, so a mod deleted or turned off since they were made doesn't open.
pub fn follow_native_libs() {
    crate::game::native_libs_at_start();
}

/// The game's start android_lib.rs gives `main`, with the code mods the phone loads.
static START: OnceLock<fn(crate::entry::Startup)> = OnceLock::new();

/// The process's start-up (sunrise-client-lib's `android::main`): the game folder, the
/// environment, the platform hooks, then the game as the desktop binary starts it
/// (`entry::prepare`, then `start`), and the activity's end.
pub fn main(
    app: AndroidApp,
    platform: fn() -> Result<(), String>,
    start: fn(crate::entry::Startup),
) {
    let _ = START.set(start);
    sunrise_client_lib::android::main(
        app,
        sunrise_client_lib::android::Start {
            register,
            platform,
            set_after_log: |hook| crate::entry::set_after_log(hook),
            start: || {
                if let Some(start) = START.get() {
                    start(crate::entry::prepare());
                }
            },
        },
    );
}

/// Play with Friends' invite codes join on a phone too. The desktop's official executable
/// registers this (sunrise-official); Android has none, and the title screen's Friends icon stayed
/// grey.
fn register() {
    #[cfg(feature = "friends")]
    if sunrise_hooks::register(&sunrise_friends::game::HOOKS).is_err() {
        warn("Sunrise: Play with Friends registered too late");
    }
}
