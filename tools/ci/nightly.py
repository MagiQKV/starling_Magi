#!/usr/bin/env python3
"""The Nightly, the only build Sunrise ships (.github/workflows/nightly-build.yml, docs/release-flow.md "Nightly").

    nightly.py pick [--force]      which commit tonight's nightly builds: GitHub outputs and nightly-notes.md
    nightly.py pick --kind dev     builds NIGHTLY_BASE (default branch head), a commit of main or dev/<target> with
                                   the gate green, and publishes it as dev-<date>-<short>
    nightly.py rotate              renames the current `nightly` pre-release to nightly-<its date>, frees the tag
    nightly.py prune [--days 7]    deletes the nightly-<date> pre-releases and tags older than that, nothing else
    nightly.py prune-dev [--days 7] deletes dev-<date>-<short> pre-releases older than that, except the newest;
                                   never an sdk-<sha> SDK (Dev builds and Nightlies reference those)
    nightly.py prune-builds [--days 7]   deletes the nightly/build-<date>-<n> branches older than that, but the
                                   newest and any a published nightly points to (Ludovic, 2026-10-27)
    nightly.py keep-source <sha> <date>  tags the nightly's commit nightly-source/<date>-<short>, for good
    nightly.py sdk-archives        the assets the SDK's packing legs make (tools/prebuilt_game.py gather), one per line
    nightly.py sdk-assets          every asset a complete sdk-<sha> release holds: those, sdk.json and the signed sums
    nightly.py sdk-index <sha> <out>     writes sdk-<sha>'s sdk.json to <out>, checked against its SHA256SUMS
    nightly.py sdk-body <sdk.json> <out> [--previous-surface P --surface S]  writes the sdk-<sha> release body (each
                                   hook whose declared version changed, from the two surface.json files, then the
                                   change notes since the previous SDK) to <out>, as Markdown
    nightly.py sdk-previous <sha> <out>  prints the SDK published before <sha> on its history, and writes its
                                   surface.json to <out>, checked; prints nothing when there is none
    nightly.py stable-mod-api <sha> <tag> <notes>  checks the stable mod API step and appends changed mixin targets
    nightly.py verify-sums --tag T [--signature F] [--only N]... [--key K]... [--publishing] DIR
                                         checks a release folder's signed sums with OpenSSL and main's release keys

A nightly builds main plus the pull requests the trusted reviewers picked (the set: tools/ci/nightly_set.py), merged
in their order and pushed as nightly/build-<date>-<n>; with no set, main alone. Main is the commit the
`daily-green` tag points to (release_train.daily_green_commit; on Sunrise through release_train.channel_head, below),
or NIGHTLY_BASE when the caller gives that commit. It is published as the
`nightly` pre-release; the previous one stays a week as nightly-<date>.
On sunrise-org/sunrise only, the base is the commit `daily-green` points to (the newest daily run that passed every
leg, which also published its SDK: release_train.daily_green_commit), with a complete published `sdk-<sha>` release
of the current package format for that exact SHA, whose sdk.json the Nightly carries in its signed sums. An explicit base that is any other commit (unless NIGHTLY_EXCEPTION names the owner's one-time grant for it), or has no SDK, fails; PR picks are
disabled, and the final SHA is rechecked before pushing.
Its notes list what reached main since the previous nightly, then the picked pull requests. Runs from main's
checkout with `gh`; it reads and merges the branches with git and never runs anything from them.

Each nightly ships its exact source: sunrise-source.tar.gz (`git archive` of the commit, signed with the builds) on
the release, and the tag nightly-source/<date>-<short>, which no prune deletes. Native mods pin a nightly's commit
(docs/modding/src/how-to/native-mods.md), so that commit must stay downloadable after its release and build branch are gone.
"""
from __future__ import annotations

import argparse
import base64
import copy
import datetime as dt
import fnmatch
import hashlib
import io
import json
import os
import re
import subprocess
import string
import sys
import tarfile
import tempfile
import urllib.parse
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from tools import release_train as train
from tools.ci import nightly_set as ns

_MC = train.MC_VERSION
DATED = re.compile(rf"^nightly-(?:({_MC})-)?(\d{{4}}-\d{{2}}-\d{{2}})$", re.ASCII)
TITLE_DATE = re.compile(rf"Nightly (?:({_MC}) )?(\d{{4}}-\d{{2}}-\d{{2}})", re.ASCII)
SOURCE_TAG = "nightly-source/"
# Load from the trusted workflow checkout before pick() switches to a possibly older green tree.
SUNRISE_PLAYERS = Path(__file__).with_name("nightly-players.md").read_text().strip()


def _active_target(ref: str | None = None, *, commit: str | None = None) -> str:
    actual = train.version_id(commit)
    active_ref = os.environ.get("GITHUB_REF", "") if ref is None else ref
    parsed = train.parse_branch_ref(active_ref)
    if parsed is not None and parsed[0] != "main" and parsed[1] != actual:
        raise SystemExit(
            f"::error::refused: ref {active_ref!r} targets Minecraft {parsed[1]}, "
            f"but {train.VERSION_RS} declares {actual}"
        )
    return actual


@dataclass
class Ref:
    name: str
    sha: str
    date: dt.datetime  # committer date


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=REPOSITORY, check=True, capture_output=True, text=True).stdout.strip()


def gh(*args: str, check: bool = True) -> str:
    out = subprocess.run(["gh", *args], capture_output=True, text=True)
    if check and out.returncode != 0:
        sys.exit(f"gh {' '.join(args)}: {out.stderr.strip()}")
    return out.stdout.strip() if out.returncode == 0 else ""


def is_ancestor(a: str, b: str) -> bool:
    return subprocess.run(["git", "merge-base", "--is-ancestor", a, b], cwd=REPOSITORY).returncode == 0


def output(**values: str) -> None:
    with open(os.environ.get("GITHUB_OUTPUT", "/dev/stdout"), "a") as f:
        for k, v in values.items():
            f.write(f"{k}={v}\n")


PLAYERS = ("The launcher installs it by itself; your worlds stay as they are. A Nightly can include pull requests "
           "the Team picked before they are merged (below). Report bugs with the version the game shows "
           "(\"Nightly <date> · <commit>\").")


def source_tag(today: str, sha: str) -> str:
    """The permanent tag of a nightly's commit: neither `prune` (nightly-<date> only) nor `prune-builds` touches it."""
    return f"{SOURCE_TAG}{today}-{sha[:7]}"


def source_line(today: str, sha: str) -> str:
    return (f"Source: commit {sha}, kept for good as the tag `{source_tag(today, sha)}`; sunrise-source.tar.gz is "
            "its tree. Native mods built for this Nightly pin that commit.")


def notes(today: str, chosen: Ref, main: Ref, picked: list[dict], left_out: list[str], merged: list[dict],
          issues: list[str], *, target: str | None = None, versioned: bool | None = None) -> str:
    """A nightly's notes: what reached main since the previous nightly (New, Fixed, as a release's notes), then the
    reviewers' picks, the known issues and the thanks."""
    shown = [pr for pr in merged if pr["paths"] and "skip-release" not in pr["labels"]]
    new = [pr for pr in shown if "feature" in pr["labels"]]
    fixed = [pr for pr in shown if "feature" not in pr["labels"]]
    built = f"{main.name} ({main.sha[:7]})" + (f" with {len(picked)} pull requests merged in" if picked else "")
    headline = (f"Nightly {today} · {chosen.sha[:7]}" if target is None and versioned is None
                else train.build_title("nightly", today, chosen.sha, target=target, versioned=versioned))
    # The banner first: people who land on the Nightly ran its game zip for the launcher (a player, 2026-10-30).
    fork = train.REPO == "sunrise-org/sunrise"
    parts = [SUNRISE_PLAYERS if fork else train.PLAYERS,
             f"{headline}: {built}, built from `{chosen.name}` ({chosen.sha}).",
             source_line(today, chosen.sha)]
    if not fork:
        parts.append(PLAYERS)
    if not shown and not picked:
        parts.append("Nothing new for players on main since the previous Nightly.")
    if new:
        parts.append("### New\n" + "\n".join(map(train.bullet, new)))
    if fixed:
        parts.append("### Fixed\n" + "\n".join(map(train.bullet, fixed)))
    if picked:
        parts.append(f"### Not merged yet ({len(picked)})\n" + "\n".join(
            f"- {ns.plain(e['title'])} (#{e['number']}) by {e['author']}, at {e['head'][:7]}, picked by {e['asked_by']}"
            for e in picked))
    if left_out:
        parts.append(f"### Left out ({len(left_out)})\n" + "\n".join(f"- {ns.plain(why)}" for why in left_out))
    if issues:
        parts.append("### Known issues\n" + "\n".join(issues))
    contributors = sorted({pr["author"] for pr in shown if pr["author"] and pr["author"] != train.MAINTAINER})
    if contributors:
        parts.append("Thanks to " + ", ".join(f"@{name}" for name in contributors) + ".")
    parts.append(train.DISCLAIMER)
    return "\n\n".join(parts) + "\n"


def merged_since(previous: str | None, main: str) -> list[dict]:
    """The pull requests merged into main since the previous nightly (its commit holds the main it was built on)."""
    if not previous or subprocess.run(["git", "cat-file", "-e", f"{previous}^{{commit}}"], cwd=REPOSITORY).returncode != 0:
        return []
    return train.merged_between("game", previous, main)


def refresh(entries: list[dict], get, patterns: list[str]) -> tuple[list[dict], list[str]]:
    """The scheduled nightly's set: each pull request still at the head it was picked at (a push after the pick
    waits for someone to pick it again); merged, closed and refused ones are out."""
    kept, left_out = [], []
    for e in entries:
        pr = get(e["number"])
        if pr is not None and pr.state == "merged":
            left_out.append(f"#{e['number']} {e['title']}: merged, so it's in main")
        elif why := ns.check(pr, e["number"], patterns):
            left_out.append(f"{why}: left out")
        else:
            kept.append(e)
    return kept, left_out


def requested(spec: str, get) -> list[dict]:
    """A dry run's set from its input: `2640@<head> 2642@<head>`."""
    prs = []
    for word in spec.split():
        number, _, head = word.partition("@")
        pr = get(int(number))
        prs.append({"number": int(number), "head": head or (pr.head if pr else ""), "title": pr.title if pr else "?",
                    "author": pr.author if pr else "?", "asked_by": "dry run"})
    return prs


def stop(repo: str, issue: str, text: str) -> None:
    """Says why the build stopped, where it was asked for, and fails the job."""
    print(text)
    if issue and repo:
        ns.answer(repo, issue, text)
    sys.exit(1)


def _builds_today_for_cap(today: str, actual: str, versioned: bool) -> tuple[list[str], int]:
    """Active-namespace build branches for `next_build` and combined daily count for `MAX_BUILDS_PER_DAY`."""
    done = ns.builds_today(today, target=actual) if versioned else ns.builds_today(today)
    if actual != train.LEGACY_GAME_LINE:
        return done, len(done)
    other_prefix = ns.BUILD_PREFIX if versioned else f"{ns.BUILD_PREFIX}{actual}-"
    other_raw = git("ls-remote", "origin", f"refs/heads/{other_prefix}{today}-*")
    other = [line.split("refs/heads/", 1)[1] for line in other_raw.splitlines() if "refs/heads/" in line]
    return done, len(set(done) | set(other))


def build_set(main: Ref, prs: list[dict], left_out: list[str], today: str, force: bool, dry_run: bool,
              *, target: str | None = None, branch: str | None = None) -> None:
    """main + the set, merged with git only (nightly_set.assemble), pushed as nightly/build-[<mc>-]<date>-<n>."""
    repo, issue = os.environ.get("GITHUB_REPOSITORY", ""), os.environ.get("NIGHTLY_ISSUE", "")
    token, event = os.environ.get("GH_TOKEN", ""), os.environ.get("GITHUB_EVENT_NAME", "")
    actual = _active_target() if target is None else train._resolve_target(target)
    versioned = train.use_versioned_tags(actual)
    rolling_tag = train.channel_tag("nightly", actual, versioned=versioned)
    active_branch = branch or main.name
    patterns = ns.guarded_patterns(Path(ns.CODEOWNERS).read_text() if Path(ns.CODEOWNERS).exists() else "")
    gone = set(ns.fetch_heads([(e["number"], e["head"]) for e in prs]))
    kept = []
    for e in prs:
        if e["number"] in gone:
            left_out.append(f"#{e['number']} {e['title']}: its head {e['head'][:7]} is gone; ask for it again")
        elif bad := [f for f in ns.changed_files(main.sha, e["head"]) if ns.guarded(f, patterns)]:
            left_out.append(f"#{e['number']} {e['title']}: changes `{bad[0]}`, which only Ludovic merges")
        else:
            kept.append(e)
    try:
        sha = ns.assemble(main.sha, [(e["number"], e["head"]) for e in kept])
    except ns.Conflict as c:
        state, _, _ = ns.load_state()
        asked_in = issue or next((x["issue"] for x in reversed(state.get("log", [])) if x.get("issue")), "")
        stop(repo, asked_in, f"the build stopped: {c.text()}")
    if repo == "sunrise-org/sunrise" and sha != main.sha:
        stop(repo, issue, f"the build stopped: final source {sha} is not the gate-checked main commit.")
    previous = git("ls-remote", "--tags", "origin", f"refs/tags/{rolling_tag}").split("\t")[0] or None
    build = force or previous != sha
    # A game build is never published without its SDK, published first on the same commit (owner, 2026-11-17).
    sdk = repo != "sunrise-org/sunrise" or sdk_ready(sha)
    if build and not sdk:
        if not dry_run:
            stop(repo, issue, f"the build stopped: {sha} has no complete published sdk-{sha}; a Nightly is published "
                              "only after its SDK, on the same commit.")
        print(f"::warning::{sha} has no published SDK: a real Nightly of it would stop here; this dry run carries no "
              "sdk.json")
    name = "(unchanged)"
    if build:
        if dry_run:
            run, attempt = os.environ.get("GITHUB_RUN_ID", ""), os.environ.get("GITHUB_RUN_ATTEMPT", "")
            if not re.fullmatch(r"[0-9]+", run) or not re.fullmatch(r"[0-9]+", attempt):
                stop(repo, "", "a dry run requires its workflow run and attempt identity")
            # Temporary checkout transport, never a real build or saved selection.
            # The workflow cleans this isolated ref even if pick fails after pushing it.
            name = f"nightly/dry-run-{run}-{attempt}"
        else:
            done, built_today = _builds_today_for_cap(today, actual, versioned)
            if built_today >= ns.MAX_BUILDS_PER_DAY and event != "schedule" and os.environ.get("NIGHTLY_URGENT") != "true":
                stop(repo, issue, f"{built_today} Nightly builds today already, the most a day takes: the next scheduled "
                                  "one (20:17 UTC) builds the set.")
            name = ns.next_build(today, done, target=actual) if versioned else ns.next_build(today, done)
        if not ns.push(sha, name, token):
            stop(repo, issue, f"could not push {name}")
        record = {"ref": name, "sha": sha, "main": main.sha, "target": actual, "tag": rolling_tag,
                  "at": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"), "event": event,
                  "dry_run": dry_run, "run": os.environ.get("GITHUB_RUN_ID", ""),
                  "prs": [{k: e[k] for k in ("number", "head", "title", "author", "asked_by")} for e in kept],
                  "left_out": left_out}
        if not dry_run:
            ns.update_state(lambda st, builds: (st, builds + json.dumps(record) + "\n", f"build {name}"), token)
    chosen = Ref(name, sha, dt.datetime.now(dt.timezone.utc))
    if force and previous == sha:
        # A forced rebuild of the published Nightly's commit (the macOS legs it lacked, 2026-11-17) replaces that
        # Nightly, so its notes list what the replaced one did: since the newest Nightly kept on an older commit.
        older = [c for c in remote_refs(f"refs/tags/{SOURCE_TAG}*").values() if c != sha and is_ancestor(c, sha)]
        previous = max(older, key=lambda c: int(git("rev-list", "--count", c)), default=None)
    with open("nightly-notes.md", "w") as f:
        f.write(notes(today, chosen, main, kept, left_out, merged_since(previous, main.sha), train.known_issues(),
                      target=actual, versioned=versioned))
    build_id = train.build_tag("nightly", today, sha, target=actual, versioned=versioned)
    title = train.build_title("nightly", today, sha, target=actual, versioned=versioned)
    version_label = train.build_version_label("nightly", today, target=actual, versioned=versioned)
    nightly_label = train.build_nightly_label(today, sha, target=actual, versioned=versioned)
    output(build=str(build).lower(), sha=sha, short=sha[:7], source=name, date=today, version=version_label,
           nightly=nightly_label, source_tag=source_tag(today, sha), sdk=str(sdk).lower(), tag=rolling_tag,
           sign_for=rolling_tag, also_for=build_id, title=title, target=actual, branch=active_branch)
    print(f"{'build' if build else 'skip (unchanged since the last nightly)'}: {name} {sha}, main {main.sha[:7]}"
          + "".join(f" + #{e['number']}" for e in kept))


