"""Workload accounting, paired-comparison gating and report formatting for tools/bench.py."""

import argparse
import hashlib
import json
import math
from pathlib import Path
import shutil
import statistics
import sys

from tools import lab

UNSUPPORTED = 'unsupported'
CLIENT_WORK_FIELDS = ('joined', 'bot_ticks', 'pulled_back', 'waited_ticks',
                      'attacks', 'moves', 'hotbar', 'placements')
SERVER_WORK_FIELDS = ('chunks', 'unique', 'forgotten', 'resent')
WORK_FIELDS = ('joined', 'chunks', 'unique', 'forgotten', 'resent', 'pulled_back', 'waited_ticks',
               'attacks', 'moves', 'hotbar', 'placements')
PER_BOT_CLIENT_FIELDS = ('bot_ticks', 'pulled_back', 'waited_ticks', 'attacks', 'moves', 'hotbar', 'placements')
PER_BOT_SERVER_FIELDS = ('chunks', 'unique', 'forgotten', 'resent')
PER_BOT_TRACE_FIELDS = ('start_chunk', 'end_chunk', 'chunk_transitions',
                        'chunks_digest', 'moves_digest', 'targets_digest')
ACTIVITIES = ('wander', 'travel', 'stand', 'hotbar', 'hunt', 'build')
METRICS = ('median', 'p95', 'p99')


def tps(start_ticks, end_ticks, seconds):
    """Game ticks per wall-clock second over the window."""
    if seconds <= 0:
        raise ValueError(f'a window of {seconds} s has no tick rate')
    return round((end_ticks - start_ticks) / seconds, 2)


def percentile(values, p):
    if not values:
        return None
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(p / 100 * len(ordered)))]


def file_identity(path):
    path = Path(path).resolve(strict=True)
    return {'path': str(path), 'sha256': lab.digest(path, 'sha256')}


def world_digest(directory):
    root = Path(directory)
    identity = hashlib.sha256()
    for path in sorted(root.rglob('*')):
        entry = (path.relative_to(root).as_posix(), None if path.is_dir() else lab.digest(path, 'sha256'))
        identity.update(json.dumps(entry, ensure_ascii=True).encode('ascii') + b'\n')
    return identity.hexdigest()


def export_world(world, destination):
    destination.mkdir(parents=False)
    try:
        shutil.copytree(world, destination, dirs_exist_ok=True)
    except BaseException:
        shutil.rmtree(destination)
        raise


def require_online(sample, wanted):
    if sample.get('failed') or sample.get('online') != wanted or sample.get('joined') != wanted:
        raise RuntimeError(f'expected {wanted} joined and online bots, got '
                           f'{sample.get("joined")} joined, {sample.get("online")} online, {sample.get("failed")} failed')


def tick_window(events, start, end):
    start_ev, end_ev = events[start], events[end]
    first = start_ev['game_tick']
    last = end_ev['game_tick']
    start_drained = start_ev.get('drained_game_tick')
    end_drained = end_ev.get('drained_game_tick')
    for label, ev in (('start', start_ev), ('end', end_ev)):
        drained = ev.get('drained_game_tick')
        if drained is not None and not (isinstance(drained, int) and isinstance(ev.get('game_tick'), int)
                                        and drained < ev['game_tick']):
            raise RuntimeError(
                f'{label} boundary fence failed: drained_game_tick={drained} is not before game_tick={ev.get("game_tick")}')
    fenced_samples = [event['tick_method_ns'] for event in events[start + 1:end] if 'tick_method_ns' in event]
    if (not isinstance(first, int) or not isinstance(last, int) or last <= first
            or len(fenced_samples) != last - first or any(type(ns) is not int or ns <= 0 for ns in fenced_samples)):
        raise RuntimeError(
            f'incomplete debug tick stream: {len(fenced_samples)} samples for ticks {first} to {last}')
    if end_drained is not None:
        if end_drained < first:
            raise RuntimeError(
                f'end boundary drained tick {end_drained} precedes start tick {first}')
        scored_count = end_drained - first + 1
        scored_samples = fenced_samples[:scored_count]
        post_drain_ticks = last - 1 - end_drained
    else:
        scored_samples = fenced_samples
        post_drain_ticks = 0
    ordered = sorted(scored_samples)
    figures = {'median': statistics.median(ordered) / 1e6}
    figures.update({f'p{p}': ordered[math.ceil(len(ordered) * p / 100) - 1] / 1e6 for p in (95, 99)})
    return {
        'source': 'debug tick method',
        'method_ns': scored_samples,
        'count': len(scored_samples),
        'fenced_sample_count': len(fenced_samples),
        'post_drain_ticks': post_drain_ticks,
        'mspt': figures,
    }


