//! `cargo sunrise-mod`: make Sunrise content mods (`docs/modpacks.md`): blocks,
//! items, data and assets, no code. Code mods are native (docs/modding/src/how-to/native-mods.md).
//!
//! - `new <path> [--name "Name"]`: a content mod from the template; with
//!   `--template native [--sunrise <build>]`, a code mod pinned to the current Nightly's
//!   SDK unless `--sunrise` names another build (a release tag such as `nightly-<date>` or `26.3-0.1.0`, or a sha), with that SDK fetched
//!   into `.sunrise/sdk/` (`sdk_fetch.rs`).
//! - `pin [<build>]`: repin a native mod and diff/refresh declared internals.
//! - `self-update`: install the newest signed standalone tool without changing any project's SDK pin.
//! - `internals sync [--repo <path>]`: sync declarations for native mods.
//! - `internals add <path>… [--kind <kind>]`: declare internals from the prebuilt catalog.
//! - `build [--update-lock] [--timings] [--verbose]`: the `.smod` in `target/sunrise-mod/`, with the mod's `assets/`
//!   and `data/`; a native mod is compiled first (`dev.rs`).
//! - `release [<version>|patch|minor|major] [--check] [--pull-request]`, `release setup`: prepare or publish a tagged
//!   release using the registry's shared workflow (`author_release.rs`).
//! - `collection [--check]`: check a registry collection kept in this folder and propose it from the
//!   author's fork of the registry (`collection.rs`).
//! - `run [--game <sunrise-client>] [--resources <folder>] [--jars <dir>] [-- <game args>]`: build, then play with
//!   the mod.
//! - `check [--uses] [--release <tag>]` in a mod folder: the package rules, page and render pipeline
//!   shaders; for a native mod, Rust and what the mod uses of its pinned build (`sdk_cmds.rs`).
//! - `check <file> [--kind <kind>] [--attestation <bundle>] [--repository <id>] [--json]`: check a release package
//!   (`.smod`, `.spack`, resource pack `.zip`, `.sshader`).
//! - `hooks <text> [--all]`: search the pinned build's hooks (or every item) in the SDK `check` already
//!   prepared, fetching and writing nothing.
//! - `sdk diff <build> <build>`: what changed in the surface between two builds.
//! - `check [<file.smod>] --build <name> [--build <name>]…`: whether the mod fits each build; exit 0 when all
//!   do, 1 when one does not, 2 when it cannot be told.
//! - `use-jar <path | modrinth-url | <project> <version>>`: list an exact original Java jar as a passive asset/data source, downloading it from Modrinth when given a Modrinth reference.
//! - `native-build < plan.json`: compile native mods against an unpacked SDK
//!   (docs/modding/src/reference/sdk/08-native-build.md).
//! - `native-check < plan.json`: how native mods stand against one build before anything compiles (the same page).
//! - `native-discover < plan.json`, `native-lock < plan.json`: a native mod's internals or its pinned game's build data, and its registry lock (the same page).
//! - `native-layout < plan.json`: a local prebuilt game checked and laid out as an SDK's slices (the same page).
use sunrise_mod_package::{Content, Manifest, Package, manifest::MANIFEST};
use sunrise_native_build::{BuildDiagnostics, CompilerStderr, Timings};
mod author_release;
mod bounded;
mod check;
mod collection;
mod dev;
mod help;
mod internals;
mod jar;
mod native_build;
mod options;
mod page;
mod registry_source;
mod sdk_cmds;
mod sdk_fetch;
mod sdk_notes;
mod self_update;
mod uses_table;

