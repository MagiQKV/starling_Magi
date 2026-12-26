//! Repository tasks, run with `cargo run -p xtask -- TASK`.
//!
//! `package BINARY OUTDIR`: a playable Sunrise folder with the game binary, sunrise-ctl,
//! sunrise-prepare, sunrise-server and sunrise-port-pack (built beside it: cargo build --release -p sunrise-game -p sunrise-client-lib
//! --bins -p sunrise-prepare -p sunrise-server -p sunrise-port-pack), the exporters sunrise-prepare compiles, its sources (the launcher compares
//! them to its own), and PLAY.txt. It holds none of Minecraft's files: players prepare those
//! from their own copy. .github/workflows/release.yml makes the release folders with it.
//!
//! `package-server ENGINE OUTDIR`: a server folder (docs/server.md): the server build of the game
//! (`cargo build --release -p sunrise-game --no-default-features`, without sound or controllers)
//! as sunrise-engine, with sunrise-prepare and sunrise-server from beside it and the same sources.
//!
//! `tokens`: writes `crates/sunrise-theme/tokens.css`, the design tokens of `crates/sunrise-theme` as CSS
//! custom properties (a sunrise-theme test fails when the file is out of date).
//!
//! `icons`: renders the icon masters in `docs/media/brand` (with `rsvg-convert`, from librsvg)
//! into every size the platforms and the website use, and packs `packaging/icons/sunrise.ico`
//! and `sunrise.icns`. `docs/media/brand/README.md` lists what goes where.
//!
//! `mixins-tool release | patch SOURCE | identity TARGET`: what
//! `.github/workflows/prebuilt-mixins-tool.yml` needs to build the horizon-mixins tool the launcher
//! downloads. `release` prints the release's tag, the pinned commit and its source archive as
//! `name=value` lines; `patch` applies the carried patch to an unpacked source, with the applier
//! the launcher uses for its own source build; `identity` prints the lines the launcher checks in
//! the archive's `identity.txt`.
//! `sdk-index DIST COMMIT DATE [--nightly NAME] [--previous BUILD DIFF]`: writes `DIST/sdk.json`,
//! the mod SDK's index, over the release assets in DIST (`tools/prebuilt_game.py index` calls it),
//! then reads it back and checks every asset against it. `--previous` names the SDK published
//! before this one and DIFF the `sunrise-stage surface-diff --json` of its surface against this
//! one's, which fill the index's surface comparison.
//! `perf-wasm`: builds `crates/sunrise-perf` for `wasm32-unknown-unknown` with the `wasm` feature
//! and writes `target/perf-wasm/{sunrise_perf.wasm,sunrise_perf.js}`, which horizon-rust/horizon-site imports into
//! its static assets (docs/perf-platform.md §7.1).

mod mod_api;

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: cargo run -p xtask -- package [--no-game] BINARY OUTDIR | package-server [--no-game] ENGINE OUTDIR | stage-builtins <client|server> OUTDIR [--source DIR] | mod-api [notes|counterparts|reference] | tokens | icons | perf-wasm | mixins-tool release | mixins-tool patch SOURCE | mixins-tool identity TARGET | sdk-index DIST COMMIT DATE [--nightly NAME] [--previous BUILD DIFF]";

/// What the release folder takes from the repository at HEAD, as `git archive` writes it.
const ARCHIVED: [&str; 6] = [
    "tools",
    "mods/sunrise/src/test/java",
    "crates/sunrise-prepare",
    "research-lock.json",
    "LICENSE",
    "LICENSES/MIT-Horizon.txt",
];