def package_format() -> int:
    """The prebuilt package's layout number, from its one place; anything but a number fails."""
    return int((Path(__file__).resolve().parents[2] / "crates/sunrise-mod-package/src/sdk/package-format").read_text().rstrip())


# The SDK's packing legs (prebuilt-game-build.yml's matrix): each target, and the Linux server's side.
SDK_LEGS = (("x86_64-unknown-linux-gnu", ""), ("x86_64-unknown-linux-gnu", "-server"),
            ("x86_64-pc-windows-gnu", ""), ("aarch64-apple-darwin", ""))
SDK_CORE_LEGS = tuple(leg for leg in SDK_LEGS if leg[0] != "aarch64-apple-darwin")
SDK_BUILD_DATA = "build-data.tar.xz"
SDK_SURFACE = "surface.json"
# Every asset sdk-publish requires: each leg's slices, each client target's tool, the gathered data and the API source.
SDK_ARCHIVES = (tuple(f"{kind}-{target}{side}.tar.xz" for target, side in SDK_LEGS
                      for kind in ("runtime", "api", "engine"))
                + tuple(f"tool-{target}.tar.xz" for target, side in SDK_LEGS if not side)
                + ("api-source.tar.xz", SDK_BUILD_DATA, SDK_SURFACE))
SDK_CORE_ARCHIVES = (tuple(f"{kind}-{target}{side}.tar.xz" for target, side in SDK_CORE_LEGS
                           for kind in ("runtime", "api", "engine"))
                     + tuple(f"tool-{target}.tar.xz" for target, side in SDK_CORE_LEGS if not side)
                     + ("api-source.tar.xz", SDK_BUILD_DATA, SDK_SURFACE))
SDK_MACOS_ARCHIVES = tuple(name for name in SDK_ARCHIVES if name not in SDK_CORE_ARCHIVES)
# Beside them in the release: the index and the signed sums (`sunrise_mod_package::sdk::BESIDE_ASSETS`).
SDK_INDEX = "sdk.json"
SDK_ASSETS = SDK_ARCHIVES + (SDK_INDEX, "SHA256SUMS", "SHA256SUMS.sig")
SDK_CORE_ASSETS = SDK_CORE_ARCHIVES + (SDK_INDEX, "SHA256SUMS", "SHA256SUMS.sig")
ATTACH_RECOVERY_ASSET = "sunrise-attach-recovery.json"
RECOVERY_ASSET = ATTACH_RECOVERY_ASSET
RECOVERY_META_FILES = frozenset({SDK_INDEX, "SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.v2.sig"})


def has_recovery_asset(assets) -> bool:
    """Whether a release's asset list includes the active attach recovery bundle."""
    if not isinstance(assets, (list, tuple, set)):
        return False
    for asset in assets:
        name = asset.get("name") if isinstance(asset, dict) else asset
        if name == RECOVERY_ASSET:
            return True
    return False


def _refuse_recovery_wal(label: str) -> None:
    raise SystemExit(
        f"::error::refused: {label} carries active recovery bundle {RECOVERY_ASSET}; "
        "finish or resume macOS attach recovery before modifying or replacing it"
    )


def require_no_recovery_wal(tag: str = "", *, release_id: int | None = None, repo: str | None = None) -> None:
    """Fail closed if the live GitHub release (public or draft) carries `sunrise-attach-recovery.json`."""
    if release_id is None and not tag:
        raise SystemExit("::error::refused: check-no-recovery requires a release tag or --id")
    target_repo = repo or os.environ.get("GITHUB_REPOSITORY") or "sunrise-org/sunrise"
    if release_id is not None:
        if type(release_id) is not int or release_id <= 0:
            raise SystemExit(f"::error::release_id must be a positive integer, got {release_id!r}")
        endpoint = f"repos/{target_repo}/releases/{release_id}"
        label = f"release {release_id} ({tag})" if tag else f"release {release_id}"
        try:
            raw = gh("api", endpoint)
        except SystemExit as err:
            msg = str(err)
            if "404" in msg or "Not Found" in msg:
                return
            raise SystemExit(f"::error::refused: could not inspect {label} for recovery state: {msg}")
        if not raw:
            return
        try:
            data = json.loads(raw)
        except ValueError as err:
            raise SystemExit(f"::error::refused: invalid JSON inspecting {label}: {err}")
        if not isinstance(data, dict):
            raise SystemExit(f"::error::refused: unexpected response inspecting {label}")
        if has_recovery_asset(data.get("assets", [])):
            _refuse_recovery_wal(label)
        return
    label = tag
    endpoint = f"repos/{target_repo}/releases/tags/{urllib.parse.quote(tag, safe='')}"
    raw = ""
    not_found = False
    try:
        raw = gh("api", endpoint)
    except SystemExit as err:
        msg = str(err)
        if "404" in msg or "Not Found" in msg:
            not_found = True
        else:
            raise SystemExit(f"::error::refused: could not inspect {label} for recovery state: {msg}")
    if raw:
        try:
            data = json.loads(raw)
        except ValueError as err:
            raise SystemExit(f"::error::refused: invalid JSON inspecting {label}: {err}")
        if not isinstance(data, dict):
            raise SystemExit(f"::error::refused: unexpected response inspecting {label}")
        if has_recovery_asset(data.get("assets", [])):
            _refuse_recovery_wal(label)
        return
    if not not_found and not raw:
        # Empty response (e.g. mocked absent release) still checks paginated drafts below if available.
        pass
    try:
        listed = gh("api", "--paginate", f"repos/{target_repo}/releases?per_page=100")
    except SystemExit as err:
        msg = str(err)
        if "404" in msg or "Not Found" in msg:
            return
        raise SystemExit(f"::error::refused: could not inspect draft releases for {label}: {msg}")
    if not listed:
        return
    try:
        pages = train.json_pages(listed)
    except ValueError as err:
        raise SystemExit(f"::error::refused: invalid JSON listing releases for {label}: {err}")
    for page in pages:
        if not isinstance(page, list):
            continue
        for rel in page:
            if isinstance(rel, dict) and rel.get("tag_name") == tag and has_recovery_asset(rel.get("assets", [])):
                _refuse_recovery_wal(label)


def decouple_macos(allow_without_macos: bool | None = None) -> bool:
    if allow_without_macos is not None:
        return allow_without_macos
    return os.environ.get("SUNRISE_DECOUPLE_MACOS", "").strip().lower() == "on"


def break_glass_present() -> bool:
    return "BREAK_GLASS" in os.environ


def published_releases(drafts: bool = False):
    """The releases, drafts only with `drafts` (a Dev build's, before promote-dev.yml makes it public; the token must
    be able to write to see them)."""
    pages = train.gh_json("api", "--paginate", "repos/sunrise-org/sunrise/releases?per_page=100")
    return (release for page in pages for release in page if drafts or not release["draft"])


def ready_sdk_shas(drafts: bool = False, allow_without_macos: bool | None = None) -> set[str]:
    """Snapshot of the complete published `sdk-<sha>` releases (and drafts, with `drafts`); API failures fail closed."""
    required = set(SDK_CORE_ASSETS if decouple_macos(allow_without_macos) else SDK_ASSETS)
    return {release["tag_name"].removeprefix("sdk-")
            for release in published_releases(drafts) if re.fullmatch(r"sdk-[0-9a-f]{40}", release["tag_name"])
            and not has_recovery_asset(release.get("assets", []))
            and required <= {asset["name"] for asset in release["assets"]}}


def sdk_ready(sha: str, drafts: bool = False, allow_without_macos: bool | None = None) -> bool:
    """A fresh check, never cached across selection and publication."""
    return sha in ready_sdk_shas(drafts, allow_without_macos=allow_without_macos)


REPOSITORY = Path(__file__).resolve().parents[2]
# What a cargo build or a built tool never inherits from the job: its tokens and the files that change later steps
# (a build script or proc macro runs whatever its crate says), another target folder, or a wrapper that would run in
# place of the compiler.
INHERITED_BUILD = ("GH_TOKEN", "GITHUB_TOKEN", "ACTIONS_RUNTIME_TOKEN", "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
                   "ACTIONS_ID_TOKEN_REQUEST_URL", "GITHUB_ENV", "GITHUB_PATH", "GITHUB_OUTPUT", "GITHUB_STATE",
                   "GITHUB_STEP_SUMMARY", "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "RUSTC_WRAPPER",
                   "RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")


def isolated_env() -> dict[str, str]:
    return {name: value for name, value in os.environ.items() if name not in INHERITED_BUILD}


# The release keys launchers trust, read from main, never from the checkout a release builds: a candidate's own copy
# could list a key of its own.
KEYS_FILE = "crates/sunrise-release-sign/release-keys.txt"
# An Ed25519 public key's DER: this SubjectPublicKeyInfo header, then its 32 bytes.
ED25519_SPKI = bytes.fromhex("302a300506032b6570032100")
# What Rust's `str::trim` strips (Unicode White_Space), which the native verifier uses. Python's own strip() takes
# U+001C to U+001F too.
RUST_WHITESPACE = "\t\n\v\f\r \x85\xa0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a" \
                  "\u2028\u2029\u202f\u205f\u3000"


def text_lines(text: str) -> list[str]:
    """`text`'s lines as Rust's `str::lines` splits them: at LF or CRLF, never at a bare CR."""
    return text.replace("\r\n", "\n").split("\n")


def canonical_base64(text: str) -> bytes | None:
    """The bytes of `text` when it is base64 as the native verifier's strict decoder takes it (padded, no stray
    characters, no unused bits set), else None."""
    try:
        decoded = base64.b64decode(text, validate=True)
    except ValueError:
        return None
    return decoded if base64.b64encode(decoded).decode() == text else None


def release_keys() -> list[str]:
    """main's release-keys.txt (one base64 key per line, `#` comments): sunrise-org/sunrise's keys, none elsewhere.
    Read as the native verifier reads it: a line that is no 32-byte key makes it trust none, so that refuses here."""
    if os.environ.get("GITHUB_REPOSITORY", "sunrise-org/sunrise") != "sunrise-org/sunrise":
        return []
    subprocess.run(["git", "fetch", "--quiet", "--no-tags", "origin", "+refs/heads/main:refs/remotes/origin/main"],
                   cwd=REPOSITORY, check=True)
    data = subprocess.run(["git", "show", f"refs/remotes/origin/main:{KEYS_FILE}"], cwd=REPOSITORY, check=True,
                          capture_output=True).stdout
    try:
        text = data.decode()
    except UnicodeDecodeError:
        raise SystemExit(f"::error::main's {KEYS_FILE} is not UTF-8 text: launchers would trust no key")
    keys = [line.strip(RUST_WHITESPACE) for line in text_lines(text)]
    keys = [key for key in keys if key and not key.startswith("#")]
    for key in keys:
        if len(canonical_base64(key) or b"") != 32:
            raise SystemExit(f"::error::main's {KEYS_FILE} line {key!r} is no Ed25519 public key: launchers would "
                             "trust no key")
    return keys


def sums_rows(tag: str, sums: bytes) -> list[tuple[str, str]]:
    """The `(file, sha256)` rows of a SHA256SUMS, read as sunrise-release-sign's parse_sums reads them: UTF-8 text,
    blank lines skipped, each line `<64 hex digits> <file>` with one ` ` or `*` before the file stripped. A file is a
    name in the release's folder: one with a `/` or `\\`, or `.` or `..`, refuses."""
    try:
        text = sums.decode()
    except UnicodeDecodeError:
        raise SystemExit(f"::error::{tag}'s SHA256SUMS is not UTF-8 text")
    rows = []
    for line in text_lines(text):
        if not line.strip(RUST_WHITESPACE):
            continue
        digest, space, name = line.partition(" ")
        name = name[1:] if name[:1] in (" ", "*") else name
        if (not space or len(digest) != 64 or not all(c in string.hexdigits for c in digest) or not name
                or "/" in name or "\\" in name or name in (".", "..")):
            raise SystemExit(f"::error::{tag}'s SHA256SUMS row {line!r} is not `<sha256>  <file>`")
        rows.append((name, digest.lower()))
    return rows


