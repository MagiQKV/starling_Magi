"""Profile capture lifecycle, environment sanitization, and window helpers for server_bench."""

from dataclasses import dataclass
import gzip
import inspect
import json
import math
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import time
import uuid
import zlib

ROOT = Path(__file__).resolve().parents[1]
EXE = '.exe' if os.name == 'nt' else ''
BIN = Path(os.environ.get('SUNRISE_BENCH_BIN', ROOT / 'target/release'))
PERF = BIN / f'sunrise-perf{EXE}'

REPORT_MAX_SECONDS = 600
RUN_RECORD = 'server-bench-run'
SIDE_SERVER = 2
STOP_REASONS = {
    1: 'normal',
    2: 'window_cap',
    3: 'disconnected',
    4: 'shutdown',
}
STRIPPED_PROFILE_ENV = (
    'SUNRISE_TRACE',
    'SUNRISE_PROFILE',
    'SUNRISE_STARTUP_TRACE',
    'SUNRISE_SHADER_PACK_TIMING',
    'SUNRISE_GPU_PASS_DETAIL',
)

PROFILE_STARTED = re.compile(r'(?:^|\]: )Sunrise: capturing to (.+?\.hzperf)\s*$')
SAVED = re.compile(r'(?:^|\]: )Sunrise: Saved (.+?\.hzperf) \(the file stays')
PROFILE_START_FAILED = re.compile(
    r'A performance report is already being recorded'
    r'|sunrise-report \[SECONDS \| stop \| status\]'
    r'|(?:^|\]: )Sunrise: could not start the performance capture: .+'
    r'|(?:System chat: )?sunrise-report\b.*<--\[HERE\]'
    r'|console line refused: .+'
)
PROFILE_SAVE_FAILED = re.compile(r'(?:^|\]: )Sunrise: could not write the performance capture: .+')
SUPERVISOR_CRASHED = re.compile(r'\[Supervisor/(?:WARN|ERROR)\]: The game stopped unexpectedly')


@dataclass
class ProfileSession:
    capture_path: str
    after_start: int
    requested_seconds: int
    ack_delay_seconds: float
    capped: bool
    command: str


@dataclass
class CaptureBounds:
    started_unix_s: float
    duration_s: float
    stop_reason: str


def _read_varint(data: bytes, pos: int) -> tuple[int, int]:
    value = 0
    shift = 0
    while True:
        if pos >= len(data):
            raise ValueError('truncated protobuf varint')
        byte = data[pos]
        pos += 1
        value |= (byte & 0x7F) << shift
        if not (byte & 0x80):
            return value, pos
        shift += 7
        if shift >= 70:
            raise ValueError('protobuf varint exceeds 64 bits')


def _iter_fields(data: bytes):
    pos = 0
    end = len(data)
    while pos < end:
        tag, pos = _read_varint(data, pos)
        field_num = tag >> 3
        wire_type = tag & 0x7
        if field_num == 0:
            raise ValueError('invalid protobuf field number 0')
        if wire_type == 0:
            value, pos = _read_varint(data, pos)
        elif wire_type == 1:
            if pos + 8 > end:
                raise ValueError('truncated protobuf 64-bit field')
            value = data[pos:pos + 8]
            pos += 8
        elif wire_type == 2:
            length, pos = _read_varint(data, pos)
            if pos + length > end:
                raise ValueError('truncated protobuf length-delimited field')
            value = data[pos:pos + length]
            pos += length
        elif wire_type == 5:
            if pos + 4 > end:
                raise ValueError('truncated protobuf 32-bit field')
            value = data[pos:pos + 4]
            pos += 4
        else:
            raise ValueError(f'unknown protobuf wire type {wire_type}')
        yield field_num, wire_type, value


def _parse_start(payload: bytes) -> tuple[int, int | None]:
    side = 0
    started_unix_ms = None
    for field_num, wire_type, value in _iter_fields(payload):
        if field_num == 1 and wire_type == 0:
            side = value
        elif field_num == 4 and wire_type == 0:
            started_unix_ms = value - (1 << 64) if value >= (1 << 63) else value
    return side, started_unix_ms


def _parse_stop(payload: bytes) -> tuple[int, float, str]:
    side = 0
    duration_s = 0.0
    reason = 'unspecified'
    for field_num, wire_type, value in _iter_fields(payload):
        if field_num == 1 and wire_type == 0:
            side = value
        elif field_num == 2 and wire_type == 1:
            duration_s = struct.unpack('<d', value)[0]
        elif field_num == 3 and wire_type == 0:
            reason = STOP_REASONS.get(value, 'unspecified')
    return side, duration_s, reason


