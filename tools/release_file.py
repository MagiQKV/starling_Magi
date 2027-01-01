#!/usr/bin/env python3
"""Writes sunrise-release.json, the facts a launcher reads from a game build before it runs anything in it.

    python3 tools/release_file.py write --channel nightly --date 2026-11-16 --commit <sha> sunrise-release.json
    python3 tools/release_file.py write --channel dev --date 2026-11-16 --commit <sha> sunrise-release.json
    python3 tools/release_file.py write --channel stable --build 26.3-0.1.0 --date 2026-11-20 --commit <sha> out.json

The contract is docs/api/release-file.md. Values come from the built commit through `git show`, so nothing of the
commit reaches the disk or runs (nightly-build.yml's `pick` job keeps that rule).
"""
from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Callable

ROOT = Path(__file__).resolve().parents[1]

# Bump when a launcher must change to install or run a build; docs/api/release-file.md lists what counts.
CONTRACT = 1
# The oldest launcher that may install a build of this contract.
LAUNCHER_MIN = "1.0.0"
# The first launcher that reads an SDK index listing an asset kind it doesn't know: it skips the kind and refuses only a
# route that needs it. Empty until that launcher is released. A build's SDK lists a kind newer than its launchers
# (`programs`) only once LAUNCHER_MIN reaches it, since every launcher that may install the build reads its sdk.json
# (tools/prebuilt_game.py `lists_programs`).
UNKNOWN_KINDS_LAUNCHER = ""
CHANNELS = ("nightly", "dev", "stable")
MC_VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*))?"
LEGACY_GAME_LINE = "26.3"
# A stable release's build is its tag, `<target>-<semver>` (tools/release_train.py STABLE_TAG).
STABLE_BUILD = rf"({MC_VERSION})-(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
BRANCH_RE = rf"(dev|nightly|release)/({MC_VERSION})"
VERSION_RS = "crates/sunrise-core/src/version.rs"
RUST_VERSION = "tools/ci/rust-version"


def constant(source: str, name: str) -> str:
    """A `pub const NAME: T = value;` from version.rs, as its literal text without quotes."""
    found = re.search(rf"^pub const {name}: [^=]+= (.+);$", source, re.M)
    if not found:
        raise SystemExit(f"{VERSION_RS} has no {name}")
    return found.group(1).strip('"')


def facts(
    read: Callable[[str], str],
    channel: str,
    date: str,
    commit: str,
    build: str = "",
    *,
    branch: str | None = None,
) -> dict:
    """The release file for the build of `commit` on `channel`, reading the commit's files with `read`."""
    if channel not in CHANNELS:
        raise SystemExit(f"--channel takes {' or '.join(CHANNELS)}, not {channel}")
    if not re.fullmatch(r"[0-9a-f]{40}", commit, re.ASCII):
        raise SystemExit(f"--commit takes a full commit id, not {commit}")
    if not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", date, re.ASCII):
        raise SystemExit(f"--date takes YYYY-MM-DD, not {date}")
    version = read(VERSION_RS)
    version_id = constant(version, "VERSION_ID")
    if not re.fullmatch(MC_VERSION, version_id, re.ASCII):
        raise SystemExit(f"{VERSION_RS} VERSION_ID is invalid: {version_id!r}")
    if channel == "stable":
        matched = re.fullmatch(STABLE_BUILD, build, re.ASCII) if build else None
        if not matched or matched.group(1) != version_id:
            raise SystemExit(f"--build takes a release tag matching VERSION_ID {version_id}, not {build!r}")
        resolved_build = build
    else:
        legacy = f"{channel}-{date}-{commit[:7]}"
        versioned = f"{channel}-{version_id}-{date}-{commit[:7]}"
        allowed = (versioned, legacy) if version_id == LEGACY_GAME_LINE else (versioned,)
        if not build:
            resolved_build = legacy if version_id == LEGACY_GAME_LINE else versioned
        elif build in allowed:
            resolved_build = build
        else:
            expected = " or ".join(repr(item) for item in allowed)
            raise SystemExit(f"--build for --channel {channel} must be {expected}, not {build!r}")
    if branch is not None:
        expected_prefix = "release" if channel == "stable" else channel
        matched_branch = re.fullmatch(BRANCH_RE, branch, re.ASCII)
        allowed_main = channel in ("nightly", "dev") and branch == "main"
        if not allowed_main and not (
            matched_branch and matched_branch.group(1) == expected_prefix and matched_branch.group(2) == version_id
        ):
            raise SystemExit(f"--branch for --channel {channel} and VERSION_ID {version_id} is invalid: {branch!r}")
    document = {
        "contract": CONTRACT,
        "launcher_min": LAUNCHER_MIN,
        "channel": channel,
        "build": resolved_build,
        "commit": commit,
        "version_id": version_id,
        "vanilla": constant(version, "VANILLA_VERSION"),
        "protocol": int(constant(version, "PROTOCOL_VERSION")),
        "java_major": int(constant(version, "JAVA_VERSION")),
        "rust": read(RUST_VERSION).strip(),
    }
    if branch is not None:
        document["branch"] = branch
    return document


def git_reader(commit: str) -> Callable[[str], str]:
    def read(path: str) -> str:
        return subprocess.run(["git", "show", f"{commit}:{path}"], cwd=ROOT, check=True, capture_output=True,
                              text=True).stdout
    return read


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    write = commands.add_parser("write", help="write the release file of one build")
    write.add_argument("--channel", required=True, choices=CHANNELS)
    write.add_argument(
        "--build",
        default="",
        help="stable tag (26.3-0.1.0) or nightly/dev build ID (<channel>-[<mc>-]<date>-<short commit>)",
    )
    write.add_argument(
        "--branch",
        default=None,
        help="optional release branch, e.g. main, dev/26.4, nightly/26.4, release/26.4.1",
    )
    write.add_argument("--date", required=True, help="the build's date, YYYY-MM-DD (UTC)")
    write.add_argument("--commit", required=True, help="the full id of the commit built")
    write.add_argument("out", type=Path)
    args = parser.parse_args(argv)
    document = facts(git_reader(args.commit), args.channel, args.date, args.commit, args.build, branch=args.branch)
    args.out.write_text(json.dumps(document, indent=2) + "\n", encoding="utf-8")
    print(f"{args.out}: contract {CONTRACT}, {document['build']}, Minecraft {document['version_id']}", file=sys.stderr)


if __name__ == "__main__":
    main()