// The release's companion programs and exporters come from the SDK's required inputs
// (`sunrise_mod_package::sdk::inputs`): routes `package` and `package-server`. With `--no-game` the folder is
// everything but the game program (the SDK's `programs` slice, beside the dylib game): BINARY or ENGINE then
// names where the game program would be, the folder its companion programs are in.

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [task, binary, out] if task == "package" => {
            package(Path::new(binary), Path::new(out), true)
        }
        [task, flag, binary, out] if task == "package" && flag == "--no-game" => {
            package(Path::new(binary), Path::new(out), false)
        }
        [task, engine, out] if task == "package-server" => {
            package_server(Path::new(engine), Path::new(out), true)
        }
        [task, flag, engine, out] if task == "package-server" && flag == "--no-game" => {
            package_server(Path::new(engine), Path::new(out), false)
        }
        [task, side, out] if task == "stage-builtins" => stage_builtins(side, Path::new(out), None),
        [task, side, out, flag, source] if task == "stage-builtins" && flag == "--source" => {
            stage_builtins(side, Path::new(out), Some(Path::new(source)))
        }
        [task] if task == "mod-api" => mod_api::run(),
        [task, notes] if task == "mod-api" && notes == "notes" => mod_api::notes(),
        [task, counterparts] if task == "mod-api" && counterparts == "counterparts" => {
            mod_api::counterparts()
        }
        [task, reference] if task == "mod-api" && reference == "reference" => mod_api::reference(),
        [task, dist, commit, date, options @ ..] if task == "sdk-index" => {
            sdk_index(Path::new(dist), commit, date, options)
        }
        [task] if task == "tokens" => tokens(),
        [task] if task == "icons" => icons(),
        [task, what] if task == "mixins-tool" && what == "release" => {
            use sunrise_mod_package::mixins_tool::{REV, release_tag};
            println!("tag={}\nrev={REV}", release_tag());
            println!("source={}/{REV}", sunrise_addresses::HORIZON_MIXINS_SOURCE);
            Ok(())
        }
        [task, what, source] if task == "mixins-tool" && what == "patch" => {
            use sunrise_mod_package::mixins_tool::{PATCH, PATCH_NAME, apply};
            apply(Path::new(source), PATCH)
                .map_err(|why| format!("{PATCH_NAME} does not apply to {source}: {why}"))
        }
        [task, what, target] if task == "mixins-tool" && what == "identity" => {
            print!("{}", sunrise_mod_package::mixins_tool::identity(target));
            Ok(())
        }
        [task] if task == "perf-wasm" => perf_wasm(),
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The checkout xtask acts on: the nearest folder at or above the current directory that holds
/// `xtask/Cargo.toml`. It is read when xtask runs, not when it is built, so a binary that
/// worktrees share through one `CARGO_TARGET_DIR` writes to the checkout it is run from.
fn repo_root() -> Result<PathBuf, String> {
    let here = std::env::current_dir().map_err(|e| format!("current directory: {e}"))?;
    checkout_above(&here)
        .ok_or_else(|| format!("{}: not inside a Sunrise checkout", here.display()))
}

fn checkout_above(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("xtask/Cargo.toml").is_file())
        .map(Path::to_path_buf)
}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// Builds the web UI's wasm and puts it and its JS wrapper in `target/perf-wasm/`.
fn perf_wasm() -> Result<(), String> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("xtask has no parent folder")?;
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(&cargo)
        .current_dir(repo)
        // The cdylib is asked for here, not in sunrise-perf's manifest: a cdylib's file name carries no hash, so every
        // native build of the crate would write the same file and rebuild it, and all above it, whenever two builds
        // in one target folder resolve it differently. LTO stays off, as it was while the manifest also asked for an
        // rlib (Cargo skips LTO for such a crate): the page's wasm keeps its size.
        .args([
            "rustc",
            "--release",
            "--config",
            "profile.release.lto=false",
            "--lib",
            "-p",
            "sunrise-perf",
            "--features",
            "wasm",
            "--target",
            "wasm32-unknown-unknown",
            "--crate-type",
            "cdylib",
        ])
        .status()
        .map_err(|e| format!("{cargo} rustc: {e}"))?;
    if !status.success() {
        return Err(
            "the wasm build failed; `rustup target add wasm32-unknown-unknown` installs the target"
                .to_string(),
        );
    }
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| repo.join("target"), PathBuf::from);
    let wasm = target.join("wasm32-unknown-unknown/release/sunrise_perf.wasm");
    let script = repo.join("crates/sunrise-perf/web/sunrise_perf.js");
    let out = target.join("perf-wasm");
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    fs::copy(&wasm, out.join("sunrise_perf.wasm"))
        .map_err(|e| format!("{}: {e}", wasm.display()))?;
    fs::copy(&script, out.join("sunrise_perf.js"))
        .map_err(|e| format!("{}: {e}", script.display()))?;
    let size = fs::metadata(out.join("sunrise_perf.wasm"))
        .map(|m| m.len())
        .unwrap_or(0);
    println!(
        "wrote {} ({} KiB) and sunrise_perf.js",
        out.join("sunrise_perf.wasm").display(),
        size / 1024
    );
    Ok(())
}

