#!/usr/bin/env python3
"""Server load bench: the same sunrise-bots load on Sunrise, vanilla 26.3 or Pumpkin.

    python3 tools/bench.py --server sunrise --exe target/release/sunrise-server --bots 50
    python3 tools/bench.py --server vanilla --jar ~/mc/server.jar --bots 50 --pre-generated ~/worlds/seed12345
    python3 tools/bench.py --server pumpkin --exe ./pumpkin --bots 50

Use --scenario spread with --pre-generated to replay the saved-world spread preset.
Each run starts a loopback server in fresh scratch, waits for the bots, warms up,
and reports game ticks, rolling tick queries, process use and observed bot work.
The Sunrise spread preset also measures each tick method via the debug protocol.
Use --profile SECONDS to request a separate performance capture.
"""

import argparse
import datetime
import json
import math
import os
from pathlib import Path
import platform
import random
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import uuid

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
from tools import bench_compare, bench_runtime, lab, process_tree
from tools.bench_compare import (
    ACTIVITIES,
    CLIENT_WORK_FIELDS,
    METRICS,
    PER_BOT_CLIENT_FIELDS,
    PER_BOT_SERVER_FIELDS,
    PER_BOT_TRACE_FIELDS,
    SERVER_WORK_FIELDS,
    UNSUPPORTED,
    WORK_FIELDS,
    bytes_per_player_second,
    compare,
    comparison_settings,
    export_world,
    file_identity,
    format_profile,
    measured_per_bot_work,
    measured_work,
    percentile,
    require_online,
    run_comparison,
    run_failed,
    summarize,
    table,
    tick_window,
    tps,
    world_digest,
)
from tools.bench_runtime import (
    DONE,
    EXE,
    GAMETIME,
    PROFILE_MAX_SECONDS,
    PROPERTIES,
    PUMPKIN_CONFIGURATION,
    PUMPKIN_FEATURES,
    SERVERS,
    BotDriver,
    Server,
    bots_command,
    cpu_seconds,
    find_capture,
    finish_profile,
    free_port,
    parse_count,
    parse_gametime,
    parse_profile_output,
    parse_tick_query,
    prepare,
    profile_delay,
    report_command,
    resolve_profile,
    split_bot_output,
    start_profile,
    stop_process,
    tree_usage,
    wait_for_port,
)

PASSED = re.compile(r'Test (passed|failed)\b', re.IGNORECASE)
COORD = r'(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)'
TELEPORTED = re.compile(rf'Teleported (\w+) to {COORD},\s*{COORD},\s*{COORD}')
MARKER_POS = re.compile(rf'following entity data: \[{COORD}[dD],\s*{COORD}[dD],\s*{COORD}[dD]\]')
SPREAD_HEIGHT = 320
PRESETS = {
    'spread': dict(bots=50, behaviour='random', spread=10000, warmup=60, seconds=60, leash=96),
}


def spread_spots(bots, side, seed):
    """Draw distinct columns, preserving the archived seeded draw order on the first visit."""
    half = side // 2
    if not 0 < side < 59_999_998 or bots > (2 * half + 1) ** 2:
        raise ValueError(f'--spread {side} cannot assign distinct columns to {bots} bots')
    source = random.Random(seed)
    spots = {}
    while len(spots) < bots:
        spots[source.randint(-half, half), source.randint(-half, half)] = None
    return list(spots)


def teleported(name, target):
    def parse(lines):
        for line in lines:
            if (match := TELEPORTED.search(line)) and match[1] == name:
                actual = tuple(map(float, match.groups()[1:]))
                if actual != target:
                    raise RuntimeError(f'{name} was teleported to {actual}, expected {target}')
                return actual
        return None
    return parse


def marker_position(lines):
    for line in lines:
        if match := MARKER_POS.search(line):
            return tuple(map(float, match.groups()))
    return None


def passed(lines):
    for line in lines:
        if match := PASSED.search(line):
            return match[1].lower() == 'passed'
    return None


