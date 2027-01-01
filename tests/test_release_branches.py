"""The release branches (docs/release-flow.md "Release branches"): which runs publish, the evidence of a passed daily
run, the stable tags and their order, and the commits the nightly and stable builds take."""
import io
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from tools.ci import vendored_yaml

ROOT = Path(__file__).resolve().parents[1]
yaml = vendored_yaml.load()

from tests.git_fixture import git_in
from tests.os_support import BASH, needs_runner_shell
from tools import release_file
from tools import release_train as train
from tools.ci import nightly

MAIN, DEV, NIGHTLY, RELEASE = (
    "refs/heads/main", "refs/heads/dev/26.3", "refs/heads/nightly/26.3", "refs/heads/release/26.3"
)
REPO, DISPATCH = "sunrise-org/sunrise", "workflow_dispatch"
WORKFLOWS = ROOT / ".github/workflows"


def write_version_rs(repo, version="26.3"):
    path = Path(repo, train.VERSION_RS)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f'pub const VERSION_ID: &str = "{version}";\n', encoding="utf-8")
    return path


def repository(folder, version="26.3"):
    """A bare origin and a clone with three commits on main declaring `version` in version.rs."""
    origin, clone = Path(folder, "origin"), Path(folder, "clone")
    setup_git = git_in(folder)
    setup_git("init", "-q", "--bare", "-b", "main", str(origin))
    setup_git("clone", "-q", str(origin), str(clone))
    git = git_in(clone)
    git("config", "user.name", "Test")
    git("config", "user.email", "test@example.invalid")
    write_version_rs(clone, version)
    git("add", train.VERSION_RS)
    commits = []
    for n in range(3):
        git("commit", "-q", "--allow-empty", "-m", str(n))
        commits.append(git("rev-parse", "HEAD"))
    git("push", "-q", "origin", "main")
    git("fetch", "-q", "origin")
    return git, commits


def workflow(name):
    return yaml.load((WORKFLOWS / name).read_text(), Loader=yaml.BaseLoader)