def measured_work(first, last, samples, wanted):
    for sample in (first, *samples, last):
        require_online(sample, wanted)
    work = {key: last[key] - first[key] for key in WORK_FIELDS}
    if 'bot_ticks' in first and 'bot_ticks' in last:
        work['bot_ticks'] = last['bot_ticks'] - first['bot_ticks']
    work['activity_ticks'] = dict(zip(ACTIVITIES, (b - a for a, b in zip(first['activity_ticks'],
                                                                       last['activity_ticks'], strict=True)),
                                     strict=True))
    if any(value < 0 for key, value in work.items() if key != 'activity_ticks') or any(
            value < 0 for value in work['activity_ticks'].values()):
        raise RuntimeError('bot counters went backwards during measurement')
    return work


def measured_per_bot_work(first, last, wanted):
    """Computes per-bot client workload deltas (for gating) and server-dependent deltas (for diagnostics)."""
    start_bots = first.get('per_bot')
    end_bots = last.get('per_bot')
    if not isinstance(start_bots, list) or not isinstance(end_bots, list) or len(start_bots) != wanted or len(end_bots) != wanted:
        raise RuntimeError(f'expected per-bot boundary snapshots for {wanted} bots')
    per_bot_work = []
    per_bot_server = []
    for a, b in zip(start_bots, end_bots, strict=True):
        if a.get('name') != b.get('name'):
            raise RuntimeError(f'per-bot boundary mismatch: {a.get("name")!r} vs {b.get("name")!r}')
        for bot in (a, b):
            if bot.get('failed') or not bot.get('online', True) or not bot.get('ready', True):
                raise RuntimeError(f'{bot.get("name")} was not healthy at window boundary')
        client = {'name': b['name']}
        for key in PER_BOT_CLIENT_FIELDS:
            delta = b[key] - a[key]
            if delta < 0:
                raise RuntimeError(f'{b["name"]} counter {key} went backwards during measurement')
            client[key] = delta
        activities = dict(zip(ACTIVITIES, (y - x for x, y in zip(a['activity_ticks'], b['activity_ticks'], strict=True)),
                              strict=True))
        if any(v < 0 for v in activities.values()):
            raise RuntimeError(f'{b["name"]} activity_ticks went backwards during measurement')
        client['activity_ticks'] = activities
        for key in PER_BOT_TRACE_FIELDS:
            client[key] = b.get(key)
        per_bot_work.append(client)
        server = {'name': b['name']}
        for key in PER_BOT_SERVER_FIELDS:
            delta = b[key] - a[key]
            if delta < 0:
                raise RuntimeError(f'{b["name"]} server counter {key} went backwards during measurement')
            server[key] = delta
        per_bot_server.append(server)
    return per_bot_work, per_bot_server


def bytes_per_player_second(per_bot, run_seconds, join_every):
    """Each bot's wire bytes divided by its time online from login to the end of the run."""
    counted = [(i, b) for i, b in enumerate(per_bot) if 'bytes_in' in b and not b.get('error')]
    online = sum(max(run_seconds - i * join_every, 0) for i, _ in counted)
    if not counted or online <= 0:
        return None
    return {k: round(sum(b.get(k, 0) for _, b in counted) / online) for k in ('bytes_in', 'bytes_out')}


