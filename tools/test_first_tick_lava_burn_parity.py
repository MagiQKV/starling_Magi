#!/usr/bin/env python3
"""Compare first-tick lava burn, dry-air burn, and absorption damage with vanilla 26.3.

Records the vanilla 26.3 witness and meta.json into .local/witness/<version>/first_tick_lava_burn/
through VanillaCommandExecOracle (reused via tools/parity_shim.py when run under tools/parity.py),
then runs mobs::ai::burn_and_rose_tests::a_mob_loaded_in_lava_burns_on_its_first_tick in
sunrise-sim against that file via SUNRISE_FIRST_TICK_LAVA_BURN_WITNESS.
"""
import argparse
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import first_tick_lava_burn_corpus as corpus, lab, oracle_harness

TEST = 'mobs::ai::burn_and_rose_tests::a_mob_loaded_in_lava_burns_on_its_first_tick'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    parser.add_argument(
        '--record', '--record-only', dest='record_only', action='store_true',
        help='record the witness and meta.json into .local without running the Rust test',
    )
    parser.add_argument('--work-dir', type=Path, help='scratch directory for the Java oracle run')
    parser.add_argument(
        '--resources', type=Path,
        default=Path(os.environ.get('SUNRISE_TEST_RESOURCES', lab.RESOURCES)),
    )
    args = parser.parse_args()
    build = args.work_dir.resolve() if args.work_dir else lab.LOCAL / 'first-tick-lava-burn-parity'
    build.mkdir(parents=True, exist_ok=True)
    witness = corpus.record_witness(
        work_dir=build,
        prepare=args.prepare,
        command='python3 tools/test_first_tick_lava_burn_parity.py',
    )
    if args.record_only:
        print(f'Recorded first-tick lava burn witness to {witness}')
        return
    env = lab.game_env(
        os.environ,
        SUNRISE_FIRST_TICK_LAVA_BURN_WITNESS=str(witness.resolve()),
        SUNRISE_TEST_RESOURCES=str(args.resources.resolve()),
    )
    oracle_harness.run_tests(['cargo', 'test', '--locked', '-p', 'sunrise-sim', '--lib', '--', '--ignored', '--exact', TEST],
                              build, 'first-tick-lava-burn-test', timeout=3600, env=env)
    print(f'First-tick lava burn parity passed ({TEST} against {witness})')


if __name__ == '__main__':
    main()