use options::Options;
use std::{
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const RUN_DIR: &str = "target/sunrise-mod/run";

/// What `--version` prints: the commit this tool was built from, which tells a user whether it is as new as the
/// rolling release (`tool.json`'s `commit` in the `mod-tool` release), and the `native-*` contract number it speaks.
fn version_line() -> String {
    format!(
        "cargo-sunrise-mod commit {} native-contract {}",
        sunrise_native_build::contract::TOOL_COMMIT,
        sunrise_native_build::contract::CONTRACT
    )
}

fn main() -> ExitCode {
    // A native build's registry route, and internals discovery, run this program as Cargo's rustc wrapper.
    if let Some(code) = sunrise_native_build::registry_rustc::wrapper()
        .or_else(sunrise_native_build::discover::rustc_wrapper)
    {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    // The uses scan parses a mod's source in a child, this program started again: run its part
    // and exit.
    let entry = mod_surface::child::child_entry();
    // Cargo runs `cargo-sunrise-mod sunrise-mod <args>`.
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "sunrise-mod") {
        args.remove(0);
    }
    if args.first().is_some_and(|a| a == "--version" || a == "-V") {
        println!("{}", version_line());
        return ExitCode::SUCCESS;
    }
    if let Some((command, rest)) = args.split_first()
        && help::asked(rest)
        && let Some(text) = help::of(command)
    {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    let command = args.first().map(String::as_str);
    let result = match command {
        Some("new") => new(&args[1..], &sdk_fetch::fetch_pinned),
        Some("build") => build_command(entry, &args[1..]).map(drop),
        Some("release") => author_release::run(entry, Path::new("."), &args[1..]),
        Some("collection") => collection::run(Path::new("."), &args[1..]),
        Some("run") => run(&args[1..]).map_err(|e| e.to_string()),
        Some("check") => match check_args(&args[1..]) {
            Ok(Check::Folder {
                uses,
                with,
                release,
            }) => sdk_cmds::check_mod(entry, Path::new("."), uses, &with, release),
            Ok(Check::File(file)) => check(file),
            Ok(Check::Fit { package, builds }) => {
                let code = sdk_cmds::check_fit(entry, package, &builds);
                if code != ExitCode::SUCCESS {
                    return code;
                }
                Ok(())
            }
            Err((code, error)) => {
                eprintln!("error: {error}");
                return code;
            }
        },
        Some("hooks") => sdk_cmds::hooks(&args[1..]),
        Some("sdk") => sdk_cmds::sdk(&args[1..]),
        Some("use-jar") => jar::run(&args[1..]),
        Some("self-update") => self_update::run(&args[1..]),
        Some("native-build") => return native_build::run(&args[1..]),
        Some("native-check") => return native_build::check(&args[1..]),
        Some("native-discover") => return native_build::discover(&args[1..]),
        Some("native-lock") => return native_build::lock(&args[1..]),
        Some("native-layout") => return native_build::layout(&args[1..]),
        Some("internals") => internals::run(&args[1..]),
        Some("pin") => pin_args(&args[1..]).and_then(|build| {
            // The project's own manifest first: a content mod pins no build, and offline it must
            // hear that rather than a lookup failure.
            pinned_manifest(Path::new("."))?;
            // Resolved once: the report and the manifest name the same build, even when a Nightly
            // is published in between.
            let default_nightly = default_nightly_tag();
            let requested = build.unwrap_or(&default_nightly);
            let sunrise = resolve_build(requested)?;
            let project = Path::new(".");
            // The lock names the SDK's local packages, so it moves with the pin: a release
            // refuses a lock Cargo would change. A linked lock would be rewritten outside the
            // project, so it is refused before the pin moves.
            let lock = std::fs::symlink_metadata(project.join("Cargo.lock")).ok();
            if lock.as_ref().is_some_and(|lock| lock.is_symlink()) {
                return Err("Cargo.lock is a link; pin follows it with the project's own file".into());
            }
            let fetched = sdk_fetch::fetch_build(project, &sunrise)
                .map_err(|e| sdk_fetch::named(requested, &sunrise, e))?;
            sdk_fetch::check_requested_game(requested, &fetched.index.build.game)
                .map_err(|e| sdk_fetch::named(requested, &sunrise, e))?;
            sdk_cmds::pin_report(entry, project, &sunrise)?;
            repin(project, &sdk_fetch::fetch_build, requested, &sunrise)?;
            if lock.is_some() {
                sdk_fetch::fetch_pinned(project, &sunrise)
                    .and_then(|_| dev::native_sdk(&dev::cache_dir()?, &sunrise))
                    .and_then(|sdk| dev::refresh_lock(&sdk.rust, project))
                    .map_err(|e| {
                        format!("Cargo.lock did not follow the new pin: {e}\nRun `cargo sunrise-mod pin {sunrise}` again once that is fixed.")
                    })?;
                println!("Updated Cargo.lock to the new SDK");
            }
            println!("Run `cargo sunrise-mod check`.");
            Ok(())
        }),
        None | Some("--help" | "-h") => {
            print!("{}", help::short());
            Ok(())
        }
        Some("help") => help::run(&args[1..]).map(|text| print!("{text}")),
        Some(other) => Err(help::unknown(other)),
    };
    match result {
        Ok(()) => {
            // `hooks` reads the prepared SDK's catalog and does not check for tool updates.
            if command.is_some_and(|c| help::is_everyday(c) && c != "hooks") {
                self_update::notice();
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct BuildArgs<'a> {
    update_lock: bool,
    with: Vec<&'a Path>,
    diagnostics: BuildDiagnostics,
}

fn build_args(args: &[String]) -> Result<BuildArgs<'_>, String> {
    let mut options = Options::new("build", args, &["--with"]);
    let with = options
        .values("--with")?
        .into_iter()
        .map(Path::new)
        .collect::<Vec<_>>();
    let update_lock = options.switch("--update-lock");
    let timings = if options.switch("--timings") {
        Timings::Html
    } else {
        Timings::Off
    };
    let stderr = if options.switch("--verbose") | options.switch("-v") {
        CompilerStderr::Mirror
    } else {
        CompilerStderr::LogOnly
    };
    options.finish()?;
    Ok(BuildArgs {
        update_lock,
        with,
        diagnostics: BuildDiagnostics { timings, stderr },
    })
}

/// Compile once through native-build, then write the source package.
fn build_command(
    entry: mod_surface::child::ChildEntry,
    args: &[String],
) -> Result<PathBuf, String> {
    let BuildArgs {
        update_lock,
        with,
        diagnostics,
    } = build_args(args)?;
    let root = Path::new(".");
    let package = Package::read(root)?;
    let native = package.is_native();
    if !native {
        if !with.is_empty() {
            return Err("build --with supplies libraries to a native mod".into());
        }
        if update_lock {
            return Err(format!(
                "build --update-lock rewrites a native mod's Cargo.lock; {MANIFEST} has no [native] table"
            ));
        }
        if diagnostics.timings == Timings::Html {
            return Err("build --timings is only for native mods".into());
        }
        if diagnostics.stderr == CompilerStderr::Mirror {
            return Err("build --verbose/-v is only for native mods".into());
        }
    }
    let output = PackageOutput::prepare(root, &package.manifest)?;
    let bundle = native
        .then(|| dev::project_bundle(root, &package))
        .transpose()?;
    // The SDK source is refused (`E_SDK_SOURCE`) before any SDK is fetched.
    let cargo = bundle
        .as_ref()
        .map(|bundle| sunrise_native_build::api::Project::read(bundle).map_err(|e| e.to_string()))
        .transpose()?;
    if cargo.is_some() {
        fetched(root)?;
    }
    let built = cargo
        .as_ref()
        .map(|cargo| {
            dev::build(
                cargo,
                &package,
                &with,
                update_lock,
                sunrise_native_build::contract::TargetName::Client,
                false,
                diagnostics,
            )
        })
        .transpose()?;
    let path = build(
        entry,
        &package,
        &output,
        built.as_ref().map(|built| built.mixins.as_str()),
    )?;
    println!("Built {}", path.display());
    if let Some(bundle) = page::write_bundle(root, &output.dir, &package.manifest)? {
        println!("Built {}", bundle.display());
    }
    Ok(path)
}

/// The manifest in `dir`, read within its size bound.
fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    Manifest::parse(&bounded::read(&dir.join(MANIFEST), bounded::MAX_MANIFEST)?)
}

/// The SDK the project at `dir` pins, fetched into its `.sunrise/sdk/` when missing or stale.
fn fetched(dir: &Path) -> Result<(), String> {
    print_sdk(&sdk_fetch::ensure_sdk(dir)?);
    Ok(())
}

fn print_sdk(sdk: &sdk_fetch::PinnedSdk) {
    println!(
        "SDK {} (build {}) in {}",
        sdk.name,
        sdk.build(),
        sdk.dir.display()
    );
}

/// Fetches a build's verified SDK for a project.
type FetchSdk<'a> = &'a dyn Fn(&Path, &str) -> Result<sdk_fetch::PinnedSdk, String>;

const PAGE_TEMPLATE: [(&str, &str); 2] = [
    (
        sunrise_mod_package::page::PAGE_FILE,
        include_str!("../template/page.toml"),
    ),
    ("page/.gitkeep", ""),
];

/// Makes the mod `args` asks for, fetching its SDK with `fetch` if it has native code.
fn new(args: &[String], fetch: FetchSdk) -> Result<(), String> {
    new_with(args, &resolve_build, fetch)
}

fn new_with(
    args: &[String],
    resolve: &dyn Fn(&str) -> Result<String, String>,
    fetch: FetchSdk,
) -> Result<(), String> {
    let usage = || help::of("new").expect("new has help");
    let unexpected = |arg: &str| {
        let reason = match arg {
            "--native" | "--content" => {
                format!("unknown option {arg}; use --template {}", &arg[2..])
            }
            _ => format!("unexpected argument {arg}"),
        };
        format!("{reason}\n{}", usage().trim_end())
    };
    let (path, options) = args.split_first().ok_or_else(usage)?;
    if path.starts_with('-') {
        return Err(unexpected(path));
    }
    let (mut name, mut template, mut sunrise) = (None, None, None);
    let mut options = options.iter().map(String::as_str);
    while let Some(option) = options.next() {
        let slot = match option {
            "--name" => &mut name,
            "--template" => &mut template,
            "--sunrise" => &mut sunrise,
            _ => return Err(unexpected(option)),
        };
        let value = options
            .next()
            .ok_or_else(|| format!("missing value after {option}\n{}", usage().trim_end()))?;
        if slot.replace(value).is_some() {
            return Err(format!(
                "{option} may only be given once\n{}",
                usage().trim_end()
            ));
        }
    }
    let dir = Path::new(path);
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    let base = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the path needs a folder name")?;
    let id: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let name = name.map_or_else(|| base.replace(['-', '_'], " "), str::to_string);
    // `{id}` is filled first and `{name}` only where a template takes the display name, as the text
    // its file needs: a TOML string in the manifest, the raw name in the README. Nothing is scanned
    // for placeholders after a name is put in.
    let toml_name = toml_edit::Value::from(name.as_str()).to_string();
    let fill = |file: &str, text: &str| {
        let text = text.replace("{id}", &id);
        match file {
            MANIFEST => text.replace("{name}", &toml_name),
            "README.md" => text.replace("{name}", &name),
            _ => text,
        }
    };
    match template {
        None | Some("content") if sunrise.is_some() => {
            return Err("--sunrise needs --template native".into());
        }
        None | Some("content") => {}
        Some("native") => return new_native(dir, &id, sunrise, resolve, fetch, fill),
        Some(_) => return Err("--template is content or native".into()),
    }
    let manifest_text = fill(
        MANIFEST,
        include_str!("../template/content/sunrise-mod.toml"),
    );
    let manifest = Manifest::parse(&manifest_text)?;
    // A block copying a vanilla one, with its model, name, loot, recipe and tag.
    let files = [
        (
            "data/{id}/sunrise/block/glowing_amethyst.json",
            include_str!("../template/content/block.json"),
        ),
        (
            "assets/{id}/blockstates/glowing_amethyst.json",
            include_str!("../template/content/blockstate.json"),
        ),
        (
            "assets/{id}/models/block/glowing_amethyst.json",
            include_str!("../template/content/model.json"),
        ),
        (
            "assets/{id}/items/glowing_amethyst.json",
            include_str!("../template/content/item.json"),
        ),
        (
            "assets/{id}/lang/en_us.json",
            include_str!("../template/content/lang.json"),
        ),
        (
            "data/{id}/loot_table/blocks/glowing_amethyst.json",
            include_str!("../template/content/loot.json"),
        ),
        (
            "data/{id}/recipe/glowing_amethyst.json",
            include_str!("../template/content/recipe.json"),
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json",
            include_str!("../template/content/pickaxe.json"),
        ),
        (".gitignore", include_str!("../template/gitignore")),
    ];
    let rendered = files.into_iter().chain(PAGE_TEMPLATE).map(|(file, text)| {
        let file = file.replace("{id}", &id);
        let text = fill(&file, text);
        (file, text)
    });
    for (file, text) in std::iter::once((MANIFEST.to_owned(), manifest_text)).chain(rendered) {
        let to = dir.join(file);
        std::fs::create_dir_all(to.parent().expect("a file in the mod"))
            .map_err(|e| e.to_string())?;
        std::fs::write(&to, text).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    Content::read(dir, &manifest)?;
    author_release::scaffold(dir)?;
    println!(
        "Created {} (mod id {id}). Next: cd {path} && cargo sunrise-mod build, then copy \
         target/sunrise-mod/{id}.smod into your game folder's sunrise-mods/ \
         (docs/modding/src/start/first-content-mod.md)",
        dir.display()
    );
    Ok(())
}

fn default_nightly_tag_for(game: &str) -> String {
    if game == sunrise_release_sign::LEGACY_GAME_LINE {
        sunrise_release_sign::NIGHTLY.to_owned()
    } else {
        sunrise_release_sign::channel_tag_for(sunrise_release_sign::Channel::Nightly, Some(game))
    }
}

fn default_nightly_tag() -> String {
    default_nightly_tag_for(sunrise_mod_package::sdk::GAME)
}

fn resolve_keys<'a>(
    base: &sdk_fetch::Base,
    sdk_keys: &'a [sunrise_release_sign::PublicKey],
    release_keys: &'a [sunrise_release_sign::PublicKey],
    sunrise: &str,
) -> &'a [sunrise_release_sign::PublicKey] {
    // Only local folder Nightly fixtures use debug-only SDK trust; URLs and stable/dev tags stay on release keys.
    if matches!(base, sdk_fetch::Base::Folder(_))
        && sunrise_release_sign::parse_nightly_tag(sunrise).is_some()
    {
        sdk_keys
    } else {
        release_keys
    }
}

fn resolve_build_from(
    base: &sdk_fetch::Base,
    sdk_keys: &[sunrise_release_sign::PublicKey],
    release_keys: &[sunrise_release_sign::PublicKey],
    sunrise: &str,
) -> Result<String, String> {
    sdk_fetch::resolve(
        base,
        resolve_keys(base, sdk_keys, release_keys, sunrise),
        sunrise,
    )
}

/// Resolve the build name (a sha or release tag) that a native mod will pin.
fn resolve_build(sunrise: &str) -> Result<String, String> {
    let base = sdk_fetch::Base::from_env();
    resolve_build_from(
        &base,
        &sdk_fetch::keys(),
        &sdk_fetch::release_keys(),
        sunrise,
    )
}

/// The optional build in `pin [<build>]`.
fn pin_args(args: &[String]) -> Result<Option<&str>, String> {
    let mut options = Options::new("pin", args, &[]);
    let build = options.at_most_one()?;
    options.finish()?;
    Ok(build)
}

/// The manifest `pin` works on, read before any build is resolved: its path and text, and the
/// refusal of a content mod, which pins no game build.
fn pinned_manifest(dir: &Path) -> Result<(PathBuf, String, Manifest), String> {
    let path = dir.join(MANIFEST);
    let text = bounded::read(&path, bounded::MAX_MANIFEST)?;
    let manifest = Manifest::parse(&text)?;
    if manifest.native.is_none() {
        return Err(format!("{MANIFEST}: a content mod pins no game build"));
    }
    Ok((path, text, manifest))
}

/// Repins a native mod to a build and the game its SDK names, checking internals before writing.
fn repin(dir: &Path, fetch: FetchSdk, requested: &str, sunrise: &str) -> Result<(), String> {
    let (path, text, manifest) = pinned_manifest(dir)?;
    let native = manifest
        .native
        .as_ref()
        .expect("pinned_manifest checked the pin");
    // The new build's SDK must exist and verify before anything is written; the mixins revision
    // is the SDK's own unless the manifest pins one.
    let sdk = fetch(dir, sunrise).map_err(|e| sdk_fetch::named(requested, sunrise, e))?;
    sdk_fetch::check_requested_game(requested, &sdk.index.build.game)
        .map_err(|e| sdk_fetch::named(requested, sunrise, e))?;
    let game = sdk.index.build.game.as_str();
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !manifest.internals.is_empty() {
        // #2593: these become the pinned catalogs with the mod's own modules applied.
        let old = internals::load(dir, &native.sunrise)?;
        let new = internals::load(dir, sunrise)?;
        print!("{}", internals::refresh(&manifest, &mut doc, &old, &new)?);
    }
    internals::set_string(
        doc["native"]["sunrise"].as_value_mut().expect("native pin"),
        sunrise,
    );
    internals::set_string(
        doc["native"]["game"].as_value_mut().expect("native game"),
        game,
    );
    // A written top-level `game` must keep agreeing with `[native] game`.
    if let Some(written) = doc.get_mut("game").and_then(|item| item.as_value_mut()) {
        internals::set_string(written, game);
    }
    // Every check passes before anything is written.
    let text = doc.to_string();
    Manifest::parse(&text)?;
    // A cloned project's linked manifest must not repin a file outside it.
    let inside = |p: &Path| std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
    if !inside(&path)?.starts_with(inside(dir)?) {
        return Err(format!(
            "{} links outside the project; pin it where it is",
            path.display()
        ));
    }
    // The old pin's SDK is removed after the write: a linked folder on the way would send the
    // removal outside the project, so it is refused before anything changes.
    for folder in [dir.join(".sunrise"), dir.join(sdk_fetch::DIR)] {
        internals::check_output_dir(&folder)?;
    }
    internals::atomic_write_manifest(&path, text)?;
    // The old pin's SDK goes; the next command fetches this one.
    if let Err(e) = std::fs::remove_dir_all(dir.join(sdk_fetch::DIR))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("{}: {e}", sdk_fetch::DIR));
    }
    if native.game == game {
        println!("Pinned to Sunrise {sunrise}");
    } else {
        println!(
            "Pinned to Sunrise {sunrise}, for Minecraft {game} (was {})",
            native.game
        );
    }
    Ok(())
}

