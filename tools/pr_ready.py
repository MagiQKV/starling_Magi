#!/usr/bin/env python3
"""The self-check to run before asking for review: one command, one block to paste into the pull request.

    python3 tools/pr_ready.py                       # on this machine, against origin/main
    python3 tools/pr_ready.py --base upstream/main  # a fork: against the main repository's main
    python3 tools/pr_ready.py --host macmini        # builds and harnesses on a fleet machine (~/fleet/rbuild)
    python3 tools/pr_ready.py --harnesses           # also run the affected vanilla harnesses here
    python3 tools/pr_ready.py --quick               # never run the vanilla harnesses
    python3 tools/pr_ready.py --full                # the whole workspace's tests, not only the touched crates'
    python3 tools/pr_ready.py --serial-python       # the Python tests in one process, as CI runs them

From the files the branch changes since its merge base with --base (committed or not) it decides what to run:
rustfmt, and clippy with warnings denied exactly as CI's verify job runs it (the whole workspace with the game's code
mods, plus the server build when sunrise-client is affected); the tests of the touched crates and every workspace
crate that depends on them, with the features CI's workspace-wide run gives them (it never falls back to --workspace
silently: a Rust path no crate owns is refused and named, and --full runs the whole workspace on purpose; a change to
the workspace's shared configuration selects it too), and which crates it chose and why; crates/sunrise-theme/tokens.css against sunrise-theme; Cargo.lock changing
only with a Cargo.toml; the Python tests (always, as in CI; here one test file per worker, tools/parallel_unittest.py,
with the same outcome in a fraction of the time, and --serial-python runs them in one process as CI does) and the
public-tree check; the mod API surface report, when the branch changes what it exports (sunrise-stage and the crates
it depends on, the change notes, the report's own files, and the game files that carry a #[sunrise_loop]:
tools/ci/surface_report.py against the merge base, which builds sunrise-stage as CI's verify job does; a change note that names an id that did not
change, or a breaking change without a note, fails here and not only on the gate); and the vanilla harnesses the
changes can affect (tools/parity.py --changed). Locally, the
harnesses run only when the branch changes a harness, an oracle, a probe or the runner; otherwise they are listed
and left to the daily on main. --harnesses runs them anyway.
Harnesses run where the vanilla data is (a prepared .local/ here, or the Mac mini); elsewhere they are listed for CI.
Tests select library, binary and integration targets explicitly, followed by doc tests, so unrelated example
executables are not built and linked again.

It prints one Markdown block for the pull request's body (stdout) and exits non-zero when a check fails.
Progress, and the end of a failed check's output, go to stderr (--verbose: all of it).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import socket
import stat
import subprocess
import sys
import threading
import time

if os.name == "nt":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.stderr.reconfigure(encoding="utf-8", errors="replace")

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
FLEET_SHARED = Path.home() / "code" / "sunrise-parity" / "shared-local" / "parity-shared"
if "PARITY_SHARED" not in os.environ and not (ROOT / ".local" / "minecraft").exists() and FLEET_SHARED.is_dir():
    # A fleet worktree without vanilla data still knows each harness's dependencies.
    os.environ["PARITY_SHARED"] = str(FLEET_SHARED)
from tools import lab, parity, process_tree, release_train  # noqa: E402
from tools.ci import check_launcher_mirrors as launcher_mirrors  # noqa: E402

RBUILD = Path.home() / "fleet" / "rbuild"
# What rbuild's login shell needs on each fleet machine before cargo (it adds sccache itself). The ThinkPad no
# longer builds (2026-10-26: it keeps the AI pool and a few services; Linux work goes to playsunrise's runner).
HOST_SETUP = {
    "macmini": "source ~/.cargo/env; export PATH=/opt/homebrew/bin:$PATH CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-10}",
    "local": "",
}
# Hosts that hold the vanilla data, and how a run there gets it: CI's own runner scripts on the parity runner's
# workspace (as its second runner does), so the vanilla data, preparations, recorded harness dependencies, passes and
# machine slots are CI's; the parity state and probe builds stay per checkout.
HARNESS_SETUP = {
    "macmini": """export RUNNER_WORKSPACE="$HOME/.actions-runners/sunrise/_work/sunrise" RUNNER_TEMP="$(mktemp -d)"
