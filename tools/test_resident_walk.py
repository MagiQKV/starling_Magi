#!/usr/bin/env python3
"""Run and verify the resident-walk oracle suite against raw entity storage.

Runs the in-crate witnesses in `resident_walk_tests` serially and verifies that each selected witness
ran and passed. `--verify-manifest` checks source, daily policy rows
and the manifest without invoking Cargo or prepared resources.
"""

import argparse
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
MODULE_PREFIX = "game::server_side::resident_walk_tests::"
TESTS_FILE = ROOT / "crates/sunrise-gameplay/src/game/entities/resident_walk_tests.rs"
DAILY_FILE = ROOT / "tools/ci/ignored-tests/daily-sunrise-gameplay-resident-walk.txt"

WITNESSES = (
    (
        "all_bound_families_and_actors_match_raw_storage_oracle",
        "Missing family, duplicate row, dragon parts/unbound vectors leaking, stamp or journal mutation, TableBusy/AbsentDimension",
    ),
    (
        "callback_vetoed_admission_and_provisional_probe_inside_callback",
        "Provisional admission leaking into walk_all, callback-vetoed mob remaining resident, detached candidate missing or leaked",
    ),
    (
        "exceptional_owners_and_passenger_tree_match_oracle",
        "Off-level refused admission, removed vehicle retention/release, Arriving::Pearl vs Arriving::Live duplication, passenger tree",
    ),
    (
        "lent_mob_and_nested_lift_report_taken_not_resident_and_preserve_spawn_availability",
        "Lent mob reported as resident/present or dropped from walk_all, visitor called for Taken row, spawn in lifted owner marked Taken",
    ),
    (
        "open_transaction_removal_and_rollback_keep_membership_truthful",
        "Open-transaction removal leaking into walk_all, abort failing to restore ordered membership, commit leaving stale row",
    ),
    (
        "parked_level_oracle_matches_without_swapping_and_isolates_dimensions",
        "Parked level missing or swapping active dimension, cross-dimension leakage, loaded empty vs AbsentDimension confusion",
    ),
    (
        "pending_zero_id_row_stays_ordered_and_promotes_without_duplication",
        "Zero-ID row missing or misclassified, pending loan misclassified, duplicate or reordered row after Spawned promotion",
    ),
    (
        "policy_routes_match_production_predicates_across_subtypes_and_states",
        "Wrong turn/save/pairing/hook/ticking route across OtherEntity/Breath/Projectile/General/Guest subtypes, guest swap aliasing",
    ),
    (
        "recorded_ticks_of_small_scene_match_oracle_every_tick",
        "Tick-boundary drift, non-ticking chunk entity dropped from walk_all, stale entries or counter/stamp advance across ticks",
    ),
    (
        "twelve_family_restriction_matches_legacy_join_order_walk_and_survives_spawns_first_restore",
        "Twelve-family drift vs legacy walk_in_join_order, wrong order after SpawnsFirst restore",
    ),
)

TEST_RESULT_RE = re.compile(r"^test (\S+) \.\.\. (ok|FAILED|ignored)$")


def parse_rust_tests(path: Path) -> dict[str, set[str]]:
    lines = path.read_text(encoding="utf-8").splitlines()
    found: dict[str, set[str]] = {}
    attrs: list[str] = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("#["):
            attrs.append(stripped)
            continue
        match = re.match(r"^fn\s+([A-Za-z0-9_]+)\s*\(", stripped)
        if match:
            name = match.group(1)
            if "#[test]" in attrs:
                found[name] = set(attrs)
            attrs.clear()
        elif stripped and not stripped.startswith("//"):
            attrs.clear()
    return found


def parse_daily_rows(path: Path) -> list[str]:
    rows = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        line = raw.split(" # ", 1)[0].strip()
        if not line or line.startswith("#"):
            continue
        fields = line.split()
        if len(fields) != 5 or fields[0] != "sunrise-gameplay" or fields[2:5] != ["lib", "daily", "resources"]:
            raise SystemExit(f"{path}: malformed daily row: {raw}")
        rows.append(fields[1])
    return rows


