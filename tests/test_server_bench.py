import contextlib
import gzip
import io
import json
import os
import re
import struct
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import tools.server_bench as sb
from tools.server_bench import (DONE, PERF, PUMPKIN_READY, REPORT_MAX_SECONDS, RUN_RECORD,
                                STRIPPED_PROFILE_ENV, TICK_AVERAGE, TICK_PERCENTILES,
                                ProfileSession, apply_spawn_plan, benchmark_server_env,
                                build_profile_coverage, finish_profile, parse_spawn_plan,
                                plan_alternation, pumpkin_config, report_line,
                                sample_server_window, select_bot_window, spawn_plan_equal,
                                start_profile, work)
from tools.server_bench_profile import CaptureBounds, build_capture_coverage, read_capture_bounds


def _encode_varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def _encode_field(field_num: int, wire_type: int, payload: bytes) -> bytes:
    return _encode_varint((field_num << 3) | wire_type) + payload


def _encode_len_delimited(field_num: int, payload: bytes) -> bytes:
    return _encode_field(field_num, 2, _encode_varint(len(payload)) + payload)


def make_capture_bytes(started_unix_s: float, duration_s: float, reason: int = 1, side: int = 2,
                       *, include_stop: bool = True, extra_top_level: bytes = b'') -> bytes:
    start_msg = (
        _encode_field(1, 0, _encode_varint(side))
        + _encode_field(4, 0, _encode_varint(int(round(started_unix_s * 1000))))
    )
    payload = _encode_field(1, 0, _encode_varint(1)) + _encode_len_delimited(2, start_msg) + extra_top_level
    if include_stop:
        stop_msg = (
            _encode_field(1, 0, _encode_varint(side))
            + _encode_field(2, 1, struct.pack('<d', duration_s))
            + _encode_field(3, 0, _encode_varint(reason))
        )
        payload += _encode_len_delimited(23, stop_msg)
    return gzip.compress(payload)


def run(server, bots, sent, new, waited=0.0, behaviour="mixed"):
    return {"server": server, "behaviour": behaviour, "bots": bots, "chunks_per_second": sent,
            "unique_per_second": new, "waited_ticks_per_second": waited}


class ServerBenchWorkTests(unittest.TestCase):
    def test_shares_of_the_busiest_server(self):
        [row] = work([run("sunrise", 10, 98.2, 36.5), run("vanilla", 10, 24.3, 19.1, 12.0)])
        self.assertFalse(row["equal"])
        self.assertEqual(row["servers"]["sunrise"]["chunks_per_second"], {"value": 98.2, "share": 1.0})
        self.assertEqual(row["servers"]["vanilla"]["chunks_per_second"]["share"], 0.247)
        self.assertEqual(row["servers"]["vanilla"]["waited_ticks_per_second"], 12.0)

    def test_equal_within_ten_percent_or_a_chunk(self):
        [row] = work([run("sunrise", 25, 236, 28.9), run("vanilla", 25, 252, 28.9)])
        self.assertTrue(row["equal"])
        # One bot: 0.3 against 1.1 new chunks a second is within a chunk.
        [row] = work([run("sunrise", 1, 9.9, 0.3), run("vanilla", 1, 9.9, 1.1)])
        self.assertTrue(row["equal"])

    def test_only_counts_run_on_several_servers(self):
        failed = dict(run("vanilla", 50, 0, 0), error="watchdog")
        self.assertEqual(work([run("sunrise", 50, 450, 10), failed, run("sunrise", 1, 9, 0.3)]), [])

    def test_each_round_is_compared_on_its_own(self):
        rows = work([dict(run("sunrise", 20, 236, 111), round=0), dict(run("pumpkin", 20, 190, 69), round=0),
                     dict(run("sunrise", 20, 237, 112), round=1), dict(run("pumpkin", 20, 237, 112), round=1)])
        self.assertEqual([(r["round"], r["equal"]) for r in rows], [(0, False), (1, True)])


class ServerBenchLogTests(unittest.TestCase):
    def test_every_server_says_it_is_up_the_same_way(self):
        for line in ['[05:16:10] [Server thread/INFO]: Done (9.762s)! For help, type "help"',
                     '[02:53:58 INFO]: Done (29.649s)! For help, type "help"']:
            self.assertTrue(re.search(DONE, line), line)
        self.assertFalse(re.search(DONE, '[02:53:58 INFO]: Preparing spawn area: Done (12%)'))

    def test_paper_answers_tick_query_as_vanilla_does(self):
        # Paper 26.3 build 205, from a smoke run of this tool.
        self.assertEqual(TICK_AVERAGE.search("Average time per tick: 14.4ms (Target: 50.0ms)").group(1), "14.4")
        self.assertEqual(TICK_PERCENTILES.search(
            "[02:54:10 INFO]: System chat: Percentiles: P50: 1.0ms P95: 34.6ms P99: 764.4ms. Sample: 100").groups(),
            ("1.0", "34.6", "764.4"))
    def test_pumpkin_is_up_once_it_listens(self):
        line = "16:39:19  INFO Server is now running. Connect using port: Java Edition: 127.0.0.1:39811"
        self.assertTrue(re.search(PUMPKIN_READY, line))


# A configuration in the shape Pumpkin writes (made up here: the keys this tool sets).
PUMPKIN_DEFAULTS = '''seed = "17"
default_gamemode = "Survival"
spawn_protection = 16

[logging]
color = true

[networking.query]
enabled = true
address = "0.0.0.0:25565"

[networking.java]
enabled = true
address = "0.0.0.0:25565"
encryption = true
online_mode = true
view_distance = 16
simulation_distance = 10

[networking.bedrock]
enabled = true
address = "0.0.0.0:19132"
online_mode = true
view_distance = 16

[plugins]
enabled = true

[telemetry]
enabled = true
endpoint = "https://example.org/heartbeat"
'''


class PumpkinConfigTests(unittest.TestCase):
    def test_the_benchmark_settings_on_loopback_with_the_extras_off(self):
        text = pumpkin_config(PUMPKIN_DEFAULTS, 27001, SimpleNamespace(seed=12345))
        self.assertIn('seed = "12345"', text)
        self.assertIn('default_gamemode = "Creative"', text)
        self.assertIn('spawn_protection = 0', text)
        java = text.split('[networking.java]')[1].split('[')[0]
        for line in ('address = "127.0.0.1:27001"', 'encryption = false', 'online_mode = false',
                     'view_distance = 10', 'simulation_distance = 10'):
            self.assertIn(line, java)
        self.assertIn('[networking.query]\nenabled = false\naddress = "127.0.0.1:27002"', text)
        self.assertIn('[networking.bedrock]\nenabled = false', text)
        self.assertIn('[plugins]\nenabled = false', text)
        self.assertIn('[telemetry]\nenabled = false\nendpoint = ""', text)
        self.assertNotIn('0.0.0.0:25565', text)
        # Only its own section's keys change: Bedrock keeps its (it is off).
        self.assertIn('address = "0.0.0.0:19132"\nonline_mode = true', text)