export GITHUB_PATH="$RUNNER_TEMP/path" GITHUB_ENV="$RUNNER_TEMP/env"
bash tools/ci/runner-env.sh || exit 1
while read -r entry; do PATH="$entry:$PATH"; done < "$GITHUB_PATH"; set -a; . "$GITHUB_ENV"; set +a
bash tools/ci/vanilla-data.sh || exit 1
state="$HOME/.cache/pr-ready/$(basename "$PWD")"
mkdir -p "$state/parity-runner" "$state/parity-target"
ln -sfn "$state/parity-runner" .local/parity-runner && ln -sfn "$state/parity-target" .local/parity-target""",
}
ROOT_RUST = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rustfmt.toml", "clippy.toml"}
# Standalone workspaces under crates/ that the root Cargo.toml excludes: the main workspace never builds them
# (the telemetry server is tested by its own workflow).
SEPARATE_WORKSPACES = ("crates/sunrise-telemetry-server/",)


# Build-script inputs outside the crates: catalog-only edits still need to build and test their consumers.
MOD_API_INPUTS = ("crates/sunrise-mod-vocab/src/hooks/",)
# The generated dispatch surface: edits here change what the dispatch tests compile and run. They are their own crate
# with their own suite; a `--manifest-path` run keeps them out of the workspace selection above.
DISPATCH_TESTS = "crates/sunrise-mod-api-gen/dispatch-tests/Cargo.toml"
DISPATCH_TEST_INPUTS = ("crates/sunrise-mod-api-gen/", "crates/sunrise-mod-api-macros/",
                        "crates/sunrise-mod-api/",
                        "crates/sunrise-mod-vocab/", *MOD_API_INPUTS)
# What decides the mod API surface report. The crates are sunrise-stage and everything it depends on in the workspace
# (surface_crates): the generator and the crates whose source it reads. Besides them (crates/sunrise-mod-api-gen/src:
# surface/mod.rs `export_here`, `OutsideSeam::read`, loops.rs `collect`): the change notes, the workspace manifest
# (`OutsideSeam::read` reads it for the members), the report's own script and settings, and the game files that
# hold a `#[sunrise_loop]` (loops.rs `collect` reads every file of sunrise-client's `game` module that mentions it).
SURFACE_NOTES = "crates/sunrise-mod-vocab/changes/"
SURFACE_FILES = ("Cargo.toml", "tools/ci/surface_report.py", "tools/ci/surface.toml",
                 "tools/ci/surface-schema-3-reset.json")
SURFACE_TOOL = "sunrise-stage"
GAME_FILES = (
    "crates/sunrise-client/src/game.rs",
    "crates/sunrise-gameplay-common/src/game.rs",
)
GAME_FOLDERS = (
    "crates/sunrise-client/src/game/",
    "crates/sunrise-client/src/cut_layout/game/",
    "crates/sunrise-gameplay-common/src/game/",
    "crates/sunrise-gameplay/src/game/",
    "crates/sunrise-client-gameplay/src/game/",
)
LOOP_MARK = "sunrise_loop"

def is_doc(path):
    return path.endswith(".md")


def workspace_rust(path):
    """Whether a change to path is built by the main Cargo workspace."""
    return not is_doc(path) and not path.startswith(SEPARATE_WORKSPACES) and (
        path.startswith(("crates/", "xtask/", ".cargo/", *MOD_API_INPUTS)) or path in ROOT_RUST)


def touched_crates(paths, packages):
    """The workspace packages these paths directly belong to ({name: directory}), not their dependents, or None for
    the whole workspace."""
    if any(path in ROOT_RUST or path.startswith(".cargo/") for path in paths):
        return None
    crates = set()
    for path in paths:
        if is_doc(path):
            continue
        if path.startswith(MOD_API_INPUTS):
            crates.update({
                "sunrise-client", "sunrise-client-render", "sunrise-mod-api-gen",
                "sunrise-gameplay-common", "sunrise-gameplay", "sunrise-client-gameplay",
            })
            continue
        if "sunrise-client-lib" in packages and path.startswith("crates/sunrise-client/"):
            relative = path.removeprefix("crates/sunrise-client/")
            gameplay = relative in {"Cargo.toml", "build.rs", "windows-segment-heap.manifest",
                                    "src/lib.rs", "src/main.rs", "src/entry.rs", "src/game.rs",
                                    "src/game_facade.rs", "src/test_game_dir.rs"} \
                or relative.startswith(("src/game/", "src/cut_layout/", "tests/it/"))
            crates.add("sunrise-client" if gameplay else "sunrise-client-lib")
            continue
        owners = [name for name, directory in packages.items() if path.startswith(directory.rstrip("/") + "/")]
        if owners:
            crates.add(max(owners, key=lambda name: len(packages[name])))
    return sorted(crates)


def area(path):
    """The part of the project a path belongs to; None for what goes with any change (docs, tests, harnesses)."""
    if is_doc(path) or path.startswith(("tests/", "mods/", "docs/", "roadmap/")) or path == "research-lock.json" or \
            (path.startswith("tools/") and not path.startswith("tools/ci/")):
        return None
    if path.startswith((".github/", "tools/ci/")):
        return "CI"
    if path.startswith("crates/sunrise-theme/"):
        return None  # the design system feeds the game, the launcher and the website (its tokens.css) alike
    return "game"


def scope_warnings(paths):
    """A pull request keeps to one area; its size is its own concern (#385)."""
    warnings = []
    areas = sorted({area(path) for path in paths} - {None})
    if len(areas) > 1:
        warnings.append("mixes " + ", ".join(areas))
    return warnings


def lock_problem(paths):
    """Cargo.lock should change only with a manifest: otherwise it is an accidental `cargo update`."""
    manifests = any(path.endswith("Cargo.toml") for path in paths)
    locks = sorted(path for path in paths if path.endswith("Cargo.lock"))
    return f"{', '.join(locks)} changed without a Cargo.toml" if locks and not manifests else None


def suggested_label(paths, exporter_paths=frozenset()):
    if any(release_train.player_facing(path, "game", exporter_paths) for path in paths):
        return "player-facing: `feature` if players get something new, no label for a fix (`release-now` if urgent)"
    return "`skip-release`"


# The local self-check runs harnesses when the branch changes a harness, oracle, probe or the runner.
# CI runs parity only in the daily on main's head.
PARITY_SCOPE = re.compile(
    r"^(tools/test_[a-z0-9_]+_parity\.py|tools/(parity[a-z_]*|lab)\.py|tools/parity_hosts\.json|mods/sunrise/src/test/"
    r"|crates/[^/]+/examples/"
    r"|crates/(?:sunrise-client/src/(?:cut_layout/)?game|sunrise-gameplay-common/src/game"
    r"|sunrise-gameplay/src/game|sunrise-client-gameplay/src/game)/(?:.*/)?[a-z_]*(fixture|harness)\.rs"
    r"|\.github/workflows/parity[a-z-]*\.yml)")


def runs_parity(changed):
    """Whether the local self-check runs harnesses for a branch changing these files."""
    return any(PARITY_SCOPE.match(path) for path in changed)


def harness_names(names):
    """Harness names without shard suffixes, in order."""
    return list(dict.fromkeys(parity.base_name(name) for name in names))


def affected_here(changed):
    """The harnesses the changed files can affect, from the dependencies recorded here, or None if nothing is."""
    found = parity.harnesses()
    records = parity.load_state()["harnesses"]
    known = any(records.get(name, {}).get("dependencies") is not None or
                (parity.SHARED / "dependencies" / f"{name}.json").exists() for name in found)
    if not known and not changed & parity.SHARED_INPUTS:
        return None
    affected = parity.affected_harnesses(found, records, changed)
    return harness_names(name for name in found if name in affected)


def short_list(names, limit=12):
    shown = ", ".join(names[:limit])
    return shown + (f" and {len(names) - limit} more" if len(names) > limit else "")


def duration(seconds):
    seconds = int(round(seconds))
    return f"{seconds // 60} min {seconds % 60} s" if seconds >= 60 else f"{seconds} s"


def git(*arguments):
    return subprocess.run(["git", *arguments], cwd=ROOT, capture_output=True, check=True).stdout.decode("utf-8")


def line_counts(base, changed):
    """Lines added and removed in each changed path since base, untracked files included: {path: (added, removed)}."""
    counts = {}
    for row in filter(None, git("diff", "--numstat", "--no-renames", "-z", base).split("\0")):
        plus, minus, path = row.split("\t", 2)
        if plus != "-":
            counts[path] = (int(plus), int(minus))
    for path in git("ls-files", "--others", "--exclude-standard", "-z").split("\0"):
        if path in changed:
            try:
                counts[path] = (len((ROOT / path).read_text(encoding="utf-8").splitlines()), 0)
            except (UnicodeDecodeError, OSError):
                pass
    return counts


def packages():
    """Workspace directories, libraries and path dependencies, including optional/build/dev dependencies."""
    try:
        output = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=ROOT,
                                capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"pr_ready: cargo metadata failed: {getattr(error, 'stderr', error)}")
    metadata = json.loads(output)
    members = set(metadata["workspace_members"])
    workspace = [package for package in metadata["packages"] if package["id"] in members]
    directories = {package["name"]: Path(package["manifest_path"]).parent.relative_to(ROOT).as_posix()
                   for package in workspace}
    libraries = {package["name"] for package in workspace
                 if any("lib" in target["kind"] for target in package["targets"])}
    names_by_path = {Path(package["manifest_path"]).parent.resolve(): package["name"] for package in workspace}
    dependencies = {package["name"]: {names_by_path[path] for dependency in package["dependencies"]
                                     if dependency.get("path") and
                                     (path := Path(dependency["path"]).resolve()) in names_by_path}
                    for package in workspace}
    return directories, libraries, dependencies


