"""tools/bench.py: the parsers, the report table and the per-server setup (no server is started)."""

import contextlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import types
import unittest
from unittest import mock

from tools import bench


def args(**kw):
    base = dict(server=['sunrise'], seed=777, view_distance=8, pre_generated=None, pumpkin_config=None, exe='pumpkin',
                jar='server.jar', heap='2g', bots=5, behaviour='mixed', warmup=1, seconds=60, join_every=0.5, spread=0,
                bots_bin='sunrise-bots', bots_arg=[], save_world=None, profile=None, no_profile=False,
                start_timeout=1, scratch_dir=None, raw_ticks=False, server_commit=None)
    base.update(kw)
    return types.SimpleNamespace(**base)


class ParserTests(unittest.TestCase):
    def test_tick_query(self):
        lines = ['[Server] Average time per tick: 12.5 ms', 'Target: 50.0 ms', 'P50: 11.0 ms P95: 20.5 ms P99: 31.0 ms']
        self.assertEqual(bench.parse_tick_query(lines), {'average': 12.5, 'p50': 11.0, 'p95': 20.5, 'p99': 31.0})
        self.assertIsNone(bench.parse_tick_query(lines[:1]))

    def test_gametime_and_tps(self):
        # The console logs vanilla's commands.time.query.gametime: "The game time is %s tick(s)".
        self.assertEqual(bench.parse_gametime(['[12:00:01] [Server thread/INFO]: The game time is 4200 tick(s)']), 4200)
        self.assertIsNone(bench.parse_gametime(['nothing', 'The time is 4200']))
        self.assertEqual(bench.tps(1000, 2200, 60), 20.0)
        with self.assertRaises(ValueError):
            bench.tps(1000, 2200, 0)

    def test_a_server_without_a_query_reports_it_as_unsupported(self):
        self.assertFalse(bench.SERVERS['pumpkin']['tick_query'])
        self.assertTrue(all(bench.SERVERS[k].values() for k in ('sunrise', 'vanilla')))
        run = bench.summarize('pumpkin', args(), None, [], [], None, 60, {}, 1.0, 100)
        self.assertEqual((run['tps'], run['mspt']['p99'], run['mspt_worst_p99'], run['tick_queries']), ('unsupported',) * 4)
        self.assertIn('| TPS | unsupported |', bench.table([run]))
        self.assertIn('| MSPT p99 (worst query) | unsupported |', bench.table([run]))

    def test_a_supported_query_is_measured_and_none_is_omitted(self):
        ticks = [{'average': 10.0, 'p50': 9.0, 'p95': 15.0, 'p99': 20.0}]
        run = bench.summarize('sunrise', args(), ticks, [], [], (1000, 2200), 60, {}, 1.0, 100)
        self.assertEqual((run['tps'], run['mspt']['p99'], run['tick_queries']), (20.0, 20.0, 1))

    def test_ask_raises_when_the_console_gives_no_parseable_answer(self):
        class Console:
            """A server console that answers every command with the given line."""
            def __init__(self, server, reply):
                self.server, self.reply = server, reply

            def write(self, text):
                self.server.lines.append(self.reply)

            def flush(self):
                pass

        def server_answering(reply):
            server = object.__new__(bench.Server)
            server.lines, server.lock = [], bench.threading.Lock()
            server.process = types.SimpleNamespace(stdin=Console(server, reply))
            return server

        old = server_answering('[12:00:01] [Server thread/INFO]: The time is 4200')
        with self.assertRaisesRegex(RuntimeError, r'`time query gametime` got no parseable answer'):
            old.ask('time query gametime', bench.parse_gametime, timeout=0.2)
        real = server_answering('[12:00:02] [Server thread/INFO]: The game time is 4200 tick(s)')
        self.assertEqual(real.ask('time query gametime', bench.parse_gametime), 4200)

    def test_ask_raises_when_the_console_is_closed(self):
        class Stdin:
            def write(self, text): raise BrokenPipeError('closed')

        server = object.__new__(bench.Server)
        server.lines, server.lock, server.process = [], bench.threading.Lock(), types.SimpleNamespace(stdin=Stdin())
        with self.assertRaisesRegex(RuntimeError, 'could not be sent'):
            server.ask('tick query', bench.parse_tick_query)

    def test_cpu_seconds_and_percentile(self):
        self.assertEqual(bench.cpu_seconds('1-00:00:01.5'), 86401.5)
        self.assertEqual(bench.cpu_seconds('02:03'), 123.0)
        self.assertEqual(bench.percentile([5, 1, 3], 50), 3)
        self.assertIsNone(bench.percentile([], 50))

    def test_bot_output_split(self):
        samples, summary = bench.split_bot_output(['{"t": 1, "online": 2}\n', '{\n', '  "joined": 2\n', '}\n'])
        self.assertEqual(samples, [{'t': 1, 'online': 2}])
        self.assertEqual(summary, {'joined': 2})

    def test_the_first_bots_spawn_line_is_not_part_of_the_summary(self):
        lines = ['{"spawn":[96.5,145.0,-32.5]}\n', '{"t": 1, "online": 1}\n', '{\n', '  "joined": 1\n', '}\n']
        self.assertEqual(bench.split_bot_output(lines), ([{'t': 1, 'online': 1}], {'joined': 1}))

    def test_spread_spots_repeat_for_a_seed_and_stay_in_the_square(self):
        spots = bench.spread_spots(50, 10000, 12345)
        self.assertEqual(spots, bench.spread_spots(50, 10000, 12345))
        self.assertNotEqual(spots, bench.spread_spots(50, 10000, 12346))
        self.assertEqual(len(set(spots)), 50)
        self.assertTrue(all(abs(x) <= 5000 and abs(z) <= 5000 for x, z in spots))

    def test_spread_checks_bot_acknowledgements_and_uses_absolute_assigned_columns(self):
        sent = []
        columns = [(12.5, 320, -3.5), (-7.5, 320, 4.5)]
        grounded = [(12.5, 72.0, -3.5), (-7.5, 71.0, 4.5)]

        class Console:
            def ask(self, command, parse, timeout=5):
                sent.append(command)
                if command.startswith('tp '):
                    _, name, x, y, z = command.split()
                    return parse([f'Teleported {name} to {x}, {y}, {z}'])
                if command.startswith('execute if loaded'):
                    return parse(['Test passed'])
                if 'run summon' in command:
                    return parse(['Summoned new Marker'])
                if command.startswith('data get'):
                    pos = grounded[sum(c.startswith('data get') for c in sent) - 1]
                    return parse([f'Marker has the following entity data: [{pos[0]}d, {pos[1]}d, {pos[2]}d]'])
                return parse(['Killed Marker'])

        def witness(positions):
            return [{'online': 2, 'joined': 2, 'positions': [[list(p), True] for p in positions]}]

        bots = mock.Mock()
        bots.snapshot.side_effect = [
            dict(witness(columns)[0], positions=[[list(columns[0]), False], [list(columns[1]), True]]),
            *witness(columns), *witness(grounded)]
        with mock.patch.object(bench, 'spread_spots', return_value=[(12, -4), (-8, 4)]):
            self.assertEqual(bench.spread(Console(), bots, args(bots=2, spread=1000)), grounded)
        commands = [c for c in sent if c.startswith('tp ')]
        self.assertEqual(commands, ['tp Bot0 12.5 320 -3.5', 'tp Bot1 -7.5 320 4.5',
                                    'tp Bot0 12.5 72.0 -3.5', 'tp Bot1 -7.5 71.0 4.5'])
        self.assertIn('execute if loaded -8 320 4', sent)
        self.assertTrue(any(c.startswith('execute positioned -7.5 320 4.5') for c in sent))
        bots.wait_sample.assert_called_once()

    def test_spread_rejects_impossible_placements_and_redraws_collisions(self):
        with self.assertRaisesRegex(ValueError, 'distinct columns'):
            bench.spread_spots(2, -4, 10)
        with self.assertRaisesRegex(ValueError, 'distinct columns'):
            bench.spread_spots(2, 1, 10)
        self.assertEqual(set(bench.spread_spots(9, 2, 10)), {(x, z) for x in range(-1, 2) for z in range(-1, 2)})
        parse = bench.teleported('Bot0', (20, 70, 5))
        self.assertIsNone(parse(['Teleported Bot01 to 20, 70, 5']))
        with self.assertRaisesRegex(RuntimeError, 'expected'):
            parse(['Teleported Bot0 to 10, 70, 5'])

    def test_counts_and_extra_bot_arguments(self):
        self.assertEqual(bench.parse_count(['[Server thread/INFO]: Test passed, count: 1712']), 1712)
        self.assertEqual(bench.parse_count(['Test passed. Count: 48']), 48)
        self.assertEqual(bench.parse_count(['Test failed']), 0)
        self.assertIsNone(bench.parse_count(['Teleported Bot0 to 1, 2, 3']))
        self.assertEqual(bench.bots_command(args(bots_arg=['--leash', '96']), 25565)[-2:], ['--leash', '96'])

    def test_spread_bots_take_the_teleport_as_home(self):
        command = bench.bots_command(args(), 25565)
        self.assertNotIn('--rehome', command)
        self.assertIn('--controlled', command)
        self.assertNotIn('--seconds', command)
        self.assertEqual(bench.bots_command(args(spread=10000), 25565)[-1], '--rehome')

    def test_bandwidth_divides_by_each_bots_time_online(self):
        # Bot 0 is on for 100 s, bot 1 for 90 s (it joined 10 s later), bot 2 failed and counts for nothing.
        per_bot = [{'bytes_in': 1000, 'bytes_out': 100}, {'bytes_in': 900, 'bytes_out': 90},
                   {'bytes_in': 50, 'bytes_out': 5, 'error': 'refused'}]
        self.assertEqual(bench.bytes_per_player_second(per_bot, 100, 10), {'bytes_in': 10, 'bytes_out': 1})
        self.assertIsNone(bench.bytes_per_player_second([{'joined_after_ms': 80}], 100, 10))


