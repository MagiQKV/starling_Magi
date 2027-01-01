#!/usr/bin/env python3
"""Two players in one boat, against the pinned 26.3 server jar.

The jar and Sunrise's dedicated server (`sunrise-client --dedicated --nogui`) each serve a fresh flat world with the
same server.properties. Two real Sunrise clients join each server through their own capture proxy (`net_capture`,
every play packet they are sent). For each boarding order, A then B and B then A, the console summons an oak boat at
BOAT facing YAW, and the clients get in with a right click, as a player does (`ServerGamePacketListenerImpl
.handleInteract`). Then, on the server and exactly:

- `seated`: where the server keeps each rider (`Entity.positionRider`), read from a marker summoned at the rider
  (`execute at`; a rider's own saved `Pos` is its vehicle's x and z, `Entity.saveWithoutId`), and the passenger list
  each client was last sent for the boat (`ClientboundSetPassengersPacket`), in its order;
- `back paddles`: the second rider holds forward, and the boat's position on the server stays exactly where it was
  (`handleMoveVehicle` takes the move only from `getControllingPassenger`, the first passenger);
- `front paddles`: the first rider holds forward, and it moves;
- `driver leaves`: the first rider sneaks out. Every passenger list each client is sent for the boat, in order (the
  one who left hears who still rides, `ServerPlayer.removeVehicle`, before the tracker's own list), whether the one
  left sits at the boat's own x and z, and then its
  forward key: the boat moves now, under the one rider left;
- for A then B only, `portal`: both board again and a Nether portal is lit around the boat. Both clients must reach
  the Nether, and each must have been sent, after its own change of level, a boat with both riders on it, the same
  boat for both (`Entity.teleportCrossDimension`); a side where that wasn't seen fails the run instead of giving a
  report. The exit portal around the boat is then cleared, the same on both servers, so the boat takes no second
  trip before the report: those riders in order and which rider's forward key moves the boat.

Each of these is compared between the two servers as it stands: positions as the doubles the server prints, passenger
lists as player names (each client's entity id comes from its own login packet). Positions after a paddle depend on
the clients' own timing, so they are not compared; whether the boat moved is.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lab  # noqa: E402
import net_capture  # noqa: E402
import oracle_harness as oh  # noqa: E402
import test_rust_parity as base  # noqa: E402
from server_pack_e2e import Game  # noqa: E402
from test_dedicated_server_parity import Server, free_port  # noqa: E402

NAME = 'boat-shared-parity'
PLAYERS = ('Steve', 'Alex')
# On a flat world's floor (y -61 is grass), facing a yaw a rotation byte holds exactly (45 = 32/256 of a turn), so
# no client's copy of the boat turns another way than the server's.
BOAT = (0.5, -60.0, 0.5)
YAW = 45.0
PORTAL_Z = 0


def varint(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        shift += 7
        if not byte & 0x80:
            break
    if value >= 1 << 31:
        value -= 1 << 32
    return value, at


def stop_games_on(socket, grace=10.0):
    """Stops every game started with `--control-socket socket` (sunrise-ctl's launch passes it), found in Linux's
    /proc; where there is no /proc there is nothing to scan. SIGTERM first, SIGKILL after `grace` seconds."""
    proc = Path('/proc')
    if not proc.is_dir():
        return
    wanted = {str(socket), str(Path(socket).resolve())}
    pids = []
    for entry in proc.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            words = [w.decode(errors='replace') for w in (entry / 'cmdline').read_bytes().split(b'\0')]
        except OSError:
            continue
        if any(w == '--control-socket' and words[i + 1:i + 2] and words[i + 1] in wanted for i, w in enumerate(words)):
            pids.append(int(entry.name))
    for pid in pids:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    deadline = time.time() + grace
    while pids and time.time() < deadline:
        pids = [pid for pid in pids if Path(f'/proc/{pid}').exists()]
        time.sleep(0.2)
    for pid in pids:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass


class Side:
    """One server and its two clients."""

    def __init__(self, label):
        self.label = label
        # What to stop, each registered as it starts, so a failure anywhere in setup still stops
        # what came up before it (`close`).
        self.cleanups = []
        self.captures, self.games = {}, {}

    def start(self, command, build, bins, resources):
        label = self.label
        self.work = Path(tempfile.mkdtemp(prefix=f'hz-{NAME}-{label}-', dir=build))
        directory = self.work / 'server'
        directory.mkdir()
        self.port = free_port()
        props = {'online-mode': 'false', 'white-list': 'false', 'level-type': 'minecraft\\:flat',
                 'generate-structures': 'false', 'view-distance': '4', 'simulation-distance': '4',
                 'spawn-protection': '0', 'gamemode': 'creative', 'difficulty': 'peaceful',
                 'server-port': str(self.port), 'server-ip': '127.0.0.1', 'pause-when-empty-seconds': '-1',
                 'allow-nether': 'true'}
        (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()),
                                                     encoding='iso-8859-1')
        (directory / 'eula.txt').write_text('eula=true\n')
        self.server = Server(command, directory, 'server')
        self.cleanups.append(('server', self.server.stop))
        self.server.wait_for(r'Done \(', timeout=300)
        for name in PLAYERS:
            listen = free_port()
            self.captures[name] = build / f'{label}-{name}.jsonl'
            stop = net_capture.start_background(listen, f'127.0.0.1:{self.port}', self.captures[name], full=True)
            self.cleanups.append((f'{name} proxy', stop.set))
            # A client that stalls before it opens its control socket makes `launch` fail with no game to quit:
            # it is stopped by that socket instead, registered before the launch.
            sock_dir = lab.short_socket_dir('sctl-')
            self.cleanups.append((f'{name} socket folder', lambda sock_dir=sock_dir: shutil.rmtree(sock_dir, ignore_errors=True)))
            sock = sock_dir / 'c.sock'
            self.cleanups.append((f'{name} client launch', lambda sock=sock: stop_games_on(sock)))
            game = Game(bins, resources, self.work / f'game-{name}', socket=sock)
            self.cleanups.append((f'{name} client', game.quit))
            game('connect', f'127.0.0.1:{listen}', name)
            game('wait-for', 'loaded', '--timeout', 180)
            self.games[name] = game
        self.ids = {name: self.own_id(name) for name in PLAYERS}

    def own_id(self, name):
        for e in net_capture.load(self.captures[name]):
            if e.get('dir') == 's2c' and e.get('state') == 'play' and e.get('name') == 'login':
                return int.from_bytes(bytes.fromhex(e['data'])[:4], 'big', signed=True)
        raise AssertionError(f'{self.label}: no login packet for {name}')

    def wait(self, ticks):
        for game in self.games.values():
            game('wait', ticks)

    def say(self, command, pattern, timeout=10):
        """A console command and the first line after it matching `pattern`."""
        mark = len(self.server.lines)
        self.server.console(command)
        deadline = time.time() + timeout
        regex = re.compile(pattern)
        while time.time() < deadline:
            for line in self.server.lines[mark:]:
                m = regex.search(line)
                if m:
                    return m
            time.sleep(0.1)
        raise AssertionError(f'{self.label}: no answer matching {pattern!r} to {command!r}: {self.server.lines[mark:]}')

    def boat_pos(self, dimension='minecraft:overworld'):
        m = self.say(f'execute in {dimension} run data get entity @e[type=minecraft:oak_boat,limit=1] Pos',
                     r'entity data: (\[-?[\d.E-]+d, -?[\d.E-]+d, -?[\d.E-]+d\])')
        return m.group(1)

    def live(self, name):
        """Where the server keeps `name`: a marker summoned at it (`execute at` takes Entity.position())."""
        tag = f'live_{name.lower()}'
        self.server.console(f'execute at {name} run summon minecraft:marker ~ ~ ~ {{Tags:["{tag}"]}}')
        time.sleep(0.3)
        m = self.say(f'data get entity @e[type=minecraft:marker,tag={tag},limit=1] Pos',
                     r'entity data: (\[-?[\d.E-]+d, -?[\d.E-]+d, -?[\d.E-]+d\])')
        self.server.console(f'kill @e[type=minecraft:marker,tag={tag}]')
        return m.group(1)

    def boat_lists(self, name, since):
        """Every passenger list `name`'s client was sent for a boat a player rides, since packet `since` of its
        capture: (vehicle id, the riders' names in order; an unknown id stays a number). A vehicle counts once a list
        has named a player on it, so another vehicle nearby (a strider and its rider in the Nether) never does, and
        the empty list of a boat everyone left still does."""
        names = {v: k for k, v in self.ids.items()}
        boats, seen = set(), []
        for index, e in enumerate(net_capture.load(self.captures[name])):
            if e.get('dir') != 's2c' or e.get('name') != 'set_passengers':
                continue
            data = bytes.fromhex(e['data'])
            vehicle, at = varint(data, 0)
            if vehicle in names:
                continue
            count, at = varint(data, at)
            riders = []
            for _ in range(count):
                rider, at = varint(data, at)
                riders.append(names.get(rider, rider))
            if any(r in self.ids for r in riders):
                boats.add(vehicle)
            if index >= since and vehicle in boats:
                seen.append((vehicle, riders))
        return seen

    def passengers_seen(self, name, since, every=False):
        """The last passenger list `name`'s client was sent for a boat a player rides, since packet `since` of its
        capture: the riders' names in order (an unknown id stays a number). A vehicle counts once a list has named a
        player on it, so another vehicle nearby (a strider and its rider in the Nether) never does, and the empty list
        of a boat everyone left still does. With `every`, each list in the order they came: the one the player who got
        out is sent itself (`ServerPlayer.removeVehicle`) and the tracker's after it."""
        seen = [riders for _, riders in self.boat_lists(name, since)]
        return seen if every else (seen[-1] if seen else None)

    def level_change(self, name, since):
        """The packet index of the first level change (`respawn`) `name`'s client was sent since packet `since`."""
        for index, e in enumerate(net_capture.load(self.captures[name])):
            if index >= since and e.get('dir') == 's2c' and e.get('name') == 'respawn':
                return index
        return None

    def mark(self):
        return {name: len(net_capture.load(self.captures[name])) for name in PLAYERS}

    def board(self, name):
        """`name` stands two blocks in front of the boat, then right-clicks it. The console teleports it (the players
        aren't operators), and the client aims only once it stands there: the teleport reaches it some ticks later."""
        game = self.games[name]
        x, y, z = BOAT
        self.server.console(f'execute in minecraft:overworld run tp {name} {x} {y} {z - 2} 0 0')
        for _ in range(60):
            game('wait', 5)
            at = game('state', ok=False).get('player', {}).get('position')
            if at and [at[0], at[2]] == [x, z - 2]:
                break
        else:
            raise AssertionError(f'{self.label}: {name} never got to {(x, y, z - 2)}: at {at}')
        # The boat's corner on this side, away from the front seat (yaw 45 puts it towards -x, +z): aimed at the
        # middle, a second player's ray can meet the first rider instead of the boat.
        game('look-at', f'{x + 0.5:.2f}', f'{y + 0.4:.2f}', f'{z - 0.5:.2f}')
        game('mouse', 'right', 'click')
        game('wait', 10)
        riding = game('status', ok=False).get('riding')
        if riding is None:
            raise AssertionError(f'{self.label}: {name} right-clicked the boat and rides nothing')

    def paddle(self, name, dimension='minecraft:overworld'):
        """Whether the server's boat (in `dimension`) moves while `name` holds forward for 20 ticks."""
        before = self.boat_pos(dimension)
        game = self.games[name]
        game('key', 'w', 'down', ok=False)
        game('wait', 20)
        game('key', 'w', 'up', ok=False)
        self.wait(20)
        return self.boat_pos(dimension) != before

    def leave(self, name):
        game = self.games[name]
        game('key', 'shift', 'down', ok=False)
        game('wait', 10)
        game('key', 'shift', 'up', ok=False)
        self.wait(20)

    def reset(self):
        self.server.console('kill @e[type=minecraft:oak_boat]')
        for name in PLAYERS:
            self.server.console(f'execute in minecraft:overworld run tp {name} {BOAT[0] + 3} {BOAT[1]} {BOAT[2]}')
        self.wait(40)

    def summon(self):
        x, y, z = BOAT
        self.server.console(f'summon minecraft:oak_boat {x} {y} {z} {{Rotation:[{YAW}f,0f]}}')
        self.wait(20)

    def order(self, first, second):
        out = {}
        self.summon()
        mark = self.mark()
        self.board(first)
        self.board(second)
        self.wait(40)
        out['seated'] = {'live': {n: self.live(n) for n in PLAYERS},
                         'passengers': {n: self.passengers_seen(n, mark[n]) for n in PLAYERS}}
        out['back paddles'] = self.paddle(second)
        out['front paddles'] = self.paddle(first)
        mark = self.mark()
        self.leave(first)
        # The one left sits alone, at the boat's own x and z (no seat offset for a single passenger).
        boat, live = self.boat_pos().strip('[]').split(', '), self.live(second).strip('[]').split(', ')
        out['driver leaves'] = {'passengers': {n: self.passengers_seen(n, mark[n], every=True) for n in PLAYERS},
                                'alone at the boat': [live[0], live[2]] == [boat[0], boat[2]],
                                'paddles': self.paddle(second)}
        self.leave(second)
        self.reset()
        return out

    def portal(self, first, second):
        """Both aboard a boat a Nether portal is lit around, then where they are in the Nether."""
        x, y, z = int(BOAT[0] // 1), int(BOAT[1]), PORTAL_Z
        self.summon()
        self.board(first)
        self.board(second)
        self.wait(40)
        mark = self.mark()
        for frame in (f'{x - 1} {y - 1} {z} {x + 2} {y - 1} {z}', f'{x - 1} {y + 3} {z} {x + 2} {y + 3} {z}',
                      f'{x - 1} {y} {z} {x - 1} {y + 2} {z}', f'{x + 2} {y} {z} {x + 2} {y + 2} {z}'):
            self.server.console(f'fill {frame} minecraft:obsidian')
        self.server.console(f'fill {x} {y} {z} {x + 1} {y + 2} {z} minecraft:nether_portal[axis=x]')
        nether = 'minecraft:the_nether'
        states = []
        for _ in range(120):
            self.wait(5)
            states = [self.games[n]('state', ok=False).get('dimension') for n in PLAYERS]
            if all(s == nether for s in states):
                break
        else:
            raise AssertionError(f'{self.label}: the riders never both reached the Nether: {states}')
        # The boat lands in the exit portal and could take another trip from there before control is checked: the
        # console clears that portal, the same on both servers.
        bx, by, bz = (int(float(v.rstrip('d')) // 1) for v in self.boat_pos(nether).strip('[]').split(', '))
        self.server.console(f'execute in {nether} run fill {bx - 3} {by - 2} {bz - 3} {bx + 3} {by + 4} {bz + 3} '
                            'minecraft:air replace minecraft:nether_portal')
        self.wait(40)
        # Each client's arrival, from its own capture: the first boat it was sent with both riders on after its own
        # change of level (the respawn packet), so a list from before the trip never counts.
        arrivals = {}
        for n in PLAYERS:
            changed = self.level_change(n, mark[n])
            lists = [] if changed is None else [(vehicle, riders) for vehicle, riders in self.boat_lists(n, changed)
                                                if set(riders) == set(PLAYERS)]
            if not lists:
                raise AssertionError(f'{self.label}: {n} was sent no boat with both riders in the Nether '
                                     f'(level change at packet {changed}): {self.boat_lists(n, mark[n])}')
            arrivals[n] = lists[0]
        vehicles = {vehicle for vehicle, _ in arrivals.values()}
        if len(vehicles) != 1:
            raise AssertionError(f'{self.label}: the clients saw the riders on different boats: {arrivals}')
        riding = {n: self.games[n]('status', ok=False).get('riding') for n in PLAYERS}
        if any(r is None for r in riding.values()):
            raise AssertionError(f'{self.label}: a rider rides nothing in the Nether: {riding}')
        return {'passengers': {n: riders for n, (_, riders) in arrivals.items()},
                # Control on arrival: the second rider's forward key moves nothing, the first's moves the boat.
                'back paddles': self.paddle(second, nether),
                'front paddles': self.paddle(first, nether)}

    def run(self):
        report = {}
        for first, second in (PLAYERS, PLAYERS[::-1]):
            report[f'{first} then {second}'] = self.order(first, second)
        report['portal'] = self.portal(*PLAYERS)
        return report

    def close(self):
        """Stops everything that started, the clients first and the server last. One that fails to stop doesn't
        keep the rest running: each is tried, and the first failure is raised once all have been."""
        failures = []
        for what, stop in reversed(self.cleanups):
            try:
                stop()
            except Exception as error:  # noqa: BLE001 - every resource must still be released
                failures.append((what, error))
        self.cleanups.clear()
        if failures:
            what, error = failures[0]
            raise RuntimeError(f'{self.label}: stopping the {what} failed: {error!r} '
                               f'({len(failures)} of the stops failed)') from error


def differences(vanilla, sunrise, path=''):
    if isinstance(vanilla, dict) and isinstance(sunrise, dict):
        out = []
        for key in sorted(set(vanilla) | set(sunrise)):
            out += differences(vanilla.get(key), sunrise.get(key), f'{path}/{key}')
        return out
    return [] if vanilla == sunrise else [f'{path}: vanilla {vanilla!r}, sunrise {sunrise!r}']


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--keep', action='store_true', help='keep the work folder and the captures')
    args = parser.parse_args()
    _, jars, libraries = base.verify_artifacts()
    build = lab.LOCAL / NAME
    shutil.rmtree(build, ignore_errors=True)
    build.mkdir(parents=True)
    oh.run_logged(['cargo', 'build', '--profile', 'fast', '-p', 'sunrise-game', '-p', 'sunrise-client-lib',
                   '--bin', 'sunrise-client', '--bin', 'sunrise-ctl', *lab.VANILLA_GAME], build, 'compile-rust')
    os.environ.update(lab.game_env())
    exe = '.exe' if os.name == 'nt' else ''
    fast = lab.cargo_target() / 'fast'
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    commands = {'vanilla': ['java', '-Xmx2g', '-cp', dependencies, 'net.minecraft.server.Main', 'nogui'],
                'sunrise': [str(fast / f'sunrise-client{exe}'), '--resources', str(lab.RESOURCES), '--dedicated',
                            '--nogui']}
    reports = {}
    for label, command in commands.items():
        side = Side(label)
        try:
            side.start(command, build, fast, lab.RESOURCES)
            reports[label] = side.run()
        finally:
            side.close()
    (build / 'report.json').write_text(json.dumps(reports, indent=1))
    print(json.dumps(reports, indent=1))
    problems = differences(reports['vanilla'], reports['sunrise'])
    for p in problems:
        print('DIFFERS', p)
    if not args.keep and not problems:
        shutil.rmtree(build, ignore_errors=True)
    print('boat-shared parity:', 'pass' if not problems else f'{len(problems)} differences')
    return 1 if problems else 0


if __name__ == '__main__':
    sys.exit(main())