def run_gate(script, cwd=ROOT, **env):
    """A workflow's authorize step, run as Actions runs it: the outputs it writes."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder, "out")
        values = {**os.environ, "GITHUB_OUTPUT": str(out), "GITHUB_REPOSITORY": REPO, "GITHUB_EVENT_NAME": DISPATCH,
                  **env}
        subprocess.run([BASH, "-e", "-c", script], cwd=cwd, env=values, check=True, capture_output=True)
        return dict(line.split("=", 1) for line in out.read_text().splitlines())


def cutover_repo(folder, version="26.4", branches=("dev/26.3", "nightly/26.3", "release/26.3")):
    """Clone on `main` at `version` whose `branches` point to an earlier real `26.3` commit."""
    git, old_commits = repository(folder, version="26.3")
    old_sha = old_commits[-1]
    clone = Path(folder, "clone")
    write_version_rs(clone, version)
    git("add", train.VERSION_RS)
    git("commit", "-q", "-m", f"bump to {version}")
    new_sha = git("rev-parse", "HEAD")
    git("push", "-q", "origin", "main")
    for branch in branches:
        git("push", "-q", "origin", f"{old_sha}:refs/heads/{branch}")
    git("fetch", "-q", "origin")
    tools_dir = clone / "tools"
    tools_dir.mkdir(exist_ok=True)
    (tools_dir / "__init__.py").write_text("", encoding="utf-8")
    shutil.copy2(ROOT / "tools/release_train.py", tools_dir / "release_train.py")
    return clone, git, [old_sha, new_sha]


class RepositoryFixtureTests(unittest.TestCase):
    def test_synthetic_history_ignores_inherited_commit_and_tag_signing(self):
        with tempfile.TemporaryDirectory() as folder:
            config = Path(folder, "inherited.gitconfig")
            # A nonexistent signer makes signing fail without ever using a real key.
            signer = Path(folder, "no-signer").as_posix()
            config.write_text('[commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n[gpg]\n\tformat = openpgp\n'
                              f'[gpg "openpgp"]\n\tprogram = "{signer}"\n', encoding="utf-8")
            with mock.patch.dict(os.environ, {"GIT_CONFIG_GLOBAL": str(config)}):
                git, commits = repository(folder)
                self.assertEqual(git("show", "-s", "--format=%ce", commits[-1]), "test@example.invalid")
                git("tag", "-a", "fixture", "-m", "fixture tag", commits[-1])
                self.assertEqual(git("rev-parse", "refs/tags/fixture^{}"), commits[-1])
                self.assertTrue(git("cat-file", "-p", "refs/tags/fixture").endswith("\n\nfixture tag"))


class StableTagTests(unittest.TestCase):
    def test_a_stable_tag_is_its_target_and_a_semver_within_it(self):
        self.assertEqual(train.stable_version("26.3-0.1.0"), ("26.3", (0, 1, 0)))
        self.assertEqual(train.stable_version("26.3.1-2.10.3"), ("26.3.1", (2, 10, 3)))
        for other in ("v26.3-0.1.0", "26.3-0.1", "26.3-01.0.0", "26.3-0.1.0-rc.1", "0.1.0+26.3", "26-0.1.0", "26.3",
                      "26.3-٠.1.0", "٢6.3-0.1.0", "nightly", "nightly-2026-11-20", "v2026.10.23", "v0.2.81",
                      "sdk-" + "a" * 40, "launcher@1.0.0"):
            self.assertIsNone(train.stable_version(other), other)

    def test_stable_tags_order_by_the_semver_within_a_target(self):
        tags = ["26.3-1.0.0", "26.3-0.10.0", "26.4-0.1.0", "26.3-0.2.0", "26.3-0.1.1", "26.3-0.9.0", "26.3-0.1.0"]
        self.assertEqual(sorted(tags, key=train.stable_key),
                         ["26.3-0.1.0", "26.3-0.1.1", "26.3-0.2.0", "26.3-0.9.0", "26.3-0.10.0", "26.3-1.0.0",
                          "26.4-0.1.0"])

    def test_the_next_stable_tag(self):
        self.assertEqual(train.next_stable_tag(["nightly", "v2026.10.23", "launcher@1.0.0"]), "26.3-0.1.0")
        self.assertEqual(train.next_stable_tag(["nightly"], version="0.1.0"), "26.3-0.1.0")
        for first in ("0.1.1", "1.0.0", "0.0.1"):
            with self.assertRaisesRegex(SystemExit, "the first stable release on 26.3 is 26.3-0.1.0"):
                train.next_stable_tag(["nightly"], version=first)
        tags = ["26.3-0.1.0", "26.3-0.1.1", "26.4-5.0.0", "nightly"]
        self.assertEqual(train.next_stable_tag(tags), "26.3-0.1.2", "the patch after the newest on the target")
        self.assertEqual(train.next_stable_tag(tags, version="0.2.0"), "26.3-0.2.0")
        self.assertEqual(train.next_stable_tag(tags, target="26.4"), "26.4-5.0.1")
        for older in ("0.1.1", "0.1.0", "0.0.9"):
            with self.assertRaisesRegex(SystemExit, "is not newer than 26.3-0.1.1"):
                train.next_stable_tag(tags, version=older)
        self.assertEqual(train.next_stable_tag(tags, version="0.1.1", own="26.3-0.1.1"), "26.3-0.1.1",
                         "a retry of the release its tag already names")
        for bad in ("1.0", "v0.2.0", "0.2.0-rc.1", "0.٢.0"):
            with self.assertRaisesRegex(SystemExit, "MAJOR.MINOR.PATCH"):
                train.next_stable_tag(tags, version=bad)

    def test_the_release_file_names_a_stable_build_by_its_tag(self):
        read = {release_file.VERSION_RS: 'pub const VERSION_ID: &str = "26.3";\npub const VANILLA_VERSION: &str = "26.3";\n'
                'pub const PROTOCOL_VERSION: i32 = 777;\npub const JAVA_VERSION: u32 = 25;\n',
                release_file.RUST_VERSION: "1.99.1\n"}.__getitem__
        facts = release_file.facts(read, "stable", "2026-11-20", "a" * 40, "26.3-0.1.0")
        self.assertEqual((facts["channel"], facts["build"]), ("stable", "26.3-0.1.0"))
        for channel, build in (("stable", ""), ("stable", "v26.3.0"), ("nightly", "26.3-0.1.0"), ("stable", "26.3-٠.1.0")):
            with self.assertRaises(SystemExit, msg=(channel, build)):
                release_file.facts(read, channel, "2026-11-20", "a" * 40, build)

    def test_mc_version_grammar_matches_release_file_and_rejects_malformed(self):
        self.assertEqual(train.MC_VERSION, release_file.MC_VERSION)
        for valid in ("26.3", "26.4", "26.4.1"):
            self.assertRegex(valid, train.MC_VERSION_RE)
            self.assertEqual(train.resolve_ref_target(f"refs/heads/release/{valid}", target=valid), (f"release/{valid}", valid))
        for bad in ("026.3", "26.04", "26.4.01", "26.4.1.2", ""):
            with self.subTest(bad=bad):
                self.assertIsNone(train.MC_VERSION_RE.fullmatch(bad))
                with self.assertRaises(SystemExit):
                    train._parse_version_id(f'pub const VERSION_ID: &str = "{bad}";\n', "version.rs")
        for ref in ("refs/heads/dev/26.3", "refs/heads/nightly/26.3", "refs/heads/release/26.3"):
            with self.subTest(mismatch_ref=ref), self.assertRaisesRegex(SystemExit, "does not match"):
                train.resolve_ref_target(ref, target="26.4")

    def test_versioned_26_3_tags_toggle_and_newer_lines_always_versioned(self):
        for flag in ("", "0", "false"):
            with mock.patch.dict(os.environ, {"VERSIONED_26_3_TAGS": flag}):
                self.assertFalse(train.use_versioned_tags("26.3"))
                self.assertEqual(train.channel_tag("nightly", "26.3"), "nightly")
                self.assertEqual(train.daily_green_tag("26.3"), "daily-green")
                for newer in ("26.4", "26.4.1"):
                    self.assertTrue(train.use_versioned_tags(newer))
                    self.assertEqual(train.channel_tag("nightly", newer), f"nightly-{newer}")
                    self.assertEqual(train.daily_green_tag(newer), f"daily-green-{newer}")
        with mock.patch.dict(os.environ, {"VERSIONED_26_3_TAGS": "1"}):
            self.assertTrue(train.use_versioned_tags("26.3"))
            self.assertEqual(train.channel_tag("nightly", "26.3"), "nightly-26.3")
            self.assertEqual(train.channel_tag("dev", "26.3"), "dev-26.3")


class AuthorizeTests(unittest.TestCase):
    KINDS = ("daily", "nightly", "dev", "stable", "sdk")

    def test_only_exact_refs_of_this_repository_dispatched_for_real_publish(self):
        for ref, kinds in ((MAIN, {"daily", "nightly", "dev", "sdk"}), (DEV, {"dev", "sdk"}),
                           (NIGHTLY, {"nightly", "daily", "sdk"}), (RELEASE, {"daily", "stable", "sdk"})):
            for kind in self.KINDS:
                self.assertEqual(train.authorized(kind, "false", ref, REPO, DISPATCH), kind in kinds, (ref, kind))
        # Actions' == and contains() ignore case; a branch named Main is another branch, and never publishes.
        for ref in ("refs/heads/Main", "refs/heads/MAIN", "refs/heads/Dev/26.3", "refs/heads/dev/26.3/x",
                    "refs/tags/dev/26.3", "refs/heads/Release/26.3", "refs/heads/release/26.3 ",
                    "refs/heads/nightly/26.3/x", "refs/heads/x/refs/heads/main", "refs/tags/main",
                    "refs/tags/26.3-0.1.0", "refs/pull/1/merge", "refs/heads/topic", "refs/heads/release/26.4", "",
                    "main"):
            for kind in self.KINDS:
                self.assertFalse(train.authorized(kind, "false", ref, REPO, DISPATCH), (ref, kind))
        for dry in ("true", "", "False", "FALSE", "0", "no"):
            self.assertFalse(train.authorized("stable", dry, RELEASE, REPO, DISPATCH), dry)
        for repository in ("Sunrise-Org/sunrise", "someone/sunrise", ""):
            self.assertFalse(train.authorized("stable", "false", RELEASE, repository, DISPATCH), repository)
        for event in ("push", "pull_request", "pull_request_target", "schedule", "issue_comment", "WORKFLOW_DISPATCH"):
            self.assertFalse(train.authorized("stable", "false", RELEASE, REPO, event), event)
        with self.assertRaisesRegex(SystemExit, "a real dev runs only on main or dev/26.3"):
            train.require_ref(RELEASE, "dev")
        with self.assertRaisesRegex(SystemExit, "a real stable runs only on release/26.3, not refs/heads/main"):
            train.require_ref(MAIN, "stable")
        with self.assertRaisesRegex(SystemExit, "a real nightly runs only on main or nightly/26.3"):
            train.require_ref(RELEASE, "nightly")
        with self.assertRaises(SystemExit):
            train.require_ref("refs/heads/Release/26.3", "stable")

    def test_dev_branch_resolves_only_authorized_refs(self):
        self.assertEqual(train.dev_branch(DEV), "dev/26.3")
        for ref in (MAIN, "refs/heads/topic", "refs/heads/Dev/26.3", ""):
            with self.subTest(ref=ref):
                self.assertEqual(train.dev_branch(ref), "main")

    @needs_runner_shell
    def test_each_workflow_runs_the_gate_and_its_variants_stay_dry(self):
        # (job, step, kind, the one ref that publishes it): each gate as its workflow runs it, with its variants.
        gates = [(workflow("daily.yml")["jobs"]["resolve"], "auth", "daily", RELEASE),
                 (workflow("nightly-build.yml")["jobs"]["pick"], "mode", "stable", RELEASE),
                 (workflow("nightly-build.yml")["jobs"]["pick"], "mode", "nightly", NIGHTLY),
                 (workflow("release.yml")["jobs"]["decide"], "mode", "dev", MAIN),
                 (workflow("release.yml")["jobs"]["decide"], "mode", "dev", DEV),
                 (workflow("sdk-publish.yml")["jobs"]["authorize"], "authorize", "sdk", MAIN),
                 (workflow("sdk-publish.yml")["jobs"]["authorize"], "authorize", "sdk", DEV)]
        for job, step_id, kind, ref in gates:
            step = next(step for step in job["steps"] if step.get("id") == step_id)
            upper = ref[:11] + ref[11].upper() + ref[12:]
            for case, dry, event, publish in ((ref, "false", DISPATCH, True), (upper, "false", DISPATCH, False),
                                              (ref, "true", DISPATCH, False), (ref, "false", "push", False),
                                              ("refs/tags/" + ref[11:], "false", DISPATCH, False),
                                              ("refs/pull/3768/merge", "false", DISPATCH, False)):
                with self.subTest(step=step_id, kind=kind, ref=case, dry=dry, event=event):
                    out = run_gate(step["run"], KIND=kind, DRY_INPUT=dry, GITHUB_REF=case, GITHUB_EVENT_NAME=event)
                    self.assertEqual((out["publish"], out["dry_run"]), (str(publish).lower(), str(not publish).lower()))
                    self.assertEqual(out["target"], "26.3")

    def test_every_key_environment_and_promotion_reads_the_gate_never_the_ref(self):
        def leaves(node, key=None):
            if isinstance(node, dict):
                for name, value in node.items():
                    yield from leaves(value, name)
            elif isinstance(node, list):
                for value in node:
                    yield from leaves(value, key)
            else:
                yield key, str(node)
        for name in ("daily.yml", "nightly-build.yml", "release.yml", "sdk-publish.yml"):
            for job_name, job in workflow(name)["jobs"].items():
                for key, text in leaves(job):
                    if key in ("if", "environment") or "secrets." in text:
                        self.assertNotIn("github.ref", text, f"{name} {job_name} {key}")
        sdk = workflow("sdk-publish.yml")["jobs"]
        self.assertEqual(sdk["sign"]["environment"], "${{ needs.authorize.outputs.publish == 'true' && 'release' || '' }}")
        self.assertEqual(sdk["publish"]["env"]["PUBLISH"], "${{ needs.authorize.outputs.publish }}")
        # A missing authorize output is a dry run: no gate treats "not true" as permission to sign or write.
        for name in ("nightly-build.yml", "release.yml"):
            for job_name, job in workflow(name)["jobs"].items():
                for key, text in leaves(job):
                    self.assertNotRegex(text, r"outputs\.dry_run\s*!=\s*'true'", f"{name} {job_name} {key}")
                    if "secrets.RELEASE_SIGNING_KEY" in text or key == "environment":
                        self.assertIn("outputs.publish == 'true'", text, f"{name} {job_name} {key}")
        for name, outputs in (("nightly-build.yml", workflow("nightly-build.yml")["jobs"]["pick"]["outputs"]),
                              ("release.yml", workflow("release.yml")["jobs"]["decide"]["outputs"])):
            self.assertEqual(outputs["dry_run"], "${{ steps.mode.outputs.publish == 'true' && 'false' || 'true' }}", name)
        build = workflow("nightly-build.yml")["jobs"]
        self.assertEqual(build["pick"]["outputs"]["publish"], "${{ steps.mode.outputs.publish }}")
        self.assertEqual(build["sign"]["environment"], "${{ needs.pick.outputs.publish == 'true' && 'release' || '' }}")
        daily = workflow("daily.yml")["jobs"]
        self.assertEqual(daily["resolve"]["steps"][-1]["env"]["DRY_RUN"], "${{ steps.auth.outputs.dry_run }}")
        for job in ("nightly-branch", "nightly"):
            self.assertIn("needs.green.result == 'success'", daily[job]["if"])
            self.assertIn("needs.resolve.outputs.branch == 'main'", daily[job]["if"])
        green = daily["green"]
        self.assertEqual(green["name"], "green ${{ needs.resolve.outputs.commit }}")
        for condition in ("!cancelled()", "needs.resolve.result == 'success'", "needs.resolve.outputs.dry_run == 'false'",
                          "needs.summary.result == 'success'", "needs.summary.outputs.green == 'true'",
                          "needs.parity.result == 'success'", "needs.sdk.outputs.needed == 'false'"):
            self.assertIn(condition, green["if"])


def daily_runs(*runs, split_jobs=False):
    """A gh_json for release proof: the runs page, one attempt's record, or its jobs."""
    attempts = {(run["id"], run["run_attempt"]): (run, run_jobs) for run, run_jobs in runs}

    def answer(*arguments):
        path = arguments[-1]
        if "/workflows/daily.yml/runs" in path:
            return [{"workflow_runs": [run for run, _ in runs]}]
        run_id, attempt_path = path.split("/runs/", 1)[1].split("/attempts/", 1)
        attempt, _, rest = attempt_path.partition("/")
        key = (int(run_id), int(attempt))
        if rest == "jobs?per_page=100":
            assert "--paginate" in arguments
            run_jobs = attempts[key][1]
            return [{"jobs": [job]} for job in run_jobs] if split_jobs else [{"jobs": run_jobs}]
        return attempts[key][0] if key in attempts else None
    return answer


