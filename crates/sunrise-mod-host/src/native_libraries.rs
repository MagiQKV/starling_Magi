//! Checked, process-lifetime native library loading.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{ffi::CStr, path::Path};
#[path = "native_libraries/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
use sunrise_mod_package::library_identity::LibraryIdentity;

/// Commit used for the pinned SDK ABI; `dev` for a build that names none.
pub const GAME_BUILD_ID: &str = env!("SUNRISE_GAME_BUILD_ID");
/// Compiler release used for the pinned Rust ABI.
pub const RUSTC_VERSION: &str = env!("SUNRISE_RUSTC_VERSION");

#[derive(Deserialize)]
struct Record {
    libraries: Vec<Library>,
}
#[derive(Deserialize)]
struct Library {
    file: String,
    sha256: String,
    #[serde(rename = "mod")]
    id: String,
    identity: String,
}

/// The shared libraries an image needs: the dynamic section's `DT_NEEDED` entries on ELF, the
/// imported libraries on Mach-O and PE.
fn needed_libraries(bytes: &[u8]) -> Result<Vec<String>, String> {
    use object::Object;
    let file = object::File::parse(bytes).map_err(|e| e.to_string())?;
    #[cfg(all(unix, not(target_os = "macos")))]
    if let object::File::Elf64(_) = &file {
        use object::read::elf::{Dyn, ElfFile64};
        let elf = ElfFile64::<object::Endianness>::parse(bytes).map_err(|e| e.to_string())?;
        let endian = elf.endian();
        let Some((entries, link)) = elf
            .elf_section_table()
            .dynamic(endian, bytes)
            .map_err(|e| e.to_string())?
        else {
            return Ok(Vec::new());
        };
        let strings = elf
            .elf_section_table()
            .strings(endian, bytes, link)
            .map_err(|e| e.to_string())?;
        return entries
            .iter()
            .filter(|entry| entry.tag32(endian) == Some(object::elf::DT_NEEDED as i32))
            .map(|entry| {
                let name = entry.string(endian, strings).map_err(|e| e.to_string())?;
                Ok(String::from_utf8_lossy(name).into_owned())
            })
            .collect();
    }
    Ok(file
        .imports()
        .map_err(|e| e.to_string())?
        .iter()
        .map(|import| String::from_utf8_lossy(import.library()).into_owned())
        .collect())
}

/// The libstd image an image needs (`libstd-<hash>.so`, `std-<hash>.dll`), if any.
fn std_library(needed: &[String]) -> Option<&str> {
    needed.iter().map(String::as_str).find(|name| {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
        name.strip_prefix("lib").unwrap_or(name).starts_with("std-")
    })
}

/// The Rust allocator shim a `#[global_allocator]` defines (`__rust_alloc` and its family,
/// whatever the platform or symbol version prefixes it with). The game's std provides them and
/// every image binds to that one.
const ALLOCATOR_SHIM: [&str; 3] = ["__rust_alloc", "__rust_dealloc", "__rust_realloc"];

/// Refuses a library before any of its code runs: it must unwind, use the game's libstd and
/// define no allocator.
fn check_image(id: &str, bytes: &[u8], game_std: Option<&str>) -> Result<(), String> {
    use object::Object;
    let needed =
        needed_libraries(bytes).map_err(|e| format!("mod {id}: unreadable library: {e}"))?;
    // Starling's Android game builds its std into libsunrise_core (build-std, no libstd-<hash>.so):
    // there the game and its mods need none, and share the one in libsunrise_core.
    let shared_in_core = cfg!(target_os = "android") && game_std.is_none();
    if std_library(&needed) != game_std || (game_std.is_none() && !shared_in_core) {
        return Err(format!(
            "mod {id}: its libstd is {:?}, not the game's {game_std:?}: build the mod against this game's SDK, which shares one std",
            std_library(&needed)
        ));
    }
    let file =
        object::File::parse(bytes).map_err(|e| format!("mod {id}: unreadable library: {e}"))?;
    let exports = file
        .exports()
        .map_err(|e| format!("mod {id}: unreadable library: {e}"))?;
    if let Some(shim) = exports.iter().find_map(|export| {
        let name = String::from_utf8_lossy(export.name());
        ALLOCATOR_SHIM
            .iter()
            .any(|shim| name.contains(shim))
            .then(|| name.into_owned())
    }) {
        return Err(format!(
            "mod {id}: the library defines the allocator symbol {shim}, so it has its own #[global_allocator]; the game's allocator serves every mod, remove it"
        ));
    }
    Ok(())
}