def _pick_side_message(messages, label):
    for msg in messages:
        if msg[0] == SIDE_SERVER:
            return msg
    if len(messages) == 1:
        return messages[0]
    raise ValueError(f'capture missing server {label} message')


def read_capture_bounds(path: Path) -> CaptureBounds:
    """Decode server Start/Stop timing bounds from a gzipped .hzperf capture."""
    with gzip.open(path, 'rb') as handle:
        data = handle.read()
    starts = []
    stops = []
    for field_num, wire_type, value in _iter_fields(data):
        if field_num == 2 and wire_type == 2:
            starts.append(_parse_start(value))
        elif field_num == 23 and wire_type == 2:
            stops.append(_parse_stop(value))
    if not starts:
        raise ValueError('capture missing Start message')
    if not stops:
        raise ValueError('capture missing Stop message')
    _, started_unix_ms = _pick_side_message(starts, 'Start')
    _, duration_s, stop_reason = _pick_side_message(stops, 'Stop')
    if started_unix_ms is None or started_unix_ms <= 0:
        raise ValueError(f'invalid capture started_unix_ms: {started_unix_ms!r}')
    if not math.isfinite(duration_s) or duration_s < 0.0:
        raise ValueError(f'invalid capture duration_s: {duration_s!r}')
    return CaptureBounds(
        started_unix_s=started_unix_ms / 1000.0,
        duration_s=duration_s,
        stop_reason=stop_reason,
    )


def benchmark_server_env(base_env=None) -> dict[str, str]:
    env = dict(os.environ if base_env is None else base_env)
    for key in STRIPPED_PROFILE_ENV:
        env.pop(key, None)
    return env


def make_invocation_id() -> str:
    """Return a unique UTC-stamped identifier for one benchmark invocation."""
    return f'{time.strftime("%Y%m%d-%H%M%S", time.gmtime())}-{uuid.uuid4().hex[:6]}'


