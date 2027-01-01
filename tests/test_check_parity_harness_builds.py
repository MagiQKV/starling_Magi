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

    def test_a_held_command_is_the_one_assigned_last_before_the_call(self):
        def harness(nested, after):
            return ("from tools import oracle_harness as h\ndef main(quick):\n    if quick:\n"
                    f"        command = {nested}\n    command = {after}\n    h.run_logged(command, b, 'r')\n")
        test, build = "['cargo', 'test', '-p', 'x']", "['cargo', 'build', '-p', 'x']"
        status, lines = self.run_check({
            "test_rebuilt_parity.py": harness(test, build),
            "test_retested_parity.py": harness(build, test),
            "test_same_line_parity.py": (
                "from tools import oracle_harness as h\n"
                f"command = {build}; command = {test}; h.run_logged(command, b, 'r')\n"
            ),
        })
        self.assertEqual(status, 1)
        self.assertEqual([line.split(";")[0] for line in lines], [
            "tools/test_retested_parity.py:6: run_logged() runs Rust tests without checking that they ran",
            "tools/test_same_line_parity.py:2: run_logged() runs Rust tests without checking that they ran",
        ])


class HarnessBuildsTests(unittest.TestCase):
    def builds(self, harnesses, script):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "tools").mkdir()
        for name, source in harnesses.items():
            (root / "tools" / name).write_text(source)
        return check.harness_builds(script, root=root)

    def test_literal_build_and_run_commands_are_read_up_to_the_arguments_separator(self):
        builds, unresolved = self.builds({"test_a_parity.py": (
            "run(['cargo', 'build', '--profile', 'fast', '-p', 'sunrise-world', '--example', 'world_probe'])\n"
            "run(['cargo', 'run', '--release', '-p', 'sunrise-world', '--example', 'world_probe', '--', 'case'])\n"
            "run(['cargo', 'build', '--profile', 'fast', '-p', 'sunrise-world', '--example', 'world_probe'])\n"
            "run(['git', 'status'])\n")}, "tools/test_a_parity.py")
        self.assertEqual(builds, [
            ["cargo", "build", "--profile", "fast", "-p", "sunrise-world", "--example", "world_probe"],
            ["cargo", "run", "--release", "-p", "sunrise-world", "--example", "world_probe"],
        ])
        self.assertEqual(unresolved, [])

    def test_the_vanilla_and_extras_game_flags_expand_through_unpacking_and_constants(self):
        from tools import lab
        builds, unresolved = self.builds({"test_b_parity.py": (
            "BIN = 'sunrise-client'\n"
            "def main(args):\n"
            "    cargo = ['cargo', 'build', '--profile', args.profile]\n"
            "    run([*cargo, '-p', 'sunrise-game', '--bin', BIN, *runner.lab.VANILLA_GAME])\n"
            "    run([*cargo, '-p', 'sunrise-game', '--bin', BIN, *lab.extras_game()])\n"
            "parser.add_argument('--profile', default='fast')\n")}, Path("tools/test_b_parity.py"))
        self.assertEqual(builds, [
            ["cargo", "build", "--profile", "fast", "-p", "sunrise-game", "--bin", "sunrise-client", *lab.VANILLA_GAME],
            ["cargo", "build", "--profile", "fast", "-p", "sunrise-game", "--bin", "sunrise-client", *lab.extras_game()],
        ])
        self.assertEqual(unresolved, [])

    def test_helper_modules_and_child_scripts_are_followed(self):
        builds, unresolved = self.builds({
            "test_c_parity.py": (
                "import sys\nfrom pathlib import Path\nfrom tools import shared, interaction_lab as lib\n"
                "shared.prepare('sunrise-assets', 'model_fixture')\n"
                "run([sys.executable, 'tools/other_runner.py'])\n"
                "run([sys.executable, str(Path(__file__).with_name('test_d_parity.py'))])\n"),
            "shared.py": "def prepare(package, example):\n"
                         "    run(['cargo', 'build', '--locked', '-p', package, '--example', example])\n",
            "other_runner.py": "run(['cargo', 'build', '-p', 'sunrise-bots', '--bin', 'sunrise-bots'])\n",
            "test_d_parity.py": "run(['cargo', 'build', '--release', '-p', 'sunrise-core', '--example', 'zoom'])\n",
        }, "tools/test_c_parity.py")
        self.assertEqual(builds, [
            ["cargo", "build", "--locked", "-p", "sunrise-assets", "--example", "model_fixture"],
            ["cargo", "build", "-p", "sunrise-bots", "--bin", "sunrise-bots"],
            ["cargo", "build", "--release", "-p", "sunrise-core", "--example", "zoom"],
        ])
        self.assertEqual(unresolved, [])

    def test_the_interaction_lab_example_command_is_read_from_the_real_module(self):
        source = (check.ROOT / "tools" / "interaction_lab.py").read_text()
        builds, unresolved = self.builds({
            "interaction_lab.py": source,
            "test_e_parity.py": "from tools import interaction_lab as lib\n"
                                "lib.cargo_example('sunrise-client', 'menu_fixture', 'cases', profile='fast')\n"
                                "lib.cargo_example('sunrise-world', 'loot_probe')\n",
        }, "tools/test_e_parity.py")
        self.assertEqual(builds, [
            ["cargo", "run", "-q", "-j3", "--profile", "fast", "-p", "sunrise-client-lib", "--example", "client_probe"],
            ["cargo", "run", "-q", "-j3", "-p", "sunrise-world", "--example", "world_probe"],
        ])
        self.assertEqual(unresolved, [])

    def test_a_wrapper_chosen_at_run_time_in_front_of_cargo_builds_the_same_command(self):
        builds, unresolved = self.builds({"test_g_parity.py": (
            "cargo = [hz, 'cargo'] if hz.is_file() else ['cargo']\n"
            "run([*cargo, 'build', '-p', 'sunrise-game', '--bin', 'sunrise-client'])\n")}, "tools/test_g_parity.py")
        self.assertEqual(builds, [["cargo", "build", "-p", "sunrise-game", "--bin", "sunrise-client"]])
        self.assertEqual(unresolved, [])

    def test_a_command_that_cannot_be_read_is_reported_with_its_line(self):
        builds, unresolved = self.builds({"test_f_parity.py": (
            "def go(package):\n"
            "    run(['cargo', 'build', '-p', package, '--example', 'x'])\n"
            "run(['cargo', 'build', '-p', 'sunrise-core', '--example', dynamic()])\n"
            "run(['cargo', 'metadata', '--no-deps'])\n"
            "run(['cargo', 'build', '-p', 'sunrise-core', '-j', jobs(), '--example', 'y'])\n")}, "tools/test_f_parity.py")
        self.assertEqual(builds, [["cargo", "build", "-p", "sunrise-core", "--example", "y"]])
        self.assertEqual(unresolved, ["tools/test_f_parity.py:2", "tools/test_f_parity.py:3"])


if __name__ == "__main__":
    unittest.main()
