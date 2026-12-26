"""tools/ci/check_parity_harness_builds.py: no parity harness builds the sunrise-client lib test (#4896)."""
import contextlib
import io
from pathlib import Path
import tempfile
import unittest

from tools.ci import check_parity_harness_builds as check


class HarnessBuildTests(unittest.TestCase):
    def run_check(self, harnesses):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "tools").mkdir()
        for name, source in harnesses.items():
            (root / "tools" / name).write_text(source)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = check.main(root)
        return status, output.getvalue().splitlines()

    def test_each_form_that_builds_the_client_lib_test_is_reported_with_its_line(self):
        status, lines = self.run_check({
            "test_list_parity.py": 'x = 1\nrun(["cargo", "test", "--locked", "-p", "sunrise-client", "x"])\n',
            "test_tuple_parity.py": "run(('sunrise-client', '--no-run', '--lib'))\n",
            "test_helper_parity.py": "\n\nbinary = lab.client_test_binary('sunrise-client', 'x')\n",
            "test_name_parity.py": "binary = test_binary('sunrise-client')\n",
            "test_loop_parity.py": "for package, tests in (('sunrise-client-render', A), ('sunrise-client', B)):\n"
                                   "    run([h.lib_test_binary(build, package, env), *tests])\n",
            "test_one_parity.py": "for p in ('sunrise-client',):\n    test_binary(p)\n",
            "test_keyword_parity.py": "binary = h.lib_test_binary(build, package='sunrise-client')\n",
        })
        self.assertEqual(status, 1)
        self.assertEqual([line.split(";")[0] for line in lines], [
            "tools/test_helper_parity.py:3: client_test_binary() builds the sunrise-client lib test",
            "tools/test_keyword_parity.py:1: lib_test_binary() builds the sunrise-client lib test",
            "tools/test_list_parity.py:2: a Cargo command builds the sunrise-client lib test",
            "tools/test_loop_parity.py:1: a test-binary helper is given sunrise-client from this list",
            "tools/test_name_parity.py:1: test_binary() builds the sunrise-client lib test",
            "tools/test_one_parity.py:1: a test-binary helper is given sunrise-client from this list",
            "tools/test_tuple_parity.py:1: a Cargo command builds the sunrise-client lib test",
        ])

    def test_other_packages_and_the_fixtures_program_are_not_reported(self):
        status, lines = self.run_check({
            "test_world_parity.py": 'run(["cargo", "test", "--locked", "-p", "sunrise-world", "--lib", "x"])\n'
                                    "binary = lab.test_binary('sunrise-world')\n",
            "test_fixture_parity.py": "run([lab.parity_fixtures(), 'v'])\n",
            "test_probe_parity.py": "run(['cargo', 'build', '-p', 'sunrise-client', '--example', 'probe'])\n",
            "helper.py": 'run(["cargo", "test", "-p", "sunrise-client", "--lib"])\n',
            "test_other_loop_parity.py": "for package in ('sunrise-sim', 'sunrise-gameplay'):\n"
                                         "    run([h.lib_test_binary(build, package, env)])\n"
                                         "run(['cargo', 'build', '-p', 'sunrise-client', '--example', 'probe'])\n",
        })
        self.assertEqual((status, lines), (0, []))

    def test_a_rust_test_run_through_the_unchecked_runner_is_reported(self):
        status, lines = self.run_check({
            "test_cargo_parity.py": "from tools import lab, oracle_harness as h\n"
                                    "h.run_logged(['cargo', 'test', '-p', 'sunrise-gameplay', '--lib', '--', 'x'], b, 'r')\n",
            "test_fixtures_parity.py": "try:\n    from . import oracle_harness as harness\nexcept ImportError:\n"
                                       "    import oracle_harness as harness\n"
                                       "harness.run_logged([lab.parity_fixtures(), 'x', '--exact'], b, 'r')\n",
            "test_fine_parity.py": "from tools import oracle_harness\n"
                                   "oracle_harness.run_tests(['cargo', 'test', '-p', 'sunrise-sim', '--lib'], b, 'r')\n"
                                   "oracle_harness.run_logged(['cargo', 'test', '--no-run', '-p', 'sunrise-sim'], b, 'c')\n"
                                   "oracle_harness.run_logged(['java', 'Oracle'], b, 'v')\n"
                                   "run_logged(['cargo', 'test', '-p', 'x'], b, 'own helper')\n",
        })
        self.assertEqual(status, 1)
        self.assertEqual([line.split(";")[0] for line in lines], [
            "tools/test_cargo_parity.py:2: run_logged() runs Rust tests without checking that they ran",
            "tools/test_fixtures_parity.py:5: run_logged() runs Rust tests without checking that they ran",
        ])

    def test_every_form_of_the_unchecked_runner_is_read(self):
        status, lines = self.run_check({
            "test_imported_parity.py": "from tools.oracle_harness import run_logged as run\n"
                                       "run(['cargo', 'test', '-p', 'x', '--lib'], b, 'r')\n",
            "test_qualified_parity.py": "import tools.oracle_harness\n"
                                        "tools.oracle_harness.run_logged(['cargo', 'test', '-p', 'x'], b, 'r')\n",
            "test_held_parity.py": "from tools import lab, oracle_harness as h\n"
                                   "def main():\n    command = [lab.parity_fixtures(), 'x', '--exact']\n"
                                   "    h.run_logged(command, b, 'r')\n",
            "test_listing_parity.py": "from tools import lab, oracle_harness as h\n"
                                      "h.run_logged([lab.parity_fixtures(), '--list'], b, 'l')\n"
                                      "h.run_logged(['cargo', 'test', '-p', 'x', '--lib', '--', '--list'], b, 'l')\n",
            "test_own_helper_parity.py": "from tools import oracle_harness as h\n"
                                         "def run_logged(c, b, n): pass\nrun_logged(['cargo', 'test'], b, 'r')\n",
        })
        self.assertEqual(status, 1)
        self.assertEqual([line.split(";")[0] for line in lines], [
            "tools/test_held_parity.py:4: run_logged() runs Rust tests without checking that they ran",
            "tools/test_imported_parity.py:2: run_logged() runs Rust tests without checking that they ran",
            "tools/test_qualified_parity.py:2: run_logged() runs Rust tests without checking that they ran",
        ])


if __name__ == "__main__":
    unittest.main()