def summarize(kind, args, ticks, rss, cpu, gametime, window_seconds, summary, start_seconds, run_seconds):
    mean = lambda xs: round(statistics.fmean(xs), 2) if xs else None
    joins = [b['joined_after_ms'] for b in summary.get('per_bot', []) if b.get('joined_after_ms', 0) > 0]
    bandwidth = bytes_per_player_second(summary.get('per_bot', []), run_seconds, args.join_every)
    return {
        'server': kind,
        'bots': args.bots,
        'behaviour': args.behaviour,
        'start_seconds': start_seconds,
        'tps': UNSUPPORTED if gametime is None or None in gametime else tps(*gametime, window_seconds),
        'mspt': {k: UNSUPPORTED if ticks is None else mean([t[k] for t in ticks])
                 for k in ('average', 'p50', 'p95', 'p99')},
        'mspt_worst_p99': UNSUPPORTED if ticks is None else max((t['p99'] for t in ticks), default=None),
        'rss_mb': {'mean': mean([r / 1e6 for r in rss]), 'max': round(max(rss) / 1e6, 1) if rss else None},
        'cpu_percent': mean(cpu),
        'bytes_per_player_second': bandwidth,
        'join_ms': {'p50': percentile(joins, 50), 'worst': max(joins, default=None)},
        'bots_joined': summary.get('joined'),
        'bots_failed': [b for b in summary.get('per_bot', []) if b.get('error')],
        'chunks_total': summary.get('chunks'),
        'tick_queries': UNSUPPORTED if ticks is None else len(ticks),
    }


def format_profile(profile):
    if not isinstance(profile, dict):
        return '-'
    if 'error' in profile:
        return f'failed: {profile["error"].splitlines()[0]}'
    if not profile.get('recording', True):
        return UNSUPPORTED if profile.get('reason') == UNSUPPORTED else 'off'
    parts = []
    if profile.get('seconds') is not None:
        parts.append(f'{profile["seconds"]} s')
    if profile.get('ticks') is not None:
        parts.append(f'{profile["ticks"]} ticks')
    suffix = f' ({", ".join(parts)})' if parts else ''
    return f'{profile.get("path", "-")}{suffix}'


def table(runs):
    """The Markdown table of the design: one column per server, one row per measure."""
    ok = [r for r in runs if 'error' not in r]
    head = '| | ' + ' | '.join(r['server'] for r in ok) + ' |\n|---|' + '---|' * len(ok) + '\n'
    def cell(r, path):
        value = r
        for key in path:
            value = value.get(key) if isinstance(value, dict) else None
        return '-' if value is None else str(value)
    rows = [
        ('Players', ('bots',)),
        ('Entities loaded', ('loaded', 'entities')),
        ('TPS', ('tps',)),
        ('Tick method median ms', ('raw_ticks', 'mspt', 'median')),
        ('Tick method p95 ms', ('raw_ticks', 'mspt', 'p95')),
        ('Tick method p99 ms', ('raw_ticks', 'mspt', 'p99')),
        ('MSPT average (mean of 5 s queries)', ('mspt', 'average')),
        ('MSPT p99 (mean of 5 s queries)', ('mspt', 'p99')),
        ('MSPT p99 (worst query)', ('mspt_worst_p99',)),
        ('RSS mean MB', ('rss_mb', 'mean')),
        ('CPU %', ('cpu_percent',)),
        ('Bytes in per player and s online', ('bytes_per_player_second', 'bytes_in')),
        ('Join p50 ms', ('join_ms', 'p50')),
        ('Join worst ms', ('join_ms', 'worst')),
        ('Start s', ('start_seconds',)),
    ]
    body = ''.join(f'| {name} | ' + ' | '.join(cell(r, path) for r in ok) + ' |\n' for name, path in rows)
    body += '| Profile | ' + ' | '.join(format_profile(r.get('profile')) for r in ok) + ' |\n'
    failed = ''.join(f'\n{r["server"]} failed: {r["error"].splitlines()[0]}\n' for r in runs if 'error' in r)
    return head + body + failed


def run_failed(run):
    return 'error' in run or (isinstance(run.get('profile'), dict) and 'error' in run['profile'])


