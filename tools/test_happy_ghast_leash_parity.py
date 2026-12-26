#!/usr/bin/env python3
"""Compare adult/baby Happy Ghast leash dispatch and forces with pinned vanilla.

A pre-existing path and move-control target expose unwanted close-range navigation
and the elastic-pull callback. Cow cases retain the ordinary six/twelve-block leash.
This checks one leash update, not a rendered flight trajectory.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness
from tools.integration_env import game_environment


def main():
    work = Path(tempfile.mkdtemp(prefix="happy-ghast-leash-", dir=lab.LOCAL))
    env = game_environment(os.environ, work)
    env["JAVA_TOOL_OPTIONS"] = env.get("JAVA_TOOL_OPTIONS", "") + " -Dsunrise.happyGhastLeashReference=true"
    subprocess.run([sys.executable, str(lab.ROOT / "tools/test_command_exec_parity.py"),
                    "--only", "scoreboard", "--reference-only", "--work-dir", str(work)],
                   cwd=lab.ROOT, env=env, check=True)
    reference = work / "happy-ghast-leash-reference.json"
    rows = json.loads(reference.read_text())
    if len(rows) != 36 or sum(r["snapped"] for r in rows) != 7:
        raise SystemExit("vanilla fixture must cover 36 leash cases and seven snapped leads")
    env["SUNRISE_HAPPY_GHAST_LEASH_REFERENCE"] = str(reference)
    env["SUNRISE_TEST_RESOURCES"] = os.environ.get("SUNRISE_TEST_RESOURCES", str(lab.RESOURCES))
    oracle_harness.run_tests(["cargo", "test", "-p", "sunrise-sim", "--lib",
                               "mobs::leash::tests::happy_ghast_leash_dispatch_matches_vanilla",
                               "--", "--exact", "--ignored"], work, "rust", timeout=3600, env=env)
    print("Happy Ghast leash: 36 adult/baby/cow dispatch, threshold and force cases match vanilla")


if __name__ == "__main__":
    main()