def _call_with_timeout(fn, *args, timeout):
    try:
        params = list(inspect.signature(fn).parameters.values())
    except (TypeError, ValueError):
        return fn(*args)
    if any(p.name == 'timeout' or p.kind is inspect.Parameter.VAR_KEYWORD for p in params):
        return fn(*args, timeout=timeout)
    positional = [
        p for p in params
        if p.kind in (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
    ]
    if len(positional) > len(args) or any(p.kind is inspect.Parameter.VAR_POSITIONAL for p in params):
        return fn(*args, timeout)
    return fn(*args)


def report_line(seconds, extra=''):
    """The console line that records the measure window; the game ends a report at REPORT_MAX_SECONDS."""
    return ' '.join(['sunrise-report', str(min(int(seconds), REPORT_MAX_SECONDS)), *extra.split()])


def saved_capture(lines, expected_path=None):
    """Return the saved capture path logged in `lines`, matching `expected_path` when given."""
    for line in lines:
        if found := SAVED.search(line):
            path = found.group(1)
            if expected_path is None or path == expected_path:
                return path
    return None


def build_profile_coverage(session, measured_seconds, wall_start, *, saved=False):
    measured = round(float(measured_seconds), 3)
    start_unix = round(float(wall_start), 3)
    return {
        'complete': False,
        'partial': False,
        'capped': session.capped,
        'cap_seconds': REPORT_MAX_SECONDS,
        'requested_seconds': session.requested_seconds,
        'measured_seconds': measured,
        'start_offset_seconds': 0.0,
        'end_offset_seconds': 0.0,
        'covered_seconds': 0.0,
        'start_unix': start_unix,
        'end_unix': start_unix,
        'ack_delay_seconds': round(session.ack_delay_seconds, 3),
        'capture_path': session.capture_path,
        'saved': bool(saved),
        'attached': False,
    }


def build_capture_coverage(session, measured_seconds, wall_start, wall_end, bounds: CaptureBounds, *, attached=True):
    measured = round(float(measured_seconds), 3)
    actual_start_unix = round(bounds.started_unix_s, 3)
    actual_end_unix = round(bounds.started_unix_s + bounds.duration_s, 3)
    overlap_start = max(wall_start, bounds.started_unix_s)
    overlap_end = min(wall_end, bounds.started_unix_s + bounds.duration_s)
    covered_seconds = round(max(0.0, overlap_end - overlap_start), 3)
    capture_seconds = round(bounds.duration_s, 3)
    start_offset_seconds = round(bounds.started_unix_s - wall_start, 3)
    end_offset_seconds = round((bounds.started_unix_s + bounds.duration_s) - wall_start, 3)
    tol = min(1.5, max(0.5, measured * 0.1))
    capped = session.capped or bounds.stop_reason == 'window_cap'
    normal_stop = bounds.stop_reason == 'normal'
    covers_window = (
        (not capped)
        and normal_stop
        and bounds.duration_s >= max(0.0, measured - tol)
        and covered_seconds >= max(0.0, measured - tol)
    )
    complete = bool(attached and covers_window)
    partial = (not complete) and covered_seconds > 0.0
    return {
        'complete': complete,
        'partial': partial,
        'capped': capped,
        'cap_seconds': REPORT_MAX_SECONDS,
        'requested_seconds': session.requested_seconds,
        'measured_seconds': measured,
        'capture_seconds': capture_seconds,
        'stop_reason': bounds.stop_reason,
        'start_offset_seconds': start_offset_seconds,
        'end_offset_seconds': end_offset_seconds,
        'covered_seconds': covered_seconds,
        'start_unix': actual_start_unix,
        'end_unix': actual_end_unix,
        'ack_delay_seconds': round(session.ack_delay_seconds, 3),
        'capture_path': session.capture_path,
        'saved': True,
        'attached': bool(attached),
    }


def build_failed_profile_coverage(requested_seconds, measured_seconds):
    raw = int(requested_seconds)
    return {
        'complete': False,
        'partial': False,
        'capped': raw > REPORT_MAX_SECONDS,
        'cap_seconds': REPORT_MAX_SECONDS,
        'requested_seconds': min(raw, REPORT_MAX_SECONDS),
        'measured_seconds': round(float(measured_seconds), 3),
        'covered_seconds': 0.0,
        'saved': False,
        'attached': False,
    }


def attach_run(capture, record, directory, run=subprocess.run):
    """Adds the run's record to the capture as an attachment, with sunrise-perf."""
    body = Path(directory) / 'run-record.json'
    body.write_text(json.dumps(record))
    run([PERF, 'attach', capture, '--name', RUN_RECORD, '--body', body], check=True, capture_output=True, text=True)


def start_profile(server, kind, args, *, timeout=None, poll_interval=0.05,
                  monotonic=time.monotonic, sleep=time.sleep) -> ProfileSession | None:
    """Request a Sunrise capture and wait for its ack after the pre-command log cursor."""
    if args.profile is None or kind != 'sunrise':
        return None
    requested = min(int(args.seconds), REPORT_MAX_SECONDS)
    capped = args.seconds > REPORT_MAX_SECONDS
    cmd = report_line(args.seconds, args.profile)
    cursor = server.count()
    sent_at = monotonic()
    server.console(cmd)
    while True:
        lines = server.since(cursor)
        for idx, line in enumerate(lines):
            if found := PROFILE_STARTED.search(line):
                return ProfileSession(
                    capture_path=found.group(1),
                    after_start=cursor + idx + 1,
                    requested_seconds=requested,
                    ack_delay_seconds=max(0.0, monotonic() - sent_at),
                    capped=capped,
                    command=cmd,
                )
            if PROFILE_START_FAILED.search(line):
                raise RuntimeError(f'profile capture refused: {line.strip()}')
            if SUPERVISOR_CRASHED.search(line):
                raise RuntimeError(f'server crashed while starting profile capture: {line.strip()}')
        process = getattr(server, 'process', None)
        if process is not None and process.poll() is not None:
            raise RuntimeError('the server exited while starting profile capture:\n'
                               + '\n'.join(server.since(0)[-20:]))
        if timeout is not None and monotonic() - sent_at >= timeout:
            raise RuntimeError(f'no {PROFILE_STARTED.pattern!r} within {timeout} s')
        sleep(poll_interval)


def _resolve_window(result, session, wall_start, wall_end):
    window = result.get('measure_window') if isinstance(result.get('measure_window'), dict) else {}
    existing = result.get('profile_coverage') if isinstance(result.get('profile_coverage'), dict) else {}
    measured = float(existing.get('measured_seconds', result.get('measured_seconds', session.requested_seconds)))
    if wall_start is None:
        wall_start = window.get('start_unix', existing.get('start_unix'))
    if wall_start is None:
        wall_start = 0.0
    if wall_end is None:
        wall_end = window.get('end_unix')
    if wall_end is None:
        wall_end = float(wall_start) + measured
    return measured, float(wall_start), float(wall_end)


def finish_profile(server, session, result, out, name, *, run=subprocess.run,
                   timeout=120, poll_interval=0.2, monotonic=time.monotonic, sleep=time.sleep,
                   wall_start=None, wall_end=None):
    """Wait for the active session's saved capture, verify bounds, copy it, and attach the run record."""
    if session is None:
        return
    directory = Path(server.directory)
    out = Path(out)
    measured, win_start, win_end = _resolve_window(result, session, wall_start, wall_end)
    started_wait = monotonic()
    dest = out / f'{name}.hzperf'
    copied = False
    try:
        while True:
            lines = server.since(session.after_start)
            saved_path = saved_capture(lines, expected_path=session.capture_path)
            if saved_path is not None:
                break
            for line in lines:
                if PROFILE_SAVE_FAILED.search(line):
                    raise RuntimeError(f'profile capture save failed: {line.strip()}')
                if SUPERVISOR_CRASHED.search(line):
                    raise RuntimeError(f'server crashed before saving profile capture: {line.strip()}')
            process = getattr(server, 'process', None)
            if process is not None and process.poll() is not None:
                raise RuntimeError('the server exited before saving profile capture:\n'
                                   + '\n'.join(server.since(0)[-20:]))
            if monotonic() - started_wait >= timeout:
                raise RuntimeError(f'no saved capture for {session.capture_path!r} within {timeout} s')
            sleep(poll_interval)
        source = Path(saved_path)
        if not source.is_absolute():
            source = directory / source
        out.mkdir(parents=True, exist_ok=True)
        try:
            with source.open('rb') as src:
                with dest.open('xb') as dst:
                    copied = True
                    shutil.copyfileobj(src, dst)
        except FileExistsError:
            raise RuntimeError(f'refusing to overwrite existing capture {dest.name}') from None
        bounds = read_capture_bounds(dest)
    except (RuntimeError, OSError, ValueError, EOFError, zlib.error) as error:
        if copied:
            try:
                dest.unlink(missing_ok=True)
            except OSError:
                pass
        result['profile_error'] = str(error)
        result.pop('profile', None)
        result['profile_coverage'] = build_profile_coverage(session, measured, win_start, saved=False)
        return
    result['profile'] = dest.name
    result['profile_coverage'] = build_capture_coverage(
        session, measured, win_start, win_end, bounds, attached=True)
    try:
        attach_run(dest, {k: v for k, v in result.items() if k != 'bots_failed'}, directory, run)
    except (subprocess.CalledProcessError, OSError) as error:
        result['profile_coverage']['attached'] = False
        result['profile_coverage']['complete'] = False
        result['profile_error'] = str(error)


def sample_server_window(
    server,
    seconds,
    *,
    sample_usage,
    query_tick,
    load_status=None,
    interval=1.0,
    query_interval=5.0,
    monotonic=time.monotonic,
    sleep=time.sleep,
    start_at=None,
    deadline=None,
):
    """Sample RSS, CPU, and tick timings up to the single measurement deadline."""
    measure_start = monotonic() if start_at is None else start_at
    measure_deadline = measure_start + seconds if deadline is None else deadline
    _, last_cpu = sample_usage(server.process.pid)
    last_time = monotonic()
    next_query = measure_start
    rss, cpu, ticks, load_samples, sample_failures = [], [], [], [], 0
    while True:
        remaining = measure_deadline - monotonic()
        if remaining <= 0:
            break
        sleep(min(interval, remaining))
        now = monotonic()
        if now > measure_deadline:
            break
        r, c = sample_usage(server.process.pid)
        sampled_at = monotonic()
        if sampled_at > measure_deadline:
            break
        rss.append(r)
        dt = sampled_at - last_time
        cpu.append((c - last_cpu) / dt * 100 if dt > 0 else 0.0)
        last_cpu, last_time = c, sampled_at
        now = sampled_at
        if now >= next_query:
            query_started = monotonic()
            query_remaining = measure_deadline - query_started
            if query_remaining <= 0:
                break
            if load_status is not None:
                try:
                    game = _call_with_timeout(load_status, timeout=query_remaining)
                    if not game:
                        raise ValueError('no game status sample')
                except (subprocess.SubprocessError, OSError, ValueError):
                    if monotonic() > measure_deadline:
                        break
                    sample_failures += 1
                else:
                    if monotonic() > measure_deadline:
                        break
                    ticks.append(game['mspt'])
                    load_samples.append({
                        'seconds': round(now - measure_start, 2),
                        'tps': game['tps'],
                        'mspt': game['mspt'],
                        'levels': game.get('levels', []),
                        'players': {
                            p['name']: {
                                'ping_ms': p['ping_ms'],
                                'position': p['position'],
                                'pending_send_bytes': p.get('pending_send_bytes'),
                            }
                            for p in game['players']
                        },
                    })
            else:
                t = _call_with_timeout(query_tick, server, timeout=query_remaining)
                if monotonic() > measure_deadline:
                    break
                if t is not None:
                    ticks.append(t)
            next_query = now + query_interval
    return measure_start, min(monotonic(), measure_deadline), rss, cpu, ticks, load_samples, sample_failures


def select_bot_window(measured, measure_start, measure_end):
    """Return bot throughput samples whose monotonic timestamps fall inside [measure_start, measure_end]."""
    return [sample for at, sample in measured if measure_start <= at <= measure_end]
