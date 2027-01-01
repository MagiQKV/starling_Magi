"""Server process, profile capture, parser and bot driver runtime for tools/bench.py."""

import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import threading
import time

from tools import lab, process_tree

EXE = '.exe' if os.name == 'nt' else ''
# Which console queries each server has; a figure it lacks is reported as UNSUPPORTED, one it has but never answers fails the run.
SERVERS = {
    'sunrise': {'gametime': True, 'tick_query': True},
    'vanilla': {'gametime': True, 'tick_query': True},
    'pumpkin': {'gametime': True, 'tick_query': False},
}

PROPERTIES = {
    'level-seed': '12345',
    'view-distance': '10',
    'simulation-distance': '10',
    'online-mode': 'false',
    'white-list': 'false',
    'gamemode': 'creative',
    'force-gamemode': 'true',
    'spawn-protection': '0',
    'max-players': '200',
    'difficulty': 'easy',
    'server-ip': '127.0.0.1',
    'enable-query': 'false',
    'enable-rcon': 'false',
}

# Pumpkin's two config files. Bedrock, LAN broadcast and telemetry (plugins' included) are off.
PUMPKIN_CONFIGURATION = '''\
server_address = "127.0.0.1:{port}"
seed = "{seed}"
max_players = 200
view_distance = {view}
simulation_distance = {view}
online_mode = false
default_difficulty = "Easy"
allow_chat_reports = false
encryption = false
lan_broadcast = false

[networking.bedrock]
enabled = false

[networking.lan_broadcast]
enabled = false

[networking.query]
enabled = false

[networking.rcon]
enabled = false
'''
PUMPKIN_FEATURES = '''\
[telemetry]
enabled = false

[plugins]
enabled = false
'''

DONE = re.compile(r'Done|listening|Server started', re.IGNORECASE)
TICK_AVERAGE = re.compile(r'Average time per tick: ([0-9.]+) ?ms')
TICK_PERCENTILES = re.compile(r'P50: ([0-9.]+) ?ms P95: ([0-9.]+) ?ms P99: ([0-9.]+) ?ms')
GAMETIME = re.compile(r'The game time is (-?\d+) tick\(s\)')
COUNTED = re.compile(r'Test passed[.,] count: (\d+)|Test failed', re.IGNORECASE)
PROFILE_SUMMARY = re.compile(
    r'^(?:dedicated|integrated) server(?:,\s*([0-9]+(?:\.[0-9]+)?)\s*s)?(?:,\s*(\d+)\s*ticks)?$'
)
PROFILE_SAVED = re.compile(r'Saved\s+(.+?\.hzperf)(?:\s|$)')
PROFILE_MAX_SECONDS = 600


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0))
        return s.getsockname()[1]


def parse_tick_query(lines):
    """MSPT numbers from the lines `tick query` printed, or None until both lines are there."""
    average = percentiles = None
    for line in lines:
        if (m := TICK_AVERAGE.search(line)) and average is None:
            average = float(m.group(1))
        if (m := TICK_PERCENTILES.search(line)) and percentiles is None:
            percentiles = tuple(float(g) for g in m.groups())
    if average is None or percentiles is None:
        return None
    return {'average': average, 'p50': percentiles[0], 'p95': percentiles[1], 'p99': percentiles[2]}


def parse_gametime(lines):
    """The game time `time query gametime` printed ("The game time is N tick(s)"), or None until it is there."""
    for line in lines:
        if m := GAMETIME.search(line):
            return int(m.group(1))
    return None


def parse_count(lines):
    """What `execute if entity SELECTOR` printed: the count, 0 when nothing matched, None until it answered."""
    for line in lines:
        if m := COUNTED.search(line):
            return int(m.group(1) or 0)
    return None


def resolve_profile(window_seconds, requested, disabled):
    if disabled and requested is not None:
        raise ValueError('--profile cannot be combined with --no-profile')
    if requested is not None and not 1 <= requested <= min(window_seconds, PROFILE_MAX_SECONDS):
        raise ValueError(f'--profile must be between 1 and {min(window_seconds, PROFILE_MAX_SECONDS)} seconds')
    return requested, None


def profile_delay(window_seconds, profile_seconds):
    """Target the midpoint of the measured window for the capture."""
    resolve_profile(window_seconds, profile_seconds, False)
    return (window_seconds - profile_seconds) / 2


