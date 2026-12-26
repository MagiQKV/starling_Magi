#!/usr/bin/env python3
"""FireworkRocketEntity event 17 renders the configured burst before tracked removal.

Exercise both hosting paths and subsequent trail/fade frames through real clients.
"""
import json
import subprocess

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, lan_e2e as lan


def main():
    subprocess.run(['cargo', 'build', '--locked', '--profile', 'fast', '-p', 'sunrise-game', '-p', 'sunrise-client-lib',
                    '--bin', 'sunrise-client', '--bin', 'sunrise-ctl', *lab.VANILLA_GAME], cwd=lab.ROOT, check=True)
    metadata = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--format-version', '1', '--no-deps'], cwd=lab.ROOT, text=True))
    ctl = lab.ROOT / metadata['target_directory'] / 'fast' / 'sunrise-ctl'
    # CI supplies the display; each game still gets fresh scratch homes.
    lan.game_env = lambda _screen, home: lab.game_env(
        SUNRISE_HOME=home)
    out = lab.LOCAL / 'remote-fireworks-parity'
    out.mkdir(parents=True, exist_ok=True)
    report = lan.run(ctl, out, lab.RESOURCES.resolve(), ['fireworks'])
    lab.write_json(out / 'report.json', report)
    assert all(r['pass'] for r in report.values()), report


if __name__ == '__main__':
    main()