def wait_ready(bots, wanted, positions=None, timeout=120):
    deadline = time.monotonic() + timeout
    while (remaining := deadline - time.monotonic()) > 0:
        sample = bots.snapshot(remaining)
        if sample.get('failed'):
            require_online(sample, wanted)
        if sample.get('online') == wanted and sample.get('joined') == wanted:
            if positions is None or sample.get('positions') == [[list(pos), True] for pos in positions]:
                return sample
        remaining = deadline - time.monotonic()
        if remaining > 0:
            bots.wait_sample(remaining)
    raise RuntimeError(f'{wanted} bots did not join and acknowledge their loaded destinations within {timeout} s')


def spread(server, bots, args):
    spots = spread_spots(args.bots, args.spread, args.seed)
    names = [f'Bot{i}' for i in range(args.bots)]
    columns = [(x + 0.5, SPREAD_HEIGHT, z + 0.5) for x, z in spots]
    for name, pos in zip(names, columns):
        server.ask(f'tp {name} {pos[0]} {pos[1]} {pos[2]}', teleported(name, pos), timeout=30)
    wait_ready(bots, args.bots, columns, args.start_timeout)
    grounded = []
    tag = f'sunrise_bench_{uuid.uuid4().hex}'
    marker = f'@e[type=minecraft:marker,tag={tag},limit=1]'
    for name, pos in zip(names, columns):
        x, y, z = pos
        if not server.ask(f'execute if loaded {math.floor(x)} {y} {math.floor(z)}', passed, timeout=30):
            raise RuntimeError(f'{name} destination column is unloaded on the server')
        server.ask(f'execute positioned {x} {y} {z} positioned over motion_blocking '
                   f'run summon minecraft:marker ~ ~ ~ {{Tags:["{tag}"]}}',
                   lambda lines: next((True for line in lines if 'Summoned new' in line), None), timeout=30)
        ground = server.ask(f'data get entity {marker} Pos', marker_position, timeout=30)
        server.ask(f'kill {marker}', lambda lines: next((True for line in lines if 'Killed ' in line), None),
                   timeout=30)
        if ground[0] != x or ground[2] != z or not -64 <= ground[1] < y:
            raise RuntimeError(f'{name} destination height probe returned {ground} for column {(x, z)}')
        server.ask(f'tp {name} {x} {ground[1]} {z}', teleported(name, ground), timeout=30)
        grounded.append(ground)
    wait_ready(bots, args.bots, grounded, args.start_timeout)
    return grounded


def _unwrap_boundary(value, clock):
    if isinstance(value, tuple) and len(value) == 2:
        return value
    return value, clock()


def measure_window(server, supports, seconds, profile=None, start_profile_fn=None,
                   clock=time.monotonic, sleep=time.sleep, usage_fn=tree_usage, read_time=None,
                   read_start=None, read_end=None, on_window_started=None, window_done=None):
    """Runs the measured window queries and optionally starts a capture inside it without blocking."""
    profile_at = profile_delay(seconds, profile) if profile is not None else None
    profile_proc = None
    profile_start_error = None
    try:
        query_time = read_time or (lambda: server.ask('time query gametime', parse_gametime, timeout=30))
        if read_start is not None:
            first_time, began = _unwrap_boundary(read_start(), clock)
        elif supports['gametime']:
            first_time, began = _unwrap_boundary(query_time(), clock)
        else:
            first_time, began = None, clock()
        if not supports['gametime']:
            first_time = None
        if on_window_started is not None:
            on_window_started()
        sample_step = min(1.0, seconds / 2.0)
        tick_margin = min(1.0, seconds * 0.25)
        rss, cpu = [], []
        ticks = [] if supports['tick_query'] else None
        usage = usage_fn(server.process.pid)
        last_cpu, last_time = (usage[1] if usage else 0), clock()
        next_query = clock()
        deadline = began + seconds
        next_sample = began + sample_step
        while clock() < deadline and not (window_done and window_done()):
            now = clock()
            if profile_at is not None and profile_proc is None and profile_start_error is None:
                delay = began + profile_at - now
                if delay <= 0:
                    try:
                        profile_proc = start_profile_fn()
                    except OSError as e:
                        profile_start_error = str(e)
                elif now + delay < next_sample:
                    sleep(delay)
                    continue
            sleep(max(0, min(next_sample, deadline) - clock()))
            now = clock()
            if now >= deadline or (window_done and window_done()):
                break
            next_sample = now + sample_step
            if usage and (u := usage_fn(server.process.pid)):
                sampled_at = clock()
                if sampled_at > last_time:
                    rss.append(u[0])
                    cpu.append((u[1] - last_cpu) / (sampled_at - last_time) * 100)
                    last_cpu, last_time = u[1], sampled_at
            now = clock()
            if (ticks is not None and now >= next_query and now < deadline and deadline - now >= tick_margin
                    and not (window_done and window_done())):
                ticks.append(server.ask('tick query', parse_tick_query, timeout=30))
                next_query = clock() + 5
        if read_end is not None:
            last, ended = _unwrap_boundary(read_end(), clock)
        elif supports['gametime']:
            last, ended = _unwrap_boundary(query_time(), clock)
        else:
            last, ended = None, clock()
        if not supports['gametime']:
            last = None
        window = ended - began
        return (first_time, last), window, ticks, rss, cpu, profile_proc, profile_start_error
    except BaseException:
        stop_process(profile_proc)
        raise