def comparison_settings(args):
    try:
        bounds = {key: float(value) for key, value in (item.split('=', 1) for item in args.noise)}
    except ValueError:
        sys.exit('--noise requires METRIC=MS')
    if set(bounds) != set(METRICS) or any(not math.isfinite(n) or n < 0 for n in bounds.values()):
        sys.exit('--noise needs finite nonnegative bounds for median, p95 and p99')
    if (args.pairs < 2 or args.server != ['sunrise'] or not args.raw_ticks or not args.pre_generated
            or args.profile is not None or args.save_world or not args.build_command):
        sys.exit('comparison needs at least two pairs, a saved Sunrise spread, a common build command and capture off')
    if bool(args.engine) != bool(args.compare_engine):
        sys.exit('supply explicit engines for both arms or use both supervisors’ default engines')
    return bounds


def _delta_pair(a_val, b_val):
    delta = (b_val - a_val) if isinstance(a_val, (int, float)) and isinstance(b_val, (int, float)) else None
    return {'a': a_val, 'b': b_val, 'delta': delta}


def _check_per_bot_workload(a, b, label):
    """Returns workload mismatch problems comparing per-bot evidence and aggregate consistency."""
    problems = []
    per_a, per_b = a.get('per_bot_work'), b.get('per_bot_work')
    if not isinstance(per_a, list) or not isinstance(per_b, list) or not per_a or not per_b:
        return [f'{label} is missing per_bot_work']
    if len(per_a) != len(per_b):
        return [f'{label} differs in per_bot_work count ({len(per_a)} vs {len(per_b)})']
    mismatches = []
    for index, (bot_a, bot_b) in enumerate(zip(per_a, per_b, strict=True)):
        if bot_a != bot_b:
            fields = sorted(k for k in set(bot_a) | set(bot_b) if bot_a.get(k) != bot_b.get(k))
            name = bot_a.get('name') or bot_b.get('name') or f'bot[{index}]'
            mismatches.append(f'{name}: {", ".join(fields)}')
    if mismatches:
        shown = '; '.join(mismatches[:5])
        extra = f' (+{len(mismatches) - 5} more)' if len(mismatches) > 5 else ''
        problems.append(f'{label} differs in per_bot_work ({shown}{extra})')
    work_a, work_b = a.get('work') or {}, b.get('work') or {}
    for key in CLIENT_WORK_FIELDS:
        if key in work_a or key in work_b:
            if work_a.get(key) != work_b.get(key):
                problems.append(f'{label} differs in work.{key}')
    if ('activity_ticks' in work_a or 'activity_ticks' in work_b) and work_a.get('activity_ticks') != work_b.get('activity_ticks'):
        problems.append(f'{label} differs in work.activity_ticks')
    for arm_name, run, per_bot in (('a', a, per_a), ('b', b, per_b)):
        work = run.get('work') or {}
        for key in PER_BOT_CLIENT_FIELDS:
            if key in work and all(key in bot for bot in per_bot):
                if sum(bot[key] for bot in per_bot) != work[key]:
                    problems.append(f'{label} arm {arm_name} work.{key} disagrees with per_bot_work sum')
        if isinstance(work.get('activity_ticks'), dict) and all(isinstance(bot.get('activity_ticks'), dict) for bot in per_bot):
            for activity in ACTIVITIES:
                if activity in work['activity_ticks']:
                    total = sum(bot['activity_ticks'].get(activity, 0) for bot in per_bot)
                    if total != work['activity_ticks'][activity]:
                        problems.append(f'{label} arm {arm_name} work.activity_ticks.{activity} disagrees with per_bot_work sum')
    return problems


