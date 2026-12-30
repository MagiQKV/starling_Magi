#!/usr/bin/env python3
"""Native mods on Android, as libraries of their own (branch android-native-sdk, the android-sdk workflow).

    python3 tools/android_native_sdk.py prepare               # the game and the mod API as Rust dylibs
    RUSTFLAGS="-C prefer-dynamic" python3 packaging/android/build_apk.py --abi arm64-v8a ...
    RUSTFLAGS="-C prefer-dynamic" python3 tools/android_native_sdk.py mods OUT MOD.smod... [--profile P] [--abi A]
    RUSTFLAGS="-C prefer-dynamic" python3 tools/android_native_sdk.py mods OUT MOD.smod... --check

`prepare` rewrites this checkout's manifests (a CI runner's or a build copy's, never a working tree someone edits)
the way tools/prebuilt_game.py rewrites its staged copy: the API crates (sunrise-mod-api's and sunrise-mod-points'
closure), sunrise-mod-host and sunrise-mod-wasm become `rlib` and `dylib`. Built with `-C prefer-dynamic`, the APK
then carries them as libraries of their own beside the entry library (build_apk.py `rust_dylibs`); the std the APK
builds from source (build_apk.py TLS_FLAGS) sits inside the lowest of them, once for the game and every mod.

`mods` builds each native `.smod` (the source package Sunrise's catalog publishes: sunrise-mod.toml with a
`[native]` table, Cargo.toml, src/) as a library linked against those, in the same Cargo build as the game and with
the same flags and features (build_apk.py `build_library` with more packages), so the game's crates are the ones the
APK ships and only the mods compile. OUT gets what the game reads in its `native-libs` folder (android_lib.rs):
`native-mods.json`, each `lib<id>.so`, and each mod's package in `sunrise-native-mods/<id>/`.

`mods --check` stages the packages the same way and runs `cargo check` instead of the build, with the same flags,
features and std: OUT/check.json says for each package whether it compiles and its first errors, or why it was
refused (mod-builds' corpus check, which compares the catalog's mods on a new game with the ones that compiled on
the last). No mixin mod: they need the staged game's patch crates.

Mods with `[native.*]` tables (mixins, modules, bridges, loops) need this checkout to be the staged game
(tools/prebuilt_game.py `stage`, whose `functions.json` it holds) and the commit's unstaged source in
`SUNRISE_UNSTAGED_SOURCE` (the stage's `stage-in`). For such a mod, sunrise-android-patch (crates/sunrise-native-build)
copies the functions its rows target out of that source and applies them with horizon-mixins, into a patch crate;
the mod's own crate becomes an rlib the patch crate's helpers call, and a third crate, the library, holds the entry,
whose `installs()` puts each copy in its function's slot when the game opens the library. One such mod a build.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "packaging" / "android"))
import prebuilt_game  # noqa: E402  (api_closure: the crates an API-only mod's build reads)
import build_apk  # noqa: E402  (build_library: the APK's own Cargo build)

# Beside the game's crates, in the workspace (`members` gets this folder's glob): the mods as packages.
MODS_DIR = "native-mods-build"
# What becomes a dylib besides the API closure: the game (the mod host above the engine) and the wasm runtime.
GAME_LIBRARIES = ("sunrise-mod-host", "sunrise-mod-wasm")
# The entry module each mod library carries: its hooks, build records and build identity, which the game's
# loader reads (crates/sunrise-mod-host/src/native_libraries.rs).
TEMPLATE = ROOT / "crates/sunrise-client/src/native_mod_entry.rs.template"
SIDES = {"both": "Both", "client": "Client", "server": "Server"}
ID = re.compile(r"[a-z0-9][a-z0-9_]{0,63}")


def run(command, **kwargs) -> str:
    return subprocess.run(command, check=True, capture_output=True, text=True, cwd=ROOT, **kwargs).stdout


def prepare() -> None:
    metadata = json.loads(run(["cargo", "metadata", "--format-version", "1"]))
    closure = prebuilt_game.api_closure(metadata)
    changed = []
    for package in metadata["packages"]:
        if package["id"] not in closure and package["name"] not in GAME_LIBRARIES:
            continue
        if not any(target["kind"] == ["lib"] for target in package["targets"]):
            continue
        manifest = Path(package["manifest_path"])
        if not manifest.is_relative_to(ROOT):
            continue  # Registry dependencies are Cargo's, not rewritten.
        text = manifest.read_text()
        if "crate-type" in text:
            sys.exit(f"{manifest.relative_to(ROOT)} names its crate types already")
        if "\n[lib]\n" in text:
            text = text.replace("\n[lib]\n", '\n[lib]\ncrate-type = ["rlib", "dylib"]\n', 1)
        else:
            text += '\n[lib]\ncrate-type = ["rlib", "dylib"]\n'
        manifest.write_text(text)
        changed.append(package["name"])
    print(f"prepare: rlib and dylib: {', '.join(sorted(changed))}")
    # The mods' packages join the workspace from the start, so adding them later changes only Cargo.lock.
    root = ROOT / "Cargo.toml"
    text = root.read_text()
    if f'"{MODS_DIR}/*"' not in text:
        if text.count("members = [\n") != 1:
            sys.exit("prepare: Cargo.toml has no single `members = [` to add the mods' folder to")
        root.write_text(text.replace("members = [\n", f'members = [\n    "{MODS_DIR}/*",\n', 1))
    placeholder()
    # sunrise-world's build script hashes Cargo.lock into its snapshot key and reruns when it changes: the mods'
    # packages change it, and the whole game above sunrise-world would build again, unlike the APK's. Here it
    # watches its own sources and manifests only.
    # Sunrise's sunrise-world has no build script (no snapshot key to keep from Cargo.lock).
    script = ROOT / "crates/sunrise-world/build.rs"
    if script.is_file():
        text = script.read_text()
        watched = 'for file in [manifest.join("Cargo.toml"), core.join("Cargo.toml"), lock] {'
        lock_line = '    let lock = manifest.join("../../Cargo.lock");\n'
        if watched not in text or lock_line not in text:
            sys.exit("prepare: crates/sunrise-world/build.rs no longer reads Cargo.lock as this script expects")
        text = text.replace(lock_line, "").replace(watched, watched.replace(", lock]", "]"))
        script.write_text(text)
        print("prepare: sunrise-world's build script leaves Cargo.lock out")
    # One heap for the game and every mod. The phone opens a mod library on its own (RTLD_LOCAL), so its
    # `__rust_alloc` binds to the std's library it needs (the system heap), never to the game's mimalloc: a block
    # a mod allocated and the game freed crashed the first start (SIGSEGV in `native_libraries::open`, 2026-11-19).
    # tools/prebuilt_game.py `cargo_features` builds every desktop but Linux this way for the same reason.
    manifest = ROOT / "crates/sunrise-android/Cargo.toml"
    text = manifest.read_text()
    client = 'features = ["sunrise-extras"] }'
    if text.count(client) != 1:
        sys.exit("prepare: crates/sunrise-android/Cargo.toml no longer names sunrise-client's features as expected")
    manifest.write_text(text.replace(client, 'features = ["sunrise-extras", "system-allocator"] }'))
    print("prepare: the game on the system heap (sunrise-client's system-allocator)")


def placeholder() -> None:
    """An empty package in the mods' folder: Cargo takes a members glob that matches nothing for a path."""
    folder = ROOT / MODS_DIR / "_placeholder"
    (folder / "src").mkdir(parents=True, exist_ok=True)
    (folder / "Cargo.toml").write_text('[package]\nname = "starling-native-mods-placeholder"\nversion = "0.0.0"\n'
                                       'edition = "2024"\npublish = false\n')
    (folder / "src" / "lib.rs").write_text("//! Keeps the workspace's native-mods-build/* glob matching a package.\n")


