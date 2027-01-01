"""Regression tests pinning D1 (break-glass retired) and live release-safety invariants (F30)."""
import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tests import test_daily_summary as daily
from tests.test_release_branches import REPO, workflow
from tools import release_train as train
from tools.ci import nightly

REPO_ROOT = Path(train.__file__).resolve().parent.parent

RETIRED_TRAIN_ATTRS = (
    "BREAK_GLASS_ALWAYS",
    "BREAK_GLASS_LEGS",
    "BREAK_GLASS_APPROVERS",
    "JUDGES",
    "DEPENDENCY_KINDS",
    "manifest",
    "judge_graph",
    "locked_closure",
    "changed_since",
    "break_glass_legs",
    "break_glass_runs",
    "legs_passed",
    "full_dailies",
    "newest_full_daily",
    "break_glass_problems",
    "break_glass_approvals",
)

RETIRED_NIGHTLY_ATTRS = (
    "BREAK_GLASS_SECTION",
    "break_glass_legs",
    "break_glass_notes",
)


class BreakGlassRetiredTests(unittest.TestCase):
    def test_retired_helpers_and_constants_are_absent(self):
        for name in RETIRED_TRAIN_ATTRS:
            with self.subTest(module="tools.release_train", name=name):
                self.assertFalse(hasattr(train, name))
        for name in RETIRED_NIGHTLY_ATTRS:
            with self.subTest(module="tools.ci.nightly", name=name):
                self.assertFalse(hasattr(nightly, name))

    def test_release_head_fails_closed(self):
        clean_env = {k: v for k, v in os.environ.items() if k != "BREAK_GLASS"}
        cases = (
            ("daily=False", {"daily": False}, {}),
            ("break_glass=True", {"break_glass": True}, {}),
            ("BREAK_GLASS=true", {}, {"BREAK_GLASS": "true"}),
            ("BREAK_GLASS=false", {}, {"BREAK_GLASS": "false"}),
            ("BREAK_GLASS=empty", {}, {"BREAK_GLASS": ""}),
        )
        for label, kwargs, extra_env in cases:
            with self.subTest(case=label), mock.patch.dict(os.environ, {**clean_env, **extra_env}, clear=True):
                with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
                    train.release_head(**kwargs)

    def test_break_glass_approvals_cli_fails_closed(self):
        result = subprocess.run(
            [sys.executable, str(REPO_ROOT / "tools/release_train.py"), "break-glass-approvals"],
            cwd=REPO_ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)

    def test_workflows_have_no_break_glass_inputs_jobs_or_environments(self):
        for name in ("nightly-build.yml", "daily.yml"):
            with self.subTest(workflow=name):
                wf = workflow(name)
                dispatch = wf["on"].get("workflow_dispatch") or {}
                inputs = dispatch.get("inputs") or {}
                self.assertNotIn("break_glass", inputs)
                for job_name, job in (wf.get("jobs") or {}).items():
                    self.assertFalse(job_name.startswith("break-glass"), job_name)
                    env = job.get("environment") or ""
                    env_name = env.get("name", "") if isinstance(env, dict) else str(env)
                    self.assertNotIn("break-glass-", env_name, job_name)


class PickOrphanTagTests(unittest.TestCase):
    SHA = "c" * 40

    def _pick(self, parent, **env):
        with tempfile.TemporaryDirectory() as folder:
            values = {
                "GITHUB_REPOSITORY": REPO,
                "GITHUB_OUTPUT": f"{folder}/out",
                "GITHUB_REF": "refs/heads/release/26.3",
                "DRY_RUN": "false",
                "NIGHTLY_BASE": self.SHA,
                "RELEASE_VERSION": "0.1.1",
                "RELEASES_PAUSED": "",
                "GITHUB_STEP_SUMMARY": f"{folder}/summary",
                "GITHUB_RUN_ATTEMPT": "1",
                **env,
            }
            Path(folder, "summary").touch()
            back = os.getcwd()
            os.chdir(folder)
            try:
                with mock.patch.dict(os.environ, values), \
                        mock.patch.object(nightly, "git", return_value=""), \
                        mock.patch.object(nightly.train, "origin_tags", return_value={"26.3-0.1.0": "a" * 40}), \
                        mock.patch.object(nightly.train, "release_head", return_value=self.SHA), \
                        mock.patch.object(nightly.train, "open_blockers", return_value=[]), \
                        mock.patch.object(nightly.train, "known_issues", return_value=[]), \
                        mock.patch.object(nightly, "sdk_ready", return_value=True), \
                        mock.patch.object(nightly, "stable_parent", side_effect=[parent]), \
                        contextlib.redirect_stdout(io.StringIO()) as out:
                    nightly.pick_stable()
            finally:
                os.chdir(back)
            outputs = dict(line.split("=", 1) for line in Path(folder, "out").read_text().splitlines())
            return outputs, out.getvalue()

    def test_an_orphan_tag_stops_a_real_release_at_the_pick_and_a_dry_run_says_so(self):
        orphan = SystemExit("::error::refused: 26.3-0.1.5 is a tag with no published release above 26.3-0.1.0")
        with self.assertRaisesRegex(SystemExit, "26.3-0.1.5 is a tag with no published release"):
            self._pick(parent=orphan)
        outputs, out = self._pick(parent=orphan, DRY_RUN="true")
        self.assertIn("::warning::a real release would stop here: ::error::refused: 26.3-0.1.5", out)
        self.assertEqual(outputs["parent_tag"], "")


