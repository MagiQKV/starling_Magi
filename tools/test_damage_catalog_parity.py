#!/usr/bin/env python3
"""Compare damage resource decoding with the pinned Java DamageType codec."""
import argparse
import hashlib
import itertools
from decimal import Decimal, localcontext
import struct
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness


def snapshot_tests(build):
    """Run the prepared-resource hurt, landing, world lifetime and wire cases.

    One Cargo run per package: sunrise-sim's lib test, then the gameplay and sunrise-client fixtures from their own
    binary (lab.parity_fixtures()), never the sunrise-client lib test, whose rustc a parity runner cannot hold (#4896)."""
    stdout = ""
    # Tests that run their cases in child processes (native_entity_refs::tests::run_fresh_cases) pass the
    # prepared resources down by this variable; the scratch homes keep the runs out of a player's folders.
    env = lab.game_env(SUNRISE_TEST_RESOURCES=lab.RESOURCES.resolve())
    # Written out whole: CI's named-harness step finds the lib tests to build first by these literal arguments.
    for name, command in (
        ("snapshot-tests-sim",
         ["cargo", "test", "--locked", "-p", "sunrise-sim", "--lib", "datapack_damage_", "--", "--include-ignored"]),
        ("snapshot-tests-fixtures", [lab.parity_fixtures(), "datapack_damage_", "--include-ignored"]),
    ):
        stdout += oracle_harness.run_tests(command, build, name, timeout=3600, env=env)
    passed = re.findall(r"^test (\S*datapack_damage_\S*) \.\.\. ok$", stdout, re.MULTILINE)
    expected = {
        "datapack_damage_new_world_drops_a_removed_resource_root_definition",
        "datapack_damage_initial_snapshot_uses_the_prepared_worlds_features",
        "datapack_damage_uses_custom_identity_armor_fire_and_reloaded_tags",
        "datapack_damage_landing_uses_world_armor_tags_and_exhaustion",
        "datapack_damage_world_open_reuses_the_no_pack_preload",
        "datapack_damage_world_open_replaces_preload_atomically",
        "datapack_damage_unrelated_packs_do_not_load_sync_data_at_open",
        "datapack_damage_lazy_wire_snapshot_survives_reload_before_first_hub",
        "datapack_damage_lazy_wire_load_caches_after_all_packs_are_removed",
        "datapack_damage_registry_reload_keeps_wire_ids_and_reloads_tags_before_future_join",
    }
    assert expected <= {name.rsplit("::", 1)[-1] for name in passed}, f"see {build}/snapshot-tests-*.log"
    return passed