fn tokens() -> Result<(), String> {
    let path = repo_root()?.join("crates/sunrise-theme/tokens.css");
    fs::write(&path, sunrise_theme::css()).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("wrote crates/sunrise-theme/tokens.css");
    Ok(())
}

/// The square icon's sizes: Linux's hicolor theme, and the ones the .ico holds.
const HICOLOR: [u32; 8] = [16, 24, 32, 48, 64, 128, 256, 512];
const ICO: [u32; 7] = [16, 24, 32, 48, 64, 128, 256];
/// The .icns entries: type and pixel size, macOS's tile drawn on Apple's grid.
const ICNS: [(&[u8; 4], u32); 11] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"icp6", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic10", 1024),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic13", 256),
    (b"ic14", 512),
];

fn render(svg: &Path, size: (u32, u32)) -> Result<Vec<u8>, String> {
    let output = Command::new("rsvg-convert")
        .arg("-w")
        .arg(size.0.to_string())
        .arg("-h")
        .arg(size.1.to_string())
        .arg(svg)
        .output()
        .map_err(|e| format!("rsvg-convert (librsvg): {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "rsvg-convert {}: {}",
            svg.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn write(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

/// An .ico whose images are PNGs (Windows Vista and later read them at every size).
fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0, 0, 1, 0];
    out.extend((images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len();
    for (size, png) in images {
        // A width or height of 256 is written as 0.
        let side = if *size >= 256 { 0 } else { *size as u8 };
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend((png.len() as u32).to_le_bytes());
        out.extend((offset as u32).to_le_bytes());
        offset += png.len();
    }
    for (_, png) in images {
        out.extend(png);
    }
    out
}

/// An .icns of PNG entries.
fn icns(entries: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let body: usize = entries.iter().map(|(_, png)| 8 + png.len()).sum();
    let mut out = b"icns".to_vec();
    out.extend(((8 + body) as u32).to_be_bytes());
    for (kind, png) in entries {
        out.extend(*kind);
        out.extend(((8 + png.len()) as u32).to_be_bytes());
        out.extend(png);
    }
    out
}

fn icons() -> Result<(), String> {
    let repo = repo_root()?;
    let brand = repo.join("docs/media/brand");
    let square = brand.join("icon.svg");
    let packaging = repo.join("packaging/icons");
    for size in HICOLOR {
        let png = render(&square, (size, size))?;
        write(
            &packaging.join(format!("hicolor/{size}x{size}/apps/sunrise.png")),
            &png,
        )?;
    }
    write(
        &packaging.join("hicolor/scalable/apps/sunrise.svg"),
        &fs::read(&square).map_err(|e| format!("{}: {e}", square.display()))?,
    )?;
    let images = ICO
        .iter()
        .map(|&s| render(&square, (s, s)).map(|png| (s, png)))
        .collect::<Result<Vec<_>, _>>()?;
    write(&packaging.join("sunrise.ico"), &ico(&images))?;
    let macos = brand.join("icon-macos.svg");
    let entries = ICNS
        .iter()
        .map(|&(kind, s)| render(&macos, (s, s)).map(|png| (kind, png)))
        .collect::<Result<Vec<_>, _>>()?;
    write(&packaging.join("sunrise.icns"), &icns(&entries))?;
    // The window icon the game and the launcher set at run time (X11 and Windows title bars).
    write(
        &repo.join("crates/sunrise-theme/icons/sunrise-64.png"),
        &render(&square, (64, 64))?,
    )?;
    // Avatars, and the website's icons (sunrise-site copies docs/media/brand/web/ into its public/).
    let avatar = brand.join("avatar.svg");
    for (svg, size, out) in [
        (
            &avatar,
            500,
            "docs/media/brand/social/github-avatar-500.png",
        ),
        (&avatar, 180, "docs/media/brand/web/apple-touch-icon.png"),
        (&square, 32, "docs/media/brand/web/favicon-32.png"),
        (&square, 1024, "docs/media/brand/icon-1024.png"),
        (&macos, 1024, "docs/media/brand/icon-macos-1024.png"),
    ] {
        write(&repo.join(out), &render(svg, (size, size))?)?;
    }
    write(
        &repo.join("docs/media/brand/web/favicon.svg"),
        &fs::read(&square).map_err(|e| format!("{}: {e}", square.display()))?,
    )?;
    println!("wrote packaging/icons, the window icon, the avatars and the website's icons");
    Ok(())
}

fn sdk_index(dist: &Path, commit: &str, date: &str, options: &[String]) -> Result<(), String> {
    use sunrise_mod_package::sdk::{Build, GAME, INDEX, Index};
    let (mut nightly, mut previous) = (None, None);
    let mut rest = options;
    loop {
        rest = match rest {
            [] => break,
            [flag, name, more @ ..] if flag == "--nightly" => {
                nightly = Some(name.clone());
                more
            }
            [flag, build, diff, more @ ..] if flag == "--previous" => {
                previous = Some((build, Path::new(diff)));
                more
            }
            _ => return Err(USAGE.to_string()),
        };
    }
    let rust = fs::read_to_string(repo_root()?.join("tools/ci/rust-version"))
        .map_err(|e| format!("tools/ci/rust-version: {e}"))?;
    let build = Build {
        commit: commit.to_owned(),
        game: GAME.to_owned(),
        date: date.to_owned(),
        nightly,
    };
    let mut index =
        Index::of_folder(dist, build, rust.trim().to_owned()).map_err(|e| e.to_string())?;
    if let Some((build, diff)) = previous {
        let text = fs::read(diff).map_err(|e| format!("{}: {e}", diff.display()))?;
        index.compare(build, &text).map_err(|e| e.to_string())?;
    }
    let path = dist.join(INDEX);
    fs::write(&path, index.to_json()).map_err(|e| format!("{}: {e}", path.display()))?;
    let read = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Index::read(&read, commit)
        .and_then(|read| read.verify_folder(dist))
        .map_err(|e| e.to_string())?;
    println!(
        "wrote {} listing {} assets",
        path.display(),
        index.assets.len()
    );
    Ok(())
}

fn package(binary: &Path, out: &Path, game: bool) -> Result<(), String> {
    preflight("package", binary)?;
    let repo = new_folder(out)?;
    if game {
        copy_into(binary, out)?;
        copy_builtins(&repo, out, sunrise_mod_package::manifest::Side::Client)?;
    }
    copy_runtime("package", binary, out)?;
    copy_exporters(&repo.join("exporters"), &out.join("exporters"))?;
    let play = repo.join("packaging/PLAY.txt");
    copy(&play, &out.join("PLAY.txt"))
}

fn package_server(engine: &Path, out: &Path, game: bool) -> Result<(), String> {
    preflight("package-server", engine)?;
    let repo = new_folder(out)?;
    copy_exporters(&repo.join("exporters"), &out.join("exporters"))?;
    if game {
        copy(engine, &out.join(program_name(engine, "sunrise-engine")))?;
        copy_builtins(&repo, out, sunrise_mod_package::manifest::Side::Server)?;
    }
    copy_runtime("package-server", engine, out)
}

const BUILTIN_MODS_SRC: &str = "extras";

fn stage_builtins(side: &str, out: &Path, source: Option<&Path>) -> Result<(), String> {
    use sunrise_mod_package::manifest::Side;
    let installation_side = match side {
        "client" => Side::Client,
        "server" => Side::Server,
        other => {
            return Err(format!(
                "stage-builtins: expected side 'client' or 'server', got {other:?}"
            ));
        }
    };
    let source_root = match source {
        Some(dir) => dir.to_path_buf(),
        None => repo_root()?.join(BUILTIN_MODS_SRC),
    };
    for path in copy_builtins_from(&source_root, out, installation_side)? {
        println!("{path}");
    }
    Ok(())
}

/// Validate and copy built-in mod package folders into `out/sunrise-native-mods/<id>/` for
/// `installation_side`, refusing any `side = "client"` built-in that declares registry entries.
fn copy_builtins(
    repo: &Path,
    out: &Path,
    installation_side: sunrise_mod_package::manifest::Side,
) -> Result<(), String> {
    copy_builtins_from(&repo.join(BUILTIN_MODS_SRC), out, installation_side).map(|_| ())
}

fn collect_relative_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .into_iter()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(posix);
        }
    }
    Ok(())
}

/// Package entries copied from `extras/{mods,libraries}/<name>/` into `sunrise-native-mods/<id>/`,
/// leaving the Rust crate sources (`Cargo.toml`, `src/`, `tests/`, `target/`) behind.
const BUILTIN_PACKAGE_FILES: [&str; 2] = ["sunrise-mod.toml", "pack.png"];
const BUILTIN_PACKAGE_DIRS: [&str; 2] = ["assets", "data"];
const EXTRAS_SUBDIRS: [(&str, bool); 2] = [("mods", false), ("libraries", true)];

fn copy_builtins_from(
    source_root: &Path,
    out: &Path,
    installation_side: sunrise_mod_package::manifest::Side,
) -> Result<Vec<String>, String> {
    use std::collections::HashSet;
    use sunrise_mod_package::{Content, Manifest, Package, manifest::Side, mod_list::NATIVE_DIR};

    if !source_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut dirs: Vec<(PathBuf, bool)> = Vec::new();
    for (subdir, require_library) in EXTRAS_SUBDIRS {
        let group = source_root.join(subdir);
        if !group.is_dir() {
            continue;
        }
        let mut entries: Vec<PathBuf> = fs::read_dir(&group)
            .map_err(|e| format!("{}: {e}", group.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{}: {e}", group.display()))?
            .into_iter()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir() && path.join("sunrise-mod.toml").is_file())
            .collect();
        entries.sort();
        for path in entries {
            dirs.push((path, require_library));
        }
    }
    let mut seen_ids = HashSet::new();
    let mut copied = Vec::new();
    for (dir, require_library) in dirs {
        let manifest_path = dir.join("sunrise-mod.toml");
        let manifest_text = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let manifest =
            Manifest::parse(&manifest_text).map_err(|e| format!("{}: {e}", dir.display()))?;
        if !manifest.builtin {
            return Err(format!(
                "{}: expected builtin = true in sunrise-mod.toml",
                dir.display()
            ));
        }
        if require_library && !manifest.library {
            return Err(format!(
                "{}: crate in extras/libraries/ must declare library = true in sunrise-mod.toml",
                dir.display()
            ));
        }
        if !seen_ids.insert(manifest.id.clone()) {
            return Err(format!(
                "{}: duplicate built-in mod id {:?}",
                dir.display(),
                manifest.id
            ));
        }
        let applies = match manifest.side {
            Side::Both | Side::Server => true,
            Side::Client => installation_side == Side::Client,
            _ => false,
        };
        if !applies {
            continue;
        }
        let dest = out.join(NATIVE_DIR).join(&manifest.id);
        match fs::remove_dir_all(&dest) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("{}: {e}", dest.display()));
            }
            _ => {}
        }
        fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        for file in BUILTIN_PACKAGE_FILES {
            let from = dir.join(file);
            if from.is_file() {
                copy(&from, &dest.join(file))?;
            }
        }
        for subdir in BUILTIN_PACKAGE_DIRS {
            let from = dir.join(subdir);
            if from.is_dir() {
                copy_exporters(&from, &dest.join(subdir))?;
            }
        }
        let validation = Package::read(&dest)
            .map_err(|e| format!("{}: {e}", dir.display()))
            .and_then(|package| {
                let content = Content::read(&dest, &package.manifest)
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
                if let Some(refusal) = content.client_builtin_registry_refusal(&package.manifest) {
                    return Err(refusal);
                }
                if let Some(refusal) = content.server_only_refusal(&package.manifest) {
                    return Err(refusal);
                }
                Ok(())
            });
        if let Err(err) = validation {
            let _ = fs::remove_dir_all(&dest);
            return Err(err);
        }
        collect_relative_files(out, &dest, &mut copied)?;
    }
    copied.sort();
    Ok(copied)
}