def dependent_crates(crates, dependencies):
    """Include every workspace consumer, even through renamed or feature-gated dependencies."""
    if crates is None:
        return None
    selected = set(crates)
    while True:
        consumers = {name for name, used in dependencies.items() if selected.intersection(used)}
        if consumers <= selected:
            return sorted(selected)
        selected.update(consumers)


def crate_selection_reasons(touched, dependencies):
    """Why each crate dependent_crates selects is in the set: {crate: reason}, in a fixed order. The touched crates
    come first, sorted, with the reason "touched"; then each dependent in the breadth-first wave that first reaches
    it (sorted within a wave), with "depends on <the previous wave's crates it uses, sorted>"."""
    reasons = {name: "touched" for name in sorted(touched)}
    wave = sorted(reasons)
    while wave:
        found = {name: sorted(used.intersection(wave)) for name, used in sorted(dependencies.items())
                 if name not in reasons and used.intersection(wave)}
        reasons.update({name: "depends on " + ", ".join(via) for name, via in found.items()})
        wave = list(found)
    return reasons


def format_test_scope(touched, dependencies, whole=None):
    """One line saying what the tests cover and why, or None when no Rust is tested. `whole` is why the whole
    workspace runs ("--full", "root config: Cargo.toml"); otherwise `touched` are the directly touched crates."""
    if whole:
        return f"workspace ({whole})"
    if not touched:
        return None
    return ", ".join(f"{name} ({reason})" for name, reason in crate_selection_reasons(touched, dependencies).items())


def select_crates(args, changed, crates_of):
    """(touched, whole): the crates the changed files directly touch (see touched_crates), or None for the whole
    workspace, with why it is the whole workspace ("--full", "root config: ...") or None.

    A workspace Rust path no crate owns raises ValueError, naming every one: skipping its tests would pass a change
    nothing checked, and a silent --workspace would hide a crate that is missing from Cargo.toml or from here. The
    check also covers a branch that changes the root configuration, so a typo there is caught unless --full is given.
    """
    if getattr(args, "full", False):
        return None, "--full"
    rust = [path for path in changed if workspace_rust(path)]
    root = sorted(path for path in rust if path in ROOT_RUST or path.startswith(".cargo/"))
    unmapped = sorted(path for path in rust if path not in root and not touched_crates({path}, crates_of))
    if unmapped:
        raise ValueError(f"no workspace crate owns {', '.join(unmapped)}: map the crate in Cargo.toml and "
                         "tools/pr_ready.py, or re-run with --full to run the full workspace suite")
    if root:
        return None, "root config: " + ", ".join(root)
    return (touched_crates(changed, crates_of) if rust else []), None


def surface_crates(dependencies):
    """sunrise-stage and every workspace crate it depends on, directly or not: dependent_crates the other way."""
    selected = {SURFACE_TOOL}
    while True:
        used = set().union(*(dependencies.get(name, ()) for name in selected))
        if used <= selected:
            return sorted(selected)
        selected.update(used)


def holds_loop(files, merge_base):
    """Whether any of these game files mentions `sunrise_loop` now, or did at the merge base (a deleted or moved file
    counts by its old text). A base that cannot be read counts as a yes: the report is the safe side."""
    for path in files:
        file = ROOT / path
        if file.is_file() and LOOP_MARK in file.read_text(encoding="utf-8", errors="replace"):
            return True
    found = subprocess.run(["git", "grep", "-l", "-F", LOOP_MARK, merge_base, "--",
                            *(f":(literal){path}" for path in files)], cwd=ROOT, capture_output=True)
    return found.returncode != 1


def launcher_mirrors_touched(changed):
    """Whether the changed files include a launcher mirror's source or the manifest that records its surface."""
    sources = [source.rstrip("/") for mirror in launcher_mirrors.load_manifest()["mirror"]
               for source in mirror.get("sources", [])]
    return any(path == launcher_mirrors.MANIFEST_PATH or any(path == source or path.startswith(source + "/")
                                                             for source in sources) for path in changed)


def surface_touched(changed, crates_of, dependencies, merge_base):
    """Whether the changed files can change what the surface report exports. `crates_of` and `dependencies` are empty
    when the branch changes no Rust: then only the notes, the manifest and the report's own files count."""
    folders = (SURFACE_NOTES, *(crates_of[name].rstrip("/") + "/" for name in surface_crates(dependencies)
                                if name in crates_of))
    if any(
        path in SURFACE_FILES or path.endswith(".extension-tags.json") or path.startswith(folders)
        for path in changed
    ):
        return True
    games = sorted(path for path in changed
                   if path.endswith(".rs") and (path in GAME_FILES or path.startswith(GAME_FOLDERS)))
    return bool(games) and holds_loop(games, merge_base)


def prepare_key():
    """tools/ci/vanilla-data.sh's preparation key, for a copy without Git history."""
    listing = git("ls-files", "-s", "crates/sunrise-prepare", "mods/sunrise/src/test/java", "research-lock.json",
                  "tools/ci/vanilla-data.sh", "tools/ci/seed_prepared_extras.py", "tools/prepare_output.py")
    return hashlib.sha256(listing.encode()).hexdigest()[:16]


class Step:
    def __init__(self, name, command=None, where="host", skip=None, summary=None):
        self.name, self.command, self.where, self.skip, self.summary = name, command, where, skip, summary
        self.status, self.detail, self.seconds, self.output = ("skip", skip, None, "") if skip else (None, "", None, "")


def tests_passed(output):
    results = re.findall(r"test result: \w+\. (\d+) passed; (\d+) failed", output)
    passed, failed = (sum(int(result[i]) for result in results) for i in (0, 1))
    return f"{passed} passed" + (f", {failed} failed" if failed else "") if results else ""


def unittest_passed(output):
    outcome = re.search(r"^((?:OK|FAILED) \(.*\))$", output, re.M)
    ran = re.search(r"^Ran (\d+) tests?", output, re.M)
    return f"{ran.group(1) if ran else '?'} run, {outcome.group(1)}" if outcome else f"{ran.group(1)} passed" if ran else ""


# What tools/ci/check_launcher_mirrors.py says: the reminder to announce a changed surface, and each stale mirror.
LAUNCHER_MIRROR_LINES = re.compile(r"^(Reminder: .*|  \S.*)$", re.M)


def launcher_mirror_summary(output):
    return "; ".join(LAUNCHER_MIRROR_LINES.findall(output))