class ReleaseLineIssueTests(unittest.TestCase):
    run_summary = daily.DailySummaryTests.run_summary

    def test_the_release_lines_reds_file_their_own_issues_and_never_move_the_tag(self):
        for mc in ("26.3", "26.4"):
            with self.subTest(mc=mc):
                ref = f"refs/heads/release/{mc}"
                red = [daily.job("shards / ignored-tests-shards (sunrise-world)", "failure", ["Run"])] + daily.GREEN_JOBS[2:]
                results = dict(daily.LEGS, shards={"result": "failure"})
                main_issue = {"number": 5, "title": "Daily: sunrise-world a::b", "body": ""}
                api = daily.Api(red, issues=[main_issue])
                self.run_summary(api, [daily.shard_report([daily.failure("a::b")])], ref=ref, results=results)
                created = [body["title"] for method, path, body in api.writes if method == "POST" and path == "issues"]
                self.assertEqual(created, [f"Daily (release/{mc}): sunrise-world a::b"])
                api = daily.Api(daily.GREEN_JOBS, issues=[main_issue])
                self.run_summary(api, ref=ref)
                self.assertEqual(api.writes, [])


class ReleaseSafetyWorkflowTests(unittest.TestCase):
    def test_the_surface_is_checked_at_the_pick_and_again_before_the_tag(self):
        jobs = workflow("nightly-build.yml")["jobs"]
        steps = jobs["pick"]["steps"]
        pick = next(step for step in steps if "stable-mod-api" in step.get("run", ""))
        self.assertIn("inputs.kind == 'stable'", pick["if"])
        rust = next(step for step in steps if step.get("name", "").startswith("The pinned Rust"))
        self.assertLess(steps.index(rust), steps.index(pick))
        publish = jobs["publish"]
        self.assertEqual(publish["steps"][0]["with"]["fetch-depth"], "0")
        check = next(step for step in publish["steps"] if "stable-mod-api" in step.get("run", ""))
        stable = next(step for step in publish["steps"] if step.get("name") == "Publish as the stable release <target>-<semver>")
        self.assertEqual(stable["env"]["PARENT_SHA"], "${{ needs.pick.outputs.parent_sha }}")
        self.assertLess(publish["steps"].index(check), publish["steps"].index(stable))

    def test_no_release_job_runs_cargo_in_the_checkout(self):
        for file, names in (
            ("nightly-build.yml", ("pick", "sign", "publish")),
            ("sdk-publish.yml", ("sign", "publish")),
            ("mod-tool.yml", ("sign", "verify", "publish")),
        ):
            jobs = workflow(file)["jobs"]
            for name in names:
                for step in jobs[name]["steps"]:
                    with self.subTest(workflow=file, job=name, step=step.get("name", step.get("uses"))):
                        self.assertNotRegex(step.get("run", ""), r"(^|\s)cargo\s")

    def test_the_full_daily_follows_every_published_stable_release(self):
        full_daily = workflow("nightly-build.yml")["jobs"]["full-daily"]
        self.assertIn("needs.publish.result == 'success'", full_daily["if"])
        self.assertIn("inputs.kind == 'stable'", full_daily["if"])
        run = full_daily["steps"][0]["run"]
        self.assertIn("gh workflow run daily.yml", run)
        self.assertIn('-f dry_run=false -f commit="$SHA"', run)

    def test_each_release_line_commit_has_its_own_daily_queue(self):
        group = workflow("daily.yml")["concurrency"]["group"]
        self.assertIn("startsWith(github.ref, 'refs/heads/release/') && format('-release-{0}', inputs.commit || github.sha)", group)

    def test_the_release_branch_pushes_run_the_gate(self):
        branches = workflow("dyna-ci.yml")["on"]["push"]["branches"]
        for pattern in ("main", "dev/*", "nightly/*", "release/*"):
            self.assertIn(pattern, branches)


if __name__ == "__main__":
    unittest.main()
