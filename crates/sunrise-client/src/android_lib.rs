//! Sunrise on Android (Starling): the cdylib's entry points.
//!
//! The crate root of sunrise-android (crates/sunrise-android/Cargo.toml). Android and the JVM look
//! these up by name in the library, so they live here, in the library that is linked last; each
//! one calls `sunrise_client::android`, where the game's Android hooks and its start-up are.
#![cfg(target_os = "android")]

use winit::platform::android::activity::AndroidApp;

/// NativeActivity's entry point (the manifest's `android.app.func_name`): the game of this
/// library, or of the build with native mods StarlingActivity loaded in its place.
///
/// # Safety
///
/// NativeActivity's call: an `ANativeActivity` and its saved state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn starling_on_create(
    activity: *mut std::ffi::c_void,
    saved: *mut std::ffi::c_void,
    saved_size: usize,
) {
    // SAFETY: NativeActivity's own arguments, passed on.
    unsafe { sunrise_client::android::on_create(activity, saved, saved_size) }
}

/// android-activity's entry point calls it on the game's thread.
#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    sunrise_client::android::main(app, install_platform, start);
}

/// What the desktop's mod host installs before the engine starts (sunrise-mod-host's `main_with`),
/// in its order: the Mods button, the mods' instrumentation, the engine platform socket and the
/// render points. The phone starts the engine from here instead of through `main_with`; without
/// these the game stops at its first mod guard ("engine platform socket is not installed").
fn install_platform() -> Result<(), String> {
    register_parts();
    provide_pads();
    // Starling: a pack's recipe file of an unregistered serializer is left out, not the world.
    sunrise_client::crafting::LENIENT_RECIPE_FILES
        .store(true, std::sync::atomic::Ordering::Relaxed);
    sunrise_mod_host::install_platform()?;
    mod_render::render::install();
    Ok(())
}

/// Sunrise's in-game parts Starling ships, registered before the game reads them, as the official
/// desktop game does (sunrise-official's `register`): the performance overlay (Sunrise Settings,
/// Extras, Performance Overlay) and auto-reconnect. Then Starling's own (crates/starling-platform).
fn register_parts() {
    use sunrise_hooks::{hud, lang, pages, settings};
    let results = [
        sunrise_hooks::register(&sunrise_reconnect::HOOKS),
        sunrise_hooks::register(&sunrise_perf_overlay::HOOKS),
        settings::register(&sunrise_reconnect::SETTING),
        settings::register(&sunrise_perf_overlay::SETTING),
        lang::register(sunrise_reconnect::LANG),
        pages::register(&sunrise_reconnect::SECTION),
        hud::register(&sunrise_perf_overlay::LAYER),
    ];
    for result in results.into_iter().chain(starling_platform::register()) {
        if let Err(e) = result {
            log::warn!("Starling: an in-game part did not register: {e}");
        }
    }
}

/// The phone's controllers for Sunrise's controllers mod (crates/starling-pad-bridge), which
/// reads gilrs on a computer: the active one's state from the input hook (android.rs), its name
/// and maker from StarlingActivity, and its vibrator. With the mod off nothing claims them and the
/// game's own pad plays them (game/starling/pad.rs).
fn provide_pads() {
    use starling_pad_bridge::{Controller, Reading, Source};
    fn active() -> Option<(i32, Reading)> {
        sunrise_client::android::pad_state().map(|(device, state)| {
            // The same buttons' bits (sunrise-client-input's gamepad/android.rs tests them).
            let reading = Reading {
                buttons: state.buttons,
                left: state.left,
                right: state.right,
                triggers: state.triggers,
            };
            (device, reading)
        })
    }
    fn describe(device: i32) -> Controller {
        Controller {
            name: sunrise_client::android::pad_name(device)
                .unwrap_or_else(|| "Controller".to_owned()),
            vendor: sunrise_client::android::pad_vendor(device),
            product: None,
        }
    }
    fn vibrate(device: i32, millis: u32, strong: f32, weak: f32) {
        if !starling_pad_bridge::rumble_allowed() {
            return;
        }
        let level = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as i32;
        sunrise_client::android::vibrate_pad(
            device,
            i32::try_from(millis).unwrap_or(i32::MAX),
            level(strong),
            level(weak),
        );
    }
    starling_pad_bridge::provide(Source {
        active,
        describe,
        vibrate,
    });
}

