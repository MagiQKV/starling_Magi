"""The expected-record lists follow the producers' `record` predicate in every mode."""
import unittest

from tools.test_command_exec_parity import ALWAYS_RECORDED_OPS, records, writes_record


class RecordPredicateTests(unittest.TestCase):
    def test_random_tick_is_counted_only_when_recorded(self):
        self.assertTrue(writes_record({'op': 'random_tick', 'record': True}))
        self.assertFalse(writes_record({'op': 'random_tick'}))
        self.assertFalse(writes_record({'op': 'random_tick', 'record': False}))

    def test_commands_default_to_recorded_and_ticks_do_not(self):
        self.assertTrue(writes_record({'op': 'cmd', 'cmd': '/say hi'}))
        self.assertFalse(writes_record({'op': 'cmd', 'cmd': '/say hi', 'record': False}))
        self.assertFalse(writes_record({'op': 'tick', 'n': 1}))
        self.assertTrue(writes_record({'op': 'tick', 'n': 1, 'record': True}))

    def test_non_boolean_record_is_rejected(self):
        for name in ('cmd', 'tick', 'random_tick'):
            for value in ('true', 1, None):
                with self.assertRaises(ValueError):
                    writes_record({'op': name, 'record': value})

    def test_unconditional_ops_ignore_the_record_flag(self):
        for name in ALWAYS_RECORDED_OPS:
            self.assertTrue(writes_record({'op': name, 'record': False}), name)

    def test_recorded_unrecorded_and_reference_only_share_one_list(self):
        script = [
            {'op': 'sync_randoms'},
            {'op': 'cmd', 'cmd': '/say a'},
            {'op': 'cmd', 'cmd': '/say b', 'record': False},
            {'op': 'tick', 'n': 1},
            {'op': 'random_tick', 'pos': [1, 2, 3], 'n': 1},
            {'op': 'random_tick', 'pos': [1, 2, 3], 'n': 1, 'record': False},
            {'op': 'random_tick', 'pos': [1, 2, 3], 'n': 1, 'record': True},
            {'op': 'light', 'label': 'x'},
        ]
        # The differential comparator and the reference-only path count with `records()`.
        self.assertEqual([op['op'] for op in records(script)], ['cmd', 'random_tick', 'light'])
        self.assertEqual([op['op'] for op in records([{'op': 'falling'}])], ['falling'])