def parse_profile_output(lines):
    """Path, recorded seconds and tick count from `sunrise-server report`'s output."""
    path = seconds = ticks = None
    for line in lines:
        stripped = line.strip()
        if (m := PROFILE_SUMMARY.match(stripped)) and (m.group(1) or m.group(2)):
            if m.group(1) is not None:
                seconds = float(m.group(1))
            if m.group(2) is not None:
                ticks = int(m.group(2))
        if (m := PROFILE_SAVED.search(stripped)) and path is None:
            path = m.group(1)
    return {'path': path, 'seconds': seconds, 'ticks': ticks}


def report_command(exe, scratch, seconds):
    return [str(Path(exe).resolve()), '--dir', str(scratch), 'report', str(seconds)]


def start_profile(exe, scratch, seconds):
    env = lab.game_env(SUNRISE_HOME=scratch / 'sunrise-home')
    return subprocess.Popen(report_command(exe, scratch, seconds), cwd=scratch, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                            encoding='utf-8', errors='replace', env=env)


def stop_process(proc):
    if proc is not None and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


def find_capture(scratch, reported_path):
    if reported_path:
        candidate = Path(reported_path)
        if not candidate.is_absolute():
            candidate = scratch / candidate
        if candidate.is_file():
            return candidate
    reports = Path(scratch) / 'reports'
    if reports.is_dir():
        matches = sorted(reports.glob('profile-*.hzperf'))
        if matches:
            return matches[-1]
    return None


def finish_profile(proc, start_error, scratch, destination, requested_seconds):
    """Waits for `sunrise-server report`, copies the capture into --out and returns the report entry."""
    if start_error is not None:
        return {'recording': False, 'error': start_error}
    if proc is None:
        return {'recording': False, 'error': 'capture did not start inside the measured window'}
    timeout = requested_seconds + 90
    try:
        stdout, stderr = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.communicate()
        return {'recording': True, 'error': f'sunrise-server report timed out after {timeout} s'}
    except OSError as e:
        return {'recording': True, 'error': str(e)}
    if proc.returncode != 0:
        detail = (stderr or stdout or '').strip().splitlines()
        suffix = f': {detail[-1]}' if detail else ''
        return {'recording': True, 'error': f'sunrise-server report exited with {proc.returncode}{suffix}'}
    parsed = parse_profile_output(stdout.splitlines())
    source = find_capture(scratch, parsed['path'])
    if source is None:
        return {'recording': True, 'error': 'sunrise-server report finished without a capture file'}
    try:
        shutil.copy2(source, destination)
    except OSError as e:
        return {'recording': True, 'error': f'could not copy capture to {destination}: {e}'}
    return {
        'recording': True,
        'path': str(destination),
        'seconds': parsed['seconds'],
        'ticks': parsed['ticks'],
    }


def cpu_seconds(text):
    """ps's cumulative CPU time: [[DD-]HH:]MM:SS[.ss]."""
    days, _, rest = text.rpartition('-')
    seconds = 0.0
    for part in rest.split(':'):
        seconds = seconds * 60 + float(part)
    return seconds + (float(days) * 86400 if days else 0)


def tree_usage(root):
    """RSS (bytes) and CPU seconds of a process and all its descendants; None without `ps`."""
    try:
        out = subprocess.run(['ps', '-A', '-o', 'pid=,ppid=,rss=,time='], capture_output=True, text=True).stdout
    except OSError:
        return None
    rows = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 4:
            rows[int(parts[0])] = (int(parts[1]), int(parts[2]) * 1024, cpu_seconds(parts[3]))
    tree, frontier = {root}, [root]
    while frontier:
        parent = frontier.pop()
        for pid, (ppid, _, _) in rows.items():
            if ppid == parent and pid not in tree:
                tree.add(pid)
                frontier.append(pid)
    return sum(rows[p][1] for p in tree if p in rows), sum(rows[p][2] for p in tree if p in rows)


