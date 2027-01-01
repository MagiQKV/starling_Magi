//! Android hooks of the game (Starling): what `game` reaches through `crate::android::`, and the
//! process's start-up on a NativeActivity.
//!
//! The cdylib (sunrise-android, `android_lib.rs`) is only the entry points Android and the JVM look
//! up by name (`android_main`, `starling_on_create`, the `Java_...` native methods): they call the
//! functions here. `main` gives the process what the desktop binary gets from its launcher (the
//! game folder as the current directory and `SUNRISE_HOME`, the command line) and then starts the
//! game as `entry::main` does.
//!
//! The game folder is `Starling` in shared storage once the player allows it (StarlingActivity
//! says so before this starts), else the app's own files. The prepared resources, the caches,
//! the import inbox and the test arguments always stay in the app's own files
//! (`SUNRISE_PRIVATE`).
use crate::logging;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use winit::platform::android::activity::AndroidApp;

static APP: OnceLock<AndroidApp> = OnceLock::new();
static ARGS: OnceLock<Vec<String>> = OnceLock::new();
/// Shared storage's Starling folder, when the player allowed the app to use it.
static SHARED_FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// `StarlingActivity.onStorage`, called on the UI thread before the game's thread starts.
pub fn set_shared_folder(folder: PathBuf) {
    let _ = SHARED_FOLDER.set(folder);
}

/// The native mods this start opened from their own libraries (Compile v2's folder, android_lib.rs),
/// by id: the Mods page's top says them.
static NATIVE_LIBS_OPENED: OnceLock<Vec<&'static str>> = OnceLock::new();

/// android_lib.rs's start, once the libraries and their packages are in.
pub fn set_native_libs_opened(ids: Vec<&'static str>) {
    let _ = NATIVE_LIBS_OPENED.set(ids);
}

/// The native mods this start opened from their own libraries, none before or without them.
pub fn native_libs_opened() -> &'static [&'static str] {
    NATIVE_LIBS_OPENED.get().map_or(&[], Vec::as_slice)
}

/// NativeActivity's entry point (the manifest's `android.app.func_name`, through the cdylib's
/// `starling_on_create`): the game of this library, or of the build with native mods
/// StarlingActivity loaded in its place (`STARLING_GAME_LIBRARY`, NativeMods.java). The activity
/// loaded that build first, for its Java native methods; dlopen finds it loaded, so the activity
/// and the game share one library.
///
/// # Safety
///
/// NativeActivity's call: an `ANativeActivity` and its saved state.
pub unsafe fn on_create(
    activity: *mut std::ffi::c_void,
    saved: *mut std::ffi::c_void,
    saved_size: usize,
) {
    unsafe extern "C" {
        /// android-activity's entry point, which runs `android_main`.
        fn ANativeActivity_onCreate(
            activity: *mut std::ffi::c_void,
            saved: *mut std::ffi::c_void,
            saved_size: usize,
        );
    }
    type OnCreate = unsafe extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, usize);
    let own: OnCreate = ANativeActivity_onCreate;
    if let Some(path) = std::env::var_os("STARLING_GAME_LIBRARY") {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_bytes()).unwrap_or_default();
        // SAFETY: NUL-terminated names; RTLD_NOW (2). The symbol is android-activity's entry
        // point in a build of this same source, so it has the signature declared above.
        let entry = unsafe {
            let build = dlopen(path.as_ptr(), 2);
            if build.is_null() {
                std::ptr::null_mut()
            } else {
                dlsym(build, c"ANativeActivity_onCreate".as_ptr())
            }
        };
        if !entry.is_null() && entry != own as *mut std::ffi::c_void {
            // SAFETY: see above.
            let entry = unsafe { std::mem::transmute::<*mut std::ffi::c_void, OnCreate>(entry) };
            return unsafe { entry(activity, saved, saved_size) };
        }
        logcat(
            log::Level::Error,
            "the build with native mods has no entry point: playing the APK's own game",
        );
    }
    // SAFETY: NativeActivity's own arguments, passed on.
    unsafe { own(activity, saved, saved_size) }
}

/// Run `f` with the activity, on the calling thread (attached to the VM for the call). None
/// before the game starts, or when the call threw (the exception is logged and cleared).
/// Starling: for a start marker written at `written` (the game's `graphics::RENDERER_MARKER`, the
/// launcher's), whether the first exit Android keeps after it, the process that left it, was a
/// crash (Java 4, native 5) or an ANR (6). Later exits are the processes after it, like the
/// launcher's own restart into the game. `None` before Android 11 or with no exit kept after it.
pub fn exit_after(written: std::time::SystemTime) -> Option<bool> {
    use jni::objects::{JObject, JValue};
    let since = written
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let since = i64::try_from(since).ok()?;
    with_activity(|env, activity| {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
            .i()?;
        if sdk < 30 {
            return Ok(None);
        }
        let name = JObject::from(env.new_string("activity")?);
        let manager = env
            .call_method(
                activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&name)],
            )?
            .l()?;
        let null = JObject::null();
        let exits = env
            .call_method(
                &manager,
                "getHistoricalProcessExitReasons",
                "(Ljava/lang/String;II)Ljava/util/List;",
                &[JValue::Object(&null), JValue::Int(0), JValue::Int(16)],
            )?
            .l()?;
        let count = env.call_method(&exits, "size", "()I", &[])?.i()?;
        // Newest first: the last one at or after `since` is the first exit after the marker.
        let mut first = None;
        for i in 0..count {
            let item = env
                .call_method(&exits, "get", "(I)Ljava/lang/Object;", &[JValue::Int(i)])?
                .l()?;
            let stamp = env.call_method(&item, "getTimestamp", "()J", &[])?.j()?;
            if stamp < since {
                break;
            }
            first = Some(env.call_method(&item, "getReason", "()I", &[])?.i()?);
            env.delete_local_ref(item)?;
        }
        Ok(first.map(|reason| matches!(reason, 4..=6)))
    })
    .flatten()
}

pub fn with_activity<R>(
    f: impl FnOnce(&mut jni::JNIEnv, &jni::objects::JObject) -> jni::errors::Result<R>,
) -> Option<R> {
    let app = APP.get()?;
    // SAFETY: the VM and the activity are NativeActivity's, alive as long as the process; the
    // activity is a global reference, which this neither deletes nor keeps.
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
    let result = f(&mut env, &activity);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    result.ok()
}

pub fn apply_display_settings(settings: &sunrise_client::settings::Settings) {
    use sunrise_client::android_display::DisplayOption as D;
    let (width, height, _) = D::ASPECTS[D::Aspect.value(settings) as usize];
    let display = [
        D::Cutout.value(settings),
        D::Orientation.value(settings),
        D::Rotation.value(settings),
        width,
        height,
    ];
    static LAST: std::sync::Mutex<Option<[i32; 5]>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(display) {
        return;
    }
    let ok = with_activity(|env, activity| {
        let args = display.map(jni::objects::JValue::Int);
        env.call_method(activity, "setDisplayPreferences", "(IIIII)V", &args)
            .map(drop)
    });
    if ok.is_some() {
        *last = Some(display);
    }
}

/// The platform hooks (sunrise_client::platform): StarlingActivity's public methods.
fn open_folder(dir: &Path) -> bool {
    with_activity(|env, activity| {
        let path = env.new_string(dir.to_string_lossy())?;
        env.call_method(
            activity,
            "openFolder",
            "(Ljava/lang/String;)Z",
            &[jni::objects::JValue::Object(&path)],
        )?
        .z()
    })
    .unwrap_or(false)
}

fn pick_file() -> bool {
    with_activity(|env, activity| env.call_method(activity, "pickFile", "()Z", &[])?.z())
        .unwrap_or(false)
}

fn pick_file_for_deepseek() -> bool {
    with_activity(|env, activity| env.call_method(activity, "pickDeepSeekFile", "()Z", &[])?.z())
        .unwrap_or(false)
}

fn clipboard_get() -> Option<String> {
    with_activity(|env, activity| {
        let text = env
            .call_method(activity, "clipboardText", "()Ljava/lang/String;", &[])?
            .l()?;
        if text.is_null() {
            return Ok(None);
        }
        Ok(Some(String::from(env.get_string(&text.into())?)))
    })
    .flatten()
}

/// The folder Android extracted the APK's libraries to (ApplicationInfo.nativeLibraryDir), where
/// the Java launchers are.
fn library_dir() -> Option<PathBuf> {
    with_activity(|env, activity| {
        let info = env
            .call_method(
                activity,
                "getApplicationInfo",
                "()Landroid/content/pm/ApplicationInfo;",
                &[],
            )?
            .l()?;
        let dir = env
            .get_field(&info, "nativeLibraryDir", "Ljava/lang/String;")?
            .l()?;
        Ok(PathBuf::from(String::from(env.get_string(&dir.into())?)))
    })
}