/// Checks each record row against the installation and returns the bytes the hash covers.
fn verify(
    folder: &Path,
    libraries: &[Library],
    builtin_identities: &[(String, String)],
) -> Result<Vec<Vec<u8>>, String> {
    let mut images = Vec::new();
    for library in libraries {
        if LibraryIdentity::parse(&library.identity).is_none_or(|identity| {
            identity.build != GAME_BUILD_ID || identity.rust != RUSTC_VERSION
        }) {
            return Err(format!(
                "mod {}: incompatible build identity {:?}; game {GAME_BUILD_ID} rustc {RUSTC_VERSION}. The library was built for another game build or Rust release: rebuild the mod for this build (`cargo sunrise-mod pin {GAME_BUILD_ID}`, then `cargo sunrise-mod build`)",
                library.id, library.identity
            ));
        }
        // File names are untrusted build-record input, not paths outside this installation.
        if Path::new(&library.file).components().count() != 1
            || !matches!(
                Path::new(&library.file).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err(format!(
                "mod {}: invalid library file {}",
                library.id, library.file
            ));
        }
        // The launcher installs real files (copies or hard links), never symlinks: a link could
        // lead out of the installation.
        let path = folder.join(&library.file);
        let is_link = std::fs::symlink_metadata(&path)
            .map_err(|error| format!("mod {}: {}: {error}", library.id, library.file))?
            .file_type()
            .is_symlink();
        if is_link {
            return Err(format!(
                "mod {}: library file {} is a symbolic link",
                library.id, library.file
            ));
        }
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("mod {}: {}: {error}", library.id, library.file))?;
        let actual = format!("{:x}", Sha256::digest(&bytes));
        if actual != library.sha256 {
            return Err(format!(
                "mod {}: library {} hash mismatch (expected {}, found {actual})",
                library.id, library.file, library.sha256
            ));
        }
        // The record's identity must be the one stamped in these bytes (the entry's
        // NUL-terminated literal), so the dependency check below judges the library that loads,
        // not only its record.
        let stamped = [library.identity.as_bytes(), b"\0"].concat();
        if memchr::memmem::find(&bytes, &stamped).is_none() {
            return Err(format!(
                "mod {}: library {} was not built with the identity its record names ({:?}): rebuild your native mods",
                library.id, library.file, library.identity
            ));
        }
        images.push(bytes);
    }
    for library in libraries {
        verify_dependencies(library, libraries, builtin_identities)?;
    }
    Ok(images)
}

/// Refuses a library built against another build of a native mod or built-in library it links than
/// the one installed: their types and symbols would not agree (the identity's dependencies field,
/// [`LibraryIdentity`]). A dependency's own identity names its dependencies, so the whole chain
/// is checked.
fn verify_dependencies(
    library: &Library,
    libraries: &[Library],
    builtin_identities: &[(String, String)],
) -> Result<(), String> {
    let dependencies = LibraryIdentity::parse(&library.identity)
        .and_then(|identity| identity.dependencies())
        .ok_or_else(|| {
            format!(
                "mod {}: malformed build identity {:?}",
                library.id, library.identity
            )
        })?;
    for (dependency, expected) in dependencies {
        let installed_identity = libraries
            .iter()
            .find(|row| row.id == dependency)
            .map(|row| row.identity.as_str())
            .or_else(|| {
                builtin_identities
                    .iter()
                    .find(|(id, _)| id == dependency)
                    .map(|(_, identity)| identity.as_str())
            })
            .ok_or_else(|| {
                format!(
                    "mod {}: built against native mod {dependency}, which is not installed in this build: rebuild your native mods",
                    library.id
                )
            })?;
        let actual = format!("{:x}", Sha256::digest(installed_identity.as_bytes()));
        if actual != expected {
            return Err(format!(
                "mod {}: built against another build of {dependency} (expected {}, installed {}): rebuild your native mods",
                library.id,
                // The record is untrusted input: no slice that could split a character.
                expected.get(..12).unwrap_or(expected),
                &actual[..12]
            ));
        }
    }
    Ok(())
}

