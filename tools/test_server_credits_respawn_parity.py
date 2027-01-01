#!/usr/bin/env python3
"""Compare the ordered End credits respawn packets against a vanilla 26.3 server."""

import json
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'server-credits-respawn-parity'
END = 'execute in minecraft:the_end run'
WIN_GAME = 4
LEVEL_CHUNKS_LOAD_START = 13
REPLY_STEPS = ('step=credits', 'step=respawn')
ZERO = '0000000000000000'
# The credits step's own command teleport: the End portal it steps onto, facing 23 10.
ENTER_PORTAL = (['4059200000000000', '4049000000000000', '4012000000000000'], '41b80000', '41200000')


def cmd(command):
    return f'cmd Alice {command}'


def script(configured):
    setup = [
        'game-events on', 'teleport-bits on', 'respawn-bits on', 'events on', 'sounds on',
        cmd('gamerule spawn_monsters false'), cmd('gamerule spawn_mobs false'),
        cmd('setworldspawn 40 -60 0 90 5'),
        cmd('forceload add 0 -32 80 32'),
        cmd(f'{END} forceload add 80 -20 120 40'),
        cmd(f'{END} fill 98 48 3 103 48 34 minecraft:obsidian'),
        cmd(f'{END} fill 100 49 4 101 51 4 minecraft:end_portal'),
    ]
    if configured:
        setup.append(cmd('spawnpoint @s 44 -60 2 -45 -5'))
    return [
        ('setup', setup),
        ('enter-end', [cmd(f'{END} tp @s 100.5 49 0.5 23 10')]),
        ('clear', [cmd(f'{END} kill @e[type=minecraft:ender_dragon]'),
                   cmd('execute in minecraft:overworld run kill @e[type=minecraft:slime]')]),
        ('credits', [cmd(f'{END} tp @s 100.5 50 4.5 23 10')]),
        ('respawn', ['respawn Alice']),
    ]


PORTAL_TRAVEL_EVENT = '1032'


def shown(lines):
    """The credits step's own teleport and signal, then the server's answer to the reply: the Respawn, the
    teleport and the loading-start. A Respawn or loading-start before the reply, or a second teleport, is extra."""
    packets = []
    for line in lines:
        prefix = line.split(' ', 3)
        if len(prefix) != 4 or prefix[0] != 'Alice':
            continue
        _, step, kind, value = prefix
        if kind == 'game-event':
            event = json.loads(value)['event']
            if step in REPLY_STEPS and event in (WIN_GAME, LEVEL_CHUNKS_LOAD_START):
                packets.append(line)
        elif step in REPLY_STEPS and kind in ('respawn', 'teleport-bits'):
            packets.append(line)
        elif step == 'step=respawn' and kind == 'event' and value.split(' ', 1)[0] == PORTAL_TRAVEL_EVENT:
            packets.append(line)
        elif step == 'step=respawn' and kind == 'sound-wire':
            event = json.loads(value)['event']
            if event == 'minecraft:block.portal.travel':
                packets.append(line)
    return packets


def teleport(packet):
    """A teleport-bits record: its absolute position and movement bits, its rotation bits and its relative set."""
    words = packet.split()
    return words[3:6], words[6:9], words[9], words[10], words[12]


def check(packets, _, *, configured):
    expected = [
        ['step=credits', 'teleport-bits'],
        ['step=credits', 'game-event'],
        ['step=respawn', 'respawn'],
        ['step=respawn', 'teleport-bits'],
        ['step=respawn', 'game-event'],
    ]
    if [line.split()[1:3] for line in packets] != expected:
        return 'expected the credits teleport and signal, then a silent Respawn, exact position and loading-start'
    if packets[2].split()[-2:] != ['keep', '1']:
        return 'expected the credits answer to keep attribute modifiers'
    if packets[2].split()[-3] != 'minecraft:overworld':
        return 'expected the destination to be the Overworld'
    for index in (0, 3):
        _, delta, _, _, relatives = teleport(packets[index])
        if delta != [ZERO] * 3 or relatives != 'none':
            return 'expected an absolute teleport with no movement and no relative flags'
    credits = teleport(packets[0])
    if (credits[0], credits[2], credits[3]) != ENTER_PORTAL:
        return 'expected the credits teleport to be the one entering the portal'
    expected_yaw = 'c2340000' if configured else '42b40000'
    if teleport(packets[3])[2] != expected_yaw:
        return 'expected the spawn facing to replace the End facing'
    return None


def main():
    for spawn in ('world', 'configured'):
        lines = locator.one_player(
            f'{NAME}-{spawn}', script(spawn == 'configured'), shown,
            lambda packets, trace: check(packets, trace, configured=spawn == 'configured'),
            f'End credits respawn at the {spawn} spawn', properties={'gamemode': 'survival'},
        )
        print(f'{spawn} spawn: {len(lines)} ordered packet records identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