/// A flat native mod project pins its game build in `[native] sunrise` and names the SDK in
/// `Cargo.toml` by path (`.sunrise/sdk/api/crates/sunrise-mod-api`).
fn new_native(
    dir: &Path,
    id: &str,
    sunrise: Option<&str>,
    resolve: &dyn Fn(&str) -> Result<String, String>,
    fetch: FetchSdk,
    fill: impl Fn(&str, &str) -> String,
) -> Result<(), String> {
    if id.len() > 64 {
        return Err(format!("mod id {id}: 64 characters at most"));
    }
    let default_nightly = default_nightly_tag();
    let requested = sunrise.unwrap_or(&default_nightly);
    let sunrise = resolve(requested)?;
    let sunrise = sunrise.as_str();
    // The folder is made exclusively, so anything already at the path (a dangling link included)
    // is refused untouched, and a failed fetch removes only what this run made.
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::create_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("{} already exists", dir.display()),
        _ => format!("{}: {e}", dir.display()),
    })?;
    // The SDK is fetched now, so a failed pin leaves no folder; the mixins revision is its own.
    let sdk = fetch(dir, sunrise)
        .inspect_err(|_| {
            let _ = std::fs::remove_dir_all(dir);
        })
        .map_err(|e| sdk_fetch::named(requested, sunrise, e))?;
    sdk_fetch::check_requested_game(requested, &sdk.index.build.game)
        .inspect_err(|_| {
            let _ = std::fs::remove_dir_all(dir);
        })
        .map_err(|e| sdk_fetch::named(requested, sunrise, e))?;
    // The mod is made for the game of the build it pins.
    let manifest = format!(
        "{}\n[native]\ngame = {}\nsunrise = \"{sunrise}\"\n",
        include_str!("../template/native/sunrise-mod.toml"),
        toml_edit::Value::from(sdk.index.build.game.as_str()),
    );
    let files = [
        ("Cargo.toml", include_str!("../template/native/api.toml")),
        ("src/lib.rs", include_str!("../template/native/lib.rs")),
        (MANIFEST, manifest.as_str()),
        (".gitignore", include_str!("../template/gitignore")),
        ("README.md", include_str!("../template/native/README.md")),
    ];
    for (file, text) in files.into_iter().chain(PAGE_TEMPLATE) {
        let to = dir.join(file);
        std::fs::create_dir_all(to.parent().expect("a file in the mod"))
            .map_err(|e| e.to_string())?;
        std::fs::write(&to, fill(file, text)).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    for folder in ["assets", "data"] {
        std::fs::create_dir_all(dir.join(folder)).map_err(|e| e.to_string())?;
    }
    author_release::scaffold(dir)?;
    println!(
        "Created {} (native mod id {id}). Your editor resolves sunrise-mod-api once the SDK is in .sunrise/sdk/: \
         `cargo sunrise-mod check` fetches it in a fresh clone. Next: cd {} && cargo sunrise-mod build",
        dir.display(),
        dir.display(),
    );
    print_sdk(&sdk);
    Ok(())
}

/// Packs the mod in the current folder into `target/sunrise-mod/<id>.smod`: the manifest and
/// the files in `assets/` and `data/`, and for a code mod its source and its uses table, scanned
/// against the pinned build (none for a mod with rows no list can judge).
fn build(
    entry: mod_surface::child::ChildEntry,
    package: &Package,
    output: &PackageOutput,
    mixins: Option<&str>,
) -> Result<PathBuf, String> {
    let root = Path::new(".");
    let uses = if let Some(native) = &package.manifest.native {
        let sdk = sdk_fetch::fetch_pinned(root, &native.sunrise)?;
        let surface = uses_table::surface_of(&sdk)?;
        let scanned = uses_table::scan(entry, root, &package.manifest, surface)?;
        match scanned {
            uses_table::Scanned::Uses(uses) => Some(
                uses_table::table(&uses, &package.manifest, &sdk)?
                    .to_json()
                    .into_bytes(),
            ),
            uses_table::Scanned::Exact(_) => None,
            uses_table::Scanned::Unread(why) => {
                println!(
                    "note: no uses table packed ({why}); the package counts as made for build {} only.",
                    sdk.name
                );
                None
            }
        }
    } else {
        None
    };
    pack_into(root, output, &package.manifest, uses.as_deref(), mixins)
}

fn build_in(root: &Path, manifest: &Manifest) -> Result<PathBuf, String> {
    let output = PackageOutput::prepare(root, manifest)?;
    pack_into(root, &output, manifest, None, None)
}

struct PackageOutput {
    dir: PathBuf,
    path: PathBuf,
}

impl PackageOutput {
    /// Check both output components, then unlink the previous package. A failed build must not
    /// leave a package that a later `check <file>` would report as current.
    fn prepare(root: &Path, manifest: &Manifest) -> Result<Self, String> {
        let target = root.join("target");
        internals::check_output_dir(&target)?;
        let dir = target.join("sunrise-mod");
        internals::check_output_dir(&dir)?;
        let path = dir.join(format!("{}.smod", manifest.id));
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {e}", path.display()));
        }
        Ok(Self { dir, path })
    }
}