def daily_run(id, sha, branch="main", title=None, conclusion="success", event=DISPATCH, path=".github/workflows/daily.yml",
              repository=REPO, head=None, status="completed", attempt=1):
    source = sha if head is None else head
    return {"id": id, "head_sha": source, "display_title": title or f"daily {sha}", "head_branch": branch,
            "conclusion": conclusion, "status": status, "run_attempt": attempt, "event": event,
            "path": path, "repository": {"full_name": repository}, "head_repository": {"full_name": repository},
            "referenced_workflows": [{"path": f"{repository}/.github/workflows/prebuilt-game-build.yml@{source}",
                                      "ref": f"refs/heads/{branch}", "sha": source}],
            "html_url": f"https://github.com/{REPO}/actions/runs/{id}"}


def daily_jobs(run, sha):
    return [{"name": f"{job} {sha}", "status": "completed", "conclusion": "success",
             "run_id": run["id"], "run_attempt": run["run_attempt"]} for job in ("summary", "green")]


class DailyEvidenceTests(unittest.TestCase):
    def setUp(self):
        folder = self.enterContext(tempfile.TemporaryDirectory())
        self.git, self.commits = repository(folder)
        self.sha = self.commits[1]
        self.git("push", "-q", "origin", f"{self.sha}:{RELEASE}")
        self.git("push", "-q", "origin", f"{self.sha}:{NIGHTLY}")
        self.enterContext(mock.patch.object(train, "ROOT", Path(folder, "clone")))
        self.enterContext(mock.patch.object(train, "REPO", REPO))

    def passed(self, *runs, this_run=""):
        with mock.patch.object(train, "gh_json", side_effect=daily_runs(*runs)):
            return train.daily_passed(self.sha, this_run=this_run)

    def test_only_a_real_daily_run_counts(self):
        sha = self.sha
        for branch in ("main", "release/26.3", "nightly/26.3"):
            run = daily_run(1, sha, branch=branch)
            self.assertEqual(self.passed((run, daily_jobs(run, sha))), run["html_url"])
        for change in ({"title": f"daily {sha} (dry run)"}, {"branch": "Main"}, {"branch": "topic"},
                       {"branch": "dev/26.3"}, {"event": "push"}, {"path": ".github/workflows/other.yml"},
                       {"repository": "someone/sunrise"}):
            run = daily_run(2, sha, **change)
            with self.subTest(change=change):
                self.assertEqual(self.passed((run, daily_jobs(run, sha))), "")

    def test_a_failed_run_is_refused_whatever_its_jobs_say(self):
        for conclusion in ("failure", "cancelled", "timed_out", "action_required", "neutral", "skipped", "stale", None):
            run = daily_run(1, self.sha, conclusion=conclusion)
            with self.subTest(conclusion=conclusion):
                self.assertEqual(self.passed((run, daily_jobs(run, self.sha))), "")

    def test_the_immutable_source_must_contain_the_tested_commit(self):
        older, sha, tip = self.commits
        tree = self.git("rev-parse", f"{older}^{{tree}}")
        divergent = self.git("commit-tree", tree, "-p", older, "-m", "a different release branch commit")
        self.git("push", "-q", "origin", f"{divergent}:{RELEASE}-other")
        for tested, source, passed in ((sha, tip, True), (sha, older, False), (divergent, tip, False),
                                       ("0" * 40, tip, False)):
            with self.subTest(tested=tested, source=source):
                run = daily_run(1, tested, head=source)
                with mock.patch.object(train, "gh_json", side_effect=daily_runs((run, daily_jobs(run, tested)))):
                    self.assertEqual(train.daily_passed(tested), run["html_url"] if passed else "")

    def test_the_source_needs_exact_ref_and_sha_provenance_before_jobs_are_read(self):
        older, sha, tip = self.commits
        run = daily_run(1, sha, head=tip)
        sdk, = run["referenced_workflows"]
        wrong = sdk | {"ref": "refs/tags/main"}
        self.git("tag", "main", tip)
        for change in ({"head_repository": None}, {"head_repository": {"full_name": "someone/sunrise"}},
                       {"head_sha": None}, {"head_sha": 42}, {"head_sha": tip[:9]}, {"head_sha": tip.upper()},
                       {"referenced_workflows": None}, {"referenced_workflows": []},
                       {"referenced_workflows": [wrong]}, {"referenced_workflows": [sdk, wrong]},
                       {"referenced_workflows": [sdk | {"ref": RELEASE}]},
                       {"referenced_workflows": [sdk | {"sha": older}]},
                       {"referenced_workflows": [sdk | {"path": sdk["path"].replace(tip, older)}]},
                       {"referenced_workflows": [sdk | {"path": sdk["path"].replace(REPO, "someone/sunrise")}]}):
            with self.subTest(change=change):
                bad = run | change
                with mock.patch.object(train, "gh_json", side_effect=daily_runs((bad, daily_jobs(bad, sha)))) as api:
                    self.assertEqual(train.daily_passed(sha), "")
                api.assert_called_once()
        # Matching metadata isn't enough if the source isn't a commit on the claimed origin branch.
        self.git("tag", "-a", "annotated", "-m", "test", tip)
        tagged = self.git("rev-parse", "refs/tags/annotated")
        for bad in (daily_run(1, sha, branch="release/26.3", head=tip), daily_run(1, sha, head="0" * 40),
                    daily_run(1, sha, head=tagged)):
            with self.subTest(bad=bad):
                self.assertEqual(self.passed((bad, daily_jobs(bad, sha))), "")
        # A local tag cannot stand in for a missing origin branch, even if Git can resolve its name.
        self.git("update-ref", "-d", "refs/remotes/origin/release/26.3")
        self.git("tag", "refs/remotes/origin/release/26.3", sha)
        missing_branch = daily_run(1, sha, branch="release/26.3")
        self.assertEqual(self.passed((missing_branch, daily_jobs(missing_branch, sha))), "")

    def test_stable_head_requires_proof_from_a_workflow_that_contains_it(self):
        sha = self.sha
        for source, accepted in ((self.commits[2], True), (self.commits[0], False)):
            run = daily_run(1, sha, head=source)
            answer = daily_runs((run, daily_jobs(run, sha)))
            with self.subTest(source=source), mock.patch.object(train, "gh_json", side_effect=answer):
                if accepted:
                    self.assertEqual(train.release_head(sha), sha)
                else:
                    with self.assertRaisesRegex(SystemExit, "has no completed real daily run"):
                        train.release_head(sha)

    def test_the_exact_jobs_name_the_tested_commit_even_when_the_workflow_head_moved(self):
        sha, head = self.sha, self.commits[2]
        for status, conclusion, this_run in (("completed", "success", ""), ("in_progress", None, "9/2")):
            run = daily_run(9, sha, head=head, title=f"daily {sha[:9]}", status=status, conclusion=conclusion, attempt=2)
            summary, green = daily_jobs(run, sha)
            self.assertEqual(self.passed((run, [summary, green]), this_run=this_run), run["html_url"])
            for case, jobs in (
                    ("wrong summary", [summary | {"name": f"summary {head}"}, green]),
                    ("missing summary", [green]),
                    ("skipped summary", [summary | {"conclusion": "skipped"}, green]),
                    ("failed summary", [summary | {"conclusion": "failure"}, green]),
                    ("wrong green SHA", [summary, green | {"name": f"green {head}"}]),
                    ("missing green", [summary]),
                    ("skipped green", [summary, green | {"conclusion": "skipped"}]),
                    ("failed green", [summary, green | {"conclusion": "failure"}]),
                    ("break-glass summary", [summary | {"name": f"summary {sha} (break-glass legs)"}, green]),
                    ("dry-run summary", [summary | {"name": f"summary {sha} (dry run)"}, green]),
                    ("stale attempt", [summary | {"run_attempt": 1}, green | {"run_attempt": 1}])):
                with self.subTest(status=status, case=case):
                    self.assertEqual(self.passed((run, jobs), this_run=this_run), "")
            titled = run | {"display_title": f"daily {sha}"}
            for jobs in ([], [green]):
                self.assertEqual(self.passed((titled, jobs), this_run=this_run), "", "the title cannot replace the summary")

    def test_the_requested_sha_must_be_full_and_lowercase(self):
        self.assertEqual(train.daily_passed(self.sha[:9]), "")
        self.assertEqual(train.daily_passed(self.sha.upper()), "")

    def test_the_jobs_come_from_the_runs_own_id_and_attempt_even_on_split_pages(self):
        sha = self.sha
        run = daily_run(7, sha, attempt=3)
        summary, green = daily_jobs(run, sha)
        answer = daily_runs((run, [summary, green]), split_jobs=True)
        with mock.patch.object(train, "gh_json", side_effect=answer) as api:
            self.assertEqual(train.daily_passed(sha), run["html_url"])
        listing, jobs = api.call_args_list
        self.assertIn("event=workflow_dispatch&status=completed", listing.args[-1])
        self.assertEqual(jobs.args[-1], f"repos/{REPO}/actions/runs/7/attempts/3/jobs?per_page=100")
        for wrong in ({"run_attempt": 2}, {"run_id": 8}, {"run_id": None}, {"status": "in_progress"}):
            with self.subTest(wrong=wrong):
                self.assertEqual(self.passed((run, [summary | wrong, green])), "")
                self.assertEqual(self.passed((run, [summary, green | wrong])), "")

    def test_an_in_progress_attempt_counts_only_when_named_and_has_its_own_evidence(self):
        sha = self.sha
        running = daily_run(9, sha, status="in_progress", conclusion=None, attempt=2)
        jobs = daily_jobs(running, sha)
        self.assertEqual(self.passed((running, jobs)), "", "unnamed, an unfinished run is no evidence")
        prior = daily_run(9, sha)
        self.assertEqual(self.passed((prior, []), (running, jobs), this_run="9/1"), "", "another attempt")
        # Even if the named attempt endpoint returned a different record, its exact jobs cannot count.
        for picked in ("8/2", "9/1"):
            with mock.patch.object(train, "gh_json", return_value=running) as api:
                self.assertEqual(train.daily_passed(sha, this_run=picked), "")
            api.assert_called_once_with("api", f"repos/{REPO}/actions/runs/{picked.replace('/', '/attempts/')}")
        finished = daily_run(9, sha, attempt=2)
        self.assertEqual(self.passed((finished, daily_jobs(finished, sha)), this_run="9/2"), finished["html_url"])
        for broken in (daily_run(9, sha, status="in_progress", conclusion=None, attempt=2, title=f"daily {sha} (dry run)"),
                       daily_run(9, sha, status="in_progress", conclusion=None, attempt=2, branch="topic"),
                       daily_run(9, sha, status="completed", conclusion="failure", attempt=2),
                       daily_run(9, sha, status="queued", conclusion=None, attempt=2)):
            with self.subTest(run=broken):
                self.assertEqual(self.passed((broken, daily_jobs(broken, sha)), this_run="9/2"), "")
        for text in ("9", "9/", "/2", "9/0", "x/2", "9/2 ", "09/2", "9/2/3"):
            with self.subTest(this_run=text), self.assertRaises(SystemExit):
                self.passed((running, jobs), this_run=text)