def prepare(kind, directory, port, args, env=None):
    """Writes the server's settings into its scratch folder and returns the command that starts it."""
    directory = Path(directory)
    if args.pre_generated:
        shutil.copytree(args.pre_generated, directory / 'world')
    props = dict(PROPERTIES, **{'server-port': str(port), 'level-seed': str(args.seed),
                                'view-distance': str(args.view_distance),
                                'simulation-distance': str(args.view_distance)})
    if kind == 'pumpkin':
        config = directory / 'config'
        config.mkdir()
        (config / 'configuration.toml').write_text(PUMPKIN_CONFIGURATION.format(
            port=port, seed=args.seed, view=args.view_distance))
        (config / 'features.toml').write_text(PUMPKIN_FEATURES)
        if args.pumpkin_config:
            with (config / 'configuration.toml').open('a') as f:
                f.write('\n' + Path(args.pumpkin_config).read_text())
        return [Path(args.exe).resolve()]
    (directory / 'server.properties').write_text(''.join(f'{k}={v}\n' for k, v in props.items()))
    (directory / 'eula.txt').write_text('eula=true\n')
    if kind == 'vanilla':
        return ['java', f'-Xms{args.heap}', f'-Xmx{args.heap}', '-jar', Path(args.jar).resolve(), 'nogui']
    server = Path(args.exe).resolve()
    subprocess.run([server, '--dir', directory, 'import', directory / 'server.properties'], check=True,
                   capture_output=True, cwd=directory, env=env)
    toml = directory / 'server.toml'
    settings = re.sub(r'(?m)^bind = "127\.0\.0\.1:8130"', 'bind = ""', toml.read_text())
    toml.write_text(settings)
    config = ['engine.restart_on_crash=false', 'backups.every=0']
    for key, value in (('engine.path', getattr(args, 'engine', None)),
                       ('engine.resources', getattr(args, 'resources', None))):
        if value:
            config.append(f'{key}={Path(value).resolve()}')
    subprocess.run([server, '--dir', directory, 'config', 'set', *config], check=True,
                   capture_output=True, cwd=directory, env=env)
    return [server, '--dir', directory, 'run']


class Server:
    """A server with its console on stdin and its output collected."""

    def __init__(self, command, directory, log_path, env=None):
        self.lines = []
        self.lock = threading.Lock()
        self.log = log_path.open('w', encoding='utf-8')
        env = env or lab.game_env(SUNRISE_HOME=directory / 'sunrise-home')
        self.process = process_tree.popen([str(c) for c in command], cwd=directory, stdin=subprocess.PIPE,
                                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                                          encoding='utf-8', errors='replace', env=env)
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.process.stdout:
            with self.lock:
                self.lines.append(line.rstrip('\n'))
            self.log.write(line)
            self.log.flush()

    def count(self):
        with self.lock:
            return len(self.lines)

    def since(self, n):
        with self.lock:
            return self.lines[n:]

    def wait_for(self, regex, timeout):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if any(regex.search(line) for line in self.since(0)):
                return
            if process_tree.ended(self.process):
                self.reader.join()
                raise RuntimeError('the server exited:\n' + '\n'.join(self.since(0)[-20:]))
            time.sleep(0.1)
        raise RuntimeError(f'the server was not up within {timeout} s')

    def ask(self, command, parse, timeout=5):
        """Sends a console command and returns parse(its output lines); raises when nothing parsed in time."""
        start = self.count()
        try:
            self.process.stdin.write(command + '\n')
            self.process.stdin.flush()
        except OSError as e:
            raise RuntimeError(f'`{command}` could not be sent to the server: {e}') from e
        deadline = time.time() + timeout
        while time.time() < deadline:
            if (value := parse(self.since(start))) is not None:
                return value
            time.sleep(0.05)
        raise RuntimeError(f'`{command}` got no parseable answer within {timeout} s; its output: {self.since(start)}')

    def stop(self):
        if not process_tree.ended(self.process):
            try:
                self.process.stdin.write('stop\n')
                self.process.stdin.flush()
                self.reader.join(timeout=60)
                if self.reader.is_alive():
                    process_tree.kill(self.process)
                else:
                    process_tree.ended(self.process)
                self.process.wait(timeout=5)
            except (OSError, subprocess.TimeoutExpired):
                process_tree.kill(self.process)
                self.process.wait()
        process_tree.ended(self.process)
        self.reader.join()
        self.process.stdin.close()
        self.process.stdout.close()
        self.log.close()
        return self.process.returncode


def bots_command(args, port):
    return [str(Path(args.bots_bin).resolve()), '--server', f'127.0.0.1:{port}', '--bots', str(args.bots),
            '--behaviour', args.behaviour, '--join-every', str(args.join_every), '--controlled',
            '--seed', str(args.seed), '--view-distance', str(args.view_distance), '--report', '-',
            *(['--rehome'] if args.spread else []), *args.bots_arg]