# The lines of tools/ci/surface_report.py's output that say what it found and why it failed: the report's own verdict,
# a stale change note, a breaking change no note names, and what stopped the tool (an unreadable note, say)
# (crates/sunrise-stage/src/main.rs surface_diff and fail).
SURFACE_LINES = re.compile(r"^(Surface: .*|No surface report: .*|change note .* which did not change.*"
                           r"|breaking change without a change note: .*|sunrise-stage: .*)$", re.M)


def surface_summary(output):
    """The surface report's verdict line, or why it has none, and on a failure each line that made it fail."""
    return "; ".join(SURFACE_LINES.findall(output))


def parity_summary(output):
    """tools/parity.py's own account: how many harnesses the change affects, ran and passed, and which failed."""
    affected = re.search(r"(\d+) harnesses depend on them", output)
    if affected and affected.group(1) == "0":
        return "no harness affected"
    text = f"{affected.group(1)} affected, " if affected else ""
    if "Nothing to run" in output:
        return text + "all passed already with these inputs"
    match = re.search(r"(\d+) passed, (\d+) failed in", output)
    failed = re.findall(r"^  (\S+): \S+\.log$", output, re.M)
    skipped = re.findall(r"^skipped on \w+: ([^:]+):", output, re.M)
    text += f"{match.group(1)} passed" if match else ""
    if failed:
        text += f", failed: {', '.join(harness_names(failed))}"
    if skipped:
        text += f"; skipped on this platform: {', '.join(harness_names(skipped))}"
    return text


# CI's lint job (.github/workflows/dyna-ci.yml): collect warnings across the whole graph before rejecting them.
CI_CLIPPY = "python3 tools/ci/check_warnings.py cargo clippy --keep-going --workspace --all-targets --locked"
CI_CLIPPY_SERVER = "python3 tools/ci/check_warnings.py cargo clippy --keep-going -p sunrise-client -p sunrise-game -p sunrise-mod-host --all-targets --locked --no-default-features"
# The released server: the server build with the extras (docs/forking.md).
CI_CLIPPY_SERVER_EXTRAS = CI_CLIPPY_SERVER + " --features sunrise-extras"
CI_CLIPPY_VANILLA = ("python3 tools/ci/check_warnings.py cargo clippy --keep-going -p sunrise-game --all-targets --locked "
                     + " ".join(lab.VANILLA_GAME))


# CI installs the Rust pinned here through tools/ci/rustup_install.sh, not the current stable.
RUST_PIN = ROOT / "tools/ci/rust-version"


def ci_rust(pin=RUST_PIN):
    """The Rust CI runs, as (major, minor, patch), read from its pin; None when the pin is missing or unreadable."""
    try:
        match = re.fullmatch(r"(\d+)\.(\d+)(?:\.(\d+))?", pin.read_text(encoding="utf-8").strip())
    except (OSError, UnicodeError):
        return None
    return tuple(int(part or 0) for part in match.groups()) if match else None


