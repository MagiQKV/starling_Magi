//! Embeds Sunrise's Windows and macOS resources in the `sunrise-official` executable
//! and discovers statically linked built-in mods from `extras/mods/*` (and any
//! `extras/libraries/*` crate that an `extras/mods/*` crate depends on), checking that
//! `crates/sunrise-official/Cargo.toml` agrees with the discovered folders.
#[path = "../../packaging/macos/exe.rs"]
mod macos_exe;
#[path = "../../packaging/windows/exe.rs"]
mod windows_exe;

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    windows_exe::resources("sunrise-official");
    macos_exe::resources("sunrise-official");
    generate_builtins();
}

/// Extract `name = "..."` from the `[package]` section of a `Cargo.toml`.
fn package_name(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package && let Some(rest) = trimmed.strip_prefix("name") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let val = rest.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_owned());
                }
            }
        }
    }
    None
}

/// Extract dependency keys in `[dependencies]` whose inline table points at `../../extras/`.
fn declared_extra_deps(cargo_toml: &str) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let mut in_deps = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            in_deps = trimmed == "[dependencies]";
            continue;
        }
        if in_deps
            && trimmed.contains("../../extras/")
            && let Some((key, _)) = trimmed.split_once('=')
        {
            let key = key.trim().trim_matches('"').trim_matches('\'');
            if !key.is_empty() {
                deps.insert(key.to_owned());
            }
        }
    }
    deps
}

/// Check whether `sunrise-mod.toml` declares `builtin = true`.
fn is_builtin_manifest(manifest_toml: &str) -> bool {
    manifest_toml.lines().any(|line| {
        let code = line.split('#').next().unwrap_or("").trim();
        let Some(rest) = code.strip_prefix("builtin") else {
            return false;
        };
        let rest = rest.trim_start();
        rest.strip_prefix('=').is_some_and(|v| v.trim() == "true")
    })
}

/// Scan `dir` for direct subdirectories containing both `Cargo.toml` and a `builtin = true`
/// `sunrise-mod.toml`, returning `package_name -> dir`.
fn scan_extras(dir: &Path) -> BTreeMap<String, PathBuf> {
    let mut found = BTreeMap::new();
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let cargo_path = path.join("Cargo.toml");
        let manifest_path = path.join("sunrise-mod.toml");
        if !cargo_path.is_file() || !manifest_path.is_file() {
            continue;
        }
        println!("cargo:rerun-if-changed={}", cargo_path.display());
        println!("cargo:rerun-if-changed={}", manifest_path.display());
        let cargo_text = fs::read_to_string(&cargo_path).expect("read extra Cargo.toml");
        let manifest_text =
            fs::read_to_string(&manifest_path).expect("read extra sunrise-mod.toml");
        if !is_builtin_manifest(&manifest_text) {
            continue;
        }
        if let Some(pkg) = package_name(&cargo_text) {
            found.insert(pkg, path);
        }
    }
    found
}

fn generate_builtins() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("sunrise-official sits under crates/");
    let official_cargo_path = manifest_dir.join("Cargo.toml");
    println!("cargo:rerun-if-changed={}", official_cargo_path.display());
    let official_cargo =
        fs::read_to_string(&official_cargo_path).expect("read official Cargo.toml");
    let declared = declared_extra_deps(&official_cargo);

    let mods = scan_extras(&repo_root.join("extras/mods"));
    let libs = scan_extras(&repo_root.join("extras/libraries"));

    // Link every `extras/mods/*` built-in, plus any `extras/libraries/*` built-in that an
    // `extras/mods/*` crate depends on in its Cargo.toml.
    let mut selected: BTreeSet<String> = mods.keys().cloned().collect();
    for lib_pkg in libs.keys() {
        let needed = mods.values().any(|mod_dir| {
            fs::read_to_string(mod_dir.join("Cargo.toml"))
                .is_ok_and(|text| text.contains(lib_pkg.as_str()))
        });
        if needed {
            selected.insert(lib_pkg.clone());
        }
    }

    let missing_in_cargo: Vec<_> = selected.difference(&declared).cloned().collect();
    assert!(
        missing_in_cargo.is_empty(),
        "built-in crate(s) discovered in extras/ are missing from crates/sunrise-official/Cargo.toml [dependencies]: {}",
        missing_in_cargo.join(", ")
    );
    let extra_in_cargo: Vec<_> = declared.difference(&selected).cloned().collect();
    assert!(
        extra_in_cargo.is_empty(),
        "crates/sunrise-official/Cargo.toml lists extras/ dependency(ies) not matching any active built-in in extras/mods/* (or needed extras/libraries/*): {}",
        extra_in_cargo.join(", ")
    );

    let mut out = String::from(
        "/// Statically linked built-in mods discovered from `extras/mods/*` (and depended-on `extras/libraries/*`).\n\
         pub const BUILTINS: &[sunrise_game::BuiltInMod] = &[\n",
    );
    for pkg in &selected {
        let ident = pkg.replace('-', "_");
        out.push_str(&format!(
            "    sunrise_game::BuiltInMod {{\n\
             \x20       manifest_toml: ::{ident}::MANIFEST_TOML,\n\
             \x20       hooks: ::{ident}::mod_hooks,\n\
             \x20   }},\n"
        ));
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("builtins.rs"), out).expect("write builtins.rs");
}