/// The manifest text a package carries: the project's with derived `api` and `capabilities`
/// defaults, the top-level `game` line the game checks before it reads the package, and, for a
/// native build, the mixins revision selected by that build.
fn completed_manifest(text: &str, mixins: Option<&str>) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{MANIFEST}: {e}"))?;
    // A native mod is built for the game of its pinned SDK (`[native] game`, validated to agree
    // with a written `game`); a content mod, for the game this tool is built from.
    let line = doc
        .get("native")
        .and_then(|native| native.get("game"))
        .and_then(|game| game.as_str())
        .unwrap_or(sunrise_mod_package::sdk::GAME)
        .to_owned();
    if let Some(written) = doc.get("game").and_then(|game| game.as_str())
        && written != line
    {
        return Err(format!(
            "{MANIFEST}: game = {written:?}, but this build is for game {line}; delete the line, the tool writes it"
        ));
    }
    let root = doc.as_table_mut();
    if !root.contains_key("game") {
        root.insert("game", toml_edit::value(line));
    }
    if !root.contains_key("api") {
        root.insert("api", toml_edit::value(sunrise_mod_package::manifest::API));
    }
    if !root.contains_key("capabilities") {
        let mut names = toml_edit::Array::new();
        for capability in sunrise_mod_package::Capability::derived() {
            names.push(capability.to_string());
        }
        root.insert("capabilities", toml_edit::value(names));
    }
    if let (Some(mixins), Some(native)) = (
        mixins,
        doc.get_mut("native").and_then(|n| n.as_table_like_mut()),
    ) {
        native.insert("mixins", toml_edit::value(mixins));
    }
    Ok(doc.to_string())
}

fn pack_into(
    root: &Path,
    output: &PackageOutput,
    manifest: &Manifest,
    uses: Option<&[u8]>,
    mixins: Option<&str>,
) -> Result<PathBuf, String> {
    check::references(root, manifest)?;
    let text = bounded::read(&root.join(MANIFEST), bounded::MAX_MANIFEST)?;
    let bytes = Package::pack_directory_with(root, uses, Some(completed_manifest(&text, mixins)?))?;
    std::fs::create_dir_all(&output.dir).map_err(|e| e.to_string())?;
    // Written beside it and renamed, so a running game never reads half a file, through a
    // temporary name made new: a link planted at a guessable name is never followed.
    internals::atomic_write(&output.path, bytes)?;
    Ok(output.path.clone())
}

/// What `check` was asked to check.
#[derive(Debug, PartialEq)]
enum Check<'a> {
    /// The mod in this folder.
    Folder {
        uses: bool,
        with: Vec<&'a Path>,
        release: Option<&'a str>,
    },
    File(CheckFile<'a>),
    /// A fit report for the mod in this folder, or for a supplied package.
    Fit {
        package: Option<&'a Path>,
        builds: Vec<&'a str>,
    },
}

/// `check <file>`'s file and options.
#[derive(Debug, PartialEq)]
struct CheckFile<'a> {
    file: &'a str,
    kind: Option<&'a str>,
    attestation: Option<&'a Path>,
    repository: Option<u64>,
    json: bool,
}

/// `--build` selects a fit report. Malformed fit invocations also exit 2: no verdict was reached.
fn check_args(args: &[String]) -> Result<Check<'_>, (ExitCode, String)> {
    let mut options = Options::new(
        "check",
        args,
        &[
            "--build",
            "--kind",
            "--attestation",
            "--repository",
            "--with",
            "--release",
        ],
    );
    let fit_usage_error = |error| (ExitCode::from(2), error);
    let builds = options.values("--build").map_err(fit_usage_error)?;
    if !builds.is_empty() {
        let package = options
            .at_most_one()
            .map_err(fit_usage_error)?
            .map(Path::new);
        options.finish().map_err(fit_usage_error)?;
        return Ok(Check::Fit { package, builds });
    }
    ordinary_check_args(options).map_err(|error| (ExitCode::FAILURE, error))
}

/// A file selects the registry check; no file selects the project check.
fn ordinary_check_args(mut options: Options<'_>) -> Result<Check<'_>, String> {
    let release = options.value("--release")?;
    let with = options
        .values("--with")?
        .into_iter()
        .map(Path::new)
        .collect::<Vec<_>>();
    let uses = options.switch("--uses");
    let kind = options.value("--kind")?;
    let attestation = options.value("--attestation")?.map(Path::new);
    let repository = options.value("--repository")?;
    let json = options.switch("--json");
    let file = options.at_most_one()?;
    options.finish()?;
    let of_file = [
        ("--kind", kind.is_some()),
        ("--attestation", attestation.is_some()),
        ("--repository", repository.is_some()),
        ("--json", json),
    ];
    let given = |options: &[(&'static str, bool)]| {
        options
            .iter()
            .find_map(|(name, given)| given.then_some(*name))
    };
    match file {
        Some(file) if uses => Err(format!(
            "check --uses checks the mod in this folder; `check {file}` does not take it"
        )),
        Some(file) if !with.is_empty() => Err(format!(
            "check --with supplies libraries to the mod in this folder; `check {file}` does not take it"
        )),
        Some(file) if release.is_some() => Err(format!(
            "check --release checks the mod in this folder; `check {file}` does not take it"
        )),
        Some(file) => Ok(Check::File(CheckFile {
            file,
            kind,
            attestation,
            repository: repository
                .map(|id| {
                    id.parse()
                        .map_err(|_| "--repository expects a numeric GitHub repository ID")
                })
                .transpose()?,
            json,
        })),
        None => match given(&of_file) {
            Some(name) => Err(format!("check {name} needs a file: check <file> {name}")),
            None => Ok(Check::Folder {
                uses,
                with,
                release,
            }),
        },
    }
}

/// `check <file>`: validate a release package and verify the attestation for a mod.
fn check(wanted: CheckFile<'_>) -> Result<(), String> {
    let CheckFile {
        file,
        kind,
        attestation,
        repository,
        json,
    } = wanted;
    let path = Path::new(file);
    let kind = kind.map(|k| sunrise_mod_package::index::Kind::from(k.to_string()));
    let report = check::check_release(path, kind, attestation, repository);
    if json {
        let json = match &report {
            Ok(r) => serde_json::json!({"ok": true, "report": r.json()}),
            Err(e) => serde_json::json!({"ok": false, "error": e}),
        };
        println!("{json}");
    }
    let report = report?;
    if !json {
        print!("{}", report.text());
    }
    Ok(())
}

#[derive(Debug)]
enum RunError {
    Build(String),
    Launch { game: String, error: std::io::Error },
    Exit(std::process::ExitStatus),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Build(error) => f.write_str(error),
            Self::Launch { game, error } => write!(
                f,
                "{game}: {error} (pass --game <path to sunrise-client> or set SUNRISE_CLIENT)"
            ),
            Self::Exit(status) => write!(f, "the game exited with {status}"),
        }
    }
}

impl std::error::Error for RunError {}

/// What `run` was asked for; the game's own arguments follow a bare `--`.
#[derive(Debug, PartialEq)]
struct RunArgs<'a> {
    game: Option<&'a str>,
    resources: Option<&'a str>,
    jars: Option<&'a str>,
    with: Vec<&'a Path>,
    extra: &'a [String],
}

fn run_args(args: &[String]) -> Result<RunArgs<'_>, String> {
    let mut options = Options::new("run", args, &["--game", "--resources", "--jars", "--with"]);
    let parsed = RunArgs {
        game: options.value("--game")?,
        resources: options.value("--resources")?,
        jars: options.value("--jars")?,
        with: options
            .values("--with")?
            .into_iter()
            .map(Path::new)
            .collect(),
        extra: options.rest(),
    };
    options.finish()?;
    if parsed
        .jars
        .is_some_and(|a| a.is_empty() || a.starts_with("--"))
    {
        return Err("pass a folder to `cargo sunrise-mod run --jars <dir>`".into());
    }
    Ok(parsed)
}