def game_build() -> tuple[str, str]:
    """The game build's identity as sunrise-mod-host's build script records it: the commit and rustc's release."""
    commit = os.environ.get("SUNRISE_GAME_BUILD_ID") or run(["git", "rev-parse", "HEAD"]).strip()
    release = next(line.removeprefix("release: ") for line in run(["rustc", "-vV"]).splitlines()
                   if line.startswith("release: "))
    return commit, release


def package_digest(path: Path) -> str:
    """The mod's source digest as Sunrise's native build records it (sunrise_native_build::digest): each file of the
    package, sorted by name, as its name, its length (a little-endian u64) and its bytes, in one SHA-256."""
    hash = hashlib.sha256()
    with zipfile.ZipFile(path) as z:
        for name, data in sorted((i.filename, z.read(i)) for i in z.infolist() if not i.is_dir()):
            hash.update(name.encode("utf-8"))
            hash.update(len(data).to_bytes(8, "little"))
            hash.update(data)
    return hash.hexdigest()


def unpack(path: Path, into: Path) -> dict:
    """The package's files under `into`, refusing any name that would leave it; its manifest. A package made for
    Horizon (`horizon-mod.toml`, Starling 0.9.0's mods) is adopted on the way (`adopt_horizon`)."""
    with zipfile.ZipFile(path) as z:
        for info in z.infolist():
            name = info.filename
            parts = Path(name).parts
            if info.is_dir() or not name or name.startswith(("/", "\\")) or ".." in parts or ":" in name:
                continue
            target = into / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(z.read(info))
    adopt_horizon(into)
    return tomllib.loads((into / "sunrise-mod.toml").read_text(encoding="utf-8"))


# Starling 0.9.0's mods were made for Horizon's API, which this game keeps for them (tools/android_compat: the
# Horizon layer). Adoption renames them as Sunrise's own adoption does (sunrise_mod_package::horizon::adopt): the
# pin of `[native]`, the API's crate names and the SDK's folder; HORIZON marks the package for the layer.
HORIZON = ".starling-horizon"
HORIZON_CRATES = "mod|client|core|world|items|protocol|assets|hooks|platform|shader|render|threads|look|optifine|part"
HORIZON_NAMED = re.compile(rf"(?<![A-Za-z0-9_])horizon(?=[_-](?:{HORIZON_CRATES}))")
HORIZON_PIN = re.compile(r"^(\s*)horizon(\s*=)", re.M)


def adopt_horizon(work: Path) -> bool:
    """`work`'s package renamed for Sunrise when it is a Horizon one; whether it is (now or already adopted)."""
    old = work / "horizon-mod.toml"
    if not old.is_file() or (work / "sunrise-mod.toml").is_file():
        return (work / HORIZON).is_file()
    lines, native = [], False
    for line in old.read_text(encoding="utf-8").splitlines(keepends=True):
        if line.lstrip().startswith("["):
            native = line.lstrip().startswith("[native]")
        lines.append(HORIZON_PIN.sub(r"\1sunrise\2", line) if native else line)
    (work / "sunrise-mod.toml").write_text("".join(lines), encoding="utf-8")
    old.unlink()
    for path in [work / "Cargo.toml", *(work / "src").rglob("*.rs")]:
        if path.is_file():
            try:
                text = path.read_text(encoding="utf-8")
            except UnicodeDecodeError:
                continue
            path.write_text(HORIZON_NAMED.sub("sunrise", text).replace(".horizon/", ".sunrise/"), encoding="utf-8")
    (work / HORIZON).write_text("adopted from Horizon: tools/android_compat gives it Starling 0.9.0's API\n")
    return True


def horizon_layer(work: Path) -> None:
    """The Horizon layer on an adopted mod's folder: its shims and rules (`compat`). The compiler-guided part runs
    with the build (`mods`, tools/android_compat/fixes.py)."""
    compat(work)


def api_layer(built: list, from_horizon: list) -> list[str]:
    """The mods the compiler-guided fixes (`horizon_fixes`) may edit when the build fails: Horizon's, and Starling's
    API layer for the others built alone too: a mod made for an older Sunrise meets the API's changes the same way
    (a value that changed shape, an argument the compiler names). A mod with mixins, built in a set, is left as is."""
    own = [lib_id for lib_id, _, _, _, staged in built if not staged]
    return list(dict.fromkeys([*from_horizon, *own]))


def horizon_fixes(ids: list[str], profile: str, ndk: Path, sdkdir: Path, abi: str, packages: tuple,
                  check: bool = False) -> None:
    """Builds `packages`; while Horizon mods among them fail, fixes what the compiler pins down
    (tools/android_compat/fixes.py) and builds again, a few rounds at most. The build after it is the real one."""
    sys.path.insert(0, str(COMPAT.parent))
    import fixes  # noqa: E402
    for round_ in range(1, 9):
        built, output = build_apk.build_library(profile, ndk, sdkdir, abi, packages, messages=True, check=check)
        if built:
            return
        made = 0
        for mod_id in ids:
            found = fixes.from_cargo(output, f"smod-{mod_id}")
            made += fixes.apply(fixes.fixes(found, ROOT / MODS_DIR / mod_id, ROOT))
        print(f"mods: API layer, round {round_}: {made} fixes", flush=True)
        if not made:
            return


def hooks_path(src: Path) -> str:
    """Where `#[sunrise_mod]` puts the mod's `hooks()`: the module of the file that has the attribute."""
    for file in sorted(src.rglob("*.rs")):
        if re.search(r"#\[\s*(mod_api\s*::\s*)?sunrise_mod\s*\]", file.read_text(encoding="utf-8", errors="replace")):
            module = file.relative_to(src).with_suffix("").parts
            module = [part for part in module if part not in ("lib", "mod")]
            return "::".join(["crate", *module, "hooks"])
    sys.exit(f"{src.parent.name}: no #[sunrise_mod] in its source")


def own_crate(at: Path, name: str, spec: dict) -> Path:
    """Starling: a crate of the mod's own, by `path` from the crate at `at` (Earshot's `earshot-core`): where it
    is, or exit when the path holds no crate or leaves `at` (callers check the package's own bounds)."""
    path = (at / spec["path"]).resolve()
    if not (path / "Cargo.toml").is_file():
        sys.exit(f"{at.name}: dependency {name} holds no crate at {spec['path']}")
    return path


FORBID = re.compile(r"#!\[\s*forbid\s*\(([^\]]*?)\)\s*\]")