class FakeClock:
    def __init__(self, start=100.0):
        self.now = float(start)

    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += max(0.0, float(seconds))


class FakeServer:
    """The console and the log of a server that prints what Sunrise prints."""

    def __init__(self, lines=(), *, directory=None, on_console=None, poll_lines=(), process=None):
        self.typed = []
        self.lines = list(lines)
        self.directory = Path(directory) if directory is not None else Path('.')
        self.on_console = on_console
        self.poll_lines = list(poll_lines)
        self.process = process

    def count(self):
        return len(self.lines)

    def console(self, line):
        self.typed.append(line)
        if self.on_console is not None:
            reply = self.on_console(line)
            if isinstance(reply, str):
                self.lines.append(reply)
            elif reply:
                self.lines.extend(reply)

    def since(self, n):
        if self.poll_lines:
            self.lines.append(self.poll_lines.pop(0))
        return self.lines[n:]

    def wait_for(self, pattern, timeout, after=0):
        if not any(re.search(pattern, l) for l in self.lines[after:]):
            raise RuntimeError(f'no {pattern!r} within {timeout} s')


CAPTURE_PATH = 'reports/profile-20261108-100211Z.hzperf'
STARTED_LINE = f'[Server thread/INFO]: Sunrise: capturing to {CAPTURE_PATH}'
SAVED_LINE = f'[10:02:11] [Server thread/INFO]: Sunrise: Saved {CAPTURE_PATH} (the file stays on your computer)'
STALE_PATH = 'reports/startup-20261108-100000Z.hzperf'
STALE_STARTED_LINE = f'[Server thread/INFO]: Sunrise: capturing to {STALE_PATH}'
STALE_SAVED_LINE = f'[10:00:05] [Server thread/INFO]: Sunrise: Saved {STALE_PATH} (the file stays on your computer)'


def _bench_args(**overrides):
    defaults = dict(
        profile='', seconds=10, warmup=0, join_every=0.0, seed=12345,
        view_distance=10, simulation_distance=10, ground=False, spread_bots=0,
        water_stands=0, spawn_plan=None, out=None, nice=0, gamerule='',
        farm=0, entities='', explore_speed=0, capture=None, connect='127.0.0.1',
        bots_via='', bots_bin='', heap='4g', pumpkin=None, pumpkin_files=None,
    )
    defaults.update(overrides)
    return SimpleNamespace(**defaults)


def _session(capture_path=CAPTURE_PATH, after_start=0, requested_seconds=120,
             ack_delay_seconds=0.0, capped=False, command='sunrise-report 120'):
    return ProfileSession(
        capture_path=capture_path, after_start=after_start,
        requested_seconds=requested_seconds, ack_delay_seconds=ack_delay_seconds,
        capped=capped, command=command,
    )


