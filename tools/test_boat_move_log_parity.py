#!/usr/bin/env python3
"""A driven boat's accepted and rejected ServerboundMoveVehiclePackets in one tick, against vanilla's dedicated server,
seen by a vanilla client.

A vanilla dedicated server and Sunrise's (`sunrise-client --dedicated --nogui`) each serve a copy of one flat world
vanilla generated first, with Alice an operator. Three lanes each hold a NoGravity oak boat at x 1, a fire block (on
netherrack, so it never burns out) at x 3 and, in the first two, a stone wall. Alice rides each boat in turn (`/ride`)
and LocatorBarClient (a player made of vanilla's protocol code) sends that boat's moves in one write, so the server
handles them in one tick (ServerGamePacketListenerImpl.handleMoveVehicle):

- `blocked-outright`: a move east through the fire's cell to the wall's face, accepted, then one into the wall,
  which does not move the boat at all: `Entity.move` records nothing for it, so its `removeLatestMovementRecording`
  drops the accepted move. The boat's next `applyEffectsFromBlocks` has nothing to sweep: it is not lit.
- `moved-then-put-back`: the same accepted move, then one that moves the boat a block before the wall stops it, too
  short (moved wrongly): `Entity.move` recorded it, so the rollback drops that one only, and the boat's next pass
  still sweeps the accepted move through the fire: it is lit and hurt.
- `accepted-only`: the accepted move alone: lit and hurt.

Compared exactly: every ClientboundMoveVehiclePacket (the correction: position and rotation as the packet carries
them), each change of the boat's on-fire flag (`Entity.DATA_SHARED_FLAGS_ID`, consecutive repeats dropped) and the
first `VehicleEntity.DATA_ID_DAMAGE` update of the step, each by the boat's spawn position. Within a step they are
compared in sorted order, not as received: Sunrise sends a boat's on-fire flag from its fire ticks as it syncs
(`lan_entities.rs`), so the flag goes out with the hurt's damage, where vanilla sets it in the next `baseTick`
(`setSharedFlagOnFire`) and sends it a tick later. That divergence predates this harness and is tracked on its own.
"""
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'boat-move-log-parity'
# The boats' height: their box (0.5625 high) overlaps the fire's cell, y -55 to -54.
Y = -54.8
# (step, lane z, wall x or None, Alice's X,Y,Z,YAW,PITCH moves); a 1.375-wide box at x 5.3125 ends at x 6.
LANES = [
    ('blocked-outright', 0, 6, [5.3125, 6.3125]),
    ('moved-then-put-back', 4, 7, [5.3125, 6.8]),
    ('accepted-only', 8, None, [5.3125]),
]


def build(command):
    return f'cmd Alice {command}'


def boat_at(z):
    return f'@e[type=minecraft:oak_boat,x=1,y={Y},z={z + 0.5},distance=..0.5,limit=1]'


def lane(z, wall):
    blocks = [f'setblock 3 -56 {z} minecraft:netherrack', f'setblock 3 -55 {z} minecraft:fire']
    if wall is not None:
        blocks += [f'setblock {wall} -55 {z} minecraft:stone', f'setblock {wall} -54 {z} minecraft:stone']
    return [build(command) for command in blocks] + [
        build(f'summon minecraft:oak_boat 1.0 {Y} {z + 0.5} {{NoGravity:1b,Rotation:[0f,0f]}}')]


SCRIPT = [
    ('setup', [
        'boat-fire on', 'boat-damage on', 'vehicle-corrections on',
        build('gamerule spawn_monsters false'), build('gamerule spawn_mobs false'),
        build('forceload add -16 -16 16 16'),
        build('tp @s 1.0 -60 -4.5'),
    ]),
    # The flat world's own slimes and animals load with their chunks, after the setup.
    ('off-world', [build('kill @e[type=!minecraft:player]')] + [a for _, z, wall, _ in LANES for a in lane(z, wall)]),
]
for step, z, _, xs in LANES:
    moves = ';'.join(f'{x},{Y},{z + 0.5},0,0' for x in xs)
    SCRIPT += [
        (f'off-ride-{step}', [build(f'ride @s mount {boat_at(z)}')]),
        (step, [f'vehicle-moves Alice {moves}']),
        (f'off-leave-{step}', [build('ride @s dismount')]),
    ]

STEPS = [step for step, _, _, _ in LANES]
KEPT = ('vehicle-correction', 'boat-fire', 'boat-damage', 'error')


def shown(lines):
    """The corrections, the on-fire flag's changes and the first damage update of each move step."""
    kept, last_fire, damaged = [], {}, set()
    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 3 or parts[2] not in KEPT:
            continue
        step = parts[1].removeprefix('step=')
        if step not in STEPS:
            continue
        if parts[2] == 'boat-fire':
            boat, flag = parts[3].rsplit(' ', 1)
            if last_fire.get(boat) == flag:
                continue
            last_fire[boat] = flag
        if parts[2] == 'boat-damage':
            if step in damaged:
                continue
            damaged.add(step)
        kept.append(line)
    # The on-fire flag's sync tick differs (see above): each step's lines in sorted order, the steps in order.
    order = {step: k for k, step in enumerate(STEPS)}
    return sorted(kept, key=lambda line: (order[line.split(' ')[1].removeprefix('step=')], line))


def check(vanilla, vanilla_all):
    """Vanilla's run proves the two rejections apart only if both were corrected, the boat whose accepted move was
    dropped stayed unlit and the other two were lit."""
    def lines(step, kind):
        return [line for line in vanilla if line.split(' ')[1] == f'step={step}' and line.split(' ')[2] == kind]
    for step, _, wall, _ in LANES:
        corrected = bool(lines(step, 'vehicle-correction'))
        lit = any(line.endswith(' true') for line in lines(step, 'boat-fire'))
        if corrected != (wall is not None):
            return f'{step}: corrected {corrected}'
        if lit != (step != 'blocked-outright'):
            return f'{step}: lit {lit}'
    return None


def main():
    lines = locator.one_player(NAME, SCRIPT, shown, check, 'A driven boat\'s accepted and rejected vehicle moves in '
                               'one tick on a dedicated server: the corrections, and whether the next block-effect '
                               'pass sweeps the accepted move through fire.')
    print(f'boat move log: {len(lines)} lines identical')
    for line in lines:
        print('  ' + line)


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