def entry_allowed(root: str) -> str:
    """A mod's crate root that lets the entry module the store adds to it (its exports are `#[unsafe(no_mangle)]`)
    use unsafe code: `unsafe_code` moves from any `#![forbid(...)]` to `#![deny(...)]`, which the module's own
    `#[allow(unsafe_code)]` can lift, so the mod's code is held to it as before. Sunrise's own route compiles the
    entry as a crate apart; a mod with `[native.*]` tables gets one here too."""
    def one(match: re.Match) -> str:
        lints = [lint.strip() for lint in match.group(1).split(",") if lint.strip()]
        if "unsafe_code" not in lints:
            return match.group(0)
        rest = [lint for lint in lints if lint != "unsafe_code"]
        return (f"#![forbid({', '.join(rest)})]\n" if rest else "") + "#![deny(unsafe_code)]"
    return FORBID.sub(one, root)


def package_manifest(mod_id: str, version: str, cargo: dict, work: Path | None = None,
                     crate_type: str = "dylib") -> str:
    """The mod's Cargo manifest as a package of this workspace: its own dependencies, with the pinned SDK's API
    crate (`.sunrise/sdk/api/crates/sunrise-mod-api`) replaced by this checkout's. A crate of the mod's own (a
    `path` inside its package) joins the workspace with it, its API crate replaced the same way."""
    api = (ROOT / "crates" / "sunrise-mod-api").as_posix()
    lines = ["[package]", f'name = "smod-{mod_id}"', f'version = "{version}"', 'edition = "2024"',
             "publish = false", "", "[lib]", f'name = "{mod_id}"', 'path = "src/lib.rs"', f'crate-type = ["{crate_type}"]',
             "", "[dependencies]"]
    for name, spec in cargo.get("dependencies", {}).items():
        if name == "sunrise-mod-api" or (isinstance(spec, dict) and spec.get("package") == "sunrise-mod-api"):
            lines.append(f'{name} = {{ path = "{api}" }}')
        elif isinstance(spec, str):
            lines.append(f'{name} = "{spec}"')
        elif "path" in spec and work is not None and "git" not in spec:
            path = own_crate(work, name, spec)
            if not path.is_relative_to(work.resolve()):
                sys.exit(f"{mod_id}: dependency {name} is a path outside the mod's package")
            fields = ", ".join(f"{key} = {json.dumps(value)}" for key, value in spec.items() if key != "path")
            lines.append(f'{name} = {{ path = "{path.as_posix()}"{", " + fields if fields else ""} }}')
        elif "path" in spec or "git" in spec:
            sys.exit(f"{mod_id}: dependency {name} is a path or git dependency, which a build here cannot take")
        else:
            fields = ", ".join(f"{key} = {json.dumps(value)}" for key, value in spec.items())
            lines.append(f"{name} = {{ {fields} }}")
    return "\n".join(lines) + "\n"


def own_crates(work: Path, cargo: dict) -> None:
    """The mod's own crates (path dependencies inside its package) join this workspace with it: in each, a path
    to the API crate becomes this checkout's, and its own path dependencies must stay inside the package."""
    api = json.dumps((ROOT / "crates" / "sunrise-mod-api").as_posix())
    pending = [(work, name, spec) for name, spec in cargo.get("dependencies", {}).items()
               if isinstance(spec, dict) and "path" in spec and spec.get("package", name) != "sunrise-mod-api"
               and name != "sunrise-mod-api"]
    seen = set()
    while pending:
        at, name, spec = pending.pop()
        path = own_crate(at, name, spec)
        if not path.is_relative_to(work.resolve()):
            sys.exit(f"{work.name}: dependency {name} is a path outside the mod's package")
        if path in seen:
            continue
        seen.add(path)
        manifest = path / "Cargo.toml"
        text = manifest.read_text()
        for dep_name, dep in tomllib.loads(text).get("dependencies", {}).items():
            if not isinstance(dep, dict) or "path" not in dep:
                continue
            if dep_name == "sunrise-mod-api" or dep.get("package") == "sunrise-mod-api":
                text = re.sub(r'(?m)^(\s*' + re.escape(dep_name) + r'\s*=\s*\{[^}\n]*?path\s*=\s*)"[^"]*"',
                              lambda m: m.group(1) + api, text)
            else:
                pending.append((path, dep_name, dep))
        manifest.write_text(text)


# The crates of this workspace a generated patch crate may name, by their library name.
def workspace_libraries() -> dict[str, Path]:
    found = {}
    for manifest in (ROOT / "crates").glob("*/Cargo.toml"):
        data = tomllib.loads(manifest.read_text())
        package = data.get("package", {}).get("name")
        if package:
            found[data.get("lib", {}).get("name", package.replace("-", "_"))] = manifest.parent
    return found


def patch_tool() -> Path:
    """sunrise-android-patch for this computer: `SUNRISE_ANDROID_PATCH`, or built here (host target). `mods` builds
    it before any mod joins the workspace: a mod's own manifest would stop Cargo reading it."""
    named = os.environ.get("SUNRISE_ANDROID_PATCH")
    if named:
        return Path(named)
    target = ROOT / "target" / "host-tools"
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "sunrise-native-build", "--bin", "sunrise-android-patch"],
                   check=True, cwd=ROOT, env={**os.environ, "CARGO_TARGET_DIR": str(target)})
    return target / "release" / "sunrise-android-patch"


def names_crate(text: str, name: str) -> bool:
    """Whether Rust source uses a crate: `name::...`, `use name as other`, `use name;` or `extern crate name`
    (sunrise-client-gameplay's root has `pub use sunrise_theme as theme;`)."""
    word = re.escape(name)
    return re.search(rf"\b{word}\s*::|\buse\s+(?:::)?\s*{word}\b|\bextern\s+crate\s+{word}\b", text) is not None