class SetupTests(unittest.TestCase):
    def test_pumpkin_config_and_pre_generated_world(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            world = tmp / 'src'
            world.mkdir()
            (world / 'level.dat').write_text('x')
            run = tmp / 'run'
            run.mkdir()
            command = bench.prepare('pumpkin', run, 25599, args(pre_generated=str(world)))
            self.assertEqual(len(command), 1)
            config = (run / 'config/configuration.toml').read_text()
            self.assertIn('127.0.0.1:25599', config)
            self.assertIn('[networking.bedrock]\nenabled = false', config)
            self.assertIn('enabled = false', (run / 'config/features.toml').read_text())
            self.assertEqual((run / 'world/level.dat').read_text(), 'x')

    def test_vanilla_properties(self):
        with tempfile.TemporaryDirectory() as tmp:
            command = bench.prepare('vanilla', tmp, 25598, args())
            text = (Path(tmp) / 'server.properties').read_text()
            for line in ('server-ip=127.0.0.1', 'server-port=25598', 'level-seed=777', 'online-mode=false'):
                self.assertIn(line, text)
            self.assertIn('-Xmx2g', command)
            self.assertEqual((Path(tmp) / 'eula.txt').read_text(), 'eula=true\n')


class TableTests(unittest.TestCase):
    def test_table_marks_missing_numbers(self):
        run = {'server': 'sunrise', 'bots': 5, 'tps': 20.0, 'mspt': {'average': 3.0, 'p99': 9.0},
               'bytes_per_player_second': None, 'join_ms': {'p50': 80, 'worst': 120}}
        text = bench.table([run, {'server': 'pumpkin', 'error': 'no start\nmore'}])
        self.assertIn('| TPS | 20.0 |', text)
        self.assertIn('| Bytes in per player and s online | - |', text)
        self.assertIn('| Profile | - |', text)
        self.assertIn('pumpkin failed: no start', text)


class ReferenceTests(unittest.TestCase):
    def test_complete_tick_window_uses_only_enclosed_samples(self):
        events = [
            {'tick_method_ns': 80_000_000}, {'game_tick': 10, 'drained_game_tick': 9},
            {'tick_method_ns': 1_000_000}, {'online': 3}, {'tick_method_ns': 2_000_000},
            {'tick_method_ns': 3_000_000}, {'tick_method_ns': 10_000_000},
            {'game_tick': 14, 'drained_game_tick': 13}, {'tick_method_ns': 50_000_000},
        ]
        self.assertEqual(bench.tick_window(events, 1, 7)['mspt'], {'median': 2.5, 'p95': 10, 'p99': 10})
        events[1]['drained_game_tick'] = 10
        with self.assertRaisesRegex(RuntimeError, 'start boundary fence failed'):
            bench.tick_window(events, 1, 7)
        events[1]['drained_game_tick'] = 9
        events[7]['game_tick'] = 15
        with self.assertRaisesRegex(RuntimeError, '4 samples for ticks 10 to 15'):
            bench.tick_window(events, 1, 7)

    def test_work_uses_window_boundaries_and_rejects_lost_bots_inside_it(self):
        first = dict.fromkeys(bench.WORK_FIELDS, 10) | {'online': 3, 'joined': 3, 'failed': 0, 'activity_ticks': [0] * 6}
        last = first | {'moves': 30, 'placements': 13, 'activity_ticks': [2, 0, 0, 0, 3, 1]}
        work = bench.measured_work(first, last, [first], 3)
        self.assertEqual((work['joined'], work['moves'], work['placements'], work['activity_ticks']['hunt']),
                         (0, 20, 3, 3))
        with self.assertRaisesRegex(RuntimeError, '2 online'):
            bench.measured_work(first, last, [first | {'online': 2}], 3)
        with self.assertRaisesRegex(RuntimeError, '2 joined'):
            bench.measured_work(first | {'joined': 2}, last, [], 3)

    def test_world_hash_covers_paths_and_contents_and_export_refuses_an_existing_world(self):
        with tempfile.TemporaryDirectory() as directory:
            world, destination = (Path(directory) / name for name in ('world', 'saved'))
            world.mkdir()
            (world / 'region').write_bytes(b'world')
            before = bench.world_digest(world)
            bench.export_world(world, destination)
            self.assertEqual(bench.world_digest(destination), before)
            (world / 'region').write_bytes(b'update')
            with self.assertRaises(FileExistsError):
                bench.export_world(world, destination)
            self.assertNotEqual(bench.world_digest(world), before)
            self.assertEqual(bench.world_digest(destination), before)
            (world / 'region').rename(world / 'other')
            self.assertNotEqual(bench.world_digest(world), bench.world_digest(destination))

    def test_error_stops_bot_child_and_leaves_saved_world_absent(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            saved = out / 'saved'
            class FakeServer:
                process = object()
                def wait_for(self, *_):
                    pass
                def stop(self):
                    return 0

            driver = mock.Mock()
            driver.snapshot.side_effect = RuntimeError('driver stopped during setup')
            with mock.patch.object(bench, 'prepare', return_value=['game']), \
                 mock.patch.object(bench, 'file_identity', return_value={'path': 'game'}), \
                 mock.patch.object(bench, 'Server', return_value=FakeServer()), \
                 mock.patch.object(bench, 'wait_for_port'), \
                 mock.patch.object(bench, 'BotDriver', return_value=driver):
                result = bench.run_once('pumpkin', args(scratch_dir=out, save_world=saved), out)
            self.assertIn('driver stopped during setup', result['error'])
            driver.close.assert_called_once()
            driver.finish.assert_not_called()
            self.assertFalse(saved.exists())
            self.assertFalse(list(out.glob('sunrise-bench-*')))

    def test_paired_verdict_requires_matching_work_noise_and_run_orders(self):
        def bot_work(name, moves=6, **extra):
            base = {
                'name': name, 'bot_ticks': 6, 'pulled_back': 0, 'waited_ticks': 0,
                'attacks': 0, 'moves': moves, 'hotbar': 1, 'placements': 1,
                'activity_ticks': {'wander': 2, 'travel': 1, 'stand': 1, 'hotbar': 1, 'hunt': 0, 'build': 1},
                'start_chunk': [0, 0], 'end_chunk': [1, 0], 'chunk_transitions': 1,
                'chunks_digest': '0123456789abcdef', 'moves_digest': '1122334455667788',
                'targets_digest': 'fedcba9876543210',
            }
            return base | extra

        def pair(phase, index, order, a, b, **changed):
            def run(ms, **extra):
                per_bot = extra.pop('per_bot_work', [bot_work('Bot0', moves=6), bot_work('Bot1', moves=6)])
                work = {'joined': 0, 'bot_ticks': 12, 'pulled_back': 0, 'waited_ticks': 0,
                        'attacks': 0, 'moves': 12, 'hotbar': 2, 'placements': 2,
                        'chunks': 100, 'unique': 100, 'forgotten': 0, 'resent': 0,
                        'activity_ticks': {'wander': 4, 'travel': 2, 'stand': 2, 'hotbar': 2, 'hunt': 0, 'build': 2}}
                if 'work' in extra:
                    work = extra.pop('work')
                return {'raw_ticks': {'mspt': dict.fromkeys(bench.METRICS, ms), 'method_ns': [int(ms * 1e6)] * 4},
                        'window': {'start_tick': 100, 'end_tick': 104, 'start_drained_tick': 99,
                                   'end_drained_tick': 103, 'game_ticks': 4, 'bot_ticks': 12},
                        'world_sha256': 'world', 'spread_positions': [],
                        'work': work, 'per_bot_work': per_bot,
                        'loaded_start': {'players': 2, 'entities': 50, 'items': 0},
                        'loaded': {'players': 2, 'entities': 50, 'items': 0},
                        'server_binary': {'sha256': 'server'}, 'engine_binary': {'sha256': 'engine'},
                        'resources_manifest': {'sha256': 'resources'}, 'bot_binary': {'sha256': 'bots'}} | extra
            return {'stage': phase, 'index': index, 'order': order, 'runs': {'a': run(a), 'b': run(b, **changed)}}

        bounds = dict.fromkeys(bench.METRICS, 1.0)
        aa = [pair('aa', 1, 'ab', 10, 10.5), pair('aa', 2, 'ba', 10.5, 10)]
        for delta, expected in ((-2, 'faster'), (0, 'equal'), (2, 'slower')):
            with self.subTest(delta=delta):
                ab = [pair('ab', 1, 'ab', 10, 10 + delta), pair('ab', 2, 'ba', 10, 10 + delta)]
                verdict = bench.compare(aa + ab, bounds)
                self.assertEqual(verdict['verdict'], expected)
                self.assertEqual(len(verdict['diagnostics']), 4)

        # Server-dependent chunk/entity deltas stay visible in diagnostics without falsely rejecting matching per-bot work.
        ab_server_diag = [
            pair('ab', 1, 'ab', 10, 8,
                 work={'joined': 0, 'bot_ticks': 12, 'pulled_back': 0, 'waited_ticks': 0,
                       'attacks': 0, 'moves': 12, 'hotbar': 2, 'placements': 2,
                       'chunks': 108, 'unique': 104, 'forgotten': 2, 'resent': 1,
                       'activity_ticks': {'wander': 4, 'travel': 2, 'stand': 2, 'hotbar': 2, 'hunt': 0, 'build': 2}},
                 loaded={'players': 2, 'entities': 52, 'items': 1}),
            pair('ab', 2, 'ba', 10, 8),
        ]
        diag_verdict = bench.compare(aa + ab_server_diag, bounds)
        self.assertEqual(diag_verdict['verdict'], 'faster')
        ab1_diag = diag_verdict['diagnostics'][2]
        self.assertEqual(ab1_diag['server_work']['chunks'], {'a': 100, 'b': 108, 'delta': 8})
        self.assertEqual(ab1_diag['loaded']['b']['entities'], 52)

        ab = [pair('ab', 1, 'ab', 10, 12), pair('ab', 2, 'ba', 10, 12)]
        test_cases = [
            ([pair('aa', 1, 'ab', 10, 12), aa[1]] + ab, 'exceeds its noise bound'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 8)], 'differs by run order'),
            # Identical aggregate sum (8 + 4 == 6 + 6 == 12) must still be rejected per bot.
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               per_bot_work=[bot_work('Bot0', moves=8), bot_work('Bot1', moves=4)])],
             'differs in per_bot_work (Bot0: moves; Bot1: moves)'),
            # Identical counts with different chunk path or interaction target digest must be rejected.
            # Different within-chunk moves (same counts, chunks and targets) must be rejected via moves_digest.
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               per_bot_work=[bot_work('Bot0', moves_digest='9988776655443322'),
                                             bot_work('Bot1')])],
             'differs in per_bot_work (Bot0: moves_digest)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               per_bot_work=[bot_work('Bot0', targets_digest='1111111111111111'),
                                             bot_work('Bot1')])],
             'differs in per_bot_work (Bot0: targets_digest)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               per_bot_work=[bot_work('Bot0', end_chunk=[2, 0]), bot_work('Bot1')])],
             'differs in per_bot_work (Bot0: end_chunk)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               window={'start_tick': 100, 'end_tick': 104, 'start_drained_tick': 100,
                                       'end_drained_tick': 103, 'game_ticks': 4, 'bot_ticks': 12})],
             'start boundary fence invalid'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               window={'start_tick': 100, 'end_tick': 104, 'start_drained_tick': 99,
                                       'end_drained_tick': 99, 'game_ticks': 4, 'bot_ticks': 12})],
             'end_drained_tick (99) precedes start_tick (100)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               raw_ticks={'mspt': dict.fromkeys(bench.METRICS, 12), 'method_ns': [12_000_000] * 3})],
             'raw_ticks count (3) disagrees with scored span (100..=103)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12,
                               raw_ticks={'mspt': dict.fromkeys(bench.METRICS, 12), 'method_ns': [12_000_000] * 4,
                                          'fenced_sample_count': 5})],
             'fenced_sample_count (5) disagrees with tick span (100..104)'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12, per_bot_work=None)], 'missing per_bot_work'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12, loaded={'players': 1, 'entities': 50, 'items': 0})],
             'differs in loaded.players'),
            (aa + [ab[0], pair('ab', 2, 'ba', 10, 12, raw_ticks=None)], 'failed or incomplete run'),
        ]
        for cohort, reason in test_cases:
            with self.subTest(reason=reason):
                verdict = bench.compare(cohort, bounds)
                self.assertEqual(verdict['verdict'], 'inconclusive')
                self.assertIn(reason, ' '.join(verdict['reasons']))

    def test_late_observer_fence_trims_post_drain_samples_and_stays_equal(self):
        # 1,200 identical 12 ms workload samples (ticks 100..=1299); arm B adds 100 trailing 2 ms post-drain samples.
        def build_run(post_drain_count):
            events = [{'game_tick': 100, 'drained_game_tick': 99}]
            events.extend({'tick_method_ns': 12_000_000} for _ in range(1200))
            events.extend({'tick_method_ns': 2_000_000} for _ in range(post_drain_count))
            end_tick = 1300 + post_drain_count
            events.append({'game_tick': end_tick, 'drained_game_tick': 1299})
            raw = bench.tick_window(events, 0, len(events) - 1)
            bot = {
                'name': 'Bot0', 'bot_ticks': 1200, 'pulled_back': 0, 'waited_ticks': 0,
                'attacks': 0, 'moves': 1200, 'hotbar': 0, 'placements': 0,
                'activity_ticks': {'wander': 1200, 'travel': 0, 'stand': 0, 'hotbar': 0, 'hunt': 0, 'build': 0},
                'start_chunk': [0, 0], 'end_chunk': [1, 0], 'chunk_transitions': 1,
                'chunks_digest': '0123456789abcdef', 'moves_digest': '1122334455667788',
                'targets_digest': 'fedcba9876543210',
            }
            return {
                'raw_ticks': raw,
                'window': {'start_tick': 100, 'end_tick': end_tick, 'start_drained_tick': 99,
                           'end_drained_tick': 1299, 'scored_game_ticks': 1200,
                           'post_drain_ticks': post_drain_count, 'game_ticks': end_tick - 100, 'bot_ticks': 1200},
                'world_sha256': 'world', 'spread_positions': [],
                'work': {'joined': 0, 'bot_ticks': 1200, 'pulled_back': 0, 'waited_ticks': 0,
                         'attacks': 0, 'moves': 1200, 'hotbar': 0, 'placements': 0,
                         'chunks': 100, 'unique': 100, 'forgotten': 0, 'resent': 0,
                         'activity_ticks': dict(bot['activity_ticks'])},
                'per_bot_work': [bot],
                'loaded_start': {'players': 1, 'entities': 10, 'items': 0},
                'loaded': {'players': 1, 'entities': 10, 'items': 0},
                'server_binary': {'sha256': 'server'}, 'engine_binary': {'sha256': 'engine'},
                'resources_manifest': {'sha256': 'resources'}, 'bot_binary': {'sha256': 'bots'},
            }

        arm_a = build_run(0)
        arm_b = build_run(100)
        self.assertEqual(arm_b['raw_ticks']['mspt']['median'], 12.0)
        self.assertEqual(arm_b['raw_ticks']['count'], 1200)
        self.assertEqual(arm_b['raw_ticks']['fenced_sample_count'], 1300)
        self.assertEqual(arm_b['raw_ticks']['post_drain_ticks'], 100)
        pairs = [
            {'stage': 'aa', 'index': 1, 'order': 'ab', 'runs': {'a': arm_a, 'b': arm_a}},
            {'stage': 'aa', 'index': 2, 'order': 'ba', 'runs': {'a': arm_a, 'b': arm_a}},
            {'stage': 'ab', 'index': 1, 'order': 'ab', 'runs': {'a': arm_a, 'b': arm_b}},
            {'stage': 'ab', 'index': 2, 'order': 'ba', 'runs': {'a': arm_a, 'b': arm_b}},
        ]
        verdict = bench.compare(pairs, dict.fromkeys(bench.METRICS, 1.0))
        self.assertEqual(verdict['verdict'], 'equal')
        self.assertEqual(verdict['diagnostics'][2]['post_drain_ticks'], {'a': 0, 'b': 100})

        with self.assertRaisesRegex(RuntimeError, 'precedes start tick'):
            bench.tick_window([
                {'game_tick': 100, 'drained_game_tick': 99},
                {'tick_method_ns': 12_000_000},
                {'game_tick': 101, 'drained_game_tick': 99},
            ], 0, 2)

    def test_measured_per_bot_work_computes_deltas_and_rejects_unhealthy_bots(self):
        def bot(name, ticks, moves, chunks, end_chunk, digest, **extra):
            return {
                'name': name, 'online': True, 'ready': True, 'failed': False,
                'bot_ticks': ticks, 'pulled_back': 0, 'waited_ticks': 0, 'attacks': 0,
                'moves': moves, 'hotbar': 1, 'placements': 2,
                'activity_ticks': [ticks, 0, 0, 0, 0, 0],
                'chunks': chunks, 'unique': chunks, 'forgotten': 0, 'resent': 0,
                'start_chunk': [0, 0], 'end_chunk': end_chunk, 'chunk_transitions': 1,
                'chunks_digest': digest, 'moves_digest': '3333333333333333', 'targets_digest': 'aaaaaaaaaaaaaaaa',
            } | extra

        first = {'per_bot': [bot('Bot0', 10, 10, 50, [0, 0], '0000'), bot('Bot1', 10, 10, 40, [0, 0], '0000')]}
        last = {'per_bot': [bot('Bot0', 30, 30, 65, [2, 0], '1111'), bot('Bot1', 30, 29, 52, [0, 2], '2222')]}
        client, server = bench.measured_per_bot_work(first, last, 2)
        self.assertEqual((client[0]['moves'], client[1]['moves']), (20, 19))
        self.assertEqual((client[0]['end_chunk'], client[1]['chunks_digest'], client[0]['moves_digest']),
                         ([2, 0], '2222', '3333333333333333'))
        self.assertEqual((server[0]['chunks'], server[1]['chunks']), (15, 12))
        with self.assertRaisesRegex(RuntimeError, 'not healthy'):
            bench.measured_per_bot_work(first, {'per_bot': [bot('Bot0', 30, 30, 65, [2, 0], '1111', online=False),
                                                            last['per_bot'][1]]}, 2)
        with self.assertRaisesRegex(RuntimeError, 'went backwards'):
            bench.measured_per_bot_work(last, first, 2)

    def test_delayed_boundary_reply_keeps_atomic_window_and_skips_late_tick_query(self):
        now = [100.0]
        tick_query_times = []

        class FakeServer:
            process = types.SimpleNamespace(pid=1234)

            def ask(self, command, parse, timeout=5):
                tick_query_times.append(now[0])
                return {'average': 10.0, 'p50': 9.0, 'p95': 15.0, 'p99': 20.0}

        def sleep(dt):
            now[0] += dt

        # Simulate a 3 s delay on start reply and a 4 s delay on end reply, plus extra post-reply clock drift.
        def read_start():
            now[0] += 3.0
            arrived = now[0]
            now[0] += 2.0
            return 1000, arrived

        def read_end():
            now[0] += 4.0
            arrived = now[0]
            now[0] += 3.0
            return 1280, arrived

        gametime, window, ticks, _, _, _, _ = bench.measure_window(
            FakeServer(), bench.SERVERS['sunrise'], 10, clock=lambda: now[0], sleep=sleep,
            usage_fn=lambda pid: None, read_start=read_start, read_end=read_end,
        )
        self.assertEqual(gametime, (1000, 1280))
        # Boundary timestamps were 103.0 and 117.0 (10 s deadline at 113.0 + 4 s end reply delay).
        self.assertEqual(window, 14.0)
        # Rolling tick queries never start within 1 s of deadline (113.0).
        self.assertTrue(all(t <= 112.0 for t in tick_query_times), tick_query_times)
        self.assertEqual(len(ticks), 2)

    def test_measure_window_refreshes_clock_after_usage_and_samples_one_second_window(self):
        # Delayed usage_fn advances clock past deadline (103.0): must skip rolling tick query.
        now = [100.0]
        asked = []

        class FakeServer:
            process = types.SimpleNamespace(pid=1234)

            def ask(self, command, parse, timeout=5):
                asked.append((now[0], command))
                if command == 'time query gametime':
                    return int((now[0] - 100.0) * 20)
                return {'average': 10.0, 'p50': 9.0, 'p95': 15.0, 'p99': 20.0}

        def slow_usage(pid):
            if now[0] >= 101.0:
                now[0] += 3.0
            return (100_000_000, now[0] - 100.0)

        _, _, ticks, rss, cpu, _, _ = bench.measure_window(
            FakeServer(), bench.SERVERS['sunrise'], 3, clock=lambda: now[0],
            sleep=lambda dt: now.__setitem__(0, now[0] + dt), usage_fn=slow_usage,
        )
        self.assertEqual(ticks, [])
        self.assertEqual(len(rss), 1)
        self.assertEqual(len(cpu), 1)
        self.assertFalse(any(cmd == 'tick query' for _, cmd in asked))

        # 1 s, 2 s and 3 s windows with 1 ms process sampling each collect RSS/CPU and rolling MSPT.
        for seconds in (1, 2, 3):
            with self.subTest(seconds=seconds):
                now_s = [200.0]

                def fast_usage(pid, clock_ref=now_s):
                    clock_ref[0] += 0.001
                    return (50_000_000, (clock_ref[0] - 200.0) * 0.5)

                _, window_s, ticks_s, rss_s, cpu_s, _, _ = bench.measure_window(
                    FakeServer(), bench.SERVERS['sunrise'], seconds, clock=lambda r=now_s: r[0],
                    sleep=lambda dt, r=now_s: r.__setitem__(0, r[0] + dt), usage_fn=fast_usage,
                )
                self.assertEqual(window_s, float(seconds))
                self.assertGreaterEqual(len(rss_s), 1)
                self.assertGreaterEqual(len(cpu_s), 1)
                self.assertGreaterEqual(len(ticks_s), 1)

    def test_run_once_ties_atomic_boundaries_without_separate_window_snapshot(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            commands = []
            opped = []

            class FakeServer:
                process = types.SimpleNamespace(pid=1234)

                def wait_for(self, *_):
                    pass

                def ask(self, command, parse, timeout=5):
                    if command.startswith('op '):
                        opped.append(command)
                        return True
                    if command.startswith('execute if entity'):
                        return 2 if '@a' in command else 20
                    if command == 'tick query':
                        return {'average': 5.0, 'p50': 4.0, 'p95': 6.0, 'p99': 7.0}
                    raise AssertionError(command)

                def stop(self):
                    return 0

            def bot_entry(name, ticks, moves, end_chunk):
                return {
                    'name': name, 'online': True, 'ready': True, 'failed': False,
                    'bot_ticks': ticks, 'pulled_back': 0, 'waited_ticks': 0, 'attacks': 0,
                    'moves': moves, 'hotbar': 0, 'placements': 0,
                    'activity_ticks': [ticks, 0, 0, 0, 0, 0],
                    'chunks': 10, 'unique': 10, 'forgotten': 0, 'resent': 0,
                    'start_chunk': [0, 0], 'end_chunk': end_chunk, 'chunk_transitions': 0,
                    'chunks_digest': 'aaaaaaaaaaaaaaaa', 'moves_digest': 'cccccccccccccccc',
                    'targets_digest': 'bbbbbbbbbbbbbbbb',
                }

            def atomic_snap(bot_tick, game_tick, drained_game_tick, moves):
                return {
                    't': bot_tick // 20, 'online': 2, 'joined': 2, 'failed': 0, 'snapshot': True,
                    'bot_tick': bot_tick, 'game_tick': game_tick, 'drained_game_tick': drained_game_tick,
                    'bot_ticks': bot_tick * 2,
                    'chunks': 20, 'unique': 20, 'forgotten': 0, 'resent': 0,
                    'pulled_back': 0, 'waited_ticks': 0, 'attacks': 0,
                    'moves': moves * 2, 'hotbar': 0, 'placements': 0,
                    'activity_ticks': [bot_tick * 2, 0, 0, 0, 0, 0],
                    'per_bot': [bot_entry('Bot0', bot_tick, moves, [0, 0]),
                                bot_entry('Bot1', bot_tick, moves, [1, 0])],
                }

            class FakeDriver:
                def __init__(self):
                    self.events = [{'tick_method_ns': 1_000_000}]
                    self.snapshot_calls = 0

                def snapshot(self, timeout=30):
                    self.snapshot_calls += 1
                    return {'online': 2, 'joined': 2, 'failed': 0}

                def send(self, command):
                    commands.append(command)

                def wait(self, key, after, timeout):
                    return 0, self.events[0]

                def run_to(self, target_tick, timeout=120):
                    commands.append(f'run {target_tick}')
                    ev = atomic_snap(target_tick, 100, 99, target_tick) | {'boundary': target_tick}
                    self.events.append(ev)
                    return len(self.events) - 1, ev, 10.0

                def start_tick_boundary(self, timeout=30):
                    commands.append('start-tick')
                    ev = atomic_snap(20, 200, 199, 20)
                    self.events.append(ev)
                    return len(self.events) - 1, ev, 100.0

                def begin_run_tick(self, target_tick):
                    commands.append(f'run-tick {target_tick}')
                    cursor = len(self.events)
                    # Two exact debug tick samples enclosed by game_tick 200..202.
                    self.events.extend([{'tick_method_ns': 2_000_000}, {'tick_method_ns': 4_000_000}])
                    self.events.append(atomic_snap(target_tick, 202, 201, target_tick))
                    return cursor

                def has_event(self, pred, after):
                    return any(pred(e) for e in self.events[after:])

                def await_tick_boundary(self, cursor, target_tick, timeout=120):
                    return len(self.events) - 1, self.events[-1], 101.0

                def finish(self):
                    return [], {'joined': 2, 'chunks': 20, 'per_bot': [{'joined_after_ms': 10}, {'joined_after_ms': 20}]}

                def close(self):
                    pass

            driver = FakeDriver()
            engine_json = json.dumps({'program': 'engine', 'resources': str(out), 'resources_pending': False, 'env': {}})
            (out / 'sunrise-resources.json').write_text('{}')
            with mock.patch.object(bench, 'prepare', return_value=['sunrise-server']), \
                 mock.patch.object(bench, 'file_identity', return_value={'path': 'x', 'sha256': 'h'}), \
                 mock.patch.object(bench.subprocess, 'run',
                                   return_value=types.SimpleNamespace(stdout=engine_json)), \
                 mock.patch.object(bench, 'Server', return_value=FakeServer()), \
                 mock.patch.object(bench, 'wait_for_port'), \
                 mock.patch.object(bench, 'BotDriver', return_value=driver):
                result = bench.run_once('sunrise', args(bots=2, warmup=1, seconds=1, raw_ticks=True,
                                                        scratch_dir=out), out)
            self.assertNotIn('error', result)
            # Every bot is opped so Phase A can drain each bot's own TCP connection.
            self.assertEqual(opped, ['op Bot0', 'op Bot1'])
            # Only the initial wait_ready called snapshot(); boundaries came atomically with game_tick.
            self.assertEqual(driver.snapshot_calls, 1)
            self.assertEqual(commands, ['debug', 'run 20', 'start-tick', 'run-tick 40'])
            self.assertEqual(result['window']['bot_ticks'], 20)
            self.assertEqual((result['window']['start_drained_tick'], result['window']['end_drained_tick']), (199, 201))
            self.assertEqual(result['window']['seconds'], 1.0)
            self.assertEqual([b['moves'] for b in result['per_bot_work']], [20, 20])
            self.assertEqual(result['raw_ticks']['mspt']['median'], 3.0)

    def test_preset_records_bounds_before_first_arm_and_alternates_pair_order(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            binary = root / 'bots'
            binary.write_text('pinned driver')
            out = root / 'out'
            calls = []
            def run(kind, settings, folder, profile_seconds=None):
                report = json.loads((out / 'report.json').read_text())
                self.assertEqual(report['noise_ms'], {'median': 1, 'p95': 2, 'p99': 3})
                self.assertEqual((settings.bots, settings.spread, settings.behaviour, settings.warmup, settings.seconds),
                                 (50, 10000, 'random', 60, 60))
                self.assertEqual(settings.bots_arg, ['--leash', '96'])
                self.assertIsNone(profile_seconds)
                calls.append((folder.name, settings.exe))
                return {'error': 'fake run'}
            with mock.patch.object(bench, 'run_once', side_effect=run), contextlib.redirect_stdout(io.StringIO()):
                code = bench.main(['--scenario', 'spread', '--exe', 'A', '--compare-exe', 'B',
                                   '--pre-generated', str(root), '--bots-bin', str(binary), '--out', str(out),
                                   '--build-command', 'common', '--pairs', '3', '--noise', 'median=1',
                                   '--noise', 'p95=2', '--noise', 'p99=3'])
            self.assertEqual(code, 1)
            self.assertEqual(calls, [
                ('aa-1-a', 'A'), ('aa-1-b', 'A'), ('aa-2-b', 'A'), ('aa-2-a', 'A'), ('aa-3-a', 'A'), ('aa-3-b', 'A'),
                ('ab-1-b', 'B'), ('ab-1-a', 'A'), ('ab-2-a', 'A'), ('ab-2-b', 'B'), ('ab-3-b', 'B'), ('ab-3-a', 'A'),
            ])


class ProfileTests(unittest.TestCase):
    def test_profile_targets_the_midpoint_of_the_measured_window(self):
        self.assertEqual(bench.profile_delay(60, 40), 10.0)
        self.assertEqual(bench.profile_delay(40, 30), 5.0)
        self.assertEqual(bench.profile_delay(30, 30), 0.0)
        with self.assertRaises(ValueError):
            bench.profile_delay(29, 30)

        now = [100.0]
        events = []

        class FakeServer:
            process = types.SimpleNamespace(pid=1234)

            def ask(self, command, parse, timeout=5):
                events.append((now[0], command))
                if command == 'time query gametime':
                    return int((now[0] - 100.0) * 20)
                return {'average': 10.0, 'p50': 9.0, 'p95': 15.0, 'p99': 20.0}

        def sleep(dt):
            now[0] += dt

        started = []
        fake_proc = types.SimpleNamespace(poll=lambda: 0)

        def start_profile():
            started.append(now[0])
            events.append((now[0], 'report'))
            return fake_proc

        gametime, window, ticks, rss, cpu, proc, err = bench.measure_window(
            FakeServer(), bench.SERVERS['sunrise'], 40, profile=30,
            start_profile_fn=start_profile, clock=lambda: now[0], sleep=sleep, usage_fn=lambda pid: None,
        )
        self.assertEqual(gametime, (0, 800))
        self.assertEqual(window, 40.0)
        self.assertEqual(len(ticks), 8)
        self.assertIs(proc, fake_proc)
        self.assertIsNone(err)
        self.assertEqual(len(started), 1)
        gametime_times = [t for t, cmd in events if cmd == 'time query gametime']
        self.assertGreater(started[0], gametime_times[0])
        self.assertLess(started[0] + 30, gametime_times[-1])

    def test_capture_is_opt_in_and_accepts_windows_without_a_fixed_margin(self):
        with tempfile.TemporaryDirectory() as tmp:
            bots = Path(tmp) / 'sunrise-bots'
            bots.touch()
            self.assertEqual(bench.check(args(bots_bin=bots, seconds=1)), (None, None))
            self.assertEqual(bench.check(args(bots_bin=bots, seconds=30, profile=30)), (30, None))
            for options in (dict(seconds=29, profile=30), dict(profile=30, no_profile=True),
                            dict(profile=0), dict(profile=-5), dict(profile=601, seconds=700),
                            dict(server=['vanilla'], profile=1)):
                with self.subTest(options=options), self.assertRaises(SystemExit):
                    bench.check(args(bots_bin=bots, **options))

    def test_profile_output_copy_and_report_entry(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            scratch = tmp / 'scratch'
            reports = scratch / 'reports'
            reports.mkdir(parents=True)
            capture = reports / 'profile-20261127-190000Z.hzperf'
            capture.write_bytes(b'hzperf-bytes')
            out = tmp / 'out'
            out.mkdir()
            stdout = '\n'.join([
                'Recording for 30 s...',
                'dedicated server, 30.0 s, 600 ticks',
                'health  TPS 20.0/20 · MSPT mean 10.0 max 15.0 ms',
                f'Saved {capture} (the file stays on your computer)',
            ])

            class FakeProc:
                returncode = 0

                def communicate(self, timeout=None):
                    return stdout, ''

            dest = out / 'sunrise-50.hzperf'
            entry = bench.finish_profile(FakeProc(), None, scratch, dest, 30)
            self.assertEqual(entry, {'recording': True, 'path': str(dest), 'seconds': 30.0, 'ticks': 600})
            self.assertEqual(dest.read_bytes(), b'hzperf-bytes')

            # Without a summary line, the file is still copied and seconds/ticks are None.
            class MinimalProc:
                returncode = 0

                def communicate(self, timeout=None):
                    return f'Recording for 30 s...\n(no summary: bad)\nSaved {capture} (the file stays on your computer)\n', ''

            minimal = bench.finish_profile(MinimalProc(), None, scratch, out / 'sunrise-5.hzperf', 30)
            self.assertEqual(minimal, {'recording': True, 'path': str(out / 'sunrise-5.hzperf'),
                                       'seconds': None, 'ticks': None})

    def test_profile_failure_and_table_rows(self):
        class FailingProc:
            returncode = 1

            def communicate(self, timeout=None):
                return '', 'sunrise-server: no server is running\n'

        class TimedOutProc:
            returncode = None
            killed = False

            def communicate(self, timeout=None):
                if not self.killed:
                    raise subprocess.TimeoutExpired(['sunrise-server'], timeout)
                return '', ''

            def kill(self):
                self.killed = True

        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            failed = bench.finish_profile(FailingProc(), None, tmp, tmp / 'sunrise-5.hzperf', 30)
            self.assertTrue(failed['recording'])
            self.assertIn('no server is running', failed['error'])
            timed = TimedOutProc()
            timed_entry = bench.finish_profile(timed, None, tmp, tmp / 'sunrise-5.hzperf', 30)
            self.assertTrue(timed.killed)
            self.assertTrue(timed_entry['recording'])
            self.assertIn('timed out', timed_entry['error'])
            spawn_failed = bench.finish_profile(None, 'missing binary', tmp, tmp / 'sunrise-5.hzperf', 30)
            self.assertEqual(spawn_failed, {'recording': False, 'error': 'missing binary'})

        base = {'server': 'sunrise', 'bots': 50, 'tps': 20.0, 'mspt': {'average': 12.0, 'p99': 25.0},
                'mspt_worst_p99': 30.0, 'rss_mb': {'mean': 512.0}, 'cpu_percent': 80.0,
                'bytes_per_player_second': None, 'join_ms': {'p50': 50, 'worst': 90}, 'start_seconds': 3.5}
        mixed_table = bench.table([
            dict(base, profile={'recording': True, 'path': '/out/sunrise-50.hzperf', 'seconds': 40.0, 'ticks': 800}),
            dict(base, server='vanilla', profile={'recording': False, 'reason': 'unsupported'}),
            dict(base, server='pumpkin', profile={'recording': False, 'reason': 'unsupported'}),
        ])
        self.assertIn('| Profile | /out/sunrise-50.hzperf (40.0 s, 800 ticks) | unsupported | unsupported |', mixed_table)

        fail_table = bench.table([dict(base, profile=failed)])
        self.assertIn('| TPS | 20.0 |', fail_table)
        self.assertIn('| Profile | failed: sunrise-server report exited with 1: sunrise-server: no server is running |',
                      fail_table)

        off_table = bench.table([dict(base, profile={'recording': False, 'reason': 'disabled'})])
        self.assertIn('| Profile | off |', off_table)

        spawn_fail_table = bench.table([dict(base, profile=spawn_failed)])
        self.assertIn('| Profile | failed: missing binary |', spawn_fail_table)

        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            bots = tmp / 'sunrise-bots'
            bots.write_text('')
            out = tmp / 'out'
            argv = ['--server', 'sunrise', '--exe', 'sunrise-server', '--bots-bin', str(bots), '--out', str(out)]
            with mock.patch.object(bench, 'run_once', return_value=dict(base, profile=failed)):
                buf = io.StringIO()
                with contextlib.redirect_stdout(buf):
                    code = bench.main(argv)
            self.assertEqual(code, 1)
            report = json.loads((out / 'report.json').read_text())
            self.assertEqual(report['runs'][0]['tps'], 20.0)
            self.assertIn('error', report['runs'][0]['profile'])
            self.assertIn('| Profile | failed:', buf.getvalue())

            with mock.patch.object(bench, 'run_once', return_value=dict(
                    base, profile={'recording': True, 'path': str(out / 'sunrise-50.hzperf'), 'seconds': 40.0, 'ticks': 800})):
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(bench.main(argv), 0)


if __name__ == '__main__':
    unittest.main()
