#!/usr/bin/env python3
"""Compare live structure entity capture and placement rank with vanilla 26.3.

The labelled stands are wholly inside the capture box. The fixture excludes
bounding-box edge cases, passengers, opaque records and inaccessible sections.
Placement compares labels by allocated runtime ID rank.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, oracle_harness as h, test_rust_parity as base

ORACLE = 'VanillaStructureEntityOrderOracle'
TEST = 'game::server_side::structure_entity_order_fixture::live_structure_section_order'
EXPECTED = ['positive_z', 'resident', 'reentered', 'low', 'positive_x']


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / 'structure-entity-order'
    classes = build / 'classes'
    classes.mkdir(parents=True, exist_ok=True)
    source = ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity' / (ORACLE + '.java')
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    h.run_logged(h.javac_test_command(lock['minecraft']['java_major'], dependencies, classes, source),
                 build, 'compile-java')
    resources = Path(os.environ.get('SUNRISE_TEST_RESOURCES', lab.RESOURCES)).resolve(strict=True)
    env = lab.game_env(SUNRISE_TEST_RESOURCES=resources)
    with tempfile.TemporaryDirectory(dir=build) as scratch:
        vanilla = Path(scratch) / 'vanilla.json'
        with (build / 'vanilla.log').open('w', encoding='utf-8') as log:
            subprocess.run(['java', '-Xmx2g', '-Djava.awt.headless=true', '-Duser.home=' + scratch,
                            '-cp', str(classes) + os.pathsep + dependencies,
                            'dev.sunriselab.parity.' + ORACLE, scratch, vanilla],
                           cwd=scratch, env=env, stdout=log, stderr=subprocess.STDOUT,
                           timeout=180, check=True)
        expected = json.loads(vanilla.read_text(encoding='utf-8'))
    h.run_tests([lab.parity_fixtures(), TEST, '--exact', '--ignored', '--nocapture'],
                build, 'rust', env=env)
    [actual] = [json.loads(row.split('structure-order: ', 1)[1])
                for row in (build / 'rust.log').read_text(encoding='utf-8').splitlines()
                if 'structure-order: ' in row]
    if expected != {'captured': EXPECTED, 'placed': EXPECTED} or actual != expected:
        raise AssertionError(f'vanilla={expected!r}, sunrise={actual!r}, literal={EXPECTED!r}')
    print(f'{len(EXPECTED)} live structure roots match vanilla in capture and placement ID order')


if __name__ == '__main__':
    main()