def rust_version():
    """The rustc the checks here run with, as (major, minor, patch), or None."""
    try:
        output = subprocess.run(["rustc", "--version"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
    except (OSError, subprocess.CalledProcessError):
        return None
    match = re.match(r"rustc (\d+)\.(\d+)\.(\d+)", output)
    return tuple(int(part) for part in match.groups()) if match else None


def old_rust(version, ci):
    """A warning when this Rust is older than CI's pinned one: an older clippy flags lints CI's no longer does."""
    if version is None or ci is None or version >= ci:
        return None
    pinned = ".".join(map(str, ci))
    return (f"{'.'.join(map(str, version))} is older than CI's pinned Rust ({pinned}, tools/ci/rust-version): clippy "
            f"may flag lints CI doesn't. Install with `rustup toolchain install {pinned}` and rerun with "
            f"`RUSTUP_TOOLCHAIN={pinned} python3 tools/pr_ready.py --quick`")


def mark_old_rust(steps, warning):
    """A ⚠️ Rust row above the first clippy that runs, and failed clippy rows point at it. Never fails the run."""
    clippy = [step for step in steps if step.name.endswith("clippy") and step.skip is None]
    if not warning or not clippy:
        return
    for step in clippy:
        if step.status == "fail":
            step.detail += "; likely the old Rust above"
    rust = Step("Rust", where="git")
    rust.status, rust.detail = "warn", warning
    steps.insert(steps.index(clippy[0]), rust)


def mod_features(crates):
    """The features CI's workspace-wide test run gives these crates. Cargo unifies features over the packages it
    builds, so a crate tested alone needs the ones the workspace would have turned on for it: sunrise-mod-package' index."""
    return " --features sunrise-mod-package/index" if crates is not None and "sunrise-mod-package" in crates else ""


# What sunrise-client's full content-root tests load (mod_content_tests.rs). They take minutes on prepared data, so
# they are #[ignore]d and run here only when one of these changes.
CONTENT_ROOT = ("crates/sunrise-sim/src/mod_content", "crates/sunrise-client/src/mod_content",
                "crates/sunrise-client-render/src/assets.rs", "crates/sunrise-items/",
                "crates/sunrise-mod-package/", "crates/sunrise-assets/")
CONTENT_ROOT_TESTS = "cargo test --locked -p sunrise-client-lib --lib mod_content::tests:: -- --ignored"

PREPARED_PROFILE = "crates/sunrise-core/src/prepared_profile.rs"


def expected_prepared_stamp():
    """What the full profile's prepared root must carry: the schema and full output version that
    crates/sunrise-core/src/prepared_profile.rs defines, and the Minecraft version research-lock.json pins."""
    source = (ROOT / PREPARED_PROFILE).read_text(encoding="utf-8")
    return {
        "schema": int(re.search(r"pub const SCHEMA: i64 = (\d+);", source).group(1)),
        "output_version": int(re.search(r"Self::Full => (\d+),", source).group(1)),
        "minecraft": json.loads((ROOT / "research-lock.json").read_text(encoding="utf-8"))["minecraft"]["version"],
    }


def read_json_object(path):
    """The JSON object in path, or None when it is unreadable or not an object."""
    try:
        value = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def _is_exact_int(value, low, high):
    """Whether value is a JSON integer token within [low, high]: not a float (7.0) and not a bool, as serde's
    i64 and u32 read it. type() is exact where == and isinstance are not (True == 1, 7.0 == 7)."""
    return type(value) is int and low <= value <= high


def prepared_stamp_problems(root):
    """Why root is not a current full-profile prepared root, worded as Manifest::version_problems and
    prepared_test_support.rs `stamp_problems` word it; empty when it is."""
    if not (root / "sunrise-resources.json").is_file():
        return ["sunrise-resources.json is missing"]
    manifest = read_json_object(root / "sunrise-resources.json")
    if manifest is None:
        return ["sunrise-resources.json is not a readable JSON object"]
    # The field types of prepared_profile.rs `Manifest`: Manifest::read fails Serde on any other.
    schema, files = manifest.get("schema"), manifest.get("server_files")
    strings = (manifest.get(key) for key in ("profile", "minecraft", "server_sha1", "facts_sha256",
                                             "block_tags_sha256"))
    if not (schema is None or _is_exact_int(schema, -(1 << 63), (1 << 63) - 1)) \
            or not all(value is None or isinstance(value, str) for value in strings) \
            or not (files is None or isinstance(files, list) and all(isinstance(item, str) for item in files)):
        return ["sunrise-resources.json is not a valid manifest"]
    expected = expected_prepared_stamp()
    problems = []
    server = manifest.get("profile") == "server"
    if server:
        problems.append("prepared for the server profile, tests need full client resources")
    if manifest.get("schema") != expected["schema"]:
        found = manifest.get("schema")
        problems.append(f"an older layout (schema {'none' if found is None else found}, "
                        f"this preparer writes {expected['schema']})")
    if manifest.get("minecraft") != expected["minecraft"]:
        problems.append(f"prepared for Minecraft {manifest.get('minecraft') or 'unknown'}, "
                        f"this build needs {expected['minecraft']}")
    if not server:  # a server root's own version is the server profile's, not this one's
        # `Stamp { output_version: u32 }`: anything else reads as no stamp.
        stamp = read_json_object(root / "sunrise-prepare.json") or {}
        made_by = stamp.get("output_version") if _is_exact_int(stamp.get("output_version"), 0, 0xFFFFFFFF) else None
        if made_by != expected["output_version"]:
            problems.append(f"made by output version {'unknown' if made_by is None else made_by}, "
                            f"this build needs {expected['output_version']}")
    return problems


def refuse_stale_prepared(args, steps):
    """Fail `content root tests` before cargo starts when a local run would read a stale prepared root: the
    test boundary (prepared_test_root.rs `prepared_root`) refuses it after minutes of building. A root that is not
    there is left to that boundary, which names every missing input."""
    step = next((step for step in steps if step.name == "content root tests"), None)
    if args.host != "local" or step is None or step.skip:
        return
    override = os.environ.get("SUNRISE_TEST_RESOURCES")
    if override == "":  # Rust's Path::new("").is_dir() is false, where Python's Path("") is "."
        return
    if override is None:
        root = ROOT / ".local" / "sunrise-client" / expected_prepared_stamp()["minecraft"]
    else:
        # CONTENT_ROOT_TESTS runs under `cargo test -p sunrise-client-lib`, whose tests start in that crate's
        # directory: a relative override names a root there (as prepared_test_root.rs `prepared_root` reads it),
        # not relative to this script's cwd.
        path = Path(override)
        root = path if path.is_absolute() else ROOT / "crates" / "sunrise-client-lib" / path
    # The OS looks the path up as written, `..` after a missing segment included (as Rust's Path::is_dir does),
    # so ask it before resolve() erases such segments.
    if not os.path.isdir(root):
        return
    root = root.resolve()  # no `..` segments in the repair path below
    problems = prepared_stamp_problems(root)
    if problems:
        step.status = "fail"
        step.detail = (f"stale prepared test resources: {'; '.join(problems)}; run sunrise-prepare "
                       f"--prepare --server-jar PATH --output \"{root}\"")
        step.output = step.detail + "\n"
        finish(step, False)


# holder::tests spawns target/<profile>/examples/holder_actor beside its test binary.
# --tests does not build that executable; use the same explicit prerequisite as CI.
HOLDER_ACTOR = "cargo build --locked -p sunrise-mod-package --features runtime-process --example holder_actor"
PRACTICES_RATCHETS = (
    ("Java math", "check_java_math"),
    ("Random sources", "check_random_sources"),
    ("Hardcoded data", "check_hardcoded_data"),
    ("Iteration order", "check_iteration_order"),
    ("Java strings", "check_java_strings"),
    ("Silent fallbacks", "no_silent_fallback"),
    ("Vanilla rule owners", "vanilla_rule_owners"),
)


def plan(args, base, changed, crates_of, libraries, dependencies, merge_base=None):
    """The checks for these changed files, in the order they run.

    `merge_base` is where the branch left `base`: the port-map list is checked against it, because a line
    main already had is not this branch's addition (see docs/port-ledger.md).
    """
    merge_base = merge_base or base
    # The Python tests also hold ROADMAP.md to roadmap/roadmap.toml (tests/test_roadmap.py).
    touched, _ = select_crates(args, changed, crates_of)
    rust = touched is None or bool(touched)
    # Tests, doc tests, the holder actor and clippy cover the touched crates and everything that depends on them.
    crates = dependent_crates(touched, dependencies)
    selection = "--workspace" if crates is None else " ".join(f"-p {shlex.quote(c)}" for c in crates)
    # CI's own clippy commands: a crate checked alone gets other features than in CI's workspace-wide run, and an
    # unused import behind a feature passed here and failed in CI (#1895). Warm, the workspace run costs about what
    # the touched crates and their dependents did (14-32 s against 14-17 s on the Mac mini, 2026-10-26).
    clippy = CI_CLIPPY
    if crates is None or {"sunrise-client", "sunrise-game"} & set(crates):
        clippy = (f'status=0\n{CI_CLIPPY} || status=$?\n{CI_CLIPPY_SERVER} || status=$?\n'
                  f'{CI_CLIPPY_SERVER_EXTRAS} || status=$?\n{CI_CLIPPY_VANILLA} || status=$?\nexit "$status"')
    test_skip = None if crates is None or crates else "no crate touched"
    doc_crates = sorted(libraries if crates is None else libraries.intersection(crates))
    doc_selection = "--workspace" if crates is None else " ".join(f"-p {shlex.quote(c)}" for c in doc_crates)
    no_rust = "no Rust change"
    if not surface_touched(changed, crates_of, dependencies, merge_base):
        surface_skip = "mod API surface untouched"
    elif os.name == "nt":
        surface_skip = "CI's verify reports it: the base tool build needs POSIX file locking"
    else:
        surface_skip = None
    steps = [
        Step("Cargo.lock", where="git"),
        Step("Public tree", "python3 tools/check_public_tree.py", where="here"),
        Step("Repository hygiene", "python3 tools/ci/check_repository_hygiene.py", where="here"),
        # docs/layers.md: a crate depends only on its own layer or a lower one, and the exceptions only shrink.
        Step("Layers", f"python3 tools/check_layers.py --base {shlex.quote(base)}", where="here"),
        Step("Addresses", f"python3 tools/check_addresses.py --base {shlex.quote(base)}", where="here"),
        # The launcher's copies of game crates: the manifest matches the surface. CI also needs the pull request body's
        # `launcher-mirror:` line, which this run lacks: a changed surface passes here with a reminder to write it.
        Step("Launcher mirrors", f"python3 tools/ci/check_launcher_mirrors.py --base {shlex.quote(merge_base)} --remind-body",
             where="here", summary=launcher_mirror_summary,
             skip=None if launcher_mirrors_touched(changed) else "launcher mirrors untouched"),
        # tools/port_map/: a row that names a Sunrise function still finds it, and the known-stale list only shrinks.
        # The merge base, not the moving tip: a line main already had is not this branch's addition.
        Step("Port map", f"python3 tools/ci/check_port_map_paths.py --base {shlex.quote(merge_base)}", where="here"),
        # tools/hotspots/README.md: export brace lists stay at 12 names or under; longer ones only shrink.
        Step("Export lists", "python3 tools/hotspots/check_lists.py", where="here"),
        # tools/hotspots/check_stand_ins.py: test stand-ins keep up with the hooks and traits they mirror.
        Step("Test stand-ins", "python3 tools/hotspots/check_stand_ins.py", where="here"),
        # tools/ci/check_gameplay_layers.py: manifest dependency boundary across the three gameplay crates.
        Step("Gameplay layers", "python3 tools/ci/check_gameplay_layers.py", where="here"),
        # tools/ci/practices_manifest.toml: the practices ratchets only shrink; the same scripts run at W5 acceptance.
        *[Step(name, f"python3 tools/ci/{script}.py", where="here") for name, script in PRACTICES_RATCHETS],
        # Always, as in CI: some read the crates, the roadmap or the workflows. One file per worker here, with
        # unittest's own summary (#5043); CI and --serial-python run them in one process.
        Step("Python tests", "python3 -m unittest discover -s tests" if getattr(args, "serial_python", False)
             else "python3 tools/parallel_unittest.py", where="here", summary=unittest_passed),
        # CI's own scan (tools/ci/format_scan.py): cargo fmt, then the files no `mod` line reaches, by path.
        Step("rustfmt", "python3 tools/ci/format_scan.py", skip=None if rust else no_rust),
        Step("clippy", clippy, skip=None if rust else no_rust),
        Step("holder actor", HOLDER_ACTOR,
             skip=None if crates is None or "sunrise-mod-package" in crates
             else "holder tests untouched"),
        Step("tests" + (": workspace" if crates is None else f": {short_list(crates)}" if crates else ""),
             f"cargo test --locked {selection}{mod_features(crates)} --tests",
             skip=test_skip, summary=tests_passed),
        Step("doc tests", f"cargo test --locked {doc_selection} --doc",
             skip=test_skip or (None if doc_crates else "no library touched"), summary=tests_passed),
        # CI's verify job reports it on every pull request: a note naming an id that did not change, or a breaking
        # change without a note, fails there. Against the merge base, as CI's base is the pull request's first parent.
        Step("Surface report", f"python3 tools/ci/surface_report.py --base {shlex.quote(merge_base)}",
             summary=surface_summary, skip=surface_skip),
        Step("content root tests", CONTENT_ROOT_TESTS, summary=tests_passed,
             skip=None if crates is None or any(p.startswith(CONTENT_ROOT) for p in changed)
             else "content root untouched"),
        Step("tokens.css up to date", "cargo test --locked -p sunrise-theme --lib tokens_css_is_up_to_date",
             skip=None if any(p.startswith(("crates/sunrise-theme/", "xtask/")) for p in changed)
             else "theme untouched"),
    ]
    dispatch_skip = None if any(path.startswith(DISPATCH_TEST_INPUTS) for path in changed) \
        else "dispatch surface untouched"
    steps.extend([
        Step("dispatch tests clippy",
             f"CARGO_BUILD_JOBS=${{CARGO_BUILD_JOBS:-4}} python3 tools/ci/check_warnings.py cargo clippy --keep-going --manifest-path {DISPATCH_TESTS}"
             " --all-targets --locked", skip=dispatch_skip),
        Step("dispatch tests tests",
             f"CARGO_BUILD_JOBS=${{CARGO_BUILD_JOBS:-4}} cargo test --manifest-path {DISPATCH_TESTS}"
             " --locked -- --test-threads=4", skip=dispatch_skip, summary=tests_passed),
    ])
    harness = Step("Parity", summary=parity_summary)
    affected = affected_here(changed)
    local_data = (ROOT / ".local" / "minecraft").exists() and (ROOT / ".local" / "sunrise-client").exists()
    in_scope = args.harnesses or runs_parity(changed)
    if not args.quick and not in_scope:
        # What CI does with this pull request: nothing here, the daily on main.
        harness.status = "list"
        why = "no harness, oracle, probe or runner change; --harnesses runs them here"
        if affected is None:
            harness.detail = f"not run ({why}): the daily checks this on main"
        elif not affected:
            harness.detail = "no harness affected"
        else:
            harness.detail = f"{len(affected)} affected, left to the daily on main ({why}): {short_list(affected)}"
    elif args.quick or (args.host == "local" and not local_data) or (args.host != "local" and args.host not in HARNESS_SETUP):
        harness.status = "list"
        why = "--quick" if args.quick else "no vanilla data here"
        if affected is None:
            harness.detail = f"not run ({why}): CI's parity job picks the affected harnesses"
        elif not affected:
            harness.detail = "no harness affected"
        else:
            harness.detail = f"{len(affected)} affected, to run in CI ({why}): {short_list(affected)}"
    elif affected == []:
        harness.status, harness.detail = "pass", "no harness affected"
    elif args.host == "local":
        harness.where, harness.command = "here", f"PARITY_HOSTS= python3 tools/parity.py --changed {shlex.quote(base)} --timeout 1500"
    else:
        listing = "\n".join(sorted(changed))
        harness.command = f"""export SUNRISE_PREPARE_KEY={prepare_key()}
{HARNESS_SETUP[args.host]}
cat > "$RUNNER_TEMP/changed" <<'PR_READY_CHANGED'
{listing}
PR_READY_CHANGED
PARITY_HOSTS= python3 tools/parity.py --changed-files "$RUNNER_TEMP/changed" --timeout 1500"""
    datafix = getattr(args, 'datafix', False)
    harness.datafix_selected = datafix
    if not datafix:
        print('datafix parity not run: opt in with --datafix and a private SUNRISE_DATAFIX_ROOT (default checkout .local/datafix).', file=sys.stderr)
        if harness.command:
            harness.command += ' --exclude datafix'
    steps.append(harness)
    return steps


CLIPPY_CACHE_HINT = (
    "pr_ready: the first clippy run builds the whole workspace once (cold, can take 20+ min); later runs are warm. "
    "Set RUSTC_WRAPPER=sccache with CARGO_INCREMENTAL=0 to reuse dependency builds across branches and checkouts."
)


def run_script(steps, host, verbose):
    """Runs the steps in one shell on host (here for "local"), each between markers, reading results as they come."""
    if not steps:
        return
    # Explicit local opt-in can select datafix even with unknown dependencies.
    # Preserve the validated absolute path across the subprocess cwd change.
    environment = os.environ.copy()
    if host == 'local' and any(step.name == 'Parity' and getattr(step, 'datafix_selected', False) for step in steps):
        from tools.datafix_paths import VARIABLE, writable_root
        environment[VARIABLE] = str(writable_root())
    if host == "local" and os.name == "nt":
        run_windows(steps, verbose, environment)
        return
    parts = [HOST_SETUP.get(host, ""), "set +e"]
    first_clippy = True
    for index, step in enumerate(steps):
        if step.name.endswith("clippy") and first_clippy:
            first_clippy = False
            parts.append('case "${RUSTC_WRAPPER:-}" in sccache|*/sccache|sccache.exe|*/sccache.exe) ;; '
                         f'*) printf \'%s\\n\' {shlex.quote("@@pr_ready:hint:" + CLIPPY_CACHE_HINT)} ;; esac')
        parts.append(f"echo '@@pr_ready:begin:{index}'; started=$(date +%s)\n( {step.command}\n) 2>&1 < /dev/null\n"
                     f"status=$?; echo; echo \"@@pr_ready:end:{index}:$status:$(( $(date +%s) - started ))\"")
    script = "\n".join(parts)
    if host == "local":
        command = ["bash", "-c", script]
    else:
        command = [str(RBUILD), host, "--", "bash", "-c", script]
    current = None
    with subprocess.Popen(command, cwd=ROOT, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                          errors="replace") as process:
        for line in process.stdout:
            marker = re.match(r"@@pr_ready:(begin|end):(\d+)(?::(\d+):(\d+))?$", line.strip())
            if marker and marker.group(1) == "begin":
                current = steps[int(marker.group(2))]
                print(f"  {current.name}...", file=sys.stderr, flush=True)
            elif marker:
                step = steps[int(marker.group(2))]
                step.status = "pass" if marker.group(3) == "0" else "fail"
                step.seconds = int(marker.group(4))
                finish(step, verbose)
                current = None
            elif line.startswith("@@pr_ready:hint:"):
                print(line.removeprefix("@@pr_ready:hint:"), end="", file=sys.stderr, flush=True)
            elif current is not None:
                current.output += line
                if verbose:
                    print("    " + line, end="", file=sys.stderr)
            elif verbose or host != "local":
                print("    " + line, end="", file=sys.stderr)
    for step in steps:
        if step.status is None:
            step.status, step.detail = "fail", ("did not finish" if step.output else f"not run: {host} unreachable?")
            finish(step, verbose)


def run_windows(steps, verbose, environment=None):
    """Run local checks directly on Windows without requiring a Unix shell. Each runs in its own job
    (tools/process_tree.py): what a check starts, a harness's game say, ends with it, or with this process."""
    first_clippy = True
    for step in steps:
        command = shlex.split(step.command)
        cwd = ROOT
        env = (os.environ if environment is None else environment).copy()
        env["PYTHONUTF8"] = "1"
        if command and command[0].startswith("CARGO_BUILD_JOBS="):  # the shell form, with no shell to read it
            command.pop(0)
            env.setdefault("CARGO_BUILD_JOBS", "4")
        if step.name == "Public tree":
            command = [sys.executable, "tools/check_public_tree.py"]
        elif step.name == "Layers":
            command = [sys.executable, "tools/check_layers.py", *command[2:]]
        elif step.name == "Addresses":
            command = [sys.executable, "tools/check_addresses.py", *command[2:]]
        elif step.name == "Export lists":
            command = [sys.executable, "tools/hotspots/check_lists.py"]
        elif step.name == "Test stand-ins":
            command = [sys.executable, "tools/hotspots/check_stand_ins.py"]
        elif step.name == "Python tests":
            command = [sys.executable, *command[1:]]
        elif step.name == "rustfmt":
            command = [sys.executable, "tools/ci/format_scan.py"]
        elif step.name == "clippy":
            command = [sys.executable, *shlex.split(CI_CLIPPY)[1:]]  # server clippy runs in CI (Linux)
        elif step.name.startswith("tests"):
            command = shlex.split(step.command)
        elif step.name == "tokens.css up to date":
            command = shlex.split(step.command)
        elif step.name == "Parity":
            command = shlex.split(step.command)
            if command and command[0] == "PARITY_HOSTS=":
                command.pop(0)
            if command and command[0] == "python3":
                command[0] = sys.executable
            env["PARITY_HOSTS"] = ""
        elif command and command[0] == "python3":
            command[0] = sys.executable

        if step.name.endswith("clippy") and first_clippy:
            first_clippy = False
            if Path(env.get("RUSTC_WRAPPER", "")).name not in ("sccache", "sccache.exe"):
                print(CLIPPY_CACHE_HINT, file=sys.stderr, flush=True)
        print(f"  {step.name}...", file=sys.stderr, flush=True)
        started = time.monotonic()
        try:
            with process_tree.popen(command, cwd=cwd, env=env, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, errors="replace") as process:
                def release(process):
                    # The check's exit ends what it left running, which would otherwise hold the output open.
                    process.wait()
                    process_tree.ended(process)
                # A daemon: interrupted, this process exits at once, and its jobs end the checks with it.
                reaper = threading.Thread(target=release, args=(process,), daemon=True)
                reaper.start()
                for line in process.stdout:
                    step.output += line
                    if verbose:
                        print("    " + line, end="", file=sys.stderr)
                reaper.join()
                status = process.returncode
            step.status = "pass" if status == 0 else "fail"
        except OSError as error:
            step.status, step.detail = "fail", str(error)
        step.seconds = int(time.monotonic() - started)
        finish(step, verbose)


def run_checks(steps, host, verbose):
    """Runs the checks: the Python ones here beside the cargo ones on host, then the harnesses.

    The Python tests and the public-tree check only read files, and they took about two minutes of a warm run that
    waited for them before cargo started (114 of 213 s, 2026-11-03). Side by side, the run takes about as long as the
    longer of the two. The harnesses build with cargo, so they still come after it. With --verbose, every check's
    output is shown, and the checks run one after another so that it doesn't interleave.
    """
    here = [step for step in steps if step.where == "here" and step.status is None]
    beside = [step for step in here if step.name != "Parity"]
    after = [step for step in here if step.name == "Parity"]
    on_host = [step for step in steps if step.where == "host" and step.status is None]
    if verbose:
        run_script(beside + after, "local", verbose)
        run_script(on_host, host, verbose)
        return
    python = threading.Thread(target=run_script, args=(beside, "local", verbose))
    python.start()
    try:
        run_script(on_host, host, verbose)
    finally:
        python.join()
    run_script(after, "local", verbose)


def finish(step, verbose):
    if step.status == "pass" and step.summary:
        step.detail = step.summary(step.output)
    elif step.status == "fail":
        step.detail = (step.summary(step.output) if step.summary else "") or step.detail or "failed"
        if not verbose and step.output:
            print("".join(step.output.splitlines(keepends=True)[-40:]), end="", file=sys.stderr)
    took = f" ({duration(step.seconds)})" if step.seconds is not None else ""
    print(f"  {step.name}: {step.status}{took}", file=sys.stderr, flush=True)


MARK = {"pass": "✅", "fail": "❌", "skip": "➖", "list": "➖", "warn": "⚠️"}


def revision_state():
    """Snapshot before selection and after checks; ignored build output is excluded."""
    untracked = git("ls-files", "--others", "--exclude-standard", "-z").split("\0")[:-1]
    metadata = []
    for path in untracked:
        # Never open untracked content: symlinks can dangle or name directories,
        # and FIFOs/devices must not be read. Dirty starts are uncertified anyway.
        try:
            info = (ROOT / path).lstat()
            link = os.readlink(ROOT / path) if stat.S_ISLNK(info.st_mode) else None
            metadata.append((path, info.st_mode, info.st_size, info.st_mtime_ns, info.st_ctime_ns, link))
        except OSError:
            metadata.append((path, "unavailable"))
    return (git("rev-parse", "HEAD").strip(),
            git("status", "--porcelain=v1", "--untracked-files=all"),
            git("diff", "HEAD", "--binary") + repr(metadata))


def block(args, base, merge_base, changed, counts, steps, label, elapsed, revision, changed_during_run=False,
          test_scope=None):
    where = socket.gethostname().split(".")[0] if args.host == "local" else args.host
    head, status, _ = revision
    dirty = bool(status)
    flags = "".join(f" --{flag}" for flag in ("quick", "harnesses", "full") if getattr(args, flag, False)) + \
        (" --serial-python" if getattr(args, "serial_python", False) else "") + \
        ("" if args.host == "local" else f" --host {args.host}") + ("" if base == "origin/main" else f" --base {base}")
    added, removed = (sum(count[i] for count in counts.values()) for i in (0, 1))
    warnings = scope_warnings(changed)
    lines = [f"**pr_ready** (`tools/pr_ready.py{flags}`, commit `{head}`{' dirty' if dirty else ''}, "
             f"{'changed during run; checks do not certify the ending worktree, ' if changed_during_run else ''}"
             f"host `{where}`, against {base} at {merge_base[:9]}, "
             f"{duration(elapsed)})", "", "| Check | Result |", "| --- | --- |",
             f"| Scope | {'⚠️' if warnings else '✅'} {len(changed)} files, +{added} −{removed}"
             + "".join(f"; {warning}" for warning in warnings) + " |"]
    if test_scope:
        lines.append(f"| Test scope | {test_scope} |")
    for step in steps:
        took = f" ({duration(step.seconds)})" if step.seconds else ""
        detail = f" {step.detail}" if step.detail else ""
        lines.append(f"| {step.name} | {MARK[step.status]}{detail}{took} |")
    content = next((step for step in steps if step.name == "content root tests"), None)
    resource_override = os.environ.get("SUNRISE_TEST_RESOURCES")
    resource_roots = [Path(resource_override)] if resource_override is not None else [
        ROOT / ".local/sunrise-client/26.3", ROOT.parent.parent / ".local/sunrise-client/26.3"]
    if args.host == "local" and not any((root / "gameplay-facts.json").is_file() for root in resource_roots):
        data_tests = "data-backed tests not run: no prepared data here"
    elif content and content.status in {"pass", "fail"}:
        data_tests = f"data-backed tests: sunrise-client-lib mod_content::tests:: (--ignored): {content.detail or content.status}"
    else:
        data_tests = "data-backed tests not run: content root untouched"
    lines.append(f"| Data-backed cargo tests | {data_tests} |")
    lines.append(f"| Label | {label} |")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="origin/main", help="what the pull request merges into (default origin/main)")
    parser.add_argument("--host", default="local", choices=sorted(HOST_SETUP),
                        help="where builds, tests and harnesses run: local, or a fleet machine through ~/fleet/rbuild")
    parser.add_argument("--quick", action="store_true", help="list the affected harnesses instead of running them")
    parser.add_argument("--harnesses", action="store_true",
                        help="run the affected harnesses even when the branch changes no harness, oracle, probe or runner")
    parser.add_argument("--verbose", action="store_true", help="show every check's output")
    parser.add_argument("--serial-python", action="store_true",
                        help="run the Python tests in one process, as CI does, instead of one test file per worker")
    parser.add_argument("--full", action="store_true",
                        help="run the full workspace tests instead of only the touched crates and their dependents")
    parser.add_argument('--datafix', action='store_true', help='opt in to datafix parity downloads in a private SUNRISE_DATAFIX_ROOT')
    args = parser.parse_args()
    if args.host != "local" and not RBUILD.exists():
        parser.error(f"--host {args.host} needs {RBUILD}; without the fleet, run it here (no --host)")
    started = time.monotonic()
    revision = revision_state()
    changed = parity.changed_files(args.base)
    if changed is None:
        parser.error(f"no merge base with {args.base} (git fetch?)")
    merge_base = git("merge-base", "HEAD", args.base).strip()
    counts = line_counts(merge_base, changed)
    crates_of, libraries, dependencies = packages() if args.full or any(workspace_rust(p) for p in changed) \
        else ({}, set(), {})
    try:
        steps = plan(args, args.base, changed, crates_of, libraries, dependencies, merge_base=merge_base)
    except ValueError as error:
        sys.exit(f"pr_ready: {error}")
    print(f"pr_ready: {len(changed)} files changed since {args.base}; checks on {args.host}", file=sys.stderr, flush=True)
    touched, whole = select_crates(args, changed, crates_of)
    test_scope = format_test_scope(touched, dependencies, whole)
    if test_scope:
        print(f"pr_ready: test scope: {test_scope}", file=sys.stderr, flush=True)

    refuse_stale_prepared(args, steps)
    lock = steps[0]
    problem = lock_problem(changed)
    lock.status, lock.detail = ("fail", problem) if problem else ("pass", "unchanged" if not any(
        p.endswith("Cargo.lock") for p in changed) else "changes with a Cargo.toml")
    run_checks(steps, args.host, args.verbose)
    warning = old_rust(rust_version(), ci_rust()) if args.host == "local" else None
    if warning and any(step.name.endswith("clippy") and step.skip is None for step in steps):
        print(f"pr_ready: Rust {warning}", file=sys.stderr)
    mark_old_rust(steps, warning)

    label = suggested_label(changed, release_train.exporters())
    print(block(args, args.base, merge_base, sorted(changed), counts, steps, label,
                time.monotonic() - started, revision, revision_state() != revision, test_scope))
    return 1 if any(step.status == "fail" for step in steps) else 0


if __name__ == "__main__":
    sys.exit(main())