def verify_sums(folder: Path, tag: str, only=(), signature: str = "SHA256SUMS.sig", keys=None,
                publishing: bool = False) -> None:
    """Checks a release folder as launchers do (sunrise-release-sign's `verify`): this script, from the workflow's
    checkout, with the runner's OpenSSL, compiling and running nothing of the release: a key of `keys` (main's release-keys.txt by default) signed SHA256SUMS for `tag` (the
    message `horizon release <tag>` and a newline, then SHA256SUMS), and each file of `only` (every file SHA256SUMS
    lists when empty) is listed and matches. `publishing`: while no key is listed, a release of sunrise-org/sunrise
    (no other repository) goes out with a warning, signed or not, as before any key existed. The signature file holds one base64 signature per line, and one line that
    verifies is enough, as for the native verifier: a line that is no canonical base64 is skipped. A repeated name
    is checked against each of its rows. Reports on stderr (stdout is its callers' result), and exits naming what
    failed."""
    keys = release_keys() if keys is None else list(keys)
    if "/" in signature or "\\" in signature or signature in ("", ".", ".."):
        raise SystemExit(f"::error::--signature names a file of the folder, not {signature!r}")
    sums = (folder / "SHA256SUMS").read_bytes()
    rows = sums_rows(tag, sums)
    if not only and not rows:
        raise SystemExit(f"::error::{tag}'s SHA256SUMS lists no file")
    # Before any key exists, only Sunrise's own releases may go out unchecked, as with the native verifier.
    unkeyed = publishing and not keys and os.environ.get("GITHUB_REPOSITORY", "sunrise-org/sunrise") == "sunrise-org/sunrise"
    try:
        lines = text_lines((folder / signature).read_bytes().decode())
    except (OSError, UnicodeDecodeError):
        lines = None
    if lines is None:
        if unkeyed:
            print(f"::warning::{tag}: published with SHA256SUMS but unsigned: release-keys.txt lists no key yet",
                  file=sys.stderr)
        else:
            raise SystemExit(f"::error::{tag} has no {signature}: launchers would refuse it")
    elif not keys:
        if not unkeyed:
            raise SystemExit(f"::error::{tag}: no key to check the signature with")
        print(f"::warning::{tag}: signed, but release-keys.txt lists no key yet, so launchers can't check it",
              file=sys.stderr)
    else:
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            message = work / "message"
            message.write_bytes(f"horizon release {tag}\n".encode() + sums)
            signed = False
            for line in lines:
                decoded = canonical_base64(line.strip(RUST_WHITESPACE))
                if decoded is None or len(decoded) != 64:
                    continue
                (work / "signature").write_bytes(decoded)
                for key in keys:
                    (work / "key.der").write_bytes(ED25519_SPKI + base64.b64decode(key))
                    checked = subprocess.run(
                        ["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", str(work / "key.der"), "-keyform",
                         "DER", "-rawin", "-in", str(message), "-sigfile", str(work / "signature")],
                        cwd=work, env=isolated_env(), capture_output=True)
                    signed = signed or checked.returncode == 0
            if not signed:
                raise SystemExit(f"::error::{tag}: SHA256SUMS isn't signed for `horizon release {tag}` by a release key")
    for name in only:
        if name not in {listed for listed, _ in rows}:
            raise SystemExit(f"::error::{name} is not in {tag}'s SHA256SUMS")
    checked = [(name, digest) for name, digest in rows if not only or name in only]
    for name, digest in checked:
        with (folder / name).open("rb") as file:
            if hashlib.file_digest(file, "sha256").hexdigest() != digest:
                raise SystemExit(f"::error::{tag}'s {name} does not match its SHA256SUMS")
    print(f"{tag}: {len(checked)} files match SHA256SUMS", file=sys.stderr)


def release_assets(tag: str, *names: str) -> dict[str, bytes]:
    """Assets of the release `tag`, once their bytes match its SHA256SUMS and its signature verifies for that tag."""
    with tempfile.TemporaryDirectory() as directory:
        folder = Path(directory)
        gh("release", "download", tag, "--repo", "sunrise-org/sunrise", "--dir", directory,
           *(argument for name in (*names, "SHA256SUMS", "SHA256SUMS.sig") for argument in ("--pattern", name)))
        verify_sums(folder, tag, names)
        return {name: (folder / name).read_bytes() for name in names}


def released_assets(sha: str, *names: str) -> dict[str, bytes]:
    """Assets of sdk-<sha>, once their bytes match its SHA256SUMS and its signature verifies for that tag."""
    return release_assets(f"sdk-{sha}", *names)


def released(sha: str, name: str, *, check_recovery: bool = False) -> bytes:
    if check_recovery:
        require_no_recovery_wal(f"sdk-{sha}")
    return released_assets(sha, name)[name]


def checked_index(sha: str, index: bytes, allow_without_macos: bool | None = None) -> dict:
    """sdk-<sha>'s sdk.json, once it names this build, this package format and every asset the release must hold;
    anything else stops the Nightly, naming why."""
    try:
        document = json.loads(index)
        commit, layout, assets = document["build"]["commit"], document["package_format"], set(document["assets"])
    except (ValueError, KeyError, TypeError) as error:
        raise SystemExit(f"sdk-{sha}'s {SDK_INDEX} is not an SDK index: {error}")
    if commit != sha:
        raise SystemExit(f"sdk-{sha}'s {SDK_INDEX} is for build {commit}")
    if layout != package_format():
        raise SystemExit(f"sdk-{sha}'s {SDK_INDEX} has package format {layout}, not this source's {package_format()}")
    required = SDK_CORE_ARCHIVES if decouple_macos(allow_without_macos) else SDK_ARCHIVES
    missing = sorted(set(required) - assets)
    if missing:
        raise SystemExit(f"sdk-{sha}'s {SDK_INDEX} does not list {', '.join(missing)}")
    return document


def _safe_asset_name(name: object) -> str:
    if (not isinstance(name, str) or not name or "/" in name or "\\" in name
            or "\x00" in name or name in (".", "..") or ".." in name):
        raise SystemExit(f"::error::unsafe release asset name: {name!r}")
    return name


def _download_asset(repo: str, asset_id: int, dest: Path) -> None:
    if type(asset_id) is not int or asset_id <= 0:
        raise SystemExit(f"::error::invalid asset id: {asset_id!r}")
    try:
        with dest.open("wb") as out_file:
            done = subprocess.run(
                ["gh", "api", "-H", "Accept: application/octet-stream",
                 f"repos/{repo}/releases/assets/{asset_id}"],
                stdout=out_file, stderr=subprocess.PIPE,
            )
    except OSError:
        dest.unlink(missing_ok=True)
        raise
    if done.returncode != 0:
        dest.unlink(missing_ok=True)
        err = (done.stderr or b"").decode(errors="replace").strip()
        raise SystemExit(f"::error::gh api download asset {asset_id} failed: {err}")


def _download_asset_bytes(repo: str, asset_id: int) -> bytes:
    if type(asset_id) is not int or asset_id <= 0:
        raise SystemExit(f"::error::invalid asset id: {asset_id!r}")
    with tempfile.TemporaryDirectory() as directory:
        dest = Path(directory) / "asset"
        _download_asset(repo, asset_id, dest)
        return dest.read_bytes()


def _upload_priority(path: Path) -> tuple[int, str]:
    name = path.name
    if name in ("SHA256SUMS.sig", "SHA256SUMS.v2.sig") or (name.startswith("SHA256SUMS.") and name.endswith(".sig")):
        return (3, name)
    if name == "SHA256SUMS":
        return (2, name)
    if name == SDK_INDEX:
        return (1, name)
    return (0, name)


def _upload_url(repo: str, release_id: int, name: str, label: str | None = None) -> str:
    url = (f"https://uploads.github.com/repos/{repo}/releases/{release_id}/assets"
           f"?name={urllib.parse.quote(name, safe='')}")
    if label:
        url += f"&label={urllib.parse.quote(label, safe='')}"
    return url


def _upload_asset(url: str, file: Path, token: str) -> dict | None:
    if not token or "\n" in token or "\r" in token:
        raise SystemExit("::error::invalid GitHub token for release asset upload")
    escaped = token.replace("\\", "\\\\").replace('"', '\\"')
    config = f'header = "Authorization: Bearer {escaped}"\n'.encode()
    done = subprocess.run(
        [
            "curl", "-fsS", "-K", "-", "-X", "POST",
            "-H", "Accept: application/vnd.github+json",
            "-H", "Content-Type: application/octet-stream",
            "--data-binary", f"@{file}",
            url,
        ],
        input=config, capture_output=True,
    )
    if done.returncode != 0:
        err = (done.stderr or b"").decode(errors="replace").strip()
        raise SystemExit(f"::error::upload failed for {file.name}: {err}")
    raw = (done.stdout or b"").strip()
    if not raw:
        return None
    try:
        parsed = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return None
    return parsed if isinstance(parsed, dict) else None


def release_by_id(release_id: int, repo: str = "sunrise-org/sunrise") -> dict:
    """Fetch a release record pinned by numeric release ID."""
    if type(release_id) is not int or release_id <= 0:
        raise SystemExit(f"::error::release_id must be a positive integer, got {release_id!r}")
    data = json.loads(gh("api", f"repos/{repo}/releases/{release_id}"))
    if not isinstance(data, dict):
        raise SystemExit(f"::error::release {release_id} response is not a JSON object")
    return data


def download_release_by_id(release_id: int, dest: Path, patterns: tuple[str, ...] = (),
                           expect_tag: str | None = None, repo: str = "sunrise-org/sunrise") -> dict:
    """Download assets from the exact release `release_id`, refusing if its tag moved or an asset name is unsafe."""
    release = release_by_id(release_id, repo)
    if expect_tag is not None and release.get("tag_name") != expect_tag:
        raise SystemExit(
            f"::error::release {release_id} now has tag {release.get('tag_name')!r}, expected {expect_tag!r}"
        )
    dest.mkdir(parents=True, exist_ok=True)
    for asset in release.get("assets", []):
        if not isinstance(asset, dict):
            raise SystemExit(f"::error::release {release_id} has malformed asset entry")
        name = _safe_asset_name(asset.get("name"))
        if patterns and not any(fnmatch.fnmatchcase(name, pattern) for pattern in patterns):
            continue
        _download_asset(repo, asset.get("id"), dest / name)
    return release


def _parse_recovery_bundle(raw: bytes, release_id: int, tag: str, *, require_v2_sig: bool = False,
                           require_sdk_index: bool = True) -> dict[str, bytes]:
    """Validate and decode a `sunrise-attach-recovery.json` payload."""
    try:
        doc = json.loads(raw)
    except (ValueError, UnicodeDecodeError) as error:
        raise SystemExit(f"::error::invalid recovery bundle {ATTACH_RECOVERY_ASSET}: {error}")
    if not isinstance(doc, dict):
        raise SystemExit(f"::error::invalid recovery bundle {ATTACH_RECOVERY_ASSET}: expected JSON object")
    if type(doc.get("version")) is not int or doc.get("version") != 1:
        raise SystemExit(f"::error::unsupported recovery bundle version: {doc.get('version')!r}")
    if type(doc.get("release_id")) is not int or doc.get("release_id") != release_id:
        raise SystemExit(
            f"::error::recovery bundle release_id {doc.get('release_id')!r} does not match {release_id!r}"
        )
    if doc.get("tag") != tag:
        raise SystemExit(f"::error::recovery bundle tag {doc.get('tag')!r} does not match {tag!r}")
    files_map = doc.get("files")
    if not isinstance(files_map, dict) or not files_map:
        raise SystemExit("::error::recovery bundle files must be a non-empty JSON object")
    unexpected = sorted(set(files_map) - RECOVERY_META_FILES)
    if unexpected:
        raise SystemExit(f"::error::recovery bundle contains disallowed files: {', '.join(unexpected)}")
    required = (
        {"SHA256SUMS", "SHA256SUMS.sig"}
        | ({SDK_INDEX} if require_sdk_index else set())
        | ({"SHA256SUMS.v2.sig"} if require_v2_sig else set())
    )
    missing = sorted(required - set(files_map))
    if missing:
        raise SystemExit(f"::error::recovery bundle missing required files: {', '.join(missing)}")
    decoded: dict[str, bytes] = {}
    for name, encoded in files_map.items():
        if not isinstance(encoded, str):
            raise SystemExit(f"::error::recovery bundle entry {name} must be base64 text")
        try:
            data = base64.b64decode(encoded, validate=True)
        except ValueError as error:
            raise SystemExit(f"::error::recovery bundle entry {name} is not valid base64: {error}")
        if not data:
            raise SystemExit(f"::error::recovery bundle entry {name} must not be empty")
        decoded[name] = data
    return decoded


