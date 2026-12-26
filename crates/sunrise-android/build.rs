//! Starling: the packages of the built-in mods the APK carries (android_lib.rs `BUILTINS`),
//! embedded in the library so the start writes them into the app's own storage, where the mod
//! runtime reads a package (`sunrise-native-mods/<id>/`). The desktop copies them beside its
//! executable (xtask's `copy_builtins`); a phone has no folder of the executable to put them in.
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// The built-ins under `extras/mods/` the phone ships (android_lib.rs `BUILTINS`). `controllers`
/// reads the phone's controllers from the game (crates/starling-pad-bridge).
const BUILTINS: [&str; 3] = ["inventory", "jei", "controllers"];
/// What of a built-in's folder is its package (xtask's `BUILTIN_PACKAGE_FILES` and `_DIRS`).
const FILES: [&str; 2] = ["sunrise-mod.toml", "pack.png"];
const DIRS: [&str; 2] = ["assets", "data"];

fn main() {
    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let extras = crate_dir.join("../../extras/mods");
    let mut out = String::from(
        "/// Each built-in's id and its package's files (path in the package, bytes).\n\
         pub(crate) static BUILTIN_PACKAGES: &[(&str, &[(&str, &[u8])])] = &[\n",
    );
    for name in BUILTINS {
        let dir = extras.join(name);
        let manifest_path = dir.join("sunrise-mod.toml");
        println!("cargo:rerun-if-changed={}", manifest_path.display());
        let manifest = fs::read_to_string(&manifest_path).expect("a built-in's sunrise-mod.toml");
        let id = manifest
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once('=')?;
                (key.trim() == "id").then(|| value.trim().trim_matches('"').to_owned())
            })
            .expect("a built-in's id");
        let mut files = Vec::new();
        for file in FILES {
            let path = dir.join(file);
            if path.is_file() {
                files.push((file.to_owned(), path));
            }
        }
        for sub in DIRS {
            let path = dir.join(sub);
            println!("cargo:rerun-if-changed={}", path.display());
            collect(&dir, &path, &mut files);
        }
        files.sort();
        out.push_str(&format!("    ({id:?}, &[\n"));
        for (relative, path) in files {
            out.push_str(&format!(
                "        ({relative:?}, include_bytes!({:?})),\n",
                path.display().to_string()
            ));
        }
        out.push_str("    ]),\n");
    }
    out.push_str("];\n");
    let target = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("builtin_packages.rs");
    fs::write(target, out).expect("builtin_packages.rs");
}

/// Every file under `dir`, with its path from `root` in `/` form.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if let Ok(relative) = path.strip_prefix(root) {
            let relative = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
}