def _check_tick_boundaries(run, arm_label):
    problems = []
    window = run.get('window') or {}
    start_tick, end_tick = window.get('start_tick'), window.get('end_tick')
    start_drained = window.get('start_drained_tick')
    end_drained = window.get('end_drained_tick')
    for side, drained, tick in (('start', start_drained, start_tick), ('end', end_drained, end_tick)):
        if drained is not None and not (isinstance(drained, int) and isinstance(tick, int) and drained < tick):
            problems.append(f'{arm_label} {side} boundary fence invalid (drained={drained}, tick={tick})')
    if (isinstance(start_tick, int) and isinstance(end_drained, int) and end_drained < start_tick):
        problems.append(
            f'{arm_label} end_drained_tick ({end_drained}) precedes start_tick ({start_tick})')
    raw = run.get('raw_ticks') or {}
    method_ns = raw.get('method_ns')
    fenced_count = raw.get('fenced_sample_count')
    if isinstance(start_tick, int) and isinstance(end_tick, int):
        if end_tick <= start_tick:
            problems.append(f'{arm_label} invalid tick span ({start_tick}..{end_tick})')
        elif fenced_count is not None and fenced_count != end_tick - start_tick:
            problems.append(
                f'{arm_label} fenced_sample_count ({fenced_count}) disagrees with tick span ({start_tick}..{end_tick})')
    if method_ns is not None:
        if raw.get('count') is not None and raw['count'] != len(method_ns):
            problems.append(f'{arm_label} raw_ticks count ({raw["count"]}) disagrees with method_ns ({len(method_ns)})')
        if isinstance(start_tick, int) and isinstance(end_drained, int) and end_drained >= start_tick:
            expected_scored = end_drained - start_tick + 1
            if len(method_ns) != expected_scored:
                problems.append(
                    f'{arm_label} raw_ticks count ({len(method_ns)}) disagrees with scored span ({start_tick}..={end_drained})')
        elif isinstance(start_tick, int) and isinstance(end_tick, int) and len(method_ns) != end_tick - start_tick:
            problems.append(
                f'{arm_label} raw_ticks count ({len(method_ns)}) disagrees with tick span ({start_tick}..{end_tick})')
    if (raw.get('post_drain_ticks') is not None and isinstance(end_tick, int) and isinstance(end_drained, int)
            and raw['post_drain_ticks'] != end_tick - 1 - end_drained):
        problems.append(f'{arm_label} post_drain_ticks ({raw["post_drain_ticks"]}) disagrees with end fence')
    return problems


def _pair_diagnostics(pair, a, b):
    """Server-dependent counters retained per pair to explain performance deltas."""
    work_a, work_b = a.get('work') or {}, b.get('work') or {}
    win_a, win_b = a.get('window') or {}, b.get('window') or {}
    raw_a, raw_b = a.get('raw_ticks') or {}, b.get('raw_ticks') or {}
    return {
        'stage': pair['stage'],
        'index': pair['index'],
        'order': pair['order'],
        'game_ticks': _delta_pair(win_a.get('game_ticks'), win_b.get('game_ticks')),
        'bot_ticks': _delta_pair(win_a.get('bot_ticks'), win_b.get('bot_ticks')),
        'drained_ticks': {
            'a': {'start': win_a.get('start_drained_tick'), 'end': win_a.get('end_drained_tick')},
            'b': {'start': win_b.get('start_drained_tick'), 'end': win_b.get('end_drained_tick')},
        },
        'post_drain_ticks': {'a': raw_a.get('post_drain_ticks'), 'b': raw_b.get('post_drain_ticks')},
        'server_work': {key: _delta_pair(work_a.get(key), work_b.get(key)) for key in SERVER_WORK_FIELDS},
        'loaded_start': {'a': a.get('loaded_start'), 'b': b.get('loaded_start')},
        'loaded': {'a': a.get('loaded'), 'b': b.get('loaded')},
    }