/// Every required input of `route` (the SDK's one list) is there before anything is emptied,
/// built or copied; the refusal names all the missing ones.
fn preflight(route: &str, program: &Path) -> Result<(), String> {
    sunrise_mod_package::sdk::inputs()
        .check(route, program, &repo_root()?)
        .map_err(|refusal| refusal.to_string())
}

/// Release builds supply only our compiled classes and their integrity manifest (a required
/// input, checked by `preflight`).
fn copy_exporters(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(from).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_exporters(&path, &target)?;
        } else {
            copy(&path, &target)?;
        }
    }
    Ok(())
}

/// `OUT`, emptied, with the sources the release folders take (`ARCHIVED`); the repository's path.
fn new_folder(out: &Path) -> Result<PathBuf, String> {
    let repo = repo_root()?;
    match fs::remove_dir_all(out) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {e}", out.display()));
        }
        _ => {}
    }
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut args = vec!["archive", "--format=tar", "HEAD"];
    args.extend(ARCHIVED);
    extract(&git(&repo, &args)?, out)?;
    Ok(repo)
}

/// `name`, with `.exe` when `program` has it.
fn program_name(program: &Path, name: &str) -> String {
    if program.extension().is_some_and(|e| e == "exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Copies the files `route` needs beside `program` (its companion programs) into `out`.
fn copy_runtime(route: &str, program: &Path, out: &Path) -> Result<(), String> {
    let inputs = sunrise_mod_package::sdk::inputs();
    let route = inputs.route(route).map_err(|e| e.to_string())?;
    for path in route.program_files(program) {
        copy_into(&path, out)?;
    }
    Ok(())
}

/// `cp FILE DIR/`.
fn copy_into(file: &Path, dir: &Path) -> Result<(), String> {
    let name = file
        .file_name()
        .ok_or_else(|| format!("{} is not a file", file.display()))?;
    copy(file, &dir.join(name))
}

/// `cp FROM TO` to a new file: the source's mode within the umask, so the programs stay
/// executable.
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    let error = |e: std::io::Error| format!("{}: {e}", from.display());
    let data = fs::read(from).map_err(error)?;
    let permissions = fs::metadata(from).map_err(error)?.permissions();
    #[cfg(unix)]
    let mode = std::os::unix::fs::PermissionsExt::mode(&permissions);
    #[cfg(not(unix))]
    let mode = if permissions.readonly() { 0o444 } else { 0o666 };
    create(to, &data, mode)
}

/// A new file holding `data`, created with `mode` within the process umask as tar and cp create
/// theirs (on Windows only the read-only bit counts).
fn create(path: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    use std::io::Write;
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode & 0o7777);
    options
        .open(path)
        .and_then(|mut file| file.write_all(data))
        .map_err(error)?;
    if cfg!(not(unix)) && mode & 0o222 == 0 {
        let mut permissions = fs::metadata(path).map_err(error)?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(path, permissions).map_err(error)?;
    }
    Ok(())
}

