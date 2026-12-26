"""A harness's Rust side that compares nothing fails (tools/oracle_harness.py `run_tests`, `run_logged`)."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tools import oracle_harness

PASSED = 'running 1 test\ntest mobs::ai::tests::it_turns ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n'
EMPTY = 'running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1047 filtered out\n'
CARGO = ['cargo', 'test', '--locked', '-p', 'sunrise-sim', '--lib', '--']


class NothingRan(unittest.TestCase):
    def launch(self, run, command, output, outputs=(), write=None, **kwargs):
        def child(args, stdout, **_):
            stdout.write(output)
            if write:
                write()
            return subprocess.CompletedProcess(args, 0)

        with tempfile.TemporaryDirectory() as build, patch.object(oracle_harness.subprocess, 'run', side_effect=child):
            return run(command, Path(build), 'rust', outputs=outputs, **kwargs)

    def run_tests(self, command, output, **kwargs):
        return self.launch(oracle_harness.run_tests, command, output, **kwargs)

    def test_a_filter_that_matches_no_test_fails_though_cargo_exits_0(self):
        command = [*CARGO, 'mobs::ai::tests::it_turns', '--exact', '--ignored']
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'no Rust test ran'):
            self.run_tests(command, EMPTY)
        self.run_tests(command, PASSED)

    def test_a_start_line_without_a_completed_suite_is_no_proof(self):
        command = [*CARGO, 'mobs::ai::tests::it_turns', '--exact']
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'no test suite completed'):
            self.run_tests(command, 'running 1 test\ntest mobs::ai::tests::it_turns ... ')
        # A test-shaped line elsewhere in the log (compiler output, a test's own print) proves nothing either.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'no Rust test ran'):
            self.run_tests(command, 'warning: test mobs::ai::tests::it_turns ... ok\n' + EMPTY)
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'a test suite failed'):
            self.run_tests(command, PASSED.replace('test result: ok. 1 passed; 0 failed',
                                                   'test result: FAILED. 1 passed; 1 failed'))

    def test_a_filter_given_to_cargo_itself_counts(self):
        command = ['cargo', 'test', '--locked', '-p', 'sunrise-sim', '--lib', 'mobs::villager_brain::bed', '--',
                   '--include-ignored', '--nocapture']
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::villager_brain::bed'):
            self.run_tests(command, PASSED)

    def test_every_exact_filter_must_pass_by_its_whole_name(self):
        command = [*CARGO, 'mobs::ai::tests::it_turns', 'mobs::fox::tests::it_pounces', '--exact', '--test-threads', '1']
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::fox::tests::it_pounces'):
            self.run_tests(command, PASSED)
        # A longer name that starts with the filter isn't it.
        longer = PASSED.replace('it_turns', 'it_turns_back')
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::ai::tests::it_turns'):
            self.run_tests([*CARGO, 'mobs::ai::tests::it_turns', '--exact'], longer)

    def test_an_ignored_or_failed_test_is_not_one_that_ran(self):
        mixed = ('running 2 tests\ntest mobs::ai::tests::it_turns ... ignored, daily\n'
                 'test mobs::ai::tests::it_turns_back ... ok\n\ntest result: ok. 1 passed; 0 failed; 1 ignored\n')
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::ai::tests::it_turns'):
            self.run_tests([*CARGO, 'mobs::ai::tests::it_turns', '--exact', '--include-ignored'], mixed)
        self.run_tests([*CARGO, 'mobs::ai::tests::it_turns_back', '--exact', '--include-ignored'], mixed)

    def test_a_test_counts_when_its_own_output_comes_before_its_result(self):
        command = [*CARGO, 'mobs::ai::tests::it_turns', '--exact', '--nocapture', '--test-threads=1']
        self.run_tests(command, 'running 1 test\ntest mobs::ai::tests::it_turns ... wrote rust.txt\nok\n\n'
                                'test result: ok. 1 passed; 0 failed; 0 ignored\n')
        # The test's own lines don't end it, whatever word they end in; the last bare outcome does.
        self.run_tests(command, 'running 1 test\ntest mobs::ai::tests::it_turns ... \ncase 1: auth FAILED\nignored\n'
                                'ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\n')
        # Several threads: the report line must be a line of its own; one run into the test's output isn't trusted.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::ai::tests::it_turns'):
            self.run_tests([*CARGO, 'mobs::ai::tests::it_turns', '--exact', '--nocapture'],
                           'running 1 test\nwrote rust.txttest mobs::ai::tests::it_turns ... ok\n\n'
                           'test result: ok. 1 passed; 0 failed; 0 ignored\n')
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'no Rust test ran'):
            self.run_tests(command, 'running 1 test\ntest mobs::ai::tests::it_turns ... ignored\n\n'
                                    'test result: ok. 0 passed; 0 failed; 1 ignored\n')

    def test_a_nested_test_process_and_the_suite_around_it(self):
        # run_fresh_cases: each child runs the same test and prints its own summary before the parent's.
        nested = ('running 1 test\ntest g::tests::fresh ... \nrunning 1 test\ntest g::tests::fresh ... ok\n\n'
                  'test result: ok. 1 passed; 0 failed; 0 ignored\n\nok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n')
        self.run_tests([*CARGO, 'g::tests::fresh', '--exact', '--test-threads=1'], nested)
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'no Rust test ran|more tests ok'):
            self.run_tests([*CARGO, 'g::tests::fresh', '--exact'],
                           nested.replace('ok. 1 passed; 0 failed; 0 ignored; 0 measured', 'ok. 0 passed; 0 failed; 0 ignored; 0 measured'))

    def test_an_outcome_counts_only_as_libtests_own_line_in_the_commands_suite(self):
        # An ignored test with a reason, then a line of output ending in ok: the test did not run.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'a::it_turns'):
            self.run_tests([*CARGO, 'a::it_turns', 'a::other', '--exact'],
                           'running 2 tests\ntest a::it_turns ... ignored, daily\ndebug: setup ok\n'
                           'test a::other ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored\n')
        # A test-shaped line inside another line, or outside any suite, is no outcome.
        for log in ('running 2 tests\nwarning: test a::it_turns ... ok\ntest a::other ... ok\n\n'
                    'test result: ok. 1 passed; 0 failed; 0 ignored\n',
                    'test a::it_turns ... ok\nrunning 1 test\ntest a::other ... ok\n\n'
                    'test result: ok. 1 passed; 0 failed; 0 ignored\n'):
            with self.subTest(log), self.assertRaisesRegex(oracle_harness.NothingRan, 'a::it_turns'):
                self.run_tests([*CARGO, 'a::it_turns', '--exact'], log)
        # A test that only a nested test process reports passed did not pass in the command's own suite.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'g::fresh'):
            self.run_tests([*CARGO, 'g::fresh', 'g::other', '--exact', '--test-threads=1'],
                           'running 2 tests\ntest g::fresh ... \nrunning 1 test\ntest g::fresh ... ok\n\n'
                           'test result: ok. 1 passed; 0 failed; 0 ignored\n\n'
                           'test g::other ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored\n')

    def test_every_suite_of_the_command_counts(self):
        # `cargo test` without --lib runs the doc tests after the lib's: an empty last suite.
        self.run_tests(['cargo', 'test', '-p', 'sunrise-sim', '--', 'mobs::ai::tests::it_turns', '--exact'],
                       PASSED + '\n   Doc-tests sunrise_sim\n\nrunning 0 tests\n\n'
                       'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n')

    def test_a_line_a_test_prints_is_no_other_tests_outcome(self):
        # Several threads and --nocapture: a test's own output reads like libtest's line for a test that never ran.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'more tests ok than its summary passed'):
            self.run_tests([*CARGO, 'a::it_turns', 'a::other', '--exact', '--nocapture'],
                           'running 1 test\ntest a::it_turns ... ok\ntest a::other ... ok\n\n'
                           'test result: ok. 1 passed; 0 failed; 0 ignored\n')
        # A bench reports its time, not a pass, even with a bare ok after it.
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'a::fast'):
            self.run_tests([*CARGO, 'a::fast', '--exact', '--test-threads=1'],
                           'running 1 test\ntest a::fast ... bench:         100 ns/iter (+/- 5)\nok\n\n'
                           'test result: ok. 1 passed; 0 failed; 0 ignored\n')

    def test_valid_runs_with_colour_or_a_child_cut_off_count(self):
        self.run_tests([*CARGO, 'a::it_turns', '--exact'],
                       'running 1 test\ntest a::it_turns ... \x1b[32mok\x1b[0m\n\n'
                       'test result: \x1b[32mok\x1b[0m. 1 passed; 0 failed; 0 ignored\n')
        # A child process killed mid-report leaves its suite open; the end of its output closes it.
        self.run_tests([*CARGO, 'g::fresh', 'g::other', '--exact', '--nocapture'],
                       'running 2 tests\n---- g::fresh: case child output ----\nrunning 1 test\ntest g::fresh ... \n'
                       '---- g::fresh: case child output end ----\ntest g::fresh ... ok\ntest g::other ... ok\n\n'
                       'test result: ok. 2 passed; 0 failed; 0 ignored\n')
        # Another thread's result lines inside a child's block, around its report (written whole, under one lock).
        self.run_tests([*CARGO, 'g::fresh', 'g::other', 'g::third', '--exact', '--nocapture'],
                       'running 3 tests\n---- g::fresh: case child output ----\ntest g::other ... ok\nrunning 1 test\n'
                       'test g::fresh ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored\ntest g::third ... ok\n'
                       'child log\n---- g::fresh: case child output end ----\ntest g::fresh ... ok\n\n'
                       'test result: ok. 3 passed; 0 failed; 0 ignored\n')

    def test_a_filter_without_exact_must_match_a_test_that_passed(self):
        self.run_tests([*CARGO, 'mobs::ai'], PASSED)
        with self.assertRaisesRegex(oracle_harness.NothingRan, 'mobs::villager'):
            self.run_tests([*CARGO, 'mobs::ai', 'mobs::villager'], PASSED)

    def test_every_program_that_runs_tests_is_held_to_the_same(self):
        for program in ('/target/debug/sunrise-parity-fixtures-client', '/target/debug/deps/sunrise_sim-0123',
                        '/elsewhere/a_test_binary', 'C:/cargo/bin/cargo.exe'):
            command = [program, *(['test', '-p', 'sunrise-sim', '--lib', '--'] if 'cargo' in program else []),
                       'mobs::ai::tests::it_turns', '--exact', '--ignored']
            with self.subTest(program), self.assertRaises(oracle_harness.NothingRan):
                self.run_tests(command, EMPTY)

    def test_nocapture_with_several_filters_takes_exact_names(self):
        with self.assertRaises(ValueError):
            self.run_tests([*CARGO, 'mobs::ai', 'mobs::fox', '--nocapture'], PASSED)
        self.run_tests([*CARGO, 'mobs::ai', '--nocapture'], PASSED)

    def test_builds_listings_and_probes_go_through_run_logged_unchecked(self):
        with self.assertRaises(ValueError):
            self.run_tests(['cargo', 'test', '--no-run', '-p', 'sunrise-sim'], '')
        with self.assertRaises(ValueError):
            self.run_tests(['/t/deps/sunrise_sim-0123', '--list'], '')
        for command in (['cargo', 'test', '--no-run', '-p', 'sunrise-sim'], ['/t/deps/sunrise_sim-0123', '--list'],
                        ['cargo', 'build', '-p', 'sunrise-sim'], ['java', '-cp', 'x', 'Oracle']):
            self.launch(oracle_harness.run_logged, command, 'any output\n')

    def test_an_output_the_run_did_not_write_fails(self):
        with tempfile.TemporaryDirectory() as scratch:
            out = Path(scratch) / 'rust.txt'
            with self.assertRaisesRegex(oracle_harness.NothingRan, 'was not written'):
                self.run_tests([*CARGO, 'mobs::ai'], PASSED, outputs=[out])
            # Left from an earlier run, and only touched by this one: the run didn't write it.
            out.write_text('from an earlier run\n')

            def touch():
                if out.exists():
                    os.utime(out)
            with self.assertRaisesRegex(oracle_harness.NothingRan, 'was not written'):
                self.run_tests([*CARGO, 'mobs::ai'], PASSED, outputs=[out], write=touch)
            self.run_tests([*CARGO, 'mobs::ai'], PASSED, outputs=[out], write=lambda: out.write_text('this run\n'))

    def test_a_relative_output_is_the_childs_own_file(self):
        with tempfile.TemporaryDirectory() as scratch:
            self.run_tests([*CARGO, 'mobs::ai'], PASSED, outputs=['rust.txt'], cwd=scratch,
                           write=lambda: Path(scratch, 'rust.txt').write_text('this run\n'))
            with self.assertRaisesRegex(oracle_harness.NothingRan, 'was not written'):
                self.run_tests([*CARGO, 'mobs::ai'], PASSED, outputs=['rust.txt'], cwd=scratch)


if __name__ == '__main__':
    unittest.main()
