#!/usr/bin/env python3
"""Item use must precede a later move, on real vanilla and Sunrise servers.

A vanilla-codec client writes UseItem, ClientTickEnd, MovePlayerPosRot and
ClientTickEnd together. The wind charge must originate at the old position
and inherit its old movement, standing or gliding. A deferred UseItem whose
later move overtakes it launches from eight blocks away with eight blocks of
horizontal velocity (#5828).

Spawn X is compared by block and velocity X rounded to a block/tick because
throw inaccuracy is random. This tests the old/new source, not that RNG or
client flight physics. Real integrated-server flight is checked separately.
"""
import os
from pathlib import Path
import subprocess

import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_rust_parity as base, test_server_knockback_parity as net

NAME = 'item-use-order-parity'


def cases():
    result = {}
    for glide in (False, True):
        result['gliding' if glide else 'standing'] = [
            'cmd Alice kill @e[type=!player]',
            'cmd Alice clear @s',
            'cmd Alice tp @s 0.5 -60 0.5 0 0',
            'pos Alice 0.5 -60 0.5 0 0 1', 'ticks 2',
            'cmd Alice item replace entity @s armor.chest with minecraft:elytra',
            'cmd Alice tp @s 0.5 100 0.5 0 90',
            'pos Alice 0.5 100 0.5 0 90 0',
            *(['glide Alice'] if glide else []), 'ticks 2',
            'cmd Alice give @s minecraft:wind_charge 1',
            'use-pos Alice 8.5 100 0.5 0 90 0', 'ticks 4',
        ]
    return result


def shown(lines, scenarios):
    result = {}
    for line in lines:
        who, step, text = line.split(' ', 2)
        step = step.removeprefix('step=')
        if step in scenarios and text.startswith(('wind source', 'error', 'disconnected')):
            result.setdefault(step, []).append(f'{who} {text}')
    return result


def main():
    lock, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    build.mkdir(parents=True, exist_ok=True)
    report = build / 'report.json'
    report.unlink(missing_ok=True)
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    oracle = lab.ROOT / 'mods/sunrise/src/test/java/dev/sunriselab/parity/KnockbackClient.java'
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn',
                    '-sourcepath', lab.ROOT / 'mods/sunrise/src/test/java', '-cp', dependencies,
                    '-d', classes, oracle], cwd=lab.ROOT, check=True, capture_output=True)
    subprocess.run(['cargo', 'build', '--profile', 'fast', '-p', 'sunrise-game', '--bin', 'sunrise-client', *lab.VANILLA_GAME],
                   cwd=lab.ROOT, check=True, capture_output=True)
    import json
    metadata = json.loads(subprocess.check_output(['cargo', 'metadata', '--no-deps', '--format-version', '1'],
                                                  cwd=lab.ROOT, text=True))
    binary = Path(metadata['target_directory']) / 'fast' / ('sunrise-client.exe' if os.name == 'nt' else 'sunrise-client')
    vanilla_server = ['java', '-Xmx2g', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui']
    sunrise_server = [binary, '--resources', lab.RESOURCES, '--dedicated', '--nogui']
    client = ['java', '-Xmx1g', '-cp', str(classes) + os.pathsep + dependencies,
              'dev.sunriselab.parity.KnockbackClient']
    net.PLAYERS = ('Alice',)
    net.PROPERTIES['allow-flight'] = 'true'  # the scripted client holds its airborne position
    net.SETUP = ['cmd Alice gamerule spawn_mobs false']
    scenarios = cases()
    world = net.generate_world(vanilla_server, build)
    native = net.run_side('vanilla', vanilla_server, client, build, world, scenarios)
    rust = net.run_side('sunrise', sunrise_server, client, build, world, scenarios)
    expected = {case: ['Alice wind source x=0 vx=0'] for case in scenarios}
    actual_native, actual_rust = shown(native, scenarios), shown(rust, scenarios)
    assert actual_native == expected, f'vanilla did not exercise the old source: {actual_native}'
    assert any('step=gliding gliding true' in line for line in native), 'vanilla never started gliding'
    assert any('step=gliding gliding true' in line for line in rust), 'Sunrise never started gliding'
    assert actual_rust == expected, f'item use overtaken by a move: {actual_rust}'
    lab.write_json(report, dict(schema=1, minecraft=lock['minecraft']['version'], cases=len(scenarios),
                               scope=__doc__, output_sha256=lab.digest(build / 'sunrise.txt', 'sha256')))
    print(f'item use order: {len(scenarios)} cases match vanilla')


if __name__ == '__main__':
    main()