class ServerBenchProfileTests(unittest.TestCase):
    def test_cli_enables_profile_by_default_and_allows_opt_out(self):
        with tempfile.TemporaryDirectory() as folder:
            for flags, expected in (([], ''), (['--no-profile'], None),
                                    (['--profile=--no-samples'], '--no-samples')):
                argv = ['server_bench.py', '--servers', 'sunrise', '--bots', '1', '--behaviour', 'idle'] + flags
                failed = {'server': 'sunrise', 'bots': 1, 'behaviour': 'idle', 'error': 'fixture'}
                with mock.patch('sys.argv', argv), mock.patch.object(sb.lab, 'LOCAL', Path(folder)), \
                        mock.patch.object(sb, 'versions', return_value={}), \
                        mock.patch.object(sb.subprocess, 'run', return_value=SimpleNamespace(stdout='')), \
                        mock.patch.object(sb, 'run_once', return_value=failed) as run, \
                        contextlib.redirect_stdout(io.StringIO()):
                    sb.main()
                self.assertEqual(run.call_args.args[3].profile, expected)

    def test_the_report_is_asked_for_the_measure_window_with_the_given_flags(self):
        for profile, seconds, line, capped in [
            ('', 300, 'sunrise-report 300', False),
            ('--no-samples', 120, 'sunrise-report 120 --no-samples', False),
            ('', 900, 'sunrise-report 600', True),
        ]:
            clock = FakeClock()
            server = FakeServer(on_console=lambda cmd: STARTED_LINE if cmd.startswith('sunrise-report ') else None)
            args = SimpleNamespace(profile=profile, seconds=seconds)
            session = start_profile(server, 'sunrise', args, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertIsNotNone(session)
            self.assertEqual(server.typed, [line])
            self.assertEqual(report_line(seconds, profile), line)
            self.assertEqual(session.capture_path, CAPTURE_PATH)
            self.assertEqual(session.after_start, 1)
            self.assertEqual(session.requested_seconds, min(seconds, REPORT_MAX_SECONDS))
            self.assertEqual(session.capped, capped)
            self.assertEqual(session.command, line)

    def test_nothing_is_recorded_with_opt_out_or_on_another_server(self):
        server = FakeServer()
        self.assertIsNone(start_profile(server, 'sunrise', SimpleNamespace(profile=None, seconds=300)))
        for kind in ('vanilla', 'paper', 'fabric', 'pumpkin'):
            self.assertIsNone(start_profile(server, kind, SimpleNamespace(profile='', seconds=300)))
        self.assertEqual(server.typed, [])

    def test_the_run_record_is_attached_to_the_capture_the_server_saved(self):
        record = {'server': 'sunrise', 'bots': 25, 'mspt': {'average': 12.4, 'p95': 20.1},
                  'measured_seconds': 120.0, 'measure_window': {'start_unix': 1000.0, 'end_unix': 1120.0, 'seconds': 120.0}}
        calls = []

        def attach(argv, **kwargs):
            body = Path(argv[argv.index('--body') + 1])
            calls.append((argv, json.loads(body.read_text()), kwargs))
            return subprocess.CompletedProcess(argv, 0)

        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            result = dict(record, bots_failed=[{'error': 'connect to 10.0.0.5:25599 refused'}])
            source = directory / CAPTURE_PATH
            source.parent.mkdir()
            capture_bytes = make_capture_bytes(1000.0, 120.0)
            source.write_bytes(capture_bytes)
            output = directory / 'benchmarks'
            session = _session(after_start=1, requested_seconds=120)
            clock = FakeClock()
            finish_profile(FakeServer(['starting', SAVED_LINE], directory=directory),
                           session, result, output, 'sunrise-idle-25',
                           run=attach, monotonic=clock.monotonic, sleep=clock.sleep)
            capture = output / 'sunrise-idle-25.hzperf'
            self.assertEqual(capture.read_bytes(), capture_bytes)
        [(argv, body, kwargs)] = calls
        self.assertEqual(argv[:3], [PERF, 'attach', capture])
        self.assertEqual(argv[3:5], ['--name', RUN_RECORD])
        expected = {k: v for k, v in result.items() if k != 'bots_failed'}
        self.assertEqual(body, expected)
        self.assertTrue(body['profile_coverage']['complete'])
        self.assertFalse(body['profile_coverage']['partial'])
        self.assertTrue(body['profile_coverage']['saved'])
        self.assertTrue(body['profile_coverage']['attached'])
        self.assertEqual(body['profile_coverage']['stop_reason'], 'normal')
        self.assertEqual(body['profile_coverage']['capture_seconds'], 120.0)
        self.assertEqual(body['profile_coverage']['covered_seconds'], 120.0)
        self.assertTrue(kwargs['check'])
        self.assertEqual(result['profile'], capture.name)

    def test_a_server_that_never_saves_leaves_the_run_standing_with_the_reason(self):
        calls = []
        result = {'server': 'sunrise', 'measured_seconds': 60.0}
        clock = FakeClock()
        with tempfile.TemporaryDirectory() as folder:
            session = _session(after_start=1, requested_seconds=60)
            finish_profile(FakeServer(['starting'], directory=folder), session, result, folder, 'sunrise-idle-1',
                           run=lambda *a, **k: calls.append(a), timeout=5.0, poll_interval=1.0,
                           monotonic=clock.monotonic, sleep=clock.sleep)
        self.assertEqual(calls, [])
        self.assertNotIn('profile', result)
        self.assertIn(CAPTURE_PATH, result['profile_error'])
        self.assertFalse(result['profile_coverage']['saved'])
        self.assertFalse(result['profile_coverage']['attached'])
        self.assertFalse(result['profile_coverage']['complete'])

    def test_a_failing_attach_is_noted_and_the_run_stands(self):
        def fails(argv, **kwargs):
            raise subprocess.CalledProcessError(1, argv)

        result = {'server': 'sunrise', 'measured_seconds': 120.0,
                  'measure_window': {'start_unix': 1000.0, 'end_unix': 1120.0, 'seconds': 120.0}}
        clock = FakeClock()
        capture_bytes = make_capture_bytes(1000.0, 120.0)
        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            source = directory / CAPTURE_PATH
            source.parent.mkdir()
            source.write_bytes(capture_bytes)
            finish_profile(FakeServer([SAVED_LINE], directory=directory),
                           _session(after_start=0, requested_seconds=120), result, directory, 'run-1',
                           run=fails, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertEqual((directory / result['profile']).read_bytes(), capture_bytes)
        self.assertIn('profile_error', result)
        self.assertTrue(result['profile_coverage']['saved'])
        self.assertFalse(result['profile_coverage']['attached'])
        self.assertFalse(result['profile_coverage']['complete'])

    def test_early_shutdown_and_short_capture_are_not_marked_complete(self):
        clock = FakeClock()
        ok = lambda *a, **k: subprocess.CompletedProcess(a[0], 0)
        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            source = directory / CAPTURE_PATH
            source.parent.mkdir()

            source.write_bytes(make_capture_bytes(1000.0, 10.0, reason=4))
            shutdown_result = {'server': 'sunrise', 'measured_seconds': 10.0,
                               'measure_window': {'start_unix': 1000.0, 'end_unix': 1010.0, 'seconds': 10.0}}
            finish_profile(FakeServer([SAVED_LINE], directory=directory),
                           _session(after_start=0, requested_seconds=10), shutdown_result,
                           directory / 'out', 'early-shutdown',
                           run=ok, monotonic=clock.monotonic, sleep=clock.sleep)
            cov = shutdown_result['profile_coverage']
            self.assertTrue(cov['saved'])
            self.assertEqual(cov['stop_reason'], 'shutdown')
            self.assertFalse(cov['complete'])
            self.assertTrue(cov['partial'])

            source.write_bytes(make_capture_bytes(2000.0, 2.0, reason=1))
            short_result = {'server': 'sunrise', 'measured_seconds': 5.0,
                            'measure_window': {'start_unix': 2000.0, 'end_unix': 2005.0, 'seconds': 5.0}}
            finish_profile(FakeServer([SAVED_LINE], directory=directory),
                           _session(after_start=0, requested_seconds=5), short_result,
                           directory / 'out', 'short-capture',
                           run=ok, monotonic=clock.monotonic, sleep=clock.sleep)
            cov = short_result['profile_coverage']
            self.assertTrue(cov['saved'])
            self.assertFalse(cov['complete'])
            self.assertTrue(cov['partial'])
            self.assertEqual(cov['capture_seconds'], 2.0)
            self.assertEqual(cov['covered_seconds'], 2.0)

    def test_corrupt_or_missing_stop_capture_is_rejected_and_removed(self):
        clock = FakeClock()
        calls = []
        cases = (
            ('invalid-gzip', b'not-a-gzip-stream'),
            ('missing-stop', make_capture_bytes(1000.0, 10.0, include_stop=False)),
        )
        for label, payload in cases:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as folder:
                directory = Path(folder)
                source = directory / CAPTURE_PATH
                source.parent.mkdir()
                source.write_bytes(payload)
                output = directory / 'out'
                result = {'server': 'sunrise', 'measured_seconds': 10.0,
                          'measure_window': {'start_unix': 1000.0, 'end_unix': 1010.0, 'seconds': 10.0}}
                finish_profile(FakeServer([SAVED_LINE], directory=directory),
                               _session(after_start=0, requested_seconds=10), result, output, label,
                               run=lambda *a, **k: calls.append(a), monotonic=clock.monotonic, sleep=clock.sleep)
                self.assertEqual(calls, [])
                self.assertNotIn('profile', result)
                self.assertIn('profile_error', result)
                self.assertFalse(result['profile_coverage']['saved'])
                self.assertFalse(result['profile_coverage']['attached'])
                self.assertFalse(result['profile_coverage']['complete'])
                self.assertFalse(result['profile_coverage']['partial'])
                self.assertEqual(result['profile_coverage']['covered_seconds'], 0.0)
                self.assertFalse((output / f'{label}.hzperf').exists())

    def test_read_capture_bounds_selects_server_and_validates_fields(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / 'cap.hzperf'
            client_start = _encode_len_delimited(
                2, _encode_field(1, 0, _encode_varint(1)) + _encode_field(4, 0, _encode_varint(500_000)))
            client_stop = _encode_len_delimited(
                23, _encode_field(1, 0, _encode_varint(1)) + _encode_field(2, 1, struct.pack('<d', 1.0))
                + _encode_field(3, 0, _encode_varint(3)))
            path.write_bytes(make_capture_bytes(1000.0, 12.5, reason=1, side=2,
                                                extra_top_level=client_start + client_stop))
            bounds = read_capture_bounds(path)
            self.assertEqual((bounds.started_unix_s, bounds.duration_s, bounds.stop_reason),
                             (1000.0, 12.5, 'normal'))

            for label, bad in (
                ('zero-start', make_capture_bytes(0.0, 10.0)),
                ('negative-duration', make_capture_bytes(1000.0, -1.0)),
                ('nan-duration', make_capture_bytes(1000.0, float('nan'))),
                ('inf-duration', make_capture_bytes(1000.0, float('inf'))),
                ('bad-wire-type', gzip.compress(_encode_field(99, 3, b''))),
            ):
                with self.subTest(label=label):
                    path.write_bytes(bad)
                    with self.assertRaises(ValueError):
                        read_capture_bounds(path)

    def test_repeat_runs_emit_distinct_artifacts_and_refuse_overwrite(self):
        attached = []

        def fake_attach(capture, record, directory, run=subprocess.run):
            body = Path(directory) / 'run-record.json'
            body.write_text(json.dumps(record))
            attached.append((Path(capture), json.loads(body.read_text())))

        capture_bytes = make_capture_bytes(1000.0, 10.0)

        class StubServer:
            def __init__(self, command, directory, log_path, env=None):
                self.directory = Path(directory)
                self.process = SimpleNamespace(pid=42, poll=lambda: None)
                source = self.directory / CAPTURE_PATH
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_bytes(capture_bytes)
                self._lines = [STARTED_LINE, SAVED_LINE]

            def wait_for(self, pattern, timeout, after=0):
                return None

            def count(self):
                return 0

            def console(self, line):
                return None

            def since(self, n):
                return self._lines[n:]

            def stop(self):
                return None

        with tempfile.TemporaryDirectory() as folder:
            argv = ['server_bench.py', '--servers', 'sunrise', '--bots', '1', '--behaviour', 'idle',
                    '--repeat', '2', '--seconds', '10', '--warmup', '0', '--join-every', '0']
            with mock.patch('sys.argv', argv), \
                    mock.patch.object(sb.lab, 'LOCAL', Path(folder)), \
                    mock.patch.object(sb.lab, 'free_port', return_value=25568), \
                    mock.patch.object(sb, 'versions', return_value={}), \
                    mock.patch.object(sb, 'server_command', return_value=['true']), \
                    mock.patch.object(sb, 'bots_command', return_value=['true']), \
                    mock.patch.object(sb, 'Server', StubServer), \
                    mock.patch.object(sb, 'sample_server_window', return_value=(10.0, 20.0, [1000], [5.0], [], [], 0)), \
                    mock.patch.object(sb.time, 'time', side_effect=[999.0, 999.5, 1000.0, 999.0, 999.5, 1000.0]), \
                    mock.patch.object(sb.time, 'sleep', return_value=None), \
                    mock.patch.object(sb.subprocess, 'run', return_value=SimpleNamespace(stdout='')), \
                    mock.patch('tools.server_bench_profile.attach_run', side_effect=fake_attach), \
                    contextlib.redirect_stdout(io.StringIO()):
                sb.main()
            report = json.loads((Path(folder) / 'server-bench' / 'report.json').read_text())
            runs = report['runs']
            self.assertEqual([r['round'] for r in runs], [1, 2])
            self.assertTrue(runs[0]['invocation'])
            self.assertEqual(runs[0]['invocation'], runs[1]['invocation'])
            expected_ids = [f'sunrise-idle-1-r{r["round"]}-{r["invocation"]}' for r in runs]
            self.assertEqual([r['run_id'] for r in runs], expected_ids)
            self.assertEqual([r['profile'] for r in runs], [f'{rid}.hzperf' for rid in expected_ids])
            for r in runs:
                self.assertTrue((Path(folder) / 'server-bench' / r['profile']).is_file())
            self.assertEqual(len(attached), 2)
            self.assertNotEqual(attached[0][0], attached[1][0])
            self.assertNotEqual(attached[0][1], attached[1][1])
            self.assertEqual([rec['round'] for _, rec in attached], [1, 2])
            self.assertEqual([rec['run_id'] for _, rec in attached], expected_ids)

            existing = Path(folder) / 'server-bench' / runs[0]['profile']
            original = existing.read_bytes()
            dup_result = {'server': 'sunrise', 'measured_seconds': 10.0,
                          'measure_window': {'start_unix': 1000.0, 'end_unix': 1010.0, 'seconds': 10.0}}
            src_dir = Path(folder) / 'dup'
            (src_dir / CAPTURE_PATH).parent.mkdir(parents=True)
            (src_dir / CAPTURE_PATH).write_bytes(make_capture_bytes(1000.0, 10.0))
            finish_profile(FakeServer([SAVED_LINE], directory=src_dir),
                           _session(after_start=0, requested_seconds=10), dup_result,
                           Path(folder) / 'server-bench', runs[0]['run_id'],
                           run=lambda *a, **k: None, monotonic=FakeClock().monotonic, sleep=lambda _s: None)
            self.assertEqual(existing.read_bytes(), original)
            self.assertNotIn('profile', dup_result)
            self.assertIn('refusing to overwrite', dup_result['profile_error'])
            self.assertFalse(dup_result['profile_coverage']['saved'])
            self.assertFalse(dup_result['profile_coverage']['attached'])
            self.assertFalse(dup_result['profile_coverage']['complete'])

    def test_second_invocation_with_same_arguments_retains_fresh_capture(self):
        attached = []
        payloads = [
            make_capture_bytes(1000.0, 10.0, extra_top_level=_encode_len_delimited(19, b'first')),
            make_capture_bytes(1000.0, 10.0, extra_top_level=_encode_len_delimited(19, b'second')),
        ]
        created = []

        def fake_attach(capture, record, directory, run=subprocess.run):
            attached.append((Path(capture), dict(record)))

        class StubServer:
            def __init__(self, command, directory, log_path, env=None):
                idx = len(created)
                created.append(idx)
                self.directory = Path(directory)
                self.process = SimpleNamespace(pid=42 + idx, poll=lambda: None)
                source = self.directory / CAPTURE_PATH
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_bytes(payloads[idx])
                self._lines = [STARTED_LINE, SAVED_LINE]

            def wait_for(self, pattern, timeout, after=0):
                return None

            def count(self):
                return 0

            def console(self, line):
                return None

            def since(self, n):
                return self._lines[n:]

            def stop(self):
                return None

        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            with mock.patch.object(sb.lab, 'free_port', return_value=25569), \
                    mock.patch.object(sb, 'server_command', return_value=['true']), \
                    mock.patch.object(sb, 'Server', StubServer), \
                    mock.patch.object(sb, 'sample_server_window', return_value=(10.0, 20.0, [1000], [5.0], [], [], 0)), \
                    mock.patch.object(sb.time, 'time', side_effect=[999.0, 999.5, 1000.0, 999.0, 999.5, 1000.0]), \
                    mock.patch.object(sb.time, 'sleep', return_value=None), \
                    mock.patch('tools.server_bench_profile.attach_run', side_effect=fake_attach):
                first = sb.run_once('sunrise', 0, 'idle', _bench_args(), out)
                second = sb.run_once('sunrise', 0, 'idle', _bench_args(), out)
            self.assertNotEqual(first['invocation'], second['invocation'])
            self.assertNotEqual(first['run_id'], second['run_id'])
            self.assertNotEqual(first['profile'], second['profile'])
            for result, expected_bytes in ((first, payloads[0]), (second, payloads[1])):
                cov = result['profile_coverage']
                self.assertTrue(cov['saved'])
                self.assertTrue(cov['complete'])
                self.assertTrue(cov['attached'])
                self.assertEqual((out / result['profile']).read_bytes(), expected_bytes)
            self.assertEqual([rec['run_id'] for _, rec in attached], [first['run_id'], second['run_id']])
            self.assertEqual([rec['invocation'] for _, rec in attached], [first['invocation'], second['invocation']])

    def test_stale_start_and_save_pairs_are_ignored(self):
        clock = FakeClock()
        stale_only = FakeServer([STALE_STARTED_LINE, STALE_SAVED_LINE])
        with self.assertRaisesRegex(RuntimeError, 'no '):
            start_profile(stale_only, 'sunrise', SimpleNamespace(profile='', seconds=60),
                          timeout=3.0, poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)

        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            (directory / STALE_PATH).parent.mkdir(parents=True)
            (directory / STALE_PATH).write_bytes(make_capture_bytes(900.0, 5.0))
            current_bytes = make_capture_bytes(1000.0, 60.0)
            (directory / CAPTURE_PATH).write_bytes(current_bytes)
            server = FakeServer(
                [STALE_STARTED_LINE, STALE_SAVED_LINE],
                directory=directory,
                on_console=lambda cmd: STARTED_LINE if cmd.startswith('sunrise-report ') else None,
                poll_lines=[STALE_SAVED_LINE, SAVED_LINE],
            )
            session = start_profile(server, 'sunrise', SimpleNamespace(profile='', seconds=60),
                                    timeout=5.0, poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertEqual(session.capture_path, CAPTURE_PATH)
            self.assertEqual(session.after_start, 3)
            result = {'server': 'sunrise', 'measured_seconds': 60.0,
                      'measure_window': {'start_unix': 1000.0, 'end_unix': 1060.0, 'seconds': 60.0}}
            finish_profile(server, session, result, directory / 'out', 'current',
                           run=lambda *a, **k: subprocess.CompletedProcess(a[0], 0),
                           timeout=5.0, poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertEqual((directory / 'out' / 'current.hzperf').read_bytes(), current_bytes)
            self.assertEqual(result['profile_coverage']['capture_path'], CAPTURE_PATH)
            self.assertTrue(result['profile_coverage']['complete'])
            self.assertTrue(result['profile_coverage']['attached'])

    def test_start_refusals_and_crash_fail_immediately_past_stale_start(self):
        cases = [
            ('[Server thread/INFO]: A performance report is already being recorded', 'refused'),
            ('[Server thread/INFO]: sunrise-report [SECONDS | stop | status]', 'refused'),
            ('[Server thread/ERROR]: Sunrise: could not start the performance capture: disk full', 'refused'),
            ('[Server thread/INFO]: System chat: sunrise-report bad<--[HERE]', 'refused'),
            ('[Server thread/WARN]: console line refused: bad args', 'refused'),
            ('[Supervisor/WARN]: The game stopped unexpectedly (exit status: 1); restarting in 2 s', 'crashed'),
        ]
        for failure_line, expected in cases:
            clock = FakeClock()
            server = FakeServer(
                [STALE_STARTED_LINE],
                on_console=lambda cmd, msg=failure_line: msg if cmd.startswith('sunrise-report ') else None,
            )
            with self.assertRaisesRegex(RuntimeError, expected):
                start_profile(server, 'sunrise', SimpleNamespace(profile='', seconds=60),
                              timeout=10.0, poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertEqual(clock.now, 100.0)

    def test_save_failure_fails_immediately_and_omits_profile(self):
        clock = FakeClock()
        calls = []
        result = {'server': 'sunrise', 'measured_seconds': 60.0}
        with tempfile.TemporaryDirectory() as folder:
            server = FakeServer(
                [STARTED_LINE, '[Server thread/ERROR]: Sunrise: could not write the performance capture: no space'],
                directory=folder,
            )
            finish_profile(server, _session(after_start=1, requested_seconds=60), result, folder, 'fail-run',
                           run=lambda *a, **k: calls.append(a), timeout=30.0, poll_interval=1.0,
                           monotonic=clock.monotonic, sleep=clock.sleep)
        self.assertEqual(clock.now, 100.0)
        self.assertEqual(calls, [])
        self.assertNotIn('profile', result)
        self.assertIn('no space', result['profile_error'])
        self.assertFalse(result['profile_coverage']['saved'])
        self.assertFalse(result['profile_coverage']['complete'])

    def test_benchmark_server_env_and_run_once_strip_inherited_profile_vars(self):
        dirty = {key: '1' for key in STRIPPED_PROFILE_ENV}
        dirty['KEEP_ME'] = 'yes'
        cleaned = benchmark_server_env(dirty)
        for key in STRIPPED_PROFILE_ENV:
            self.assertNotIn(key, cleaned)
        self.assertEqual(cleaned['KEEP_ME'], 'yes')

        for profile_flag in (None, ''):
            seen_envs = []

            class StubServer:
                def __init__(self, command, directory, log_path, env=None):
                    self.directory = Path(directory)
                    self.process = SimpleNamespace(pid=42, poll=lambda: None)
                    seen_envs.append(env)

                def wait_for(self, pattern, timeout, after=0):
                    return None

                def console(self, line):
                    return None

                def since(self, n):
                    return []

                def stop(self):
                    return None

            with tempfile.TemporaryDirectory() as folder, \
                    mock.patch.dict(os.environ, {'SUNRISE_TRACE': '1', 'SUNRISE_PROFILE': '1'}, clear=False), \
                    mock.patch.object(sb, 'server_command', return_value=['true']), \
                    mock.patch.object(sb, 'Server', StubServer), \
                    mock.patch.object(sb.lab, 'free_port', return_value=25566), \
                    mock.patch.object(sb, 'start_profile', return_value=None), \
                    mock.patch.object(sb, 'sample_server_window', return_value=(10.0, 20.0, [1000], [5.0], [], [], 0)), \
                    mock.patch.object(sb.time, 'sleep', return_value=None):
                sb.run_once('sunrise', 0, 'idle', _bench_args(profile=profile_flag), Path(folder))
            self.assertEqual(len(seen_envs), 1)
            for key in STRIPPED_PROFILE_ENV:
                self.assertNotIn(key, seen_envs[0])

    def test_delayed_ack_samples_full_window_and_filters_bot_samples(self):
        clock = FakeClock(start=50.0)
        server = FakeServer(
            poll_lines=['[Server thread/INFO]: loading'] * 25 + [STARTED_LINE],
            process=SimpleNamespace(pid=99, poll=lambda: None),
        )
        session = start_profile(server, 'sunrise', SimpleNamespace(profile='', seconds=10),
                                timeout=None, poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)
        self.assertEqual(session.ack_delay_seconds, 25.0)
        start, end, rss, cpu, ticks, _, failures = sample_server_window(
            server, 10, sample_usage=lambda _pid: (2048, clock.monotonic()),
            query_tick=lambda _srv: {'average': 5.0, 'p50': 4.0, 'p95': 6.0, 'p99': 7.0},
            interval=1.0, query_interval=5.0, monotonic=clock.monotonic, sleep=clock.sleep,
        )
        self.assertEqual(start, 75.0)
        self.assertEqual(end, 85.0)
        self.assertEqual(len(rss), 10)
        self.assertEqual(len(cpu), 10)
        self.assertEqual(len(ticks), 2)
        self.assertEqual(failures, 0)
        measured = [(74.9, {'t': 1}), (75.0, {'t': 2}), (80.0, {'t': 3}), (85.0, {'t': 4}), (85.1, {'t': 5})]
        self.assertEqual([s['t'] for s in select_bot_window(measured, start, end)], [2, 3, 4])

    def test_sample_server_window_respects_deadline_before_sleep_or_query(self):
        clock = FakeClock(start=20.0)
        sleeps, queries = [], []
        server = FakeServer(process=SimpleNamespace(pid=99, poll=lambda: None))
        start, end, rss, _, ticks, _, _ = sample_server_window(
            server, 10, sample_usage=lambda _pid: (1024, clock.monotonic()),
            query_tick=lambda _srv: (queries.append(clock.now) or {'average': 1.0, 'p50': 1.0, 'p95': 1.0, 'p99': 1.0}),
            interval=1.0, query_interval=1.0, monotonic=clock.monotonic,
            sleep=lambda s: (sleeps.append(s), clock.sleep(s)),
            start_at=10.0, deadline=20.0,
        )
        self.assertEqual((start, end, sleeps, queries, rss, ticks), (10.0, 20.0, [], [], [], []))

    def test_deadline_crossing_query_is_discarded_and_window_aligned(self):
        clock = FakeClock(start=0.0)
        seen_timeouts = []
        server = FakeServer(process=SimpleNamespace(pid=99, poll=lambda: None))

        def slow_query(_srv, timeout=5.0):
            seen_timeouts.append(timeout)
            if clock.now == 6.0:
                clock.now = 11.0
                return {'average': 99.0, 'p50': 99.0, 'p95': 99.0, 'p99': 99.0}
            return {'average': 2.0, 'p50': 2.0, 'p95': 2.0, 'p99': 2.0}

        start, end, rss, cpu, ticks, _, failures = sample_server_window(
            server, 10, sample_usage=lambda _pid: (1024, clock.monotonic()),
            query_tick=slow_query, interval=1.0, query_interval=5.0,
            monotonic=clock.monotonic, sleep=clock.sleep, start_at=0.0, deadline=10.0,
        )
        self.assertEqual(seen_timeouts, [9.0, 4.0])
        self.assertEqual((start, end, failures), (0.0, 10.0, 0))
        self.assertEqual(ticks, [{'average': 2.0, 'p50': 2.0, 'p95': 2.0, 'p99': 2.0}])
        self.assertEqual((len(rss), len(cpu)), (6, 6))
        bot_window = select_bot_window([(0.0, {'t': 0}), (5.0, {'t': 5}), (10.0, {'t': 10}), (10.5, {'t': 11})],
                                       start, end)
        self.assertEqual([s['t'] for s in bot_window], [0, 5, 10])

        session = _session(requested_seconds=10)
        full_cov = build_capture_coverage(
            session, end - start, 1000.0, 1000.0 + (end - start),
            CaptureBounds(started_unix_s=1000.0, duration_s=10.0, stop_reason='normal'), attached=True)
        self.assertTrue(full_cov['complete'])
        short_cov = build_capture_coverage(
            session, end - start, 1000.0, 1000.0 + (end - start),
            CaptureBounds(started_unix_s=1000.0, duration_s=2.0, stop_reason='normal'), attached=True)
        self.assertFalse(short_cov['complete'])
        self.assertTrue(short_cov['partial'])

        load_clock = FakeClock(start=0.0)
        load_timeouts = []

        def slow_load(timeout=5.0):
            load_timeouts.append(timeout)
            if load_clock.now == 6.0:
                load_clock.now = 11.0
                return {'tps': 10.0, 'mspt': {'average': 99.0, 'p50': 99.0, 'p95': 99.0, 'p99': 99.0}, 'players': []}
            return {'tps': 20.0, 'mspt': {'average': 2.0, 'p50': 2.0, 'p95': 2.0, 'p99': 2.0}, 'players': []}

        l_start, l_end, l_rss, _, l_ticks, l_samples, l_failures = sample_server_window(
            server, 10, sample_usage=lambda _pid: (1024, load_clock.monotonic()),
            query_tick=slow_query, load_status=slow_load, interval=1.0, query_interval=5.0,
            monotonic=load_clock.monotonic, sleep=load_clock.sleep, start_at=0.0, deadline=10.0,
        )
        self.assertEqual(load_timeouts, [9.0, 4.0])
        self.assertEqual((l_start, l_end, l_failures), (0.0, 10.0, 0))
        self.assertEqual(len(l_rss), 6)
        self.assertEqual(len(l_ticks), 1)
        self.assertEqual(len(l_samples), 1)

    def test_tick_query_and_entity_load_status_bound_timeout(self):
        self.assertIsNone(sb.tick_query(FakeServer(), timeout=0.0))
        clock = FakeClock(start=0.0)
        server = FakeServer()
        with mock.patch.object(sb.time, 'monotonic', side_effect=clock.monotonic), \
                mock.patch.object(sb.time, 'sleep', side_effect=clock.sleep):
            self.assertIsNone(sb.tick_query(server, timeout=0.12))
        self.assertAlmostEqual(clock.now, 0.12, places=6)

        with self.assertRaises(subprocess.TimeoutExpired):
            sb.entity_load_status(Path('.'), timeout=0.0)
        with mock.patch.object(sb.subprocess, 'run', return_value=SimpleNamespace(stdout='{}')) as run:
            sb.entity_load_status(Path('.'), timeout=2.5)
        self.assertEqual(run.call_args.kwargs['timeout'], 2.5)
        with mock.patch.object(sb.subprocess, 'run', return_value=SimpleNamespace(stdout='{}')) as run:
            sb.entity_load_status(Path('.'), timeout=12.0)
        self.assertEqual(run.call_args.kwargs['timeout'], 5.0)

    def test_over_cap_run_marks_partial_coverage_and_matches_attachment(self):
        clock = FakeClock(start=100.0)
        calls = []

        def attach(argv, **kwargs):
            body = Path(argv[argv.index('--body') + 1])
            calls.append(json.loads(body.read_text()))
            return subprocess.CompletedProcess(argv, 0)

        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            source = directory / CAPTURE_PATH
            source.parent.mkdir()
            source.write_bytes(make_capture_bytes(2000.0, 600.0, reason=2))
            server = FakeServer(
                directory=directory,
                on_console=lambda cmd: STARTED_LINE if cmd.startswith('sunrise-report ') else None,
            )
            session = start_profile(server, 'sunrise', SimpleNamespace(profile='', seconds=900),
                                    poll_interval=1.0, monotonic=clock.monotonic, sleep=clock.sleep)
            self.assertEqual(server.typed, ['sunrise-report 600'])
            self.assertTrue(session.capped)
            result = {
                'server': 'sunrise',
                'profile_recording': True,
                'profile_seconds': session.requested_seconds,
                'measured_seconds': 900.0,
                'measure_window': {'start_unix': 2000.0, 'end_unix': 2900.0, 'seconds': 900.0},
                'profile_coverage': build_profile_coverage(session, 900.0, 2000.0, saved=False),
            }
            server.lines.append(SAVED_LINE)
            finish_profile(server, session, result, directory / 'out', 'capped',
                           run=attach, monotonic=clock.monotonic, sleep=clock.sleep)
        cov = result['profile_coverage']
        self.assertEqual(result['profile_seconds'], 600)
        self.assertEqual(cov, {
            'complete': False,
            'partial': True,
            'capped': True,
            'cap_seconds': 600,
            'requested_seconds': 600,
            'measured_seconds': 900.0,
            'capture_seconds': 600.0,
            'stop_reason': 'window_cap',
            'start_offset_seconds': 0.0,
            'end_offset_seconds': 600.0,
            'covered_seconds': 600.0,
            'start_unix': 2000.0,
            'end_unix': 2600.0,
            'ack_delay_seconds': 0.0,
            'capture_path': CAPTURE_PATH,
            'saved': True,
            'attached': True,
        })
        [attached] = calls
        self.assertEqual(attached['profile_coverage'], cov)
        self.assertEqual(attached['profile'], 'capped.hzperf')

    def test_farm_does_not_shadow_server_kind(self):
        typed = []
        profile_kinds = []

        class StubServer:
            def __init__(self, command, directory, log_path, env=None):
                self.directory = Path(directory)
                self.process = SimpleNamespace(pid=42, poll=lambda: None)

            def wait_for(self, pattern, timeout, after=0):
                return None

            def console(self, line):
                typed.append(line)

            def since(self, n):
                return []

            def stop(self):
                return None

        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(sb, 'server_command', return_value=['true']), \
                mock.patch.object(sb, 'Server', StubServer), \
                mock.patch.object(sb.lab, 'free_port', return_value=25567), \
                mock.patch.object(sb, 'start_profile', side_effect=lambda _s, k, _a: (profile_kinds.append(k) or None)), \
                mock.patch.object(sb, 'sample_server_window', return_value=(1.0, 11.0, [1000], [5.0], [], [], 0)), \
                mock.patch.object(sb.time, 'sleep', return_value=None):
            sb.run_once('sunrise', 0, 'idle', _bench_args(farm=2), Path(folder))
        self.assertTrue(any('summon minecraft:cow ' in line for line in typed))
        self.assertTrue(any('summon minecraft:villager ' in line for line in typed))
        self.assertEqual(profile_kinds, ['sunrise'])


class ScriptedServer:
    """Fake console that answers tick freeze/unfreeze, summon, say and execute if entity."""

    def __init__(self, refuse=None, drop_summon_at=None, count_overrides=None, bounds_overrides=None):
        self.typed = []
        self.lines = []
        self.refuse = dict(refuse or {})
        self.drop_summon_at = drop_summon_at
        self.count_overrides = dict(count_overrides or {})
        self.bounds_overrides = dict(bounds_overrides or {})
        self.summon_seen = 0
        self.counts = {}

    def count(self):
        return len(self.lines)

    def since(self, n):
        return self.lines[n:]

    def console(self, line):
        self.typed.append(line)
        if line in self.refuse:
            reply = self.refuse[line]
            for msg in (reply if isinstance(reply, (list, tuple)) else (reply,)):
                self.lines.append(f'[10:00:00] [Server thread/INFO]: System chat: {msg}')
            return
        if line == 'tick freeze':
            self.lines.append('[10:00:00] [Server thread/INFO]: System chat: The game is frozen')
        elif line == 'tick unfreeze':
            self.lines.append('[10:00:00] [Server thread/INFO]: System chat: The game is running normally')
        elif line.startswith('say '):
            self.lines.append(f'[10:00:00] [Server thread/INFO]: [Server] {line[4:]}')
        elif line.startswith('summon '):
            self.summon_seen += 1
            if self.summon_seen == self.drop_summon_at:
                return
            entity = line.split()[1]
            canonical = entity if ':' in entity else f'minecraft:{entity}'
            self.counts[canonical] = self.counts.get(canonical, 0) + 1
            display = canonical.split(':', 1)[1].replace('_', ' ').title()
            self.lines.append(f'[10:00:00] [Server thread/INFO]: System chat: Summoned new {display}')
        elif 'if entity @e[' in line:
            match = re.search(r'type=([^,\]]+)', line)
            entity = match.group(1)
            in_bounds = 'dx=' in line
            table = self.bounds_overrides if in_bounds else self.count_overrides
            n = table.get(entity, self.counts.get(entity, 0))
            if n > 0:
                self.lines.append(f'[10:00:00] [Server thread/INFO]: System chat: Test passed. Count: {n}')
            else:
                self.lines.append('[10:00:00] [Server thread/INFO]: System chat: Test failed')


class ServerBenchSpawnPlanTests(unittest.TestCase):
    def _write_plan(self, folder, text):
        path = Path(folder) / 'plan.txt'
        path.write_text(text, encoding='utf-8')
        return path

    def test_alternation_counts_leading_shulker_and_unmixed_control(self):
        alternating = [
            'minecraft:shulker',
            'minecraft:armor_stand', 'minecraft:pig',
            'minecraft:armor_stand', 'minecraft:armor_stand', 'minecraft:pig',
        ]
        alt = plan_alternation(alternating)
        self.assertEqual(alt['mobs'], 3)
        self.assertEqual(alt['armor_stands'], 3)
        self.assertEqual(alt['first_shulker_index'], 0)
        self.assertEqual(alt['pre_shulker_stands'], 0)
        self.assertEqual(alt['mid_pass_stand_cuts'], 2)
        self.assertEqual(alt['post_mob_stands'], 0)
        self.assertEqual(alt['family_transitions'], 4)

        control = [
            'minecraft:shulker', 'minecraft:pig', 'minecraft:pig',
            'minecraft:armor_stand', 'minecraft:armor_stand', 'minecraft:armor_stand',
        ]
        ctrl = plan_alternation(control)
        self.assertEqual(ctrl['mobs'], 3)
        self.assertEqual(ctrl['armor_stands'], 3)
        self.assertEqual(ctrl['pre_shulker_stands'], 0)
        self.assertEqual(ctrl['mid_pass_stand_cuts'], 0)
        self.assertEqual(ctrl['post_mob_stands'], 3)
        self.assertEqual(ctrl['family_transitions'], 1)

    def test_apply_spawn_plan_replays_in_order_while_frozen_and_records_proof(self):
        plan_text = '\n'.join([
            '# header comment',
            'summon minecraft:shulker ~-4 ~0 ~6 {NoAI:1b,PersistenceRequired:1b}',
            'summon minecraft:armor_stand ~-4 ~0 ~-6 {Invulnerable:1b}',
            'summon minecraft:pig ~-2 ~0 ~6 {NoAI:1b,PersistenceRequired:1b}',
            '',
            'summon minecraft:armor_stand ~-2 ~0 ~-6 {Invulnerable:1b}',
            'summon minecraft:pig ~0 ~0 ~6 {NoAI:1b,PersistenceRequired:1b}',
        ]) + '\n'
        with tempfile.TemporaryDirectory() as folder:
            plan = parse_spawn_plan(self._write_plan(folder, plan_text))
            server = ScriptedServer()
            args = SimpleNamespace(join_every=0.1, simulation_distance=10, warmup=60)
            status = lambda _dir: {
                'chunks': 441,
                'levels': [{'dimension': 'minecraft:overworld', 'chunks': 441, 'entities': 5}],
                'players': [{'name': 'Bot0', 'position': [8.5, -60.0, 8.5]}],
            }
            rec = apply_spawn_plan(server, Path(folder), 'sunrise', 1, args, plan, status_fn=status)
        self.assertEqual(server.typed[0], 'tick freeze')
        self.assertEqual(server.typed[1:6], plan['commands'])
        self.assertEqual(server.typed[-1], 'tick unfreeze')
        self.assertEqual(rec['sha256'], plan['sha256'])
        self.assertEqual(rec['admitted_count'], 5)
        self.assertEqual(rec['alternation']['mid_pass_stand_cuts'], 2)
        self.assertEqual(rec['counts_after_plan'], {'minecraft:armor_stand': 2, 'minecraft:pig': 2, 'minecraft:shulker': 1})
        self.assertEqual(rec['counts_in_bounds'], rec['counts_after_plan'])
        self.assertEqual(rec['active_chunks']['loaded_after_plan'], 441)

    def test_apply_spawn_plan_fails_loudly_on_refused_command_or_missing_admission(self):
        plan_text = (
            'summon minecraft:shulker ~0 ~0 ~6 {NoAI:1b}\n'
            'summon minecraft:pig ~2 ~0 ~6 {NoAI:1b}\n'
        )
        with tempfile.TemporaryDirectory() as folder:
            plan = parse_spawn_plan(self._write_plan(folder, plan_text))
            args = SimpleNamespace(join_every=0.1, simulation_distance=10, warmup=10)
            refused = ScriptedServer(refuse={'summon minecraft:pig ~2 ~0 ~6 {NoAI:1b}': 'Unable to summon entity'})
            with self.assertRaisesRegex(RuntimeError, r'command 2.*summon minecraft:pig ~2 ~0 ~6'):
                apply_spawn_plan(refused, Path(folder), 'vanilla', 0, args, plan)
            syntax_err = ScriptedServer(refuse={
                'summon minecraft:pig ~2 ~0 ~6 {NoAI:1b}': [
                    "Can't find element 'minecraft:pig' of type 'minecraft:entity_type'",
                    '...craft:pig ~2 ~0 ~6 {NoAI:1b}<--[HERE]',
                ],
            })
            with self.assertRaisesRegex(RuntimeError, r"command 2.*summon minecraft:pig ~2 ~0 ~6.*<--\[HERE\]"):
                apply_spawn_plan(syntax_err, Path(folder), 'vanilla', 0, args, plan)
            dropped = ScriptedServer(drop_summon_at=2)
            with self.assertRaisesRegex(RuntimeError, 'admitted 1 of 2'):
                apply_spawn_plan(dropped, Path(folder), 'vanilla', 0, args, plan)
            bad_pos = ScriptedServer(bounds_overrides={'minecraft:pig': 0})
            with self.assertRaisesRegex(RuntimeError, 'position check failed'):
                apply_spawn_plan(bad_pos, Path(folder), 'vanilla', 0, args, plan)

    def test_apply_spawn_plan_waits_for_fresh_status_sample(self):
        plan_text = 'summon minecraft:shulker ~0 ~0 ~6 {NoAI:1b}\n'
        calls = []

        def status(_dir):
            calls.append(1)
            entities = 0 if len(calls) < 3 else 1
            return {
                'chunks': 625,
                'levels': [{'dimension': 'minecraft:overworld', 'chunks': 625, 'entities': entities}],
                'players': [{'name': 'Bot0', 'position': [0.5, -60.0, 0.5]}],
            }

        with tempfile.TemporaryDirectory() as folder:
            plan = parse_spawn_plan(self._write_plan(folder, plan_text))
            server = ScriptedServer()
            args = SimpleNamespace(join_every=0.1, simulation_distance=10, warmup=5)
            rec = apply_spawn_plan(server, Path(folder), 'sunrise', 1, args, plan, status_fn=status)
        self.assertGreaterEqual(len(calls), 3)
        self.assertEqual(rec['admitted_alternation']['mobs'], 1)

    def test_spawn_plan_equal_checks_workload_fields(self):
        base_run = {
            'spawn_plan': {
                'sha256': 'abc',
                'admitted_count': 1500,
                'admitted_by_name': {'Armor Stand': 500, 'Pig': 999, 'Shulker': 1},
                'admitted_order_sha256': 'ord',
                'admitted_alternation': {'mid_pass_stand_cuts': 500, 'mobs': 1000, 'armor_stands': 500},
                'alternation': {'mid_pass_stand_cuts': 500, 'mobs': 1000, 'armor_stands': 500},
                'counts_after_plan': {'minecraft:pig': 999, 'minecraft:shulker': 1, 'minecraft:armor_stand': 500},
                'counts_in_bounds': {'minecraft:pig': 999, 'minecraft:shulker': 1, 'minecraft:armor_stand': 500},
                'counts_before_measure': {'minecraft:pig': 999, 'minecraft:shulker': 1, 'minecraft:armor_stand': 500},
                'counts_after_measure': {'minecraft:pig': 999, 'minecraft:shulker': 1, 'minecraft:armor_stand': 500},
                'active_chunks': {'planned_chunk_count': 48, 'loaded_before_measure': 441, 'loaded_after_measure': 441},
                'capture_boundaries': {
                    'gametime_start': 2400, 'gametime_end': 4800, 'ticks_measured': 2400,
                    'warmup_seconds': 120, 'wall_seconds': 120.2,
                },
            }
        }
        other = json.loads(json.dumps(base_run))
        equal, mismatches = spawn_plan_equal(base_run, other)
        self.assertTrue(equal)
        self.assertEqual(mismatches, [])

        other['spawn_plan']['active_chunks']['loaded_after_measure'] = 440
        other['spawn_plan']['alternation']['mid_pass_stand_cuts'] = 0
        equal, mismatches = spawn_plan_equal(base_run, other)
        self.assertFalse(equal)
        self.assertTrue(any('loaded_after_measure' in m for m in mismatches))
        self.assertTrue(any('alternation' in m for m in mismatches))

    def test_cli_rejects_incompatible_flags_with_spawn_plan(self):
        with tempfile.TemporaryDirectory() as folder:
            plan = self._write_plan(folder, 'summon minecraft:pig ~0 ~0 ~6 {NoAI:1b}\n')
            for extra in (['--farm', '10'], ['--entities', '1,0,0'], ['--water-stands', '10'], ['--spread-bots', '64']):
                proc = subprocess.run(
                    ['python3', 'tools/server_bench.py', '--spawn-plan', str(plan), *extra],
                    cwd=Path(__file__).resolve().parents[1],
                    capture_output=True, text=True,
                )
                self.assertNotEqual(proc.returncode, 0, extra)


if __name__ == "__main__":
    unittest.main()