/// A NUL-terminated tar header field.
fn field(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len())]
}

fn octal(bytes: &[u8]) -> Result<u64, String> {
    let text = std::str::from_utf8(field(bytes)).map_err(|e| e.to_string())?;
    let text = text.trim_matches(|c: char| c == ' ' || c == '\0');
    u64::from_str_radix(if text.is_empty() { "0" } else { text }, 8)
        .map_err(|e| format!("bad tar number {text:?}: {e}"))
}

/// `path` under `out`, refusing anything that would land outside it.
fn inside(out: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path.trim_end_matches('/'));
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!("unsafe path in the archive: {path}"));
    }
    Ok(out.join(relative))
}

/// The `path` record of a pax extended header, if it has one.
fn pax_path(mut records: &[u8]) -> Result<Option<String>, String> {
    let mut path = None;
    while !records.is_empty() {
        let space = records
            .iter()
            .position(|b| *b == b' ')
            .ok_or("bad pax record")?;
        let length: usize = std::str::from_utf8(&records[..space])
            .ok()
            .and_then(|n| n.parse().ok())
            .filter(|n| *n > space && *n <= records.len())
            .ok_or("bad pax record length")?;
        let record = &records[space + 1..length - 1];
        if let Some(value) = record.strip_prefix(b"path=") {
            path = Some(String::from_utf8(value.to_vec()).map_err(|e| e.to_string())?);
        }
        records = &records[length..];
    }
    Ok(path)
}