/// A file of the APK's assets/, whole.
fn asset(name: &str) -> Option<Vec<u8>> {
    let name = std::ffi::CString::new(name).ok()?;
    let mut asset = APP.get()?.asset_manager().open(&name)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut asset, &mut bytes).ok()?;
    Some(bytes)
}

/// The device's Android API level (`android.os.Build.VERSION.SDK_INT`), for a custom GPU
/// driver's `minApi`.
fn device_api() -> Option<i32> {
    with_activity(|env, _| {
        let version = env.find_class("android/os/Build$VERSION")?;
        env.get_static_field(version, "SDK_INT", "I")?.i()
    })
}

/// libadrenotools' driver flags (`include/adrenotools/priv.h`, third_party/libadrenotools).
const ADRENOTOOLS_DRIVER_CUSTOM: std::ffi::c_int = 1;
const ADRENOTOOLS_DRIVER_FILE_REDIRECT: std::ffi::c_int = 2;

/// A path with the trailing `/` adrenotools' directories need, as a C string.
fn cstring_dir(path: &Path) -> Option<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    if bytes.contains(&0) {
        return None;
    }
    bytes.push(b'/');
    std::ffi::CString::new(bytes).ok()
}

/// What the custom GPU driver loader says: no logger runs yet when it loads (logging
/// starts in `entry::start`), so `main` replays these once it does, into the file and logcat.
static GPU_DRIVER_NOTES: std::sync::OnceLock<Vec<(log::Level, String)>> =
    std::sync::OnceLock::new();