def patched(set_id: str, mixins: list[dict], folder: Path, commit: str, abi: str) -> list[tuple[str, str]] | None:
    """The patch crates of the `[native.*]` rows of every mod in `mixins`, made in one run of the tool as Sunrise's
    desktop makes them: rows of several mods on one function go into one copy of it. Each crate is a workspace
    package `smod-<set_id>-patched-<crate>` with the library name the generator gave it (`sunrise_patched` for the
    game crate's copies, `sunrise_patched_<crate>` for a lower crate's, which the install expressions name); None
    when no row makes one. Returns the expressions and, for the library crate, each patch crate's (package, library)
    pair. One mod built apart brought its own copy of a function another one had changed too, and the game refused
    the second ("a patched copy was already installed", Better Inventory, Supercam and Hookline, 2026-11-28)."""
    ids = ", ".join(m["id"] for m in mixins)
    source = os.environ.get("SUNRISE_UNSTAGED_SOURCE")
    if not (ROOT / "functions.json").is_file() or not source:
        sys.exit(f"mods: {ids} have [native.*] rows: build from the staged game, with SUNRISE_UNSTAGED_SOURCE")
    # Outside `target`, which may be a link (the tool refuses output paths through one), and outside the
    # workspace's member glob.
    scratch = folder.parent / ".android-patch" / set_id
    if scratch.exists():
        shutil.rmtree(scratch)
    done = subprocess.run([str(patch_tool()), str(ROOT), source, commit, str(scratch), build_apk.TARGETS[abi][0],
                           ",".join(game_features()), *(str(m["work"]) for m in mixins)],
                          cwd=ROOT, capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit(f"mods: {ids}: {done.stderr.strip()}")
    result = json.loads(done.stdout.strip().splitlines()[-1])
    if result is None:
        return None
    libraries = workspace_libraries()
    # Each mod's crate by the name its helpers call it, as the desktop's build names it
    # (`api::Project::crate_name`): its manifest's library name, else its package's (`mod-flair` is `mod_flair`).
    owns = []
    for m in mixins:
        own = tomllib.loads((m["work"] / "Cargo.toml").read_text())
        owns.append((own.get("lib", {}).get("name") or own["package"]["name"].replace("-", "_"), m))
    # The crates from crates.io the game's own source names (`winit`), as sunrise-client takes them: its Android
    # table's over its own.
    game = tomllib.loads((ROOT / "crates" / "sunrise-client" / "Cargo.toml").read_text())
    external = dict(game.get("dependencies", {}))
    external.update(game.get("target", {}).get('cfg(target_os = "android")', {}).get("dependencies", {}))
    names = result["names"]
    crates = []
    for name in names:
        dest = folder / f"{set_id}-patched-{name}"
        shutil.copytree(Path(result["dir"]) / name, dest)
        # The generator re-exports every module of the copied ones, a test module too (`native_hooks`'s
        # `*_tests`, `#![cfg(test)]` inside), which the game built for a phone doesn't have. The game's own
        # `game_tests` and `register_game_tests` (vanilla's game-test framework) are no such thing and stay: left
        # out, a mod with a row in sunrise-gameplay's server code failed ("unresolved import
        # `server_side::game_tests`", No Way 1.4.1, 2026-12-19).
        lib = dest / "src" / "lib.rs"
        kept = [line for line in lib.read_text(encoding="utf-8").splitlines(keepends=True)
                if not TEST_MODULE.fullmatch(line)]
        lib.write_bytes(game_calls("".join(kept)).encode("utf-8"))
        text = "".join(f.read_text(encoding="utf-8") for f in (dest / "src").rglob("*.rs"))
        package_name = f"smod-{set_id}-patched-{name}"
        lines = ["[package]", f'name = "{package_name}"', 'version = "0.0.0"', 'edition = "2024"',
                 "publish = false", "", "[lib]", f'name = "{name}"', 'path = "src/lib.rs"',
                 'crate-type = ["rlib"]', "", "[dependencies]",
                 # The combined copies call into each mod's handlers.
                 *(f'{own_name} = {{ path = "{m["work"].as_posix()}", package = "smod-{m["id"]}" }}'
                   for own_name, m in owns)]
        # The game crate's copies may call a lower crate's copied functions (`sunrise_patched_<crate>`).
        for other in names:
            if other != name and other.startswith(name + "_") and re.search(r"\b" + re.escape(other) + r"\b", text):
                lines.append(f'{other} = {{ path = "{(folder / f"{set_id}-patched-{other}").as_posix()}", '
                             f'package = "smod-{set_id}-patched-{other}" }}')
        for lib_name, path in sorted(libraries.items()):
            if names_crate(text, lib_name):
                package = tomllib.loads((path / "Cargo.toml").read_text())["package"]["name"]
                # No default features: the APK's own build (crates/sunrise-android) names the game's, and the
                # defaults would bring the desktop's (controllers: hidapi, libudev).
                features = f', features = {json.dumps(list(game_features()))}' if package == "sunrise-client" else ""
                lines.append(f'{lib_name} = {{ path = "{path.as_posix()}", package = "{package}", '
                             f'default-features = false{features} }}')
        for package, spec in sorted(external.items()):
            ext = package.replace("-", "_")
            if ext in libraries or not names_crate(text, ext):
                continue
            if isinstance(spec, str):
                spec = {"version": spec}
            if "path" in spec or spec.get("workspace"):
                continue
            fields = ", ".join(f"{key} = {json.dumps(value)}" for key, value in spec.items() if key != "optional")
            lines.append(f'{ext} = {{ package = "{package}", {fields} }}')
        (dest / "Cargo.toml").write_text("\n".join(lines) + "\n")
        crates.append((package_name, name, dest))
    return result["installs"], crates


# A patch crate's re-export of one of the game's test modules (`patched` leaves these out).
TEST_MODULE = re.compile(r"\s*pub use ::sunrise_\w+(::\w+)*(?<!game)_tests;\s*")
HORIZON_CRATE = re.compile(r"\bhorizon_(?=[a-z])")
# Horizon's mod API names over Sunrise's (tools/android_compat/starling_compat.rs), put in a mod made for Horizon.
COMPAT = ROOT / "tools" / "android_compat" / "starling_compat.rs"
# A file's inner part: its line comments (a licence header may come before `//!`), inner doc comments and inner
# attributes, which must all come before the first item, as the `use` added after them is one.
INNER = re.compile(r"\A(?:\s*(?://[^\n]*|#!\[[^\n]*\])\n)*")


def body_end(text: str, start: int) -> int:
    """The index just past the `}` closing the block whose `{` is at `start` (strings and comments aside)."""
    depth, i = 0, start
    while i < len(text):
        c = text[i]
        if text.startswith("//", i):
            i = text.find("\n", i)
            if i < 0:
                return len(text)
            continue
        if c == '"':
            i += 1
            while i < len(text) and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
        elif c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return len(text)


MOVEMENT_HOOK = re.compile(
    r"fn\s+movement_input\s*\(\s*&self\s*,\s*(\w+)\s*:\s*&dyn\s+(?:mod_api::)?ClientHost\s*,\s*"
    r"(\w+)\s*:\s*&mut\s+(?:mod_api::)?MovementInputEvent\s*,?\s*\)\s*\{")


ON_LOAD_HOOK = re.compile(
    r"fn\s+block_entity_on_load\s*\(\s*&self\s*,\s*(\w+)\s*:\s*(?:mod_api::)?HostSide\s*<\s*'_\s*>\s*,\s*"
    r"(\w+)\s*:\s*&mut\s+(?:mod_api::)?BlockEntityOnLoadEvent(?:\s*<\s*'_\s*>)?\s*,?\s*\)\s*\{")


def api_rules(text: str) -> str:
    """Horizon hooks Sunrise renamed, rewritten in place: the old body runs on the old event (starling_compat)."""
    # `block_entity_on_load` lent the host and the block entity's handle; Sunrise lends a scope that holds both.
    m = ON_LOAD_HOOK.search(text)
    while m:
        host, event = m.group(1), m.group(2)
        end = body_end(text, m.end() - 1)
        body = text[m.end():end - 1]
        new = (f"fn block_entity_on_load(&self, __starling_event: &mut mod_api::BlockEntityOnLoadEvent<'_>) {{\n"
               f"        let Some(mut __starling_old) = crate::starling_compat::BlockEntityOnLoadEvent::of(__starling_event)"
               f" else {{ return }};\n"
               f"        (|{host}: mod_api::HostSide<'_>, {event}: &mut crate::starling_compat::BlockEntityOnLoadEvent| "
               f"{{{body}}})(__starling_event.subject.host(), &mut __starling_old);\n    }}")
        text = text[:m.start()] + new + text[end:]
        m = ON_LOAD_HOOK.search(text, m.start() + len(new))
    m = MOVEMENT_HOOK.search(text)
    while m:
        host, event = m.group(1), m.group(2)
        end = body_end(text, m.end() - 1)
        body = text[m.end():end - 1]
        new = (f"fn movement_input_update(&self, {host}: &dyn mod_api::ClientHost, "
               f"__starling_event: &mut mod_api::MovementInputUpdateEvent<'_>) {{\n"
               f"        let mut __starling_old = crate::starling_compat::MovementInputEvent::of(&*__starling_event.input);\n"
               f"        (|{event}: &mut crate::starling_compat::MovementInputEvent| {{{body}}})(&mut __starling_old);\n"
               f"        __starling_old.write(&mut *__starling_event.input);\n    }}")
        text = text[:m.start()] + new + text[end:]
        m = MOVEMENT_HOOK.search(text, m.start() + len(new))
    text = re.sub(r"\bmod_api::MovementInputEvent\b", "crate::starling_compat::MovementInputEvent", text)
    text = re.sub(r"(use\s+mod_api::\{[^}]*?)\bMovementInputEvent\s*,\s*", r"\1", text, flags=re.S)
    text = re.sub(r"(use\s+mod_api::\{[^}]*?),\s*MovementInputEvent\b", r"\1", text, flags=re.S)
    text = re.sub(r"\bhook_ids::movement_input\b", "hook_ids::movement_input_update", text)
    # `client_setup` lends a setup context now, not the client host (its key, setting and resource calls are its).
    text = re.sub(r"(fn\s+client_setup\s*\(\s*&self\s*,\s*\w+\s*:\s*&mut\s+dyn\s+)(?:mod_api::)?ClientHost\b",
                  r"\1mod_api::ClientSetupContext", text)
    # The damage hooks lend a hit's host now (Horizon's lent the level's random host).
    text = re.sub(r"(fn\s+living_(?:damage_post|incoming_damage|damage_pre|hurt)\s*\(\s*&self\s*,\s*\w+\s*:\s*&(?:mut\s+)?dyn\s+)"
                  r"(?:mod_api::)?LevelRandomHost\b", r"\1mod_api::HitHost", text)
    return text


def items(text: str) -> list[str]:
    """Rust source cut into its top-level items (each with the comments and attributes before it): a piece ends at
    a `;` or a closing brace back at the top. Braces in comments, strings and character literals don't count."""
    pieces, depth, start, at = [], 0, 0, 0
    literal = re.compile(r"//[^\n]*|/\*.*?\*/|\"(?:\\.|[^\"\\])*\"|'(?:\\.|[^'\\])'", re.S)
    while at < len(text):
        skip = literal.match(text, at)
        if skip:
            at = skip.end()
            continue
        c = text[at]
        depth += (c == "{") - (c == "}")
        if depth == 0 and c in ";}":
            pieces.append(text[start:at + 1])
            start = at + 1
        at += 1
    pieces.append(text[start:])
    return pieces


def impl_methods(piece: str) -> tuple[str, str, list[str]] | None:
    """An `impl Trait for Type { .. }` item: its trait's last name, its type (spaces, `mod_api::` and `+ '_` left
    out, so the mod's spelling and ours compare) and the methods it defines."""
    head = re.search(r"\bimpl\b(?:\s*<[^{]*?>)?\s+([\w:]+)(?:<[^{]*?>)?\s+for\s+([^{]+)\{", piece)
    if not head:
        return None
    kind = re.sub(r"\s+|mod_api::|\+'_", "", head.group(2).replace("+ '_", ""))
    return head.group(1).rsplit("::", 1)[-1], kind, re.findall(r"\bfn\s+(\w+)", piece[head.end():])


def own_trait_methods(paths) -> set[tuple[str, str]]:
    """The (method, type) pairs a mod's own traits give, at any depth of its files: a mod for Sunrise may bring its
    own bridge to an older API, under the names `starling_compat` gives too."""
    found = set()
    for path in paths:
        text = path.read_text(encoding="utf-8")
        for head in re.finditer(r"\bimpl\b(?:\s*<[^{]*?>)?\s+[\w:]+(?:<[^{]*?>)?\s+for\s+[^{;]+\{", text):
            depth, at = 1, head.end()
            while depth and at < len(text):
                depth += (text[at] == "{") - (text[at] == "}")
                at += 1
            found_impl = impl_methods(text[head.start():at])
            if found_impl:
                found.update((name, found_impl[1]) for name in found_impl[2])
    return found


def without_clashes(compat_text: str, own: set[tuple[str, str]]) -> str:
    """`starling_compat` without its traits that give a method the mod's own traits give the same type: both in
    scope, every call of it is ambiguous (E0034; Sunrise Tweaks 0.2.0's `compat.rs` has `is_down` and
    `inventory_slots`, 51 errors). The mod's own is the one it was written against."""
    pieces = items(compat_text)
    clashing = set()
    for piece in pieces:
        found = impl_methods(piece)
        if found and any((name, found[1]) in own for name in found[2]):
            clashing.add(found[0])
    if not clashing:
        return compat_text
    kept = []
    for piece in pieces:
        found = impl_methods(piece)
        declared = re.search(r"\btrait\s+(\w+)", piece.split("{", 1)[0])
        if (found and found[0] in clashing) or (declared and declared.group(1) in clashing):
            continue
        kept.append(piece)
    return "".join(kept)


def compat(work: Path) -> None:
    """A mod made for Horizon (its rows or source name `horizon_`... before `retarget`, or it calls Horizon's
    names): `starling_compat` in its crate, and every file of it `use`s its traits, so the old calls resolve."""
    src = work / "src"
    lib = src / "lib.rs"
    if not lib.is_file() or (src / "starling_compat.rs").exists():
        return
    # A row's helper (one function, which the tool inlines into the game's copy) and a support module (a module
    # of the patch crate, where `crate` is the game's) are not the mod's crate: they take nothing, since they call
    # the game, not the mod API. Any source file a row names (a helper, a module, a bridge), and the files of a
    # crate of the mod's own (a folder of `src` with its Cargo.toml), whose `crate` isn't the mod's.
    manifest = (work / "sunrise-mod.toml").read_text(encoding="utf-8")
    elsewhere = {(work / m).resolve() for m in re.findall(r'"(src/[^"]+\.rs)"', manifest)}
    kept = {path: path.read_bytes() for path in elsewhere if path.is_file()}
    # The port rules Starling's Horizon ports were made with (tools/android_compat/autoport.py: block entity ticks,
    # mod commands, menu buttons and screens over Sunrise's shapes), then the names below.
    done = subprocess.run([sys.executable, str(COMPAT.with_name("autoport.py")), str(work)],
                          capture_output=True, text=True)
    print(f"mods: {work.name}: {(done.stdout + done.stderr).strip().splitlines()[-1:] or ''}")
    for path, data in kept.items():
        path.write_bytes(data)
    own = own_trait_methods(path for path in src.rglob("*.rs") if path.resolve() not in elsewhere)
    (src / "starling_compat.rs").write_text(without_clashes(COMPAT.read_text(encoding="utf-8"), own),
                                            encoding="utf-8")

    def own_crate_file(path: Path) -> bool:
        return any((parent / "Cargo.toml").is_file() for parent in path.parents
                   if parent != work and work in parent.parents)

    for path in src.rglob("*.rs"):
        if path.name == "starling_compat.rs" or path.resolve() in elsewhere or own_crate_file(path):
            continue
        text = api_rules(path.read_text(encoding="utf-8"))
        head = INNER.match(text).end()
        line = "#[allow(unused_imports)]\nuse crate::starling_compat::*;\n"
        if path == lib:
            line = "mod starling_compat;\n" + line
        path.write_bytes((text[:head] + line + text[head:]).encode("utf-8"))
GENERICS = re.compile(r"<[^<>]*>")


def short(path: str) -> str:
    """A function's path without generic arguments, as the index and a row may differ in them."""
    while GENERICS.search(path):
        path = GENERICS.sub("", path)
    return path


def retarget(mod_id: str, work: Path) -> list[str]:
    """Starling: a Horizon mod's `[native.*]` rows, made for Horizon's game, moved to this one. Its crates are Sunrise's
    (`horizon_client` is `sunrise_client`); a target whose module moved in the sync is found in the staged game's
    function index by its type and name, when exactly one function there has them; a support module's file is the
    same file under the renamed crate, or the game crate's root. The rows' bindings name the same crates. Writes the
    manifest back; returns what it could not place, for the build's log."""
    manifest_path = work / "sunrise-mod.toml"
    text = manifest_path.read_text(encoding="utf-8")
    if "horizon_" not in text and "crates/horizon-" not in text:
        return []
    index = json.loads((ROOT / "functions.json").read_text())["functions"]
    by_short = {}
    for key in index:
        by_short.setdefault(short(key), []).append(key)
    by_tail = {}
    for key in index:
        parts = short(key).split("::")
        by_tail.setdefault("::".join(parts[-2:]), []).append(key)
    unplaced = []

    def place(target: str) -> str:
        renamed = HORIZON_CRATE.sub("sunrise_", target)
        if short(renamed) in by_short:
            return renamed
        crate = renamed.split("::")[0]
        tail = "::".join(short(renamed).split("::")[-2:])
        found = [k for k in by_tail.get(tail, []) if k.split("::")[0] == crate]
        if len(found) == 1:
            return found[0]
        # The function alone, when its type moved or was renamed too: only where one function of the crate has
        # the name.
        name = short(renamed).split("::")[-1]
        found = [k for k in index if k.split("::")[0] == crate and short(k).split("::")[-1] == name]
        if len(found) == 1:
            return found[0]
        unplaced.append(target)
        return renamed

    def target_line(match: re.Match) -> str:
        return f'{match.group(1)}"{place(match.group(2))}"'

    text = re.sub(r'(?m)^(\s*target\s*=\s*)"([^"]+)"', target_line, text)

    def file_line(match: re.Match) -> str:
        path = re.sub(r"crates/horizon-", "crates/sunrise-", match.group(2))
        if not (ROOT / path).is_file():
            unplaced.append(match.group(2))
            path = "crates/sunrise-client/src/game.rs"
        return f'{match.group(1)}"{path}"'

    text = re.sub(r'(?m)^(\s*file\s*=\s*)"(crates/[^"]+)"', file_line, text)
    # Bindings' types and the rest: the crates under their Sunrise names.
    text = HORIZON_CRATE.sub("sunrise_", text)
    manifest_path.write_bytes(text.encode("utf-8"))
    for source in (work / "src").rglob("*.rs"):
        code = source.read_text(encoding="utf-8")
        renamed = HORIZON_CRATE.sub("sunrise_", code)
        if renamed != code:
            source.write_bytes(renamed.encode("utf-8"))
    if unplaced:
        print(f"mods: {mod_id}: not placed in this game: {', '.join(unplaced)}")
    return unplaced


def call_args(text: str, open_paren: int) -> tuple[int, int]:
    """The index past the `)` closing the call whose `(` is at `open_paren`, and its top-level argument count."""
    depth, count, i, seen = 0, 0, open_paren, False
    while i < len(text):
        c = text[i]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth == 0:
                return i + 1, (count + 1 if seen else 0)
        elif c == "," and depth == 1:
            count += 1
        elif depth >= 1 and not c.isspace():
            seen = True
        i += 1
    return len(text), count


# Starling's game for Horizon's (the game's own compat functions): a call Horizon's game had with this many arguments
# goes to the function that takes them. Each serves every mod whose helpers or modules make that call.
GAME_CALLS = (
    ("sunrise_client::save::item_to_nbt", 1, "sunrise_client::save::item_to_nbt_current"),
)


# Game shapes Sunrise changed, as text: Horizon's tuple variant `GuestUse::OnBlock(_)` is a struct variant now.
GAME_TEXT = (
    (re.compile(r"\bGuestUse::OnBlock\(\s*_\s*\)"), "GuestUse::OnBlock { .. }"),
)


def game_calls(text: str) -> str:
    for pattern, replacement in GAME_TEXT:
        text = pattern.sub(replacement, text)
    for path, arity, new in GAME_CALLS:
        pattern = re.compile(r"\b" + re.escape(path) + r"\s*\(")
        pos = 0
        while (m := pattern.search(text, pos)):
            end, count = call_args(text, m.end() - 1)
            if count == arity:
                text = text[:m.start()] + new + text[m.end() - 1:]
                pos = m.start() + len(new)
            else:
                pos = end
    return text


# The game crate's features in the APK (crates/sunrise-android's dependency on sunrise-client and its default):
# a copied function is compiled under the same `cfg`s.
GAME_FEATURES = ("audio", "sunrise-extras")


def game_features() -> tuple[str, ...]:
    """GAME_FEATURES and the game crate's features they turn on (`sunrise-extras` turns on `client` and `friends`),
    as Cargo turns them on in the APK. The patch tool configures every copied crate's scope under these, the lower
    crates' too: given only the two named, `client` was off, sunrise-client-gameplay's `ClientGame` was left out of
    its mirror, and every client mixin failed on Preview 8 (Poarthy's custom capes, 2026-12-07)."""
    table = tomllib.loads((ROOT / "crates" / "sunrise-client" / "Cargo.toml").read_text())["features"]
    on, todo = set(), list(GAME_FEATURES)
    while todo:
        feature = todo.pop()
        if feature in on or feature not in table:
            continue
        on.add(feature)
        todo += [entry for entry in table[feature] if "/" not in entry and not entry.startswith("dep:")]
    return tuple(sorted(on))


def stage_package(path: Path, folder: Path, template: str, commit: str, release: str, abi: str,
                  built: list, from_horizon: list, mixins: list, check: bool = False) -> None:
    """One package into this workspace as `mods` builds it (`built` and `from_horizon` get its rows): unpacked,
    adopted from Horizon through the layer, its entry module written. A mod with [native.*] rows goes to `mixins`
    instead, which `stage_mixins` builds together. Exits on a package the build can't take."""
    work = folder / path.stem
    manifest = unpack(path, work)
    mod_id, version = manifest["id"], manifest["version"]
    if not ID.fullmatch(mod_id):
        sys.exit(f"{path.name}: id {mod_id!r} is not a crate name")
    native = manifest.get("native")
    if not isinstance(native, dict):
        sys.exit(f"{path.name}: not a native mod")
    tables = sorted(key for key, value in native.items() if isinstance(value, (list, dict)))
    if tables and check:
        sys.exit(f"{path.name}: [native.{', native.'.join(tables)}] rows: `mods --check` takes no mixin mod")
    if work.name != mod_id:
        work.rename(folder / mod_id)
        work = folder / mod_id
    cargo = tomllib.loads((work / "Cargo.toml").read_text())
    horizon = adopt_horizon(work)
    # The patch tool reads the mod's own manifest (the pinned SDK's path), before it joins this workspace.
    if horizon:
        horizon_layer(work)
    side = SIDES.get(manifest.get("side", "both"), "Both")
    if tables:
        if not horizon:
            compat(work)
        retarget(mod_id, work)
        # The patch tool reads each mod's own manifest (its pinned SDK), so this one joins the workspace after the
        # tool has run over every mixin mod of the build (stage_mixins), in a library of its own above the mods'
        # crates and the patch crates.
        mixins.append({"id": mod_id, "version": version, "work": work, "path": path, "side": side, "cargo": cargo,
                       "hooks": hooks_path(work / "src").replace("crate::", f"{mod_id}::", 1)})
        return
    (work / "Cargo.toml").write_text(package_manifest(mod_id, version, cargo, work, "dylib"))
    own_crates(work, cargo)
    hooks = hooks_path(work / "src")
    # `<build> <mod> <version> <rustc release> <source> <dependencies> <panic strategy>`, as sunrise-mod-host's
    # loader reads it (sunrise_mod_package::LibraryIdentity, Sunrise's since the sync of 27/11): the APK and its mods
    # unwind (build_apk.py BUILD_STD). The entry template adds the panic strategy itself (`sunrise_native_build`), so
    # the library carries the first six words and native-mods.json all seven. The five-word identity of before was
    # refused on the phone ("incompatible build identity", 2026-11-28). Each library is built alone here, against no
    # other native mod's library: `none`.
    built_as = f"{commit} {mod_id} {version} {release} {package_digest(path)} none"
    rows = {
        "NATIVE_BUILD": built_as,
        "MOD_ENTRIES": f'"{mod_id}" => {hooks},',
        "BUILT_MODS": f'mod_api::__private::native::BuiltMod {{ id: "{mod_id}", version: "{version}", '
                      f"side: mod_api::Side::{side} }},",
        "MOD_SLOTS": "",
        "MOD_REDIRECTS": "",
    }
    entry = template
    for marker, value in rows.items():
        entry = entry.replace(f"/* {marker} */", value)
    (work / "src" / "starling_native_entry.rs").write_text(entry)
    root = work / "src" / "lib.rs"
    root.write_text(entry_allowed(root.read_text(encoding="utf-8"))
                    + '\n#[allow(unsafe_code)]\n#[path = "starling_native_entry.rs"]\nmod starling_native_entry;\n',
                    encoding="utf-8")
    built.append((mod_id, version, f"{built_as} unwind", [(mod_id, path)], False))
    if horizon:
        from_horizon.append(mod_id)


# The library of several mods with [native.*] rows built together: what its record names in `mod`, beside the list
# of the mods it holds (`mods`).
MIXINS = "mixins"


def stage_mixins(mixins: list[dict], folder: Path, template: str, commit: str, release: str, abi: str,
                 built: list) -> None:
    """The mods with [native.*] rows (`mixins`, staged by stage_package) as one library, as Sunrise's desktop builds
    them: the patch tool's copies of every function their rows change, each copy holding the rows of every mod on it
    (`patched`), and each mod's entry. One mod keeps its own names (`smod-<id>-library`, its id and version in the
    identity), so a store's library of it alone stays what it was; several are `mixins`, versioned by what they are."""
    if not mixins:
        return
    one = len(mixins) == 1
    set_id = mixins[0]["id"] if one else MIXINS
    made = patched(set_id, mixins, folder, commit, abi)
    installs, patch_crates = made if made else (None, [])
    for m in mixins:
        (m["work"] / "Cargo.toml").write_text(package_manifest(m["id"], m["version"], m["cargo"], m["work"], "rlib"))
        own_crates(m["work"], m["cargo"])
    if one:
        version, digest = mixins[0]["version"], package_digest(mixins[0]["path"])
    else:
        # Which mods, at which versions and with which files: another set is another library.
        listed = "".join(f"{m['id']} {m['version']} {package_digest(m['path'])}\n"
                         for m in sorted(mixins, key=lambda m: m["id"]))
        digest = hashlib.sha256(listed.encode("utf-8")).hexdigest()
        version = f"set-{digest[:12]}"
    # The identity's fields as stage_package's: the library stands alone, against no other native mod's library.
    built_as = f"{commit} {set_id} {version} {release} {digest} none"
    rows = {
        "NATIVE_BUILD": built_as,
        "MOD_ENTRIES": "".join(f'"{m["id"]}" => {m["hooks"]},\n' for m in mixins),
        "BUILT_MODS": "".join(f'mod_api::__private::native::BuiltMod {{ id: "{m["id"]}", version: "{m["version"]}", '
                              f'side: mod_api::Side::{m["side"]} }},\n' for m in mixins),
        "MOD_SLOTS": "",
        "MOD_REDIRECTS": "".join(f"{i},\n" for i in installs or ()),
    }
    entry = template
    for marker, value in rows.items():
        entry = entry.replace(f"/* {marker} */", value)
    library = folder / f"{set_id}-library"
    (library / "src").mkdir(parents=True)
    api = (ROOT / "crates" / "sunrise-mod-api").as_posix()
    host = (ROOT / "crates" / "sunrise-mod-host").as_posix()
    (library / "Cargo.toml").write_text("\n".join([
        "[package]", f'name = "smod-{set_id}-library"', f'version = "{mixins[0]["version"] if one else "0.0.0"}"',
        'edition = "2024"', "publish = false", "", "[lib]", f'name = "{set_id}_library"', 'path = "src/lib.rs"',
        'crate-type = ["dylib"]', "", "[dependencies]",
        f'mod_api = {{ path = "{api}", package = "sunrise-mod-api", default-features = false }}',
        # As crates/sunrise-android takes it: the host's defaults are the desktop's (controllers).
        f'sunrise_mod_host = {{ path = "{host}", package = "sunrise-mod-host", default-features = false }}',
        *(f'{m["id"]} = {{ path = "{m["work"].as_posix()}", package = "smod-{m["id"]}" }}' for m in mixins),
        *(f'{name} = {{ path = "{dest.as_posix()}", package = "{package}" }}'
          for package, name, dest in patch_crates),
    ]) + "\n")
    (library / "src" / "lib.rs").write_text(
        # After the template: it opens with its inner doc comment.
        entry + "".join(f"\nextern crate {m['id']};" for m in mixins) + "\n"
        + "".join(f"extern crate {name};\n" for _, name, _ in patch_crates)
        + "extern crate sunrise_mod_host as _;\n")
    built.append((set_id, version, f"{built_as} unwind", [(m["id"], m["path"]) for m in mixins], True))


def mods(out: Path, packages: list[Path], profile: str, abi: str, check: bool = False) -> None:
    commit, release = game_build()
    template = TEMPLATE.read_text()
    folder = ROOT / MODS_DIR
    if f'"{MODS_DIR}/*"' not in (ROOT / "Cargo.toml").read_text():
        sys.exit("mods: run `prepare` first, before the APK's build")
    for old in folder.iterdir() if folder.exists() else ():
        if old.name != "_placeholder":
            shutil.rmtree(old)
    placeholder()
    if os.environ.get("SUNRISE_UNSTAGED_SOURCE") and not os.environ.get("SUNRISE_ANDROID_PATCH"):
        os.environ["SUNRISE_ANDROID_PATCH"] = str(patch_tool())
    built, from_horizon, refused, mixins = [], [], {}, []
    for path in packages:
        before = set(folder.iterdir())
        try:
            stage_package(path, folder, template, commit, release, abi, built, from_horizon, mixins, check)
        except (Exception, SystemExit) as error:  # noqa: BLE001 - `--check` answers for each package
            if not check:
                raise
            refused[path.name] = (str(error) if isinstance(error, SystemExit)
                                  else f"{type(error).__name__}: {error}")[:400]
            # What it left in the workspace would fail every other package's check.
            for left in set(folder.iterdir()) - before:
                shutil.rmtree(left, ignore_errors=True)
    stage_mixins(mixins, folder, template, commit, release, abi, built)
    if not built and not check:
        sys.exit("mods: nothing to build")

    sdk = build_apk.sdk_dir()
    ndk = Path(os.environ.get("ANDROID_NDK_HOME") or sdk / "ndk" / build_apk.NDK)
    packages = ("sunrise-android", *(f"smod-{m}-library" if staged else f"smod-{m}" for m, *_, staged in built))
    if check:
        check_mods(out, built, from_horizon, refused, profile, ndk, sdk, abi, packages)
        return
    fixable = api_layer(built, from_horizon)
    if fixable:
        horizon_fixes(fixable, profile, ndk, sdk, abi, packages)
    build_apk.build_library(profile, ndk, sdk, abi, packages)
    triple = build_apk.TARGETS[abi][0]
    deps = ROOT / "target" / triple / ("debug" if profile == "dev" else profile)
    if out.exists():
        shutil.rmtree(out)
    (out / "sunrise-native-mods").mkdir(parents=True)
    records = []
    for lib_id, version, identity, held, staged in built:
        library = out / f"lib{lib_id}.so"
        name = f"lib{lib_id}_library.so" if staged else f"lib{lib_id}.so"
        made = next((p for p in (deps / name, deps / "deps" / name) if p.is_file()), None)
        if made is None:
            sys.exit(f"mods: no {name} under {deps}")
        build_apk.run(build_apk.ndk_tool(ndk, "llvm-strip"), "--strip-unneeded", "-o", library, made)
        record = {"file": library.name, "sha256": hashlib.sha256(library.read_bytes()).hexdigest(),
                  "mod": lib_id, "identity": identity}
        if lib_id == MIXINS:
            # The loader reads `mod` for its messages; the store and the game read the mods it holds here.
            record["mods"] = [mod_id for mod_id, _ in held]
        records.append(record)
        for mod_id, path in held:
            # The whole package, its source too: the game reads it as the desktop reads the one beside its
            # executable, and a `[native]` manifest without its source is refused ("inconsistent code declaration").
            unpack(path, out / "sunrise-native-mods" / mod_id)
    (out / "native-mods.json").write_text(json.dumps({"libraries": records}, indent=2) + "\n")
    print(f"mods: {', '.join(m for _, _, _, held, _ in built for m, _ in held)} for {commit[:10]} in {out}")


def check_mods(out: Path, built: list, from_horizon: list, refused: dict, profile: str, ndk: Path, sdkdir: Path,
               abi: str, packages: tuple) -> None:
    """`mods --check`: the staged packages through `cargo check` (build_apk.py `build_library` with `check`), the
    Horizon layer's rounds first, and OUT/check.json in place of the libraries: for each package whether it
    compiles and its first errors, or why it was `refused`. An error in the game's own crates fails every mod."""
    fixable = api_layer(built, from_horizon)
    if fixable:
        horizon_fixes(fixable, profile, ndk, sdkdir, abi, packages, check=True)
    done, output = build_apk.build_library(profile, ndk, sdkdir, abi, packages, messages=True, check=True) \
        if built else (True, "")
    errors, game = {}, []
    for line in output.splitlines():
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except ValueError:
            continue
        message = msg.get("message") or {}
        if msg.get("reason") != "compiler-message" or not str(message.get("level", "")).startswith("error"):
            continue
        # The package's folder in this workspace, in either form of cargo's id (`path+file:///…/<id>#smod-x@0.1.0`,
        # `smod-x 0.1.0 (path+file:///…/<id>)`): a mod's own crates are folders inside its package.
        found = re.search(rf"/{MODS_DIR}/([a-z0-9_]+)(?:[/#)]|$)", msg.get("package_id", ""))
        code = (message.get("code") or {}).get("code") or ""
        span = next((x for x in message.get("spans", []) if x.get("is_primary")), None)
        where = f" ({span['file_name']}:{span['line_start']})" if span else ""
        text = f"{code} {message.get('message', '')}".strip()[:240] + where
        (errors.setdefault(found.group(1), []) if found else game).append(text)
    if not done and not errors and not game:
        # Cargo stopped before the compiler (a manifest, the lockfile): its own words, at the end of its output.
        game.append(" ".join(output.split())[-600:])
    answers = {}
    for _lib_id, version, _identity, held, _staged in built:
        for mod_id, path in held:
            found = errors.get(mod_id, [])
            answers[path.name] = {"mod": mod_id, "version": version, "ok": not found and not game,
                                  "errors": len(found), "first": found[:8]}
    for name, why in refused.items():
        answers[name] = {"ok": False, "refused": why}
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    (out / "check.json").write_text(json.dumps({"game": {"ok": not game, "first": game[:8]},
                                                "packages": answers}, indent=1) + "\n")
    print(f"mods --check: {sum(1 for a in answers.values() if a['ok'])} of {len(answers)} packages compile"
          + ("; the game's own crates do not" if game else ""), flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("prepare")
    build = sub.add_parser("mods")
    build.add_argument("out", type=Path)
    build.add_argument("packages", type=Path, nargs="+")
    build.add_argument("--profile", default="quick")
    build.add_argument("--abi", default=build_apk.ABI)
    build.add_argument("--check", action="store_true",
                       help="`cargo check` the packages instead: OUT/check.json answers for each")
    args = parser.parse_args()
    if args.command == "prepare":
        prepare()
    else:
        mods(args.out.resolve(), [p.resolve() for p in args.packages], args.profile, args.abi, args.check)


if __name__ == "__main__":
    main()