def corpus():
    defaults = dict(message_id="test", scaling="never", exhaustion=0.1)
    yield defaults
    for key in defaults:
        yield {k: v for k, v in defaults.items() if k != key}
    for value in [None, True, 0, "", [], {}, {"message_id": "test"}]:
        yield value
    for message, scaling, exhaustion in itertools.product(
        ["test", "", "with spaces", None, False, 3],
        ["never", "always", "when_caused_by_living_non_player", "ALWAYS", None],
        [-0.0, 0, 0.1, -1, 1e-30, 1e30, 1e100, 1.0000000596046448, "0.1", True, None],
    ):
        yield dict(message_id=message, scaling=scaling, exhaustion=exhaustion)
    for effects, death in itertools.product(
        [None, "hurt", "thorns", "drowning", "burning", "poking", "freezing", "invalid", 1],
        [None, "default", "fall_variants", "intentional_game_design", "invalid", False],
    ):
        yield dict(defaults, effects=effects, death_message_type=death)
    yield dict(defaults, ignored_extension={"value": [1, 2, 3]})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game-dir", type=Path, default=lab.GAME)
    args = parser.parse_args()
    build = lab.LOCAL / "rust-damage-catalog-parity"
    build.mkdir(parents=True, exist_ok=True)
    (build / "report.json").unlink(missing_ok=True)
    source = lab.ROOT / "mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaDamageCatalogOracle.java"
    sources = [source, Path(__file__).resolve(),
               lab.ROOT / "crates/sunrise-world/examples/damage_catalog_probe.rs",
               lab.ROOT / "crates/sunrise-world/src/damage_source.rs",
               lab.ROOT / "crates/sunrise-world/src/damage_source/resources.rs",
               lab.ROOT / "crates/sunrise-sim/src/health/datapack_tests.rs",
               lab.ROOT / "crates/sunrise-sim/src/motion/hurt_tests.rs",
               lab.ROOT / "crates/sunrise-sim/src/motion.rs",
               lab.ROOT / "crates/sunrise-sim/src/landing.rs",
               lab.ROOT / "crates/sunrise-sim/src/lan/data.rs",
               lab.ROOT / "crates/sunrise-gameplay/src/game/network/lan/mod.rs"]
    hashes = {str(p.relative_to(lab.ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sources}
    libraries = sorted((args.game_dir / "libraries/server").rglob("*.jar"))
    jar = args.game_dir / "jars/server-game.jar"
    cp = os.pathsep.join(map(str, [jar, *libraries]))
    subprocess.run(["javac", "-proc:none", "-cp", cp, "-d", str(build), str(source)], check=True)
    cases = list(corpus())
    inputs = "".join(json.dumps(v, separators=(",", ":")) + "\n" for v in cases)
    raw = [
        '{"message_id":"test","scaling":"never","exhaustion":1e400}',
        '{"message_id":"test","scaling":"never","exhaustion":-1e400}',
        '{"message_id":"test","scaling":"never","exhaustion":-0}',
        '{"message_id":"test","message_id":"last","scaling":"never","exhaustion":0.1}',
        '{"message_id":"test","scaling":"never","exhaustion":0.1,"effects":"invalid","effects":null}',
    ]
    # Decimal literals on either side of a float halfway point must be parsed
    # directly to float (an intermediate double rounds these to the midpoint).
    with localcontext() as context:
        context.prec = 200
        for bits in [0x00800000, 0x3f800000, 0x40000000, 0x4b000000, 0x7e000000]:
            lo = struct.unpack(">f", struct.pack(">I", bits))[0]
            hi = struct.unpack(">f", struct.pack(">I", bits + 1))[0]
            mid = (Decimal.from_float(lo) + Decimal.from_float(hi)) / 2
            for value in [mid, mid + (Decimal.from_float(hi) - Decimal.from_float(lo)) / Decimal(10**20)]:
                raw.append('{"message_id":"test","scaling":"never","exhaustion":' + str(value) + '}')
    cases.extend(json.loads(value) for value in raw)
    inputs += "".join(value + "\n" for value in raw)
    (build / "inputs.jsonl").write_text(inputs)
    java = subprocess.run(["java", "-cp", str(build) + os.pathsep + cp,
                           "dev.sunriselab.parity.VanillaDamageCatalogOracle"], input=inputs, text=True,
                          capture_output=True, check=True)
    (build / "java.log").write_text(java.stdout + java.stderr)
    subprocess.run(["cargo", "build", "--offline", "-p", "sunrise-world", "--example", "damage_catalog_probe"], cwd=lab.ROOT, check=True)
    probe = lab.cargo_target() / "debug/examples/damage_catalog_probe"
    rust = subprocess.run([str(probe)], input=inputs, text=True, capture_output=True, check=True)
    (build / "rust.jsonl").write_text(rust.stdout)
    expected = [json.loads(line) for line in java.stdout.splitlines() if line.startswith(("[\"", "false"))]
    actual = [json.loads(line) for line in rust.stdout.splitlines()]
    assert len(expected) == len(actual) == len(cases), (len(expected), len(actual), len(cases))
    for i, (want, got) in enumerate(zip(expected, actual)):
        assert want == got, (i, cases[i], want, got)
    snapshots = snapshot_tests(build)
    assert hashes == {str(p.relative_to(lab.ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in sources}, "source changed during comparison"
    report = {"schema": 1, "sources_sha256": hashes, "server_game_sha256": hashlib.sha256(jar.read_bytes()).hexdigest(), "minecraft": lab.VERSION, "cases": len(cases), "pass": True,
              "snapshot_tests": snapshots,
              "scope": "Actual DamageType.DIRECT_CODEC acceptance, defaults, enum values, exhaustion float bits and NbtOps float/default-field encoding; prepared-resource player hurt, landing, world lifetime, preload and wire snapshot regressions also run."}
    (build / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"Damage resource codec parity passed: {len(cases)} cases")


if __name__ == "__main__":
    main()