class NightlyBranchTests(unittest.TestCase):
    def test_a_nightly_builds_the_nightly_branch_head_once_it_exists_and_it_passed_its_daily(self):
        with tempfile.TemporaryDirectory() as folder:
            git, commits = repository(folder)
            with mock.patch.object(train, "ROOT", Path(folder, "clone")), \
                    mock.patch.object(train, "fork_gate_passed", return_value=True):
                git("tag", "daily-green", commits[2])
                git("push", "-q", "origin", "daily-green")
                with mock.patch.object(train, "daily_passed", side_effect=AssertionError("not consulted")):
                    with self.assertRaisesRegex(SystemExit, "nightly/26.3 does not exist on origin"):
                        train.channel_head("nightly", "")
                git("push", "-q", "origin", f"{commits[1]}:refs/heads/nightly/26.3")
                git("fetch", "-q", "origin")
                with mock.patch.object(train, "daily_passed", return_value="url") as passed:
                    self.assertEqual(train.channel_head("nightly", ""), commits[1], "the branch's head, not daily-green")
                passed.assert_called_once_with(commits[1], this_run="", target="26.3")
                with mock.patch.object(train, "daily_passed", return_value="url") as passed:
                    self.assertEqual(train.channel_head("nightly", "", daily_run="12/1"), commits[1])
                passed.assert_called_once_with(commits[1], this_run="12/1", target="26.3")
                with mock.patch.object(train, "daily_passed", return_value=""):
                    with self.assertRaisesRegex(SystemExit, "has no completed real daily run"):
                        train.channel_head("nightly", "")
                with mock.patch.object(train, "daily_passed", return_value="url"):
                    with self.assertRaisesRegex(SystemExit, "is not the head of nightly/26.3"):
                        train.channel_head("nightly", commits[0])
                    with self.assertRaisesRegex(SystemExit, "is not on nightly/26.3"):
                        train.channel_head("nightly", commits[2])
                    self.assertEqual(train.channel_head("nightly", commits[0], "owner 2026-11-20: why"), commits[0],
                                     "the owner's grant still names its commit")

    def test_nightly_accepts_the_named_in_progress_proof_of_an_older_commit(self):
        with tempfile.TemporaryDirectory() as folder:
            git, commits = repository(folder)
            tested, workflow_head = commits[1:]
            git("push", "-q", "origin", f"{tested}:refs/heads/nightly/26.3")
            running = daily_run(9, tested, head=workflow_head, status="in_progress", conclusion=None)
            answer = daily_runs((running, daily_jobs(running, tested)))
            with mock.patch.object(train, "ROOT", Path(folder, "clone")), mock.patch.object(train, "REPO", REPO), \
                    mock.patch.object(train, "fork_gate_passed", return_value=True), \
                    mock.patch.object(train, "gh_json", side_effect=answer):
                with self.assertRaisesRegex(SystemExit, "has no completed real daily run"):
                    train.channel_head("nightly", tested)
                self.assertEqual(train.channel_head("nightly", tested, daily_run="9/1"), tested)
                with self.assertRaisesRegex(SystemExit, "has no completed real daily run"):
                    train.channel_head("nightly", tested, daily_run="9/2")

    def test_nightly_channel_head_fails_closed_when_local_tracking_ref_missing(self):
        with tempfile.TemporaryDirectory() as folder:
            git, commits = repository(folder)
            git("push", "-q", "origin", f"{commits[1]}:refs/heads/nightly/26.3")
            git("update-ref", "-d", "refs/remotes/origin/nightly/26.3")
            with mock.patch.object(train, "ROOT", Path(folder, "clone")), \
                    mock.patch.object(train, "daily_passed", side_effect=AssertionError("not consulted")), \
                    mock.patch.object(train, "fork_gate_passed", side_effect=AssertionError("not consulted")):
                with self.assertRaisesRegex(SystemExit, "origin/nightly/26.3 is not available locally"):
                    train.channel_head("nightly", "")
                git("tag", "refs/remotes/origin/nightly/26.3", "HEAD")
                with self.assertRaisesRegex(SystemExit, "origin/nightly/26.3 is not available locally"):
                    train.channel_head("nightly", "")

    def test_the_promotion_chain_hands_the_dailys_own_run_down_to_the_build(self):
        run_id = "${{ github.run_id }}/${{ github.run_attempt }}"
        daily = workflow("daily.yml")["jobs"]["nightly"]
        self.assertEqual(daily["with"]["daily_run"], run_id)
        release = workflow("release.yml")
        steps = {step.get("id"): step for step in release["jobs"]["decide"]["steps"]}
        self.assertEqual(steps["decide"]["env"]["DAILY_RUN"], "${{ inputs.daily_run }}")
        self.assertIn('${DAILY_RUN:+--daily-run "$DAILY_RUN"}', steps["decide"]["run"])
        start = release["jobs"]["nightly"]["steps"][0]
        self.assertEqual(start["env"]["DAILY_RUN"], "${{ inputs.daily_run }}")
        self.assertIn('-f daily_run="$DAILY_RUN"', start["run"])
        pick = next(step for step in workflow("nightly-build.yml")["jobs"]["pick"]["steps"] if step.get("id") == "pick")
        self.assertEqual(pick["env"]["NIGHTLY_DAILY_RUN"], "${{ inputs.daily_run }}")
        with mock.patch.dict(os.environ, {"NIGHTLY_BASE": "a" * 40, "NIGHTLY_DAILY_RUN": "9/2"}), \
                mock.patch.object(nightly.train, "channel_head", return_value="a" * 40) as head, \
                mock.patch.object(nightly, "git", return_value="2026-11-20T00:00:00+00:00"):
            nightly.green_base("sunrise-org/sunrise", "")
        head.assert_called_once_with("nightly", "a" * 40, "", "9/2")

    def test_the_train_is_not_held_by_a_stable_build(self):
        runs = [{"databaseId": 1, "status": "in_progress", "displayTitle": "stable build release/26.3"},
                {"databaseId": 2, "status": "queued", "displayTitle": "dev build abc"}]
        with mock.patch.object(train, "gh_json", return_value=runs):
            self.assertIsNone(train.nightly_building())
        runs.append({"databaseId": 3, "status": "queued", "displayTitle": "nightly build"})
        with mock.patch.object(train, "gh_json", return_value=runs):
            self.assertEqual(train.nightly_building(), 3)

    @needs_runner_shell
    def test_nightly_dispatch_routes_exception_sha_to_matching_workflow_branch(self):
        job = workflow("release.yml")["jobs"]["nightly"]
        self.assertEqual(job["permissions"]["contents"], "read")
        script = job["steps"][0]["run"]
        self.assertIn("compare/${nightly_sha}...${HEAD_SHA}", script)
        nightly_sha, head_sha, main_sha = "1" * 40, "2" * 40, "3" * 40
        cases = (
            ("no_branch", "", "", head_sha, "", None),
            ("no_exception", f"{nightly_sha}\trefs/heads/nightly/26.3", "", head_sha, "", "nightly/26.3"),
            ("unicode_ws", f"{nightly_sha}\trefs/heads/nightly/26.3", "\u00a0\u2003", head_sha, "", "nightly/26.3"),
            ("same_sha", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", nightly_sha, "", "nightly/26.3"),
            ("behind", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "behind", "nightly/26.3"),
            ("identical", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "identical", "nightly/26.3"),
            ("ahead", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "ahead", "main"),
            ("diverged", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "diverged", "main"),
            ("empty_status", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "", None),
            ("unknown_status", f"{nightly_sha}\trefs/heads/nightly/26.3", "owner: ok", head_sha, "unknown", None),
        )
        with tempfile.TemporaryDirectory() as folder:
            bin_dir = Path(folder, "bin")
            bin_dir.mkdir()
            git_stub = bin_dir / "git"
            git_stub.write_text(
                "#!/bin/sh\n"
                "case \"$3\" in\n"
                "  refs/heads/main) printf '%s\\trefs/heads/main\\n' \"$STUB_MAIN_SHA\" ;;\n"
                "  *) printf '%s\\n' \"$STUB_REFS\" ;;\n"
                "esac\n"
            )
            git_stub.chmod(0o755)
            gh_stub = bin_dir / "gh"
            gh_stub.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = api ]; then\n"
                "  case \"$*\" in\n"
                "    *version.rs*) printf 'pub const VERSION_ID: &str = \"26.3\";\\n' ;;\n"
                "    *compare/$STUB_MAIN_SHA...*) printf 'behind\\n' ;;\n"
                "    *) echo called > \"$STUB_API\"; printf '%s\\n' \"$STUB_STATUS\" ;;\n"
                "  esac\n"
                "  exit 0\n"
                "fi\n"
                "printf '%s\\n' \"$@\" > \"$STUB_ARGS\"\n"
            )
            gh_stub.chmod(0o755)
            for label, refs, exc, sha, status, expected_ref in cases:
                with self.subTest(case=label):
                    args_file = Path(folder, f"{label}.args")
                    api_file = Path(folder, f"{label}.api")
                    summary_file = Path(folder, f"{label}.summary")
                    env = {
                        **os.environ,
                        "PATH": f"{bin_dir}:{os.environ['PATH']}",
                        "GITHUB_REPOSITORY": REPO,
                        "GITHUB_STEP_SUMMARY": str(summary_file),
                        "HEAD_SHA": sha,
                        "TARGET": "26.3",
                        "NIGHTLY_BRANCH": "nightly/26.3",
                        "FORCE": "false",
                        "URGENT": "false",
                        "EXCEPTION": exc,
                        "DAILY_RUN": "",
                        "STUB_MAIN_SHA": main_sha,
                        "STUB_REFS": refs,
                        "STUB_STATUS": status,
                        "STUB_API": str(api_file),
                        "STUB_ARGS": str(args_file),
                    }
                    result = subprocess.run([BASH, "-e", "-c", script], cwd=ROOT, env=env,
                                            capture_output=True, text=True)
                    if expected_ref is None:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertFalse(args_file.exists())
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        argv = args_file.read_text().splitlines()
                        self.assertEqual(argv[argv.index("--ref") + 1], expected_ref)
                        if label == "unicode_ws":
                            self.assertFalse(api_file.exists())