def upload_release_by_id(release_id: int, files: list[Path], expect_tag: str | None = None,
                         check_paused: bool = True, labels: dict[str, str] | None = None,
                         recovery_bundle: bool = True, resume_recovery: bool = False,
                         repo: str = "sunrise-org/sunrise") -> None:
    """Upload assets to `release_id` in deterministic order with WAL recovery metadata and preserved labels."""
    if not files and not resume_recovery:
        raise SystemExit("::error::upload-release-by-id requires at least one file unless --resume-recovery is set")
    if resume_recovery and not recovery_bundle:
        raise SystemExit("::error::--resume-recovery cannot be combined with --no-recovery")
    ordered = sorted((Path(file) for file in files), key=_upload_priority)
    seen_names: set[str] = set()
    for file in ordered:
        name = _safe_asset_name(file.name)
        if name == ATTACH_RECOVERY_ASSET:
            raise SystemExit(f"::error::reserved recovery asset cannot be uploaded directly: {name}")
        if name in seen_names:
            raise SystemExit(f"::error::duplicate upload asset name: {name}")
        seen_names.add(name)
        if not file.is_file():
            raise SystemExit(f"::error::missing file to upload: {file}")
    binary_files = [file for file in ordered if file.name not in RECOVERY_META_FILES]
    meta_files = [file for file in ordered if file.name in RECOVERY_META_FILES]
    if resume_recovery and binary_files:
        raise SystemExit("::error::--resume-recovery only uploads metadata files; already-verified binaries stay untouched")
    release = release_by_id(release_id, repo)
    if expect_tag is not None and release.get("tag_name") != expect_tag:
        raise SystemExit(
            f"::error::release {release_id} moved to tag {release.get('tag_name')!r}, expected {expect_tag!r}"
        )
    pinned_tag = expect_tag if expect_tag is not None else release.get("tag_name")
    if not isinstance(pinned_tag, str) or not pinned_tag:
        raise SystemExit(f"::error::release {release_id} has invalid tag_name {release.get('tag_name')!r}")
    if check_paused and not release.get("draft") and os.environ.get("RELEASES_PAUSED") == "1":
        raise SystemExit(
            f"::error::refused: RELEASES_PAUSED=1 — cannot modify public release {release_id} "
            f"({release.get('tag_name')})"
        )
    token = os.environ.get("GH_TOKEN") or os.environ.get("GITHUB_TOKEN") or ""
    if not token:
        raise SystemExit("::error::GH_TOKEN or GITHUB_TOKEN is required to upload release assets")
    release_assets_list = release.get("assets", [])
    existing_assets_by_name = {
        asset["name"]: asset for asset in release_assets_list
        if isinstance(asset, dict) and isinstance(asset.get("name"), str) and "id" in asset
    }
    existing_by_name = {name: asset["id"] for name, asset in existing_assets_by_name.items()}
    existing_labels = {
        name: asset["label"] for name, asset in existing_assets_by_name.items()
        if isinstance(asset.get("label"), str) and asset["label"]
    }
    has_existing_recovery = has_recovery_asset(release_assets_list)
    old_recovery_id = existing_by_name.get(ATTACH_RECOVERY_ASSET)
    if not resume_recovery and (has_existing_recovery or old_recovery_id is not None):
        raise SystemExit(
            f"::error::release {release_id} already has {ATTACH_RECOVERY_ASSET}; "
            "resume from the authenticated recovery bundle instead of overwriting it"
        )
    bundle_meta: dict[str, bytes] | None = None
    if resume_recovery:
        if old_recovery_id is None:
            raise SystemExit(
                f"::error::--resume-recovery requested but {ATTACH_RECOVERY_ASSET} is absent on release {release_id}"
            )
        if type(old_recovery_id) is not int or old_recovery_id <= 0:
            raise SystemExit(f"::error::invalid recovery asset id on release {release_id}: {old_recovery_id!r}")
        raw_bundle = _download_asset_bytes(repo, old_recovery_id)
        bundle_meta = _parse_recovery_bundle(
            raw_bundle, release_id, pinned_tag, require_v2_sig=not pinned_tag.startswith("sdk-"),
        )
        for file in meta_files:
            if file.name not in bundle_meta:
                raise SystemExit(
                    f"::error::resume metadata file {file.name} is not in {ATTACH_RECOVERY_ASSET}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )
            if file.read_bytes() != bundle_meta[file.name]:
                raise SystemExit(
                    f"::error::resume metadata file {file.name} bytes do not match {ATTACH_RECOVERY_ASSET}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )

    def upload_one(file: Path) -> None:
        if file.name in existing_by_name:
            gh("api", "-X", "DELETE", f"repos/{repo}/releases/assets/{existing_by_name[file.name]}")
        label = (labels or {}).get(file.name) or existing_labels.get(file.name)
        _upload_asset(_upload_url(repo, release_id, file.name, label), file, token)

    for file in binary_files:
        live = existing_assets_by_name.get(file.name)
        if live is not None:
            local_size = file.stat().st_size
            with file.open("rb") as handle:
                local_sha256 = hashlib.file_digest(handle, "sha256").hexdigest()
            if (type(live.get("size")) is int and live["size"] == local_size
                    and live.get("digest") == f"sha256:{local_sha256}"):
                continue
        upload_one(file)

    recovery_asset_id: int | None = old_recovery_id if resume_recovery else None
    if not resume_recovery and recovery_bundle and meta_files:
        bundle = {
            "version": 1,
            "release_id": release_id,
            "tag": pinned_tag,
            "files": {
                file.name: base64.b64encode(file.read_bytes()).decode("ascii")
                for file in meta_files
            },
        }
        with tempfile.TemporaryDirectory() as directory:
            bundle_path = Path(directory) / ATTACH_RECOVERY_ASSET
            bundle_path.write_text(json.dumps(bundle, sort_keys=True, separators=(",", ":")), encoding="utf-8")
            resp = _upload_asset(_upload_url(repo, release_id, ATTACH_RECOVERY_ASSET), bundle_path, token)
        if isinstance(resp, dict) and type(resp.get("id")) is int and resp["id"] > 0:
            recovery_asset_id = resp["id"]

    for file in meta_files:
        upload_one(file)

    if resume_recovery or (recovery_bundle and meta_files):
        if resume_recovery:
            assert bundle_meta is not None
            expected_meta = bundle_meta
            source = "recovery bundle"
        else:
            expected_meta = {file.name: file.read_bytes() for file in meta_files}
            source = "local upload"
        refreshed = release_by_id(release_id, repo)
        if refreshed.get("tag_name") != pinned_tag:
            raise SystemExit(
                f"::error::release {release_id} moved to tag {refreshed.get('tag_name')!r}, expected {pinned_tag!r}; "
                f"keeping {ATTACH_RECOVERY_ASSET}"
            )
        refreshed_by_name = {
            asset["name"]: asset for asset in refreshed.get("assets", [])
            if isinstance(asset, dict) and isinstance(asset.get("name"), str)
        }
        for name, expected_bytes in expected_meta.items():
            live = refreshed_by_name.get(name)
            if live is None:
                raise SystemExit(
                    f"::error::release {release_id} is missing uploaded metadata asset {name}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )
            expected_size = len(expected_bytes)
            expected_sha256 = hashlib.sha256(expected_bytes).hexdigest()
            if type(live.get("size")) is not int or live["size"] != expected_size:
                raise SystemExit(
                    f"::error::release {release_id} asset {name} size {live.get('size')!r} != {expected_size}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )
            live_digest = live.get("digest")
            if isinstance(live_digest, str) and live_digest and live_digest != f"sha256:{expected_sha256}":
                raise SystemExit(
                    f"::error::release {release_id} asset {name} digest {live_digest!r} != sha256:{expected_sha256}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )
            if _download_asset_bytes(repo, live.get("id")) != expected_bytes:
                raise SystemExit(
                    f"::error::release {release_id} asset {name} bytes do not match {source}; "
                    f"keeping {ATTACH_RECOVERY_ASSET}"
                )
        if recovery_asset_id is None:
            live_recovery = refreshed_by_name.get(ATTACH_RECOVERY_ASSET)
            if (isinstance(live_recovery, dict)
                    and type(live_recovery.get("id")) is int and live_recovery["id"] > 0):
                recovery_asset_id = live_recovery["id"]
        if recovery_asset_id is not None:
            gh("api", "-X", "DELETE", f"repos/{repo}/releases/assets/{recovery_asset_id}")


def recover_release_dir(folder: Path, release_id: int, tag: str, *, sign_for: str | None = None,
                        also_for: str | None = None, only: list[str] | tuple[str, ...] = (),
                        publishing: bool = True) -> bool:
    """Verify `folder` or restore authenticated signed metadata from `sunrise-attach-recovery.json`."""
    if type(release_id) is not int or release_id <= 0:
        raise SystemExit(f"::error::release_id must be a positive integer, got {release_id!r}")
    recovery_path = folder / ATTACH_RECOVERY_ASSET

    def check_dir(target: Path) -> None:
        verify_sums(target, sign_for or tag, only=only, publishing=publishing)
        if also_for:
            verify_sums(target, also_for, only=only, signature="SHA256SUMS.v2.sig", publishing=publishing)

    if not recovery_path.is_file():
        check_dir(folder)
        return False

    try:
        raw_bundle = recovery_path.read_bytes()
    except OSError as error:
        raise SystemExit(f"::error::invalid recovery bundle {ATTACH_RECOVERY_ASSET}: {error}")
    # recover_release_dir cryptographically verifies SHA256SUMS (including sdk.json on disk or in the bundle).
    decoded = _parse_recovery_bundle(raw_bundle, release_id, tag, require_v2_sig=bool(also_for), require_sdk_index=False)

    with tempfile.TemporaryDirectory() as directory:
        staged = Path(directory)
        for item in folder.iterdir():
            if not item.is_file() or item.name == ATTACH_RECOVERY_ASSET or item.name in decoded:
                continue
            os.symlink(item.resolve(), staged / item.name)
        for name, data in decoded.items():
            (staged / name).write_bytes(data)
        try:
            check_dir(staged)
        except (SystemExit, OSError) as error:
            raise SystemExit(f"::error::recovery bundle failed verification for {tag}: {error}")

    if all((folder / name).is_file() and (folder / name).read_bytes() == data for name, data in decoded.items()):
        check_dir(folder)
        recovery_path.unlink(missing_ok=True)
        return False

    for name, data in decoded.items():
        (folder / name).write_bytes(data)
    recovery_path.unlink(missing_ok=True)
    return True


def merge_macos_sdk_index(sha: str, existing_index: bytes, generated_index: bytes) -> bytes:
    """Copy only macOS archive records from `generated_index` into `existing_index`, preserving all other fields."""
    existing_doc = checked_index(sha, existing_index, allow_without_macos=True)
    generated_doc = checked_index(sha, generated_index, allow_without_macos=False)
    existing_assets = existing_doc.get("assets")
    generated_assets = generated_doc.get("assets")
    if not isinstance(existing_assets, dict) or not isinstance(generated_assets, dict):
        raise SystemExit(f"::error::sdk-{sha}'s {SDK_INDEX} assets must be JSON objects")
    for name, meta in existing_assets.items():
        if name not in generated_assets or json_text(meta) != json_text(generated_assets[name]):
            raise SystemExit(
                f"::error::generated {SDK_INDEX} altered existing asset entry {name} for sdk-{sha}"
            )
    merged = copy.deepcopy(existing_doc)
    merged_assets = copy.deepcopy(existing_assets)
    for name in SDK_MACOS_ARCHIVES:
        entry = generated_assets.get(name)
        if not isinstance(entry, dict):
            raise SystemExit(f"::error::generated {SDK_INDEX} has invalid macOS asset entry {name}")
        merged_assets[name] = copy.deepcopy(entry)
    merged["assets"] = {name: merged_assets[name] for name in sorted(merged_assets)}
    merged_bytes = (json.dumps(merged, indent=2) + "\n").encode("utf-8")
    checked_index(sha, merged_bytes, allow_without_macos=False)
    sdk_index_match(sha, existing_index, merged_bytes, allow_without_macos=True)
    return merged_bytes


def verify_retained(existing_dir: Path, dist_dir: Path, names: list[str] | tuple[str, ...] = ()) -> None:
    """Verify retained release files in `dist_dir` match `existing_dir` by SHA-256."""
    if names:
        targets = [_safe_asset_name(name) for name in names]
    else:
        sums_path = existing_dir / "SHA256SUMS"
        if not sums_path.is_file():
            raise SystemExit(f"::error::missing {sums_path}")
        rows = sums_rows("existing", sums_path.read_bytes())
        targets = list(dict.fromkeys(
            name for name, _ in rows if name != SDK_INDEX and not name.startswith("SHA256SUMS")
        ))
        if not targets:
            raise SystemExit(f"::error::no retained files listed in {sums_path}")
    for name in targets:
        old_path, new_path = existing_dir / name, dist_dir / name
        if not old_path.is_file():
            raise SystemExit(f"::error::retained file missing from existing dir: {name}")
        if not new_path.is_file():
            raise SystemExit(f"::error::retained file missing from dist dir: {name}")
        with old_path.open("rb") as old_file, new_path.open("rb") as new_file:
            old_digest = hashlib.file_digest(old_file, "sha256").hexdigest()
            new_digest = hashlib.file_digest(new_file, "sha256").hexdigest()
        if old_digest != new_digest:
            raise SystemExit(f"::error::retained file {name} changed ({old_digest} != {new_digest})")


def sdk_complete_meta(sha: str, repo: str = "sunrise-org/sunrise") -> bool:
    """Verify sdk-<sha> is complete and cryptographically signed without downloading large archives."""
    if not re.fullmatch(r"[0-9a-f]{40}", sha):
        print(f"sdk-complete-meta: invalid commit SHA {sha!r}", file=sys.stderr)
        return False
    tag = f"sdk-{sha}"
    try:
        raw = gh("api", f"repos/{repo}/releases/tags/{tag}", check=False)
        if not raw:
            print(f"{tag}: release not found", file=sys.stderr)
            return False
        release = json.loads(raw)
        if not isinstance(release, dict) or release.get("draft"):
            print(f"{tag}: release is draft or invalid", file=sys.stderr)
            return False
        assets = release.get("assets")
        if not isinstance(assets, list):
            print(f"{tag}: release has no assets list", file=sys.stderr)
            return False
        by_name: dict[str, dict] = {}
        for asset in assets:
            if isinstance(asset, dict) and isinstance(asset.get("name"), str):
                by_name[asset["name"]] = asset
        if has_recovery_asset(assets):
            print(f"{tag}: interrupted upload recovery asset {ATTACH_RECOVERY_ASSET} still present", file=sys.stderr)
            return False
        for name in SDK_ASSETS:
            asset = by_name.get(name)
            if not asset or type(asset.get("size")) is not int or asset["size"] <= 0 or type(asset.get("id")) is not int:
                print(f"{tag}: missing or empty asset {name}", file=sys.stderr)
                return False
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            for name in (SDK_INDEX, "SHA256SUMS", "SHA256SUMS.sig"):
                _download_asset(repo, by_name[name]["id"], folder / name)
            verify_sums(folder, tag, only=(SDK_INDEX,), publishing=True)
            rows = sums_rows(tag, (folder / "SHA256SUMS").read_bytes())
            sums_by_name: dict[str, str] = {}
            for name, digest in rows:
                if name in sums_by_name and sums_by_name[name] != digest:
                    print(f"{tag}: SHA256SUMS has conflicting digests for {name}", file=sys.stderr)
                    return False
                sums_by_name[name] = digest
            missing_sums = sorted((set(SDK_ARCHIVES) | {SDK_INDEX}) - set(sums_by_name))
            if missing_sums:
                print(f"{tag}: SHA256SUMS omits {', '.join(missing_sums)}", file=sys.stderr)
                return False
            doc = checked_index(sha, (folder / SDK_INDEX).read_bytes(), allow_without_macos=False)
            doc_assets = doc.get("assets")
            if not isinstance(doc_assets, dict):
                print(f"{tag}: {SDK_INDEX} assets is not a JSON object", file=sys.stderr)
                return False
            for name in SDK_ARCHIVES:
                entry = doc_assets.get(name)
                if not isinstance(entry, dict):
                    print(f"{tag}: {SDK_INDEX} asset {name} is not a JSON object", file=sys.stderr)
                    return False
                size = entry.get("size")
                entry_sha = entry.get("sha256")
                if type(size) is not int or size <= 0:
                    print(f"{tag}: {SDK_INDEX} asset {name} has invalid size {size!r}", file=sys.stderr)
                    return False
                if not isinstance(entry_sha, str) or len(entry_sha) != 64:
                    print(f"{tag}: {SDK_INDEX} asset {name} has invalid sha256 {entry_sha!r}", file=sys.stderr)
                    return False
                if entry_sha != sums_by_name[name]:
                    print(f"{tag}: {SDK_INDEX} asset {name} sha256 {entry_sha!r} != SHA256SUMS {sums_by_name[name]!r}", file=sys.stderr)
                    return False
                if by_name[name]["size"] != size:
                    print(f"{tag}: asset {name} size {by_name[name]['size']!r} != {SDK_INDEX} size {size!r}", file=sys.stderr)
                    return False
            for name in (*SDK_ARCHIVES, SDK_INDEX):
                live_digest = by_name[name].get("digest")
                if isinstance(live_digest, str) and live_digest:
                    expected_digest = f"sha256:{sums_by_name[name]}"
                    if live_digest != expected_digest:
                        print(f"{tag}: asset {name} digest {live_digest!r} != {expected_digest!r}", file=sys.stderr)
                        return False
    except (SystemExit, OSError, ValueError, KeyError, TypeError) as error:
        if str(error):
            print(f"{tag}: {error}", file=sys.stderr)
        return False
    return True


def sdk_index_match(sha: str, game_index: bytes, sdk_index: bytes, allow_without_macos: bool | None = None) -> None:
    """Verify a game release's sdk.json matches sdk-<sha>'s (allowing only macOS archive additions when decoupled)."""
    decoupled = decouple_macos(allow_without_macos)
    game_doc = checked_index(sha, game_index, allow_without_macos=decoupled)
    sdk_doc = checked_index(sha, sdk_index, allow_without_macos=decoupled)
    if game_index == sdk_index:
        return
    if not decoupled:
        raise SystemExit(f"::error::game sdk.json differs from sdk-{sha}'s sdk.json")
    game_meta = {k: v for k, v in game_doc.items() if k != "assets"}
    sdk_meta = {k: v for k, v in sdk_doc.items() if k != "assets"}
    if json_text(game_meta) != json_text(sdk_meta):
        diff_keys = sorted(
            k for k in (game_meta.keys() | sdk_meta.keys())
            if k not in game_meta or k not in sdk_meta or json_text(game_meta[k]) != json_text(sdk_meta[k])
        )
        raise SystemExit(
            f"::error::game sdk.json metadata differs from sdk-{sha}'s sdk.json in: {', '.join(diff_keys)}"
        )
    game_assets, sdk_assets = game_doc["assets"], sdk_doc["assets"]
    if not isinstance(game_assets, dict) or not isinstance(sdk_assets, dict):
        raise SystemExit(f"::error::sdk-{sha}'s sdk.json assets must be JSON objects")
    missing_in_sdk = sorted(set(game_assets) - set(sdk_assets))
    if missing_in_sdk:
        raise SystemExit(
            f"::error::game sdk.json lists assets absent from sdk-{sha}'s sdk.json: {', '.join(missing_in_sdk)}"
        )
    altered = sorted(k for k in game_assets if json_text(game_assets[k]) != json_text(sdk_assets[k]))
    if altered:
        raise SystemExit(
            f"::error::game sdk.json asset entries differ from sdk-{sha}'s sdk.json: {', '.join(altered)}"
        )
    extra = set(sdk_assets) - set(game_assets)
    unexpected = sorted(extra - set(SDK_MACOS_ARCHIVES))
    if unexpected:
        raise SystemExit(
            f"::error::sdk-{sha}'s sdk.json has unexpected extra non-macOS assets: {', '.join(unexpected)}"
        )


# GitHub refuses a release body longer than this many characters (its documented limit, not ours).
GITHUB_RELEASE_BODY_LIMIT = 125000


def hook_versions(previous: dict, current: dict) -> list[tuple[str, int | None, int | None]]:
    """Each hook whose version differs between two surface.json documents, as `(id, before, after)` by id, `None`
    where a surface has no such hook. A surface's `hooks` records are exported from the `#[hook(..., version = N)]`
    declarations, so this list is the declarations', never versions written by hand in change notes."""
    def versions(surface: dict) -> dict[str, int]:
        return {hook["id"]: hook.get("version", 1) for hook in surface.get("hooks", [])}
    before, after = versions(previous), versions(current)
    return [(id, before.get(id), after.get(id)) for id in sorted(before.keys() | after.keys())
            if before.get(id) != after.get(id)]


def hook_version_line(id: str, before: int | None, after: int | None) -> str:
    if before is None:
        return f"- `{id}`: new, version {after}\n"
    if after is None:
        return f"- `{id}`: removed (was version {before})\n"
    return f"- `{id}`: version {before} → {after}\n"


def notes_cut_line(left: int) -> str:
    return f"\nThe remaining notes ({left}) are in {SDK_INDEX}'s `surface.notes`.\n"


def sdk_body(index: dict, previous_surface: dict | None = None, current_surface: dict | None = None) -> str:
    """The release body of the SDK `index` (its sdk.json) describes: what the build is, then, given the surface.json
    of both SDKs, a section of each hook whose version changed ([`hook_versions`]), then the changes section with
    the change notes since the SDK it was compared with, those naming the earliest of `surface.changes` (breaking
    first) first. Each list stops at a whole line (a version line, a note) before GitHub's limit, with a notice of
    what it left out where the notice fits. The fixed text (what the build is, the two headings and the verdict) is
    always written: a few hundred characters, far under the limit."""
    commit = index["build"]["commit"]
    surface = index["surface"]
    head = (f"The mod SDK of game build {commit}: {SDK_INDEX} lists every asset; "
            f"SHA256SUMS is signed for sdk-{commit}.\n")
    previous = surface.get("previous")
    if not previous:
        return head + "\nThis SDK has no comparison with an earlier one.\n"
    # sdk.json leaves out an empty list; `source` is written with every `previous` (Index::compare).
    changes = surface.get("changes", [])
    notes = surface.get("notes", [])
    position = {id: at for at, id in reversed(list(enumerate(changes)))}
    notes = sorted(notes, key=lambda note: min((position.get(id, len(changes)) for id in note["ids"]),
                                               default=len(changes)))
    named = {id for note in notes for id in note["ids"]}
    unnamed = len([id for id in changes if id not in named])
    lines = [f"## Changes since sdk-{previous}\n", f"Verdict: {surface['source']}; {len(changes)} records changed.\n"]
    if unnamed:
        lines.append(f"{unnamed} changed records are named by no note below; "
                     "`cargo sunrise-mod sdk diff` lists them.\n")
    section = "\n".join(lines)
    # The notes' longest cut line, kept free while the version list is written.
    notes_cut = notes_cut_line(len(notes)) if notes else ""
    body = head
    if previous_surface is not None and current_surface is not None:
        # Its own section before the change notes', so a note never reads as part of the version list.
        changed = hook_versions(previous_surface, current_surface)
        body += f"\n## Hook versions since sdk-{previous}\n\n"
        if not changed:
            body += "No hook's version changed.\n"
        for shown, (id, before, after) in enumerate(changed):
            entry = hook_version_line(id, before, after)
            cut = (f"\nThe remaining hook versions ({len(changed) - shown}) are in the two SDKs' "
                   f"{SDK_SURFACE} `hooks`.\n")
            # Room is kept for the changes section after the list, and for its notes' cut line.
            if len(body) + len(entry) + len(cut) + len(section) + 1 + len(notes_cut) > GITHUB_RELEASE_BODY_LIMIT:
                # The notice only where it fits: the changes section must still follow.
                if len(body) + len(cut) + len(section) + 1 <= GITHUB_RELEASE_BODY_LIMIT:
                    body += cut
                break
            body += entry
    body += "\n" + section
    for shown, note in enumerate(notes):
        entry = f"\n- {note['why']}\n"
        if note.get("migrate"):
            entry += f"  Migrate: {note['migrate']}\n"
        entry += "  " + ", ".join(f"`{id}`" for id in note["ids"]) + "\n"
        left = len(notes) - shown
        cut = notes_cut_line(left)
        # The last note needs no room for the cut line after it.
        after = len(cut) if left > 1 else 0
        if len(body) + len(entry) + after > GITHUB_RELEASE_BODY_LIMIT:
            return body + cut if len(body) + len(cut) <= GITHUB_RELEASE_BODY_LIMIT else body
        body += entry
    return body


def published_index(sha: str, allow_without_macos: bool | None = None) -> bytes:
    """sdk-<sha>'s sdk.json as published, checked ([`released`], [`checked_index`])."""
    index = released(sha, SDK_INDEX, check_recovery=True)
    checked_index(sha, index, allow_without_macos=allow_without_macos)
    return index


def previous_sdk(sha: str) -> str:
    """The build id of the newest complete SDK published before `sha` on its history (the fewest commits behind
    it), or "" when there is none: what this build's surface is compared with."""
    behind = {}
    for other in ready_sdk_shas() - {sha}:
        if is_ancestor(other, sha):
            behind[other] = int(git("rev-list", "--count", f"{other}..{sha}"))
    return min(behind, key=behind.get) if behind else ""


def require_sdk(sha: str, drafts: bool = False, allow_without_macos: bool | None = None) -> None:
    """Refuse before rotating/publishing Nightly if its SDK disappeared or its index is not this build's. A Dev build's
    game draft takes its SDK's draft (`drafts`); promote-dev.yml makes the SDK public first."""
    if os.environ.get("GITHUB_REPOSITORY") == "sunrise-org/sunrise":
        if not sdk_ready(sha, drafts, allow_without_macos=allow_without_macos):
            raise SystemExit(f"Nightly publication refused: {sha} has no complete sdk-{sha} release"
                             + (" or draft" if drafts else ""))
        if allow_without_macos is None:
            published_index(sha)
        else:
            published_index(sha, allow_without_macos=allow_without_macos)


def green_base(repo: str, issue: str, *, target: str | None = None, branch: str | None = None) -> Ref:
    """NIGHTLY_BASE, else a green base commit (channel_head on Sunrise, daily-green elsewhere)."""
    explicit = os.environ.get("NIGHTLY_BASE", "").strip()
    exception = os.environ.get("NIGHTLY_EXCEPTION", "").strip()
    daily_run = os.environ.get("NIGHTLY_DAILY_RUN", "").strip()
    if repo == "sunrise-org/sunrise":
        if branch is None and target is None:
            sha = train.channel_head("nightly", explicit, exception, daily_run)
        else:
            sha = train.channel_head("nightly", explicit, exception, daily_run, branch=branch, target=target)
    else:
        sha = explicit or train.daily_green_commit(target)
        if not sha:
            stop(repo, issue, "the build stopped: no fully green daily run yet.")
        check_branch = branch or "main"
        if not is_ancestor(sha, f"refs/remotes/origin/{check_branch}"):
            stop(repo, issue, f"the build stopped: {sha[:9]} is not on {check_branch}.")
        sha = git("rev-parse", sha)
    return Ref(branch or "main", sha, dt.datetime.fromisoformat(git("show", "-s", "--format=%cI", sha)))


def require_ref(kind: str) -> None:
    """A real run publishes `kind` only from a ref that may; a dry run from any."""
    if os.environ.get("DRY_RUN") != "true":
        train.require_ref(os.environ.get("GITHUB_REF", ""), kind)


def _assert_commit_version_fetching(sha: str, actual: str, *, branch: str = "") -> None:
    if train.run("git", "cat-file", "-t", sha, check=False).strip() != "commit":
        refspec = f"refs/heads/{branch}" if branch else sha
        fetched = subprocess.run(
            ["git", "fetch", "--quiet", "--no-tags", "--depth=1", "origin", refspec],
            cwd=train.ROOT, capture_output=True, text=True,
        )
        if fetched.returncode != 0 or train.run("git", "cat-file", "-t", sha, check=False).strip() != "commit":
            if branch:
                retry = subprocess.run(
                    ["git", "fetch", "--quiet", "--no-tags", "--depth=1", "origin", sha],
                    cwd=train.ROOT, capture_output=True, text=True,
                )
                if retry.returncode != 0 or train.run("git", "cat-file", "-t", sha, check=False).strip() != "commit":
                    raise SystemExit(f"::error::refused: could not fetch commit {sha} from origin to verify {train.VERSION_RS}")
            else:
                raise SystemExit(f"::error::refused: could not fetch commit {sha} from origin to verify {train.VERSION_RS}")
    train.assert_commit_version(sha, actual)


def verify_nightly_head(sha: str, target: str | None = None, *, exception: str = "") -> None:
    """Re-verify under the write lock that `sha` is still the live `nightly/<mc>` head and targets `mc`."""
    if not train.FULL_SHA.fullmatch(sha or ""):
        raise SystemExit(f"::error::refused: verify-nightly-head requires a full 40-character SHA, not {sha!r}")
    actual = train._resolve_target(target) if target is not None else _active_target()
    if exception.strip():
        _assert_commit_version_fetching(sha, actual)
        return
    nb = train.nightly_branch_for(actual)
    live_head = train.origin_commit(f"refs/heads/{nb}")
    if not train.FULL_SHA.fullmatch(live_head):
        raise SystemExit(f"::error::refused: {nb} does not exist on origin; refusing Nightly publish of {sha}")
    if live_head != sha:
        raise SystemExit(
            f"::error::refused: {nb} moved to {live_head} while building {sha}; refusing out-of-order Nightly publish"
        )
    _assert_commit_version_fetching(live_head, actual, branch=nb)


def pick(force: bool) -> None:
    require_ref("nightly")
    repo, token = os.environ.get("GITHUB_REPOSITORY", ""), os.environ.get("GH_TOKEN", "")
    issue = os.environ.get("NIGHTLY_ISSUE", "")
    dry_run = os.environ.get("DRY_RUN") == "true"
    explicit_force = os.environ["EXPLICIT_FORCE"] == "yes" if "EXPLICIT_FORCE" in os.environ else force
    if os.environ.get("RELEASES_PAUSED") == "1" and not explicit_force:
        if not dry_run:
            stop(repo, issue, "the build stopped: RELEASES_PAUSED is set (pass force=true to override for Nightly).")
        print("::warning::RELEASES_PAUSED is set: a real non-forced Nightly would stop here")
    actual = _active_target()
    versioned = train.use_versioned_tags(actual)
    rolling_tag = train.channel_tag("nightly", actual, versioned=versioned)
    parsed_ref = train.parse_branch_ref(os.environ.get("GITHUB_REF", ""))
    branch = f"{parsed_ref[0]}/{parsed_ref[1]}" if parsed_ref and parsed_ref[0] == "nightly" else "main"
    nb = train.nightly_branch_for(actual)
    refs = ["+refs/heads/main:refs/remotes/origin/main"]
    if branch != "main":
        refs.append(f"+refs/heads/{branch}:refs/remotes/origin/{branch}")
    elif git("ls-remote", "--heads", "origin", f"refs/heads/{nb}").strip():
        refs.append(f"+refs/heads/{nb}:refs/remotes/origin/{nb}")
    if git("ls-remote", "--tags", "origin", f"refs/tags/{rolling_tag}").strip():
        refs.append(f"+refs/tags/{rolling_tag}:refs/tags/{rolling_tag}")
    git("fetch", "--quiet", "origin", *refs)
    today = dt.datetime.now(dt.timezone.utc).date().isoformat()
    main = (green_base(repo, issue) if branch == "main" and actual == train.LEGACY_GAME_LINE
            else green_base(repo, issue, target=actual, branch=branch))
    if repo == "sunrise-org/sunrise":
        if os.environ.get("NIGHTLY_PRS", "").strip():
            stop(repo, issue, "Sunrise Nightlies require a gate-checked main commit, not PR picks")
        return build_set(main, [], [], today, force, dry_run, target=actual, branch=branch)
    if spec := os.environ.get("NIGHTLY_PRS", "").strip():  # a dry run's own set; the saved one stays
        return build_set(main, requested(spec, ns.lookup(repo)), [], today, force, dry_run, target=actual, branch=branch)
    state, _, _ = ns.load_state()
    prs, left_out = state.get("prs", []), []
    if prs and os.environ.get("GITHUB_EVENT_NAME") == "schedule" and not dry_run:
        patterns = ns.guarded_patterns(Path(ns.CODEOWNERS).read_text() if Path(ns.CODEOWNERS).exists() else "")
        get = ns.lookup(repo)

        def fresh(st: dict, builds: str):
            kept, out = refresh(st.get("prs", []), get, patterns)
            left_out[:] = out
            if kept == st.get("prs", []):
                return None
            return {**st, "prs": kept}, builds, "the scheduled nightly drops the merged, closed and refused"
        prs = ns.update_state(fresh, token).get("prs", [])
    build_set(main, prs, left_out, today, force, dry_run, target=actual, branch=branch)


def pick_dev() -> None:
    """A Dev build on main or dev/<target>, emitted as legacy or versioned dev-[<mc>-]<date>-<short>."""
    require_ref("dev")
    actual = _active_target()
    versioned = train.use_versioned_tags(actual)
    branch = train.dev_branch(os.environ.get("GITHUB_REF", ""), target=actual)
    git("fetch", "--quiet", "origin", f"+refs/heads/{branch}:refs/remotes/origin/{branch}")
    dry_run = os.environ.get("DRY_RUN") == "true"
    sha = train.channel_head("dev", os.environ.get("NIGHTLY_BASE", "").strip(), branch=branch)
    today = dt.datetime.now(dt.timezone.utc).date().isoformat()
    tag = train.build_tag("dev", today, sha, target=actual, versioned=versioned)
    sign_for = train.channel_tag("dev", actual, versioned=versioned)
    title = train.build_title("dev", today, sha, target=actual, versioned=versioned)
    version_label = train.build_version_label("dev", today, target=actual, versioned=versioned)
    nightly_label = train.build_nightly_label(today, sha, target=actual, versioned=versioned)
    # A tag is never replaced: skip a published build of the same commit on the same day (a dry run still builds).
    build = dry_run or not gh("release", "view", tag, "--json", "tagName", check=False)
    with open("nightly-notes.md", "w") as f:
        f.write(f"{title}: {branch} at {sha}, built to test it after merge.\n\n"
                "Starting with Sunrise Launcher 1.1.3, install Dev builds by exact tag "
                f"(`sunrise-launcher install {tag}`); until then, download and verify the release assets by hand. "
                f"Run `sunrise-release-sign verify --tag {tag} --signature SHA256SUMS.v2.sig <folder>`. "
                f"The matching SDK is `sdk-{sha}`.\n\n{train.DISCLAIMER}\n")
    output(build=str(build).lower(), sha=sha, short=sha[:7], source=branch, date=today, version=version_label,
           nightly=nightly_label, source_tag="", tag=tag, sign_for=sign_for, also_for=tag, title=title,
           target=actual, branch=branch)
    print(f"{'build' if build else f'skip ({tag} is already published)'}: {tag} {sha}")


def pick_stable() -> None:
    """A stable release on release/<target>, published as <target>-<semver>."""
    require_ref("stable")
    repo = os.environ.get("GITHUB_REPOSITORY", "")
    if break_glass_present():
        stop(repo, "", "the release stopped: break-glass releases are disabled; run a full daily")
    actual = _active_target()
    rel_branch = train.release_branch_for(actual)
    git("fetch", "--quiet", "origin", "+refs/heads/main:refs/remotes/origin/main")
    dry_run = os.environ.get("DRY_RUN") == "true"
    held = (["RELEASES_PAUSED is set"] if os.environ.get("RELEASES_PAUSED") == "1" else []) + [
        f"release-blocker #{number}" for number in train.open_blockers()]
    if held:
        if not dry_run:
            stop(repo, "", f"the release stopped: held by {', '.join(held)}.")
        print(f"::warning::held by {', '.join(held)}: a real release would stop here")
    sha = train.release_head(os.environ.get("NIGHTLY_BASE", "").strip(), dry_run, daily=True)
    sdk = repo != "sunrise-org/sunrise" or sdk_ready(sha)
    if not sdk:
        if not dry_run:
            stop(repo, "", f"the release stopped: {sha} has no complete published sdk-{sha}; a release is published "
                           "only after its SDK, on the same commit.")
        print(f"::warning::{sha} has no published SDK: a real release of it would stop here; this dry run carries no "
              "sdk.json")
    version = os.environ.get("RELEASE_VERSION", "").strip()
    if not dry_run and not version:
        stop(repo, "", "the release stopped: a real stable release names its version (`release_version`, 0.1.0 first), "
                       "as approved in the release-candidate check.")
    tags = train.origin_tags()
    wanted = f"{actual}-{version}"
    own = wanted if version and tags.get(wanted) == sha else ""
    tag = train.next_stable_tag(tags, target=actual, version=version, own=own)
    if dry_run:
        try:
            parent = stable_parent(tag, verify=True)
        except SystemExit as refused:
            print(f"::warning::a real release would stop here: {refused}")
            parent = None
    else:
        parent = stable_parent(tag, verify=True)
    if wrong := stable_step(tag, parent):
        if not dry_run:
            stop(repo, "", f"the release stopped: {wrong}.")
        print(f"::warning::a real release would stop here: {wrong}")
    today = dt.datetime.now(dt.timezone.utc).date().isoformat()
    parts = [f"Sunrise {tag}: the stable release for Minecraft {actual}, commit {sha} of "
             f"`{rel_branch}`. sunrise-source.tar.gz is its tree; native mods built for it pin that commit, "
             f"and its SDK is the release sdk-{sha}."]
    if parent:
        picked = git("log", "--reverse", "--format=- %s", f"{parent.sha}..{sha}")
        parts.append(f"### Since {parent.tag}\n" + (picked or "No change since then."))
    else:
        parts.append(f"The first stable release for Minecraft {actual}: what the Nightly of this commit holds.")
    if issues := train.known_issues():
        parts.append("### Known issues\n" + "\n".join(issues))
    parts.append(train.DISCLAIMER)
    with open("nightly-notes.md", "w") as f:
        f.write("\n\n".join(parts) + "\n")
    output(build="true", sha=sha, short=sha[:7], source=rel_branch, date=today, version=tag, nightly="",
           source_tag="", tag=tag, sign_for=tag, also_for=tag, title="", target=actual, branch=rel_branch,
           sdk=str(sdk).lower(), parent_sha=parent.sha if parent else "", parent_tag=parent.tag if parent else "")
    print(f"build: {tag} {sha}")


# The facts a launcher reads from a game build, in every release's signed sums (tools/release_file.py).
RELEASE_FILE = "sunrise-release.json"


def stable_parent(tag: str = "", verify: bool = True, *, target: str | None = None) -> train.Release | None:
    """The newest published stable release on `target` before `tag`, or the newest without one."""
    parsed_tag = train.stable_version(tag) if tag else None
    if tag and not parsed_tag:
        raise SystemExit(f"::error::refused: {tag} is not a valid stable tag")
    actual = train._resolve_target(target) if target is not None else (parsed_tag[0] if parsed_tag else _active_target())
    bound = parsed_tag[1] if parsed_tag else None
    published = {release["tag_name"]: release for release in published_releases() if not release["prerelease"]
                 and (found := train.stable_version(release["tag_name"])) and found[0] == actual}
    newest = max((name for name in published if bound is None or train.stable_version(name)[1] < bound),
                 key=train.stable_key, default=None)
    floor = train.stable_version(newest)[1] if newest else None
    tags = train.origin_tags()
    unpublished = sorted(name for name in tags if name != tag and name not in published
                         and (found := train.stable_version(name)) and found[0] == actual
                         and (floor is None or found[1] > floor))
    if unpublished:
        raise SystemExit(f"::error::refused: {', '.join(unpublished)} {'is a tag' if len(unpublished) == 1 else 'are tags'} "
                         f"with no published release above {newest or 'every published release'}: publish or delete "
                         "it first")
    if not newest:
        return None
    if not (sha := tags.get(newest)):
        raise SystemExit(f"::error::refused: the published release {newest} has no tag")
    if verify:
        signed = json.loads(release_assets(newest, RELEASE_FILE)[RELEASE_FILE]).get("commit")
        if signed != sha:
            raise SystemExit(f"::error::refused: the tag {newest} names {sha}, but its signed {RELEASE_FILE} names "
                             f"{signed}")
    git("fetch", "--quiet", "--no-tags", "origin", sha)
    return train.Release(newest, sha, train.github_time(published[newest].get("published_at")))


def stable_step(tag: str, parent: train.Release | None) -> str:
    """Why `tag` can't follow `parent`, or "" when the semver step is valid for `tag`'s target."""
    actual, version = train.stable_version(tag)
    if parent:
        parent_target, (major, minor, patch) = train.stable_version(parent.tag)
        if parent_target != actual:
            return f"{tag} does not match parent target {parent_target}"
        if version <= (major, minor, patch):
            return f"{tag} is not newer than {parent.tag}"
        if version[:2] == (major, minor) or (version[0] == major and version[2] == 0) or version[1:] == (0, 0):
            return ""
        return (f"{tag} does not follow {parent.tag}: a patch keeps {major}.{minor}, a minor is {major}.N.0 and a major "
                "N.0.0")
    return "" if version == train.FIRST_STABLE else (
        f"the first stable release on {actual} is {actual}-0.1.0, not {tag}")


# The build-data header shared with sunrise_mod_surface::build_data.
BUILD_DATA_SCHEMA = 1
MixinFingerprints = dict[str, tuple[str, str, tuple[str, str] | None]]


def stable_sdk_inputs(sha: str, surface: Path | None) -> tuple[str, MixinFingerprints]:
    """Read the verified content version and mixin fingerprints; save the SDK surface for same-line comparisons."""
    names = (SDK_BUILD_DATA, SDK_SURFACE) if surface is not None else (SDK_BUILD_DATA,)
    files = released_assets(sha, SDK_INDEX, *names)
    try:
        index = json.loads(files[SDK_INDEX])
        schema = index["schema"]
        if type(schema) is not int or schema != 1:
            raise ValueError(f"sdk.json has schema {schema!r}; expected 1")
        if index["build"]["commit"] != sha:
            raise ValueError("sdk.json names the wrong build")
        content_api = index["content_api"]
        if not isinstance(content_api, str):
            raise ValueError("sdk.json has no content_api version")
        for name in names:
            asset, data = index["assets"][name], files[name]
            if asset["size"] != len(data) or asset["sha256"] != hashlib.sha256(data).hexdigest():
                raise ValueError(f"{name} does not match sdk.json")
        with tarfile.open(fileobj=io.BytesIO(files[SDK_BUILD_DATA]), mode="r:xz") as archive:
            member = archive.getmember("./functions.json")
            if not member.isfile():
                raise ValueError("functions.json is not a file")
            with archive.extractfile(member) as file:
                document = json.load(file)
        schema = document["schema"]
        if type(schema) is not int or schema != BUILD_DATA_SCHEMA:
            raise ValueError(f"functions.json has build-data schema {schema!r}; expected {BUILD_DATA_SCHEMA}")
        described = document["build"]["commit"]
        if described != sha:
            raise ValueError(f"functions.json describes game build {described}, not {sha}")
        records = document["functions"]
        if not isinstance(records, dict):
            raise ValueError("functions.json has no function map")
        functions: MixinFingerprints = {}
        for name, record in records.items():
            signature, source = record["signature_hash"], record["sha256"]
            if not isinstance(signature, str) or not isinstance(source, str):
                raise ValueError(f"functions.json: {name} has invalid fingerprints")
            # Builds from before the split digests carry none.
            digests = record.get("digests")
            if digests is not None:
                digests = digests["declaration"], digests["body"]
                if not all(isinstance(digest, str) for digest in digests):
                    raise ValueError(f"functions.json: {name} has invalid digests")
            functions[name] = signature, source, digests
    except (KeyError, TypeError, ValueError, tarfile.TarError) as error:
        raise SystemExit(f"sdk-{sha}: cannot read stable comparison inputs: {error}")
    if surface is not None:
        surface.write_bytes(files[SDK_SURFACE])
    return content_api, functions


def append_mixin_notes(notes: Path, tag: str, previous: str, old: MixinFingerprints, new: MixinFingerprints) -> None:
    """Compare the hashes the native fit reader uses, not lookup metadata: the signature and source
    hashes, and the declaration and body digests where both builds carry them."""
    def changed(old: tuple, new: tuple) -> bool:
        split = old[2] is not None and new[2] is not None and old[2] != new[2]
        return old[:2] != new[:2] or split

    changes = []
    for name in sorted(old.keys() | new.keys()):
        if name not in old:
            changes.append(f"- Added: `{name}`\n")
        elif name not in new:
            changes.append(f"- Removed: `{name}`\n")
        elif changed(old[name], new[name]):
            changes.append(f"- Changed: `{name}`\n")
    intro = f"\n### Changed mixin targets\n\nCompared with `{previous}`:\n\n"
    section = "".join(changes) or "No mixin targets changed.\n"
    # Keep the full list as an advisory release asset if it would exceed GitHub's release body limit.
    if notes.stat().st_size + len((intro + section).encode()) > 125_000:
        listing = notes.with_name("changed-mixin-targets.md")
        listing.write_text(intro + section, encoding="utf-8")
        section = ("[Full list of changed mixin targets]"
                   f"(https://github.com/sunrise-org/sunrise/releases/download/{tag}/{listing.name}).\n")
    with notes.open("a", encoding="utf-8") as out:
        out.write(intro + section)


def require_stable_lineage(sha: str, tag: str, old_sha: str, old_tag: str) -> None:
    """Backports may be merged by PR; new commits from main's first-parent line start a new major."""
    main = "refs/remotes/origin/main"
    # The publish job normally has a shallow checkout. Both sides' full ancestry is needed;
    # only fetch the candidate, its previous stable build and main, not every branch and tag.
    unshallow = ["--unshallow"] if git("rev-parse", "--is-shallow-repository") == "true" else []
    git("fetch", "--quiet", "--no-tags", *unshallow, "origin", f"+refs/heads/main:{main}", sha, old_sha)
    if not is_ancestor(old_sha, sha):
        raise SystemExit(f"::error::refused: {tag} does not descend from {old_tag}")
    # A backport merged back into main is reachable from main, but not on its first-parent line.
    candidate_commits = set(git("rev-list", sha, f"^{old_sha}").splitlines())
    main_line = git("rev-list", "--first-parent", main, f"^{old_sha}").splitlines()
    if imported := next((commit for commit in main_line if commit in candidate_commits), None):
        raise SystemExit(f"::error::refused: {tag} brings in main history ({imported}) absent from {old_tag}; "
                         "cherry-pick fixes on this line or use a new major")


def unpack(sha: str, into: Path) -> None:
    """The tree of `sha`, extracted into the new folder `into`: no checkout, worktree or repository of its own."""
    into.mkdir()
    archive = subprocess.Popen(["git", "archive", sha], cwd=REPOSITORY, stdout=subprocess.PIPE)
    subprocess.run(["tar", "-x", "-C", str(into)], stdin=archive.stdout, check=True)
    archive.stdout.close()
    if archive.wait():
        raise SystemExit(f"::error::git archive {sha} failed")


def parent_stage(sha: str, work: Path) -> str:
    """`sha`'s own sunrise-stage, built from its tree alone in `work`: cargo runs there, so no `.cargo/config.toml` of
    the candidate's checkout applies, into its own target folder, with no inherited wrapper."""
    tree = work / "judge"
    unpack(sha, tree)
    subprocess.run(["cargo", "build", "--locked", "--quiet", "--bin", "sunrise-stage",
                    "--target-dir", str(work / "judge-target")], cwd=tree, env=isolated_env(), check=True)
    return str(work / "judge-target" / "debug" / "sunrise-stage")


def json_text(value) -> str:
    """`value` as canonical JSON: its objects' keys sorted, its lists in order. Equal exactly when the JSON is, which
    Python's == is not (`true == 1`)."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def signed_surface(name: str, data: bytes) -> dict:
    """A signed surface.json as a JSON object, refused when it is not one, names a key twice in any object (a later
    value would hide the earlier one from one reader and not another) or nests deeper than this reader goes."""
    def unique(pairs: list) -> dict:
        keys = [key for key, _ in pairs]
        if len(set(keys)) != len(keys):
            raise ValueError(f"an object names {sorted(key for key in set(keys) if keys.count(key) > 1)} twice")
        return dict(pairs)
    try:
        surface = json.loads(data, object_pairs_hook=unique)
    except (ValueError, RecursionError) as error:
        raise SystemExit(f"::error::refused: {name}'s signed {SDK_SURFACE} is not JSON this reader takes: "
                         f"{type(error).__name__}: {error}")
    if not isinstance(surface, dict):
        raise SystemExit(f"::error::refused: {name}'s signed {SDK_SURFACE} is not a JSON object")
    return surface


# The member lists of each collection of a surface.json, by its schema: a member is a record of its own, under its
# owner.
SURFACE_MEMBERS = {"hooks": ("fields",), "traits": ("methods", "associated"), "types": ("fields", "variants")}


def surface_entries(surface: dict) -> dict[str, str]:
    """Each record of a surface.json as canonical JSON of its own fields, by where it is: `<collection>:<id>` (an
    extension tag's id is `<registry>/<id>`), and a member by its owner's place, its list and its id. An owner's
    member lists (SURFACE_MEMBERS) are left out of it, empty or not."""
    entries = {}
    for collection, records in surface.items():
        for record in records if isinstance(records, list) else ():
            lists = SURFACE_MEMBERS.get(collection, ())
            place = f"{collection}:" + (f"{record['registry']}/{record['id']}" if collection == "extension_tags"
                                        else record["id"])
            entries[place] = json_text({name: value for name, value in record.items() if name not in lists})
            for name in lists:
                for member in record.get(name, []):
                    entries[f"{place}/{name}:{member['id']}"] = json_text(member)
    return entries


def canonical_surface(surface: dict) -> dict:
    """A surface.json as compared: every top-level key kept, each value as canonical JSON (so `true` is not `1`),
    a list as its items' canonical JSON sorted (a repeated item kept), so two surfaces compare equal exactly when
    they differ at most in their lists' order."""
    return {key: sorted(map(json_text, value)) if isinstance(value, list) else json_text(value)
            for key, value in surface.items()}


def stable_mod_api(sha: str, tag: str, notes: Path, *, target: str | None = None) -> None:
    """Compare to the latest published stable release on `target`, judged by the parent's own sunrise-stage."""
    if break_glass_present():
        raise SystemExit("::error::refused: break-glass releases are disabled")
    actual = train._resolve_target(target) if target is not None else _active_target()
    parsed = train.stable_version(tag)
    if not parsed or parsed[0] != actual:
        raise SystemExit(f"::error::refused: {tag} is not a stable tag on {actual}")
    target, version = parsed
    parent = stable_parent(tag, verify=True, target=actual)
    if wrong := stable_step(tag, parent):
        raise SystemExit(f"::error::refused: {wrong}")
    if parent is None:
        with notes.open("a", encoding="utf-8") as out:
            out.write("\n### Changed mixin targets\n\nNo earlier stable release to compare.\n")
        return
    old_tag, old_sha = parent.tag, parent.sha
    old_version = train.stable_version(old_tag)[1]
    same_line = old_version[0] == version[0]
    if same_line:
        require_stable_lineage(sha, tag, old_sha, old_tag)
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        before, after = work / "before.json", work / "after.json"
        old_content, old_functions = stable_sdk_inputs(old_sha, before if same_line else None)
        new_content, new_functions = stable_sdk_inputs(sha, after if same_line else None)
        if same_line:
            report = work / "diff.json"
            published = {}
            for name, file in ((old_tag, before), (tag, after)):
                published[name] = signed_surface(name, file.read_bytes())
            # No candidate code judges the candidate: the parent's own sunrise-stage, built from the parent's tree
            # alone, exports both trees and diffs them. Its export of the parent must be the parent's signed surface.
            stage = parent_stage(old_sha, work)
            exported = {}
            for name, commit in (("parent", old_sha), ("candidate", sha)):
                tree, out = work / f"{name}-tree", work / f"{name}.json"
                unpack(commit, tree)
                done = subprocess.run([stage, "surface", str(tree), str(out)], cwd=work, env=isolated_env(),
                                      capture_output=True, text=True)
                if done.returncode:
                    raise SystemExit(f"::error::refused: {old_tag}'s sunrise-stage cannot export {name} {commit}: "
                                     f"{done.stderr.strip()}")
                exported[name] = json.loads(out.read_bytes())
            if canonical_surface(exported["parent"]) != canonical_surface(published[old_tag]):
                raise SystemExit(f"::error::refused: {old_tag}'s own sunrise-stage does not export its published "
                                 "surface.json from its tree")
            # Both files are plain SDK surfaces: no native internals, loops, or change-note waivers.
            subprocess.run([stage, "surface-diff", str(work / "parent.json"), str(work / "candidate.json"), "--json",
                            str(report)], cwd=work, env=isolated_env(), check=True)
            verdict = json.loads(report.read_text())["verdict"]
            minor = old_version[1] != version[1]
            allowed = {"identical", "additive"} if minor else {"identical"}
            problems = []
            if verdict not in allowed:
                problems.append(f"mod API is {verdict} (see the changed records above)")
            if old_content != new_content:
                problems.append(f"content_api changed from {old_content!r} to {new_content!r}")
            # The signed surface.json is what modders build against, written by the candidate's own exporter. The
            # parent's tool reads it as the SDK's readers do, refusing a stored hash its contract doesn't give
            # (surface-read), and diffs it against its own export of the candidate's tree: the step allows what it
            # allows there too. A minor's exporter may add records, fields and collections the parent's reader
            # doesn't know, but every record the parent's tool exports must read back with each known field equal
            # (the diff trusts an unchanged hash, and some fields are outside it). A patch's is that export exactly,
            # whatever the order of its lists.
            signed, export = published[tag], exported["candidate"]
            known = work / "signed-known.json"
            read = subprocess.run([stage, "surface-read", str(after), str(known)], cwd=work, env=isolated_env(),
                                  capture_output=True, text=True)
            if not read.returncode:
                read = subprocess.run([stage, "surface-diff", str(work / "candidate.json"), str(after), "--json",
                                       str(work / "signed-diff.json")], cwd=work, env=isolated_env(),
                                      capture_output=True, text=True)
            if read.returncode:
                problems.append(f"the parent's tool cannot read the signed {SDK_SURFACE} for {tag}: "
                                f"{read.stderr.strip()}")
            else:
                if (read_as := json.loads((work / "signed-diff.json").read_text())["verdict"]) not in allowed:
                    problems.append(f"the parent's tool reads the signed {SDK_SURFACE} for {tag} as {read_as} "
                                    "against its export of the candidate's tree")
                entries = surface_entries(json.loads(known.read_bytes()))
                if changed := sorted(key for key, record in surface_entries(export).items()
                                     if entries.get(key) != record):
                    problems.append(f"the signed {SDK_SURFACE} for {tag} changes or lacks {len(changed)} records the "
                                    "parent's tool exports from its tree: " + ", ".join(changed[:5]))
            if signed.get("engine_items"):
                problems.append(f"the signed {SDK_SURFACE} for {tag} lists native internals, which an SDK surface "
                                "never holds")
            if signed.get("schema") != export.get("schema"):
                problems.append(f"the signed {SDK_SURFACE} for {tag} has schema {signed.get('schema')!r}, the parent "
                                f"tool's export {export.get('schema')!r}")
            if not minor and canonical_surface(signed) != canonical_surface(export):
                problems.append(f"the signed {SDK_SURFACE} for {tag} is not what the parent's tool exports from its "
                                "tree")
            if problems:
                step = "minor" if minor else "patch"
                raise SystemExit(f"::error::refused: {tag} is a {step} release after {old_tag}: {'; '.join(problems)}")
    append_mixin_notes(notes, tag, old_tag, old_functions, new_functions)


def reserve_stable_tag(sha: str, tag: str, *, target: str | None = None) -> None:
    """Right before a stable release is created, re-verify release head, parent, step and reserve `tag`."""
    if target is not None:
        train.require_ref(os.environ.get("GITHUB_REF", ""), "stable", target=target)
    else:
        train.require_ref(os.environ.get("GITHUB_REF", ""), "stable")
    if break_glass_present():
        raise SystemExit("::error::refused: break-glass releases are disabled")
    if os.environ.get("RELEASES_PAUSED") == "1":
        raise SystemExit("::error::refused: RELEASES_PAUSED=1 — cannot publish stable release while releases are paused")
    actual = train._resolve_target(target) if target is not None else _active_target()
    found = train.stable_version(tag)
    if not found or found[0] != actual:
        raise SystemExit(f"::error::refused: {tag} is not a stable tag on {actual}")
    head = train.release_head(sha, daily=True, target=actual) if target is not None else train.release_head(sha, daily=True)
    if head != sha:
        raise SystemExit(f"::error::refused: {sha} is no longer the approved release head")
    tags = train.origin_tags()
    # The parent the pick judged it against and its version step again; its surface was checked by the stable-mod-api
    # step just before this.
    parent = stable_parent(tag, verify=True, target=actual)
    found = (parent.tag, parent.sha) if parent else ("", "")
    if found != (os.environ.get("PARENT_TAG", ""), os.environ.get("PARENT_SHA", "")):
        raise SystemExit(f"::error::refused: the parent release changed since the pick ({parent})")
    if wrong := stable_step(tag, parent):
        raise SystemExit(f"::error::refused: {wrong}")
    there = tags.get(tag)
    if there and there != sha:
        raise SystemExit(f"::error::refused: the tag {tag} already names {there}, not {sha}")
    train.next_stable_tag(tags, target=actual, version=tag.split("-", 1)[1], own=tag if there else "")
    if there:
        print(f"`{tag}` already names {sha[:9]}")
        return
    created = subprocess.run(["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/git/refs", "-f",
                              f"ref=refs/tags/{tag}", "-f", f"sha={sha}"], capture_output=True, text=True)
    if created.returncode:
        # Made by someone else since the lookup: only the same commit is acceptable.
        if train.origin_commit(f"refs/tags/{tag}") != sha:
            raise SystemExit(f"::error::refused: could not create {tag} at {sha}: {created.stderr.strip()}")
    print(f"tagged {sha[:9]} `{tag}`")


def rotate(tag: str | None = None) -> None:
    """Rotate rolling `tag` (`nightly` or `nightly-<mc>`) to `<tag>-<date>`, leaving other lines untouched."""
    if os.environ.get("RELEASES_PAUSED") == "1" and os.environ.get("FORCE") != "yes":
        raise SystemExit(
            "::error::refused: RELEASES_PAUSED=1 — cannot rotate/publish nightly while releases are paused "
            "(pass force=true to override)"
        )
    if tag is None:
        rolling_tag = train.channel_tag("nightly", _active_target())
    else:
        if not train.NIGHTLY_ROLLING_RE.fullmatch(tag):
            raise SystemExit(f"::error::refused: --tag must be nightly or nightly-<mc>, not {tag!r}")
        rolling_tag = tag
    current = gh("release", "view", rolling_tag, "--json", "name,assets", check=False)
    if not current:
        return
    current_doc = json.loads(current)
    if has_recovery_asset(current_doc.get("assets", [])):
        _refuse_recovery_wal(rolling_tag)
    m = TITLE_DATE.search(current_doc["name"])
    date_str = m.group(2) if m else str(dt.date.today() - dt.timedelta(days=1))
    dated = f"{rolling_tag}-{date_str}"
    existing_dated = gh("release", "view", dated, "--json", "tagName,assets", check=False)
    if existing_dated:
        dated_doc = json.loads(existing_dated)
        if has_recovery_asset(dated_doc.get("assets", [])):
            _refuse_recovery_wal(dated)
        gh("release", "delete", dated, "--cleanup-tag", "--yes")  # a second nightly the same day replaces the first
    gh("release", "edit", rolling_tag, "--tag", dated)
    gh("api", "-X", "DELETE", f"repos/{os.environ['GITHUB_REPOSITORY']}/git/refs/tags/{rolling_tag}", check=False)
    print(f"{rolling_tag} -> {dated}")


def stale(tags: list[dict], today: dt.date, days: int, *, tag: str | None = None) -> list[str]:
    """Dated nightly pre-releases older than `days` for rolling `tag` (default legacy `nightly`), never other lines."""
    if tag is not None:
        matched_rolling = train.NIGHTLY_ROLLING_RE.fullmatch(tag)
        if not matched_rolling:
            raise SystemExit(f"::error::refused: --tag must be nightly or nightly-<mc>, not {tag!r}")
        wanted_mc = matched_rolling.group(1)
    else:
        wanted_mc = None
    allowed_mcs = {None, train.LEGACY_GAME_LINE} if wanted_mc == train.LEGACY_GAME_LINE else {wanted_mc}
    cutoff = today - dt.timedelta(days=days)
    return [r["tagName"] for r in tags if r["isPrerelease"] and (m := DATED.match(r["tagName"]))
            and m.group(1) in allowed_mcs and dt.date.fromisoformat(m.group(2)) < cutoff]


def prune(days: int, *, tag: str | None = None) -> None:
    rolling_tag = train.channel_tag("nightly", _active_target()) if tag is None else tag
    tags = json.loads(gh("release", "list", "--limit", "200", "--json", "tagName,isPrerelease"))
    for dated_tag in stale(tags, dt.datetime.now(dt.timezone.utc).date(), days, tag=rolling_tag):
        try:
            require_no_recovery_wal(dated_tag)
        except SystemExit as err:
            print(f"::warning::skipping prune of {dated_tag}: {err}")
            continue
        gh("release", "delete", dated_tag, "--cleanup-tag", "--yes")
        print(f"deleted {dated_tag}")


DEV = re.compile(rf"^dev-(?:({_MC})-)?(\d{{4}}-\d{{2}}-\d{{2}})-[0-9a-f]{{7,40}}$", re.ASCII)


def stale_dev_builds(tags: list[dict], today: dt.date, days: int, *, target: str | None = None) -> list[str]:
    """Dev pre-releases older than `days`, keeping the newest published Dev independently per MC line."""
    if target is not None and not train.MC_VERSION_RE.fullmatch(target):
        raise SystemExit(f"::error::refused: --target must be a Minecraft version, not {target!r}")
    by_line: dict[str, list[tuple[str, str]]] = {}
    for r in tags:
        if not r["isPrerelease"] or r.get("isDraft"):
            continue
        m = DEV.match(r["tagName"])
        if not m:
            continue
        line = m.group(1) or train.LEGACY_GAME_LINE
        if target is not None and line != target:
            continue
        by_line.setdefault(line, []).append((r["tagName"], m.group(2)))
    cutoff = today - dt.timedelta(days=days)
    doomed: list[str] = []
    for entries in by_line.values():
        newest = max(entries, key=lambda item: item[1])[0]
        for tag_name, date_str in entries:
            if tag_name != newest and dt.date.fromisoformat(date_str) < cutoff:
                doomed.append(tag_name)
    return doomed


def prune_dev(days: int, *, target: str | None = None) -> None:
    tags = json.loads(gh("release", "list", "--limit", "200", "--json", "tagName,isPrerelease,isDraft"))
    for tag in stale_dev_builds(tags, dt.datetime.now(dt.timezone.utc).date(), days, target=target):
        try:
            require_no_recovery_wal(tag)
        except SystemExit as err:
            print(f"::warning::skipping prune of {tag}: {err}")
            continue
        gh("release", "delete", tag, "--cleanup-tag", "--yes")
        print(f"deleted {tag}")


BUILD = re.compile(rf"^nightly/build-(?:({_MC})-)?(\d{{4}}-\d{{2}}-\d{{2}})-(\d+)$", re.ASCII)


def stale_builds(branches: dict[str, str], published: set[str], today: dt.date, days: int,
                 *, target: str | None = None) -> list[str]:
    """Build branches older than `days`, keeping the newest per MC line and any published nightly's commit."""
    if target is not None and not train.MC_VERSION_RE.fullmatch(target):
        raise SystemExit(f"::error::refused: --target must be a Minecraft version, not {target!r}")
    by_line: dict[str, dict[str, tuple[str, str, int]]] = {}
    for name, sha in branches.items():
        m = BUILD.match(name)
        if not m:
            continue
        line = m.group(1) or train.LEGACY_GAME_LINE
        if target is not None and line != target:
            continue
        by_line.setdefault(line, {})[name] = (sha, m.group(2), int(m.group(3)))
    cutoff = today - dt.timedelta(days=days)
    doomed: list[str] = []
    for line_builds in by_line.values():
        newest = max(line_builds, key=lambda name: (line_builds[name][1], line_builds[name][2]))
        for name, (sha, date_str, _) in line_builds.items():
            if name != newest and sha not in published and dt.date.fromisoformat(date_str) < cutoff:
                doomed.append(name)
    return sorted(doomed)


def remote_refs(pattern: str) -> dict[str, str]:
    """origin's refs matching `pattern`: short name -> commit (annotated tags peeled)."""
    refs: dict[str, str] = {}
    for line in git("ls-remote", "origin", pattern).splitlines():
        sha, ref = line.split("\t", 1)
        name = ref.removeprefix("refs/heads/").removeprefix("refs/tags/")
        if name.endswith("^{}"):
            refs[name[:-3]] = sha  # the peeled commit wins over the tag object
        else:
            refs.setdefault(name, sha)
    return refs


def prune_builds(days: int, *, target: str | None = None) -> None:
    """Deletes old nightly/build-* branches on origin, protecting commits of every rolling and dated nightly."""
    branches = remote_refs("refs/heads/nightly/build-*")
    tags = {name: sha for name, sha in remote_refs("refs/tags/nightly*").items()
            if train.NIGHTLY_ROLLING_RE.fullmatch(name) or DATED.match(name)}
    today = dt.datetime.now(dt.timezone.utc).date()
    doomed = stale_builds(branches, set(tags.values()), today, days, target=target)
    for name in doomed:
        gh("api", "-X", "DELETE", f"repos/{os.environ['GITHUB_REPOSITORY']}/git/refs/heads/{name}")
        print(f"- deleted `{name}` ({branches[name][:7]})")
    print(f"{len(doomed)} of {len(branches)} nightly/build-* branches deleted (kept: the newest, the published "
          f"nightlies' and the last {days} days')")


def keep_source(sha: str, today: str) -> None:
    """Tags the published nightly's commit for good (source_tag); a rerun of the same build finds it there."""
    tag = source_tag(today, sha)
    there = remote_refs(f"refs/tags/{tag}").get(tag)
    if there == sha:
        print(f"`{tag}` already names {sha[:7]}")
        return
    if there:
        raise SystemExit(f"`{tag}` names {there[:7]}, not {sha[:7]}")
    gh("api", f"repos/{os.environ['GITHUB_REPOSITORY']}/git/refs", "-f", f"ref=refs/tags/{tag}", "-f", f"sha={sha}")
    print(f"tagged {sha[:7]} `{tag}`")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    picker = sub.add_parser("pick")
    picker.add_argument("--force", action="store_true")
    picker.add_argument("--kind", choices=["nightly", "dev", "stable"], default="nightly")
    rot = sub.add_parser("rotate")
    rot.add_argument("--tag", default=None)
    verify_head = sub.add_parser("verify-nightly-head")
    verify_head.add_argument("sha")
    verify_head.add_argument("--target", default=None)
    verify_head.add_argument("--exception", default="")
    check_rec = sub.add_parser("check-no-recovery")
    check_rec.add_argument("tag", nargs="?", default="")
    check_rec.add_argument("--id", dest="release_id", type=int, default=None)
    require = sub.add_parser("require-sdk")
    require.add_argument("sha")
    require.add_argument("--draft", action="store_true", help="a draft sdk-<sha> counts (a Dev build's)")
    require.add_argument("--without-macos", action="store_true")
    ready = sub.add_parser("sdk-ready")
    ready.add_argument("sha")
    ready.add_argument("--draft", action="store_true")
    complete_meta = sub.add_parser("sdk-complete-meta")
    complete_meta.add_argument("sha")
    idx_match = sub.add_parser("sdk-index-match")
    idx_match.add_argument("sha")
    idx_match.add_argument("game_path", type=Path)
    idx_match.add_argument("sdk_path", type=Path)
    dl_by_id = sub.add_parser("download-release-by-id")
    dl_by_id.add_argument("release_id", type=int)
    dl_by_id.add_argument("dest", type=Path)
    dl_by_id.add_argument("--expect-tag")
    dl_by_id.add_argument("--pattern", action="append", default=[])
    ul_by_id = sub.add_parser("upload-release-by-id")
    ul_by_id.add_argument("release_id", type=int)
    ul_by_id.add_argument("--expect-tag")
    ul_by_id.add_argument("--label", action="append", default=[])
    ul_by_id.add_argument("--no-recovery", action="store_true")
    ul_by_id.add_argument("--resume-recovery", action="store_true")
    ul_by_id.add_argument("files", nargs="*", type=Path)
    recover = sub.add_parser("recover-release")
    recover.add_argument("folder", type=Path)
    recover.add_argument("--release-id", type=int, required=True)
    recover.add_argument("--tag", required=True)
    recover.add_argument("--sign-for")
    recover.add_argument("--also-for")
    recover.add_argument("--only", action="append", default=[])
    recover.add_argument("--publishing", action="store_true")
    merge_idx = sub.add_parser("merge-macos-index")
    merge_idx.add_argument("sha")
    merge_idx.add_argument("existing_path", type=Path)
    merge_idx.add_argument("generated_path", type=Path)
    merge_idx.add_argument("out", type=Path)
    retained = sub.add_parser("verify-retained")
    retained.add_argument("existing_dir", type=Path)
    retained.add_argument("dist_dir", type=Path)
    retained.add_argument("names", nargs="*")
    reserve = sub.add_parser("reserve-stable-tag")
    reserve.add_argument("sha")
    reserve.add_argument("tag")
    sub.add_parser("sdk-archives")
    assets_cmd = sub.add_parser("sdk-assets")
    assets_cmd.add_argument("--without-macos", action="store_true")
    index = sub.add_parser("sdk-index")
    index.add_argument("sha")
    index.add_argument("out", type=Path)
    index.add_argument("--without-macos", action="store_true")
    previous = sub.add_parser("sdk-previous")
    previous.add_argument("sha")
    previous.add_argument("out", type=Path)
    body = sub.add_parser("sdk-body")
    body.add_argument("index", type=Path)
    body.add_argument("out", type=Path)
    body.add_argument("--previous-surface", type=Path, help="the previous SDK's surface.json, for the hook versions")
    body.add_argument("--surface", type=Path, help="this SDK's surface.json, for the hook versions")
    sums = sub.add_parser("verify-sums")
    sums.add_argument("--tag", required=True)
    sums.add_argument("--signature", default="SHA256SUMS.sig")
    sums.add_argument("--only", action="append", default=[])
    sums.add_argument("--key", action="append")
    sums.add_argument("--publishing", action="store_true")
    sums.add_argument("folder", type=Path)
    stable_api = sub.add_parser("stable-mod-api")
    stable_api.add_argument("sha")
    stable_api.add_argument("tag")
    stable_api.add_argument("notes", type=Path)
    prune_cmd = sub.add_parser("prune")
    prune_cmd.add_argument("--days", type=int, default=7)
    prune_cmd.add_argument("--tag", default=None)
    prune_dev_cmd = sub.add_parser("prune-dev")
    prune_dev_cmd.add_argument("--days", type=int, default=7)
    prune_dev_cmd.add_argument("--target", default=None)
    prune_builds_cmd = sub.add_parser("prune-builds")
    prune_builds_cmd.add_argument("--days", type=int, default=7)
    prune_builds_cmd.add_argument("--target", default=None)
    parse_tag_cmd = sub.add_parser("parse-release-tag")
    parse_tag_cmd.add_argument("--kind", required=True, choices=["dev", "nightly", "stable"])
    parse_tag_cmd.add_argument("--tag", required=True)
    parse_tag_cmd.add_argument("--target", default=None)
    parse_tag_cmd.add_argument("--date", default="")
    parse_tag_cmd.add_argument("--short", default="")
    parse_tag_cmd.add_argument("--commit", default="")
    parse_tag_cmd.add_argument("--version", default="")
    keep = sub.add_parser("keep-source")
    keep.add_argument("sha")
    keep.add_argument("date")
    args = ap.parse_args()
    if args.cmd == "pick":
        if args.kind == "dev":
            pick_dev()
        elif args.kind == "stable":
            pick_stable()
        else:
            pick(args.force)
    elif args.cmd == "require-sdk":
        require_sdk(args.sha, args.draft, allow_without_macos=True if args.without_macos else None)
    elif args.cmd == "sdk-ready":
        if not sdk_ready(args.sha, drafts=args.draft):
            sys.exit(1)
    elif args.cmd == "sdk-complete-meta":
        if not sdk_complete_meta(args.sha, repo=os.environ.get("GITHUB_REPOSITORY") or "sunrise-org/sunrise"):
            sys.exit(1)
    elif args.cmd == "sdk-index-match":
        sdk_index_match(args.sha, args.game_path.read_bytes(), args.sdk_path.read_bytes())
    elif args.cmd == "download-release-by-id":
        rel = download_release_by_id(
            args.release_id, args.dest, patterns=tuple(args.pattern), expect_tag=args.expect_tag,
            repo=os.environ.get("GITHUB_REPOSITORY") or "sunrise-org/sunrise",
        )
        print(json.dumps({k: rel.get(k) for k in ("id", "tag_name", "draft", "target_commitish")}, separators=(",", ":")))
    elif args.cmd == "upload-release-by-id":
        parsed_labels: dict[str, str] = {}
        for item in args.label:
            name, sep, text = item.partition("=")
            if not sep or not name or not text:
                raise SystemExit(f"::error::--label must be in 'name=Label text' format, got {item!r}")
            parsed_labels[_safe_asset_name(name)] = text
        upload_release_by_id(
            args.release_id, args.files, expect_tag=args.expect_tag,
            labels=parsed_labels or None, recovery_bundle=not args.no_recovery,
            resume_recovery=args.resume_recovery,
            repo=os.environ.get("GITHUB_REPOSITORY") or "sunrise-org/sunrise",
        )
    elif args.cmd == "recover-release":
        recovered = recover_release_dir(
            args.folder, args.release_id, args.tag,
            sign_for=args.sign_for, also_for=args.also_for,
            only=args.only, publishing=args.publishing,
        )
        print("recovered" if recovered else "clean")
    elif args.cmd == "merge-macos-index":
        args.out.write_bytes(
            merge_macos_sdk_index(args.sha, args.existing_path.read_bytes(), args.generated_path.read_bytes())
        )
    elif args.cmd == "verify-retained":
        verify_retained(args.existing_dir, args.dist_dir, args.names)
    elif args.cmd == "reserve-stable-tag":
        reserve_stable_tag(args.sha, args.tag)
    elif args.cmd == "sdk-archives":
        print("\n".join(SDK_ARCHIVES))
    elif args.cmd == "sdk-assets":
        print("\n".join(SDK_CORE_ASSETS if args.without_macos else SDK_ASSETS))
    elif args.cmd == "sdk-index":
        args.out.write_bytes(published_index(args.sha, allow_without_macos=True if args.without_macos else None))
    elif args.cmd == "sdk-body":
        surfaces = (json.loads(args.previous_surface.read_text()), json.loads(args.surface.read_text())) \
            if args.previous_surface and args.surface else (None, None)
        args.out.write_text(sdk_body(json.loads(args.index.read_text()), *surfaces))
    elif args.cmd == "sdk-previous":
        if build := previous_sdk(args.sha):
            args.out.write_bytes(released(build, SDK_SURFACE))
            print(build)
    elif args.cmd == "verify-sums":
        verify_sums(args.folder, args.tag, args.only, args.signature, args.key, args.publishing)
    elif args.cmd == "stable-mod-api":
        if not train.FULL_SHA.fullmatch(args.sha):
            stable_api.error("sha must be a full lowercase commit SHA")
        stable_mod_api(args.sha, args.tag, args.notes)
    elif args.cmd == "rotate":
        rotate(tag=args.tag)
    elif args.cmd == "verify-nightly-head":
        verify_nightly_head(args.sha, target=args.target, exception=args.exception)
    elif args.cmd == "check-no-recovery":
        if not args.tag and args.release_id is None:
            check_rec.error("requires <tag> or --id <release_id>")
        require_no_recovery_wal(
            args.tag,
            release_id=args.release_id,
            repo=os.environ.get("GITHUB_REPOSITORY") or "sunrise-org/sunrise",
        )
    elif args.cmd == "prune-builds":
        prune_builds(args.days, target=args.target)
    elif args.cmd == "prune-dev":
        prune_dev(args.days, target=args.target)
    elif args.cmd == "parse-release-tag":
        parsed = train.parse_release_tag(
            args.kind, args.tag, target=args.target, date=args.date,
            short=args.short, commit=args.commit, version=args.version,
        )
        for key, value in parsed.items():
            print(f"{key}={value}")
        if os.environ.get("GITHUB_OUTPUT"):
            output(**parsed)
    elif args.cmd == "keep-source":
        keep_source(args.sha, args.date)
    else:
        prune(args.days, tag=args.tag)


if __name__ == "__main__":
    main()