def loaded_counts(server):
    return {name: server.ask(f'execute if entity {selector}', parse_count, timeout=30)
            for name, selector in (('entities', '@e'), ('players', '@a'), ('items', '@e[type=minecraft:item]'))}


def run_once(kind, args, out, profile_seconds=None):
    scratch = Path(tempfile.mkdtemp(prefix=f'sunrise-bench-{kind}-', dir=args.scratch_dir)).resolve()
    env = lab.game_env(SUNRISE_HOME=scratch / 'sunrise-home', SUNRISE_LAUNCHER_HOME=scratch / 'launcher-home',
                       XDG_DATA_HOME=scratch / 'xdg-data', XDG_CONFIG_HOME=scratch / 'xdg-config')
    result = {'server': kind, 'bots': args.bots, 'behaviour': args.behaviour,
              'profile': {'recording': False, 'reason': 'disabled' if kind == 'sunrise' else UNSUPPORTED}}
    server = bots = profile_proc = None
    completed = False
    try:
        port = free_port()
        command = prepare(kind, scratch, port, args, env)
        result['world_sha256'] = world_digest(scratch / 'world') if args.pre_generated else None
        result['server_binary'] = file_identity(args.jar if kind == 'vanilla' else args.exe)
        result['bot_binary'] = file_identity(args.bots_bin)
        result['server_commit'] = args.server_commit
        if kind == 'sunrise':
            description = subprocess.run([command[0], '--dir', scratch, 'engine-command', '--json'],
                                         check=True, capture_output=True, cwd=scratch, env=env, text=True)
            engine = json.loads(description.stdout)
            result['engine_binary'] = file_identity(scratch / engine['program'])
            if engine['resources_pending']:
                raise RuntimeError('Sunrise resources need preparation. Pass their prepared directory with --resources.')
            result['resources_manifest'] = file_identity(Path(engine['resources']) / 'sunrise-resources.json')
            result['engine_env'] = engine['env']
        started = time.monotonic()
        server = Server(command, scratch, out / f'{kind}-{args.bots}.log', env=env)
        server.wait_for(DONE, args.start_timeout)
        wait_for_port(port, server.process, 60)
        start_seconds = round(time.monotonic() - started, 2)
        bots_started = time.monotonic()
        with (out / f'{kind}-{args.bots}.bots.log').open('w', encoding='utf-8') as bot_log:
            bots = BotDriver(args, port, bot_log)
            wait_ready(bots, args.bots, timeout=args.start_timeout)
            if args.spread:
                result['spread_positions'] = spread(server, bots, args)
            if args.raw_ticks:
                for i in range(args.bots):
                    name = f'Bot{i}'
                    server.ask(
                        f'op {name}',
                        lambda ls, n=name: next(
                            (True for line in ls if f'Made {n} a server operator' in line or 'Nothing changed' in line),
                            None,
                        ),
                        timeout=30,
                    )
                bots.send('debug')
                bots.wait('tick_method_ns', 0, 30)
            warmup_ticks = round(args.warmup * 20)
            end_ticks = warmup_ticks + round(args.seconds * 20)
            warmup_cursor = len(bots.events)
            _, warmup_snap, _ = bots.run_to(warmup_ticks, timeout=max(60, args.warmup + 120))
            require_online(warmup_snap, args.bots)
            result['loaded_start'] = loaded_counts(server)
            boundaries = []
            end_cursor = [None]

            def read_start():
                if args.raw_ticks:
                    cursor, first, received_at = bots.start_tick_boundary(timeout=30)
                    require_online(first, args.bots)
                    boundaries.append((cursor, first))
                    return first['game_tick'], received_at
                tick = server.ask('time query gametime', parse_gametime, timeout=30) if SERVERS[kind]['gametime'] else None
                received_at = time.monotonic()
                cursor, first, _ = bots.reset_window(timeout=30)
                require_online(first, args.bots)
                boundaries.append((cursor, first))
                return tick, received_at

            def on_window_started():
                end_cursor[0] = (bots.begin_run_tick(end_ticks) if args.raw_ticks
                                 else bots.begin_run(end_ticks))

            def window_done():
                if end_cursor[0] is None:
                    return False
                pred = (lambda e: 'game_tick' in e) if args.raw_ticks else (lambda e: e.get('boundary') == end_ticks)
                return bots.has_event(pred, end_cursor[0])

            def read_end():
                if args.raw_ticks:
                    cursor, last, received_at = bots.await_tick_boundary(
                        end_cursor[0], end_ticks, timeout=max(60, args.seconds + 60))
                    require_online(last, args.bots)
                    boundaries.append((cursor, last))
                    return last['game_tick'], received_at
                cursor, last, _ = bots.await_boundary(
                    end_cursor[0], end_ticks, timeout=max(60, args.seconds + 60))
                tick = server.ask('time query gametime', parse_gametime, timeout=30) if SERVERS[kind]['gametime'] else None
                received_at = time.monotonic()
                require_online(last, args.bots)
                boundaries.append((cursor, last))
                return tick, received_at

            measured = measure_window(
                server, SERVERS[kind], args.seconds, profile=profile_seconds,
                start_profile_fn=(lambda: start_profile(args.exe, scratch, profile_seconds))
                if profile_seconds is not None else None,
                read_start=read_start, read_end=read_end,
                on_window_started=on_window_started, window_done=window_done,
            )
            gametime, window, ticks, rss, cpu, profile_proc, profile_error = measured
            (start, first), (end, last) = boundaries
            start_drained = first.get('drained_game_tick')
            end_drained = last.get('drained_game_tick')
            result['window'] = {
                'start_tick': gametime[0],
                'end_tick': gametime[1],
                'start_drained_tick': start_drained,
                'end_drained_tick': end_drained,
                'scored_game_ticks': (None if gametime[0] is None or end_drained is None
                                      else end_drained - gametime[0] + 1),
                'post_drain_ticks': (None if gametime[1] is None or end_drained is None
                                     else gametime[1] - 1 - end_drained),
                'game_ticks': None if None in gametime else gametime[1] - gametime[0],
                'start_bot_tick': first.get('bot_tick'),
                'end_bot_tick': last.get('bot_tick'),
                'bot_ticks': (None if first.get('bot_tick') is None or last.get('bot_tick') is None
                              else last['bot_tick'] - first['bot_tick']),
                'seconds': window,
            }
            result['bot_boundaries'] = {'start': first, 'end': last}
            result['bot_samples'] = [sample for sample in bots.events[warmup_cursor:end]
                                     if 'online' in sample and not sample.get('snapshot')]
            samples = [sample for sample in bots.events[start + 1:end]
                       if 'online' in sample and not sample.get('snapshot')]
            result['work'] = measured_work(first, last, samples, args.bots)
            result['per_bot_work'], result['per_bot_server'] = measured_per_bot_work(first, last, args.bots)
            result['server_work'] = {key: result['work'][key] for key in SERVER_WORK_FIELDS}
            result['work_per_second'] = {key: count / window for key, count in result['work'].items()
                                         if key != 'activity_ticks'}
            if args.raw_ticks:
                result['raw_ticks'] = tick_window(bots.events, start, end)
            result['loaded'] = loaded_counts(server)
            for loaded in (result['loaded_start'], result['loaded']):
                if loaded['players'] != args.bots:
                    raise RuntimeError(f'server counted {loaded["players"]} players, expected {args.bots}')
            run_seconds = time.monotonic() - bots_started
            _, summary = bots.finish()
            result.update(summarize(kind, args, ticks, rss, cpu, gametime, window, summary,
                                    start_seconds, run_seconds))
            result['rolling_mspt'] = {'mean_queries': result['mspt'], 'worst_query_p99': result['mspt_worst_p99']}
            if profile_seconds is not None:
                result['profile'] = finish_profile(profile_proc, profile_error, scratch,
                                                   out / f'{kind}-{args.bots}.hzperf', profile_seconds)
            completed = not run_failed(result)
    except subprocess.CalledProcessError as e:
        result['error'] = f'{e}: {e.stderr or e.stdout}'
    except Exception as e:
        result['error'] = str(e)
    finally:
        try:
            stop_process(profile_proc)
            if bots:
                bots.close()
        except OSError as e:
            result.setdefault('error', str(e))
        finally:
            try:
                if server and server.stop() and not run_failed(result):
                    result['error'] = 'server did not stop cleanly'
                if args.save_world and completed and not run_failed(result):
                    export_world(scratch / 'world', args.save_world)
            except OSError as e:
                result.setdefault('error', str(e))
            finally:
                shutil.rmtree(scratch)
    return result