/// Load the chosen custom GPU driver, if any: adrenotools hooks libvulkan so the renderer
/// opens the driver's Vulkan instead of the system's. Falls back to the system driver when
/// nothing is chosen, the phone cannot run it, or it was set aside or failed to load.
fn load_custom_driver() -> Vec<(log::Level, String)> {
    let mut notes = Vec::new();
    let mut warn = |message: String| notes.push((log::Level::Warn, message));
    let Some(id) = crate::gpu_drivers::selected() else {
        return notes;
    };
    let Some(driver) = crate::gpu_drivers::list().into_iter().find(|d| d.id == id) else {
        return notes;
    };
    let Some(api) = device_api() else {
        warn("Sunrise: cannot ask Android's API level; the system GPU driver plays".into());
        return notes;
    };
    if !crate::gpu_drivers::compatible(&driver.meta, api) {
        warn(format!(
            "Sunrise: the {} driver needs Android {} (this phone: {api}); the system GPU driver plays",
            driver.label(),
            driver.meta.min_api,
        ));
        return notes;
    }
    if !crate::gpu_drivers::note_start() {
        if let Some(notice) = crate::gpu_drivers::take_notice() {
            warn(format!("Sunrise: {notice}"));
        }
        return notes;
    }
    // SAFETY: NUL-terminated names; RTLD_NOW (2), RTLD_LOCAL (0).
    let adrenotools = unsafe { dlopen(c"libadrenotools.so".as_ptr(), 2) };
    if adrenotools.is_null() {
        warn("Sunrise: libadrenotools is missing; the system GPU driver plays".into());
        return notes;
    }
    type OpenLibVulkan = unsafe extern "C" fn(
        std::ffi::c_int,
        std::ffi::c_int,
        *const std::ffi::c_char,
        *const std::ffi::c_char,
        *const std::ffi::c_char,
        *const std::ffi::c_char,
        *const std::ffi::c_char,
        *mut *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    // SAFETY: as above; the symbol has the signature declared here when found.
    let open = unsafe {
        let open = dlsym(adrenotools, c"adrenotools_open_libvulkan".as_ptr());
        if open.is_null() {
            warn("Sunrise: libadrenotools has no driver hook; the system GPU driver plays".into());
            return notes;
        }
        std::mem::transmute::<*mut std::ffi::c_void, OpenLibVulkan>(open)
    };
    let (Some(hook), Some(custom), Some(name)) = (
        library_dir().and_then(|dir| cstring_dir(&dir)),
        cstring_dir(&driver.dir()),
        std::ffi::CString::new(driver.meta.library_name.as_str()).ok(),
    ) else {
        warn("Sunrise: the GPU driver's folders are unusable; the system GPU driver plays".into());
        return notes;
    };
    let redirect_dir = driver.dir().join(crate::gpu_drivers::REDIRECT);
    let Some(redirect) = std::fs::create_dir_all(&redirect_dir)
        .ok()
        .and(cstring_dir(&redirect_dir))
    else {
        warn("Sunrise: the GPU driver's folders are unusable; the system GPU driver plays".into());
        return notes;
    };
    // SAFETY: NUL-terminated directories (each ends in `/`, as adrenotools requires) and
    // library name; null for the tmp dir (memfd on Android 9+) and the unused mapping
    // handle. Both handles stay loaded for the process; nothing closes them.
    let handle = unsafe {
        open(
            2, // RTLD_NOW | RTLD_LOCAL
            ADRENOTOOLS_DRIVER_CUSTOM | ADRENOTOOLS_DRIVER_FILE_REDIRECT,
            std::ptr::null(),
            hook.as_ptr(),
            custom.as_ptr(),
            name.as_ptr(),
            redirect.as_ptr(),
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() {
        warn(format!(
            "Sunrise: the {} driver did not load; the system GPU driver plays",
            driver.label(),
        ));
        return notes;
    }
    // SAFETY: as above.
    let get = unsafe { dlsym(handle, c"vkGetInstanceProcAddr".as_ptr()) };
    if get.is_null() {
        warn(format!(
            "Sunrise: the {} driver gave no Vulkan; the system GPU driver plays",
            driver.label(),
        ));
        return notes;
    }
    let addr = get as usize;
    wgpu::hal::vulkan::set_custom_get_instance_proc_addr(addr);
    crate::gpu_drivers::set_active(&id, addr);
    notes.push((
        log::Level::Info,
        format!(
            "Sunrise: custom GPU driver {} from {}",
            driver.label(),
            driver.dir().display()
        ),
    ));
    notes
}

/// `data` sealed by StarlingActivity.sealSecret (the Android Keystore's key).
fn seal_secret(data: &[u8]) -> Option<Vec<u8>> {
    secret_call("sealSecret", data)
}

/// What [`seal_secret`] sealed, by StarlingActivity.openSecret.
fn open_secret(sealed: &[u8]) -> Option<Vec<u8>> {
    secret_call("openSecret", sealed)
}

fn secret_call(method: &str, data: &[u8]) -> Option<Vec<u8>> {
    with_activity(|env, activity| {
        let input = env.byte_array_from_slice(data)?;
        let out = env
            .call_method(
                activity,
                method,
                "([B)[B",
                &[jni::objects::JValue::Object(&input)],
            )?
            .l()?;
        if out.is_null() {
            return Ok(None);
        }
        Ok(Some(
            env.convert_byte_array(jni::objects::JByteArray::from(out))?,
        ))
    })
    .flatten()
}

fn clipboard_set(text: &str) -> bool {
    with_activity(|env, activity| {
        let text = env.new_string(text)?;
        env.call_method(
            activity,
            "setClipboardText",
            "(Ljava/lang/String;)Z",
            &[jni::objects::JValue::Object(&text)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// The active network's DNS servers (StarlingActivity.dnsServers), for SRV lookups.
fn dns_servers() -> Vec<std::net::SocketAddr> {
    with_activity(|env, activity| {
        let list = env
            .call_method(activity, "dnsServers", "()[Ljava/lang/String;", &[])?
            .l()?;
        let list = jni::objects::JObjectArray::from(list);
        let mut servers = Vec::new();
        for i in 0..env.get_array_length(&list)? {
            let ip = env.get_object_array_element(&list, i)?;
            let ip = String::from(env.get_string(&ip.into())?);
            // An IPv6 server may carry its interface (`fe80::1%wlan0`).
            if let Ok(ip) = ip.split('%').next().unwrap_or_default().parse() {
                servers.push(std::net::SocketAddr::new(ip, 53));
            }
        }
        Ok(servers)
    })
    .unwrap_or_default()
}

/// The foreground service for `reason`, by StarlingActivity.keepWorking (WorkService.java).
fn keep_working(reason: &str, line: &str, on: bool) {
    with_activity(|env, activity| {
        let reason = env.new_string(reason)?;
        let line = env.new_string(line)?;
        env.call_method(
            activity,
            "keepWorking",
            "(Ljava/lang/String;Ljava/lang/String;Z)V",
            &[
                jni::objects::JValue::Object(&reason),
                jni::objects::JValue::Object(&line),
                jni::objects::JValue::Bool(u8::from(on)),
            ],
        )
        .map(drop)
    });
}

/// The system's browser on an https:// page, by StarlingActivity.openLink.
fn open_link(url: &str) -> bool {
    with_activity(|env, activity| {
        let url = env.new_string(url)?;
        env.call_method(
            activity,
            "openLink",
            "(Ljava/lang/String;)Z",
            &[jni::objects::JValue::Object(&url)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// Whether the player has allowed the Starling folder in shared storage (now: they may have just
/// come back from the setting).
pub fn file_access_allowed() -> bool {
    with_activity(|env, activity| {
        env.call_method(activity, "fileAccessAllowed", "()Z", &[])?
            .z()
    })
    .unwrap_or(false)
}

/// Whether Horizon Android is on the phone: the setup offers to bring its worlds and packs over.
pub fn sunrise_android_installed() -> bool {
    with_activity(|env, activity| {
        env.call_method(activity, "sunriseAndroidInstalled", "()Z", &[])?
            .z()
    })
    .unwrap_or(false)
}

/// The system's folder picker on Horizon Android's folder: the worlds and packs picked arrive in
/// the import inbox (StarlingActivity, SunriseImport.java). False when it could not open.
pub fn import_sunrise_android() -> bool {
    with_activity(|env, activity| {
        env.call_method(activity, "importFromSunriseAndroid", "()Z", &[])?
            .z()
    })
    .unwrap_or(false)
}

/// Android's setting that allows it, in a task of its own: home and the icon come back to the
/// game.
pub fn open_file_access_settings() {
    with_activity(|env, activity| {
        env.call_method(activity, "openFileAccessSettings", "()V", &[])
            .map(drop)
    });
}

/// The game drew its first frame: the activity lets its window show, and the system's
/// starting window (the app icon) goes.
pub fn first_frame_shown() {
    static SHOWN_GAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if IN_GAME.load(Ordering::Relaxed) && !SHOWN_GAME.swap(true, Ordering::Relaxed) {
        // Use the same directory as `main` did when selecting the startup route,
        // even when a test overrides SUNRISE_PRIVATE for its resources and logs.
        let private = APP
            .get()
            .and_then(AndroidApp::internal_data_path)
            .unwrap_or_else(|| PathBuf::from("/data/local/tmp/sunrise"));
        crate::ha_launcher::acknowledge_play(&private);
    }
    crate::gpu_drivers::note_first_frame();
    with_activity(|env, activity| {
        env.call_method(activity, "firstFrame", "()V", &[])
            .map(drop)
    });
}

/// The dialog that chooses another build server for native mods, with its warning; it writes the
/// choice itself (StarlingActivity.askBuildServer, game/native_builds.rs reads it).
pub fn ask_build_server(current: &str) {
    with_activity(|env, activity| {
        let current = env.new_string(current)?;
        env.call_method(
            activity,
            "askBuildServer",
            "(Ljava/lang/String;)V",
            &[jni::objects::JValue::Object(&current)],
        )
        .map(drop)
    });
}

/// Put the on-screen keyboard away, however it was shown.
pub fn hide_keyboard() {
    with_activity(|env, activity| {
        env.call_method(activity, "hideKeyboard", "()V", &[])
            .map(drop)
    });
}

/// Start the game again in a new process (the game folder is chosen at start). A restart the game
/// asks for comes back to the game, not to the launcher (ha_launcher).
pub fn restart_app() {
    restart_app_saying(&sunrise_client::lang::get_or(
        "starling.restart.again",
        "Starting Starling again…",
    ));
}

/// `restart_app`, with what the restart screen says meanwhile: why the game starts again.
pub fn restart_app_saying(message: &str) {
    if IN_GAME.load(std::sync::atomic::Ordering::Relaxed) {
        crate::ha_launcher::restart_into_game();
    }
    let _ = call_restart(message);
}

/// `StarlingActivity.restart(String)`: the restart screen shows `message`.
pub fn call_restart(message: &str) -> bool {
    keep_restart_look();
    with_activity(|env, activity| {
        let text = env.new_string(message)?;
        env.call_method(
            activity,
            "restart",
            "(Ljava/lang/String;)V",
            &[jni::objects::JValue::Object(&text)],
        )
        .map(drop)
    })
    .is_some()
}

/// The launcher's colours for the restart screen, which draws its intro as it ends
/// (LauncherActivity's `RestartView`): the active theme's background, plate, plate border,
/// accent, text, muted text and bar track, ARGB, in `restart-look` in the private files.
fn keep_restart_look() {
    let theme = sunrise_client::android_control_theme::active_theme();
    // The theme keeps ABGR (`color::hex`); Java's colours are ARGB.
    let argb = |c: u32| (c & 0xff00_ff00) | (c & 0xff) << 16 | (c >> 16 & 0xff);
    let look = [
        theme.bg_solid,
        theme.surface,
        theme.border_strong,
        theme.accent,
        theme.text_primary,
        theme.text_muted,
        theme.surface_bright,
    ]
    .map(|c| format!("{:08x}", argb(c)))
    .join(" ");
    if let Err(e) = std::fs::write(logging::private_home().join("restart-look"), look) {
        log::warn!("Starling: the restart screen's colours were not kept: {e}");
    }
}

/// Whether this process runs the game, not Horizon Android's launcher (ha_launcher).
static IN_GAME: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This APK's version (versionName), and whether it is a release, which only can install the
/// next release over itself (game/update_offer.rs).
pub fn app_version() -> Option<(String, bool)> {
    with_activity(|env, activity| {
        let name = env
            .call_method(activity, "versionName", "()Ljava/lang/String;", &[])?
            .l()?;
        let release = env.call_method(activity, "releaseBuild", "()Z", &[])?.z()?;
        let name = if name.is_null() {
            String::new()
        } else {
            String::from(env.get_string(&name.into())?)
        };
        Ok((name, release))
    })
    .filter(|(name, _)| !name.is_empty())
}

/// Android's installer on `name`, an APK the game downloaded to files/updates/.
pub fn install_update(name: &str) -> bool {
    with_activity(|env, activity| {
        let name = env.new_string(name)?;
        env.call_method(
            activity,
            "installUpdate",
            "(Ljava/lang/String;)Z",
            &[jni::objects::JValue::Object(&name)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// What the player made, moved with the game folder when it goes to shared storage: options.txt
/// last, so a copy cut short is redone next time. GameFolder.java shows these of the app's own
/// files, from the same list (tests/test_android_game_folder.py), and the logs.
const PLAYER_FILES: &[&str] = &[
    "saves",
    "backups",
    "resourcepacks",
    "datapacks",
    "shaderpacks",
    "sunrise-mods",
    "screenshots",
    "servers.dat",
    "sunrise-mods.txt",
    "sunrise-graphics.txt",
    "sunrise-extras.txt",
    "sunrise-controller.txt",
    "sunrise-player.txt",
    "sunrise.txt",
    "touch-layout.json",
    "options.txt",
];

/// What else of the player's moves with the game folder, ahead of `PLAYER_FILES`, though the Files
/// app shows none of it among the app's own files: the launcher's settings and its other profiles'
/// instances, what the catalogs installed (their list, the native mods waiting for a Compile) and
/// the skins.
const MOVED_TOO: &[&str] = &[
    "android-launcher.json",
    "profiles",
    "mod-browser.json",
    "sunrise-native-mods",
    "skins",
];

/// Folders whose images are the game's own (world icons, skins, pack art), made ahead with a
/// `.nomedia` so the gallery never lists what lands in them; screenshots are not.
const NO_MEDIA: &[&str] = &[
    "saves",
    "backups",
    "resourcepacks",
    "datapacks",
    "shaderpacks",
    "sunrise-mods",
    "sunrise-native-mods",
    "assets",
    "downloads",
    "skins",
];

/// Keeps a game folder's images out of the phone's gallery (and the photo pickers that read
/// it): a `.nomedia` in each of its folders but `screenshots`, the ones in `NO_MEDIA` made
/// first, and the same in each of the launcher's profiles (`profiles/profile-N`, a game folder
/// of its own). Pack icons, mod art and the catalog's pictures showed among the player's photos.
fn hide_from_gallery(home: &Path) {
    for name in NO_MEDIA {
        let _ = std::fs::create_dir_all(home.join(name));
    }
    for entry in std::fs::read_dir(home).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        match entry.file_name().to_str() {
            Some("screenshots") => {}
            Some("profiles") => {
                for profile in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                    if profile.path().is_dir() {
                        hide_from_gallery(&profile.path());
                    }
                }
            }
            _ => {
                let marker = path.join(".nomedia");
                if !marker.exists() {
                    let _ = std::fs::write(marker, b"");
                }
            }
        }
    }
}

/// The game folder: shared storage's once allowed (and what the player made in the app's own
/// files moved there the first time), else the app's own files. Notes for the log, which
/// starts after. GameFolder.choose (Java) makes the same choice for the Files app.
fn game_folder(private: &Path, notes: &mut Vec<String>) -> PathBuf {
    let Some(shared) = SHARED_FOLDER.get() else {
        return private.to_path_buf();
    };
    let earlier = shared.with_file_name("Sunrise");
    if !shared.exists() && earlier.join("options.txt").exists() {
        match std::fs::rename(&earlier, shared) {
            Ok(()) => notes.push(format!(
                "Sunrise: renamed {} to {}",
                earlier.display(),
                shared.display()
            )),
            Err(e) => notes.push(format!(
                "Sunrise: could not rename {} to {}: {e}",
                earlier.display(),
                shared.display()
            )),
        }
    }
    let probe = shared.join(".sunrise-probe");
    if let Err(e) = std::fs::create_dir_all(shared).and_then(|()| std::fs::write(&probe, b"")) {
        notes.push(format!("Sunrise: cannot use {}: {e}", shared.display()));
        return private.to_path_buf();
    }
    let _ = std::fs::remove_file(&probe);
    if !shared.join("options.txt").exists() && private.join("options.txt").exists() {
        match move_player_files(private, shared) {
            Ok(n) => notes.push(format!(
                "Sunrise: moved {n} files and folders to {} (the old copies are in {})",
                shared.display(),
                private.join("moved-to-shared").display()
            )),
            Err(e) => {
                notes.push(format!(
                    "Sunrise: could not move the game folder to {}: {e}; staying in {}",
                    shared.display(),
                    private.display()
                ));
                return private.to_path_buf();
            }
        }
    }
    hide_from_gallery(shared);
    shared.clone()
}

/// Copy the player's files to shared storage, then set the private copies aside.
fn move_player_files(private: &Path, shared: &Path) -> std::io::Result<usize> {
    let present: Vec<&str> = MOVED_TOO
        .iter()
        .chain(PLAYER_FILES)
        .copied()
        .filter(|name| private.join(name).exists())
        .collect();
    for name in &present {
        copy_tree(&private.join(name), &shared.join(name))?;
    }
    let aside = private.join("moved-to-shared");
    std::fs::create_dir_all(&aside)?;
    for name in &present {
        let _ = std::fs::rename(private.join(name), aside.join(name));
    }
    Ok(present.len())
}

/// Copy a file or a folder, checking each file's size (links are left out).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if meta.is_file() {
        std::fs::copy(from, to)?;
        if std::fs::metadata(to)?.len() != meta.len() {
            return Err(std::io::Error::other(format!(
                "{} came out short",
                to.display()
            )));
        }
    }
    Ok(())
}

/// The on-screen keyboard's height in window pixels, from StarlingActivity's insets listener.
static IME_HEIGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// `StarlingActivity.onImeHeight` (packaging/android/java), called on the UI thread.
pub fn set_ime_height(pixels: i32) {
    IME_HEIGHT.store(pixels.max(0) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// How far the on-screen keyboard covers the window from the bottom, in pixels.
pub fn ime_height() -> u32 {
    IME_HEIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// The camera cutout's safe insets in window pixels, from StarlingActivity's insets listener:
/// 16 bits each, left lowest, then top, right and bottom, so a frame never reads half a change.
static SAFE_INSETS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `StarlingActivity.onSafeInsets` (packaging/android/java), called on the UI thread.
pub fn set_safe_insets(insets: [i32; 4]) {
    let packed = insets.iter().rev().fold(0u64, |packed, &pixels| {
        (packed << 16) | pixels.clamp(0, 0xFFFF) as u64
    });
    SAFE_INSETS.store(packed, std::sync::atomic::Ordering::Relaxed);
}

/// How far the camera cutout reaches into the window from each edge, in pixels: left, top,
/// right, bottom (#166). All 0 without a cutout, and before Android 9.
pub fn safe_insets() -> [u32; 4] {
    let packed = SAFE_INSETS.load(std::sync::atomic::Ordering::Relaxed);
    std::array::from_fn(|i| ((packed >> (16 * i)) & 0xFFFF) as u32)
}

/// Start or stop listening to the gyroscope (StarlingActivity.gyroscope); false when the phone
/// has none.
pub fn gyroscope(on: bool) -> bool {
    with_activity(|env, activity| {
        env.call_method(
            activity,
            "gyroscope",
            "(Z)Z",
            &[jni::objects::JValue::Bool(u8::from(on))],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// What the gyroscope turned since the last call (radians about the device's x and y) and the
/// display's rotation (StarlingActivity.takeGyro). Asked every frame, so its array goes with a
/// local frame of its own.
pub fn take_gyro() -> Option<[f32; 3]> {
    with_activity(|env, activity| {
        env.with_local_frame(4, |env| {
            let turned = env.call_method(activity, "takeGyro", "()[F", &[])?.l()?;
            let turned = jni::objects::JFloatArray::from(turned);
            let mut out = [0.0f32; 3];
            env.get_float_array_region(&turned, 0, &mut out)?;
            Ok(out)
        })
    })
}

/// A short buzz of the phone (StarlingActivity.vibrate): the touch controls' feedback.
pub fn vibrate(millis: u32) {
    let millis = jni::objects::JValue::Int(millis.min(1000) as i32);
    with_activity(|env, activity| {
        env.call_method(activity, "vibrate", "(I)V", &[millis])
            .map(drop)
    });
}

/// What the keyboard's editor (TextMirror.java) did, for the game thread to apply in order
/// (game/touch/text_mirror.rs).
pub enum MirrorEvent {
    /// The whole text after an edit, the cursor and the selection's other end in characters,
    /// and the game's update the edit was made on.
    Edit {
        text: String,
        cursor: usize,
        anchor: usize,
        generation: i32,
    },
    /// The keyboard's action key (Send, Done...).
    Action,
    /// A key for the game: Android's KEYCODE_*.
    Key(i32),
}

/// The editor's events, from the UI thread, until the game's next frame.
static MIRROR_EVENTS: std::sync::Mutex<Vec<MirrorEvent>> = std::sync::Mutex::new(Vec::new());

fn mirror_event(event: MirrorEvent) {
    let mut events = MIRROR_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    // Each edit holds the whole text: of a run of them, the last is enough.
    if matches!(event, MirrorEvent::Edit { .. })
        && matches!(events.last(), Some(MirrorEvent::Edit { .. }))
    {
        events.pop();
    }
    events.push(event);
}

/// The editor's events since the last call.
pub fn take_mirror_events() -> Vec<MirrorEvent> {
    std::mem::take(&mut *MIRROR_EVENTS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// `TextMirror.onMirrorEdit`, called on the UI thread.
pub fn mirror_edit(text: String, cursor: i32, anchor: i32, generation: i32) {
    mirror_event(MirrorEvent::Edit {
        text,
        cursor: cursor.max(0) as usize,
        anchor: anchor.max(0) as usize,
        generation,
    });
}

/// `TextMirror.onMirrorAction`, called on the UI thread.
pub fn mirror_action() {
    mirror_event(MirrorEvent::Action);
}

/// `TextMirror.onMirrorKey`, called on the UI thread.
pub fn mirror_key(code: i32) {
    mirror_event(MirrorEvent::Key(code));
}

/// The text field in the keyboard's editor: shown, focused and the keyboard up
/// (StarlingActivity.showTextMirror), or told the field's own change (updateTextMirror).
/// Positions are in characters, -1 to keep the editor's; `max` 0 is no limit.
pub fn text_mirror(
    show: bool,
    text: &str,
    cursor: i32,
    anchor: i32,
    max: i32,
    flags: i32,
    generation: i32,
) {
    use jni::objects::JValue;
    let method = if show {
        "showTextMirror"
    } else {
        "updateTextMirror"
    };
    with_activity(|env, activity| {
        let text = env.new_string(text)?;
        let called = env.call_method(
            activity,
            method,
            "(Ljava/lang/String;IIIII)V",
            &[
                JValue::Object(&text),
                JValue::Int(cursor),
                JValue::Int(anchor),
                JValue::Int(max),
                JValue::Int(flags),
                JValue::Int(generation),
            ],
        );
        // A thread attached before the call stays attached, and keeps its local references.
        env.delete_local_ref(text)?;
        called.map(drop)
    });
}

/// The keyboard and its editor put away (StarlingActivity.hideTextMirror).
pub fn hide_text_mirror() {
    with_activity(|env, activity| {
        env.call_method(activity, "hideTextMirror", "()V", &[])
            .map(drop)
    });
}

/// Controllers, the mouse and the keyboard: what winit's Android backend makes touches of or drops
/// (a pad's sticks become a finger, its buttons unknown keys; the mouse's hover, wheel and buttons
/// are lost), taken from each input event before it does (`set_input_hook`, third_party/winit).
mod input {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};
    use sunrise_client::{
        gamepad::{
            PadState,
            android::{self as pad, AndroidPads, Axes},
        },
        input_mode,
    };
    use winit::event::MouseButton;
    use winit::platform::android::activity::{
        InputStatus,
        input::{Axis, InputEvent, KeyAction, KeyEvent, MotionAction, MotionEvent},
    };

    /// `InputDevice.SOURCE_MOUSE` and `SOURCE_MOUSE_RELATIVE` (the captured pointer's) without
    /// their class bits.
    const SOURCE_MOUSE: u32 = 0x2000;
    const SOURCE_MOUSE_RELATIVE: u32 = 0x0002_0000;
    /// `MotionEvent.BUTTON_PRIMARY`, `_SECONDARY` and `_TERTIARY`. The back and forward buttons
    /// are left to Android, which makes the Back and Forward keys of them.
    const BUTTONS: [(u32, MouseButton); 3] = [
        (1, MouseButton::Left),
        (2, MouseButton::Right),
        (4, MouseButton::Middle),
    ];
    /// `KeyEvent.KEYCODE_BACK`.
    const KEYCODE_BACK: i32 = 4;
    /// The right button's bit in `BUTTONS`.
    const RIGHT_BUTTON: u32 = input_mode::RIGHT_BUTTON;
    /// The most mouse events kept for a game that is not reading them (a save on quit).
    const MOUSE_QUEUE: usize = 512;

    /// What a mouse did, for the game's next loop iteration (game/input_mode.rs).
    pub enum MouseEvent {
        /// The pointer moved to this window position, in pixels.
        Moved(f64, f64),
        Button(MouseButton, bool),
        /// The wheel, in lines: winit's `LineDelta` (right and up positive).
        Wheel(f32, f32),
        /// How far the mouse went, in pixels, right and down positive: the view turns by it
        /// while the game holds the pointer.
        Motion(f64, f64),
    }

    struct Mouse {
        /// The game reads the mouse's events (from its first loop iteration): before, the loading
        /// screen gets them as winit makes them, as a finger.
        taken: bool,
        events: Vec<MouseEvent>,
        /// The buttons held, as the game was told.
        buttons: u32,
        /// Those of them the last motion event said.
        reported: u32,
        /// The mouse's Back key is down: the right button, on the phones that send it so.
        back: bool,
        at: Option<(f32, f32)>,
    }

    static PADS: Mutex<AndroidPads> = Mutex::new(AndroidPads::new());
    static MOUSE: Mutex<Mouse> = Mutex::new(Mouse {
        taken: false,
        events: Vec::new(),
        buttons: 0,
        reported: 0,
        back: false,
        at: None,
    });
    /// A physical keyboard's key went down since the game last asked.
    static KEYBOARD_USED: AtomicBool = AtomicBool::new(false);

    /// The hook: the events taken are answered as handled; the others go on to winit.
    pub(super) fn hook(event: &InputEvent<'_>) -> Option<InputStatus> {
        match event {
            InputEvent::KeyEvent(key) => key_input(key),
            InputEvent::MotionEvent(motion) => motion_input(motion),
            _ => None,
        }
    }

    fn key_input(key: &KeyEvent<'_>) -> Option<InputStatus> {
        let source: u32 = key.source().into();
        let code = u32::from(key.key_code()) as i32;
        let down = match key.action() {
            KeyAction::Down => true,
            KeyAction::Up => false,
            _ => return None,
        };
        if let Some(button) = pad::pad_key(source, code) {
            let mut pads = PADS.lock().unwrap_or_else(|e| e.into_inner());
            pads.key(key.device_id(), button, down);
            return Some(InputStatus::Handled);
        }
        // Some phones (a Realme 3's Android 10, #994) send a mouse's right button as the Back key,
        // which opened the pause menu instead of placing a block: as SDL does, a Back key that
        // comes from a mouse is its right button. The button's state keeps one press each way, so
        // a phone that also reports it in the motion's buttons doesn't press it twice, and a move
        // whose buttons don't say it leaves it held (`mouse_buttons`: #1513, #1458). While the
        // game holds the pointer, Android gives the key the captured mouse's source (#1260, #1381).
        if code == KEYCODE_BACK && source & (SOURCE_MOUSE | SOURCE_MOUSE_RELATIVE) != 0 {
            let mut mouse = MOUSE.lock().unwrap_or_else(|e| e.into_inner());
            if mouse.taken {
                mouse.back = down;
                let held = input_mode::mouse_buttons(mouse.reported, down);
                if (held ^ mouse.buttons) & RIGHT_BUTTON != 0 {
                    mouse.buttons = held;
                    if mouse.events.len() < MOUSE_QUEUE {
                        mouse
                            .events
                            .push(MouseEvent::Button(MouseButton::Right, down));
                    }
                }
                return Some(InputStatus::Handled);
            }
        }
        // winit turns it into a key event as on a computer; this only notes the keyboard in use.
        if down && input_mode::android_keyboard(source, key.device_id(), key.scan_code(), code) {
            KEYBOARD_USED.store(true, Ordering::Relaxed);
        }
        None
    }

    fn motion_input(motion: &MotionEvent<'_>) -> Option<InputStatus> {
        let source: u32 = motion.source().into();
        if pad::joystick(source) {
            if motion.pointer_count() > 0 {
                let pointer = motion.pointer_at_index(0);
                let axis = |a| pointer.axis_value(a);
                let axes = Axes {
                    x: axis(Axis::X),
                    y: axis(Axis::Y),
                    z: axis(Axis::Z),
                    rz: axis(Axis::Rz),
                    hat_x: axis(Axis::HatX),
                    hat_y: axis(Axis::HatY),
                    ltrigger: axis(Axis::Ltrigger),
                    rtrigger: axis(Axis::Rtrigger),
                    brake: axis(Axis::Brake),
                    gas: axis(Axis::Gas),
                };
                let mut pads = PADS.lock().unwrap_or_else(|e| e.into_inner());
                pads.motion(motion.device_id(), axes);
            }
            return Some(InputStatus::Handled);
        }
        let relative = source & SOURCE_MOUSE_RELATIVE != 0;
        if source & SOURCE_MOUSE == 0 && !relative {
            return None;
        }
        let mut mouse = MOUSE.lock().unwrap_or_else(|e| e.into_inner());
        if !mouse.taken {
            return None;
        }
        if motion.pointer_count() == 0 {
            return Some(InputStatus::Handled);
        }
        let mut events = Vec::new();
        let pointer = motion.pointer_at_index(0);
        // Where the pointer was before this event, for a mouse that reports no relative motion.
        let before = mouse.at;
        let at = (pointer.x(), pointer.y());
        if !relative && motion.action() == MotionAction::HoverExit {
            // It comes back somewhere else: nothing is measured across the gap.
            mouse.at = None;
        } else if !relative && mouse.at != Some(at) {
            mouse.at = Some(at);
            events.push(MouseEvent::Moved(f64::from(at.0), f64::from(at.1)));
        }
        // How far the mouse went, the moves batched into the event before it too: captured, its
        // x and y; free, its RELATIVE_X and RELATIVE_Y (the pointer's own, accelerated), which
        // turn the view while the game holds a pointer Android has not captured (yet).
        let (x, y) = if relative {
            (Axis::X, Axis::Y)
        } else {
            (Axis::RelativeX, Axis::RelativeY)
        };
        let (mut dx, mut dy) = (pointer.axis_value(x), pointer.axis_value(y));
        for earlier in pointer.history() {
            dx += earlier.axis_value(x);
            dy += earlier.axis_value(y);
        }
        // A mouse whose events carry no RELATIVE_X/Y moves by its pointer instead.
        if !relative
            && matches!(
                motion.action(),
                MotionAction::Move | MotionAction::HoverMove
            )
        {
            (dx, dy) = input_mode::free_mouse_motion((dx, dy), before, at);
        }
        if dx != 0.0 || dy != 0.0 {
            events.push(MouseEvent::Motion(f64::from(dx), f64::from(dy)));
        }
        if motion.action() == MotionAction::Scroll {
            let right = pointer.axis_value(Axis::Hscroll);
            let up = pointer.axis_value(Axis::Vscroll);
            if right != 0.0 || up != 0.0 {
                // winit's wheel moves the content: right is negative.
                events.push(MouseEvent::Wheel(-right, up));
            }
        }
        mouse.reported = motion.button_state().0;
        let buttons = input_mode::mouse_buttons(mouse.reported, mouse.back);
        for (bit, button) in BUTTONS {
            if (buttons ^ mouse.buttons) & bit != 0 {
                events.push(MouseEvent::Button(button, buttons & bit != 0));
            }
        }
        mouse.buttons = buttons;
        if mouse.events.len() + events.len() <= MOUSE_QUEUE {
            mouse.events.append(&mut events);
        }
        Some(InputStatus::Handled)
    }

    /// The active controller's device id and state, `None` before one was used.
    pub fn pad_state() -> Option<(i32, PadState)> {
        PADS.lock().unwrap_or_else(|e| e.into_inner()).active()
    }

    /// The mouse's events since the last call; the game reads the mouse from the first.
    pub fn take_mouse_events() -> Vec<MouseEvent> {
        let mut mouse = MOUSE.lock().unwrap_or_else(|e| e.into_inner());
        mouse.taken = true;
        std::mem::take(&mut mouse.events)
    }

    /// Whether a physical keyboard's key went down since the last call.
    pub fn keyboard_used() -> bool {
        KEYBOARD_USED.swap(false, Ordering::Relaxed)
    }
}

pub use input::{MouseEvent, keyboard_used, pad_state, take_mouse_events};

/// Android took the captured pointer back while the game held it (StarlingActivity).
static POINTER_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `StarlingActivity.onPointerCaptureLost`, called on the UI thread.
pub fn note_pointer_capture_lost() {
    POINTER_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether Android took the captured pointer back since the last call (focus lost, the system's
/// own shortcut).
pub fn pointer_capture_lost() -> bool {
    POINTER_LOST.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Capture the mouse for the game's mouse look, or let it go (StarlingActivity.capturePointer):
/// captured, its moves come as relative motion and its pointer hides.
pub fn capture_pointer(capture: bool) {
    with_activity(|env, activity| {
        env.call_method(
            activity,
            "capturePointer",
            "(Z)V",
            &[jni::objects::JValue::Bool(u8::from(capture))],
        )
        .map(drop)
    });
}

/// A controller's maker, its USB vendor id (StarlingActivity.padVendor), for its button pictures.
pub fn pad_vendor(device: i32) -> Option<u16> {
    with_activity(|env, activity| {
        env.call_method(
            activity,
            "padVendor",
            "(I)I",
            &[jni::objects::JValue::Int(device)],
        )?
        .i()
    })
    .and_then(|vendor| u16::try_from(vendor).ok())
    .filter(|vendor| *vendor != 0)
}

/// A controller's name (StarlingActivity.padName), for the log; `None` once it is gone.
pub fn pad_name(device: i32) -> Option<String> {
    with_activity(|env, activity| {
        let name = env
            .call_method(
                activity,
                "padName",
                "(I)Ljava/lang/String;",
                &[jni::objects::JValue::Int(device)],
            )?
            .l()?;
        if name.is_null() {
            return Ok(None);
        }
        Ok(Some(String::from(env.get_string(&name.into())?)))
    })
    .flatten()
}

/// Vibrate a controller for `millis` ms, its heavy motor at `strong` and its light one at `weak`
/// (0 to 255): StarlingActivity.vibratePad.
pub fn vibrate_pad(device: i32, millis: i32, strong: i32, weak: i32) {
    use jni::objects::JValue;
    with_activity(|env, activity| {
        env.call_method(
            activity,
            "vibratePad",
            "(IIII)V",
            &[
                JValue::Int(device),
                JValue::Int(millis),
                JValue::Int(strong),
                JValue::Int(weak),
            ],
        )
        .map(drop)
    });
}

/// The activity, for the event loop (`EventLoopBuilderExtAndroid::with_android_app`).
pub fn android_app() -> AndroidApp {
    APP.get().expect("android_main sets the app first").clone()
}

/// The command line the desktop binary would get, without the program name.
pub fn args() -> Vec<String> {
    ARGS.get().cloned().unwrap_or_default()
}

/// The game's command line and environment: `--resources` in the app's private files `private`,
/// then `sunrise-args.txt` there (written over adb for tests), which may override it: one argument
/// per line, or `NAME=value` for an environment variable (`SUNRISE_GPU_CULL=0`, `WGPU_BACKEND=...`).
fn command_line(private: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let mut args = vec![
        "--resources".to_owned(),
        private.join("resources").display().to_string(),
    ];
    let mut env = Vec::new();
    let text = std::fs::read_to_string(private.join("sunrise-args.txt")).unwrap_or_default();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_once('=') {
            Some((name, value))
                if !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') =>
            {
                env.push((name.to_owned(), value.to_owned()))
            }
            _ => args.push(line.to_owned()),
        }
    }
    (args, env)
}

/// A warning in logcat, for the library's entry points (android_lib.rs), which run before the
/// game's logger.
pub fn warn(message: &str) {
    logcat(log::Level::Warn, message);
}

/// The game's console lines in logcat, under the tag `starling`.
fn logcat(level: log::Level, message: &str) {
    use std::ffi::CString;
    let priority = match level {
        log::Level::Error => 6,
        log::Level::Warn => 5,
        log::Level::Info => 4,
        log::Level::Debug => 3,
        log::Level::Trace => 2,
    };
    let tag = c"starling";
    for line in message.lines() {
        let Ok(text) = CString::new(line.replace('\0', " ")) else {
            continue;
        };
        // SAFETY: both pointers are NUL-terminated strings that outlive the call.
        unsafe { __android_log_write(priority, tag.as_ptr(), text.as_ptr()) };
    }
}

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(
        priority: std::ffi::c_int,
        tag: *const std::ffi::c_char,
        text: *const std::ffi::c_char,
    ) -> std::ffi::c_int;
}

/// bionic's `struct mallinfo`: every field a `size_t`.
#[repr(C)]
struct Mallinfo {
    arena: usize,
    ordblks: usize,
    smblks: usize,
    hblks: usize,
    hblkhd: usize,
    usmblks: usize,
    fsmblks: usize,
    /// Bytes allocated and not freed.
    uordblks: usize,
    fordblks: usize,
    keepcost: usize,
}

unsafe extern "C" {
    fn mallinfo() -> Mallinfo;
    fn dlopen(filename: *const std::ffi::c_char, flags: std::ffi::c_int) -> *mut std::ffi::c_void;
    fn dlsym(
        handle: *mut std::ffi::c_void,
        symbol: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_void;
}

/// The native heap in use (the Stats overlay's `heap`).
fn heap_bytes() -> Option<u64> {
    // SAFETY: mallinfo takes nothing and returns a plain struct.
    Some(unsafe { mallinfo() }.uordblks as u64)
}

/// The NDK's thermal API (AThermal, Android 11; the headroom Android 12), looked up at run time
/// so the library still loads on Android 8.
struct Thermal {
    manager: usize,
    status: Option<unsafe extern "C" fn(usize) -> std::ffi::c_int>,
    headroom: Option<unsafe extern "C" fn(usize, std::ffi::c_int) -> f32>,
}

fn thermal() -> Option<&'static Thermal> {
    static THERMAL: OnceLock<Option<Thermal>> = OnceLock::new();
    THERMAL
        .get_or_init(|| {
            // SAFETY: dlopen and dlsym get NUL-terminated names; each symbol found is cast to the
            // signature the NDK headers give it (thermal.h), and the manager it acquires lives
            // for the process.
            unsafe {
                let lib = dlopen(c"libandroid.so".as_ptr(), 2 /* RTLD_NOW */);
                if lib.is_null() {
                    return None;
                }
                let acquire = dlsym(lib, c"AThermal_acquireManager".as_ptr());
                if acquire.is_null() {
                    return None;
                }
                let acquire: unsafe extern "C" fn() -> usize = std::mem::transmute(acquire);
                let manager = acquire();
                if manager == 0 {
                    return None;
                }
                let symbol = |name: &std::ffi::CStr| {
                    let s = dlsym(lib, name.as_ptr());
                    (!s.is_null()).then_some(s)
                };
                Some(Thermal {
                    manager,
                    status: symbol(c"AThermal_getCurrentThermalStatus")
                        .map(|s| std::mem::transmute(s)),
                    headroom: symbol(c"AThermal_getThermalHeadroom")
                        .map(|s| std::mem::transmute(s)),
                })
            }
        })
        .as_ref()
}

fn thermal_status() -> Option<i32> {
    let t = thermal()?;
    // SAFETY: the function and the manager came from the NDK (`thermal`).
    t.status.map(|f| unsafe { f(t.manager) })
}

fn thermal_headroom() -> Option<f32> {
    let t = thermal()?;
    // SAFETY: as `thermal_status`. The forecast is for 10 s ahead; NaN when asked too often.
    t.headroom
        .map(|f| unsafe { f(t.manager, 10) })
        .filter(|h| h.is_finite())
}

/// Functions of libandroid.so newer than Android 8, looked up at run time like `thermal`.
struct FrameHints {
    /// ADPF's performance hint (Android 13): the manager's session for the render thread.
    create: Option<unsafe extern "C" fn(usize, *const i32, usize, i64) -> usize>,
    manager: usize,
    update: Option<unsafe extern "C" fn(usize, i64) -> std::ffi::c_int>,
    report: Option<unsafe extern "C" fn(usize, i64) -> std::ffi::c_int>,
    /// ANativeWindow_setFrameRate (Android 11).
    set_frame_rate: Option<unsafe extern "C" fn(*mut std::ffi::c_void, f32, i8) -> i32>,
}

fn frame_hints() -> &'static FrameHints {
    static HINTS: OnceLock<FrameHints> = OnceLock::new();
    HINTS.get_or_init(|| {
        // SAFETY: as `thermal`: NUL-terminated names, each symbol cast to its signature in the
        // NDK headers (performance_hint.h, native_window.h); the manager lives for the process.
        unsafe {
            let lib = dlopen(c"libandroid.so".as_ptr(), 2 /* RTLD_NOW */);
            let symbol = |name: &std::ffi::CStr| {
                let s = if lib.is_null() {
                    std::ptr::null_mut()
                } else {
                    dlsym(lib, name.as_ptr())
                };
                (!s.is_null()).then_some(s)
            };
            let manager = symbol(c"APerformanceHint_getManager")
                .map(|f| {
                    std::mem::transmute::<*mut std::ffi::c_void, unsafe extern "C" fn() -> usize>(
                        f,
                    )()
                })
                .unwrap_or(0);
            FrameHints {
                create: symbol(c"APerformanceHint_createSession").map(|s| std::mem::transmute(s)),
                manager,
                update: symbol(c"APerformanceHint_updateTargetWorkDuration")
                    .map(|s| std::mem::transmute(s)),
                report: symbol(c"APerformanceHint_reportActualWorkDuration")
                    .map(|s| std::mem::transmute(s)),
                set_frame_rate: symbol(c"ANativeWindow_setFrameRate")
                    .map(|s| std::mem::transmute(s)),
            }
        }
    })
}

unsafe extern "C" {
    fn gettid() -> i32;
    fn _exit(status: std::ffi::c_int) -> !;
}

/// The display's fastest refresh rate, asked of the activity once (0: unknown, no preference).
fn max_refresh_rate() -> f32 {
    static RATE: OnceLock<f32> = OnceLock::new();
    *RATE.get_or_init(|| {
        with_activity(|env, activity| env.call_method(activity, "maxRefreshRate", "()F", &[])?.f())
            .unwrap_or(0.0)
    })
}

/// The render thread's hint session, its target, and the window and rate last voted for.
#[derive(Default)]
struct HintState {
    session: usize,
    session_attempted: bool,
    target_ns: i64,
    window: usize,
    voted: f32,
}

thread_local! {
    static HINT_STATE: std::cell::RefCell<HintState> = std::cell::RefCell::default();
}

/// Starling, for measuring: `STARLING_ADPF=off` makes no hint session; `STARLING_ADPF_TARGET_US=<n>` is the
/// target with no frame cap (else a 120 Hz frame's).
fn adpf_switch() -> (bool, Option<i64>) {
    static SWITCH: OnceLock<(bool, Option<i64>)> = OnceLock::new();
    *SWITCH.get_or_init(|| {
        let on = std::env::var("STARLING_ADPF").as_deref() != Ok("off");
        let target = std::env::var("STARLING_ADPF_TARGET_US")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|&us| us > 0);
        log::info!(
            "Starling: ADPF {} (uncapped target {target:?} us)",
            if on { "on" } else { "off" }
        );
        (on, target)
    })
}

/// Tell Android about a frame the render thread finished: its CPU time against the time the
/// frame cap allows (ADPF), so the scheduler raises the clock or moves the thread to a bigger
/// core when a tick makes a frame late, rather than following a load average; and the frame
/// cap as the display's refresh rate, so a 60 FPS cap gets a 60 Hz screen (every frame shown
/// as long) instead of a 120 Hz one alternating one and two refreshes. `fps_limit` 260 and up
/// is no cap.
pub fn frame_hint(cpu: std::time::Duration, fps_limit: i32) {
    let hints = frame_hints();
    let cap = (fps_limit < 260).then(|| fps_limit.clamp(10, 240));
    let target_ns = match (cap, adpf_switch().1) {
        (None, Some(us)) => us * 1000,
        _ => 1_000_000_000 / i64::from(cap.unwrap_or(120)),
    };
    HINT_STATE.with_borrow_mut(|state| {
        if !state.session_attempted
            && adpf_switch().0
            && hints.manager != 0
            && let Some(create) = hints.create
        {
            // Some Android builds expose ADPF but reject sessions. Do not retry every frame.
            state.session_attempted = true;
            // SAFETY: the manager came from APerformanceHint_getManager; one thread id, this one.
            state.session = unsafe {
                let tid = gettid();
                create(hints.manager, &tid, 1, target_ns)
            };
            state.target_ns = target_ns;
        }
        if state.session != 0 {
            // SAFETY: a session this thread created, never closed.
            unsafe {
                if state.target_ns != target_ns
                    && let Some(update) = hints.update
                {
                    update(state.session, target_ns);
                    state.target_ns = target_ns;
                }
                if let Some(report) = hints.report {
                    report(state.session, (cpu.as_nanos() as i64).max(1));
                }
            }
        }
        let Some(window) = android_app().native_window() else {
            return;
        };
        // No cap: the screen's fastest rate (Android's own choice may stay at 60 Hz).
        let rate = cap.map_or_else(max_refresh_rate, |c| c as f32);
        let ptr = window.ptr().as_ptr() as usize;
        if (state.window, state.voted) != (ptr, rate) {
            if let Some(set_frame_rate) = hints.set_frame_rate {
                // SAFETY: the window is held for the call; 0 is
                // ANATIVEWINDOW_FRAME_RATE_COMPATIBILITY_DEFAULT, and a rate of 0 is no
                // preference.
                unsafe { set_frame_rate(ptr as *mut std::ffi::c_void, rate, 0) };
            }
            // The window's preferred display mode too: some phones (#1346, a OnePlus) keep a
            // game at 60 Hz whatever the frame rate vote says.
            with_activity(|env, activity| {
                env.call_method(
                    activity,
                    "preferRefreshRate",
                    "(F)V",
                    &[jni::objects::JValue::Float(rate)],
                )
                .map(drop)
            });
            state.window = ptr;
            state.voted = rate;
        }
    });
}

/// What the process's start-up ([`main`]) needs from sunrise-client, above the game, which starts
/// it (android_start.rs).
pub struct Start {
    /// What the desktop's official executable registers before the game starts (Play with
    /// Friends), once the environment is set.
    pub register: fn(),
    /// Installs what the engine needs from the platform before it starts (android_lib.rs).
    pub platform: fn() -> Result<(), String>,
    /// `entry::set_after_log`: runs once the game's log is open.
    pub set_after_log: fn(Box<dyn FnOnce() + Send>),
    /// Starts the game as the desktop binary does (`entry::prepare`, then android_lib.rs's start
    /// with the code mods the phone loads).
    pub start: fn(),
}

/// Whether `android_main` ran in this process already: a second run ends the process
/// (see [`main`]).
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The process's start-up, from the cdylib's `android_main`: the game folder, the environment
/// (`SUNRISE_HOME`, `SUNRISE_PRIVATE`, `sunrise-args.txt`'s), the platform hooks, then the game as
/// the desktop binary starts it (`entry::start`), and the activity's end.
/// `platform` installs what the engine needs from the platform before it starts, and `start` starts
/// it with the code mods the phone loads (android_lib.rs).
pub fn main(app: AndroidApp, hooks: Start) {
    // winit's event loop is made once a process. Android can start a new activity in a process
    // the game is ending (a restart into a world with other mods did: "EventLoop can't be
    // recreated", reported as a crash): end it at once, and the activity's next start is fresh.
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        logcat(
            log::Level::Info,
            "a second start in a process the game ran in: ending it",
        );
        // SAFETY: ends the process at once, as the end of the first run does.
        unsafe { _exit(0) }
    }
    crate::telemetry::mark_start();
    // The app's own files: resources, caches, the import inbox, test arguments.
    let private: PathBuf = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/sunrise"));
    let _ = std::fs::create_dir_all(&private);
    let mut notes = Vec::new();
    let folder = game_folder(&private, &mut notes);
    // Horizon Android's launcher, or the game in the instance it chose: one of them a process.
    let chosen = crate::ha_launcher::start(&private, &folder);
    let home = match &chosen {
        crate::ha_launcher::Start::Game(instance) => instance.clone(),
        crate::ha_launcher::Start::Launcher => folder.clone(),
    };
    let in_game = matches!(chosen, crate::ha_launcher::Start::Game(_));
    IN_GAME.store(in_game, std::sync::atomic::Ordering::Relaxed);
    // A profile made since `game_folder` looked (the launcher makes its folder): its own folders
    // stay out of the gallery from this start.
    if home != folder
        && SHARED_FOLDER
            .get()
            .is_some_and(|shared| home.starts_with(shared))
    {
        hide_from_gallery(&home);
    }
    // Starling: what an earlier Starling (on Horizon) kept under Horizon's names, before anything
    // reads the settings: the test arguments next, then the launcher's or the game's own.
    let adopted = [adopt_horizon_names(&home), adopt_horizon_names(&private)].concat();
    let (args, env) = command_line(&private);
    // SAFETY: no other thread of ours runs yet; the game reads these from its threads afterwards.
    unsafe {
        std::env::set_var("SUNRISE_HOME", &home);
        std::env::set_var("SUNRISE_PRIVATE", &private);
        for (name, value) in &env {
            std::env::set_var(name, value);
        }
        // Starling is not Sunrise: no live count ping to Sunrise's telemetry server (and no
        // other sending) unless the test arguments ask; a phone has no Discord to show to.
        for (name, value) in [
            ("SUNRISE_TELEMETRY_URL", "off"),
            ("SUNRISE_NO_DISCORD", "1"),
        ] {
            if std::env::var_os(name).is_none() {
                std::env::set_var(name, value);
            }
        }
    }
    // Starling: what the desktop's official executable registers (Play with Friends).
    (hooks.register)();
    if let Err(e) = std::env::set_current_dir(&home) {
        logcat(
            log::Level::Error,
            &format!("Sunrise: cannot enter {}: {e}", home.display()),
        );
    }
    logging::set_console(logcat);
    crate::system_stats::set_probes(crate::system_stats::Probes {
        heap_bytes,
        thermal_status,
        thermal_headroom,
    });
    crate::platform::set(crate::platform::Hooks {
        open_folder,
        pick_file,
        pick_file_for_deepseek,
        clipboard_get,
        clipboard_set,
        open_link,
        seal: seal_secret,
        open: open_secret,
        library_dir,
        asset,
        keep_working,
    });
    sunrise_protocol::set_name_servers(dns_servers);
    let _ = ARGS.set(args.clone());
    let _ = APP.set(app);
    // Starling: before the settings or the launcher read their start markers.
    let _ = sunrise_client::graphics::EXIT_AFTER.set(exit_after);
    if !in_game {
        // The launcher's log is its own, so the game's last one stays for the diagnostics.
        logging::init(&private.join("launcher"), "Launcher");
        log::info!(
            "Starling's launcher: game folder {}, private files {}",
            folder.display(),
            private.display()
        );
        for note in notes.iter().chain(&adopted) {
            log::info!("{note}");
        }
        winit::platform::android::set_input_hook(input::hook);
        crate::ha_launcher::run(android_app(), folder);
        finish_and_exit()
    }
    crate::ha_launcher::game_started(&folder);
    if let Err(error) =
        crate::diagnostics::initialize(&private, serde_json::json!({"abi":std::env::consts::ARCH}))
    {
        log::warn!("Could not initialize diagnostics: {error}");
    }
    crate::diagnostics::collect_exits(&private);
    // A chosen custom GPU driver replaces the system's libvulkan before anything loads Vulkan
    // (#470). Its report waits for the log: none runs yet.
    let _ = GPU_DRIVER_NOTES.set(load_custom_driver());
    (hooks.set_after_log)(Box::new(move || {
        for line in &adopted {
            log::info!("{line}");
        }
        if let Some(driver_notes) = GPU_DRIVER_NOTES.get() {
            for (level, message) in driver_notes {
                log::log!(*level, "{message}");
            }
        }
        log::info!(
            "Sunrise: Android, game folder {}, private files {}, arguments {args:?}, environment {env:?}",
            home.display(),
            private.display()
        );
        for note in notes {
            log::info!("{note}");
        }
        // Read from the APK's assets, which the app above opens.
        crate::preparer::put_shader_pack(&home);
        // The saved Microsoft sign-in renews while the game loads.
        crate::accounts::resume();
        winit::platform::android::set_input_hook(input::hook);
    }));
    // The engine's seal, the mods' instrumentation and platform socket, before anything registers.
    if let Err(error) = (hooks.platform)() {
        panic!("Sunrise: {error}");
    }
    crate::preparer::remove_wasm_std();
    (hooks.start)();
    finish_and_exit()
}

/// The end of the game's run, normal or not. Quit leaves the activity alive, and Android starts
/// again an app whose process ends under its top activity, as after a crash: finish it, and its
/// onDestroy ends the process.
pub fn finish_and_exit() -> ! {
    crate::performance::stop();
    crate::diagnostics::finish();
    // The Launcher button: the app starts again into the launcher once this process is gone.
    if crate::ha_launcher::launcher_next() {
        let _ = call_restart(&sunrise_client::lang::get_or(
            "starling.restart.launcher",
            "Opening the launcher…",
        ));
    } else {
        with_activity(|env, activity| env.call_method(activity, "finish", "()V", &[]).map(drop));
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    // Else, or once the activity is gone: Android may keep the process and start a new activity
    // in it, but winit's event loop cannot be made twice in one process, so end it and the next
    // launch is a fresh one. `_exit`, not `exit`: the C library's exit handlers tear down mutexes
    // that the app's Java threads (hwui) still use, and the process would abort instead.
    // SAFETY: ends the process at once; the log was flushed before.
    unsafe { _exit(0) }
}

/// Ends the process at once, without the C library's exit handlers (`_exit`): for a start that
/// can't go on, once what it had to write is written and closed (sunrise-client-gameplay's
/// `native_libs_refused`, whose crate has no unsafe code).
pub fn exit_now(code: i32) -> ! {
    // SAFETY: ends the process; the caller has nothing left to do in it.
    unsafe { _exit(code) }
}

/// Shares only a finished diagnostic ZIP through the existing read-only provider.
pub fn share_diagnostic(name: &str) -> bool {
    with_activity(|env, activity| {
        let value = env.new_string(name)?;
        env.call_method(
            activity,
            "shareDiagnostic",
            "(Ljava/lang/String;)V",
            &[jni::objects::JValue::Object(&value)],
        )
        .map(drop)
    })
    .is_some()
}

/// Independent recovery process: only filesystem/JNI diagnostics, never a renderer.
pub fn recovery_report(
    env: &mut jni::JNIEnv<'_>,
    activity: &jni::objects::JObject<'_>,
    private: &Path,
    game: &Path,
    export: bool,
) -> Result<String, String> {
    let (args, _) = command_line(private);
    let value = |flag: &str| {
        args.windows(2).find(|pair| pair[0] == flag).map(|pair| {
            let path = PathBuf::from(&pair[1]);
            if path.is_absolute() {
                path
            } else {
                game.join(path)
            }
        })
    };
    // The instance the game played in: a profile past the first has its logs in its own folder.
    let player = value("--player-dir")
        .or_else(|| value("--home"))
        .unwrap_or_else(|| crate::ha_launcher::chosen_instance(game));
    if export {
        // Exit history can be unavailable on an older Android; logs remain exportable.
        if let Err(error) = crate::diagnostics::recovery_exits(private, env, activity) {
            let _ = std::fs::write(
                private.join("performance/android-exits.json"),
                serde_json::json!({"schema":2,"collection_status":"failed","error":error})
                    .to_string(),
            );
        }
        crate::diagnostics::export_from(private, &player)
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
    } else {
        crate::diagnostics::tail(&player.join("logs/latest.log"), 32 * 1024)
            .map(|data| crate::diagnostics::redact(&String::from_utf8_lossy(&data)))
            .map_err(|e| e.to_string())
    }
}

pub fn open_recovery() {
    with_activity(|env, activity| {
        env.call_method(activity, "openDiagnostics", "()V", &[])
            .map(drop)
    });
}

/// Starling: the files and folders of `dir` an earlier Starling kept under Horizon's names
/// (`horizon-touch.json`, `horizon-mods.txt`, `horizon-mods/`...), copied to the names this game
/// reads (`sunrise-...`) where those are not there yet: settings, the touch layout, the mods' list
/// and the mods themselves, which were Horizon packages and are made Sunrise's on the way
/// (`sunrise_mod_package::horizon`). The old ones stay, for a player who goes back. Returns what
/// it did, for the log.
fn adopt_horizon_names(dir: &std::path::Path) -> Vec<String> {
    let mut notes = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return notes;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(rest) = name
            .strip_prefix("horizon")
            .filter(|rest| rest.starts_with(['-', '_']))
        else {
            continue;
        };
        // A leftover of a test or of a backup is no setting.
        if rest.contains(".before-") || rest.contains(".test-") {
            continue;
        }
        let to = dir.join(format!("sunrise{rest}"));
        if to.exists() {
            continue;
        }
        let from = entry.path();
        if from.is_file() {
            match std::fs::copy(&from, &to) {
                Ok(_) => notes.push(format!("Starling: {name} read as sunrise{rest}")),
                Err(e) => notes.push(format!("Starling: {name} could not be copied: {e}")),
            }
        } else if matches!(rest, "-mods" | "-native-mods") {
            let mut mods = 0;
            if std::fs::create_dir_all(&to).is_ok()
                && let Ok(files) = std::fs::read_dir(&from)
            {
                for file in files.flatten().filter(|f| f.path().is_file()) {
                    let mut target = to.join(file.file_name());
                    if target.extension().is_some_and(|e| e == "hmod") {
                        target.set_extension("smod");
                    }
                    if std::fs::copy(file.path(), &target).is_err() {
                        continue;
                    }
                    if sunrise_mod_package::horizon::holds(&target)
                        && let Err(e) = sunrise_mod_package::horizon::adopt(&target)
                    {
                        notes.push(format!("Starling: {e}"));
                    }
                    mods += 1;
                }
            }
            notes.push(format!(
                "Starling: {mods} mods of {name} brought to sunrise{rest}"
            ));
        }
    }
    notes
}