fn builtin_library_identities(
    builtins: &[crate::BuiltInMod],
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for builtin in builtins {
        let manifest = builtin.parse_manifest()?;
        if manifest.library {
            let identity = sunrise_mod_package::library_identity::builtin_identity(
                GAME_BUILD_ID,
                &manifest.id,
                &manifest.version.to_string(),
            );
            out.push((manifest.id, identity));
        }
    }
    Ok(out)
}

/// Checks and loads every native library `folder`'s `native-mods.json` lists, refusing by mod name.
/// Public so the daily linkage probe (`tools/native_dylib_probe`) goes through the loader the game uses.
pub fn load(folder: &Path) -> Result<Vec<&'static mod_api::__private::native::NativeMod>, String> {
    load_with_builtins(folder, &[])
}

/// Checks and loads every native library `folder`'s `native-mods.json` lists, also accepting
/// dependency hashes against the game's installed built-in libraries (`library = true`).
pub fn load_with_builtins(
    folder: &Path,
    builtins: &[crate::BuiltInMod],
) -> Result<Vec<&'static mod_api::__private::native::NativeMod>, String> {
    let builtin_identities = builtin_library_identities(builtins)?;
    let path = folder.join("native-mods.json");
    let record = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<Record>(&bytes)
            .map_err(|e| format!("native-mods.json: {e}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("native-mods.json: {e}")),
    };
    let exe = std::fs::read(std::env::current_exe().map_err(|e| e.to_string())?)
        .map_err(|e| format!("the game executable: {e}"))?;
    let game_needed = needed_libraries(&exe).map_err(|e| format!("the game executable: {e}"))?;
    let game_std = std_library(&game_needed);
    // Every image is read and refused before any of them is loaded: no code of a refused library runs.
    for (row, image) in
        record
            .libraries
            .iter()
            .zip(verify(folder, &record.libraries, &builtin_identities)?)
    {
        check_image(&row.id, &image, game_std)?;
    }
    let mut loaded = Vec::new();
    for row in &record.libraries {
        let path = folder.join(&row.file);
        // SAFETY: loading native code is an explicit trust boundary. Keep every handle forever,
        // including on refusal, so returned Rust references and function pointers never dangle.
        let library: libloading::Library = unsafe {
            #[cfg(windows)]
            {
                libloading::os::windows::Library::load_with_flags(&path, 0x100 | 0x1000)
                    .map(Into::into)
            }
            #[cfg(not(windows))]
            {
                libloading::Library::new(&path)
            }
        }
        .map_err(|e| format!("mod {}: {e}", row.id))?;
        let library = Box::leak(Box::new(library));
        unsafe {
            let build = library
                .get::<unsafe extern "C" fn() -> *const core::ffi::c_char>(
                    b"sunrise_native_build\0",
                )
                .map_err(|e| format!("mod {}: {e}", row.id))?;
            let pointer = build();
            if pointer.is_null() {
                return Err(format!("mod {}: null build identity", row.id));
            }
            let identity = CStr::from_ptr(pointer)
                .to_str()
                .map_err(|e| format!("mod {}: {e}", row.id))?;
            if LibraryIdentity::parse(identity).is_some_and(|identity| identity.panic != "unwind") {
                return Err(format!(
                    "mod {}: built with panic=abort ({identity:?}); the game unwinds a refused Host call through the mod's frames, so a native mod must be built with panic=unwind",
                    row.id
                ));
            }
            if identity != row.identity
                || LibraryIdentity::parse(identity).is_none_or(|identity| {
                    identity.build != GAME_BUILD_ID || identity.rust != RUSTC_VERSION
                })
            {
                return Err(format!(
                    "mod {}: identity {identity:?}, expected {:?}; game {GAME_BUILD_ID} rustc {RUSTC_VERSION}",
                    row.id, row.identity
                ));
            }
        }
        loaded.push((row, library));
    }
    // No registration factory is called until every library has passed identity validation.
    loaded
        .into_iter()
        .map(|(row, library)| unsafe {
            #[cfg(target_os = "android")]
            adopt_android_context(&row.id, library);
            let entry = library
                .get::<unsafe fn() -> &'static mod_api::__private::native::NativeMod>(
                    b"sunrise_native_mod_v1\0",
                )
                .map_err(|e| format!("mod {}: {e}", row.id))?;
            Ok(entry())
        })
        .collect()
}

