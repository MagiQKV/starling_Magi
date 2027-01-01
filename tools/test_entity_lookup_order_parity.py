#!/usr/bin/env python3
"""Compare residency admission order with the real vanilla EntityLookup.

Covers mixed storage families, removal/re-admission and dimension transfers.
Does not claim saved-world chunk loading order parity.
"""
import json
import os
import subprocess

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness as h


def snapshots(output):
    return [json.loads(line.split('lookup-order: ', 1)[1])
            for line in output.splitlines() if 'lookup-order: ' in line]


def main():
    lock, directory = lab.config()
    manifest, client = lab.import_client(lock, directory)
    libraries = []
    for artifact in lab.client_library_artifacts(manifest):
        if '/natives-' in artifact['path']:
            continue
        libraries.append(lab.import_library(artifact, directory / 'libraries/client'))
    build = lab.LOCAL / 'entity-lookup-order'
    build.mkdir(parents=True, exist_ok=True)
    classes, dependencies, _ = h.compile_oracle(
        build, 'VanillaEntityLookupOrderOracle', {'client': client}, libraries,
        lock['minecraft']['java_major'])
    vanilla = subprocess.check_output([
        'java', '-cp', str(classes) + os.pathsep + dependencies,
        'dev.sunriselab.parity.VanillaEntityLookupOrderOracle'], text=True)
    rust = h.run_tests([
        'cargo', 'test', '-p', 'sunrise-sim', '--lib',
        'store::entity_store::turn_change_tests::lookup_iteration_preserves_insertion_order_not_id_or_family_order',
        '--', '--exact', '--nocapture'], build, 'rust')
    expected, actual = snapshots(vanilla), snapshots(rust)
    if len(expected) != 6 or actual != expected:
        raise AssertionError(f'vanilla {expected!r} != engine {actual!r}')
    print('6 runtime vanilla lookup snapshots match residency admission order')


if __name__ == '__main__':
    main()
