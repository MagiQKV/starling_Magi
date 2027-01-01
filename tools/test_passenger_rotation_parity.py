#!/usr/bin/env python3
"""Compare how a client turns its riders when the server lists a vehicle's passengers, with vanilla.

The Java oracle runs ClientPacketListener.handleSetEntityPassengersPacket on a local player, a zombie, a
horse and a boat, with the packet as the server sends it: an equine's list (AbstractHorse.addPassenger snaps
each rider to the horse's view, wrapped and clamped), a repeated list after the horse turned, a first boat
boarding (the local player takes the boat's yaw raw, not when already an indirect passenger), a boat whose
yaw is outside -360..360, a nested ride (a horse on a boat carrying the player), a -0.0 previous angle and an
out-of-range view pitch. Sunrise runs its remote passenger handler in a headless process with the same
entities and packets. After every packet and every turn, the rotations of all four must match bit for bit:
yRot, yRotO, xRot, xRotO and yHeadRot for the player, zombie and horse, yHeadRotO for the zombie and
horse, and yRot and yRotO for the boat. The player's model pitch is also checked against xRot and xRotO.
The level, the Minecraft instance (same-thread check, HUD, narrator, key name) and the packet transport are
stand-ins; the rest of the handler is vanilla's.
"""
import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools import lab, test_rust_parity as base, test_model_baking_parity as baking
from tools.integration_env import run_game

SOURCES = [
    'crates/sunrise-client-gameplay/src/game/network/remote_vehicles.rs',
    'crates/sunrise-client-gameplay/src/game/entities/passenger_rotation_fixture.rs',
    'crates/sunrise-client/src/cut_layout/game/network/remote_vehicles.rs',
    'mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaPassengerRotationOracle.java',
    'mods/sunrise/src/test/java/dev/sunriselab/parity/ParityData.java',
    'mods/sunrise/src/test/java/dev/sunriselab/parity/VanillaVehicleContainerOracle.java',
    'tools/test_passenger_rotation_parity.py',
]
RIDERS = ('player', 'zombie', 'horse', 'boat')
# yRot, xRot, yRotO, xRotO, yHeadRot, yHeadRotO: the rider's and the vehicle's starting pose.
POSE = {
    'player': [10.5, 20.25, 30.0, 40.0, 50.5, 60.0],
    'zombie': [-15.0, 5.0, -20.0, 3.0, 25.0, 26.0],
    'horse': [100.25, -30.5, 90.0, -20.0, 120.5, 110.0],
    'boat': [200.5, 0.0, 190.0, 0.0, 0.0, 0.0],
}


def case(name, steps, **poses):
    return dict(name=name, pose={**POSE, **poses}, steps=steps)


def ride(vehicle, *passengers):
    return dict(vehicle=vehicle, passengers=list(passengers))


def turn(entity, pose):
    return dict(turn=entity, pose=pose)