fn run(args: &[String]) -> Result<(), RunError> {
    let RunArgs {
        game,
        resources,
        jars,
        with,
        extra,
    } = run_args(args).map_err(RunError::Build)?;
    let jars = jars.map(Path::new);
    let project = Path::new(".");
    let package = Package::read(project).map_err(RunError::Build)?;
    if package.is_native() {
        // `--game` and `--resources` are each read for one kind of mod: given for the other,
        // they would be dropped unsaid.
        if game.is_some() {
            return Err(RunError::Build(
                "run --game is for a content mod: a native mod runs on the game of the SDK it pins"
                    .into(),
            ));
        }
        return dev::run(project, &package, &with, resources, jars, extra).map_err(RunError::Build);
    }
    if !with.is_empty() {
        return Err(RunError::Build(
            "run --with supplies libraries to a native mod".into(),
        ));
    }
    if resources.is_some() {
        return Err(RunError::Build(
            "run --resources is for a native mod: for a content mod, give the game its own option after `--` (`run -- --resources <folder>`)".into(),
        ));
    }
    let launch = jar::launch_arguments(project, extra).map_err(RunError::Build)?;
    let home =
        jar::stage_for_run([&package.manifest], project, jars, &launch).map_err(RunError::Build)?;
    // A content mod carries no uses table.
    let path = build_in(project, &package.manifest).map_err(RunError::Build)?;
    let game = game
        .map(str::to_string)
        .or_else(|| std::env::var("SUNRISE_CLIENT").ok())
        .unwrap_or_else(|| "sunrise-client".into());
    let mut command = Command::new(&game);
    if let Some(home) = home {
        command.env("SUNRISE_HOME", home);
    }
    println!("Starting {game} with {}", path.display());
    let status = command
        .arg("--dev-mod")
        .arg(&path)
        .args(extra)
        .status()
        .map_err(|error| RunError::Launch { game, error })?;
    status.success().then_some(()).ok_or(RunError::Exit(status))
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../build.rs"]
mod build_script;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_fetch::tests::{offline, offline_for_game};

    const OLD_BUILD: &str = "0123456789abcdef0123456789abcdef01234567";

    /// An empty list of what a mod uses, made for `made_for`.
    fn uses_list(made_for: &str) -> Vec<u8> {
        use sunrise_mod_package::mod_surface::uses::{USES_SCHEMA, UsesTable};
        UsesTable {
            schema: USES_SCHEMA,
            made_for: made_for.to_owned(),
            entries: Vec::new(),
        }
        .to_json()
        .into_bytes()
    }

    #[test]
    fn new_rejects_unknown_flags_without_creating_a_mod() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        for arg in ["--native", "--content", "--typo", "-x", "--name"] {
            let error = new(&[path.display().to_string(), arg.into()], &offline).unwrap_err();
            assert!(error.contains(arg), "{error}");
            assert!(!path.exists());
        }
    }

    #[test]
    fn new_refuses_repeated_singleton_options() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        let pin = format!("--template native --sunrise {OLD_BUILD} --sunrise {OLD_BUILD}");
        for (option, line) in [
            ("--name", "--name First --name Second"),
            ("--template", "--template content --template native"),
            ("--sunrise", pin.as_str()),
        ] {
            let args: Vec<_> = std::iter::once(path.display().to_string())
                .chain(argv(line))
                .collect();
            let fetch = |_: &Path, _: &str| panic!("a repeated option must not fetch an SDK");
            let error = new(&args, &fetch).unwrap_err();
            assert_eq!(
                error.lines().next().unwrap(),
                format!("{option} may only be given once")
            );
            assert!(!path.exists());
        }
    }

    #[test]
    fn new_refuses_a_build_pin_for_content_templates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        for template in ["", "--template content"] {
            let line = format!("{template} --sunrise {OLD_BUILD}");
            let args: Vec<_> = std::iter::once(path.display().to_string())
                .chain(argv(&line))
                .collect();
            let fetch = |_: &Path, _: &str| panic!("content templates must not fetch an SDK");
            assert_eq!(
                new(&args, &fetch).unwrap_err(),
                "--sunrise needs --template native"
            );
            assert!(!path.exists());
        }
    }

    #[test]
    fn both_templates_scaffold_an_unfinished_registry_page() {
        use sunrise_mod_package::page::Page;
        let workspace = tempfile::tempdir().unwrap();
        for template in ["content", "native"] {
            let project = workspace.path().join(template);
            new(&template_args(&project, template), &offline).unwrap();
            assert!(project.join("page/.gitkeep").is_file());
            let caller =
                std::fs::read_to_string(project.join(".github/workflows/sunrise-release.yml"))
                    .unwrap();
            assert!(caller.contains("tags: ['v*']"));
            assert!(caller.contains(
                "uses: sunrise-org/sunrise-mods/.github/workflows/release.yml@release-v1"
            ));
            let manifest = Package::read(&project).unwrap().manifest;
            let (page, _) = Page::read(&project, &manifest).unwrap().unwrap();
            assert_eq!(
                page.release_problems(None),
                [
                    "page.toml: summary needs at least 25 characters",
                    "page.toml: description needs at least 125 characters",
                    "page.toml: add at least one [[screenshots]] entry",
                ]
            );
        }
    }

    #[test]
    fn a_display_name_round_trips_through_both_manifests_and_stays_raw_in_the_readme() {
        let name = r#"A "quote" and a back\slash, {id} {name} {metadata}"#;
        let workspace = tempfile::tempdir().unwrap();
        for template in ["content", "native"] {
            let project = workspace.path().join(template);
            let mut args = template_args(&project, template);
            args.extend(["--name".into(), name.into()]);
            new(&args, &offline).unwrap();
            assert_eq!(Package::read(&project).unwrap().manifest.name, name);
        }
        let readme = std::fs::read_to_string(workspace.path().join("native/README.md")).unwrap();
        assert_eq!(readme.lines().next().unwrap(), format!("# {name}"));
    }

    #[test]
    fn new_refuses_an_overlong_content_id_before_creating_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let id = "x".repeat(65);
        let path = dir.path().join(&id);
        for args in [
            vec![path.display().to_string()],
            template_args(&path, "content"),
        ] {
            let fetch = |_: &Path, _: &str| panic!("a content template must not fetch an SDK");
            assert_eq!(
                new(&args, &fetch).unwrap_err(),
                format!("{MANIFEST}: id {id:?} is not [a-z0-9_]{{1,64}}")
            );
            assert!(!path.exists());
        }
    }

    #[test]
    fn new_accepts_a_name_beginning_with_a_dash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("garden");
        new(
            &[
                path.display().to_string(),
                "--name".into(),
                "-Garden".into(),
            ],
            &offline,
        )
        .unwrap();
        assert_eq!(Package::read(&path).unwrap().manifest.name, "-Garden");
    }

    #[test]
    fn a_new_native_mod_is_made_for_the_game_of_the_build_it_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        // A signed SDK of another game version than this tool's.
        new(&template_args(&path, "native"), &offline_for_game("26.2")).unwrap();
        let native = Package::read(&path).unwrap().manifest.native.unwrap();
        assert_eq!(native.game, "26.2");
        assert_eq!(native.sunrise, OLD_BUILD);
    }

    #[test]
    fn a_signed_sdk_that_names_no_game_makes_no_mod() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        let error = new(&template_args(&path, "native"), &offline_for_game("")).unwrap_err();
        assert!(error.contains("names no game version"), "{error}");
        // The fetch fails, so the folder it was fetched into goes with it.
        assert!(!path.exists());
    }

    #[test]
    fn pin_makes_the_mod_for_the_game_of_the_new_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        new(&template_args(&path, "native"), &offline).unwrap();
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        repin(&path, &offline_for_game("26.2"), newer, newer).unwrap();
        let native = Package::read(&path).unwrap().manifest.native.unwrap();
        assert_eq!(
            (native.game.as_str(), native.sunrise.as_str()),
            ("26.2", newer)
        );
        let before = std::fs::read(path.join(MANIFEST)).unwrap();
        let newest = "fedcba9876543210fedcba9876543210fedcba98";
        let error = repin(&path, &offline_for_game(""), newest, newest).unwrap_err();
        assert!(error.contains("names no game version"), "{error}");
        assert_eq!(std::fs::read(path.join(MANIFEST)).unwrap(), before);
    }

    #[test]
    fn pin_refreshes_a_written_top_level_game_and_keeps_its_comment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        new(&template_args(&path, "native"), &offline).unwrap();
        let manifest = path.join(MANIFEST);
        let line = sunrise_mod_package::sdk::GAME;
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("game = '{line}' # the line\n{text}")).unwrap();
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        repin(&path, &offline_for_game("26.2"), newer, newer).unwrap();
        let written = std::fs::read_to_string(&manifest).unwrap();
        assert!(
            written.starts_with("game = \"26.2\" # the line\n"),
            "{written}"
        );
        let package = Package::read(&path).unwrap();
        assert_eq!(package.manifest.game.as_deref(), Some("26.2"));
        assert_eq!(package.manifest.native.unwrap().game, "26.2");
    }

    fn build_in(root: &Path) -> Result<PathBuf, String> {
        super::build_in(root, &Package::read(root)?.manifest)
    }

    fn template_args(path: &Path, template: &str) -> Vec<String> {
        let mut args = vec![
            path.display().to_string(),
            "--template".into(),
            template.into(),
        ];
        if template == "native" {
            args.extend(["--sunrise".into(), OLD_BUILD.into()]);
        }
        args
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_link_at_the_path_is_refused_and_left_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &path).unwrap();
        let fetch = |_: &Path, _: &str| panic!("a refused path fetches nothing");
        let error = new(&template_args(&path, "native"), &fetch).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(
            std::fs::read_link(&path).unwrap(),
            dir.path().join("nowhere")
        );
        assert!(!dir.path().join("nowhere").exists());
    }

    #[test]
    fn a_failed_fetch_leaves_no_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        // A fetch that got as far as its folder, as a real one does, then failed.
        let fetch = |project: &Path, _: &str| {
            std::fs::create_dir_all(project.join(sdk_fetch::DIR)).unwrap();
            Err("no signed SDK".into())
        };
        assert_eq!(
            new(&template_args(&path, "native"), &fetch).unwrap_err(),
            "no signed SDK"
        );
        assert!(!path.exists());
        // A folder that was there before is refused, not removed.
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("keep"), "mine").unwrap();
        assert!(new(&template_args(&path, "native"), &fetch).is_err());
        assert_eq!(std::fs::read_to_string(path.join("keep")).unwrap(), "mine");
    }

    #[test]
    fn a_refused_pin_leaves_the_manifest_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        new(&template_args(&path, "native"), &offline).unwrap();
        let before = std::fs::read(path.join(MANIFEST)).unwrap();
        // A build whose SDK cannot be fetched: nothing is written.
        let broken = |_: &Path, _: &str| Err("no such build".to_owned());
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        assert!(repin(&path, &broken, newer, newer).is_err());
        assert_eq!(std::fs::read(path.join(MANIFEST)).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn pin_leaves_a_manifest_linked_outside_the_project_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("greeter");
        new(&template_args(&path, "native"), &offline).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let real = outside.path().join(MANIFEST);
        std::fs::rename(path.join(MANIFEST), &real).unwrap();
        std::os::unix::fs::symlink(&real, path.join(MANIFEST)).unwrap();
        let before = std::fs::read(&real).unwrap();
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        assert!(repin(&path, &offline, newer, newer).is_err());
        assert_eq!(std::fs::read(&real).unwrap(), before);
    }

    #[test]
    fn pin_in_a_content_mod_says_it_pins_no_build() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gems");
        new(&[path.display().to_string()], &offline).unwrap();
        let error = repin(
            &path,
            &offline,
            "nightly",
            "89abcdef0123456789abcdef0123456789abcdef",
        )
        .unwrap_err();
        assert!(error.contains("pins no game build"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_pack_leaves_packages_in_linked_output_directories_alone() {
        use std::{fs, os::unix::fs::symlink};

        let project = tempfile::tempdir().unwrap();
        let root = project.path().join("gems");
        new(&[root.display().to_string()], &offline).unwrap();
        fs::write(
            root.join("assets/gems/models/block/glowing_amethyst.json"),
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"gems:block/gone"}}"#,
        )
        .unwrap();

        let outside = tempfile::tempdir().unwrap();
        let outside_output = outside.path().join("sunrise-mod");
        fs::create_dir(&outside_output).unwrap();
        let previous = outside_output.join("gems.smod");
        fs::write(&previous, b"previous package").unwrap();

        let target = root.join("target");
        symlink(outside.path(), &target).unwrap();
        assert!(build_in(&root).is_err());
        assert_eq!(fs::read(&previous).unwrap(), b"previous package");

        fs::remove_file(&target).unwrap();
        fs::create_dir(&target).unwrap();
        symlink(&outside_output, target.join("sunrise-mod")).unwrap();
        assert!(build_in(&root).is_err());
        assert_eq!(fs::read(&previous).unwrap(), b"previous package");
    }

    #[test]
    fn the_content_template_builds_and_checks_with_no_code() {
        let dir = std::env::temp_dir().join(format!("sunrise-mod-content-{}", std::process::id()));
        let path = dir.join("gems");
        let new_args = [
            path.display().to_string(),
            "--template".into(),
            "content".into(),
        ];
        new(&new_args, &offline).unwrap();
        assert!(!path.join("Cargo.toml").exists());
        // The only workflow is the release caller.
        assert_eq!(
            std::fs::read_dir(path.join(".github/workflows"))
                .unwrap()
                .count(),
            1
        );
        let smod = build_in(&path).unwrap();
        assert_eq!(smod, path.join("target/sunrise-mod/gems.smod"));
        let package = Package::read(&smod).unwrap();
        // A content package carries the game line it was built for, which the game checks first.
        assert_eq!(
            package.manifest.game.as_deref(),
            Some(sunrise_mod_package::sdk::GAME)
        );
        let packed = Package::entry(&smod, MANIFEST, 1 << 20).unwrap().unwrap();
        let packed = String::from_utf8(packed).unwrap();
        assert!(
            packed.contains(&format!("game = \"{}\"", sunrise_mod_package::sdk::GAME)),
            "{packed}"
        );
        assert!(Package::read_for_game(&smod).is_ok());
        let content = Content::read(&smod, &package.manifest).unwrap();
        assert!(
            content
                .files
                .contains(&"data/gems/sunrise/block/glowing_amethyst.json".into())
        );
        assert_eq!(content.files.len(), 8, "{:?}", content.files);
        let report = check::inspect(&smod, check::kind_of(&smod).unwrap()).unwrap();
        assert!(
            report.text().contains("no code: content only"),
            "{}",
            report.text()
        );
        // A build that fails its reference checks leaves no earlier package behind.
        let model = path.join("assets/gems/models/block/glowing_amethyst.json");
        let original = std::fs::read(&model).unwrap();
        std::fs::write(
            &model,
            r#"{"parent":"minecraft:block/cube_all","textures":{"all":"gems:block/gone"}}"#,
        )
        .unwrap();
        let error = build_in(&path).unwrap_err();
        assert!(error.contains("the texture gems:block/gone"), "{error}");
        assert!(!smod.exists());
        std::fs::write(&model, original).unwrap();
        let executable = path.join("assets/gems/mod.exe");
        std::fs::write(&executable, b"\0asm").unwrap();
        assert!(
            build_in(&path)
                .unwrap_err()
                .contains("unsupported executable file")
        );
        std::fs::remove_file(executable).unwrap();
        // Code is native now.
        std::fs::write(path.join("Cargo.toml"), "").unwrap();
        assert!(build_in(&path).unwrap_err().contains("native"));
        assert!(
            new(
                &[
                    dir.join("x").display().to_string(),
                    "--template".into(),
                    "lua".into()
                ],
                &offline
            )
            .is_err()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn native_build_and_check_share_the_content_executable_boundary() {
        use std::io::Write;
        use sunrise_mod_package::manifest::ContentFileError;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("native-content-contract-{}", std::process::id()));
        let path = dir.join("mixed");
        let _ = std::fs::remove_dir_all(&dir);
        new(
            &[
                path.display().to_string(),
                "--template".into(),
                "native".into(),
                "--sunrise".into(),
                "0123456789abcdef0123456789abcdef01234567".into(),
            ],
            &offline,
        )
        .unwrap();
        let asset = "assets/mixed/program.bin";
        std::fs::create_dir_all(path.join("assets/mixed")).unwrap();
        std::fs::write(path.join(asset), b"ordinary asset").unwrap();
        // Only selected content ships, not the Git project's executable hooks.
        std::fs::create_dir_all(path.join(".git/hooks")).unwrap();
        std::fs::write(path.join(".git/hooks/pre-commit"), b"#!/bin/sh\nexit 0\n").unwrap();
        let manifest = Package::read(&path).unwrap().manifest;
        let smod = pack_into(
            &path,
            &PackageOutput::prepare(&path, &manifest).unwrap(),
            &manifest,
            Some(&uses_list("0123456789abcdef0123456789abcdef01234567")),
            None,
        )
        .unwrap();
        let kind = check::kind_of(&smod).unwrap();
        assert!(check::inspect(&smod, kind.clone()).is_ok());

        // Model an externally supplied archive with executable bytes under an asset name.
        let original = std::fs::read(&smod).unwrap();
        let mut input = zip::ZipArchive::new(std::io::Cursor::new(original)).unwrap();
        let mut output = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        for i in 0..input.len() {
            let mut entry = input.by_index(i).unwrap();
            let name = entry.name().unwrap().into_owned();
            output.start_file(&name, options).unwrap();
            if name == asset {
                output.write_all(b"MZ-not-an-asset").unwrap();
            } else {
                std::io::copy(&mut entry, &mut output).unwrap();
            }
        }
        std::fs::write(&smod, output.finish().unwrap().into_inner()).unwrap();
        let expected = ContentFileError::Executable(asset.into()).to_string();
        assert_eq!(check::inspect(&smod, kind).err().unwrap(), expected);
        std::fs::remove_file(&smod).unwrap();
        std::fs::write(path.join(asset), b"MZ-not-an-asset").unwrap();
        assert_eq!(build_in(&path).unwrap_err(), expected);
        assert!(!smod.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_supported_explicit_mixins_pin_is_in_the_package_facts() {
        use sunrise_mod_package::{mixins_tool, sdk::Mixins};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("example");
        new(&template_args(&root, "native"), &offline).unwrap();
        let manifest = root.join(MANIFEST);
        let text = std::fs::read_to_string(&manifest).unwrap();
        let rev = mixins_tool::REV;
        std::fs::write(
            manifest,
            format!("{text}\nmixins = '{rev}'\n[[native.mixin]]\nid='tick'\nkind='HEAD'\ntarget='game::tick'\nhelper='src/tick.rs'\n"),
        )
        .unwrap();
        std::fs::write(root.join("src/tick.rs"), "pub fn tick() {}\n").unwrap();
        let bundle = sunrise_native_build::bundle_in(&root).unwrap().unwrap();
        assert!(bundle.needs_mixins());
        let sdk = Mixins {
            rev: rev.into(),
            patch: mixins_tool::patch_hash(),
        };
        let identity =
            sunrise_native_build::MixinsIdentity::resolve([&bundle], Some(&sdk)).unwrap();
        let smod = pack_into(
            &root,
            &PackageOutput::prepare(&root, &bundle.manifest).unwrap(),
            &bundle.manifest,
            None,
            Some(identity.revision()),
        )
        .unwrap();
        let packed = sunrise_mod_package::index::native::Bundle::read(&smod).unwrap();
        assert_eq!(packed.facts().api, format!("native-1/{OLD_BUILD}/{rev}"));
    }

    #[test]
    fn the_native_template_packs_into_an_smod_the_registry_accepts() {
        let dir = std::env::temp_dir().join(format!("sunrise-mod-native-{}", std::process::id()));
        let path = dir.join("machine-mod");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let args = [
            path.display().to_string(),
            "--template".into(),
            "native".into(),
            "--sunrise".into(),
            commit.into(),
        ];
        new(&args, &offline).unwrap();
        assert!(path.join("README.md").is_file());
        assert!(path.join(".github/workflows/sunrise-release.yml").is_file());
        assert_eq!(
            std::fs::read_dir(path.join(".github/workflows"))
                .unwrap()
                .count(),
            1
        );
        assert!(!path.join(".github/actions").exists());
        // The template writes none of the fields the tool derives.
        let text = std::fs::read_to_string(path.join(MANIFEST)).unwrap();
        for key in ["api", "capabilities", "mixins"] {
            assert!(
                !text.lines().any(|l| l.starts_with(&format!("{key} "))),
                "{text}"
            );
        }
        let written = Manifest::parse(&text).unwrap();
        assert_eq!(written.native.as_ref().unwrap().mixins, None);
        let api = std::fs::read_to_string(path.join("Cargo.toml")).unwrap();
        // The SDK by path, never git: the build is the manifest's pin.
        assert!(
            api.contains(
                r#"sunrise-mod-api = { path = ".sunrise/sdk/api/crates/sunrise-mod-api" }"#
            ),
            "{api}"
        );
        assert!(
            !api.contains("git") && !api.contains("[package.metadata.sunrise]"),
            "{api}"
        );
        assert_eq!(sdk_fetch::pin(&path).unwrap(), commit);
        // No rows: the package still carries the SDK's revision for readers that require it.
        let rev = "fedcba9876543210fedcba9876543210fedcba98";
        let smod = pack_into(
            &path,
            &PackageOutput::prepare(&path, &written).unwrap(),
            &written,
            None,
            Some(rev),
        )
        .unwrap();
        // The package carries what the tool derives, which the project did not write.
        let packed = Package::entry(&smod, MANIFEST, 1 << 20).unwrap().unwrap();
        let packed = String::from_utf8(packed).unwrap();
        assert!(packed.contains("api = \"0.2\""), "{packed}");
        assert!(
            packed.contains("capabilities = [\"registries\"]"),
            "{packed}"
        );
        let bundle = sunrise_mod_package::index::native::Bundle::read(&smod).unwrap();
        assert_eq!(bundle.manifest.id, "machine_mod");
        assert_eq!(bundle.facts().api, format!("native-1/{commit}/{rev}"));
        let names: Vec<_> = bundle.files.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            ["Cargo.toml", "README.md", "src/lib.rs", "sunrise-mod.toml"]
        );
        assert!(path.join("sunrise-mod.toml").is_file());
        for old in [
            "api",
            "mixins",
            "content",
            "native",
            "rust",
            "sunrise-native.json",
            "horizon-mixin.toml",
        ] {
            assert!(!path.join(old).exists());
        }
        assert_eq!(
            check::kind_of(&smod),
            Some(sunrise_mod_package::index::Kind::NativeMod)
        );
        assert_eq!(check::kind_of(&dir.join("machine_mod.hnmod")), None);
        // Without the list of what it uses, the mod would work on its pinned build only.
        let refused = check::inspect(&smod, check::kind_of(&smod).unwrap())
            .err()
            .unwrap();
        assert!(refused.contains("uses.json"), "{refused}");
        let pack = |made_for: &str| {
            let smod = pack_into(
                &path,
                &PackageOutput::prepare(&path, &written).unwrap(),
                &written,
                Some(&uses_list(made_for)),
                Some(rev),
            )
            .unwrap();
            check::inspect(&smod, check::kind_of(&smod).unwrap())
        };
        // A list made for another build says nothing about the pinned one.
        assert!(pack(&"f".repeat(40)).is_err());
        let report = pack(commit).unwrap();
        assert_eq!(report.facts.id.as_deref(), Some("machine_mod"));
        // A row no list can judge ties the mod to its build, so its file needs no list.
        let project = path.join("sunrise-mod.toml");
        let text = std::fs::read_to_string(&project).unwrap();
        let row = "\n[[native.module]]\nid = \"m\"\nfile = \"game.rs\"\nname = \"m\"\nsource = \"src/m.rs\"\n";
        std::fs::write(&project, format!("{text}{row}")).unwrap();
        let exact = Package::read(&path).unwrap().manifest;
        std::fs::write(path.join("src/m.rs"), "").unwrap();
        let smod = pack_into(
            &path,
            &PackageOutput::prepare(&path, &exact).unwrap(),
            &exact,
            None,
            Some(rev),
        )
        .unwrap();
        check::inspect(&smod, check::kind_of(&smod).unwrap()).unwrap();
        std::fs::remove_file(path.join("src/m.rs")).unwrap();
        std::fs::write(&project, text).unwrap();
        assert!(
            new(
                &[
                    dir.join("bad").display().to_string(),
                    "--template".into(),
                    "native".into(),
                    "--sunrise".into(),
                    "main".into(),
                ],
                &offline
            )
            .unwrap_err()
            .contains("is not a build")
        );
        let newer = "89abcdef0123456789abcdef0123456789abcdef";
        // The resolved build is written as given: `nightly` is not resolved again.
        repin(&path, &offline, "nightly", newer).unwrap();
        let manifest =
            Manifest::parse(&std::fs::read_to_string(path.join(MANIFEST)).unwrap()).unwrap();
        let native = manifest.native.unwrap();
        assert_eq!(native.sunrise, newer);
        // `pin` moves the pin only: the SDK names the tool.
        assert_eq!(native.mixins, None);
        assert_eq!(
            std::fs::read_to_string(path.join("Cargo.toml")).unwrap(),
            api
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn argv(line: &str) -> Vec<String> {
        line.split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn build_run_pin_and_check_read_their_options_and_refuse_others() {
        assert_eq!(
            build_args(&[]),
            Ok(BuildArgs {
                update_lock: false,
                with: vec![],
                diagnostics: BuildDiagnostics::default(),
            })
        );
        assert_eq!(
            build_args(&argv("--update-lock --with ../library --with another.smod")),
            Ok(BuildArgs {
                update_lock: true,
                with: vec![Path::new("../library"), Path::new("another.smod")],
                diagnostics: BuildDiagnostics::default(),
            })
        );
        for args in [
            "--timings --verbose",
            "-v --timings",
            "-v --verbose --timings",
        ] {
            assert_eq!(
                build_args(&argv(args)).unwrap().diagnostics,
                BuildDiagnostics {
                    timings: Timings::Html,
                    stderr: CompilerStderr::Mirror,
                },
            );
        }
        assert_eq!(
            build_args(&argv("--with --verbose")).unwrap().diagnostics,
            BuildDiagnostics::default(),
        );
        assert!(build_args(&argv("-- --timings")).is_err());
        let line = argv("--game g --resources r --jars j --with library -- --with");
        assert_eq!(
            run_args(&line),
            Ok(RunArgs {
                game: Some("g"),
                resources: Some("r"),
                jars: Some("j"),
                with: vec![Path::new("library")],
                extra: &line[9..],
            })
        );
        assert_eq!(pin_args(&[]), Ok(None));
        let line = argv("nightly-2026-11-20");
        assert_eq!(pin_args(&line), Ok(Some("nightly-2026-11-20")));
        for (error, option) in [
            (
                build_args(&argv(
                    "--binaries out --sunrise-release 26.3-0.1.0 --releases releases.json",
                ))
                .map(drop)
                .unwrap_err(),
                "--binaries",
            ),
            (
                build_args(&argv("--update-lock --typo"))
                    .map(drop)
                    .unwrap_err(),
                "--typo",
            ),
            (run_args(&argv("--gme g")).map(drop).unwrap_err(), "--gme"),
            (pin_args(&argv("nightly stable")).unwrap_err(), "stable"),
            (
                pin_args(&argv("--sunrise nightly")).unwrap_err(),
                "--sunrise",
            ),
            (
                check_args(&argv("mod.smod --jsno")).unwrap_err().1,
                "--jsno",
            ),
        ] {
            assert!(error.contains(option), "{error}");
        }
    }

    #[test]
    fn check_takes_its_file_wherever_it_stands_and_refuses_the_other_forms_options() {
        let file = CheckFile {
            file: "mod.smod",
            kind: None,
            attestation: None,
            repository: None,
            json: true,
        };
        assert_eq!(check_args(&argv("--json mod.smod")), Ok(Check::File(file)));
        // A value that reads like the other form's option is still the value.
        assert_eq!(
            check_args(&argv(
                "mod.smod --repository 523043277 --attestation --build"
            )),
            Ok(Check::File(CheckFile {
                file: "mod.smod",
                kind: None,
                attestation: Some(Path::new("--build")),
                repository: Some(523043277),
                json: false,
            }))
        );
        assert_eq!(
            check_args(&argv(
                "--uses --with library --release v0.1.0 --with second.smod"
            )),
            Ok(Check::Folder {
                uses: true,
                with: vec![Path::new("library"), Path::new("second.smod")],
                release: Some("v0.1.0"),
            })
        );
        for (line, named) in [
            ("--json", "--json"),
            ("--attestation bundle.json", "--attestation"),
            ("--repository 523043277", "--repository"),
            ("mod.smod --repository astral-sh/ruff", "--repository"),
            ("mod.smod --key KEY", "--key"),
            ("mod.smod --signature mod.minisig", "--signature"),
            ("mod.smod --uses", "--uses"),
            ("mod.smod --with library", "--with"),
            ("mod.smod --release v0.1.0", "--release"),
            ("--release", "--release"),
            ("--with", "--with"),
            ("a.smod b.smod", "b.smod"),
            ("--use", "--use"),
        ] {
            let (code, error) = check_args(&argv(line)).unwrap_err();
            assert_eq!(code, ExitCode::FAILURE);
            assert!(
                error.lines().next().unwrap().contains(named),
                "{line}: {error}"
            );
        }
    }

    #[test]
    fn check_with_builds_selects_the_fit_report_only() {
        assert_eq!(
            check_args(&argv("--build a mod.smod --build b")),
            Ok(Check::Fit {
                package: Some(Path::new("mod.smod")),
                builds: vec!["a", "b"],
            })
        );
        assert_eq!(
            check_args(&argv("--build nightly")),
            Ok(Check::Fit {
                package: None,
                builds: vec!["nightly"],
            })
        );
        for (line, refused) in [
            ("--build", "--build needs a value"),
            ("mod.smod --build a --json", "--json"),
            ("mod.smod --build a --kind mod", "--kind"),
            ("mod.smod --build a --key KEY --signature sig", "--key"),
            ("a.smod b.smod --build a", "b.smod"),
        ] {
            let (code, error) = check_args(&argv(line)).unwrap_err();
            assert_eq!(code, ExitCode::from(2));
            assert!(error.lines().next().unwrap().contains(refused), "{error}");
        }
    }

    #[test]
    fn served_by_package_with_host_crafting_remainder_packs_and_checks() {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-mod-tool-served-rem-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("runes");
        std::fs::create_dir_all(root.join("data/runes/sunrise/item")).unwrap();
        std::fs::create_dir_all(root.join("data/runes/recipe")).unwrap();
        let manifest_text = "\
id = \"runes\"
name = \"Runes\"
version = \"1.0.0\"
side = \"both\"
namespaces = [\"runes_extra\"]
served_by = \"horizon_java\"
";
        std::fs::write(root.join(MANIFEST), manifest_text).unwrap();
        // Item references a host-declared crafting remainder in a served namespace, and a recipe
        // references a host-declared item in the same namespace.
        let recipe = root.join("data/runes/recipe/host_bowl.json");
        std::fs::write(
            &recipe,
            r#"{"type":"minecraft:crafting_shapeless","ingredients":["minecraft:oak_planks"],"result":{"id":"runes_extra:host_bowl"}}"#,
        )
        .unwrap();
        let stew = |remainder: &str| {
            std::fs::write(
                root.join("data/runes/sunrise/item/stew.json"),
                format!(
                    r#"{{"template":"minecraft:mushroom_stew","crafting_remainder":"{remainder}"}}"#
                ),
            )
            .unwrap();
        };
        let pack = || {
            let manifest = Package::read(&root).unwrap().manifest;
            pack_into(
                &root,
                &PackageOutput::prepare(&root, &manifest).unwrap(),
                &manifest,
                None,
                None,
            )
        };
        let check_remainder = |remainder: &str| {
            stew(remainder);
            let smod = pack().unwrap();
            let report = check::inspect(&smod, check::kind_of(&smod).unwrap()).unwrap();
            assert_eq!(report.facts.id.as_deref(), Some("runes"));
            let package = Package::read(&smod).unwrap();
            let content = Content::read(&smod, &package.manifest).unwrap();
            assert_eq!(
                content.items[0].crafting_remainder.as_deref(),
                Some(remainder)
            );
        };
        check_remainder("runes_extra:host_bowl");
        check_remainder("other:bowl");

        // Syntax and the sentinel value still fail at the package boundary.
        for (remainder, reason) in [
            ("minecraft:air", "is no remainder"),
            ("runes:Bad", "must be a namespaced item id"),
        ] {
            stew(remainder);
            let error = pack().unwrap_err();
            assert!(
                error.contains("crafting_remainder") && error.contains(reason),
                "{error}"
            );
        }

        // Without a host, the recipe checker can still flag an undeclared result in the
        // package's own namespace. A crafting remainder instead resolves at game load.
        std::fs::write(
            root.join(MANIFEST),
            manifest_text.replace("served_by = \"horizon_java\"\n", ""),
        )
        .unwrap();
        stew("runes_extra:host_bowl");
        let error = pack().unwrap_err();
        assert!(
            error.contains("host_bowl.json") && error.contains("runes_extra:host_bowl"),
            "{error}"
        );
        std::fs::remove_file(recipe).unwrap();
        check_remainder("runes_extra:host_bowl");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_nightly_tag_matches_game_line() {
        assert_eq!(default_nightly_tag_for("26.3"), "nightly");
        assert_eq!(default_nightly_tag_for("26.4"), "nightly-26.4");
        assert_eq!(default_nightly_tag_for("26.4.1"), "nightly-26.4.1");
    }

    #[test]
    fn resolve_build_accepts_ephemeral_folder_nightly_and_keeps_other_tags_on_release_keys() {
        use sunrise_release_sign::{self as sign, SigningKey};

        let (signer, _) = SigningKey::generate().unwrap();
        let ephemeral = sign::parse_keys(&signer.public_base64()).unwrap()[0];
        let release_keys = sdk_fetch::release_keys();
        let mut sdk_keys = release_keys.clone();
        sdk_keys.push(ephemeral);

        let root = tempfile::tempdir().unwrap();
        let folder_base = sdk_fetch::Base::Folder(root.path().to_owned());
        let url_base = sdk_fetch::Base::Url("https://example.invalid/releases".into());

        assert_eq!(
            resolve_keys(&folder_base, &sdk_keys, &release_keys, "nightly-26.4"),
            sdk_keys.as_slice()
        );
        assert_eq!(
            resolve_keys(&folder_base, &sdk_keys, &release_keys, "nightly-26.4.1"),
            sdk_keys.as_slice()
        );
        assert_eq!(
            resolve_keys(&url_base, &sdk_keys, &release_keys, "nightly-26.4"),
            release_keys.as_slice()
        );
        assert_eq!(
            resolve_keys(&folder_base, &sdk_keys, &release_keys, "26.4-0.1.0"),
            release_keys.as_slice()
        );
        assert_eq!(
            resolve_keys(
                &folder_base,
                &sdk_keys,
                &release_keys,
                "dev-26.4-2026-12-20-0123456"
            ),
            release_keys.as_slice()
        );

        let build_id = format!("nightly-26.4-2026-12-20-{}", &OLD_BUILD[..7]);
        let nightly_dir = root.path().join("nightly-26.4");
        std::fs::create_dir_all(&nightly_dir).unwrap();
        let sdk_json = format!(
            r#"{{"schema":1,"build":{{"commit":"{OLD_BUILD}","game":"26.4","date":"2026-12-20"}}}}"#
        );
        let release_json = format!(
            r#"{{"contract":1,"launcher_min":"1.0.0","channel":"nightly","build":"{build_id}","commit":"{OLD_BUILD}","version_id":"26.4","vanilla":"26.4","protocol":778,"java_major":25,"rust":"1.99.1"}}"#
        );
        std::fs::write(nightly_dir.join("sdk.json"), &sdk_json).unwrap();
        std::fs::write(nightly_dir.join(sign::RELEASE_FILE), &release_json).unwrap();
        let sums = sign::sums_file(&[
            ("sdk.json".into(), sign::sha256_hex(sdk_json.as_bytes())),
            (
                sign::RELEASE_FILE.into(),
                sign::sha256_hex(release_json.as_bytes()),
            ),
        ]);
        std::fs::write(nightly_dir.join(sign::SUMS), &sums).unwrap();
        std::fs::write(
            nightly_dir.join(sign::SIGNATURE),
            signer.sign("nightly-26.4", sums.as_bytes()),
        )
        .unwrap();
        std::fs::write(
            nightly_dir.join(sign::SIGNATURE_V2),
            signer.sign(&build_id, sums.as_bytes()),
        )
        .unwrap();

        assert_eq!(
            resolve_build_from(&folder_base, &sdk_keys, &release_keys, "nightly-26.4").unwrap(),
            OLD_BUILD
        );
        let err = resolve_build_from(&folder_base, &release_keys, &release_keys, "nightly-26.4")
            .unwrap_err();
        assert!(err.contains("signature doesn't match"), "{err}");

        let stable_dir = root.path().join("26.4-0.1.0");
        std::fs::create_dir_all(&stable_dir).unwrap();
        std::fs::write(stable_dir.join("sdk.json"), &sdk_json).unwrap();
        let stable_sums =
            sign::sums_file(&[("sdk.json".into(), sign::sha256_hex(sdk_json.as_bytes()))]);
        std::fs::write(stable_dir.join(sign::SUMS), &stable_sums).unwrap();
        std::fs::write(
            stable_dir.join(sign::SIGNATURE),
            signer.sign("26.4-0.1.0", stable_sums.as_bytes()),
        )
        .unwrap();
        let stable_err =
            resolve_build_from(&folder_base, &sdk_keys, &release_keys, "26.4-0.1.0").unwrap_err();
        assert!(
            stable_err.contains("signature doesn't match"),
            "{stable_err}"
        );
    }

    #[test]
    fn the_packed_manifest_carries_the_game_line_of_the_build() {
        let content = "id = 'gems'\nname = 'Gems'\nversion = '1.0.0'\n";
        let packed = completed_manifest(content, None).unwrap();
        let line = sunrise_mod_package::sdk::GAME;
        assert_eq!(
            Manifest::parse(&packed).unwrap().game.as_deref(),
            Some(line)
        );
        // A native mod is built for its pinned game, which the line follows.
        let native = format!(
            "{content}[native]\ngame = '26.2'\nsunrise = '{}'\n",
            "a".repeat(40)
        );
        let packed = completed_manifest(&native, None).unwrap();
        assert_eq!(
            Manifest::parse(&packed).unwrap().game.as_deref(),
            Some("26.2")
        );
        // A line the author wrote is kept when it is the build's, and refused when it is not.
        let written = format!("{content}game = '{line}'\n");
        let packed = completed_manifest(&written, None).unwrap();
        assert_eq!(packed.matches("game =").count(), 1, "{packed}");
        let error = completed_manifest(&format!("{content}game = '99.9'\n"), None).unwrap_err();
        assert!(error.contains("99.9") && error.contains(line), "{error}");
    }
}