/// Starling: hands a native mod library the game's Android context, before any of its code runs.
/// The library has its own copy of `ndk-context` when something it uses talks to Android (cpal
/// for audio), which nothing set: cpal panicked there with "android context was not initialized"
/// (Earshot on Preview 6, 01/12). The workspace's `ndk-context` (third_party) exports
/// `starling_ndk_context_adopt`; a library without one finds the game's own copy's, which keeps
/// the context it has.
#[cfg(target_os = "android")]
unsafe fn adopt_android_context(id: &str, library: &libloading::Library) {
    let Some(context) = ndk_context::try_android_context() else {
        log::warn!("mod {id}: the game has no Android context to give it");
        return;
    };
    // SAFETY: the symbol is Starling's ndk-context's, with this signature; the pointers are the
    // process's JavaVM and the activity's global ref, which stay valid.
    let adopted = unsafe {
        library
            .get::<unsafe extern "C" fn(*mut core::ffi::c_void, *mut core::ffi::c_void) -> bool>(
                b"starling_ndk_context_adopt\0",
            )
            .map(|adopt| adopt(context.vm(), context.context()))
    };
    if matches!(adopted, Ok(true)) {
        log::info!("mod {id}: given the Android context");
    }
}

/// The libraries `folder`'s `native-mods.json` lists (none without one) and the built-in mods,
/// checked, opened and installed. Every patch copy is installed and checked before any mod's hook
/// factory runs, as the generated `main` did: a factory may call a patched function, and a refused
/// install stops the start before any mod code beyond the installs has run. The desktop's fixed
/// executable reads the folder beside it ([`main`]); Starling's Android start reads one in the
/// app's own storage (android_lib.rs), since a phone has no executable to put them beside.
pub fn open(folder: &Path, builtins: &[crate::BuiltInMod]) -> Result<Opened, String> {
    let libraries = load_with_builtins(folder, builtins)?;
    let mut installs = Vec::new();
    for library in &libraries {
        installs.extend((library.installs)());
    }
    sunrise_client::entry::installed(&installs);
    let mut entries = Vec::new();
    let mut built = Vec::new();
    for library in libraries {
        entries.extend((library.entries)());
        built.extend_from_slice(library.built);
    }
    Ok(Opened {
        entries,
        built: Box::leak(built.into_boxed_slice()),
    })
}