class AbsentCutoverBranchTests(unittest.TestCase):
    def test_release_yml_fails_closed_without_26_4_branches(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, _, commits = cutover_repo(folder)
            mode = next(s for s in workflow("release.yml")["jobs"]["decide"]["steps"] if s.get("id") == "mode")
            for kind in ("nightly", "dev"):
                out = run_gate(mode["run"], cwd=clone, KIND=kind, DRY_INPUT="false", GITHUB_REF=MAIN, RELEASES_PAUSED="")
                self.assertEqual((out["publish"], out["dry_run"], out["target"]), ("false", "true", "26.4"))
            bin_dir = Path(folder, "bin")
            bin_dir.mkdir()
            (bin_dir / "git").write_text("#!/bin/sh\nprintf '%s\\trefs/heads/nightly/26.3\\n' \"$STUB_SHA\"\n")
            (bin_dir / "git").chmod(0o755)
            called = Path(folder, "gh.called")
            (bin_dir / "gh").write_text("#!/bin/sh\necho called > \"$STUB_CALLED\"\nexit 99\n")
            (bin_dir / "gh").chmod(0o755)
            base_env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "GITHUB_REPOSITORY": REPO,
                        "GITHUB_STEP_SUMMARY": str(Path(folder, "s")), "HEAD_SHA": commits[-1],
                        "STUB_SHA": commits[0], "STUB_CALLED": str(called), "RELEASES_PAUSED": ""}
            nightly_run = workflow("release.yml")["jobs"]["nightly"]["steps"][0]["run"]
            r_nightly = subprocess.run([BASH, "-e", "-c", nightly_run], cwd=clone, capture_output=True, text=True,
                                       env={**base_env, "TARGET": "26.4", "NIGHTLY_BRANCH": "nightly/26.4",
                                            "FORCE": "false", "URGENT": "false", "EXCEPTION": "", "DAILY_RUN": ""})
            self.assertNotEqual(r_nightly.returncode, 0)
            self.assertFalse(called.exists())
            dev_run = workflow("release.yml")["jobs"]["dev"]["steps"][0]["run"]
            r_dev = subprocess.run([BASH, "-e", "-c", dev_run], cwd=clone, capture_output=True, text=True,
                                   env={**base_env, "BRANCH": "main", "DEV_BRANCH": "dev/26.4", "TAG": "dev-26.4",
                                        "DRY_RUN": "false", "PUBLISH": "true"})
            self.assertNotEqual(r_dev.returncode, 0)
            self.assertFalse(called.exists())

    def test_daily_yml_fails_closed_without_26_4_branches(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, _, commits = cutover_repo(folder)
            auth = next(s for s in workflow("daily.yml")["jobs"]["resolve"]["steps"] if s.get("id") == "auth")
            out = run_gate(auth["run"], cwd=clone, DRY_INPUT="false", GITHUB_REF=MAIN, RELEASES_PAUSED="")
            self.assertEqual((out["publish"], out["dry_run"], out["target"]), ("false", "true", "26.4"))
            branch_step = next(s for s in workflow("daily.yml")["jobs"]["nightly-branch"]["steps"] if s.get("id") == "branch")
            r = subprocess.run([BASH, "-e", "-c", branch_step["run"]], cwd=clone, capture_output=True, text=True,
                               env={**os.environ, "NIGHTLY_BRANCH": "nightly/26.4", "TARGET": "26.4", "COMMIT": commits[-1]})
            self.assertNotEqual(r.returncode, 0)
            self.assertIn("nightly/26.4 does not exist on origin", r.stdout + r.stderr)

    def test_sdk_publish_and_prebuilt_game_fail_closed_without_26_4_branches(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, _, _ = cutover_repo(folder)
            auth = next(s for s in workflow("sdk-publish.yml")["jobs"]["authorize"]["steps"] if s.get("id") == "authorize")
            for ref in (MAIN, "refs/heads/dev/26.4", "refs/heads/release/26.4"):
                with self.subTest(ref=ref):
                    out = run_gate(auth["run"], cwd=clone, DRY_INPUT="false", GITHUB_REF=ref, RELEASES_PAUSED="")
                    self.assertEqual((out["publish"], out["dry_run"], out["target"]), ("false", "true", "26.4"))
        prebuilt = workflow("prebuilt-game.yml")["jobs"]
        self.assertEqual(prebuilt["build"]["uses"], "./.github/workflows/prebuilt-game-build.yml")
        self.assertEqual(prebuilt["publish"]["uses"], "./.github/workflows/sdk-publish.yml")

    def test_nightly_build_and_promote_dev_fail_closed_without_26_4_branches(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, _, commits = cutover_repo(folder)
            mode = next(s for s in workflow("nightly-build.yml")["jobs"]["pick"]["steps"] if s.get("id") == "mode")
            for kind, ref in (("nightly", MAIN), ("dev", MAIN), ("stable", "refs/heads/release/26.4")):
                with self.subTest(kind=kind, ref=ref):
                    out = run_gate(mode["run"], cwd=clone, KIND=kind, DRY_INPUT="false", GITHUB_REF=ref, RELEASES_PAUSED="")
                    self.assertEqual((out["publish"], out["dry_run"], out["target"]), ("false", "true", "26.4"))
            with mock.patch.object(train, "ROOT", clone):
                with self.assertRaisesRegex(SystemExit, "nightly/26.4 does not exist on origin"):
                    train.channel_head("nightly")
                with self.assertRaisesRegex(SystemExit, "release/26.4 does not exist"):
                    train.release_head(commits[-1])
            for ref in (MAIN, "refs/heads/dev/26.4"):
                r = subprocess.run(["python3", "tools/release_train.py", "authorize", "--publish-kind", "dev",
                                    "--dry-run", "false", "--require-publish"], cwd=clone, capture_output=True, text=True,
                                   env={**os.environ, "GITHUB_REF": ref, "GITHUB_REPOSITORY": REPO,
                                        "GITHUB_EVENT_NAME": DISPATCH, "RELEASES_PAUSED": ""})
                self.assertNotEqual(r.returncode, 0, ref)

    @needs_runner_shell
    def test_two_version_cutover_rejects_wrong_version_and_partial_branches(self):
        daily_script = next(s for s in workflow("daily.yml")["jobs"]["resolve"]["steps"] if s.get("id") == "auth")["run"]
        sdk_script = next(s for s in workflow("sdk-publish.yml")["jobs"]["authorize"]["steps"] if s.get("id") == "authorize")["run"]
        release_script = next(s for s in workflow("release.yml")["jobs"]["decide"]["steps"] if s.get("id") == "mode")["run"]
        build_script = next(s for s in workflow("nightly-build.yml")["jobs"]["pick"]["steps"] if s.get("id") == "mode")["run"]
        gates = (("daily", daily_script), ("sdk", sdk_script), ("nightly", release_script), ("dev", release_script))
        sign_step = next(s for s in workflow("sdk-publish.yml")["jobs"]["sign"]["steps"]
                         if s.get("name") == "The commit is on its branch")["run"]
        cutover = ("dev/26.4", "nightly/26.4", "release/26.4")
        with tempfile.TemporaryDirectory() as folder:
            clone, git, (v263, v264) = cutover_repo(folder)
            def check(expected, kinds=("daily", "sdk", "nightly", "dev"), ref=MAIN):
                for kind, script in gates:
                    if kind in kinds:
                        out = run_gate(script, cwd=clone, KIND=kind, DRY_INPUT="false", GITHUB_REF=ref, RELEASES_PAUSED="")
                        self.assertEqual((out["publish"], out["dry_run"], out["target"]),
                                         (str(expected).lower(), str(not expected).lower(), "26.4"), (kind, ref))
                        if kind == "sdk":
                            sdk_out = out
                return sdk_out if "sdk" in kinds else None
            # 1) All */26.4 absent -> all fail closed.
            check(False)
            # 2) F55 repro #1: */26.4 pointing at the old 26.3 commit -> still fails closed.
            git("push", "-q", "origin", f"{v263}:refs/heads/nightly/26.4")
            check(False)
            for b in ("dev/26.4", "release/26.4"):
                git("push", "-q", "origin", f"{v263}:refs/heads/{b}")
            check(False)
            sign_env = {**os.environ, "COMMIT": v264, "GITHUB_REF_NAME": "main", "TARGET": "26.4",
                        "CUTOVER_BRANCHES": ",".join(cutover)}
            bad_sign = subprocess.run([BASH, "-e", "-c", sign_step], cwd=clone, env=sign_env, capture_output=True, text=True)
            self.assertNotEqual(bad_sign.returncode, 0)
            self.assertIn("targets Minecraft '26.3', expected '26.4'", bad_sign.stdout + bad_sign.stderr)
            # 3) F55 repro #2: each single */26.4 branch alone at 26.4 -> every workflow fails closed.
            for only in cutover:
                with self.subTest(only=only):
                    for b in cutover:
                        git("push", "-q", "origin", f":refs/heads/{b}" if b != only else f"+{v264}:refs/heads/{b}")
                    only_ref = f"refs/heads/{only}"
                    check(False, ("sdk",), ref=only_ref)
                    check(False, ("daily", "sdk"), ref=MAIN)
                    if only != "dev/26.4":
                        check(False, ("daily",), ref=only_ref)
                    for k, r in (("dev", MAIN), ("dev", "refs/heads/dev/26.4"), ("nightly", MAIN),
                                 ("nightly", "refs/heads/nightly/26.4"), ("stable", "refs/heads/release/26.4")):
                        out = run_gate(build_script, cwd=clone, KIND=k, DRY_INPUT="false", GITHUB_REF=r, RELEASES_PAUSED="")
                        self.assertEqual((out["publish"], out["dry_run"]), ("false", "true"), (only, k, r))
                    for r in (MAIN, "refs/heads/dev/26.4"):
                        pr = subprocess.run(["python3", "tools/release_train.py", "authorize", "--publish-kind", "dev",
                                             "--dry-run", "false", "--require-publish"], cwd=clone, capture_output=True,
                                            text=True, env={**os.environ, "GITHUB_REF": r, "GITHUB_REPOSITORY": REPO,
                                                            "GITHUB_EVENT_NAME": DISPATCH, "RELEASES_PAUSED": ""})
                        self.assertNotEqual(pr.returncode, 0, (only, r))
            # 4) All three */26.4 at 26.4 -> daily/sdk authorize and sdk-publish sign step passes.
            for b in ("dev/26.4", "nightly/26.4"):
                git("push", "-q", "origin", f"{v264}:refs/heads/{b}")
            sdk_out = check(True, ("daily", "sdk"))
            self.assertEqual(set(sdk_out["cutover_branches"].split(",")), set(cutover))
            ok_sign = subprocess.run([BASH, "-e", "-c", sign_step], cwd=clone,
                                     env={**sign_env, "CUTOVER_BRANCHES": sdk_out["cutover_branches"]},
                                     capture_output=True, text=True)
            self.assertEqual(ok_sign.returncode, 0, ok_sign.stdout + ok_sign.stderr)

    def test_ephemeral_sdk_base_uses_versioned_nightly_layout_for_newer_lines(self):
        cases = (
            ("prebuilt-game-build.yml", "build", "A native mod with a C source builds through the mod tool", "sdk-base"),
            ("book-quickstart.yml", "quickstart", "This run's SDK is the Nightly of the SDK folder", "sdk-base"),
        )
        for wf, job, step_name, base in cases:
            with self.subTest(workflow=wf):
                run = next(s["run"] for s in workflow(wf)["jobs"][job]["steps"] if s.get("name") == step_name)
                self.assertIn('if [[ "$game" == "26.3" ]]; then', run)
                self.assertIn(f"{base}/nightly/sdk.json", run)
                self.assertIn(f"{base}/nightly-$game", run)
                self.assertIn("tools/release_file.py write --channel nightly", run)
                self.assertIn("SHA256SUMS.v2.sig", run)
                self.assertIn('sign_dir "nightly-$game" "$build_id"', run)


class StableHeadTests(unittest.TestCase):
    def test_a_real_release_takes_only_the_approved_head_of_an_existing_branch_with_its_daily(self):
        with tempfile.TemporaryDirectory() as folder:
            git, commits = repository(folder)
            with mock.patch.object(train, "ROOT", Path(folder, "clone")), \
                    mock.patch.object(train, "daily_passed", side_effect=lambda sha, **_: "url" if sha == commits[1] else ""):
                for named in ("", "main", commits[1][:9], commits[1].upper()):
                    with self.assertRaisesRegex(SystemExit, "names the full 40-character commit approved"):
                        train.release_head(named)
                with self.assertRaisesRegex(SystemExit, "release/26.3 does not exist"):
                    train.release_head(commits[1])
                with mock.patch("sys.stderr", new_callable=io.StringIO):
                    self.assertEqual(train.release_head(commits[1], dry_run=True), commits[1], "a dry run, before the cut")
                    with self.assertRaisesRegex(SystemExit, "release/26.3 does not exist"):
                        train.release_head("", dry_run=True)
                git("push", "-q", "origin", f"{commits[1]}:refs/heads/release/26.3")
                with mock.patch("sys.stderr", new_callable=io.StringIO):
                    self.assertEqual(train.release_head(commits[1]), commits[1])
                    self.assertEqual(train.release_head("", dry_run=True), commits[1], "a dry run takes the head")
                with self.assertRaisesRegex(SystemExit, "is not the head of release/26.3"):
                    train.release_head(commits[2])
                # A later commit on the branch (a fix, or a Nightly merged in) needs its own passed daily run.
                git("checkout", "-q", "-b", "release", commits[1])
                git("commit", "-q", "--allow-empty", "-m", "fix")
                fix = git("rev-parse", "HEAD")
                git("push", "-q", "origin", "HEAD:refs/heads/release/26.3")
                with self.assertRaisesRegex(SystemExit, "has no completed real daily run that passed every leg"):
                    train.release_head(fix)
                with self.assertRaisesRegex(SystemExit, "is not the head of release/26.3"):
                    train.release_head(commits[1])
                with mock.patch("sys.stderr", new_callable=io.StringIO) as err:
                    self.assertEqual(train.release_head(fix, dry_run=True), fix)
                self.assertIn("::warning::a real release would stop here", err.getvalue())
                with self.assertRaisesRegex(SystemExit, "not a commit of this repository"):
                    train.release_head("f" * 40, dry_run=True)

    def test_break_glass_releases_are_disabled_and_helpers_removed(self):
        sha = "a" * 40
        with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
            train.release_head(sha, daily=False)
        with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
            train.release_head(sha, break_glass=True)
        with mock.patch.dict(os.environ, {"BREAK_GLASS": "1"}):
            with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
                train.release_head(sha)
        for name in ("break_glass_problems", "break_glass_approvals", "BREAK_GLASS_APPROVERS",
                     "BREAK_GLASS_ALWAYS", "BREAK_GLASS_LEGS", "break_glass_legs", "break_glass_runs",
                     "legs_passed", "full_dailies", "newest_full_daily", "changed_since",
                     "judge_graph", "locked_closure", "manifest"):
            with self.subTest(helper=name):
                self.assertFalse(hasattr(train, name))
        with mock.patch("sys.argv", ["release_train.py", "break-glass-approvals"]), \
                mock.patch("sys.stderr", new_callable=io.StringIO):
            with self.assertRaises(SystemExit) as caught:
                train.main()
        self.assertNotEqual(caught.exception.code, 0)


class PickStableTests(unittest.TestCase):
    SHA = "0c02067" + "a" * 33

    def pick(self, folder, blockers=(), tags=None, parent=None, **env):
        out = Path(folder, "out")
        values = {"GITHUB_REPOSITORY": REPO, "GITHUB_OUTPUT": str(out), "GITHUB_REF": RELEASE, "DRY_RUN": "false",
                  "NIGHTLY_BASE": self.SHA, "RELEASE_VERSION": "0.1.0", "RELEASES_PAUSED": "", **env}
        tags = tags or {"nightly": "1" * 40, "v2026.10.23": "2" * 40, "26.4-1.0.0": "3" * 40}
        back = os.getcwd()
        os.chdir(folder)
        try:
            with mock.patch.dict(os.environ, values), mock.patch.object(nightly, "git", return_value=""), \
                    mock.patch.object(nightly.train, "origin_tags", return_value=tags), \
                    mock.patch.object(nightly.train, "release_head", return_value=self.SHA) as head, \
                    mock.patch.object(nightly.train, "open_blockers", return_value=list(blockers)), \
                    mock.patch.object(nightly.train, "known_issues", return_value=[]), \
                    mock.patch.object(nightly, "sdk_ready", return_value=True), \
                    mock.patch.object(nightly, "stable_parent", return_value=parent):
                nightly.pick_stable()
            head.assert_called_once_with(values["NIGHTLY_BASE"], values["DRY_RUN"] == "true", daily=True)
            return dict(line.split("=", 1) for line in out.read_text().splitlines()), Path("nightly-notes.md").read_text()
        finally:
            os.chdir(back)

    def test_the_first_stable_release_is_its_target_and_0_1_0(self):
        with tempfile.TemporaryDirectory() as folder:
            outputs, notes = self.pick(folder)
        self.assertEqual((outputs["tag"], outputs["version"], outputs["nightly"]), ("26.3-0.1.0", "26.3-0.1.0", ""))
        self.assertEqual(outputs["sdk"], "true")
        self.assertIn("The first stable release for Minecraft 26.3", notes)

    def test_a_real_release_names_its_version_and_the_first_is_0_1_0(self):
        with tempfile.TemporaryDirectory() as folder:
            with mock.patch.object(nightly, "stop", side_effect=SystemExit("stopped")) as stop:
                with self.assertRaises(SystemExit):
                    self.pick(folder, RELEASE_VERSION="")
            self.assertIn("names its version", stop.call_args.args[2])
            with self.assertRaisesRegex(SystemExit, "the first stable release on 26.3 is 26.3-0.1.0"):
                self.pick(folder, RELEASE_VERSION="0.2.0")
            outputs, _ = self.pick(folder, RELEASE_VERSION="", DRY_RUN="true")
            self.assertEqual(outputs["tag"], "26.3-0.1.0", "a dry run defaults to the next")
            # A retry after the tag was made at the approved commit; a tag elsewhere is not newer.
            outputs, _ = self.pick(folder, tags={"26.3-0.1.0": self.SHA})
            self.assertEqual(outputs["tag"], "26.3-0.1.0")
            with self.assertRaisesRegex(SystemExit, "is not newer than 26.3-0.1.0"):
                self.pick(folder, tags={"26.3-0.1.0": "9" * 40})

    def test_a_version_that_skips_a_step_stops_at_the_pick(self):
        parent = nightly.train.Release("26.3-0.1.0", "9" * 40, nightly.train.github_time("2026-11-01T00:00:00Z"))
        with tempfile.TemporaryDirectory() as folder:
            tags = {"26.3-0.1.0": parent.sha}
            with mock.patch.object(nightly, "stop", side_effect=SystemExit("stopped")) as stop:
                with self.assertRaises(SystemExit):
                    self.pick(folder, tags=tags, parent=parent, RELEASE_VERSION="0.2.1")
            self.assertIn("26.3-0.2.1 does not follow 26.3-0.1.0", stop.call_args.args[2])
            outputs, _ = self.pick(folder, tags=tags, parent=parent, RELEASE_VERSION="0.2.0")
            self.assertEqual((outputs["tag"], outputs["parent_tag"], outputs["parent_sha"]),
                             ("26.3-0.2.0", "26.3-0.1.0", parent.sha))

    def test_a_pause_or_a_release_blocker_holds_a_real_release_and_a_dry_run_says_so(self):
        for held in ({"RELEASES_PAUSED": "1"}, {"blockers": [3715]}):
            with self.subTest(held=held), tempfile.TemporaryDirectory() as folder:
                with mock.patch.object(nightly, "stop", side_effect=SystemExit("stopped")) as stop:
                    with self.assertRaises(SystemExit):
                        self.pick(folder, **held)
                self.assertIn("held by", stop.call_args.args[2])
                outputs, _ = self.pick(folder, DRY_RUN="true", **held)
                self.assertEqual(outputs["tag"], "26.3-0.1.0")

    def test_a_real_stable_release_runs_only_on_the_release_branch(self):
        with tempfile.TemporaryDirectory() as folder:
            for ref in (MAIN, NIGHTLY, "refs/heads/topic", "refs/heads/Release/26.3"):
                with self.assertRaisesRegex(SystemExit, "a real stable runs only on release/26.3"):
                    self.pick(folder, GITHUB_REF=ref)
            outputs, _ = self.pick(folder, GITHUB_REF="refs/heads/topic", DRY_RUN="true")
            self.assertEqual(outputs["tag"], "26.3-0.1.0")


class ReserveStableTagTests(unittest.TestCase):
    SHA = "0c02067" + "a" * 33

    def reserve(self, tags, created=0, after="", head=None, ref=RELEASE, tag="26.3-0.1.0", parent=None, picked=None):
        calls = []
        found = picked or ((parent.tag, parent.sha) if parent else ("", ""))

        def run(command, **kwargs):
            calls.append(command)
            return subprocess.CompletedProcess(command, created, "", "Reference already exists" if created else "")
        with mock.patch.dict(os.environ, {"GITHUB_REF": ref, "GITHUB_REPOSITORY": REPO, "PARENT_TAG": found[0],
                                          "PARENT_SHA": found[1]}), \
                mock.patch.object(nightly, "stable_parent", return_value=parent) as resolved, \
                mock.patch.object(nightly.train, "origin_tags", return_value=tags), \
                mock.patch.object(nightly.train, "release_head", return_value=head or self.SHA) as release_head, \
                mock.patch.object(nightly.train, "origin_commit", return_value=after), \
                mock.patch.object(nightly.subprocess, "run", side_effect=run), \
                mock.patch("sys.stdout", new_callable=io.StringIO):
            nightly.reserve_stable_tag(self.SHA, tag)
        release_head.assert_called_once_with(self.SHA, daily=True)
        resolved.assert_called_once_with(tag, verify=True, target="26.3")
        return calls

    def test_the_tag_is_created_at_the_approved_commit_in_one_write(self):
        calls = self.reserve({"nightly": "1" * 40})
        self.assertEqual(calls, [["gh", "api", f"repos/{REPO}/git/refs", "-f", "ref=refs/tags/26.3-0.1.0", "-f",
                                  f"sha={self.SHA}"]])

    def test_an_earlier_attempts_tag_is_kept_and_any_other_refused(self):
        self.assertEqual(self.reserve({"26.3-0.1.0": self.SHA}), [], "a publish-only retry")
        with self.assertRaisesRegex(SystemExit, "already names " + "9" * 40):
            self.reserve({"26.3-0.1.0": "9" * 40})
        # Made by someone else between the lookup and the write: only the same commit is acceptable.
        self.reserve({}, created=1, after=self.SHA)
        with self.assertRaisesRegex(SystemExit, "could not create 26.3-0.1.0"):
            self.reserve({}, created=1, after="9" * 40)

    def test_the_head_ref_and_version_are_checked_again(self):
        with self.assertRaisesRegex(SystemExit, "no longer the approved release head"):
            self.reserve({}, head="9" * 40)
        with self.assertRaisesRegex(SystemExit, "a real stable runs only on release/26.3"):
            self.reserve({}, ref="refs/heads/Release/26.3")
        with self.assertRaisesRegex(SystemExit, "26.3-0.1.1 is not newer than 26.3-0.2.0"):
            self.reserve({"26.3-0.2.0": "9" * 40}, tag="26.3-0.1.1",
                         parent=nightly.train.Release("26.3-0.2.0", "9" * 40,
                                                                      nightly.train.github_time("2026-11-01T00:00:00Z")))
        with self.assertRaisesRegex(SystemExit, "the first stable release on 26.3 is 26.3-0.1.0"):
            self.reserve({}, tag="26.3-0.2.0")
        # The parent the pick judged it against, and no other.
        with self.assertRaisesRegex(SystemExit, "the parent release changed since the pick"):
            self.reserve({}, picked=("26.3-0.1.0", "9" * 40))
        for bad in ("26.4-0.1.0", "v26.3-0.1.0", "26.3-0.1"):
            with self.assertRaisesRegex(SystemExit, "is not a stable tag on 26.3"):
                self.reserve({}, tag=bad)

    def test_the_publish_step_reserves_the_tag_then_publishes_on_it(self):
        steps = workflow("nightly-build.yml")["jobs"]["publish"]["steps"]
        run = next(step["run"] for step in steps if step.get("name") == "Publish as the stable release <target>-<semver>")
        self.assertLess(run.index("require-sdk"), run.index('reserve-stable-tag "$SHA" "$TAG"'))
        self.assertLess(run.index('reserve-stable-tag "$SHA" "$TAG"'), run.index('gh release create "$TAG" --verify-tag'))
        self.assertNotIn("--target", run)
        self.assertNotIn("--prerelease", run)


if __name__ == "__main__":
    unittest.main()
