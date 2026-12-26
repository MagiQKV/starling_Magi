#!/usr/bin/env python3
"""Compare villager farming classification with the actual vanilla 26.3 block objects.

Also runs the content-mod farming regressions. Outputs are private dev data, not game resources.
"""
import os
from pathlib import Path

import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness, test_rust_parity as base, test_model_baking_parity as baking


def main():
    build = Path(os.environ.get("SUNRISE_FARMING_PARITY_DIR", lab.LOCAL / "villager-farming-parity"))
    build.mkdir(parents=True, exist_ok=True)
    lock, jars, _ = base.verify_artifacts()
    classes, dependencies, _ = oracle_harness.compile_oracle(
        build, "VanillaVillagerFarmingOracle", jars, baking.client_libraries(), lock["minecraft"]["java_major"])
    expected = build / "vanilla.txt"
    oracle_harness.java_run(build, classes, dependencies, "VanillaVillagerFarmingOracle", [expected], "vanilla")
    env = dict(lab.game_env(), SUNRISE_FARMING_ORACLE=str(expected))
    oracle_harness.run_tests([
        "cargo", "test", "--locked", "-p", "sunrise-sim", "--lib",
        "mobs::villager_brain::farming_tests", "--", "--include-ignored", "--nocapture",
    ], build, "rust", env=env)
    print(f"{len(expected.read_text().splitlines())} vanilla block states match; content-mod farming regressions pass")


if __name__ == "__main__":
    main()