def check(args):
    for kind in args.server:
        if kind not in SERVERS:
            sys.exit(f'--server: {kind!r} is not one of {", ".join(SERVERS)}')
    try:
        profile_seconds, profile_note = resolve_profile(args.seconds, args.profile, args.no_profile)
    except ValueError as e:
        sys.exit(str(e))
    if profile_seconds is not None and 'sunrise' not in args.server:
        sys.exit('--profile needs a Sunrise run')
    if not 1 <= args.bots <= int(PROPERTIES['max-players']):
        sys.exit(f'--bots must be between 1 and {PROPERTIES["max-players"]}')
    if (args.seconds < 1 or args.warmup < 0 or getattr(args, 'start_timeout', 0) < 1
            or not math.isfinite(args.join_every) or args.join_every < 0):
        sys.exit('positive seconds and startup timeout and finite nonnegative warmup and join interval are required')
    if not 0 <= args.seed < 2**63:
        sys.exit('--seed must be a nonnegative signed 64-bit integer')
    if args.spread:
        try:
            spread_spots(args.bots, args.spread, args.seed)
        except ValueError as e:
            sys.exit(str(e))
    if 'vanilla' in args.server and not args.jar:
        sys.exit('vanilla needs --jar, your own server.jar')
    if any(k != 'vanilla' for k in args.server) and not args.exe:
        sys.exit('sunrise and pumpkin need --exe, the server binary')
    if not Path(args.bots_bin).is_file():
        sys.exit(f'{args.bots_bin} is missing: cargo build --release -p sunrise-bots')
    if args.pre_generated and not Path(args.pre_generated).is_dir():
        sys.exit(f'--pre-generated {args.pre_generated} is not a folder')
    if args.save_world and (len(args.server) != 1 or os.path.lexists(args.save_world)):
        sys.exit('--save-world needs one run and a fresh destination')
    if getattr(args, 'raw_ticks', False) and args.server != ['sunrise']:
        sys.exit('raw ticks require one Sunrise run')
    if getattr(args, 'scenario', None) and (not args.pre_generated or not args.spread):
        sys.exit('--scenario spread needs --pre-generated and a nonzero --spread')
    forbidden = {'--server', '--bots', '--name', '--report', '--controlled', '--capture', '--no-read',
                 '--no-loaded', '--behaviour', '--seed', '--view-distance', '--join-every', '--seconds'}
    if forbidden.intersection(args.bots_arg):
        sys.exit('--bots-arg overrides a setting owned by the runner')
    return profile_seconds, profile_note


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--server', type=lambda s: s.split(','), default=['sunrise'],
                        help='sunrise, vanilla or pumpkin (comma-separated, one run each)')
    parser.add_argument('--exe', help='the sunrise-server or Pumpkin binary')
    parser.add_argument('--engine', help='explicit Sunrise game binary for the supervisor')
    parser.add_argument('--resources', help='prepared Sunrise game files')
    parser.add_argument('--server-commit', help='source commit of the measured game binary')
    parser.add_argument('--jar', help="vanilla's server.jar (your own copy)")
    parser.add_argument('--bots-bin', default=str(ROOT / 'target/release' / f'sunrise-bots{EXE}'))
    parser.add_argument('--scenario', choices=PRESETS)
    parser.add_argument('--bots', type=int)
    parser.add_argument('--behaviour')
    parser.add_argument('--join-every', type=float, default=0.5)
    parser.add_argument('--spread', type=int, metavar='BLOCKS',
                        help='spread the bots over a square of this extent (0: stay at world spawn)')
    parser.add_argument('--warmup', type=int)
    parser.add_argument('--seconds', type=int)
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument('--profile', type=int, metavar='SECONDS',
                         help='record a Sunrise performance capture (off by default)')
    profile.add_argument('--no-profile', action='store_true', help='leave capture off')
    parser.add_argument('--seed', type=int, default=12345)
    parser.add_argument('--view-distance', type=int, default=10)
    parser.add_argument('--heap', default='4g', help='the Java heap for vanilla')
    parser.add_argument('--pre-generated', help='saved world folder, copied into each run')
    parser.add_argument('--save-world', type=Path, help='export a successful single run to a fresh directory')
    parser.add_argument('--bots-arg', action='append', default=[], metavar='ARG', help='extra bot argument (repeatable)')
    parser.add_argument('--pumpkin-config', help='extra TOML appended to Pumpkin configuration')
    parser.add_argument('--start-timeout', type=int, default=600)
    parser.add_argument('--out', type=Path, default=ROOT / '.local/bench', help='folder for report.json and logs')
    parser.add_argument('--scratch-dir', type=Path, help='parent of temporary server directories')
    parser.add_argument('--compare-exe', help='Sunrise supervisor binary for arm B')
    parser.add_argument('--compare-engine', help='explicit Sunrise game binary for arm B')
    parser.add_argument('--compare-commit', help='source commit of the arm B binary')
    parser.add_argument('--build-command', help='identical build command used for both arms')
    parser.add_argument('--pairs', type=int, default=5, help='number of pairs in each stage')
    parser.add_argument('--noise', action='append', default=[], metavar='METRIC=MS', help='bound for a paired metric')
    args = parser.parse_args(argv)
    defaults = dict(bots=50, behaviour='mixed', spread=0, warmup=30, seconds=60)
    preset = PRESETS.get(args.scenario, {})
    for key, value in defaults.items():
        if getattr(args, key) is None:
            setattr(args, key, preset.get(key, value))
    if 'leash' in preset and '--leash' not in args.bots_arg:
        args.bots_arg += ['--leash', str(preset['leash'])]
    args.raw_ticks = bool(args.scenario)
    profile_seconds, _ = check(args)
    paired = args.compare_exe is not None or args.compare_engine is not None
    args.out.mkdir(parents=True, exist_ok=not paired)
    settings = {k: str(v) if isinstance(v, Path) else v for k, v in vars(args).items()}
    settings['profile'] = profile_seconds
    report = {
        'kind': 'sunrise-bench',
        'date': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='seconds'),
        'machine': {'system': platform.system(), 'machine': platform.machine(), 'cpus': os.cpu_count(),
                    'python': platform.python_version()},
        'settings': settings,
        'tools': {'bots': file_identity(args.bots_bin),
                  'scripts_sha256': {path.name: lab.digest(path, 'sha256') for path in
                                     (Path(__file__), Path(bench_compare.__file__), Path(bench_runtime.__file__),
                                      Path(lab.__file__), Path(process_tree.__file__), ROOT / 'tools/file_lock.py')}},
    }
    path = args.out / 'report.json'
    if paired:
        return run_comparison(args, report, path, run_once)
    runs = []
    for kind in args.server:
        print(f'{kind}, {args.bots} {args.behaviour} bots...', flush=True)
        runs.append(run_once(kind, args, args.out, profile_seconds if kind == 'sunrise' else None))
    report['runs'] = runs
    lab.write_json(path, report)
    print('\n' + table(runs) + f'\nWrote {path}')
    return int(any(run_failed(run) for run in runs))


if __name__ == '__main__':
    sys.exit(main())