/// Where the native mod libraries for this game build are, in the app's own storage
/// (`SUNRISE_PRIVATE`): `native-mods.json`, each mod's library, and each mod's package in
/// `sunrise-native-mods/<id>/`, as the desktop keeps them beside its fixed executable.
const NATIVE_LIBRARIES: &str = "native-libs";

/// Where the start writes the built-in mods' packages (`sunrise-native-mods/<id>/`), in the app's
/// own storage beside [`NATIVE_LIBRARIES`]: a folder of their own, which Compile's folder of
/// libraries never empties.
const BUILTIN_PACKAGES_DIR: &str = "builtin-mods";

/// Sunrise's built-in mods the phone ships, as sunrise-official's build lists the desktop's
/// (`BUILTINS`); their packages are build.rs's (`BUILTIN_PACKAGES`). The inventory and JEI are off
/// until the player turns them on on the Mods page, as on the desktop, or had the old switch on
/// (the Sort button's, for the inventory); the controllers mod is on until turned off.
const BUILTINS: &[sunrise_mod_host::BuiltInMod] = &[
    sunrise_mod_host::BuiltInMod {
        manifest_toml: sunrise_inventory::MANIFEST_TOML,
        hooks: sunrise_inventory::mod_hooks,
    },
    sunrise_mod_host::BuiltInMod {
        manifest_toml: jei::MANIFEST_TOML,
        hooks: jei::mod_hooks,
    },
    // On by default, as on the desktop: it plays the phone's controllers ([`provide_pads`]).
    sunrise_mod_host::BuiltInMod {
        manifest_toml: sunrise_controllers::MANIFEST_TOML,
        hooks: sunrise_controllers::mod_hooks,
    },
];

include!(concat!(env!("OUT_DIR"), "/builtin_packages.rs"));

/// The engine's start with the native mod libraries of [`NATIVE_LIBRARIES`], loaded as the
/// desktop's fixed executable loads the ones beside it (sunrise-mod-host's `open`, then
/// `load_code`), and the built-in mods `main_with` adds there. A build of this library with native
/// mods compiled in (packaging/android/native_build.sh) has none in that folder.
fn start(startup: sunrise_client::entry::Startup) {
    let (entries, native) = native_libraries(startup.launch());
    sunrise_client::entry::start(
        native,
        move |native, launch| sunrise_mod_host::load_code(entries, native, launch),
        startup,
    );
}

/// The native mod libraries of [`NATIVE_LIBRARIES`], checked and opened, with their packages. Each
/// was built for this exact game build (its `sunrise_native_build`). A folder that does not check
/// out is left out with a line in logcat, and the game starts without those mods.
fn native_libraries(
    launch: &sunrise_mod_package::selection::LaunchArguments,
) -> (
    Vec<mod_platform::ModEntry>,
    sunrise_mod_package::runtime::Runtime,
) {
    let Some(private) = std::env::var_os("SUNRISE_PRIVATE") else {
        return Default::default();
    };
    let private = std::path::PathBuf::from(private);
    // Starling: a mod deleted or turned off since they were made stays shut.
    sunrise_client::android::follow_native_libs();
    let folder = private.join(NATIVE_LIBRARIES);
    let opened = if folder.join("native-mods.json").is_file() {
        match sunrise_mod_host::open(&folder, BUILTINS) {
            Ok(opened) => Some(opened),
            Err(error) => {
                sunrise_client::android::warn(&format!("native mods left out: {error}"));
                None
            }
        }
    } else {
        None
    };
    let builtin_folder = private.join(BUILTIN_PACKAGES_DIR);
    let (builtin_entries, builtin_built) =
        match write_builtin_packages(&builtin_folder).and_then(|()| {
            let built = opened.as_ref().map_or(&[][..], |opened| opened.built);
            sunrise_mod_host::select_builtins(BUILTINS, built, &folder, launch)
        }) {
            Ok(selected) => selected,
            Err(error) => {
                sunrise_client::android::warn(&format!("built-in mods left out: {error}"));
                Default::default()
            }
        };
    let (mut entries, built) = match opened {
        Some(opened) => (opened.entries, opened.built),
        None => (Vec::new(), &[][..]),
    };
    match sunrise_mod_host::packages_with_builtins(&folder, built, &builtin_folder, &builtin_built)
    {
        Ok(native) => {
            if !built.is_empty() {
                sunrise_client::android::set_native_libs_opened(
                    built.iter().map(|built| built.id).collect(),
                );
            }
            entries.extend(builtin_entries);
            (entries, native)
        }
        Err(error) => {
            // Their patch copies are installed already; none of their hooks will be called.
            sunrise_client::android::warn(&format!("native mods left out: {error}"));
            Default::default()
        }
    }
}

