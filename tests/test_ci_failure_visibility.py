"""Synthetic diagnostics only: never use prepared resource output as a fixture."""
import contextlib
import io
import json
import subprocess
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from tests.git_fixture import isolated_git_env
from tests.os_support import BASH, needs_runner_shell, needs_symlinks
from tests.test_ci_concurrency import ROOT
from tests.test_ignored_test_completion import IgnoredTests, target, summary
from tools.ci import ignored_tests
from tools.ci import vendored_yaml

yaml = vendored_yaml.load()


class Visibility(unittest.TestCase):
    def test_panic_category_and_identity_without_operands(self):
        output = target(1, "test suite::broken ... FAILED\n"
                        "thread 'suite::broken' panicked at src/lib.rs:12:3:\n"
                        "assertion `left == right` failed: PRIVATE_RESOURCE\n"
                        " left: PRIVATE_RESOURCE\n", summary(failed=1))
        result, log = IgnoredTests().run_output(output, 101)
        self.assertEqual(result, {"suite::broken": False})
        self.assertIn("failed test: suite::broken", log)
        self.assertIn("assertion equality failed", log)
        self.assertNotIn("PRIVATE_RESOURCE", log)

    def test_screen_effect_event_loop_error_keeps_details_private(self):
        name = "screen_effect::draw"
        canary_path = "/synthetic/screen-effect-canary/display.sock"
        canary_token = "synthetic-screen-effect-token"
        output = target(1, f"test {name} ... FAILED\n\n---- {name} stdout ----\n"
                        f"screen-effect event loop error: backend denied {canary_path} ({canary_token})\n",
                        summary(failed=1))
        process = subprocess.CompletedProcess([], 101, output)
        with tempfile.TemporaryDirectory() as folder:
            private = Path(folder) / "private"
            report = Path(folder) / "report.json"
            with patch.dict(os.environ, {"IGNORED_TESTS_PRIVATE_LOGS": str(private)}), \
                    patch.object(ignored_tests, "listed_entries", return_value=[]), \
                    patch.object(ignored_tests.subprocess, "run", return_value=process), \
                    contextlib.redirect_stdout(io.StringIO()) as stdout, \
                    contextlib.redirect_stderr(io.StringIO()) as stderr:
                self.assertEqual(ignored_tests.main(["example"], report), 1)
            self.assertEqual((private / "example.test.log").read_text(), output)
            report_text = report.read_text()
        self.assertIn("screen-effect event loop error: details withheld", stdout.getvalue().splitlines())
        public = stdout.getvalue() + stderr.getvalue() + report_text
        self.assertNotIn(canary_path, public)
        self.assertNotIn(canary_token, public)
        self.assertEqual([(item["test"], item["kind"]) for item in json.loads(report_text)["problems"]],
                         [(name, "failed")])

    def test_repeated_event_loop_errors_share_the_diagnostic_budget(self):
        name = "画面::draw"
        output = target(1, f"test {name} ... FAILED\n" + "screen-effect event loop error: synthetic\n" * 120,
                        summary(failed=1))
        failure = f"  failed test: {name}\n  panic context missing from captured output\n"
        category = "screen-effect event loop error: details withheld\n"
        records = (failure + category * 3).encode("utf-8")
        process = subprocess.CompletedProcess([], 101, output)
        with patch.object(ignored_tests, "FAILURE_TOTAL_BYTES", len(records)), \
                patch.object(ignored_tests, "listed_entries", return_value=[]), \
                patch.object(ignored_tests.subprocess, "run", return_value=process):
            with contextlib.redirect_stdout(io.StringIO()) as standalone:
                self.assertEqual(ignored_tests.run_leg("example", []), {name: False})
            with contextlib.redirect_stdout(io.StringIO()) as shared:
                self.assertEqual(ignored_tests.main(["example", "other"]), 1)
        for log in (standalone, shared):
            payload = "".join(line for line in log.getvalue().splitlines(keepends=True)
                              if line.startswith(("  failed test:", "  panic context", "screen-effect", "::error::")))
            self.assertEqual(payload.encode("utf-8"), records)

    def test_unquoted_compiler_payloads_are_never_published(self):
        with contextlib.redirect_stdout(io.StringIO()) as log:
            ignored_tests.compile_diagnostics("error: PRIVATE_RESOURCE_CONTENT\n"
                                              "error[E0308]: PRIVATE_RESOURCE_CONTENT\n"
                                              "error: mismatched types PRIVATE_RESOURCE_CONTENT\n")
        self.assertNotIn("PRIVATE_RESOURCE_CONTENT", log.getvalue())
        self.assertIn("error[E0308]: custom diagnostic payload withheld", log.getvalue())

    def test_only_tracked_compiler_locations_are_published(self):
        tracked = 'crates/example/src/lib.rs'
        lines = lambda path: ['fn tracked() {}'] if path == tracked else None
        with patch.object(ignored_tests, 'source_lines', side_effect=lines), \
                contextlib.redirect_stdout(io.StringIO()) as log:
            ignored_tests.compile_diagnostics(f"error[E0425]: PRIVATE\n  --> {tracked}:1:1\n"
                                              "error[E0609]: PRIVATE\n"
                                              "  --> /build/PRIVATE_RUNNER/out/generated.rs:3:9\n"
                                              "error[E0599]: PRIVATE\n  --> target/PRIVATE/gen.rs:1:1\n")
        text = log.getvalue()
        self.assertIn(f"compiler:   --> {tracked}:1:1", text)
        self.assertIn("compiler source: fn tracked() {}", text)
        self.assertEqual(text.count("--> location withheld (not a tracked Rust source)"), 2)
        for heading in ("error[E0425]", "error[E0609]", "error[E0599]"):
            self.assertIn(heading, text)
        self.assertNotIn("PRIVATE", text)

    def test_locations_past_the_output_budget_are_not_looked_up(self):
        output = "".join(f"error[E0425]: PRIVATE\n  --> crates/example/src/f{i}.rs:1:1\n" for i in range(15))
        with patch.object(ignored_tests, 'source_lines', return_value=None) as lookup, \
                contextlib.redirect_stdout(io.StringIO()) as log:
            ignored_tests.compile_diagnostics(output)
        # 30 headings: the first 20 are shown, ten of them locations; the other ten are only counted.
        self.assertEqual(lookup.call_count, 10)
        self.assertIn("compiler diagnostics truncated: 10 more headings", log.getvalue())

    def test_codeless_build_failures_keep_category_not_payload(self):
        for message, expected in (
            ('error: linking with `cc` failed: exit status: 1 PRIVATE_LINK_ARGS',
             'linker failure; command/output withheld; exit status=1'),
            ('error: failed to run custom build command for `PRIVATE_PACKAGE` PRIVATE_OUTPUT',
             'custom build command failure; command/output withheld'),
        ):
            with contextlib.redirect_stdout(io.StringIO()) as log:
                ignored_tests.compile_diagnostics(message)
            self.assertIn(expected, log.getvalue())
            self.assertNotIn('PRIVATE', log.getvalue())

    def test_standard_panic_details_are_preserved(self):
        for reason in ("index out of bounds: the len is 3 but the index is 4",
                       "attempt to divide by zero", "attempt to add with overflow"):
            output = target(1, "test broken ... FAILED\n"
                            "thread 'broken' panicked at src/lib.rs:12:3:\n" + reason + "\n",
                            summary(failed=1))
            _, log = IgnoredTests().run_output(output, 101)
            self.assertIn("index out of bounds" if reason.startswith("index") else reason, log)
            self.assertNotIn('len=3', log)
            self.assertNotIn('index=4', log)

    @needs_symlinks
    def test_source_comes_from_head_not_private_worktree(self):
        with tempfile.TemporaryDirectory() as folder:
            old = os.getcwd()
            try:
                os.chdir(folder)
                env = isolated_git_env()
                subprocess.run(["git", "init", "-q"], env=env, check=True)
                path = Path("crates/example/src/lib.rs")
                path.parent.mkdir(parents=True)
                path.write_text('panic!("checked-in reason");\n')
                Path("crates/link.rs").symlink_to("/tmp/private.rs")
                subprocess.run(["git", "add", str(path), "crates/link.rs"], env=env, check=True)
                subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
                                "commit", "-qm", "fixture"], env=env, check=True)
                path.write_text("PRIVATE_WORKTREE")
                Path("crates/private.rs").write_text("PRIVATE_UNTRACKED")
                ignored_tests.source_lines.cache_clear()
                with contextlib.redirect_stdout(io.StringIO()) as log:
                    ignored_tests.panic_source(str(path) + ":1:1")
                    ignored_tests.panic_source("crates/private.rs:1:1")
                    ignored_tests.panic_source("crates/link.rs:1:1")
                    for invalid in ("/tmp/private.rs", "crates/../private.rs", "target/private.rs", ".local/private.rs"):
                        ignored_tests.panic_source(invalid + ":1:1")
                self.assertIn("checked-in reason", log.getvalue())
                self.assertNotIn("PRIVATE", log.getvalue())
                self.assertEqual(log.getvalue().count("source unavailable"), 6)
            finally:
                os.chdir(old)
                ignored_tests.source_lines.cache_clear()

    def test_invalid_source_never_invokes_git(self):
        ignored_tests.source_lines.cache_clear()
        with patch.object(ignored_tests.subprocess, "run") as run:
            for path in ("/etc/private.rs", "crates/../../private.rs", "crates/x/target/private.rs", "crates/x/.local/private.rs"):
                self.assertIsNone(ignored_tests.source_lines(path))
            run.assert_not_called()

    def test_numeric_boolean_and_private_operands(self):
        for left, right in (("1e-10", "-2.5e+30"), ("NaN", "inf"),
                            ("-inf", "0.0"), ("96", "93"), ("true", "false"),
                            ('"PRIVATE"', '[PRIVATE]')):
            output = target(1, "test broken ... FAILED\n"
                            "thread 'broken' panicked at src/lib.rs:12:3:\n"
                            f"assertion `left == right` failed\n left: {left}\n right: {right}\n",
                            summary(failed=1))
            _, log = IgnoredTests().run_output(output, 101)
            self.assertIn('assertion equality failed; payload withheld', log)
            self.assertNotIn('assertion left:', log)
            self.assertNotIn('assertion right:', log)
            self.assertNotIn(' left: ', log)
            self.assertNotIn(' right: ', log)
            self.assertNotIn("PRIVATE", log)

    def test_list_failure_preserves_compiler_headings_not_source(self):
        process = subprocess.CompletedProcess([], 101, "", "error[E0308]: mismatched types\n"
                    " --> crates/example/src/lib.rs:12:3\nerror: expected `SECRET`, found `OTHER`\n"
                    " PRIVATE_RESOURCE\n")
        with patch.object(ignored_tests.subprocess, "run", return_value=process) as run, \
                patch.object(ignored_tests, "source_lines", return_value=[""] * 12), \
                contextlib.redirect_stdout(io.StringIO()) as log:
            self.assertIsNone(ignored_tests.run("example", [], 1, 2))
        self.assertEqual(run.call_count, 1)
        self.assertIn("mismatched types", log.getvalue())
        self.assertIn("crates/example/src/lib.rs:12:3", log.getvalue())
        self.assertNotIn("SECRET", log.getvalue())
        self.assertNotIn("PRIVATE_RESOURCE", log.getvalue())

    def test_bounded_and_unrecognized_diagnostics(self):
        with contextlib.redirect_stdout(io.StringIO()) as log:
            ignored_tests.compile_diagnostics("\n".join(["error: " + "x" * 400] * 30))
            ignored_tests.compile_diagnostics("private unexpected payload")
        self.assertIn("truncated", log.getvalue())
        self.assertIn("no recognized compiler diagnostic", log.getvalue())
        self.assertLess(len(log.getvalue()), 7500)
        self.assertNotIn("private unexpected payload", log.getvalue())