def compare(pairs, bounds):
    problems = []
    identities = {}
    diagnostics = []
    for pair in pairs:
        a, b = pair['runs']['a'], pair['runs']['b']
        label = f'{pair["stage"]} pair {pair["index"]}'
        if run_failed(a) or run_failed(b) or not a.get('raw_ticks') or not b.get('raw_ticks'):
            problems.append(f'{label} has a failed or incomplete run')
            continue
        diagnostics.append(_pair_diagnostics(pair, a, b))
        for key in ('world_sha256', 'spread_positions'):
            if a.get(key) != b.get(key):
                problems.append(f'{label} differs in {key}')
        for key in ('loaded_start', 'loaded'):
            if (a.get(key) or {}).get('players') != (b.get(key) or {}).get('players'):
                problems.append(f'{label} differs in {key}.players')
        problems.extend(_check_tick_boundaries(a, f'{label} arm a'))
        problems.extend(_check_tick_boundaries(b, f'{label} arm b'))
        problems.extend(_check_per_bot_workload(a, b, label))
        for arm, run in (('a', a), ('b' if pair['stage'] == 'ab' else 'a', b)):
            for key in ('server_binary', 'engine_binary', 'bot_binary', 'resources_manifest', 'world_sha256'):
                identity = (arm if key in ('server_binary', 'engine_binary') else 'common', key)
                digest = run[key] if key == 'world_sha256' else run[key]['sha256']
                if digest != identities.setdefault(identity, digest):
                    problems.append(f'{label} changed {key} for {identity[0]}')
    figures = {}
    for metric, bound in bounds.items():
        stages = {}
        for stage in ('aa', 'ab'):
            rows = []
            for pair in pairs:
                a, b = pair['runs']['a'], pair['runs']['b']
                if pair['stage'] == stage and not (run_failed(a) or run_failed(b)) and (
                        a.get('raw_ticks') and b.get('raw_ticks')):
                    x, y = (r['raw_ticks']['mspt'][metric] for r in (a, b))
                    rows.append({'order': pair['order'], 'a': x, 'b': y, 'delta': y - x})
            stages[stage] = rows
        noise = [abs(r['delta']) for r in stages['aa']]
        if not noise:
            problems.append(f'A/A {metric} has no qualifying pairs')
        elif max(noise) > bound:
            problems.append(f'A/A {metric} exceeds its noise bound')
        order = {o: statistics.median(group) for o in ('ab', 'ba')
                 if (group := [r['delta'] for r in stages['ab'] if r['order'] == o])}
        if len(order) == 2 and abs(order['ab'] - order['ba']) > bound:
            problems.append(f'A/B {metric} differs by run order')
        effect = None if len(order) != 2 else statistics.mean(order.values())
        verdict = ('inconclusive' if effect is None else
                   'faster' if effect < -bound else 'slower' if effect > bound else 'equal')
        figures[metric] = {'bound_ms': bound, 'max_aa_delta_ms': max(noise, default=None), 'pairs': stages,
                           'ab_order_medians_ms': order, 'ab_delta_ms': effect, 'verdict': verdict}
    directions = {r['verdict'] for r in figures.values()} - {'equal'}
    if len(directions) > 1 or 'inconclusive' in directions:
        problems.append('metrics do not yield a shared direction')
    return {'verdict': 'inconclusive' if problems else next(iter(directions), 'equal'),
            'reasons': problems, 'metrics_ms': figures, 'diagnostics': diagnostics}


def run_comparison(args, report, report_path, run_once_fn):
    bounds = comparison_settings(args)
    report['noise_ms'] = bounds
    report['pairs'] = []
    lab.write_json(report_path, report)
    candidate = argparse.Namespace(**vars(args))
    candidate.exe = args.compare_exe or args.exe
    candidate.engine = args.compare_engine
    candidate.server_commit = args.compare_commit
    for phase, right in (('aa', args), ('ab', candidate)):
        for index in range(args.pairs):
            order = 'ab' if len(report['pairs']) % 2 == 0 else 'ba'
            pair = {'stage': phase, 'index': index + 1, 'order': order, 'runs': {}}
            report['pairs'].append(pair)
            for arm in order:
                directory = args.out / f'{phase}-{index + 1}-{arm}'
                directory.mkdir()
                print(f'{phase.upper()} pair {index + 1}, arm {arm}...', flush=True)
                pair['runs'][arm] = run_once_fn('sunrise', args if arm == 'a' else right, directory)
                lab.write_json(report_path, report)
    report['comparison'] = compare(report['pairs'], bounds)
    lab.write_json(report_path, report)
    print(f'{report["comparison"]["verdict"]}. Wrote {report_path}')
    return int(report['comparison']['verdict'] == 'inconclusive')