def cases():
    return [
        case('equine-list', [ride('horse', 'player', 'zombie')]),
        case('equine-repeat', [ride('horse', 'player', 'zombie'),
                               turn('horse', [-400.5, 120.0, 0.0, -0.0, 400.5, 400.25]),
                               ride('horse', 'player', 'zombie')]),
        case('equine-wrap-clamp', [ride('horse', 'player', 'zombie')], horse=[400.5, 120.0, 0.0, 120.0, 400.5, 400.5]),
        case('equine-minus-zero', [ride('horse', 'player')], horse=[5.0, 0.0, 0.0, 0.0, 0.0, -0.0]),
        case('boat-first-boarding', [ride('boat', 'player')]),
        case('boat-raw-yaw', [ride('boat', 'player')], boat=[-400.5, 0.0, 170.0, 0.0, 0.0, 0.0]),
        case('nested-ride', [ride('boat', 'horse'), ride('horse', 'player', 'zombie')]),
        case('boat-already-mounted', [ride('boat', 'horse'), ride('horse', 'player'),
                                      turn('boat', [300.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
                                      ride('boat', 'horse'),
                                      ride('boat', 'player', 'horse')]),
    ]


def compare(inputs, native, rust):
    assert len(native) == len(rust) == len(inputs)
    errors = []
    for case_, n, r in zip(inputs, native, rust):
        assert n['name'] == r['name'] == case_['name']
        assert len(n['steps']) == len(r['steps']) == len(case_['steps'])
        for index, (ns, rs) in enumerate(zip(n['steps'], r['steps'])):
            if ns != rs:
                errors.append((case_['name'], index, ns, rs))
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, help='use an already built debug client')
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--java-only', action='store_true')
    args = parser.parse_args()
    lock, jars, _ = base.verify_artifacts()
    work = lab.LOCAL / 'passenger-rotation-parity'
    work.mkdir(parents=True, exist_ok=True)
    report = work / 'report.json'
    for stale in ('report.json', 'vanilla.json', 'rust.json'):
        (work / stale).unlink(missing_ok=True)
    hashes = {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}
    inputs = cases()
    lab.write_json(work / 'inputs.json', inputs)
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    sources = lab.ROOT / 'mods/sunrise/src/test/java'
    package = sources / 'dev/sunriselab/parity'
    dependencies = os.pathsep.join(map(str, [jars['client'], *baking.client_libraries()]))

    def run(command, name):
        with (work / f'{name}.log').open('w', encoding='utf-8') as log:
            result = subprocess.run(list(map(str, command)), cwd=lab.ROOT, stdout=log,
                                    stderr=subprocess.STDOUT, timeout=1800)
        if result.returncode:
            raise RuntimeError(f'{name} failed: {(work / f"{name}.log").read_text(encoding="utf-8")[-4000:]}')

    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-nowarn',
         '-sourcepath', sources, '-cp', dependencies, '-d', classes,
         *(package / f'{name}.java' for name in
           ('ParityData', 'VanillaVehicleContainerOracle', 'VanillaPassengerRotationOracle'))], 'compile-java')
    run(['java', '-cp', str(classes) + os.pathsep + dependencies,
         'dev.sunriselab.parity.VanillaPassengerRotationOracle', work / 'inputs.json', work / 'vanilla.json'],
        'vanilla')
    if args.java_only:
        print(f'actual Java passenger lists: {len(inputs)} cases')
        return
    binary = args.binary
    if binary is None:
        run(['cargo', 'build', '-p', 'sunrise-game', '--bin', 'sunrise-client', *lab.VANILLA_GAME], 'compile-rust')
        binary = lab.cargo_target() / 'debug' / ('sunrise-client.exe' if os.name == 'nt' else 'sunrise-client')
    with tempfile.TemporaryDirectory(prefix='hz-passenger-rotation-') as scratch:
        with (work / 'rust.log').open('w', encoding='utf-8') as log:
            run_game([str(binary.resolve()), '--headless', '--resources', str(args.resources.resolve()),
                      '--game-dir', scratch], cwd=scratch,
                     env=lab.game_env(SUNRISE_PASSENGER_ROTATION_FIXTURE=str(work),
                                      SUNRISE_API_DISCOVERY='http://127.0.0.1:9'),
                     stdout=log, stderr=subprocess.STDOUT, check=True, timeout=180)
    native = json.loads((work / 'vanilla.json').read_text(encoding='utf-8'))
    rust = json.loads((work / 'rust.json').read_text(encoding='utf-8'))
    errors = compare(inputs, native, rust)
    if errors:
        raise AssertionError(f'{len(errors)} passenger steps differ: {errors[:2]}')
    assert hashes == {name: lab.digest(lab.ROOT / name, 'sha256') for name in SOURCES}, 'sources changed during validation'
    steps = sum(len(case_['steps']) for case_ in inputs)
    lab.write_json(report, dict(minecraft=lock['minecraft']['version'], cases=len(inputs), steps=steps,
                               output_sha256=lab.digest(work / 'rust.json', 'sha256'),
                               source_hashes=hashes, scope=__doc__))
    print(f'passenger rotation: {len(inputs)}/{len(inputs)} cases and {steps} steps match vanilla')


if __name__ == '__main__':
    main()