def verify_manifest() -> int:
    rust_tests = parse_rust_tests(TESTS_FILE)
    expected_names = [name for name, _ in WITNESSES]
    if sorted(expected_names) != expected_names:
        raise SystemExit("WITNESSES must stay sorted alphabetically")
    missing_in_rust = sorted(set(expected_names) - set(rust_tests))
    extra_in_rust = sorted(set(rust_tests) - set(expected_names))
    if missing_in_rust or extra_in_rust:
        raise SystemExit(
            f"manifest mismatch with {TESTS_FILE}: missing={missing_in_rust} extra={extra_in_rust}"
        )
    for name, attrs in sorted(rust_tests.items()):
        if '#[ignore = "daily"]' not in attrs:
            raise SystemExit(f"{TESTS_FILE}: test `{name}` is missing #[ignore = \"daily\"]")
        if "#[inline(always)]" not in attrs:
            raise SystemExit(f"{TESTS_FILE}: test `{name}` is missing #[inline(always)]")

    daily_paths = parse_daily_rows(DAILY_FILE)
    expected_paths = [f"{MODULE_PREFIX}{name}" for name in expected_names]
    if daily_paths != expected_paths:
        raise SystemExit(
            f"{DAILY_FILE} does not match sorted manifest:\n"
            f"  got:      {daily_paths}\n"
            f"  expected: {expected_paths}"
        )
    print(f"OK: {len(expected_names)} witnesses aligned across source, daily rows, and runner")
    return 0


def resolve_resources(explicit: str | None) -> Path | None:
    candidate = explicit or os.environ.get("SUNRISE_TEST_RESOURCES")
    if not candidate:
        return None
    root = Path(candidate).expanduser().resolve()
    if not root.is_dir():
        raise SystemExit(f"Prepared resource directory not found: {root}")
    return root


def run_suite(cargo_cmd: list[str], resources: Path | None, only: str | None) -> int:
    selected = [
        name for name, _ in WITNESSES if only is None or only in name
    ]
    if not selected:
        raise SystemExit(f"No witness matched --only {only!r}")

    env = os.environ.copy()
    if resources is not None:
        env["SUNRISE_TEST_RESOURCES"] = str(resources)

    filters = [f"{MODULE_PREFIX}{name}" for name in selected]
    command = [
        *cargo_cmd,
        "test",
        "-p",
        "sunrise-gameplay",
        "--lib",
        "--",
        *filters,
        "--exact",
        "--ignored",
        "--test-threads=1",
    ]
    result = subprocess.run(command, cwd=ROOT, env=env, text=True, capture_output=True)
    sys.stdout.write(result.stdout)
    sys.stderr.write(result.stderr)

    outcomes: dict[str, str] = {}
    for line in result.stdout.splitlines():
        match = TEST_RESULT_RE.match(line.strip())
        if match:
            outcomes[match.group(1)] = match.group(2)

    missing = []
    failed = []
    for name in selected:
        full = f"{MODULE_PREFIX}{name}"
        status = outcomes.get(full)
        if status is None:
            missing.append(full)
        elif status != "ok":
            failed.append((full, status))

    if result.returncode != 0 or missing or failed:
        raise SystemExit(
            f"resident-walk oracle failed: rc={result.returncode} missing={missing} failed={failed}"
        )
    print(f"PASS: {len(selected)}/{len(selected)} resident-walk oracle witnesses passed (single-threaded)")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--list", action="store_true", help="List witnesses and the mistakes each catches")
    parser.add_argument(
        "--verify-manifest",
        action="store_true",
        help="Check source tests, daily rows, and runner manifest without invoking Cargo",
    )
    parser.add_argument("--resources", help="Prepared vanilla resource root (overrides SUNRISE_TEST_RESOURCES)")
    hz = Path.home() / "hz-dev/hz"
    default_cargo = f"{shlex.quote(str(hz))} cargo" if hz.is_file() else "cargo"
    parser.add_argument("--cargo", default=default_cargo, help="Cargo command (e.g. '/home/umceko/hz-dev/hz cargo')")
    parser.add_argument("--only", help="Substring filter over witness names")
    args = parser.parse_args()

    if args.list:
        for name, catches in WITNESSES:
            print(f"{name}\n  catches: {catches}")
        return 0
    if args.verify_manifest:
        return verify_manifest()

    verify_manifest()
    resources = resolve_resources(args.resources)
    return run_suite(shlex.split(args.cargo), resources, args.only)


if __name__ == "__main__":
    raise SystemExit(main())
