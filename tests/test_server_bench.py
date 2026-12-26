import unittest

import re

import json
import subprocess
import tempfile
from pathlib import Path
from types import SimpleNamespace

from tools.server_bench import (DONE, PERF, PUMPKIN_READY, RUN_RECORD, TICK_AVERAGE, TICK_PERCENTILES,
                                apply_spawn_plan, finish_profile, parse_spawn_plan, plan_alternation,
                                pumpkin_config, report_line, spawn_plan_equal, start_profile, work)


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


class FakeServer:
    """The console and the log of a server that prints what Sunrise prints."""

    def __init__(self, lines=()):
        self.typed = []
        self.lines = list(lines)

    def console(self, line):
        self.typed.append(line)

    def since(self, n):
        return self.lines[n:]

    def wait_for(self, pattern, timeout):
        if not any(re.search(pattern, l) for l in self.lines):
            raise RuntimeError(f'no {pattern!r} within {timeout} s')


SAVED_LINE = ('[10:02:11] [Server thread/INFO]: Sunrise: Saved reports/profile-20261108-100211Z.hzperf '
              '(the file stays on your computer)')


class ServerBenchProfileTests(unittest.TestCase):
    def test_the_report_is_asked_for_the_measure_window_with_the_given_flags(self):
        for profile, seconds, line in [('', 300, 'sunrise-report 300'),
                                       ('--no-samples', 120, 'sunrise-report 120 --no-samples'),
                                       # The game ends a report at 600 s.
                                       ('', 900, 'sunrise-report 600')]:
            server = FakeServer()
            args = SimpleNamespace(profile=profile, seconds=seconds)
            self.assertTrue(start_profile(server, 'sunrise', args))
            self.assertEqual(server.typed, [line])
            self.assertEqual(report_line(seconds, profile), line)

    def test_nothing_is_recorded_without_the_flag_or_on_another_server(self):
        server = FakeServer()
        self.assertFalse(start_profile(server, 'sunrise', SimpleNamespace(profile=None, seconds=300)))
        for kind in ('vanilla', 'paper', 'fabric', 'pumpkin'):
            self.assertFalse(start_profile(server, kind, SimpleNamespace(profile='', seconds=300)))
        self.assertEqual(server.typed, [])

    def test_the_run_record_is_attached_to_the_capture_the_server_saved(self):
        record = {'server': 'sunrise', 'bots': 25, 'mspt': {'average': 12.4, 'p95': 20.1}}
        calls = []

        def attach(argv, **kwargs):
            body = Path(argv[argv.index('--body') + 1])
            calls.append((argv, json.loads(body.read_text()), kwargs))
            return subprocess.CompletedProcess(argv, 0)

        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            result = dict(record, bots_failed=[{'error': 'connect to 10.0.0.5:25599 refused'}])
            finish_profile(FakeServer(['starting', SAVED_LINE]), directory, result, run=attach)
        [(argv, body, kwargs)] = calls
        capture = directory / 'reports/profile-20261108-100211Z.hzperf'
        self.assertEqual(argv[:3], [PERF, 'attach', capture])
        self.assertEqual(argv[3:5], ['--name', RUN_RECORD])
        self.assertEqual(body, record)
        self.assertTrue(kwargs['check'])
        self.assertEqual(result['profile'], str(capture))

    def test_a_server_that_never_saves_leaves_the_run_standing_with_the_reason(self):
        calls = []
        result = {'server': 'sunrise'}
        with tempfile.TemporaryDirectory() as folder:
            finish_profile(FakeServer(['starting']), Path(folder), result, run=lambda *a, **k: calls.append(a))
        self.assertEqual(calls, [])
        self.assertNotIn('profile', result)
        self.assertIn('Saved', result['profile_error'])

    def test_a_failing_attach_is_noted_and_the_run_stands(self):
        def fails(argv, **kwargs):
            raise subprocess.CalledProcessError(1, argv)

        result = {'server': 'sunrise'}
        with tempfile.TemporaryDirectory() as folder:
            finish_profile(FakeServer([SAVED_LINE]), Path(folder), result, run=fails)
        self.assertNotIn('profile', result)
        self.assertIn('profile_error', result)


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