/// Start the fixed executable, registering checked native libraries before the engine seal.
pub fn main(builtins: &[crate::BuiltInMod]) {
    let startup = sunrise_client::entry::prepare();
    let result = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| open(exe.parent().expect("executable parent"), builtins));
    let opened = result.unwrap_or_else(|error| {
        eprintln!("Sunrise: refusing native startup: {error}");
        std::process::exit(1);
    });
    crate::main_with(opened.entries, opened.built, builtins, startup);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hash_phase_refuses_missing_corrupt_and_traversal_by_mod_name() {
        let folder = std::env::temp_dir().join(format!("native-hash-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let identity = format!("{GAME_BUILD_ID} example 1 {RUSTC_VERSION} source none unwind");
        let valid = format!("code{identity}\0data");
        let mut row = Library {
            file: "test.so".into(),
            sha256: format!("{:x}", Sha256::digest(&valid)),
            id: "example".into(),
            identity,
        };
        assert!(
            verify(&folder, std::slice::from_ref(&row), &[])
                .unwrap_err()
                .contains("example")
        );
        std::fs::write(folder.join("test.so"), &valid).unwrap();
        verify(&folder, std::slice::from_ref(&row), &[]).unwrap();
        // A record naming another build than the library's bytes, with the bytes' own hash.
        let stamped_other = valid.replace(" source ", " other ");
        std::fs::write(folder.join("test.so"), &stamped_other).unwrap();
        let sha256 = std::mem::replace(
            &mut row.sha256,
            format!("{:x}", Sha256::digest(&stamped_other)),
        );
        let error = verify(&folder, std::slice::from_ref(&row), &[]).unwrap_err();
        assert!(
            error.contains("example") && error.contains("not built with the identity"),
            "{error}"
        );
        row.sha256 = sha256;
        std::fs::write(folder.join("test.so"), &valid).unwrap();
        for identity in [
            format!("wrong example 1 {RUSTC_VERSION} source none unwind"),
            format!("{GAME_BUILD_ID} example 1 wrong source none unwind"),
        ] {
            let valid = std::mem::replace(&mut row.identity, identity);
            let error = verify(&folder, std::slice::from_ref(&row), &[]).unwrap_err();
            assert!(error.contains("example") && error.contains("identity"));
            row.identity = valid;
        }
        assert!(serde_json::from_str::<Record>("{}").is_err());
        assert!(serde_json::from_str::<Record>(r#"{"libraries": []}"#).is_ok());
        std::fs::write(folder.join("test.so"), b"corrupt").unwrap();
        assert!(
            verify(&folder, std::slice::from_ref(&row), &[])
                .unwrap_err()
                .contains("example")
        );
        // A link with the right bytes is still refused: it could lead out of the installation.
        #[cfg(unix)]
        {
            std::fs::write(folder.join("real.so"), &valid).unwrap();
            std::os::unix::fs::symlink(folder.join("real.so"), folder.join("link.so")).unwrap();
            row.file = "link.so".into();
            let error = verify(&folder, std::slice::from_ref(&row), &[]).unwrap_err();
            assert!(
                error.contains("example") && error.contains("symbolic link"),
                "{error}"
            );
        }
        row.file = "../test.so".into();
        assert!(
            verify(&folder, &[row], &[])
                .unwrap_err()
                .contains("example")
        );
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn dependencies_refuse_a_missing_or_rebuilt_dependency_by_name() {
        let row = |id: &str, dependencies: &str| Library {
            file: format!("{id}.so"),
            sha256: String::new(),
            id: id.into(),
            identity: format!(
                "{GAME_BUILD_ID} {id} 1 {RUSTC_VERSION} source {dependencies} unwind"
            ),
        };
        let base = row("base", "none");
        let dependent = row(
            "dependent",
            &format!("base={:x}", Sha256::digest(base.identity.as_bytes())),
        );
        let installed = [row("unrelated", "none"), base];
        verify_dependencies(&dependent, &installed, &[]).unwrap();
        // Built against another build of `base`.
        let rebuilt = row("base", &format!("other={}", "0".repeat(64)));
        let error = verify_dependencies(&dependent, &[rebuilt], &[]).unwrap_err();
        assert!(
            error.contains("dependent") && error.contains("another build of base"),
            "{error}"
        );
        let error = verify_dependencies(&dependent, &[], &[]).unwrap_err();
        assert!(
            error.contains("dependent") && error.contains("base, which is not installed"),
            "{error}"
        );
        let error = verify_dependencies(&row("dependent", "base"), &[], &[]).unwrap_err();
        assert!(error.contains("malformed"), "{error}");

        // Built-in library dependency: matches installed built-in identity, refuses another build or missing.
        let builtin_id = sunrise_mod_package::library_identity::builtin_identity(
            GAME_BUILD_ID,
            "geckolib",
            "5.0.0",
        );
        let addon = row(
            "addon",
            &format!("geckolib={:x}", Sha256::digest(builtin_id.as_bytes())),
        );
        verify_dependencies(&addon, &[], &[("geckolib".into(), builtin_id)]).unwrap();
        let other_builtin = sunrise_mod_package::library_identity::builtin_identity(
            GAME_BUILD_ID,
            "geckolib",
            "5.0.1",
        );
        let err =
            verify_dependencies(&addon, &[], &[("geckolib".into(), other_builtin)]).unwrap_err();
        assert!(
            err.contains("addon") && err.contains("another build of geckolib"),
            "{err}"
        );
        let err = verify_dependencies(&addon, &[], &[]).unwrap_err();
        assert!(
            err.contains("addon") && err.contains("geckolib, which is not installed"),
            "{err}"
        );
    }
}