/// Writes [`BUILTIN_PACKAGES`] into `folder`'s `sunrise-native-mods/<id>/`, each file that is
/// missing or differs: an update of the app brings its built-ins' new files.
fn write_builtin_packages(folder: &std::path::Path) -> Result<(), String> {
    let root = folder.join(sunrise_mod_package::mod_list::NATIVE_DIR);
    for (id, files) in BUILTIN_PACKAGES {
        let package = root.join(id);
        for (relative, bytes) in *files {
            let path = package.join(relative);
            if std::fs::read(&path).is_ok_and(|old| old == *bytes) {
                continue;
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("{}: {e}", parent.display()))?;
            }
            std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// `StarlingActivity.onStorage`, called on the UI thread before the game's thread starts.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_StarlingActivity_onStorage(
    mut env: jni::JNIEnv,
    _class: jni::objects::JClass,
    folder: jni::objects::JString,
) {
    if folder.is_null() {
        return;
    }
    if let Ok(folder) = env.get_string(&folder) {
        sunrise_client::android::set_shared_folder(String::from(folder).into());
    }
}

/// `StarlingActivity.nativeDocumentResult`: the launcher's file picker answered (request 4101).
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_StarlingActivity_nativeDocumentResult(
    env: jni::JNIEnv,
    activity: jni::objects::JObject,
    request: i32,
    result: i32,
    uri: jni::objects::JString,
) {
    sunrise_client::ha_launcher::document_result(env, activity, request, result, uri);
}

/// `StarlingActivity.onImeHeight` (packaging/android/java), called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_StarlingActivity_onImeHeight(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    pixels: i32,
) {
    sunrise_client::android::set_ime_height(pixels);
}

/// `StarlingActivity.onSafeInsets` (packaging/android/java), called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_StarlingActivity_onSafeInsets(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) {
    sunrise_client::android::set_safe_insets([left, top, right, bottom]);
}

/// `TextMirror.onMirrorEdit`, called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_TextMirror_onMirrorEdit(
    mut env: jni::JNIEnv,
    _class: jni::objects::JClass,
    text: jni::objects::JString,
    cursor: i32,
    anchor: i32,
    generation: i32,
) {
    let Ok(text) = env.get_string(&text) else {
        return;
    };
    sunrise_client::android::mirror_edit(String::from(text), cursor, anchor, generation);
}

/// `TextMirror.onMirrorAction`, called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_TextMirror_onMirrorAction(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    sunrise_client::android::mirror_action();
}

/// `TextMirror.onMirrorKey`, called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_TextMirror_onMirrorKey(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    code: i32,
) {
    sunrise_client::android::mirror_key(code);
}

/// `StarlingActivity.onPointerCaptureLost`, called on the UI thread.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_StarlingActivity_onPointerCaptureLost(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    sunrise_client::android::note_pointer_capture_lost();
}

/// The system diagnostics window calls this on its worker, without starting the game.
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_juanluci_starling_DiagnosticsActivity_makeReport(
    mut env: jni::JNIEnv,
    activity: jni::objects::JObject,
    private: jni::objects::JString,
    game: jni::objects::JString,
    export: jni::sys::jboolean,
) -> jni::sys::jstring {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
        || -> Result<String, String> {
            let private = std::path::PathBuf::from(String::from(
                env.get_string(&private).map_err(|e| e.to_string())?,
            ));
            let game = std::path::PathBuf::from(String::from(
                env.get_string(&game).map_err(|e| e.to_string())?,
            ));
            sunrise_client::android::recovery_report(
                &mut env,
                &activity,
                &private,
                &game,
                export != 0,
            )
        },
    ))
    .unwrap_or_else(|_| Err("Diagnostic worker failed".into()));
    match result {
        Ok(text) => env
            .new_string(text)
            .map_or(std::ptr::null_mut(), |text| text.into_raw()),
        Err(error) => {
            let _ = env.throw_new("java/io/IOException", error);
            std::ptr::null_mut()
        }
    }
}