def wait_for_port(port, process, timeout):
    """Returns once the server accepts connections: its "done" line can come before the listener is up."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if process_tree.ended(process):
            raise RuntimeError('the server exited before it listened')
        try:
            socket.create_connection(('127.0.0.1', port), timeout=1).close()
            return
        except OSError:
            time.sleep(0.2)
    raise RuntimeError(f'the server did not listen on {port} within {timeout} s')


def split_bot_output(lines):
    samples, rest = [], []
    for line in lines:
        try:
            event = json.loads(line)
        except ValueError:
            event = None
        if isinstance(event, dict):
            if 't' in event:
                samples.append(event)
                continue
            if {'spawn', 'tick_method_ns', 'game_tick', 'boundary'} & event.keys():
                continue
        rest.append(line)
    summary = ''.join(rest)
    return samples, json.loads(summary) if summary.strip() else {}


class BotDriver:
    def __init__(self, args, port, log, clock=time.monotonic):
        self.clock = clock
        self.process = subprocess.Popen(bots_command(args, port), stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, stderr=log, text=True, encoding='utf-8')
        self.lines = []
        self.events = []
        self.event_times = []
        self.changed = threading.Condition()
        self.eof = False
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        try:
            for line in self.process.stdout:
                try:
                    event = json.loads(line)
                except ValueError:
                    event = None
                received_at = self.clock()
                with self.changed:
                    self.lines.append(line)
                    if isinstance(event, dict):
                        self.events.append(event)
                        self.event_times.append(received_at)
                        self.changed.notify_all()
        finally:
            with self.changed:
                self.eof = True
                self.changed.notify_all()

    def send(self, command):
        self.process.stdin.write(command + '\n')
        self.process.stdin.flush()

    def wait_timed(self, predicate, after, timeout, label='event'):
        deadline = time.monotonic() + timeout
        with self.changed:
            while True:
                for i in range(after, len(self.events)):
                    if predicate(self.events[i]):
                        return i, self.events[i], self.event_times[i]
                after = len(self.events)
                if self.eof:
                    raise RuntimeError(f'bot driver exited while waiting for {label}')
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError(f'bot driver did not report {label} within {timeout:g} s')
                self.changed.wait(remaining)

    def has_event(self, predicate, after):
        with self.changed:
            return any(predicate(event) for event in self.events[after:])

    def wait(self, key, after, timeout):
        index, event, _ = self.wait_timed(lambda e: key in e, after, timeout, key)
        return index, event

    def wait_sample(self, timeout):
        self.wait('online', len(self.events), timeout)

    def snapshot(self, timeout=30):
        cursor = len(self.events)
        self.send('snapshot')
        return self.wait('snapshot', cursor, timeout)[1]

    def run_to(self, target_tick, timeout=120):
        cursor = len(self.events)
        self.send(f'run {target_tick}')
        return self.wait_timed(lambda e: e.get('boundary') == target_tick, cursor, timeout,
                               f'boundary {target_tick}')

    def reset_window(self, timeout=30):
        cursor = len(self.events)
        self.send('reset-window')
        return self.wait_timed(lambda e: e.get('reset') is True and 'boundary' in e, cursor, timeout,
                               'reset-window')

    @staticmethod
    def _validate_tick_boundary(event, expected_bot_tick=None):
        if event.get('boundary_error'):
            raise RuntimeError(event['boundary_error'])
        tick = event.get('game_tick')
        drained = event.get('drained_game_tick')
        if not isinstance(tick, int) or not isinstance(drained, int) or drained >= tick:
            raise RuntimeError(
                f'invalid tick boundary fence: drained_game_tick={drained!r}, game_tick={tick!r}')
        if expected_bot_tick is not None and event.get('bot_tick') != expected_bot_tick:
            raise RuntimeError(
                f'expected boundary at bot_tick {expected_bot_tick}, got {event.get("bot_tick")}')

    def start_tick_boundary(self, timeout=30):
        cursor = len(self.events)
        self.send('start-tick')
        index, event, received_at = self.wait_timed(lambda e: 'game_tick' in e, cursor, timeout, 'start-tick')
        self._validate_tick_boundary(event)
        return index, event, received_at

    def begin_run(self, target_tick):
        cursor = len(self.events)
        self.send(f'run {target_tick}')
        return cursor

    def begin_run_tick(self, target_tick):
        cursor = len(self.events)
        self.send(f'run-tick {target_tick}')
        return cursor

    def await_boundary(self, cursor, target_tick, timeout=120):
        return self.wait_timed(lambda e: e.get('boundary') == target_tick, cursor, timeout,
                               f'boundary {target_tick}')

    def await_tick_boundary(self, cursor, target_tick, timeout=120):
        index, event, received_at = self.wait_timed(lambda e: 'game_tick' in e, cursor, timeout,
                                                    f'game_tick at bot_tick {target_tick}')
        self._validate_tick_boundary(event, expected_bot_tick=target_tick)
        return index, event, received_at

    def finish(self):
        self.send('stop')
        self.process.wait(timeout=30)
        self.reader.join()
        samples, summary = split_bot_output(self.lines)
        if self.process.returncode != 0 or not summary:
            raise RuntimeError(f'bot driver failed (exit {self.process.returncode}): {summary.get("per_bot", [])}')
        return samples, summary

    def close(self):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            stop_process(self.process)
        self.reader.join()
        self.process.stdout.close()