/// `tar -x -C out` for the ustar/pax archives `git archive` writes: directories and regular
/// files, created with the archive's modes within the process umask as tar creates them for an
/// ordinary user, so executables stay executable.
fn extract(tar: &[u8], out: &Path) -> Result<(), String> {
    let mut pos = 0;
    let mut long_path = None;
    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        if header.iter().all(|b| *b == 0) {
            return Ok(());
        }
        let size = octal(&header[124..136])? as usize;
        let start = pos + 512;
        let data = tar
            .get(start..start + size)
            .ok_or("the archive ends inside an entry")?;
        pos = start + size.div_ceil(512) * 512;
        let path = match long_path.take() {
            Some(path) => path,
            None => {
                let name = String::from_utf8_lossy(field(&header[..100])).into_owned();
                let prefix = String::from_utf8_lossy(field(&header[345..500])).into_owned();
                if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                }
            }
        };
        let mode = octal(&header[100..108])? as u32;
        match header[156] {
            // The global header holds the commit id.
            b'g' => {}
            b'x' => long_path = pax_path(data)?,
            b'5' => {
                let dir = inside(out, &path)?;
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true);
                #[cfg(unix)]
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode & 0o7777);
                builder
                    .create(&dir)
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            b'0' | 0 => {
                let file = inside(out, &path)?;
                if let Some(parent) = file.parent() {
                    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                create(&file, data, mode)?;
            }
            kind => {
                return Err(format!(
                    "{path}: unsupported entry type {:?} in the archive",
                    kind as char
                ));
            }
        }
    }
    Err("the archive has no end".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(name: &str, mode: u32, size: usize, kind: u8) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(format!("{mode:07o}").as_bytes());
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = kind;
        h[257..263].copy_from_slice(b"ustar\0");
        h
    }

    fn entry(tar: &mut Vec<u8>, name: &str, mode: u32, kind: u8, data: &[u8]) {
        tar.extend(header(name, mode, data.len(), kind));
        tar.extend(data);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }

    #[test]
    fn each_worktree_finds_its_own_checkout() {
        let base = std::env::temp_dir().join(format!("xtask-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let [one, two] = ["one", "two"].map(|name| base.join(name));
        for checkout in [&one, &two] {
            fs::create_dir_all(checkout.join("xtask")).unwrap();
            fs::write(checkout.join("xtask/Cargo.toml"), "").unwrap();
            fs::create_dir_all(checkout.join("crates/sunrise-client/src")).unwrap();
        }
        assert_eq!(checkout_above(&one), Some(one.clone()));
        assert_eq!(
            checkout_above(&two.join("crates/sunrise-client/src")),
            Some(two.clone())
        );
        assert_eq!(checkout_above(&base), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn archives_extract_with_their_paths_and_modes() {
        let out = std::env::temp_dir().join(format!("xtask-extract-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        let long = format!("tools/{}/run.sh", "d".repeat(120));
        let pax = format!("path={long}\n");
        let pax = format!("{} {pax}", pax.len() + 4);
        let mut tar = Vec::new();
        entry(
            &mut tar,
            "pax_global_header",
            0o666,
            b'g',
            b"52 comment=abc\n",
        );
        entry(&mut tar, "tools/", 0o775, b'5', b"");
        entry(&mut tar, "tools/a.py", 0o664, b'0', b"print(1)\n");
        entry(&mut tar, "tools/b.sh", 0o775, b'0', b"#!/bin/sh\n");
        entry(&mut tar, "PaxHeaders/x", 0o666, b'x', pax.as_bytes());
        entry(&mut tar, "ignored-name", 0o775, b'0', b"long\n");
        tar.extend([0; 1024]);
        extract(&tar, &out).unwrap();
        assert_eq!(fs::read(out.join("tools/a.py")).unwrap(), b"print(1)\n");
        assert_eq!(fs::read(out.join(&long)).unwrap(), b"long\n");
        assert!(!out.join("ignored-name").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &str| fs::metadata(out.join(p)).unwrap().permissions().mode();
            assert_eq!(mode("tools/a.py") & 0o111, 0);
            assert_eq!(mode("tools/b.sh") & 0o100, 0o100);
            assert_eq!(mode(&long) & 0o100, 0o100);
            assert_eq!(mode("tools") & 0o100, 0o100);
        }
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn missing_inputs_are_named_before_the_folder_is_touched() {
        let base = std::env::temp_dir().join(format!("xtask-preflight-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let bin = base.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for name in [
            "sunrise-client",
            "sunrise-ctl",
            "sunrise-server",
            "sunrise-port-pack",
        ] {
            fs::write(bin.join(name), b"").unwrap();
        }
        let out = base.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("kept"), b"").unwrap();
        let error = package(&bin.join("sunrise-client"), &out, true).unwrap_err();
        assert!(error.contains("sunrise-prepare"), "{error}");
        assert!(!error.contains("sunrise-ctl,"), "{error}");
        assert!(
            out.join("kept").is_file(),
            "the packager ran before the check"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn archives_stay_inside_the_folder() {
        let out = Path::new("out");
        assert!(inside(out, "../x").is_err());
        assert!(inside(out, "/etc/x").is_err());
        assert_eq!(inside(out, "tools/").unwrap(), out.join("tools"));
        let mut tar = Vec::new();
        entry(&mut tar, "link", 0o777, b'2', b"");
        tar.extend([0; 1024]);
        assert!(extract(&tar, out).unwrap_err().contains("unsupported"));
    }

    #[test]
    fn copy_builtins_stages_by_side_and_refuses_client_registry_content() {
        use sunrise_mod_package::manifest::Side;
        let scratch = std::env::temp_dir().join(format!("xtask-builtins-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let src = scratch.join("extras");
        // Missing `side` uses Rust's Side::default() (Client). Folder name can differ from manifest id,
        // and Rust crate files beside `sunrise-mod.toml` are not staged into the package.
        let probe = src.join("mods/probe");
        fs::create_dir_all(probe.join("assets/sunrise_probe/lang")).unwrap();
        fs::create_dir_all(probe.join("src")).unwrap();
        fs::write(probe.join("Cargo.toml"), "[package]\nname = 'probe'\n").unwrap();
        fs::write(probe.join("src/lib.rs"), "").unwrap();
        fs::write(
            probe.join("sunrise-mod.toml"),
            "id='sunrise_probe'\nname='Probe'\nversion='0.1.0'\nbuiltin=true\n",
        )
        .unwrap();
        fs::write(probe.join("assets/sunrise_probe/lang/en_us.json"), "{}").unwrap();
        // A directory without `sunrise-mod.toml` is ignored.
        fs::create_dir_all(src.join("mods/notes")).unwrap();
        // A `side = "both"` library in `extras/libraries/` stages on both client and server.
        let shared = src.join("libraries/shared");
        fs::create_dir_all(&shared).unwrap();
        fs::write(
            shared.join("sunrise-mod.toml"),
            "id='sunrise_shared'\nname='Shared'\nversion='0.1.0'\nside='both'\nbuiltin=true\nlibrary=true\n",
        )
        .unwrap();
        // A `side = "server"` built-in stages on both client (for single-player integrated server)
        // and dedicated server.
        let srv = src.join("mods/pregen_probe");
        fs::create_dir_all(&srv).unwrap();
        fs::write(
            srv.join("sunrise-mod.toml"),
            "id='sunrise_pregen_probe'\nname='Pregen'\nversion='0.1.0'\nside='server'\nbuiltin=true\n",
        )
        .unwrap();

        let client_out = scratch.join("client");
        let client_files = copy_builtins_from(&src, &client_out, Side::Client).unwrap();
        assert_eq!(
            client_files,
            [
                "sunrise-native-mods/sunrise_pregen_probe/sunrise-mod.toml",
                "sunrise-native-mods/sunrise_probe/assets/sunrise_probe/lang/en_us.json",
                "sunrise-native-mods/sunrise_probe/sunrise-mod.toml",
                "sunrise-native-mods/sunrise_shared/sunrise-mod.toml",
            ]
        );
        let server_out = scratch.join("server");
        let server_files = copy_builtins_from(&src, &server_out, Side::Server).unwrap();
        assert_eq!(
            server_files,
            [
                "sunrise-native-mods/sunrise_pregen_probe/sunrise-mod.toml",
                "sunrise-native-mods/sunrise_shared/sunrise-mod.toml",
            ]
        );
        assert!(
            !server_out
                .join("sunrise-native-mods/sunrise_probe")
                .exists()
        );
        // A crate in `extras/libraries/` without `library = true` is refused.
        let bad_lib = src.join("libraries/bad_lib");
        fs::create_dir_all(&bad_lib).unwrap();
        fs::write(
            bad_lib.join("sunrise-mod.toml"),
            "id='bad_lib'\nname='Bad'\nversion='0.1.0'\nbuiltin=true\n",
        )
        .unwrap();
        let lib_err = copy_builtins_from(&src, &client_out, Side::Client).unwrap_err();
        assert!(lib_err.contains("library = true"), "{lib_err}");
        fs::remove_dir_all(&bad_lib).unwrap();
        // Adding registry content under data/<id>/sunrise/ to a client built-in fails packaging.
        fs::create_dir_all(probe.join("data/sunrise_probe/sunrise/block")).unwrap();
        fs::write(
            probe.join("data/sunrise_probe/sunrise/block/bad.json"),
            r#"{"template":"minecraft:stone"}"#,
        )
        .unwrap();
        let err = copy_builtins_from(&src, &client_out, Side::Client).unwrap_err();
        assert!(err.contains("adds registry entries"), "{err}");
        fs::remove_dir_all(&scratch).unwrap();
    }
}
