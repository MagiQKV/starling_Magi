import base64
import contextlib
import datetime as dt
import hashlib
import io
import json
import os
import shutil
import string
import subprocess
import tempfile
import unittest
from unittest import mock
from pathlib import Path

from tests.git_fixture import git_in, isolated_git_env
from tools.ci import nightly
from tools.ci import nightly_set as ns
from tools.ci import vendored_yaml

yaml = vendored_yaml.load()

NOW = "2026-10-28T12:00:00+00:00"
PATTERNS = ns.guarded_patterns((Path(__file__).resolve().parents[1] / ".github/CODEOWNERS").read_text())


def pr(n, head="h", state="open", files=("crates/sunrise-world/src/lib.rs",), base="main"):
    return ns.PullRequest(n, state, f"{head}{n}", f"Fix {n}", f"dev{n}", base, list(files))


def lookup(*prs):
    known = {p.number: p for p in prs}
    return lambda n: known.get(n)


def run(state, text, login="kacpherek", *prs):
    return ns.apply(state, ns.parse(text), ns.Actor(login, 101 if login == "kacpherek" else 9999), NOW,
                    lookup(*prs), PATTERNS)

T = dt.datetime(2026, 10, 28, 12, 0, tzinfo=dt.timezone.utc)


def merged_pr(n, title, labels, issues=(), paths=("crates/sunrise-world/src/lib.rs",)):
    return {"number": n, "title": title, "labels": labels, "issues": list(issues), "author": f"dev{n}",
            "paths": list(paths)}


def notes(chosen=None, picked=(), left_out=(), merged=(), issues=()):
    chosen = chosen or nightly.Ref("main", "b" * 40, T)
    return nightly.notes("2026-10-28", chosen, nightly.Ref("main", "m" * 40, T), list(picked), list(left_out),
                         list(merged), list(issues))


class NightlyTests(unittest.TestCase):
    def test_release_keys_and_publishers_stay_on_github_hosted_runners(self):
        import re
        from tests.test_ci_concurrency import ROOT

        workflows = ROOT / ".github/workflows"
        for path in sorted(workflows.iterdir()):
            if path.suffix not in (".yml", ".yaml"):
                continue
            workflow = yaml.load(path.read_text(), Loader=yaml.BaseLoader)
            for name, job in workflow.get("jobs", {}).items():
                environment = job.get("environment", "")
                if isinstance(environment, dict):
                    environment = environment.get("name", "")
                permissions = job.get("permissions", workflow.get("permissions", {}))
                writes_contents = permissions == "write-all" or (
                    isinstance(permissions, dict) and permissions.get("contents") == "write")
                definition = json.dumps(job)
                publisher = writes_contents and (
                    re.search(r"publish|release", name + " " + job.get("name", ""), re.I)
                    or "gh release " in definition)
                sensitive = (re.search(r"\brelease\b", environment)
                             or "RELEASE_SIGNING_KEY" in definition or publisher)
                if not sensitive:
                    continue
                with self.subTest(workflow=path.name, job=name):
                    if "uses" in job:
                        # Reusable calls have no runner. Their local concrete jobs are checked by this same scan.
                        self.assertTrue(job["uses"].startswith("./.github/workflows/"),
                                        "release publishing must use a local, inspectable workflow")
                        self.assertTrue((ROOT / job["uses"]).is_file())
                        continue
                    self.assertEqual(job.get("runs-on"), "ubuntu-latest",
                                     "release environments, signing keys and publishers must stay on GitHub")

    def test_only_old_dated_nightlies_are_pruned(self):
        tags = [{"tagName": "nightly", "isPrerelease": True},
                {"tagName": "nightly-2026-10-20", "isPrerelease": True},
                {"tagName": "nightly-2026-10-21", "isPrerelease": True},
                {"tagName": "nightly-2026-10-19", "isPrerelease": False},
                {"tagName": "v0.2.80", "isPrerelease": False},
                {"tagName": "nightly-2026-10-15-extra", "isPrerelease": True}]
        self.assertEqual(nightly.stale(tags, dt.date(2026, 10, 28), 7), ["nightly-2026-10-20"])

    def test_notes_list_what_reached_main_as_a_release_did(self):
        merged = [merged_pr(1, "Fix pistons", ["feature"], issues=[7]), merged_pr(2, "Water flows", []),
                  merged_pr(3, "CI only", ["skip-release"]), merged_pr(4, "Docs", [], paths=[])]
        text = notes(merged=merged, issues=["- Known thing"])
        self.assertIn("Nightly 2026-10-28 · bbbbbbb: main (mmmmmmm), built from `main`", text)
        self.assertIn("### New\n- Fix pistons (#1, fixes #7)", text)
        self.assertIn("### Fixed\n- Water flows (#2)", text)
        self.assertNotIn("CI only", text)
        self.assertNotIn("Docs", text)
        self.assertIn("### Known issues\n- Known thing", text)
        self.assertIn("Thanks to @dev1, @dev2.", text)
        self.assertNotIn("### Not merged yet", text)
        self.assertIn("Nothing new for players on main", notes())

    def test_notes_open_with_the_way_to_the_launcher(self):
        # A raw HTML line that launchers skip, as on a game release.
        with mock.patch.object(nightly.train, "REPO", "horizon-rust/horizon"):
            self.assertTrue(notes().startswith(nightly.train.PLAYERS + "\n\nNightly 2026-10-28 · bbbbbbb: "))
            self.assertIn(nightly.PLAYERS, notes())

    def test_fork_notes_use_loaded_intro_and_keep_build_details(self):
        with mock.patch.object(nightly.train, "REPO", "sunrise-org/sunrise"):
            # An older selected checkout may not contain the template. It must already be loaded.
            with mock.patch.object(Path, "read_text", side_effect=AssertionError("late template read")):
                text = notes(merged=[merged_pr(9, "Fix fork install", [])], issues=["- Known issue"])
        self.assertTrue(text.startswith(nightly.SUNRISE_PLAYERS + "\n\n"))
        self.assertNotIn(nightly.PLAYERS, text)
        self.assertIn("Nightly 2026-10-28 · bbbbbbb: main (mmmmmmm)", text)
        self.assertIn("nightly-source/2026-10-28-bbbbbbb", text)
        self.assertIn("### Fixed\n- Fix fork install (#9)", text)
        self.assertIn("### Known issues\n- Known issue", text)
        self.assertTrue(text.endswith(nightly.train.DISCLAIMER + "\n"))

    def test_other_repositories_keep_the_upstream_intro(self):
        with mock.patch.object(nightly.train, "REPO", "another/sunrise"):
            self.assertTrue(notes().startswith(nightly.train.PLAYERS + "\n\n"))
            self.assertIn(nightly.PLAYERS, notes())

    def test_notes_name_the_commit_and_its_permanent_source_tag(self):
        sha = "0c0206714abc" + "0" * 28
        text = notes(chosen=nightly.Ref("main", sha, None))
        self.assertIn(f"Source: commit {sha}, kept for good as the tag `nightly-source/2026-10-28-0c02067`", text)

    def test_the_source_tag_outlives_every_prune(self):
        tag = nightly.source_tag("2026-10-20", "a" * 40)
        self.assertEqual(nightly.stale([{"tagName": tag, "isPrerelease": True}], dt.date(2026, 11, 28), 7), [])
        self.assertIsNone(nightly.DATED.match(tag))



class ScheduledTests(unittest.TestCase):
    def test_the_scheduled_nightly_drops_merged_closed_and_refused_ones(self):
        state = run({}, "/nightly 1 2 3 4", "kacpherek", pr(1), pr(2), pr(3), pr(4)).state
        get = lookup(pr(1, head="new"), pr(2, state="merged"), pr(3, state="closed"),
                     pr(4, files=[".github/workflows/x.yml"]))
        kept, left_out = nightly.refresh(state["prs"], get, PATTERNS)
        self.assertEqual([(e["number"], e["head"]) for e in kept], [(1, "h1")])
        self.assertEqual(len(left_out), 3)
        self.assertIn("merged", left_out[0])

    def test_the_scheduled_nightly_builds_the_head_that_was_picked(self):
        state = run({}, "/nightly 1", "kacpherek", pr(1)).state
        kept, left_out = nightly.refresh(state["prs"], lookup(pr(1, head="new")), PATTERNS)
        self.assertEqual([(e["number"], e["head"]) for e in kept], [(1, "h1")])
        self.assertEqual(left_out, [])

    def test_an_unreviewed_pull_request_stays_in_the_scheduled_set(self):
        # No review is looked at: a pull request nobody reviewed is kept as long as nothing else refuses it.
        state = run({}, "/nightly 1", "kacpherek", pr(1)).state
        kept, left_out = nightly.refresh(state["prs"], lookup(pr(1)), PATTERNS)
        self.assertEqual([e["number"] for e in kept], [1])
        self.assertEqual(left_out, [])

    def test_notes_list_each_pull_request_and_who_picked_it(self):
        prs = run({}, "/nightly 1 2", "kacpherek", pr(1), pr(2)).state["prs"]
        text = notes(chosen=nightly.Ref("nightly/build-2026-10-28-1", "b" * 40, None), picked=prs,
                     left_out=["#3 Fix 3: closed, left out"])
        self.assertIn("main (mmmmmmm) with 2 pull requests merged in", text)
        self.assertIn("### Not merged yet (2)\n- Fix 1 (#1) by dev1, at h1, picked by kacpherek", text)
        self.assertIn("### Left out (1)", text)

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"


WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"
# Starling's repository drops Sunrise's nightly and release workflows (it builds its own APK).
SUNRISE_RELEASES = unittest.skipUnless(
    (WORKFLOWS / "nightly-build.yml").exists(), "Sunrise's nightly workflows are not in this repository"
)
class MuslAttachmentTests(unittest.TestCase):
    def setUp(self):
        from tests.test_ci_concurrency import yaml

        self.jobs = yaml.safe_load((WORKFLOWS / "nightly-build.yml").read_text())["jobs"]
        self.game = yaml.safe_load((WORKFLOWS / "game-build.yml").read_text())["jobs"]
        self.attach = self.jobs["musl-attach"]

    def test_musl_is_not_a_transitive_dependency_of_sign_or_publish(self):
        pending = ["sign", "publish"]
        seen = set()
        while pending:
            name = pending.pop()
            if name not in seen:
                seen.add(name)
                needs = self.jobs[name].get("needs", [])
                pending.extend([needs] if isinstance(needs, str) else needs)
        self.assertEqual(seen, {"pick", "break-glass-umceko", "break-glass-aria", "break-glass", "exporters", "build",
                                "complete", "sign", "publish"})
        self.assertEqual(self.jobs["build"]["needs"], ["pick", "exporters"])
        self.assertEqual(self.jobs["musl-build"]["needs"], ["pick", "exporters"])
        for call, part in (("exporters", "exporters"), ("build", "game"), ("musl-build", "musl")):
            self.assertEqual(self.jobs[call]["uses"], "./.github/workflows/game-build.yml")
            self.assertEqual(self.jobs[call]["with"]["part"], part)
            self.assertEqual(self.game[part if part != "game" else "build"]["if"], f"inputs.part == '{part}'")
        self.assertTrue(all(not row.get("musl") for row in self.game["build"]["strategy"]["matrix"]["include"]))
        self.assertEqual([row["name"] for row in self.game["musl"]["strategy"]["matrix"]["include"]], ["linux-musl"])

    def test_the_release_environment_attaches_only_after_successful_publication(self):
        self.assertEqual(set(self.attach["needs"]), {"pick", "publish", "musl-build"})
        self.assertIn("needs.publish.result == 'success'", self.attach["if"])
        self.assertEqual(self.attach["environment"], self.jobs["sign"]["environment"])
        self.assertIn("'release'", self.attach["environment"])
        self.assertEqual(self.attach["env"]["TAG"], "${{ needs.pick.outputs.tag }}")
        self.assertEqual(self.attach["steps"][1]["with"], {"name": "musl-archive", "path": "musl"})

    @unittest.skipUnless(os.name == "posix" and shutil.which("openssl") and shutil.which("sha256sum"),
                         "the hosted signing steps use Bash, OpenSSL and sha256sum")
    def test_musl_signs_and_uploads_only_its_own_checksums_and_archive(self):
        sign, verify, upload = (step["run"] for step in self.attach["steps"][2:])
        script_root = WORKFLOWS.parents[1]
        archive = "sunrise-linux-musl-x86_64.tar.gz"
        for kind, tag in (("nightly", "nightly"), ("dev", "dev-2026-11-04-0123456")):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory() as folder:
                root = Path(folder)
                (root / "musl").mkdir()
                (root / "musl" / archive).write_bytes(b"musl archive")
                (root / "tools").symlink_to(script_root / "tools", target_is_directory=True)
                env = dict(os.environ, KIND=kind, SIGN_FOR=kind, ALSO_FOR=f"{kind}-2026-11-04-0123456", TAG=tag, ARCHIVE=archive,
                           DRY_RUN="true", EPHEMERAL="yes", GITHUB_REPOSITORY="sunrise-org/sunrise",
                           SHA="0123456789abcdef", RELEASE_ID="123")

                def shell(script, **overrides):
                    return subprocess.run(["bash", "-e", "-o", "pipefail", "-c", script], cwd=root,
                                          env=dict(env, **overrides), text=True, capture_output=True)

                result = shell(sign)
                self.assertEqual(result.returncode, 0, result.stderr)
                # Both signatures checked for real, with OpenSSL and the run's throwaway key, no code of the checkout.
                result = shell(verify)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stderr.splitlines(), [f"{kind}: 1 files match SHA256SUMS",
                                                              f"{env['ALSO_FOR']}: 1 files match SHA256SUMS"])
                self.assertNotIn("cargo", verify)
                self.assertTrue((root / "musl/SHA256SUMS-musl.sig").stat().st_size)
                self.assertTrue((root / "musl/SHA256SUMS-musl.v2.sig").stat().st_size)
                self.assertFalse((root / "musl/SHA256SUMS").exists())
                # The attachment itself (nightly.attach) is tested below; here, what the step hands it.
                stub = 'python3() { printf "%s\\n" "$@" >> uploaded; }\n'
                dry = shell(stub + upload)
                self.assertEqual(dry.returncode, 0, dry.stderr)
                self.assertIn(f"Would append to {tag}", dry.stdout)
                unknown = shell(stub + upload, DRY_RUN="false", RELEASE_ID="")
                self.assertNotEqual(unknown.returncode, 0, unknown.stdout)
                self.assertFalse((root / "uploaded").exists())
                result = shell(stub + upload, DRY_RUN="false")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual((root / "uploaded").read_text().splitlines(), [
                    "tools/ci/nightly.py", "attach", "123", tag, env["SHA"], "musl/SHA256SUMS-musl",
                    "musl/SHA256SUMS-musl.sig", "musl/SHA256SUMS-musl.v2.sig", f"musl/{archive}",
                ])

    def test_musl_failures_file_one_bug_per_step_without_release_writes(self):
        job = self.jobs["musl-failure"]
        self.assertEqual(job["permissions"], {"contents": "read", "issues": "write"})
        for name in ("musl-build", "musl-attach"):
            self.assertIn(name, job["needs"])
            for result in ("failure", "cancelled"):
                self.assertIn(f"needs.{name}.result == '{result}'", job["if"])
        env = dict(DRY_RUN="false", GITHUB_REF="refs/heads/main", GITHUB_SERVER_URL="https://github.com",
                   GITHUB_REPOSITORY="sunrise-org/sunrise", GITHUB_RUN_ID="12345", GITHUB_RUN_ATTEMPT="2")
        with mock.patch.dict(os.environ, env, clear=True), mock.patch.object(nightly.train, "gh_json") as query, \
                mock.patch.object(nightly, "gh") as gh:
            query.return_value = [[]]
            for step in ("build", "sign", "attach"):
                nightly.report_musl_failure("nightly", step)
            self.assertEqual(gh.call_count, 3)
            for step, call in zip(("build", "sign", "attach"), gh.call_args_list):
                *args, body = call.args
                self.assertEqual(args, ["issue", "create", "--repo", "sunrise-org/sunrise", "--label", "bug",
                                        "--title", f"Nightly: musl {step} failed", "--body"])
                self.assertTrue(body.startswith("> 🤖 Filed by Aria's agent swarm, Dyna, not by Aria.\n\n"))
                self.assertIn(f"`{step}` step failed", body)
                self.assertIn("/actions/runs/12345/attempts/2", body)
            query.return_value = [[], [{"title": "Nightly: musl build failed"}]]
            nightly.report_musl_failure("nightly", "build")
            self.assertEqual(gh.call_count, 3)
            query.reset_mock()
            with mock.patch.dict(os.environ, DRY_RUN="true"):
                nightly.report_musl_failure("nightly", "attach")
            query.assert_not_called()
            self.assertEqual(gh.call_count, 3)


class FakeRelease:
    """Release 7 of the GitHub API, as `gh api` and the upload address see it."""

    def __init__(self, tag="nightly", commit="c" * 40, assets=()):
        self.tag, self.commit, self.assets, self.calls, self.fail_after = tag, commit, list(assets), [], None

    def gh(self, *args, check=True):
        self.calls.append(args)
        if args[:2] == ("api", "repos/o/r/releases/7") or args[:2] == ("api", "repos/o/r/releases/tags/nightly"):
            return json.dumps({"id": 7, "tag_name": self.tag, "assets": self.assets,
                               "upload_url": "https://uploads.github.com/repos/o/r/releases/7/assets{?name,label}"})
        if args[1].startswith("repos/o/r/git/ref/tags/"):
            return self.commit
        if args[:3] == ("api", "--method", "DELETE"):
            self.assets = [a for a in self.assets if f"/assets/{a['id']}" not in args[3]]
            return ""
        raise AssertionError(args)

    def upload(self, url, path):
        self.upload_url = url
        if self.fail_after is not None and len(self.uploads()) >= self.fail_after:
            raise OSError("connection reset")
        self.calls.append(("upload", path.name))
        asset = {"id": 100 + len(self.assets), "name": path.name, "state": "uploaded", "size": path.stat().st_size,
                 "digest": "sha256:" + nightly.file_sha256(path)}
        self.assets.append(asset)
        return asset

    def uploads(self):
        return [call[1] for call in self.calls if call[0] == "upload"]


class AttachTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.files = []
        for name in ("SHA256SUMS-musl", "SHA256SUMS-musl.sig", "sunrise-linux-musl-x86_64.tar.gz"):
            (Path(folder.name) / name).write_bytes(name.encode())
            self.files.append(Path(folder.name) / name)
        env = mock.patch.dict(os.environ, GITHUB_REPOSITORY="o/r", GH_TOKEN="t")
        env.start()
        self.addCleanup(env.stop)

    def attach(self, release):
        with mock.patch.object(nightly, "gh", release.gh), mock.patch.object(nightly, "upload_asset", release.upload):
            nightly.attach("7", "nightly", "c" * 40, self.files)

    def asset(self, path, data=None, state="uploaded"):
        data = path.read_bytes() if data is None else data
        return {"id": 50, "name": path.name, "state": state, "size": len(data),
                "digest": "sha256:" + nightly.hashlib.sha256(data).hexdigest()}

    def test_uploads_in_order_to_the_release_by_id(self):
        release = FakeRelease()
        self.attach(release)
        self.assertEqual(release.uploads(), [path.name for path in self.files])
        self.assertEqual(release.upload_url, "https://uploads.github.com/repos/o/r/releases/7/assets")

    def test_a_release_whose_tag_moved_gets_nothing(self):
        for release in (FakeRelease(commit="d" * 40), FakeRelease(tag="nightly-2026-11-19")):
            with self.subTest(tag=release.tag), self.assertRaises(SystemExit):
                self.attach(release)
            self.assertEqual(release.uploads(), [])

    def test_a_rerun_after_a_failed_upload_resumes_with_the_rest(self):
        release = FakeRelease()
        release.fail_after = 1
        with self.assertRaises(OSError):
            self.attach(release)
        self.assertEqual(release.uploads(), ["SHA256SUMS-musl"])
        release.fail_after = None
        self.attach(release)
        self.assertEqual(release.uploads(), [path.name for path in self.files])

    def test_a_file_already_there_with_other_bytes_stops_it_and_stays(self):
        conflicting = self.asset(self.files[1], b"other")
        release = FakeRelease(assets=[self.asset(self.files[0]), conflicting])
        with self.assertRaises(SystemExit) as stopped:
            self.attach(release)
        self.assertIn("SHA256SUMS-musl.sig is already on release 7 with other bytes", str(stopped.exception))
        self.assertEqual(release.uploads(), [])
        self.assertIn(conflicting, release.assets)
        self.assertFalse([call for call in release.calls if "DELETE" in call])

    def test_only_an_empty_starter_placeholder_is_replaced(self):
        release = FakeRelease(assets=[self.asset(self.files[0], b"", state="starter")])
        self.attach(release)
        self.assertIn(("api", "--method", "DELETE", "repos/o/r/releases/assets/50"), release.calls)
        self.assertEqual(release.uploads(), [path.name for path in self.files])
        for data, state in ((b"part", "starter"), (b"", "open")):
            with self.subTest(state=state, size=len(data)):
                kept = self.asset(self.files[0], data, state=state)
                release = FakeRelease(assets=[kept])
                with self.assertRaises(SystemExit):
                    self.attach(release)
                self.assertEqual(release.uploads(), [])
                self.assertEqual(release.assets, [kept])

    def test_an_asset_without_a_digest_is_compared_by_its_bytes(self):
        same = dict(self.asset(self.files[0]), digest=None)
        release = FakeRelease(assets=[same])
        with mock.patch.object(nightly, "download_asset", return_value=self.files[0].read_bytes()) as download:
            self.attach(release)
        download.assert_called_with("o/r", 50)
        self.assertEqual(release.uploads(), [path.name for path in self.files[1:]])

    def test_the_identity_is_the_release_holding_this_runs_sums(self):
        sums = self.files[0].with_name("SHA256SUMS")
        sums.write_bytes(b"sums")
        for data, found in ((b"sums", True), (b"older sums", False)):
            release = FakeRelease(assets=[self.asset(sums, data)])
            with self.subTest(found=found), mock.patch.object(nightly, "gh", release.gh), \
                    mock.patch.object(nightly, "output") as output:
                if found:
                    nightly.release_identity("nightly", "c" * 40, sums)
                    output.assert_called_once_with(id="7")
                else:
                    self.assertRaises(SystemExit, nightly.release_identity, "nightly", "c" * 40, sums)
                    output.assert_not_called()


@SUNRISE_RELEASES
class FirstNightlyTests(unittest.TestCase):
    def test_fetch_succeeds_with_or_without_an_existing_nightly_tag(self):
        class ReachedGreenBase(Exception):
            pass

        for existing in (False, True):
            with self.subTest(existing=existing):
                calls = []
                def git(*args):
                    calls.append(args)
                    if args[0] == "ls-remote":
                        return "abc\\trefs/tags/nightly" if existing else ""
                    return ""
                with mock.patch.object(nightly, "git", side_effect=git), mock.patch.object(nightly, "green_base", side_effect=ReachedGreenBase), \
                        mock.patch.dict(os.environ, {"GITHUB_REF": "refs/heads/main", "DRY_RUN": "false"}):
                    with self.assertRaises(ReachedGreenBase):
                        nightly.pick(False)
                fetched = next(args for args in calls if args[0] == "fetch")
                self.assertIn("+refs/heads/main:refs/remotes/origin/main", fetched)
                self.assertEqual("+refs/tags/nightly:refs/tags/nightly" in fetched, existing)


@SUNRISE_RELEASES
class UntrustedBuildTests(unittest.TestCase):
    """A nightly can hold pull requests nobody reviewed: nothing its build leaves may reach a release (game-build.yml)."""

    def setUp(self):
        self.game = (WORKFLOWS / "game-build.yml").read_text()
        self.exporters = (WORKFLOWS / "exporters.yml").read_text()

    def test_no_nightly_build_is_trusted(self):
        # The train only starts `nightly build` (Nightly only since 2026-10-28); it builds nothing itself.
        release = (WORKFLOWS / "release.yml").read_text()
        self.assertNotIn("/game-build.yml", release)
        self.assertIn("gh workflow run nightly-build.yml", release)
        nightly_build = (WORKFLOWS / "nightly-build.yml").read_text()
        self.assertIn("trusted: false", nightly_build)
        self.assertNotIn("trusted: true", nightly_build)
        self.assertIn("default: false", self.game.split("trusted:", 1)[1].split("developer_id:", 1)[0])

    def test_an_untrusted_build_neither_shares_nor_saves_the_release_cache(self):
        self.assertIn("shared-key: ${{ inputs.trusted && 'release' || 'nightly' }}-${{ matrix.name }}", self.game)
        self.assertIn("save-if: ${{ inputs.trusted }}", self.game)
        self.assertEqual(self.game.count("Swatinem/rust-cache"), 1)

    def test_no_build_job_names_a_self_hosted_mac(self):
        # Sunrise has no Mac runner of its own: the Macs build on Blacksmith's (or GitHub's) machines, and exporters
        # run on Dyna's runner for an untrusted build only, never sharing a trusted build with pull requests' jobs.
        self.assertNotIn("MAC_RUNNER", self.game)
        self.assertNotIn('"macOS"', self.game)
        self.assertNotIn('"macOS"', self.exporters)
        exporters = next(line for line in self.exporters.splitlines() if "runs-on:" in line and "NIGHTLY_EXPORTERS_RUNNER" in line)
        self.assertIn("!inputs.trusted && vars.NIGHTLY_EXPORTERS_RUNNER", exporters)

    def test_a_trusted_build_never_reads_the_shared_sccache(self):
        both = self.game + self.exporters
        calls = both.count("bash tools/ci/runner-env.sh")
        self.assertEqual(both.count("SUNRISE_NO_SCCACHE: ${{ inputs.trusted && '1' || '' }}"), calls)
        env = (Path(__file__).resolve().parents[1] / "tools/ci/runner-env.sh").read_text()
        self.assertEqual(env.count('-z "${SUNRISE_NO_SCCACHE:-}"'), 2)


class PruneBuildsTests(unittest.TestCase):
    TODAY = dt.date(2026, 11, 10)

    def test_only_old_unpublished_builds_go(self):
        branches = {
            "nightly/build-2026-10-27-1": "a",   # old: goes
            "nightly/build-2026-10-27-2": "pub",  # old, but a published nightly-<date> points to it: stays
            "nightly/build-2026-11-02-1": "c",   # old enough by one day: goes
            "nightly/build-2026-11-03-1": "d",   # exactly 7 days: stays
            "nightly/build-2026-11-09-3": "e",   # recent: stays
        }
        self.assertEqual(nightly.stale_builds(branches, {"pub"}, self.TODAY, 7),
                         ["nightly/build-2026-10-27-1", "nightly/build-2026-11-02-1"])

    def test_the_newest_build_always_stays(self):
        branches = {"nightly/build-2026-10-01-1": "a", "nightly/build-2026-10-01-2": "b"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), ["nightly/build-2026-10-01-1"])
        self.assertEqual(nightly.stale_builds({"nightly/build-2026-10-01-1": "a"}, set(), self.TODAY, 7), [])
        # the newest by number, not by text: -10 is newer than -9
        branches = {"nightly/build-2026-10-01-9": "a", "nightly/build-2026-10-01-10": "b"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), ["nightly/build-2026-10-01-9"])

    def test_nothing_else_is_touched(self):
        branches = {"nightly-state": "s", "nightly/build-x": "x", "main": "m", "nightly/build-2026-10-01-1-fix": "f",
                    "feature/nightly/build-2026-10-01-1": "g", "nightly/build-2026-10-02-1": "n"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), [])

    @SUNRISE_RELEASES
    def test_the_source_is_archived_from_git_signed_attached_and_tagged(self):
        build = (WORKFLOWS / "nightly-build.yml").read_text()
        pick = build.split("\n  build:", 1)[0]
        self.assertIn('git archive --format=tar.gz --prefix="sunrise-${SHA:0:7}/" -o sunrise-source.tar.gz "$SHA"',
                      pick)
        sign = build.split("\n  sign:", 1)[1].split("\n  publish:", 1)[0]
        self.assertIn("dist/sunrise-source.tar.gz", sign.split('sign_release.sh "$SIGN_FOR"', 1)[1])
        publish = build.split("\n  publish:", 1)[1].split("\n  answer:", 1)[0]
        self.assertIn('"dist/sunrise-source.tar.gz#Source of this Nightly', publish)
        self.assertIn('nightly.py keep-source "$SHA" "$DATE"', publish)

    @SUNRISE_RELEASES
    def test_the_workflow_prunes_on_real_runs_only(self):
        build = (WORKFLOWS / "nightly-build.yml").read_text()
        step = build.split("Old nightly/build-* branches deleted", 1)[1].split("- uses:", 1)[0]
        self.assertIn("if: steps.mode.outputs.publish == 'true'", step)
        self.assertIn("prune-builds --days 7", step)
        self.assertIn("GITHUB_STEP_SUMMARY", step)



class SdkPairTests(unittest.TestCase):
    def test_only_complete_published_exact_pair_is_eligible(self):
        # Written out, not taken from the module: the release a Nightly needs, signed index and sums included.
        assets = [{"name": name} for name in (
            "sdk.json", "SHA256SUMS", "SHA256SUMS.sig", "api-source.tar.xz", "build-data.tar.xz", "surface.json",
            *(f"{kind}-{leg}.tar.xz" for kind in ("runtime", "api", "engine") for leg in (
                "x86_64-unknown-linux-gnu", "x86_64-unknown-linux-gnu-server", "x86_64-pc-windows-gnu",
                "aarch64-apple-darwin")),
            *(f"tool-{target}.tar.xz" for target in (
                "x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu", "aarch64-apple-darwin")))]
        release = {"draft": False, "tag_name": "sdk-" + "a" * 40, "assets": assets}
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("SUNRISE_DECOUPLE_MACOS", None)
            for changes, expected in [({}, True), ({"draft": True}, False),
                                      ({"tag_name": "sdk-" + "b" * 40}, False),
                                      # The old prebuilt-<sha> release is not an SDK.
                                      ({"tag_name": "prebuilt-" + "a" * 40}, False)]:
                with mock.patch.object(nightly.train, "gh_json", return_value=[[], [{**release, **changes}]]):
                    self.assertEqual(nightly.sdk_ready("a" * 40), expected)
            for index in range(len(assets)):
                with mock.patch.object(nightly.train, "gh_json", return_value=[[{
                        **release, "assets": assets[:index] + assets[index + 1:]}]]):
                    self.assertFalse(nightly.sdk_ready("a" * 40))
            with mock.patch.object(nightly.train, "gh_json", return_value=[[]]):
                self.assertFalse(nightly.sdk_ready("a" * 40))
            with mock.patch.object(nightly.train, "gh_json", side_effect=SystemExit("API failed")):
                with self.assertRaises(SystemExit):
                    nightly.sdk_ready("a" * 40)

    def test_nightly_selection_reuses_the_main_push_channel_gate(self):
        for explicit in ("", "a" * 40):
            with self.subTest(explicit=explicit), \
                    mock.patch.dict(nightly.os.environ, {"NIGHTLY_BASE": explicit}), \
                    mock.patch.object(nightly.train, "channel_head", return_value="a" * 40) as gate, \
                    mock.patch.object(nightly, "git", return_value=NOW), \
                    mock.patch.object(nightly, "sdk_ready", side_effect=AssertionError("build_set checks the SDK")):
                self.assertEqual(nightly.green_base("sunrise-org/sunrise", "").sha, "a" * 40)
                gate.assert_called_once_with("nightly", explicit, "", "")
        with mock.patch.object(nightly.train, "channel_head", side_effect=SystemExit("gate failed")):
            with self.assertRaisesRegex(SystemExit, "gate failed"):
                nightly.green_base("sunrise-org/sunrise", "")

    def test_final_sha_change_stops_before_pushing(self):
        with mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}), \
                mock.patch.object(nightly.ns, "fetch_heads", return_value=[]), \
                mock.patch.object(nightly.ns, "assemble", return_value="b" * 40), \
                mock.patch.object(nightly.ns, "push") as push:
            with self.assertRaises(SystemExit):
                nightly.build_set(nightly.Ref("main", "a" * 40, T), [], [], "2026-11-11", True, False)
            push.assert_not_called()

    def test_a_real_nightly_without_its_sdk_stops_before_pushing(self):
        for ready, dry_run in ((False, False), (False, True), (True, False)):
            with self.subTest(ready=ready, dry_run=dry_run), \
                    mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise",
                                                         "GITHUB_RUN_ID": "1", "GITHUB_RUN_ATTEMPT": "1"}), \
                    mock.patch.object(nightly.ns, "fetch_heads", return_value=[]), \
                    mock.patch.object(nightly.ns, "assemble", return_value="a" * 40), \
                    mock.patch.object(nightly.ns, "builds_today", return_value=[]), \
                    mock.patch.object(nightly.ns, "next_build", return_value="nightly/build-2026-11-11-1"), \
                    mock.patch.object(nightly.ns, "update_state"), \
                    mock.patch.object(nightly.ns, "push", return_value=True) as push, \
                    mock.patch.object(nightly, "sdk_ready", return_value=ready), \
                    mock.patch.object(nightly, "git", return_value="b" * 40), \
                    mock.patch.object(nightly, "merged_since", return_value=[]), \
                    mock.patch.object(nightly.train, "known_issues", return_value=[]), \
                    mock.patch("builtins.open", mock.mock_open()), \
                    mock.patch.object(nightly, "output") as output:
                if not ready and not dry_run:
                    with self.assertRaises(SystemExit):
                        nightly.build_set(nightly.Ref("main", "a" * 40, T), [], [], "2026-11-11", False, dry_run)
                    push.assert_not_called()
                    output.assert_not_called()
                else:
                    nightly.build_set(nightly.Ref("main", "a" * 40, T), [], [], "2026-11-11", False, dry_run)
                    push.assert_called_once()
                    self.assertEqual(output.call_args.kwargs["sdk"], str(ready).lower())

    def test_forced_rebuild_of_the_published_commit_lists_the_changes_since_the_nightly_before(self):
        with tempfile.TemporaryDirectory() as repo:
            sh = git_in(repo)
            sh("init", "-q")
            commits = []
            for n in range(3):
                sh("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", str(n))
                commits.append(sh("rev-parse", "HEAD"))
            first, second, published = commits
            sh("remote", "add", "origin", repo)
            sh("tag", "nightly-source/2026-11-15-aaaaaaa", first)
            sh("tag", "nightly-source/2026-11-16-bbbbbbb", second)
            sh("tag", "nightly-source/2026-11-17-ccccccc", published)
            sh("tag", "nightly", published)
            cwd = os.getcwd()
            os.chdir(repo)
            try:
                with mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}), \
                        mock.patch.object(nightly.ns, "fetch_heads", return_value=[]), \
                        mock.patch.object(nightly.ns, "assemble", return_value=published), \
                        mock.patch.object(nightly.ns, "builds_today", return_value=["nightly/build-2026-11-17-1"]), \
                        mock.patch.object(nightly.ns, "push", return_value=True), \
                        mock.patch.object(nightly.ns, "update_state"), \
                        mock.patch.object(nightly, "sdk_ready", return_value=True), \
                        mock.patch.object(nightly, "REPOSITORY", repo), \
                        mock.patch.object(nightly, "merged_since", return_value=[]) as since, \
                        mock.patch.object(nightly.train, "known_issues", return_value=[]), \
                        mock.patch("builtins.open", return_value=mock.MagicMock(__enter__=lambda _: io.StringIO())), \
                        mock.patch.object(nightly, "output"):
                    nightly.build_set(nightly.Ref("main", published, T), [], [], "2026-11-17", True, False)
            finally:
                os.chdir(cwd)
        since.assert_called_once_with(second, published)

    def test_publication_checks_fresh_inventory_and_leaves_upstream_unchanged(self):
        with mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}), \
                mock.patch.object(nightly, "ready_sdk_shas", side_effect=[{"a" * 40}, set()]) as inventory, \
                mock.patch.object(nightly, "published_index") as index:
            nightly.require_sdk("a" * 40)
            index.assert_called_once_with("a" * 40)
            with self.assertRaisesRegex(SystemExit, "publication refused"):
                nightly.require_sdk("a" * 40)
            self.assertEqual(inventory.call_count, 2)
        with mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "horizon-rust/horizon"}), \
                mock.patch.object(nightly, "sdk_ready") as sdk:
            nightly.require_sdk("a" * 40)
            sdk.assert_not_called()

    def test_the_sdk_index_must_name_this_build_format_and_assets(self):
        sha = "a" * 40
        good = {"build": {"commit": sha}, "package_format": nightly.package_format(),
                "assets": {name: {} for name in nightly.SDK_ARCHIVES}}
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("SUNRISE_DECOUPLE_MACOS", None)
            self.assertEqual(nightly.checked_index(sha, json.dumps(good).encode()), good)
            for why, document in (
                    ("for build", {**good, "build": {"commit": "b" * 40}}),
                    ("package format", {**good, "package_format": 0}),
                    ("does not list surface.json", {**good, "assets": {name: {} for name in nightly.SDK_ARCHIVES[:-1]}}),
                    ("not an SDK index", {"build": {}})):
                with self.subTest(why), self.assertRaisesRegex(SystemExit, why):
                    nightly.checked_index(sha, json.dumps(document).encode())

    def test_the_previous_sdk_is_the_nearest_published_one_behind_the_build(self):
        a, b, c, d = ("a" * 40, "b" * 40, "c" * 40, "d" * 40)
        # c is not on d's history; b is nearer than a.
        with mock.patch.object(nightly, "ready_sdk_shas", return_value={a, b, c, d}), \
                mock.patch.object(nightly, "is_ancestor", side_effect=lambda x, y: x in (a, b)), \
                mock.patch.object(nightly, "git", side_effect=lambda *args: {f"{a}..{d}": "9", f"{b}..{d}": "2"}[args[-1]]):
            self.assertEqual(nightly.previous_sdk(d), b)
        with mock.patch.object(nightly, "ready_sdk_shas", return_value={d}):
            self.assertEqual(nightly.previous_sdk(d), "")

    def test_fork_pick_refuses_explicit_prs_ignores_saved_prs_and_upstream_keeps_both(self):
        main = nightly.Ref("main", "a" * 40, T)
        saved = [{"number": 17, "head": "b" * 40}]
        explicit = [{"number": 19, "head": "c" * 40}]
        for repo in ("sunrise-org/sunrise", "horizon-rust/horizon"):
            for spec in ("", "19"):
                with self.subTest(repo=repo, spec=spec), \
                        mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": repo, "NIGHTLY_PRS": spec,
                                                            "GITHUB_EVENT_NAME": "workflow_dispatch", "DRY_RUN": "true"}), \
                        mock.patch.object(nightly, "git", return_value=""), \
                        mock.patch.object(nightly, "green_base", return_value=main), \
                        mock.patch.object(nightly.ns, "load_state", return_value=({"prs": saved}, "", "")) as state, \
                        mock.patch.object(nightly.ns, "lookup"), \
                        mock.patch.object(nightly, "requested", return_value=explicit) as requested, \
                        mock.patch.object(nightly, "build_set") as build:
                    if repo == "sunrise-org/sunrise" and spec:
                        with self.assertRaises(SystemExit):
                            nightly.pick(False)
                        build.assert_not_called()
                        requested.assert_not_called()
                        state.assert_not_called()
                    else:
                        nightly.pick(False)
                        expected = [] if repo == "sunrise-org/sunrise" else explicit if spec else saved
                        self.assertEqual(build.call_args.args[:3], (main, expected, []))
                        if repo == "sunrise-org/sunrise":
                            state.assert_not_called()
                            requested.assert_not_called()


@contextlib.contextmanager
def unset_env(*names):
    with mock.patch.dict(os.environ, {}, clear=False):
        for name in names:
            os.environ.pop(name, None)
        yield


class DecoupleMacosTests(unittest.TestCase):
    SHA = "a" * 40

    @classmethod
    def sdk_index(cls, sha=None, archives=None):
        sha = sha or cls.SHA
        archives = nightly.SDK_ARCHIVES if archives is None else archives
        return json.dumps({
            "build": {"commit": sha},
            "package_format": nightly.package_format(),
            "assets": {name: {} for name in archives},
        }).encode()

    @classmethod
    def sdk_release(cls, sha=None, assets=None):
        sha = sha or cls.SHA
        assets = nightly.SDK_ASSETS if assets is None else assets
        return {"draft": False, "tag_name": f"sdk-{sha}", "assets": [{"name": name} for name in assets]}

    def test_macos_archive_partition_and_policy_helper(self):
        self.assertEqual(set(nightly.SDK_MACOS_ARCHIVES), {
            "runtime-aarch64-apple-darwin.tar.xz",
            "api-aarch64-apple-darwin.tar.xz",
            "engine-aarch64-apple-darwin.tar.xz",
            "tool-aarch64-apple-darwin.tar.xz",
        })
        with unset_env("SUNRISE_DECOUPLE_MACOS"):
            self.assertFalse(nightly.decouple_macos())
            self.assertTrue(nightly.decouple_macos(True))
            self.assertFalse(nightly.decouple_macos(False))
        with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
            self.assertTrue(nightly.decouple_macos())
            self.assertTrue(nightly.decouple_macos(True))
            self.assertFalse(nightly.decouple_macos(False))
        for value in ("ON", "On", " on ", "\tON\n"):
            with self.subTest(on_value=value), mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": value}):
                self.assertTrue(nightly.decouple_macos())
        for value in ("", "off", "OFF", "true", "1"):
            with self.subTest(value=value), mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": value}):
                self.assertFalse(nightly.decouple_macos())

    def test_checked_index_respects_decouple_macos_and_always_requires_core(self):
        core = self.sdk_index(archives=nightly.SDK_CORE_ARCHIVES)
        full = self.sdk_index(archives=nightly.SDK_ARCHIVES)
        with unset_env("SUNRISE_DECOUPLE_MACOS"):
            self.assertEqual(nightly.checked_index(self.SHA, full)["build"]["commit"], self.SHA)
            for mac in nightly.SDK_MACOS_ARCHIVES:
                without_one = self.sdk_index(archives=[n for n in nightly.SDK_ARCHIVES if n != mac])
                with self.subTest(strict_missing=mac), self.assertRaisesRegex(SystemExit, mac):
                    nightly.checked_index(self.SHA, without_one)
            with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
                nightly.checked_index(self.SHA, core)
            self.assertEqual(nightly.checked_index(self.SHA, core, allow_without_macos=True)["build"]["commit"], self.SHA)
        with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
            self.assertEqual(nightly.checked_index(self.SHA, core)["build"]["commit"], self.SHA)
            self.assertEqual(nightly.checked_index(self.SHA, full)["build"]["commit"], self.SHA)
            with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
                nightly.checked_index(self.SHA, core, allow_without_macos=False)
            for core_asset in nightly.SDK_CORE_ARCHIVES:
                missing_core = self.sdk_index(archives=[n for n in nightly.SDK_CORE_ARCHIVES if n != core_asset])
                with self.subTest(core_missing=core_asset), self.assertRaisesRegex(SystemExit, core_asset):
                    nightly.checked_index(self.SHA, missing_core)

    def test_published_index_forwards_allow_without_macos(self):
        core = self.sdk_index(archives=nightly.SDK_CORE_ARCHIVES)
        with mock.patch.object(nightly, "released", return_value=core):
            with unset_env("SUNRISE_DECOUPLE_MACOS"):
                with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
                    nightly.published_index(self.SHA)
                self.assertEqual(nightly.published_index(self.SHA, allow_without_macos=True), core)
            with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
                self.assertEqual(nightly.published_index(self.SHA), core)
                with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
                    nightly.published_index(self.SHA, allow_without_macos=False)

    def test_ready_sdk_shas_and_sdk_ready_respect_decouple_macos(self):
        core_rel = self.sdk_release(sha="a" * 40, assets=nightly.SDK_CORE_ASSETS)
        full_rel = self.sdk_release(sha="b" * 40, assets=nightly.SDK_ASSETS)
        with mock.patch.object(nightly.train, "gh_json", return_value=[[core_rel, full_rel]]):
            with unset_env("SUNRISE_DECOUPLE_MACOS"):
                self.assertEqual(nightly.ready_sdk_shas(), {"b" * 40})
                self.assertFalse(nightly.sdk_ready("a" * 40))
                self.assertTrue(nightly.sdk_ready("b" * 40))
                self.assertEqual(nightly.ready_sdk_shas(allow_without_macos=True), {"a" * 40, "b" * 40})
                self.assertTrue(nightly.sdk_ready("a" * 40, allow_without_macos=True))
            with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
                self.assertEqual(nightly.ready_sdk_shas(), {"a" * 40, "b" * 40})
                self.assertTrue(nightly.sdk_ready("a" * 40))
                self.assertTrue(nightly.sdk_ready("b" * 40))
                self.assertEqual(nightly.ready_sdk_shas(allow_without_macos=False), {"b" * 40})
                self.assertFalse(nightly.sdk_ready("a" * 40, allow_without_macos=False))
        for missing in nightly.SDK_CORE_ASSETS:
            broken = self.sdk_release(sha="c" * 40, assets=[n for n in nightly.SDK_CORE_ASSETS if n != missing])
            with self.subTest(core_missing=missing), \
                    mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}), \
                    mock.patch.object(nightly.train, "gh_json", return_value=[[broken]]):
                self.assertFalse(nightly.sdk_ready("c" * 40))

    def test_require_sdk_and_previous_sdk_respect_decouple_macos(self):
        core_rel = self.sdk_release(sha=self.SHA, assets=nightly.SDK_CORE_ASSETS)
        core_idx = self.sdk_index(archives=nightly.SDK_CORE_ARCHIVES)
        with mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}), \
                mock.patch.object(nightly.train, "gh_json", return_value=[[core_rel]]), \
                mock.patch.object(nightly, "released", return_value=core_idx):
            with unset_env("SUNRISE_DECOUPLE_MACOS"):
                with self.assertRaisesRegex(SystemExit, "publication refused"):
                    nightly.require_sdk(self.SHA)
                nightly.require_sdk(self.SHA, allow_without_macos=True)
            with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
                nightly.require_sdk(self.SHA)
                with self.assertRaisesRegex(SystemExit, "publication refused"):
                    nightly.require_sdk(self.SHA, allow_without_macos=False)
        missing_core_idx = self.sdk_index(archives=nightly.SDK_CORE_ARCHIVES[:-1])
        with mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise", "SUNRISE_DECOUPLE_MACOS": "on"}), \
                mock.patch.object(nightly.train, "gh_json", return_value=[[core_rel]]), \
                mock.patch.object(nightly, "released", return_value=missing_core_idx):
            with self.assertRaisesRegex(SystemExit, nightly.SDK_CORE_ARCHIVES[-1]):
                nightly.require_sdk(self.SHA)
        prev = "b" * 40
        prev_rel = self.sdk_release(sha=prev, assets=nightly.SDK_CORE_ASSETS)
        broken_rel = self.sdk_release(sha="c" * 40, assets=nightly.SDK_CORE_ASSETS[:-1])
        with mock.patch.object(nightly.train, "gh_json", return_value=[[prev_rel, broken_rel]]), \
                mock.patch.object(nightly, "is_ancestor", return_value=True), \
                mock.patch.object(nightly, "git", return_value="1"):
            with unset_env("SUNRISE_DECOUPLE_MACOS"):
                self.assertEqual(nightly.previous_sdk(self.SHA), "")
            with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
                self.assertEqual(nightly.previous_sdk(self.SHA), prev)

    def test_cli_without_macos_flag_on_require_sdk_and_sdk_index(self):
        with mock.patch.object(nightly, "require_sdk") as req, \
                mock.patch("sys.argv", ["nightly.py", "require-sdk", "--without-macos", self.SHA]):
            nightly.main()
        req.assert_called_once_with(self.SHA, False, allow_without_macos=True)
        with mock.patch.object(nightly, "require_sdk") as req, \
                mock.patch("sys.argv", ["nightly.py", "require-sdk", self.SHA]):
            nightly.main()
        req.assert_called_once_with(self.SHA, False, allow_without_macos=None)
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "sdk.json"
            with mock.patch.object(nightly, "published_index", return_value=b"{}") as pub, \
                    mock.patch("sys.argv", ["nightly.py", "sdk-index", "--without-macos", self.SHA, str(out)]):
                nightly.main()
            pub.assert_called_once_with(self.SHA, allow_without_macos=True)
            self.assertEqual(out.read_bytes(), b"{}")
            with mock.patch.object(nightly, "published_index", return_value=b"{}") as pub, \
                    mock.patch("sys.argv", ["nightly.py", "sdk-index", self.SHA, str(out)]):
                nightly.main()
            pub.assert_called_once_with(self.SHA, allow_without_macos=None)

    def test_cli_sdk_ready_exits_zero_or_one_and_forwards_draft(self):
        with mock.patch.object(nightly, "sdk_ready", return_value=True) as ready, \
                mock.patch("sys.argv", ["nightly.py", "sdk-ready", self.SHA]):
            nightly.main()
        ready.assert_called_once_with(self.SHA, drafts=False)
        with mock.patch.object(nightly, "sdk_ready", return_value=False) as ready, \
                mock.patch("sys.argv", ["nightly.py", "sdk-ready", "--draft", self.SHA]):
            with self.assertRaises(SystemExit) as exited:
                nightly.main()
            self.assertEqual(exited.exception.code, 1)
        ready.assert_called_once_with(self.SHA, drafts=True)


class BreakGlassRemovedTests(unittest.TestCase):
    SHA = "a" * 40
    PARENT_SHA = "b" * 40

    def test_break_glass_symbols_and_subcommands_removed(self):
        for attr in ("break_glass_legs", "break_glass_notes", "BREAK_GLASS_SECTION"):
            self.assertFalse(hasattr(nightly, attr), f"{attr} should be removed from nightly")
        for subcmd in ("break-glass-legs", "break-glass-notes"):
            with self.subTest(subcmd=subcmd), \
                    mock.patch("sys.argv", ["nightly.py", subcmd, self.SHA]), \
                    contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as exited:
                    nightly.main()
                self.assertEqual(exited.exception.code, 2)

    def test_pick_stable_fails_closed_on_break_glass_and_keeps_parent_outputs(self):
        for raw in ("urgent", "", "  "):
            with self.subTest(break_glass=raw), \
                    mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise", "BREAK_GLASS": raw}), \
                    mock.patch.object(nightly, "require_ref"), \
                    mock.patch.object(nightly, "git", side_effect=AssertionError("must stop before git")), \
                    mock.patch.object(nightly.train, "release_head") as head:
                with self.assertRaisesRegex(SystemExit, "1"):
                    nightly.pick_stable()
                head.assert_not_called()
        parent = nightly.train.Release("26.3-0.1.0", self.PARENT_SHA, T)
        with unset_env("BREAK_GLASS"), \
                mock.patch.dict(os.environ, {
                    "GITHUB_REPOSITORY": "sunrise-org/sunrise",
                    "DRY_RUN": "false",
                    "RELEASE_VERSION": "0.1.1",
                    "NIGHTLY_BASE": self.SHA,
                }), \
                mock.patch.object(nightly, "require_ref"), \
                mock.patch.object(nightly, "git", return_value="- fix"), \
                mock.patch.object(nightly.train, "open_blockers", return_value=[]), \
                mock.patch.object(nightly.train, "release_head", return_value=self.SHA) as head, \
                mock.patch.object(nightly, "sdk_ready", return_value=True), \
                mock.patch.object(nightly.train, "origin_tags", return_value={"26.3-0.1.0": self.PARENT_SHA}), \
                mock.patch.object(nightly, "stable_parent", return_value=parent), \
                mock.patch.object(nightly.train, "known_issues", return_value=[]), \
                mock.patch("builtins.open", mock.mock_open()), \
                mock.patch.object(nightly, "output") as out:
            nightly.pick_stable()
        head.assert_called_once_with(self.SHA, False, daily=True)
        kwargs = out.call_args.kwargs
        self.assertNotIn("break_glass", kwargs)
        self.assertNotIn("break_glass_legs", kwargs)
        self.assertEqual(kwargs["parent_sha"], self.PARENT_SHA)
        self.assertEqual(kwargs["parent_tag"], "26.3-0.1.0")

    def test_stable_mod_api_and_reserve_stable_tag_fail_closed_on_break_glass(self):
        for raw in ("true", "", "  "):
            with self.subTest(fn="stable_mod_api", break_glass=raw), \
                    mock.patch.dict(os.environ, {"BREAK_GLASS": raw}):
                with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
                    nightly.stable_mod_api(self.SHA, "26.3-0.1.1", Path("notes.md"))
            with self.subTest(fn="reserve_stable_tag", break_glass=raw), \
                    mock.patch.dict(os.environ, {"BREAK_GLASS": raw, "GITHUB_REF": "refs/heads/release/26.3"}), \
                    mock.patch.object(nightly.train, "require_ref"), \
                    mock.patch.object(nightly.train, "release_head") as head:
                with self.assertRaisesRegex(SystemExit, "break-glass releases are disabled"):
                    nightly.reserve_stable_tag(self.SHA, "26.3-0.1.1")
                head.assert_not_called()
        parent = nightly.train.Release("26.3-0.1.0", self.PARENT_SHA, T)
        with unset_env("BREAK_GLASS"), \
                mock.patch.dict(os.environ, {
                    "GITHUB_REF": "refs/heads/release/26.3",
                    "PARENT_TAG": "26.3-0.1.0",
                    "PARENT_SHA": self.PARENT_SHA,
                }), \
                mock.patch.object(nightly.train, "require_ref"), \
                mock.patch.object(nightly.train, "release_head", return_value=self.SHA) as head, \
                mock.patch.object(nightly.train, "origin_tags", return_value={
                    "26.3-0.1.0": self.PARENT_SHA,
                    "26.3-0.1.1": self.SHA,
                }), \
                mock.patch.object(nightly, "stable_parent", return_value=parent):
            nightly.reserve_stable_tag(self.SHA, "26.3-0.1.1")
        head.assert_called_once_with(self.SHA, daily=True)


@unittest.skipUnless(shutil.which("openssl"), "needs the runner's OpenSSL")
class SdkCompleteMetaTests(unittest.TestCase):
    SHA = "a" * 40

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        private = self.work / "release.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(private)],
                       check=True, capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", str(private), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True).stdout
        self.key = private
        self.public = base64.b64encode(der[-32:]).decode()

        other = self.work / "other.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(other)],
                       check=True, capture_output=True)
        self.other_key = other

    def sign(self, tag, sums, key=None):
        msg = self.work / "msg"
        msg.write_bytes(f"horizon release {tag}\n".encode() + sums)
        sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(key or self.key), "-rawin", "-in", str(msg)],
                             check=True, capture_output=True).stdout
        return (base64.b64encode(sig).decode() + "\n").encode()

    def build_fixture(self, *, index_archives=None, sums_archives=None, draft=False,
                      size_overrides=None, drop_assets=(), sign_key=None, sign_tag=None,
                      asset_meta_overrides=None, include_digests=False, digest_overrides=None,
                      extra_assets=()):
        tag = f"sdk-{self.SHA}"
        index_archives = list(nightly.SDK_ARCHIVES if index_archives is None else index_archives)
        sums_archives = list(nightly.SDK_ARCHIVES if sums_archives is None else sums_archives)
        size_overrides = size_overrides or {}
        asset_meta_overrides = asset_meta_overrides or {}
        digest_overrides = digest_overrides or {}
        archive_sizes = {name: 1000 + i for i, name in enumerate(nightly.SDK_ARCHIVES)}
        assets_map = {}
        for i, name in enumerate(index_archives):
            entry = {"size": archive_sizes.get(name, 512), "sha256": f"{i:064x}"}
            if name in asset_meta_overrides:
                entry = asset_meta_overrides[name]
            assets_map[name] = entry
        doc = {
            "build": {"commit": self.SHA},
            "package_format": nightly.package_format(),
            "assets": assets_map,
        }
        sdk_json_bytes = json.dumps(doc).encode()
        sdk_json_sha = hashlib.sha256(sdk_json_bytes).hexdigest()
        sums_lines = [f"{sdk_json_sha}  {nightly.SDK_INDEX}\n"]
        sums_digests = {nightly.SDK_INDEX: sdk_json_sha}
        for i, name in enumerate(sums_archives):
            sums_lines.append(f"{i:064x}  {name}\n")
            sums_digests[name] = f"{i:064x}"
        sums_bytes = "".join(sums_lines).encode()
        sig_bytes = self.sign(sign_tag or tag, sums_bytes, key=sign_key)
        meta_blobs = {
            nightly.SDK_INDEX: sdk_json_bytes,
            "SHA256SUMS": sums_bytes,
            "SHA256SUMS.sig": sig_bytes,
        }
        assets = []
        id_to_blob = {}
        id_to_name = {}
        for idx, name in enumerate(nightly.SDK_ASSETS, start=100):
            if name in drop_assets:
                continue
            size = size_overrides.get(name, len(meta_blobs[name]) if name in meta_blobs else archive_sizes[name])
            record = {"id": idx, "name": name, "size": size}
            if name in digest_overrides:
                record["digest"] = digest_overrides[name]
            elif include_digests and name in sums_digests:
                record["digest"] = f"sha256:{sums_digests[name]}"
            assets.append(record)
            id_to_name[idx] = name
            if name in meta_blobs:
                id_to_blob[idx] = meta_blobs[name]
        for extra in extra_assets:
            assets.append(extra)
        release = {"id": 999, "tag_name": tag, "draft": draft, "assets": assets}
        return release, id_to_blob, id_to_name

    def run_meta(self, release, id_to_blob, id_to_name, *, env=None):
        downloaded = []

        def fake_download(repo, asset_id, dest):
            downloaded.append(id_to_name[asset_id])
            dest.write_bytes(id_to_blob[asset_id])

        patch_env = {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}
        if env:
            patch_env.update(env)
        with mock.patch.dict(os.environ, patch_env), \
                mock.patch.object(nightly, "gh", return_value=json.dumps(release) if release is not None else ""), \
                mock.patch.object(nightly, "_download_asset", side_effect=fake_download), \
                mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            return nightly.sdk_complete_meta(self.SHA), downloaded

    def test_complete_signed_release_passes_and_downloads_only_metadata(self):
        release, blobs, names = self.build_fixture()
        ok, downloaded = self.run_meta(release, blobs, names, env={"SUNRISE_DECOUPLE_MACOS": "on"})
        self.assertTrue(ok)
        self.assertEqual(set(downloaded), {"sdk.json", "SHA256SUMS", "SHA256SUMS.sig"})

    def test_partial_uploads_tampered_sig_and_size_mismatch_return_false(self):
        cases = [
            ("missing_release", None),
            ("draft_release", self.build_fixture(draft=True)),
            ("zero_size_macos", self.build_fixture(size_overrides={"tool-aarch64-apple-darwin.tar.xz": 0})),
            ("missing_macos_asset", self.build_fixture(drop_assets=("tool-aarch64-apple-darwin.tar.xz",))),
            ("sdk_json_lacks_macos", self.build_fixture(index_archives=nightly.SDK_CORE_ARCHIVES)),
            ("sums_omits_macos", self.build_fixture(sums_archives=nightly.SDK_CORE_ARCHIVES)),
            ("wrong_sig_key", self.build_fixture(sign_key=self.other_key)),
            ("wrong_sig_tag", self.build_fixture(sign_tag="sdk-" + "b" * 40)),
            ("live_size_mismatch", self.build_fixture(size_overrides={"runtime-aarch64-apple-darwin.tar.xz": 42})),
        ]
        for label, fixture in cases:
            with self.subTest(case=label):
                if fixture is None:
                    ok, _ = self.run_meta(None, {}, {})
                else:
                    release, blobs, names = fixture
                    ok, _ = self.run_meta(release, blobs, names, env={"SUNRISE_DECOUPLE_MACOS": "on"})
                self.assertFalse(ok)

    def test_f14_strict_sdk_json_entries_digests_and_recovery_asset(self):
        target_archive = "runtime-aarch64-apple-darwin.tar.xz"
        archive_size = 1000 + nightly.SDK_ARCHIVES.index(target_archive)
        archive_sha = f"{nightly.SDK_ARCHIVES.index(target_archive):064x}"

        release, blobs, names = self.build_fixture(include_digests=True)
        ok, _ = self.run_meta(release, blobs, names, env={"SUNRISE_DECOUPLE_MACOS": "on"})
        self.assertTrue(ok)

        bad_cases = [
            ("missing_size", self.build_fixture(asset_meta_overrides={target_archive: {"sha256": archive_sha}})),
            ("zero_size_in_index", self.build_fixture(asset_meta_overrides={target_archive: {"size": 0, "sha256": archive_sha}})),
            ("bool_size_in_index", self.build_fixture(asset_meta_overrides={target_archive: {"size": True, "sha256": archive_sha}})),
            ("missing_sha256", self.build_fixture(asset_meta_overrides={target_archive: {"size": archive_size}})),
            ("short_sha256", self.build_fixture(asset_meta_overrides={target_archive: {"size": archive_size, "sha256": "abcd"}})),
            ("index_sha256_mismatch_sums", self.build_fixture(asset_meta_overrides={target_archive: {"size": archive_size, "sha256": "f" * 64}})),
            ("api_digest_mismatch_archive", self.build_fixture(include_digests=True, digest_overrides={target_archive: "sha256:" + "e" * 64})),
            ("api_digest_mismatch_sdk_json", self.build_fixture(include_digests=True, digest_overrides={nightly.SDK_INDEX: "sha256:" + "d" * 64})),
            ("leftover_recovery_asset", self.build_fixture(extra_assets=({"id": 777, "name": nightly.ATTACH_RECOVERY_ASSET, "size": 256},))),
        ]
        for label, (rel, b, n) in bad_cases:
            with self.subTest(case=label):
                ok, _ = self.run_meta(rel, b, n, env={"SUNRISE_DECOUPLE_MACOS": "on"})
                self.assertFalse(ok)

    def test_cli_sdk_complete_meta_exits_zero_or_one(self):
        with mock.patch.object(nightly, "sdk_complete_meta", return_value=True) as meta, \
                mock.patch("sys.argv", ["nightly.py", "sdk-complete-meta", self.SHA]):
            nightly.main()
        meta.assert_called_once()
        with mock.patch.object(nightly, "sdk_complete_meta", return_value=False), \
                mock.patch("sys.argv", ["nightly.py", "sdk-complete-meta", self.SHA]):
            with self.assertRaises(SystemExit) as exited:
                nightly.main()
            self.assertEqual(exited.exception.code, 1)


class SdkIndexMatchTests(unittest.TestCase):
    SHA = "a" * 40

    @classmethod
    def make_index(cls, archives=None, *, build=None, toolchain="1.88.0", surface=None, overrides=None, extra_meta=None):
        archives = nightly.SDK_ARCHIVES if archives is None else archives
        assets = {
            name: {"size": 100 + len(name), "sha256": hashlib.sha256(name.encode()).hexdigest()}
            for name in archives
        }
        if overrides:
            assets.update(overrides)
        doc = {
            "schema": 1,
            "package_format": nightly.package_format(),
            "build": build or {"commit": cls.SHA},
            "toolchain": toolchain,
            "surface": surface or {"hash": "abc"},
            "assets": assets,
        }
        if extra_meta:
            doc.update(extra_meta)
        return json.dumps(doc, sort_keys=True).encode()

    def test_decoupled_mode_allows_only_macos_additions(self):
        core_bytes = self.make_index(nightly.SDK_CORE_ARCHIVES)
        full_bytes = self.make_index(nightly.SDK_ARCHIVES)
        with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "on"}):
            nightly.sdk_index_match(self.SHA, core_bytes, core_bytes)
            nightly.sdk_index_match(self.SHA, full_bytes, full_bytes)
            nightly.sdk_index_match(self.SHA, core_bytes, full_bytes)

            # Altered core archive hash/size
            altered_core = self.make_index(
                nightly.SDK_ARCHIVES,
                overrides={nightly.SDK_CORE_ARCHIVES[0]: {"size": 9999, "sha256": "f" * 64}},
            )
            with self.assertRaisesRegex(SystemExit, "asset entries differ"):
                nightly.sdk_index_match(self.SHA, core_bytes, altered_core)

            # Altered metadata (build/toolchain/surface)
            for label, kwargs in (
                ("build", {"build": {"commit": self.SHA, "extra": 1}}),
                ("toolchain", {"toolchain": "1.89.0"}),
                ("surface", {"surface": {"hash": "def"}}),
            ):
                with self.subTest(altered=label):
                    diff_meta = self.make_index(nightly.SDK_ARCHIVES, **kwargs)
                    with self.assertRaisesRegex(SystemExit, "metadata differs"):
                        nightly.sdk_index_match(self.SHA, core_bytes, diff_meta)

            # Extra non-macOS archive
            extra_non_mac = self.make_index(list(nightly.SDK_ARCHIVES) + ["surprise.tar.xz"])
            with self.assertRaisesRegex(SystemExit, "extra non-macOS"):
                nightly.sdk_index_match(self.SHA, core_bytes, extra_non_mac)

            # Game has archive missing from standalone SDK
            with self.assertRaisesRegex(SystemExit, "absent from"):
                nightly.sdk_index_match(self.SHA, full_bytes, core_bytes)

    def test_strict_mode_rejects_any_byte_diff(self):
        full_bytes = self.make_index(nightly.SDK_ARCHIVES)
        pretty_full = json.dumps(json.loads(full_bytes), indent=2).encode()
        with unset_env("SUNRISE_DECOUPLE_MACOS"):
            nightly.sdk_index_match(self.SHA, full_bytes, full_bytes)
            with self.assertRaisesRegex(SystemExit, "differs from"):
                nightly.sdk_index_match(self.SHA, full_bytes, pretty_full)

    def test_cli_sdk_index_match(self):
        with tempfile.TemporaryDirectory() as tmp:
            game_p = Path(tmp) / "game.json"
            sdk_p = Path(tmp) / "sdk.json"
            game_p.write_bytes(self.make_index(nightly.SDK_CORE_ARCHIVES))
            sdk_p.write_bytes(self.make_index(nightly.SDK_ARCHIVES))
            with mock.patch.dict(os.environ, {"SUNRISE_DECOUPLE_MACOS": "ON"}), \
                    mock.patch("sys.argv", ["nightly.py", "sdk-index-match", self.SHA, str(game_p), str(sdk_p)]):
                nightly.main()


class _FakeReleasesStore:
    def __init__(self, repo="sunrise-org/sunrise"):
        self.repo = repo
        self.releases = {}
        self.next_asset_id = 1000
        self.deleted = []
        self.uploaded = []
        self.upload_urls = {}
        self.captured = {}
        self.fail_on_upload = None
        self.fail_on_delete = None
        self.corrupt_download = None
        self.return_none_on_upload = False

    def add_release(self, release_id, tag_name, *, draft=False, target_commitish="a" * 40):
        self.releases[release_id] = {
            "id": release_id,
            "tag_name": tag_name,
            "draft": draft,
            "target_commitish": target_commitish,
            "assets": {},
        }

    def put_asset(self, release_id, name, data, *, asset_id=None, label="", include_digest=True, digest=None):
        rel = self.releases[release_id]
        if any(a["name"] == name for a in rel["assets"].values()):
            raise AssertionError(f"duplicate asset {name!r} on release {release_id}")
        if asset_id is None:
            self.next_asset_id += 1
            asset_id = self.next_asset_id
        else:
            self.next_asset_id = max(self.next_asset_id, asset_id)
        entry = {"id": asset_id, "name": name, "label": label, "data": data, "include_digest": include_digest}
        if digest is not None:
            entry["digest_override"] = digest
        rel["assets"][asset_id] = entry
        return asset_id

    def asset_by_name(self, release_id, name):
        for entry in self.releases[release_id]["assets"].values():
            if entry["name"] == name:
                return entry
        return None

    def asset_names(self, release_id):
        return {entry["name"] for entry in self.releases[release_id]["assets"].values()}

    def _serialize_asset(self, entry):
        data = entry["data"]
        out = {"id": entry["id"], "name": entry["name"], "label": entry["label"], "size": len(data)}
        if entry.get("digest_override") is not None:
            out["digest"] = entry["digest_override"]
        elif entry.get("include_digest", True):
            out["digest"] = f"sha256:{hashlib.sha256(data).hexdigest()}"
        return out

    def release_dict(self, release_id):
        rel = self.releases[release_id]
        return {
            "id": rel["id"],
            "tag_name": rel["tag_name"],
            "draft": rel["draft"],
            "target_commitish": rel["target_commitish"],
            "assets": [self._serialize_asset(a) for a in rel["assets"].values()],
        }

    def gh(self, *args, check=True):
        prefix = f"repos/{self.repo}/releases/"
        if len(args) == 2 and args[0] == "api" and args[1].startswith(prefix):
            tail = args[1][len(prefix):]
            if tail.startswith("tags/"):
                tag = tail[len("tags/"):]
                for rid, rel in self.releases.items():
                    if rel["tag_name"] == tag:
                        return json.dumps(self.release_dict(rid))
                if check:
                    raise SystemExit(f"gh api {args[1]}: 404")
                return ""
            rid = int(tail)
            if rid not in self.releases:
                if check:
                    raise SystemExit(f"gh api {args[1]}: 404")
                return ""
            return json.dumps(self.release_dict(rid))
        if len(args) == 4 and args[:3] == ("api", "-X", "DELETE") and args[3].startswith(f"{prefix}assets/"):
            aid = int(args[3].rsplit("/", 1)[1])
            for rel in self.releases.values():
                if aid in rel["assets"]:
                    name = rel["assets"][aid]["name"]
                    if self.fail_on_delete is not None:
                        err = self.fail_on_delete(aid, name)
                        if err is not None:
                            raise err
                    del rel["assets"][aid]
                    self.deleted.append((aid, name))
                    return ""
            if check:
                raise SystemExit(f"gh api DELETE {aid}: 404")
            return ""
        raise AssertionError(f"unexpected gh call: {args}")

    def upload_asset(self, url, file, token):
        parsed = nightly.urllib.parse.urlparse(url)
        parts = parsed.path.strip("/").split("/")
        rid = int(parts[parts.index("releases") + 1])
        qs = nightly.urllib.parse.parse_qs(parsed.query)
        name = qs["name"][0]
        label = qs.get("label", [""])[0]
        if self.fail_on_upload is not None:
            err = self.fail_on_upload(name)
            if err is not None:
                raise err
        data = Path(file).read_bytes()
        aid = self.put_asset(rid, name, data, label=label)
        self.uploaded.append(name)
        self.upload_urls[name] = url
        self.captured[name] = data
        if self.return_none_on_upload:
            return None
        return self._serialize_asset(self.releases[rid]["assets"][aid])

    def download_asset(self, repo, asset_id, dest):
        for rel in self.releases.values():
            if asset_id in rel["assets"]:
                entry = rel["assets"][asset_id]
                data = entry["data"]
                if self.corrupt_download is not None:
                    data = self.corrupt_download(entry["name"], data)
                Path(dest).write_bytes(data)
                return
        raise SystemExit(f"::error::gh api download asset {asset_id} failed: 404")

    @contextlib.contextmanager
    def patch(self, *, keys=None, env=None):
        patch_env = {"GH_TOKEN": "tok", "GITHUB_REPOSITORY": self.repo, "RELEASES_PAUSED": "0"}
        if env:
            patch_env.update(env)
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.dict(os.environ, patch_env))
            stack.enter_context(mock.patch.object(nightly, "gh", side_effect=self.gh))
            stack.enter_context(mock.patch.object(nightly, "_upload_asset", side_effect=self.upload_asset))
            stack.enter_context(mock.patch.object(nightly, "_download_asset", side_effect=self.download_asset))
            if keys is not None:
                stack.enter_context(mock.patch.object(nightly, "release_keys", return_value=list(keys)))
            yield


class ReleaseByIdTests(unittest.TestCase):
    def test_download_release_by_id_checks_tag_patterns_and_safe_names(self):
        release = {
            "id": 77,
            "tag_name": "nightly",
            "draft": False,
            "target_commitish": "a" * 40,
            "assets": [
                {"id": 10, "name": "sunrise-release.json"},
                {"id": 11, "name": "sunrise-linux-x86_64.tar.gz"},
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "out"
            downloaded = []

            def fake_dl(repo, asset_id, path):
                downloaded.append((repo, asset_id, path.name))
                path.write_bytes(b"ok")

            with mock.patch.object(nightly, "gh", return_value=json.dumps(release)), \
                    mock.patch.object(nightly, "_download_asset", side_effect=fake_dl):
                got = nightly.download_release_by_id(77, dest, patterns=("*.json",), expect_tag="nightly")
            self.assertEqual(got["id"], 77)
            self.assertEqual(downloaded, [("sunrise-org/sunrise", 10, "sunrise-release.json")])

            # Simulated nightly rotation: release 77 now has tag nightly-2026-12-19
            rotated = {**release, "tag_name": "nightly-2026-12-19"}
            with mock.patch.object(nightly, "gh", return_value=json.dumps(rotated)), \
                    mock.patch.object(nightly, "_download_asset") as dl:
                with self.assertRaisesRegex(SystemExit, "now has tag 'nightly-2026-12-19', expected 'nightly'"):
                    nightly.download_release_by_id(77, dest, expect_tag="nightly")
                dl.assert_not_called()

            # Unsafe asset names refused
            for bad_name in ("../escape.txt", "dir/file.txt", "dir\\file.txt", "..", "a..b"):
                bad_rel = {**release, "assets": [{"id": 12, "name": bad_name}]}
                with self.subTest(bad_name=bad_name), \
                        mock.patch.object(nightly, "gh", return_value=json.dumps(bad_rel)), \
                        mock.patch.object(nightly, "_download_asset") as dl:
                    with self.assertRaisesRegex(SystemExit, "unsafe release asset name"):
                        nightly.download_release_by_id(77, dest, expect_tag="nightly")
                    dl.assert_not_called()

    def test_upload_release_by_id_tag_check_pause_guard_and_deterministic_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            names = [
                "SHA256SUMS.v2.sig",
                "SHA256SUMS",
                "sdk.json",
                "SHA256SUMS.sig",
                "sunrise-macos-arm64.zip",
                "api-aarch64-apple-darwin.tar.xz",
            ]
            files = []
            for n in names:
                p = d / n
                p.write_bytes(n.encode())
                files.append(p)

            public_rel = {
                "id": 88,
                "tag_name": "nightly",
                "draft": False,
                "assets": [{"id": 501, "name": "SHA256SUMS"}, {"id": 502, "name": "sdk.json"}],
            }

            # Reject tag mismatch (nightly rotation)
            rotated = {**public_rel, "tag_name": "nightly-2026-12-19"}
            with mock.patch.dict(os.environ, {"GH_TOKEN": "tok", "RELEASES_PAUSED": "0"}), \
                    mock.patch.object(nightly, "gh", return_value=json.dumps(rotated)), \
                    mock.patch.object(nightly, "_upload_asset") as ul:
                with self.assertRaisesRegex(SystemExit, "moved to tag 'nightly-2026-12-19', expected 'nightly'"):
                    nightly.upload_release_by_id(88, files, expect_tag="nightly")
                ul.assert_not_called()

            # F10: Reject public release writes when RELEASES_PAUSED=1
            with mock.patch.dict(os.environ, {"GH_TOKEN": "tok", "RELEASES_PAUSED": "1"}), \
                    mock.patch.object(nightly, "gh", return_value=json.dumps(public_rel)), \
                    mock.patch.object(nightly, "_upload_asset") as ul:
                with self.assertRaisesRegex(SystemExit, "RELEASES_PAUSED=1"):
                    nightly.upload_release_by_id(88, files, expect_tag="nightly")
                ul.assert_not_called()

            # F10: Allow draft=True writes when RELEASES_PAUSED=1, and verify upload order
            store = _FakeReleasesStore()
            store.add_release(88, "dev-2026-12-20-aaaaaaa", draft=True)
            store.put_asset(88, "SHA256SUMS", b"old-sums", asset_id=501)
            store.put_asset(88, "sdk.json", b"old-sdk", asset_id=502)

            with store.patch(env={"RELEASES_PAUSED": "1"}):
                nightly.upload_release_by_id(88, files, expect_tag="dev-2026-12-20-aaaaaaa")

            self.assertEqual(
                store.uploaded,
                [
                    "api-aarch64-apple-darwin.tar.xz",
                    "sunrise-macos-arm64.zip",
                    nightly.ATTACH_RECOVERY_ASSET,
                    "sdk.json",
                    "SHA256SUMS",
                    "SHA256SUMS.sig",
                    "SHA256SUMS.v2.sig",
                ],
            )
            self.assertEqual(
                [name for _, name in store.deleted],
                ["sdk.json", "SHA256SUMS", nightly.ATTACH_RECOVERY_ASSET],
            )
            self.assertEqual(store.deleted[0][0], 502)
            self.assertEqual(store.deleted[1][0], 501)
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(88))

    def test_upload_release_by_id_wal_bundle_payload_fallback_and_no_recovery(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            payloads = {
                "sunrise-macos-arm64.zip": b"mac-zip-bytes",
                "sdk.json": b'{"sdk":1}',
                "SHA256SUMS": b"sums-bytes\n",
                "SHA256SUMS.sig": b"sig1\n",
                "SHA256SUMS.v2.sig": b"sig2\n",
            }
            files = []
            for name, data in payloads.items():
                p = d / name
                p.write_bytes(data)
                files.append(p)

            store = _FakeReleasesStore()
            store.add_release(91, "nightly", draft=False)
            store.put_asset(91, nightly.ATTACH_RECOVERY_ASSET, b'{"existing":true}', asset_id=601)
            store.put_asset(91, "sdk.json", b"old-sdk", asset_id=602)

            # F3: Existing recovery bundle fails closed without deleting it
            with store.patch():
                with self.assertRaisesRegex(SystemExit, "already has sunrise-attach-recovery.json"):
                    nightly.upload_release_by_id(91, files, expect_tag="nightly")
            self.assertEqual(store.deleted, [])
            self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(91))

            # Remove pre-existing recovery asset and verify WAL upload + None-response ID fallback
            del store.releases[91]["assets"][601]
            store.return_none_on_upload = True
            with store.patch():
                nightly.upload_release_by_id(91, files, expect_tag="nightly")

            bundle_doc = json.loads(store.captured[nightly.ATTACH_RECOVERY_ASSET].decode("utf-8"))
            self.assertEqual(bundle_doc["version"], 1)
            self.assertEqual(bundle_doc["release_id"], 91)
            self.assertEqual(bundle_doc["tag"], "nightly")
            self.assertEqual(
                {k: base64.b64decode(v) for k, v in bundle_doc["files"].items()},
                {k: payloads[k] for k in ("sdk.json", "SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.v2.sig")},
            )
            self.assertEqual([name for _, name in store.deleted], ["sdk.json", nightly.ATTACH_RECOVERY_ASSET])
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(91))

            # recovery_bundle=False skips WAL asset completely
            store.uploaded.clear()
            with store.patch():
                nightly.upload_release_by_id(91, files, expect_tag="nightly", recovery_bundle=False)
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.uploaded)

    def test_upload_release_by_id_preserves_and_overrides_labels(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            files = []
            for name in ("sunrise-macos-arm64.zip", "sdk.json", "SHA256SUMS", "SHA256SUMS.sig"):
                p = d / name
                p.write_bytes(name.encode())
                files.append(p)

            store = _FakeReleasesStore()
            store.add_release(92, "nightly", draft=False)
            store.put_asset(92, "sdk.json", b"old-sdk", asset_id=10, label="The mod SDK of this build (sdk.json)")
            store.put_asset(92, "SHA256SUMS", b"old-sums", asset_id=11, label="")
            store.put_asset(92, "SHA256SUMS.sig", b"old-sig", asset_id=12, label="Old sig label")

            mac_label = "Game files the launcher installs (Nightly): macOS on Apple silicon (sunrise-macos-arm64.zip)"
            with store.patch():
                nightly.upload_release_by_id(
                    92, files, expect_tag="nightly",
                    labels={"sunrise-macos-arm64.zip": mac_label, "SHA256SUMS.sig": "New sig label"},
                )

            self.assertIn(f"&label={nightly.urllib.parse.quote(mac_label, safe='')}", store.upload_urls["sunrise-macos-arm64.zip"])
            self.assertIn(
                f"&label={nightly.urllib.parse.quote('The mod SDK of this build (sdk.json)', safe='')}",
                store.upload_urls["sdk.json"],
            )
            self.assertIn(
                f"&label={nightly.urllib.parse.quote('New sig label', safe='')}",
                store.upload_urls["SHA256SUMS.sig"],
            )
            self.assertNotIn("&label=", store.upload_urls["SHA256SUMS"])
            self.assertNotIn("&label=", store.upload_urls[nightly.ATTACH_RECOVERY_ASSET])

    def test_upload_asset_passes_token_via_stdin_not_argv(self):
        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "file.bin"
            p.write_bytes(b"data")
            captured = {}

            def fake_run(cmd, **kwargs):
                captured["cmd"] = cmd
                captured["input"] = kwargs.get("input")
                return subprocess.CompletedProcess(cmd, 0, b"{}", b"")

            with mock.patch.object(nightly.subprocess, "run", side_effect=fake_run):
                nightly._upload_asset("https://uploads.github.com/repos/o/r/releases/1/assets?name=file.bin", p, "secret-token")
            self.assertIn("-K", captured["cmd"])
            self.assertTrue(all("secret-token" not in arg for arg in captured["cmd"]))
            self.assertIn(b'Authorization: Bearer secret-token', captured["input"])

    def test_cli_download_release_by_id_prints_compact_json(self):
        rel = {"id": 42, "tag_name": "nightly", "draft": False, "target_commitish": "a" * 40, "extra": "ignored"}
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(nightly, "download_release_by_id", return_value=rel) as dl, \
                mock.patch("sys.argv", ["nightly.py", "download-release-by-id", "42", tmp, "--expect-tag", "nightly", "--pattern", "*.json"]), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            nightly.main()
        dl.assert_called_once()
        self.assertEqual(
            json.loads(out.getvalue()),
            {"id": 42, "tag_name": "nightly", "draft": False, "target_commitish": "a" * 40},
        )
        self.assertNotIn(" ", out.getvalue().strip())

    def test_download_asset_streams_bytes_and_cleans_up_on_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "asset.bin"

            def ok_run(cmd, **kwargs):
                kwargs["stdout"].write(b"\x00\x01binary")
                return subprocess.CompletedProcess(cmd, 0, None, b"")

            with mock.patch.object(nightly.subprocess, "run", side_effect=ok_run):
                nightly._download_asset("sunrise-org/sunrise", 123, dest)
            self.assertEqual(dest.read_bytes(), b"\x00\x01binary")

            bad_dest = Path(tmp) / "partial.bin"

            def fail_run(cmd, **kwargs):
                kwargs["stdout"].write(b"partial")
                return subprocess.CompletedProcess(cmd, 1, None, b"404 not found")

            with mock.patch.object(nightly.subprocess, "run", side_effect=fail_run):
                with self.assertRaisesRegex(SystemExit, "download asset 123 failed"):
                    nightly._download_asset("sunrise-org/sunrise", 123, bad_dest)
            self.assertFalse(bad_dest.exists())

    def test_cli_upload_release_by_id_forwards_args(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = Path(tmp) / "a.zip"
            a.write_bytes(b"zip")
            with mock.patch.object(nightly, "upload_release_by_id") as ul, \
                    mock.patch("sys.argv", [
                        "nightly.py", "upload-release-by-id", "99", "--expect-tag", "nightly",
                        "--label", "a.zip=Label with = sign", "--no-recovery", str(a),
                    ]):
                nightly.main()
            ul.assert_called_once()
            self.assertEqual(ul.call_args.args, (99, [a]))
            self.assertEqual(ul.call_args.kwargs["expect_tag"], "nightly")
            self.assertEqual(ul.call_args.kwargs["labels"], {"a.zip": "Label with = sign"})
            self.assertFalse(ul.call_args.kwargs["recovery_bundle"])
            self.assertFalse(ul.call_args.kwargs["resume_recovery"])

            with mock.patch.object(nightly, "upload_release_by_id") as ul, \
                    mock.patch("sys.argv", [
                        "nightly.py", "upload-release-by-id", "99", "--expect-tag", "nightly", "--resume-recovery",
                    ]):
                nightly.main()
            ul.assert_called_once()
            self.assertEqual(ul.call_args.args, (99, []))
            self.assertTrue(ul.call_args.kwargs["resume_recovery"])

            with mock.patch("sys.argv", ["nightly.py", "upload-release-by-id", "99", "--expect-tag", "nightly"]):
                with self.assertRaisesRegex(SystemExit, "requires at least one file"):
                    nightly.main()

            for bad_label in ("no-equals", "=empty-name", "a.zip="):
                with self.subTest(bad_label=bad_label), \
                        mock.patch("sys.argv", ["nightly.py", "upload-release-by-id", "99", "--label", bad_label, str(a)]):
                    with self.assertRaisesRegex(SystemExit, "--label must be"):
                        nightly.main()


@unittest.skipUnless(shutil.which("openssl"), "needs the runner's OpenSSL")
class InterruptedResumeTests(unittest.TestCase):
    SHA = "a" * 40

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        private = self.work / "release.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(private)],
                       check=True, capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", str(private), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True).stdout
        self.key = private
        self.public = base64.b64encode(der[-32:]).decode()

    def sign(self, tag, sums):
        msg = self.work / "msg"
        msg.write_bytes(f"horizon release {tag}\n".encode() + sums)
        sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(self.key), "-rawin", "-in", str(msg)],
                             check=True, capture_output=True).stdout
        return (base64.b64encode(sig).decode() + "\n").encode()

    @staticmethod
    def make_sums(files):
        return "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(files.items())).encode()

    def make_sdk_index(self, archives_bytes):
        assets = {
            name: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
            for name, data in sorted(archives_bytes.items())
        }
        return (json.dumps({
            "schema": 1,
            "package_format": nightly.package_format(),
            "build": {"commit": self.SHA},
            "assets": assets,
        }, indent=2) + "\n").encode("utf-8")

    def seed_core_sdk(self, store, release_id=1001):
        tag = f"sdk-{self.SHA}"
        store.add_release(release_id, tag, draft=False, target_commitish=self.SHA)
        core_bytes = {name: f"core:{name}".encode() for name in nightly.SDK_CORE_ARCHIVES}
        core_idx = self.make_sdk_index(core_bytes)
        core_sums = self.make_sums({**core_bytes, nightly.SDK_INDEX: core_idx})
        core_sig = self.sign(tag, core_sums)
        for name, data in core_bytes.items():
            store.put_asset(release_id, name, data)
        store.put_asset(release_id, nightly.SDK_INDEX, core_idx)
        store.put_asset(release_id, "SHA256SUMS", core_sums)
        store.put_asset(release_id, "SHA256SUMS.sig", core_sig)
        return tag, core_bytes

    def prepare_full_sdk_upload(self, core_bytes, tag, folder):
        folder.mkdir(parents=True, exist_ok=True)
        mac_bytes = {name: f"macos:{name}".encode() for name in nightly.SDK_MACOS_ARCHIVES}
        all_archives = {**core_bytes, **mac_bytes}
        full_idx = self.make_sdk_index(all_archives)
        full_sums = self.make_sums({**all_archives, nightly.SDK_INDEX: full_idx})
        full_sig = self.sign(tag, full_sums)
        paths = []
        for name, data in {**mac_bytes, nightly.SDK_INDEX: full_idx, "SHA256SUMS": full_sums, "SHA256SUMS.sig": full_sig}.items():
            p = folder / name
            p.write_bytes(data)
            paths.append(p)
        return paths, mac_bytes

    def test_sdk_interrupted_upload_failed_retry_and_final_resume_succeeds(self):
        store = _FakeReleasesStore()
        tag, core_bytes = self.seed_core_sdk(store, release_id=1001)
        upload_paths, mac_bytes = self.prepare_full_sdk_upload(core_bytes, tag, self.work / "sdk-upload")

        # Attempt 1: upload macOS binaries + WAL + sdk.json, then crash before SHA256SUMS
        store.fail_on_upload = lambda name: RuntimeError("drop before SHA256SUMS") if name == "SHA256SUMS" else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "drop before SHA256SUMS"):
                nightly.upload_release_by_id(1001, upload_paths, expect_tag=tag)

            check1 = self.work / "sdk-check1"
            nightly.download_release_by_id(1001, check1, expect_tag=tag)
            with self.assertRaises((SystemExit, FileNotFoundError)):
                nightly.verify_sums(check1, tag, publishing=True)
            self.assertFalse(nightly.sdk_complete_meta(self.SHA))

            # Calling upload_release_by_id without resume_recovery must fail closed and preserve WAL
            recovery_entry = store.asset_by_name(1001, nightly.ATTACH_RECOVERY_ASSET)
            self.assertIsNotNone(recovery_entry)
            recovery_id = recovery_entry["id"]
            deleted_before = list(store.deleted)
            with self.assertRaisesRegex(SystemExit, "already has sunrise-attach-recovery.json"):
                nightly.upload_release_by_id(1001, upload_paths, expect_tag=tag, resume_recovery=False)
            self.assertEqual(store.deleted, deleted_before)
            self.assertEqual(store.asset_by_name(1001, nightly.ATTACH_RECOVERY_ASSET)["id"], recovery_id)

            # Reject passing binary archives under resume_recovery=True
            with self.assertRaisesRegex(SystemExit, "only uploads metadata files"):
                nightly.upload_release_by_id(1001, upload_paths, expect_tag=tag, resume_recovery=True)

            # Attempt 2: recover locally, then crash mid-resume right before SHA256SUMS.sig
            retry1 = self.work / "sdk-retry1"
            nightly.download_release_by_id(1001, retry1, expect_tag=tag)
            self.assertTrue(nightly.recover_release_dir(retry1, 1001, tag, publishing=True))
            nightly.verify_sums(retry1, tag, publishing=True)

            store.fail_on_upload = lambda name: RuntimeError("drop before SHA256SUMS.sig") if name == "SHA256SUMS.sig" else None
            meta1 = [retry1 / nightly.SDK_INDEX, retry1 / "SHA256SUMS", retry1 / "SHA256SUMS.sig"]
            with self.assertRaisesRegex(RuntimeError, "drop before SHA256SUMS.sig"):
                nightly.upload_release_by_id(1001, meta1, expect_tag=tag, resume_recovery=True)

            # WAL is still intact and none of the 4 macOS archives were ever deleted
            self.assertEqual(store.asset_by_name(1001, nightly.ATTACH_RECOVERY_ASSET)["id"], recovery_id)
            deleted_names = {name for _, name in store.deleted}
            self.assertTrue(deleted_names.isdisjoint(mac_bytes.keys()))

            # Attempt 3: second retry completes cleanly and removes WAL only after live check
            store.fail_on_upload = None
            retry2 = self.work / "sdk-retry2"
            nightly.download_release_by_id(1001, retry2, expect_tag=tag)
            self.assertTrue(nightly.recover_release_dir(retry2, 1001, tag, publishing=True))
            meta2 = [retry2 / nightly.SDK_INDEX, retry2 / "SHA256SUMS", retry2 / "SHA256SUMS.sig"]
            nightly.upload_release_by_id(1001, meta2, expect_tag=tag, resume_recovery=True)

            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(1001))
            self.assertTrue({name for _, name in store.deleted}.isdisjoint(mac_bytes.keys()))
            final_dir = self.work / "sdk-final"
            nightly.download_release_by_id(1001, final_dir, expect_tag=tag)
            nightly.verify_sums(final_dir, tag, publishing=True)
            self.assertTrue(nightly.sdk_complete_meta(self.SHA))

    def test_game_attach_interrupted_before_v2_sig_resumes_cleanly(self):
        store = _FakeReleasesStore()
        tag = "nightly"
        also = "nightly-2026-12-20-aaaaaaa"
        store.add_release(2001, tag, draft=False, target_commitish=self.SHA)
        base_files = {
            "sunrise-linux-x86_64.tar.gz": b"linux-game",
            "sunrise-windows-x64.zip": b"win-game",
            "sunrise-server-linux-x86_64.tar.gz": b"linux-server",
            "sunrise-source.tar.gz": b"source-tar",
            "sunrise-release.json": json.dumps({"commit": self.SHA, "build": also}).encode(),
            "sdk.json": b'{"old_sdk":true}',
        }
        old_sums = self.make_sums(base_files)
        for name, data in base_files.items():
            store.put_asset(2001, name, data)
        store.put_asset(2001, "SHA256SUMS", old_sums)
        store.put_asset(2001, "SHA256SUMS.sig", self.sign(tag, old_sums))
        store.put_asset(2001, "SHA256SUMS.v2.sig", self.sign(also, old_sums))

        attach_dir = self.work / "game-attach"
        attach_dir.mkdir()
        new_files = {**base_files, "sdk.json": b'{"new_sdk":true}', "sunrise-macos-arm64.zip": b"macos-game-zip"}
        new_sums = self.make_sums(new_files)
        upload_map = {
            "sunrise-macos-arm64.zip": new_files["sunrise-macos-arm64.zip"],
            "sdk.json": new_files["sdk.json"],
            "SHA256SUMS": new_sums,
            "SHA256SUMS.sig": self.sign(tag, new_sums),
            "SHA256SUMS.v2.sig": self.sign(also, new_sums),
        }
        upload_paths = []
        for name, data in upload_map.items():
            p = attach_dir / name
            p.write_bytes(data)
            upload_paths.append(p)

        # Crash between SHA256SUMS.sig and SHA256SUMS.v2.sig
        store.fail_on_upload = lambda name: RuntimeError("drop before v2.sig") if name == "SHA256SUMS.v2.sig" else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "drop before v2.sig"):
                nightly.upload_release_by_id(2001, upload_paths, expect_tag=tag)

            recovery_id = store.asset_by_name(2001, nightly.ATTACH_RECOVERY_ASSET)["id"]
            retry_dir = self.work / "game-retry"
            nightly.download_release_by_id(2001, retry_dir, expect_tag=tag)
            with self.assertRaises((SystemExit, FileNotFoundError)):
                nightly.verify_sums(retry_dir, also, signature="SHA256SUMS.v2.sig", publishing=True)

            self.assertTrue(nightly.recover_release_dir(retry_dir, 2001, tag, sign_for=tag, also_for=also, publishing=True))
            self.assertEqual((retry_dir / "SHA256SUMS.v2.sig").read_bytes(), upload_map["SHA256SUMS.v2.sig"])

            store.fail_on_upload = None
            meta_paths = [retry_dir / n for n in ("sdk.json", "SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.v2.sig")]
            nightly.upload_release_by_id(2001, meta_paths, expect_tag=tag, resume_recovery=True)

            self.assertNotIn("sunrise-macos-arm64.zip", {name for _, name in store.deleted})
            self.assertEqual(store.deleted[-1], (recovery_id, nightly.ATTACH_RECOVERY_ASSET))
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(2001))

            final_dir = self.work / "game-final"
            nightly.download_release_by_id(2001, final_dir, expect_tag=tag)
            nightly.verify_sums(final_dir, tag, publishing=True)
            nightly.verify_sums(final_dir, also, signature="SHA256SUMS.v2.sig", publishing=True)

    def test_phase4_leftover_wal_cleanup_touches_only_recovery_asset(self):
        store = _FakeReleasesStore()
        tag, core_bytes = self.seed_core_sdk(store, release_id=3001)
        upload_paths, _ = self.prepare_full_sdk_upload(core_bytes, tag, self.work / "wal-only")

        store.fail_on_delete = lambda aid, name: RuntimeError("transient WAL delete fail") if name == nightly.ATTACH_RECOVERY_ASSET else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "transient WAL delete fail"):
                nightly.upload_release_by_id(3001, upload_paths, expect_tag=tag)

            self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3001))
            self.assertFalse(nightly.sdk_complete_meta(self.SHA))

            store.fail_on_delete = None
            before_uploads = len(store.uploaded)
            before_deletes = len(store.deleted)
            nightly.upload_release_by_id(3001, [], expect_tag=tag, resume_recovery=True)

            self.assertEqual(len(store.uploaded), before_uploads)
            self.assertEqual([name for _, name in store.deleted[before_deletes:]], [nightly.ATTACH_RECOVERY_ASSET])
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3001))
            self.assertTrue(nightly.sdk_complete_meta(self.SHA))

            # Requesting --resume-recovery when WAL is absent must fail closed
            with self.assertRaisesRegex(SystemExit, "is absent on release 3001"):
                nightly.upload_release_by_id(3001, [], expect_tag=tag, resume_recovery=True)

    def test_binary_skip_when_already_verified_and_phase4_live_mismatch_keeps_wal(self):
        store = _FakeReleasesStore()
        tag = f"sdk-{self.SHA}"
        store.add_release(4001, tag, draft=False, target_commitish=self.SHA)

        d = self.work / "bin-skip"
        d.mkdir()
        same_bin = b"already-verified-macos-runtime"
        changed_bin = b"fresh-macos-tool-bytes"
        meta_sdk = b'{"sdk":true}'
        meta_sums = self.make_sums({
            "runtime-aarch64-apple-darwin.tar.xz": same_bin,
            "tool-aarch64-apple-darwin.tar.xz": changed_bin,
            "sdk.json": meta_sdk,
        })
        meta_sig = self.sign(tag, meta_sums)

        same_id = store.put_asset(4001, "runtime-aarch64-apple-darwin.tar.xz", same_bin, include_digest=True)
        stale_id = store.put_asset(4001, "tool-aarch64-apple-darwin.tar.xz", b"stale-tool-bytes", include_digest=True)
        files = []
        for name, data in (
            ("runtime-aarch64-apple-darwin.tar.xz", same_bin),
            ("tool-aarch64-apple-darwin.tar.xz", changed_bin),
            ("sdk.json", meta_sdk),
            ("SHA256SUMS", meta_sums),
            ("SHA256SUMS.sig", meta_sig),
        ):
            p = d / name
            p.write_bytes(data)
            files.append(p)

        with store.patch(keys=[self.public]):
            nightly.upload_release_by_id(4001, files, expect_tag=tag, resume_recovery=False)

        self.assertNotIn("runtime-aarch64-apple-darwin.tar.xz", store.uploaded)
        self.assertNotIn((same_id, "runtime-aarch64-apple-darwin.tar.xz"), store.deleted)
        self.assertEqual(store.asset_by_name(4001, "runtime-aarch64-apple-darwin.tar.xz")["id"], same_id)
        self.assertIn("tool-aarch64-apple-darwin.tar.xz", store.uploaded)
        self.assertIn((stale_id, "tool-aarch64-apple-darwin.tar.xz"), store.deleted)

        # Phase-4 byte mismatch must fail before deleting sunrise-attach-recovery.json
        store2 = _FakeReleasesStore()
        store2.add_release(4002, tag, draft=False, target_commitish=self.SHA)
        store2.corrupt_download = lambda name, data: b"corrupted" if name == "SHA256SUMS.sig" else data
        with store2.patch(keys=[self.public]):
            with self.assertRaisesRegex(SystemExit, "bytes do not match local upload"):
                nightly.upload_release_by_id(4002, files, expect_tag=tag, resume_recovery=False)
        self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store2.asset_names(4002))
        self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, {name for _, name in store2.deleted})

    def test_sdk_pre_phase3_interruption_recovers_and_resumes(self):
        store = _FakeReleasesStore()
        tag, core_bytes = self.seed_core_sdk(store, release_id=1002)
        upload_paths, mac_bytes = self.prepare_full_sdk_upload(core_bytes, tag, self.work / "sdk-pre3")

        # Stop right after uploading WAL and before deleting/replacing sdk.json so live pre-attach metadata still verifies.
        store.fail_on_delete = lambda aid, name: RuntimeError("drop before sdk.json replace") if name == nightly.SDK_INDEX else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "drop before sdk.json replace"):
                nightly.upload_release_by_id(1002, upload_paths, expect_tag=tag)

            self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(1002))
            self.assertFalse(nightly.sdk_complete_meta(self.SHA))

            retry = self.work / "sdk-pre3-retry"
            nightly.download_release_by_id(1002, retry, expect_tag=tag)
            nightly.verify_sums(retry, tag, publishing=True)
            with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
                nightly.checked_index(self.SHA, (retry / nightly.SDK_INDEX).read_bytes(), allow_without_macos=False)

            self.assertTrue(nightly.recover_release_dir(retry, 1002, tag, publishing=True))
            self.assertFalse((retry / nightly.ATTACH_RECOVERY_ASSET).exists())
            nightly.checked_index(self.SHA, (retry / nightly.SDK_INDEX).read_bytes(), allow_without_macos=False)
            listed = {name for name, _ in nightly.sums_rows(tag, (retry / "SHA256SUMS").read_bytes())}
            self.assertTrue(set(nightly.SDK_MACOS_ARCHIVES) <= listed)
            nightly.verify_sums(retry, tag, publishing=True)

            store.fail_on_delete = None
            meta = [retry / nightly.SDK_INDEX, retry / "SHA256SUMS", retry / "SHA256SUMS.sig"]
            nightly.upload_release_by_id(1002, meta, expect_tag=tag, resume_recovery=True)

            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(1002))
            self.assertTrue({name for _, name in store.deleted}.isdisjoint(mac_bytes.keys()))
            final_dir = self.work / "sdk-pre3-final"
            nightly.download_release_by_id(1002, final_dir, expect_tag=tag)
            nightly.verify_sums(final_dir, tag, publishing=True)
            self.assertTrue(nightly.sdk_complete_meta(self.SHA))

    def test_game_pre_phase3_interruption_recovers_and_resumes(self):
        store = _FakeReleasesStore()
        tag = "nightly"
        also = "nightly-2026-12-20-aaaaaaa"
        store.add_release(2002, tag, draft=False, target_commitish=self.SHA)
        core_sdk_bytes = {name: f"core:{name}".encode() for name in nightly.SDK_CORE_ARCHIVES}
        mac_sdk_bytes = {name: f"macos:{name}".encode() for name in nightly.SDK_MACOS_ARCHIVES}
        old_sdk_idx = self.make_sdk_index(core_sdk_bytes)
        new_sdk_idx = self.make_sdk_index({**core_sdk_bytes, **mac_sdk_bytes})
        base_files = {
            "sunrise-linux-x86_64.tar.gz": b"linux-game",
            "sunrise-windows-x64.zip": b"win-game",
            "sunrise-server-linux-x86_64.tar.gz": b"linux-server",
            "sunrise-source.tar.gz": b"source-tar",
            "sunrise-release.json": json.dumps({"commit": self.SHA, "build": also}).encode(),
            nightly.SDK_INDEX: old_sdk_idx,
        }
        old_sums = self.make_sums(base_files)
        for name, data in base_files.items():
            store.put_asset(2002, name, data)
        store.put_asset(2002, "SHA256SUMS", old_sums)
        store.put_asset(2002, "SHA256SUMS.sig", self.sign(tag, old_sums))
        store.put_asset(2002, "SHA256SUMS.v2.sig", self.sign(also, old_sums))

        attach_dir = self.work / "game-pre3-attach"
        attach_dir.mkdir()
        new_files = {**base_files, nightly.SDK_INDEX: new_sdk_idx, "sunrise-macos-arm64.zip": b"macos-game-zip"}
        new_sums = self.make_sums(new_files)
        upload_map = {
            "sunrise-macos-arm64.zip": new_files["sunrise-macos-arm64.zip"],
            nightly.SDK_INDEX: new_sdk_idx,
            "SHA256SUMS": new_sums,
            "SHA256SUMS.sig": self.sign(tag, new_sums),
            "SHA256SUMS.v2.sig": self.sign(also, new_sums),
        }
        upload_paths = []
        for name, data in upload_map.items():
            p = attach_dir / name
            p.write_bytes(data)
            upload_paths.append(p)

        # Stop right after uploading WAL and before deleting/replacing sdk.json so old .sig and .v2.sig still verify.
        store.fail_on_delete = lambda aid, name: RuntimeError("drop before game sdk.json replace") if name == nightly.SDK_INDEX else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "drop before game sdk.json replace"):
                nightly.upload_release_by_id(2002, upload_paths, expect_tag=tag)

            retry = self.work / "game-pre3-retry"
            nightly.download_release_by_id(2002, retry, expect_tag=tag)
            nightly.verify_sums(retry, tag, publishing=True)
            nightly.verify_sums(retry, also, signature="SHA256SUMS.v2.sig", publishing=True)

            self.assertTrue(nightly.recover_release_dir(retry, 2002, tag, sign_for=tag, also_for=also, publishing=True))
            self.assertFalse((retry / nightly.ATTACH_RECOVERY_ASSET).exists())
            self.assertEqual((retry / nightly.SDK_INDEX).read_bytes(), new_sdk_idx)
            self.assertEqual((retry / "SHA256SUMS").read_bytes(), new_sums)
            self.assertEqual((retry / "SHA256SUMS.sig").read_bytes(), upload_map["SHA256SUMS.sig"])
            self.assertEqual((retry / "SHA256SUMS.v2.sig").read_bytes(), upload_map["SHA256SUMS.v2.sig"])

            # Two-pass attach-game sequence (sign_for first, then also_for) must also flag recovered on pass 1.
            retry_two_pass = self.work / "game-pre3-two-pass"
            nightly.download_release_by_id(2002, retry_two_pass, expect_tag=tag)
            saved_wal = (retry_two_pass / nightly.ATTACH_RECOVERY_ASSET).read_bytes()
            self.assertTrue(nightly.recover_release_dir(retry_two_pass, 2002, tag, sign_for=tag, publishing=True))
            (retry_two_pass / nightly.ATTACH_RECOVERY_ASSET).write_bytes(saved_wal)
            self.assertFalse(nightly.recover_release_dir(retry_two_pass, 2002, tag, sign_for=tag, also_for=also, publishing=True))

            store.fail_on_delete = None
            meta_paths = [retry / n for n in (nightly.SDK_INDEX, "SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.v2.sig")]
            nightly.upload_release_by_id(2002, meta_paths, expect_tag=tag, resume_recovery=True)

            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(2002))
            self.assertNotIn("sunrise-macos-arm64.zip", {name for _, name in store.deleted})
            final_dir = self.work / "game-pre3-final"
            nightly.download_release_by_id(2002, final_dir, expect_tag=tag)
            nightly.verify_sums(final_dir, tag, publishing=True)
            nightly.verify_sums(final_dir, also, signature="SHA256SUMS.v2.sig", publishing=True)
            listed = {name for name, _ in nightly.sums_rows(tag, (final_dir / "SHA256SUMS").read_bytes())}
            self.assertIn("sunrise-macos-arm64.zip", listed)
            nightly.checked_index(self.SHA, (final_dir / nightly.SDK_INDEX).read_bytes(), allow_without_macos=False)

    def test_zero_file_resume_cleanup_verifies_live_metadata_against_recovery_bundle(self):
        store = _FakeReleasesStore()
        tag, core_bytes = self.seed_core_sdk(store, release_id=3002)
        upload_paths, _ = self.prepare_full_sdk_upload(core_bytes, tag, self.work / "wal-safety")

        store.fail_on_delete = lambda aid, name: RuntimeError("transient WAL delete fail") if name == nightly.ATTACH_RECOVERY_ASSET else None
        with store.patch(keys=[self.public]), contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(RuntimeError, "transient WAL delete fail"):
                nightly.upload_release_by_id(3002, upload_paths, expect_tag=tag)
            store.fail_on_delete = None

            # Missing any metadata asset listed in the remote recovery bundle must fail closed and keep WAL.
            for name in ("SHA256SUMS", nightly.SDK_INDEX, "SHA256SUMS.sig"):
                entry = store.asset_by_name(3002, name)
                aid = entry["id"]
                with self.subTest(missing=name):
                    del store.releases[3002]["assets"][aid]
                    try:
                        with self.assertRaisesRegex(SystemExit, f"missing uploaded metadata asset {name}"):
                            nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
                        self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
                    finally:
                        store.releases[3002]["assets"][aid] = entry

            # Size mismatch (stale metadata) must fail closed and keep WAL.
            for name in ("SHA256SUMS", nightly.SDK_INDEX, "SHA256SUMS.sig"):
                entry = store.asset_by_name(3002, name)
                orig = entry["data"]
                with self.subTest(size_mismatch=name):
                    entry["data"] = b"stale"
                    try:
                        with self.assertRaisesRegex(SystemExit, f"asset {name} size"):
                            nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
                        self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
                    finally:
                        entry["data"] = orig

            # Same-size digest mismatch must fail closed and keep WAL.
            sums_entry = store.asset_by_name(3002, "SHA256SUMS")
            orig_sums = sums_entry["data"]
            flipped_sums = bytes([orig_sums[0] ^ 1]) + orig_sums[1:]
            sums_entry["data"] = flipped_sums
            try:
                with self.assertRaisesRegex(SystemExit, "asset SHA256SUMS digest"):
                    nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
                self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
            finally:
                sums_entry["data"] = orig_sums

            # Same-size byte mismatch when digest is absent must fail closed on download check and keep WAL.
            sig_entry = store.asset_by_name(3002, "SHA256SUMS.sig")
            orig_sig = sig_entry["data"]
            sig_entry["include_digest"] = False
            sig_entry["data"] = bytes([orig_sig[0] ^ 1]) + orig_sig[1:]
            try:
                with self.assertRaisesRegex(SystemExit, "bytes do not match recovery bundle"):
                    nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
                self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
            finally:
                sig_entry["include_digest"] = True
                sig_entry["data"] = orig_sig

            # Corrupted remote recovery bundle must fail closed and keep WAL.
            wal_entry = store.asset_by_name(3002, nightly.ATTACH_RECOVERY_ASSET)
            orig_wal = wal_entry["data"]
            bad_doc = json.loads(orig_wal.decode("utf-8"))
            bad_doc["tag"] = "sdk-" + "b" * 40
            wal_entry["data"] = json.dumps(bad_doc).encode("utf-8")
            try:
                with self.assertRaisesRegex(SystemExit, "recovery bundle tag"):
                    nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
                self.assertIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
            finally:
                wal_entry["data"] = orig_wal

            # Succeeds only once every live metadata file matches the remote recovery bundle byte-for-byte.
            nightly.upload_release_by_id(3002, [], expect_tag=tag, resume_recovery=True)
            self.assertNotIn(nightly.ATTACH_RECOVERY_ASSET, store.asset_names(3002))
            self.assertTrue(nightly.sdk_complete_meta(self.SHA))


@unittest.skipUnless(shutil.which("openssl"), "needs the runner's OpenSSL")
class RecoverReleaseDirTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.key, self.public = self.keypair("release")
        self.other_key, _ = self.keypair("other")

    def keypair(self, name):
        private = self.work / f"{name}.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(private)],
                       check=True, capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", str(private), "-pubout", "-outform", "DER"],
                             check=True, capture_output=True).stdout
        return private, base64.b64encode(der[-32:]).decode()

    def sign(self, tag, sums, key=None):
        msg = self.work / "msg"
        msg.write_bytes(f"horizon release {tag}\n".encode() + sums)
        sig = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(key or self.key), "-rawin", "-in", str(msg)],
                             check=True, capture_output=True).stdout
        return (base64.b64encode(sig).decode() + "\n").encode()

    @staticmethod
    def make_sums(files: dict[str, bytes]) -> bytes:
        return "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in sorted(files.items())).encode()

    def write_bundle(self, folder: Path, release_id: int, tag: str, meta: dict[str, bytes], *, version=1):
        doc = {
            "version": version,
            "release_id": release_id,
            "tag": tag,
            "files": {name: base64.b64encode(data).decode("ascii") for name, data in meta.items()},
        }
        (folder / nightly.ATTACH_RECOVERY_ASSET).write_text(json.dumps(doc), encoding="utf-8")

    def test_recovers_interrupted_sdk_and_game_phase3_uploads(self):
        # 1. SDK interrupted after sdk.json replaced (before SHA256SUMS / SHA256SUMS.sig replaced)
        sdk_tag = "sdk-" + "a" * 40
        sdk_dir = self.work / "sdk-crash"
        sdk_dir.mkdir()
        core_bin = b"linux-runtime-bytes"
        mac_bin = b"macos-runtime-bytes"
        old_sdk_json = b'{"assets":{"core":1}}'
        new_sdk_json = b'{"assets":{"core":1,"mac":2}}'
        old_sums = self.make_sums({"runtime-linux.tar.xz": core_bin, "sdk.json": old_sdk_json})
        old_sig = self.sign(sdk_tag, old_sums)
        new_sums = self.make_sums({
            "runtime-linux.tar.xz": core_bin,
            "runtime-aarch64-apple-darwin.tar.xz": mac_bin,
            "sdk.json": new_sdk_json,
        })
        new_sig = self.sign(sdk_tag, new_sums)

        (sdk_dir / "runtime-linux.tar.xz").write_bytes(core_bin)
        (sdk_dir / "runtime-aarch64-apple-darwin.tar.xz").write_bytes(mac_bin)
        (sdk_dir / "sdk.json").write_bytes(new_sdk_json)
        (sdk_dir / "SHA256SUMS").write_bytes(old_sums)
        (sdk_dir / "SHA256SUMS.sig").write_bytes(old_sig)
        self.write_bundle(sdk_dir, 401, sdk_tag, {
            "sdk.json": new_sdk_json,
            "SHA256SUMS": new_sums,
            "SHA256SUMS.sig": new_sig,
        })

        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                nightly.verify_sums(sdk_dir, sdk_tag, publishing=True)
            self.assertTrue(nightly.recover_release_dir(sdk_dir, 401, sdk_tag))
            self.assertFalse((sdk_dir / nightly.ATTACH_RECOVERY_ASSET).exists())
            self.assertEqual((sdk_dir / "SHA256SUMS").read_bytes(), new_sums)
            self.assertEqual((sdk_dir / "SHA256SUMS.sig").read_bytes(), new_sig)
            nightly.verify_sums(sdk_dir, sdk_tag, publishing=True)

            # Second call on clean dir returns False and unlinks any stale recovery file
            self.write_bundle(sdk_dir, 401, sdk_tag, {"SHA256SUMS": new_sums, "SHA256SUMS.sig": new_sig})
            self.assertFalse(nightly.recover_release_dir(sdk_dir, 401, sdk_tag))
            self.assertFalse((sdk_dir / nightly.ATTACH_RECOVERY_ASSET).exists())

        # 2. Game release interrupted mid-Phase-3 with both .sig and .v2.sig
        game_dir = self.work / "game-crash"
        game_dir.mkdir()
        linux_zip = b"linux-game"
        mac_zip = b"macos-game"
        rel_json = b'{"commit":"' + b"a" * 40 + b'","build":"nightly-2026-12-20-aaaaaaa"}'
        new_game_sums = self.make_sums({
            "sunrise-linux-x86_64.tar.gz": linux_zip,
            "sunrise-macos-arm64.zip": mac_zip,
            "sunrise-release.json": rel_json,
            "sdk.json": new_sdk_json,
        })
        v1_sig = self.sign("nightly", new_game_sums)
        v2_sig = self.sign("nightly-2026-12-20-aaaaaaa", new_game_sums)

        # Crash happened right after deleting old SHA256SUMS before uploading new SHA256SUMS
        (game_dir / "sunrise-linux-x86_64.tar.gz").write_bytes(linux_zip)
        (game_dir / "sunrise-macos-arm64.zip").write_bytes(mac_zip)
        (game_dir / "sunrise-release.json").write_bytes(rel_json)
        (game_dir / "sdk.json").write_bytes(new_sdk_json)
        self.write_bundle(game_dir, 402, "nightly", {
            "sdk.json": new_sdk_json,
            "SHA256SUMS": new_game_sums,
            "SHA256SUMS.sig": v1_sig,
            "SHA256SUMS.v2.sig": v2_sig,
        })

        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()), \
                contextlib.redirect_stdout(io.StringIO()) as out, \
                mock.patch("sys.argv", [
                    "nightly.py", "recover-release", str(game_dir),
                    "--release-id", "402", "--tag", "nightly",
                    "--sign-for", "nightly", "--also-for", "nightly-2026-12-20-aaaaaaa",
                    "--publishing",
                ]):
            nightly.main()
        self.assertEqual(out.getvalue().strip(), "recovered")
        self.assertFalse((game_dir / nightly.ATTACH_RECOVERY_ASSET).exists())
        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            nightly.verify_sums(game_dir, "nightly", publishing=True)
            nightly.verify_sums(game_dir, "nightly-2026-12-20-aaaaaaa", signature="SHA256SUMS.v2.sig", publishing=True)

        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()), \
                contextlib.redirect_stdout(io.StringIO()) as out, \
                mock.patch("sys.argv", [
                    "nightly.py", "recover-release", str(game_dir),
                    "--release-id", "402", "--tag", "nightly",
                    "--sign-for", "nightly", "--also-for", "nightly-2026-12-20-aaaaaaa",
                    "--publishing",
                ]):
            nightly.main()
        self.assertEqual(out.getvalue().strip(), "clean")

    def test_rejects_forged_mismatched_or_disallowed_recovery_bundles(self):
        tag = "nightly"
        also = "nightly-2026-12-20-aaaaaaa"
        base_bin = b"linux-game"
        good_sums = self.make_sums({"sunrise-linux-x86_64.tar.gz": base_bin, "sdk.json": b"{}"})
        good_v1 = self.sign(tag, good_sums)
        good_v2 = self.sign(also, good_sums)
        forged_v1 = self.sign(tag, good_sums, key=self.other_key)

        cases = [
            ("wrong_key", 500, tag, {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": forged_v1, "SHA256SUMS.v2.sig": good_v2}, 1, None),
            ("wrong_release_id", 999, tag, {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1, "SHA256SUMS.v2.sig": good_v2}, 1, None),
            ("wrong_tag", 500, "nightly-2026-12-19", {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1, "SHA256SUMS.v2.sig": good_v2}, 1, None),
            ("wrong_version", 500, tag, {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1, "SHA256SUMS.v2.sig": good_v2}, 2, None),
            ("disallowed_file", 500, tag, {"sunrise-linux-x86_64.tar.gz": base_bin, "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1, "SHA256SUMS.v2.sig": good_v2}, 1, None),
            ("missing_v2_sig", 500, tag, {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1}, 1, None),
            ("tampered_disk_binary", 500, tag, {"sdk.json": b"{}", "SHA256SUMS": good_sums, "SHA256SUMS.sig": good_v1, "SHA256SUMS.v2.sig": good_v2}, 1, b"corrupted"),
        ]
        for label, b_rel_id, b_tag, meta, version, disk_override in cases:
            with self.subTest(case=label):
                folder = self.work / f"bad-{label}"
                folder.mkdir()
                (folder / "sunrise-linux-x86_64.tar.gz").write_bytes(disk_override or base_bin)
                (folder / "sdk.json").write_bytes(b'{"broken":true}')
                (folder / "SHA256SUMS").write_bytes(b"0" * 64 + b"  sdk.json\n")
                (folder / "SHA256SUMS.sig").write_bytes(b"bad\n")
                self.write_bundle(folder, b_rel_id, b_tag, meta, version=version)
                with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                        contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit):
                        nightly.recover_release_dir(folder, 500, tag, sign_for=tag, also_for=also)
                self.assertEqual((folder / "sdk.json").read_bytes(), b'{"broken":true}')
                self.assertTrue((folder / nightly.ATTACH_RECOVERY_ASSET).exists())

        # Forged recovery bundle on an otherwise clean live folder must fail closed and stay untouched.
        clean_with_forged = self.work / "clean-with-forged"
        clean_with_forged.mkdir()
        (clean_with_forged / "sunrise-linux-x86_64.tar.gz").write_bytes(base_bin)
        (clean_with_forged / "sdk.json").write_bytes(b"{}")
        (clean_with_forged / "SHA256SUMS").write_bytes(good_sums)
        (clean_with_forged / "SHA256SUMS.sig").write_bytes(good_v1)
        (clean_with_forged / "SHA256SUMS.v2.sig").write_bytes(good_v2)
        self.write_bundle(clean_with_forged, 500, tag, {
            "sdk.json": b"{}",
            "SHA256SUMS": good_sums,
            "SHA256SUMS.sig": forged_v1,
            "SHA256SUMS.v2.sig": good_v2,
        })
        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(SystemExit, "recovery bundle failed verification"):
                nightly.recover_release_dir(clean_with_forged, 500, tag, sign_for=tag, also_for=also)
        self.assertTrue((clean_with_forged / nightly.ATTACH_RECOVERY_ASSET).exists())

        # Missing recovery bundle re-raises the original verification failure
        no_bundle = self.work / "no-bundle"
        no_bundle.mkdir()
        (no_bundle / "sdk.json").write_bytes(b'{"broken":true}')
        (no_bundle / "SHA256SUMS").write_bytes(good_sums)
        (no_bundle / "SHA256SUMS.sig").write_bytes(good_v1)
        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaisesRegex(SystemExit, "does not match its SHA256SUMS"):
                nightly.recover_release_dir(no_bundle, 500, tag, sign_for=tag)

        # Partial download recovery with --only (fetch-exporters flow)
        partial = self.work / "partial-only"
        partial.mkdir()
        (partial / "sunrise-linux-x86_64.tar.gz").write_bytes(base_bin)
        (partial / "SHA256SUMS").write_bytes(good_sums)
        (partial / "SHA256SUMS.sig").write_bytes(b"stale-sig\n")
        (partial / "SHA256SUMS.v2.sig").write_bytes(b"stale-sig\n")
        self.write_bundle(partial, 501, tag, {
            "sdk.json": b"{}",
            "SHA256SUMS": good_sums,
            "SHA256SUMS.sig": good_v1,
            "SHA256SUMS.v2.sig": good_v2,
        })
        with mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                contextlib.redirect_stderr(io.StringIO()):
            self.assertTrue(nightly.recover_release_dir(
                partial, 501, tag, sign_for=tag, also_for=also, only=("sunrise-linux-x86_64.tar.gz",),
            ))
            self.assertFalse((partial / nightly.ATTACH_RECOVERY_ASSET).exists())
            nightly.verify_sums(partial, tag, only=("sunrise-linux-x86_64.tar.gz",), publishing=True)
            nightly.verify_sums(partial, also, only=("sunrise-linux-x86_64.tar.gz",), signature="SHA256SUMS.v2.sig", publishing=True)


class MergeMacosSdkIndexTests(unittest.TestCase):
    SHA = "a" * 40

    @classmethod
    def make_doc(cls, archives, *, previous="1" * 40, notes=None, toolchain="1.88.0", overrides=None):
        assets = {}
        for name in archives:
            target = (
                "aarch64-apple-darwin" if "aarch64-apple-darwin" in name
                else "x86_64-pc-windows-gnu" if "x86_64-pc-windows-gnu" in name
                else "x86_64-unknown-linux-gnu" if "x86_64-unknown-linux-gnu" in name
                else None
            )
            kind = name.split("-", 1)[0]
            record = {
                "kind": kind,
                "codec": "xz" if name.endswith(".tar.xz") else "json",
                "sha256": hashlib.sha256(name.encode()).hexdigest(),
                "size": 1000 + len(name),
            }
            if target:
                record["target"] = target
            assets[name] = record
        if overrides:
            assets.update(overrides)
        return {
            "schema": 1,
            "package_format": nightly.package_format(),
            "build": {"commit": cls.SHA, "date": "2026-12-20"},
            "toolchain": toolchain,
            "content_api": "26.3",
            "surface": {
                "hash": "abc123",
                "previous": previous,
                "source": "additive",
                "changes": ["hook:tick"],
                "notes": [{"ids": ["hook:tick"], "why": "original note"}] if notes is None else notes,
            },
            "mixins": {"rev": "f" * 40},
            "assets": assets,
        }

    def test_merge_preserves_metadata_adds_macos_and_passes_sdk_index_match(self):
        existing_doc = self.make_doc(nightly.SDK_CORE_ARCHIVES, previous="1" * 40, toolchain="1.88.0")
        generated_doc = self.make_doc(
            nightly.SDK_ARCHIVES,
            previous="2" * 40,
            notes=[{"ids": ["hook:other"], "why": "drifted note"}],
            toolchain="1.89.0",
        )
        existing_bytes = (json.dumps(existing_doc, indent=2) + "\n").encode("utf-8")
        generated_bytes = (json.dumps(generated_doc, indent=2) + "\n").encode("utf-8")

        merged_bytes = nightly.merge_macos_sdk_index(self.SHA, existing_bytes, generated_bytes)
        merged = json.loads(merged_bytes)

        self.assertEqual(merged["surface"], existing_doc["surface"])
        self.assertEqual(merged["toolchain"], "1.88.0")
        self.assertEqual(merged["mixins"], existing_doc["mixins"])
        self.assertEqual(list(merged["assets"].keys()), sorted(nightly.SDK_ARCHIVES))
        for name in nightly.SDK_MACOS_ARCHIVES:
            self.assertEqual(merged["assets"][name], generated_doc["assets"][name])
            for key in ("kind", "codec", "target", "sha256", "size"):
                self.assertIn(key, merged["assets"][name])
        nightly.checked_index(self.SHA, merged_bytes, allow_without_macos=False)
        nightly.sdk_index_match(self.SHA, existing_bytes, merged_bytes, allow_without_macos=True)

        # CLI wiring
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            ex_p, gen_p, out_p = t / "existing.json", t / "generated.json", t / "out.json"
            ex_p.write_bytes(existing_bytes)
            gen_p.write_bytes(generated_bytes)
            with mock.patch("sys.argv", ["nightly.py", "merge-macos-index", self.SHA, str(ex_p), str(gen_p), str(out_p)]):
                nightly.main()
            self.assertEqual(out_p.read_bytes(), merged_bytes)

    def test_merge_rejects_altered_core_asset_or_incomplete_generated(self):
        existing_bytes = json.dumps(self.make_doc(nightly.SDK_CORE_ARCHIVES)).encode("utf-8")
        altered_core = json.dumps(self.make_doc(
            nightly.SDK_ARCHIVES,
            overrides={nightly.SDK_CORE_ARCHIVES[0]: {"kind": "runtime", "codec": "xz", "sha256": "0" * 64, "size": 9}},
        )).encode("utf-8")
        with self.assertRaisesRegex(SystemExit, "altered existing asset entry"):
            nightly.merge_macos_sdk_index(self.SHA, existing_bytes, altered_core)

        incomplete_gen = json.dumps(self.make_doc(nightly.SDK_CORE_ARCHIVES)).encode("utf-8")
        with self.assertRaisesRegex(SystemExit, "aarch64-apple-darwin"):
            nightly.merge_macos_sdk_index(self.SHA, existing_bytes, incomplete_gen)


class VerifyRetainedTests(unittest.TestCase):
    def test_verify_retained_passes_on_match_and_fails_on_tamper_or_missing(self):
        with tempfile.TemporaryDirectory() as tmp:
            existing = Path(tmp) / "existing"
            dist = Path(tmp) / "dist"
            existing.mkdir()
            dist.mkdir()
            files = {
                "runtime-x86_64-unknown-linux-gnu.tar.xz": b"linux-runtime",
                "surface.json": b'{"schema":3}',
                "sdk.json": b'{"old":true}',
            }
            for name, data in files.items():
                (existing / name).write_bytes(data)
            sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in files.items())
            (existing / "SHA256SUMS").write_text(sums)
            (existing / "SHA256SUMS.sig").write_text("sig\n")

            # Dist has identical retained binaries, updated sdk.json, plus new macOS archive
            (dist / "runtime-x86_64-unknown-linux-gnu.tar.xz").write_bytes(b"linux-runtime")
            (dist / "surface.json").write_bytes(b'{"schema":3}')
            (dist / "sdk.json").write_bytes(b'{"new":true}')
            (dist / "tool-aarch64-apple-darwin.tar.xz").write_bytes(b"mac-tool")

            nightly.verify_retained(existing, dist, [])
            nightly.verify_retained(existing, dist, ["surface.json"])

            # Tamper a retained file
            (dist / "surface.json").write_bytes(b'{"schema":4}')
            with self.assertRaisesRegex(SystemExit, "retained file surface.json changed"):
                nightly.verify_retained(existing, dist, [])

            # Missing retained file
            (dist / "surface.json").unlink()
            with self.assertRaisesRegex(SystemExit, "missing from dist dir: surface.json"):
                nightly.verify_retained(existing, dist, [])

            # CLI wiring
            (dist / "surface.json").write_bytes(b'{"schema":3}')
            with mock.patch("sys.argv", ["nightly.py", "verify-retained", str(existing), str(dist)]):
                nightly.main()


class WorkflowPolicyTests(unittest.TestCase):
    @staticmethod
    def load(name):
        return yaml.load((WORKFLOWS / name).read_text(), Loader=yaml.BaseLoader)

    @staticmethod
    def step_index(steps, predicate):
        return next((i for i, step in enumerate(steps) if predicate(step)), None)

    def test_no_break_glass_environments_or_inputs_in_workflows(self):
        for path in sorted(WORKFLOWS.glob("*.yml")):
            text = path.read_text()
            with self.subTest(workflow=path.name):
                self.assertNotIn("break-glass-umceko", text)
                self.assertNotIn("break-glass-aria", text)
                wf = yaml.load(text, Loader=yaml.BaseLoader)
                on_block = wf.get("on", wf.get(True, {}))
                inputs = (on_block.get("workflow_dispatch") or {}).get("inputs") or {}
                self.assertNotIn("break_glass", inputs)

    def test_nightly_build_decouple_and_stable_publish_rules(self):
        wf = self.load("nightly-build.yml")
        jobs = wf["jobs"]

        self.assertIn("attach_ref", jobs["pick"]["outputs"])
        pick_steps = jobs["pick"]["steps"]
        pick_step = next(s for s in pick_steps if s.get("id") == "pick")
        self.assertIn("SUNRISE_DECOUPLE_MACOS", pick_step.get("env", {}))
        pick_sdk_index = next(s for s in pick_steps if "nightly.py sdk-index" in s.get("run", ""))
        self.assertIn("SUNRISE_DECOUPLE_MACOS", pick_sdk_index.get("env", {}))

        sdk_index_steps = jobs["sdk-index"]["steps"]
        sdk_index_step = next(s for s in sdk_index_steps if "nightly.py sdk-index" in s.get("run", ""))
        self.assertIn("SUNRISE_DECOUPLE_MACOS", sdk_index_step.get("env", {}))

        publish_job = jobs["publish"]
        self.assertGreaterEqual(int(publish_job["timeout-minutes"]), 45)
        publish_concurrency = publish_job.get("concurrency")
        self.assertIsInstance(publish_concurrency, dict)
        self.assertIn("nightly-release-write", str(publish_concurrency.get("group", "")))
        self.assertEqual(str(publish_concurrency.get("cancel-in-progress")).lower(), "false")
        self.assertEqual(str(publish_concurrency.get("queue", "")), "max")
        publish_steps = publish_job["steps"]
        stable_publish = next(
            s for s in publish_steps if "Publish as the stable release" in s.get("name", "")
        )
        self.assertIn("SUNRISE_DECOUPLE_MACOS", stable_publish.get("env", {}))
        rustup_idx = self.step_index(
            publish_steps, lambda s: "tools/ci/rustup_install.sh" in s.get("run", "")
        )
        mod_api_idx = self.step_index(
            publish_steps, lambda s: "nightly.py stable-mod-api" in s.get("run", "")
        )
        self.assertIsNotNone(rustup_idx)
        self.assertIsNotNone(mod_api_idx)
        self.assertLess(rustup_idx, mod_api_idx)

        self.assertNotIn("stable", jobs["build"]["with"]["include_macos"])
        sign_step = next(
            s for s in jobs["sign"]["steps"]
            if any("DECOUPLE_MACOS" in k for k in s.get("env", {}))
        )
        decouple_val = next(v for k, v in sign_step["env"].items() if "DECOUPLE_MACOS" in k)
        self.assertNotIn("stable", decouple_val)
        self.assertIn("'on'", decouple_val)
        self.assertIn("'off'", decouple_val)
        dispatch = jobs["dispatch-macos"]
        self.assertNotIn("stable", dispatch.get("if", ""))
        dispatch_step = dispatch["steps"][0]
        self.assertIn("needs.pick.outputs.attach_ref", json.dumps(dispatch_step))
        self.assertIn('--ref "$ATTACH_REF"', dispatch_step["run"])

    def test_daily_dispatch_macos_sdk_and_paused_retry_rules(self):
        wf = self.load("daily.yml")
        commit_step = next(s for s in wf["jobs"]["resolve"]["steps"] if s.get("id") == "commit")
        decouple_env = commit_step.get("env", {}).get("SUNRISE_DECOUPLE_MACOS", "")
        self.assertIn("'on'", decouple_env)
        self.assertIn("'off'", decouple_env)
        commit_run = commit_step["run"]
        self.assertIn("nightly.py sdk-ready", commit_run)
        self.assertRegex(commit_run, r"green\s+\$sha")
        self.assertIn("RELEASES_PAUSED", commit_step.get("env", {}))

        job = wf["jobs"]["dispatch-macos-sdk"]
        self.assertIn("needs.sdk-publish.outputs.published == 'true'", job["if"])
        run = job["steps"][0]["run"]
        self.assertIn('--ref "$BRANCH"', run)
        self.assertNotIn("--ref main", run)

        green_job = wf["jobs"]["green"]
        green_steps_text = json.dumps(green_job["steps"])
        self.assertIn("needs.sdk-publish.outputs.published", green_steps_text)
        self.assertIn("paused", green_steps_text.lower())
        self.assertNotIn("needs.sdk-publish.outputs.published", green_job.get("if", ""))

    def test_macos_attach_branch_aware_and_security_rules(self):
        text = (WORKFLOWS / "macos-attach.yml").read_text()
        self.assertNotIn("github.ref == 'refs/heads/main'", text)
        self.assertNotIn("refs/remotes/origin/main", text)
        self.assertIn("refs/remotes/origin/$BRANCH", text)

        wf = self.load("macos-attach.yml")
        on_block = wf.get("on", wf.get(True, {}))
        self.assertIn("stable", on_block["workflow_dispatch"]["inputs"]["kind"]["options"])

        jobs = wf["jobs"]
        auth_text = json.dumps(jobs["authorize"])
        self.assertIn("tools/release_train.py authorize", auth_text)

        self.assertIn("fetch-sdk-existing", jobs)
        fetch_sdk_checkouts = [
            s for s in jobs["fetch-sdk-existing"]["steps"] if str(s.get("uses", "")).startswith("actions/checkout@")
        ]
        self.assertTrue(
            any("sparse-checkout" in (s.get("with") or {}) for s in fetch_sdk_checkouts),
            "fetch-sdk-existing must use trusted sparse checkout",
        )
        self.assertIn("recover-release", json.dumps(jobs["fetch-sdk-existing"]))

        index_sdk = jobs["index-sdk-macos"]
        self.assertEqual((index_sdk.get("permissions") or {}).get("contents"), "read")
        wf_tools_checkout = next(
            (s for s in index_sdk["steps"]
             if str(s.get("uses", "")).startswith("actions/checkout@")
             and (s.get("with") or {}).get("path") == "workflow-tools"),
            None,
        )
        self.assertIsNotNone(wf_tools_checkout)
        self.assertEqual(str((wf_tools_checkout.get("with") or {}).get("fetch-depth")), "0")
        self.assertNotIn("sdk-previous", text)
        self.assertNotIn("surface-diff", text)

        attach_sdk = jobs["attach-sdk"]
        env_name = attach_sdk["environment"]["name"] if isinstance(attach_sdk["environment"], dict) else attach_sdk["environment"]
        self.assertEqual(env_name, "release")
        for step in attach_sdk["steps"]:
            self.assertNotIn("cargo", step.get("run", ""))
        attach_sdk_text = json.dumps(attach_sdk)
        self.assertIn("verify-sums", attach_sdk_text)
        self.assertIn("recover-release", attach_sdk_text)
        self.assertIn("merge-macos-index", json.dumps(index_sdk) + attach_sdk_text)
        self.assertIn("existing", attach_sdk_text)
        self.assertIn("download-release-by-id", attach_sdk_text)
        self.assertIn("upload-release-by-id", attach_sdk_text)
        self.assertIn("--resume-recovery", attach_sdk_text)
        self.assertIn("verify-retained", attach_sdk_text)
        self.assertIn("RELEASES_PAUSED", attach_sdk_text)

        attach_game = jobs["attach-game"]
        attach_game_text = json.dumps(attach_game)
        self.assertIn("nightly.py sdk-index", attach_game_text)
        self.assertIn("verify-sums", attach_game_text)
        self.assertIn("recover-release", attach_game_text)
        self.assertIn("existing", attach_game_text)
        self.assertIn("download-release-by-id", attach_game_text)
        self.assertIn("upload-release-by-id", attach_game_text)
        self.assertIn("--resume-recovery", attach_game_text)
        self.assertIn("--label", attach_game_text)
        self.assertIn("sunrise-macos-arm64.zip=", attach_game_text)
        self.assertIn("macOS on Apple silicon", attach_game_text)
        self.assertIn("RELEASES_PAUSED", attach_game_text)
        attach_game_concurrency = attach_game.get("concurrency")
        self.assertIsInstance(attach_game_concurrency, dict)
        self.assertIn("nightly-release-write", str(attach_game_concurrency.get("group", "")))
        self.assertNotIn("nightly-build", str(attach_game_concurrency.get("group", "")))
        self.assertEqual(str(attach_game_concurrency.get("cancel-in-progress")).lower(), "false")
        self.assertEqual(str(attach_game_concurrency.get("queue", "")), "max")
        self.assertRegex(attach_game_text, r"sunrise-release\.json.*\.build|\.build.*sunrise-release\.json")

    def test_sdk_publish_and_promote_dev_guards(self):
        sdk_wf = self.load("sdk-publish.yml")
        sdk_on = sdk_wf.get("on", sdk_wf.get(True, {}))
        self.assertIn("published", sdk_on["workflow_call"]["outputs"])
        sdk_book_if = sdk_wf["jobs"]["book"]["if"]
        self.assertIn("needs.authorize.outputs.branch == 'main'", sdk_book_if)
        self.assertNotIn("github.ref", sdk_book_if)
        sdk_auth_out = sdk_wf["jobs"]["authorize"]["outputs"]["publish"]
        self.assertIn("vars.RELEASES_PAUSED != '1'", sdk_auth_out)

        promote_wf = self.load("promote-dev.yml")
        promote_book_if = promote_wf["jobs"]["book"]["if"]
        self.assertIn("github.ref == 'refs/heads/main'", promote_book_if)
        promote_text = (WORKFLOWS / "promote-dev.yml").read_text()
        self.assertRegex(promote_text, r'RELEASES_PAUSED[^=\n]*==\s*["\']?1')
        self.assertIn("nightly.py sdk-index-match", promote_text)
        self.assertNotRegex(promote_text, r"\bcmp\b[^\n]*sdk\.json")

    def test_prebuilt_game_build_macos_uses_signed_sdk_complete_meta(self):
        wf = self.load("prebuilt-game-build.yml")
        release_step = next(s for s in wf["jobs"]["fresh"]["steps"] if s.get("id") == "release")
        run = release_step["run"]
        self.assertIn("nightly.py sdk-complete-meta", run)
        self.assertNotIn("grep -qx", run)

    def test_nightly_and_stable_publish_enforce_releases_paused_while_dev_draft_stays_open(self):
        wf = self.load("nightly-build.yml")
        steps = wf["jobs"]["publish"]["steps"]
        nightly_step = next(s for s in steps if s.get("name") == "Publish as the `nightly` pre-release")
        dev_step = next(s for s in steps if s.get("name") == "Publish as the dev-<date>-<short> pre-release")
        stable_step = next(s for s in steps if s.get("name") == "Publish as the stable release <target>-<semver>")

        self.assertIn("RELEASES_PAUSED", nightly_step.get("env", {}))
        self.assertIn("FORCE", nightly_step.get("env", {}))
        self.assertIn('RELEASES_PAUSED:-}" == "1"', nightly_step["run"])
        self.assertIn("RELEASES_PAUSED", stable_step.get("env", {}))
        self.assertIn('RELEASES_PAUSED:-}" == "1"', stable_step["run"])
        self.assertNotIn("RELEASES_PAUSED", dev_step.get("env", {}))
        self.assertIn("--draft", dev_step["run"])

        # F33: release.yml forwards inputs.force to nightly-build.yml so forced Nightlies work during pause
        release_wf = self.load("release.yml")
        release_nightly_step = release_wf["jobs"]["nightly"]["steps"][0]
        self.assertEqual(release_nightly_step["env"].get("FORCE"), "${{ inputs.force && 'true' || 'false' }}")
        self.assertIn('-f force="$FORCE"', release_nightly_step["run"])

        # F34: pick step distinguishes explicit inputs.force from implicit dry-run FORCE
        pick_step = next(s for s in wf["jobs"]["pick"]["steps"] if s.get("id") == "pick")
        self.assertEqual(pick_step["env"].get("EXPLICIT_FORCE"), "${{ inputs.force && 'yes' || '' }}")

        # F32 runtime checks: pick(force=False), rotate(), and reserve_stable_tag() refuse RELEASES_PAUSED=1
        with mock.patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/nightly/26.3",
            "GITHUB_REPOSITORY": "sunrise-org/sunrise",
            "DRY_RUN": "false",
            "RELEASES_PAUSED": "1",
            "FORCE": "",
            "EXPLICIT_FORCE": "",
        }, clear=False):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf), self.assertRaises(SystemExit) as cm:
                nightly.pick(force=False)
            self.assertEqual(cm.exception.code, 1)
            self.assertIn("RELEASES_PAUSED", buf.getvalue())
            with self.assertRaisesRegex(SystemExit, "RELEASES_PAUSED=1"):
                nightly.rotate()

        # F34 runtime check: dry run with implicit force=True + EXPLICIT_FORCE="" emits pause warning
        with mock.patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/nightly/26.3",
            "GITHUB_REPOSITORY": "sunrise-org/sunrise",
            "DRY_RUN": "true",
            "RELEASES_PAUSED": "1",
            "FORCE": "yes",
            "EXPLICIT_FORCE": "",
        }, clear=False), mock.patch.object(nightly, "git", side_effect=RuntimeError("stop-after-warn")):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf), self.assertRaisesRegex(RuntimeError, "stop-after-warn"):
                nightly.pick(force=True)
            self.assertIn("::warning::RELEASES_PAUSED is set", buf.getvalue())

        # Explicit FORCE=yes overrides RELEASES_PAUSED=1 on Nightly rotation
        with mock.patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/nightly/26.3",
            "GITHUB_REPOSITORY": "sunrise-org/sunrise",
            "RELEASES_PAUSED": "1",
            "FORCE": "yes",
        }, clear=False), mock.patch.object(nightly, "gh", return_value="") as mock_gh:
            nightly.rotate()
            mock_gh.assert_called_once()

        with mock.patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/release/26.3",
            "GITHUB_REPOSITORY": "sunrise-org/sunrise",
            "RELEASES_PAUSED": "1",
        }, clear=False):
            with self.assertRaisesRegex(SystemExit, "RELEASES_PAUSED=1"):
                nightly.reserve_stable_tag("a" * 40, "26.3-0.1.0")


@unittest.skipUnless(shutil.which("openssl"), "needs the runner's OpenSSL")
class VerifySumsTests(unittest.TestCase):
    """verify_sums: a release folder checked as launchers check it, with OpenSSL and no code of the checkout."""

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.key, self.public = self.keypair("release")
        _, self.other = self.keypair("other")

    def keypair(self, name):
        private = self.work / f"{name}.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(private)], check=True,
                       capture_output=True)
        der = subprocess.run(["openssl", "pkey", "-in", str(private), "-pubout", "-outform", "DER"], check=True,
                             capture_output=True).stdout
        return private, base64.b64encode(der[-32:]).decode()

    def signature(self, tag, sums, key=None):
        """The base64 signature of `sums` for `tag`, as sign_release.sh writes it."""
        message = self.work / "message"
        message.write_bytes(f"horizon release {tag}\n".encode() + sums)
        signature = subprocess.run(["openssl", "pkeyutl", "-sign", "-inkey", str(key or self.key), "-rawin", "-in",
                                    str(message)], check=True, capture_output=True).stdout
        return base64.b64encode(signature).decode()

    def release(self, tag, files, signed_for=None, key=None, sums=None):
        """A folder with `files`, their SHA256SUMS (or `sums`), and SHA256SUMS.sig signed for `signed_for` (default
        `tag`)."""
        folder = self.work / f"release-{len(list(self.work.glob('release-*')))}"
        folder.mkdir()
        for name, data in files.items():
            (folder / name).write_bytes(data)
        if sums is None:
            sums = "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in files.items()).encode()
        (folder / "SHA256SUMS").write_bytes(sums)
        (folder / "SHA256SUMS.sig").write_text(self.signature(signed_for or tag, sums, key) + "\n")
        return folder

    def verify(self, folder, tag, **kwargs):
        with contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
            nightly.verify_sums(folder, tag, **{"keys": [self.public], **kwargs})
        self.assertEqual(out.getvalue(), "", "stdout is its callers' result")

    def test_a_folder_signed_for_its_tag_by_a_release_key_passes(self):
        files = {"sdk.json": b"index", "surface.json": b"surface"}
        folder = self.release("26.3-0.1.0", files)
        self.verify(folder, "26.3-0.1.0")
        self.verify(folder, "26.3-0.1.0", only=["sdk.json"])
        self.verify(folder, "26.3-0.1.0", keys=[self.other, self.public])

    def test_a_tampered_folder_another_tag_or_another_key_refuses(self):
        files = {"sdk.json": b"index", "surface.json": b"surface"}
        folder = self.release("26.3-0.1.0", files)
        cases = (("26.3-0.1.1", {}, "isn't signed for `horizon release 26.3-0.1.1`"),
                 ("26.3-0.1.0", {"keys": [self.other]}, "isn't signed"),
                 ("26.3-0.1.0", {"only": ["missing.json"]}, "missing.json is not in 26.3-0.1.0's SHA256SUMS"),
                 ("26.3-0.1.0", {"keys": []}, "no key to check the signature with"),
                 ("26.3-0.1.0", {"signature": "SHA256SUMS.v2.sig"}, "has no SHA256SUMS.v2.sig"))
        for tag, kwargs, error in cases:
            with self.subTest(error=error), self.assertRaisesRegex(SystemExit, error):
                self.verify(folder, tag, **kwargs)
        # A file changed after signing: the signed list holds, its bytes don't.
        (folder / "surface.json").write_bytes(b"tampered")
        with self.assertRaisesRegex(SystemExit, "26.3-0.1.0's surface.json does not match its SHA256SUMS"):
            self.verify(folder, "26.3-0.1.0")
        self.verify(folder, "26.3-0.1.0", only=["sdk.json"])
        # A list rewritten after signing: the signature no longer covers it.
        sums = (folder / "SHA256SUMS").read_text().replace(hashlib.sha256(b"surface").hexdigest(),
                                                           hashlib.sha256(b"tampered").hexdigest())
        (folder / "SHA256SUMS").write_text(sums)
        with self.assertRaisesRegex(SystemExit, "isn't signed"):
            self.verify(folder, "26.3-0.1.0")

    def test_checksum_rows_are_read_as_the_native_verifier_reads_them(self):
        # Every list here is signed: only its format decides.
        a = hashlib.sha256(b"a").hexdigest()
        for sums in (f"{a}  a.tar.gz\n", f"{a} *a.tar.gz\n", f"{a} a.tar.gz\n", f"{a.upper()}  a.tar.gz\r\n",
                     f"\n{a}  a.tar.gz\n  \n"):
            with self.subTest(sums=sums):
                self.verify(self.release("26.3-0.1.0", {"a.tar.gz": b"a"}, sums=sums.encode()), "26.3-0.1.0")
        for sums, error in ((b"not a row\n", "row 'not a row' is not"),
                            (f"{a[1:]}  a.tar.gz\n".encode(), "is not `<sha256>  <file>`"),
                            (f"{a}\ta.tar.gz\n".encode(), "is not `<sha256>  <file>`"),
                            (f"{a}  \n".encode(), "is not `<sha256>  <file>`"),
                            (f"{a}  ../a.tar.gz\n".encode(), "row .*\\.\\./a.tar.gz.* is not"),
                            (f"{a}  sub\\a.tar.gz\n".encode(), "is not `<sha256>  <file>`"),
                            (f"{a}  ..\n".encode(), "is not `<sha256>  <file>`"),
                            (f"{a}  a\xff.tar.gz\n".encode("latin-1"), "is not UTF-8 text"),
                            # One marker is stripped, not two: the file ` a.tar.gz` is not in the folder.
                            (f"{a}   a.tar.gz\n".encode(), "No such file"),
                            # A bare carriage return ends no line: here it is part of the file's name.
                            (f"{a}  a.tar.gz\r".encode(), "No such file"),
                            (f"\n \n".encode(), "lists no file"),
                            # Rust's trim keeps U+001F, so this line is a row, and no row.
                            (f"{a}  a.tar.gz\n\x1f\n".encode(), "is not `<sha256>  <file>`"),
                            # A repeated name is checked against each of its rows.
                            (f"{a}  a.tar.gz\n{'0' * 64}  a.tar.gz\n".encode(), "a.tar.gz does not match")):
            with self.subTest(sums=sums), self.assertRaisesRegex((SystemExit, FileNotFoundError), error):
                self.verify(self.release("26.3-0.1.0", {"a.tar.gz": b"a"}, sums=sums), "26.3-0.1.0")

    def test_one_signature_line_that_verifies_is_enough_as_for_the_native_verifier(self):
        folder = self.release("26.3-0.1.0", {"a.tar.gz": b"a"})
        good = (folder / "SHA256SUMS.sig").read_text().strip()
        other = self.signature("26.3-0.1.1", (folder / "SHA256SUMS").read_bytes())
        for text in (f"not-base64!\n{good}\n", f"{other}\n{good}\n", f"  {good}\r\n", f"{good}"):
            with self.subTest(text=text):
                (folder / "SHA256SUMS.sig").write_text(text)
                self.verify(folder, "26.3-0.1.0")
        # Two signatures on one line, or the good one with the unused bits of its last digit set (the same bytes,
        # which the native verifier's strict decoder refuses), are not signed.
        alphabet = string.ascii_uppercase + string.ascii_lowercase + string.digits + "+/"
        loose = good[:-3] + alphabet[alphabet.index(good[-3]) ^ 1] + good[-2:]
        self.assertEqual(base64.b64decode(loose), base64.b64decode(good))
        for text in (f"{other} {good}\n", f"{loose}\n", "not-base64!\n", f"{other}\r{good}\n", f"\x1c{good}\n"):
            with self.subTest(text=text), self.assertRaisesRegex(SystemExit, "isn't signed"):
                (folder / "SHA256SUMS.sig").write_text(text)
                self.verify(folder, "26.3-0.1.0")
        for name in ("../SHA256SUMS.sig", ".", "..", ""):
            with self.subTest(signature=name), self.assertRaisesRegex(SystemExit, "names a file of the folder"):
                self.verify(folder, "26.3-0.1.0", signature=name)

    def test_sdk_previous_prints_only_the_build_it_found(self):
        # sdk-publish.yml reads its stdout as one SHA: the verifier's own report goes to stderr. The release is a
        # real signed one, checked by the real verifier; only the download and main's keys are stubbed.
        build = "b" * 40
        published = self.release(f"sdk-{build}", {nightly.SDK_SURFACE: b'{"schema": 3}'})

        def download(*args):
            self.assertEqual(args[:3], ("release", "download", f"sdk-{build}"))
            directory = Path(args[args.index("--dir") + 1])
            for path in published.iterdir():
                shutil.copy(path, directory / path.name)
        with mock.patch.object(nightly, "previous_sdk", return_value=build), \
                mock.patch.object(nightly, "gh", side_effect=download), \
                mock.patch.object(nightly, "release_keys", return_value=[self.public]), \
                mock.patch("sys.argv", ["nightly.py", "sdk-previous", "c" * 40, str(self.work / "previous.json")]), \
                contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
            nightly.main()
        self.assertEqual(out.getvalue(), build + "\n")
        self.assertEqual((self.work / "previous.json").read_bytes(), b'{"schema": 3}')

    def test_publishing_before_any_key_warns_and_unsigned_never_passes_once_one_is_listed(self):
        folder = self.release("nightly", {"a.tar.gz": b"a"})
        (folder / "SHA256SUMS.sig").unlink()
        with contextlib.redirect_stderr(io.StringIO()) as out:
            nightly.verify_sums(folder, "nightly", keys=[], publishing=True)
        self.assertIn("::warning::nightly: published with SHA256SUMS but unsigned", out.getvalue())
        with self.assertRaisesRegex(SystemExit, "has no SHA256SUMS.sig"):
            self.verify(folder, "nightly", publishing=True)
        # Only Sunrise's own releases: a fork has no keys either, and publishes nothing unchecked, signed or not.
        signed = self.release("nightly", {"a.tar.gz": b"a"})
        for release in (folder, signed):
            with self.subTest(release=release.name), \
                    mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "someone/sunrise"}), \
                    self.assertRaisesRegex(SystemExit, "has no SHA256SUMS.sig|no key to check"):
                nightly.verify_sums(release, "nightly", keys=[], publishing=True)
        with mock.patch.dict(nightly.os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}), \
                contextlib.redirect_stderr(io.StringIO()) as out:
            nightly.verify_sums(signed, "nightly", keys=[], publishing=True)
        self.assertIn("signed, but release-keys.txt lists no key yet", out.getvalue())

    def test_the_keys_are_mains_never_the_checkouts(self):
        origin, clone = self.work / "origin", self.work / "clone"
        env = isolated_git_env()
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", str(origin)], env=env, check=True)
        subprocess.run(["git", "clone", "-q", str(origin), str(clone)], env=env, check=True, capture_output=True)
        keys = clone / nightly.KEYS_FILE
        keys.parent.mkdir(parents=True)
        keys.write_text(f"# main's\n{self.public}\n")
        for command in (["add", "-A"], ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit", "-q", "-m",
                                        "keys"], ["push", "-q", "origin", "main"]):
            subprocess.run(["git", *command], cwd=clone, env=env, check=True)
        keys.write_text(f"{self.public}\n{self.other}\n")  # a candidate's own copy adds a key
        with mock.patch.object(nightly, "REPOSITORY", clone), \
                mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}):
            self.assertEqual(nightly.release_keys(), [self.public])
        with mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "someone/fork"}):
            self.assertEqual(nightly.release_keys(), [], "another repository's releases are trusted by no key")
        # A line the native verifier can't read makes launchers trust no key at all: refused, never skipped. Its
        # whitespace and comments are read as it reads them.
        alphabet = string.ascii_uppercase + string.ascii_lowercase + string.digits + "+/"
        loose = self.public[:-2] + alphabet[alphabet.index(self.public[-2]) ^ 1] + "="  # an unused bit set
        for text, keys in ((f" {self.public}\u3000\r\n\n# a comment\n", [self.public]),
                           (f"{self.public}\nnot-a-key\n", None), (f"{self.public[:-4]}\n", None),
                           (f"{base64.b64encode(bytes(31)).decode()}\n", None), (f"{loose}\n", None),
                           (f"\x1c{self.public}\n", None),
                           # A bare carriage return ends no line for the native reader: one line, and no key.
                           (f"{self.public}\r{self.public}\n", None)):
            subprocess.run(["git", "checkout", "-q", "main"], cwd=clone, env=env, check=True)
            keys_file = clone / nightly.KEYS_FILE
            keys_file.write_text(text)
            for command in (["add", "-A"], ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "commit",
                                            "-q", "--allow-empty", "-m", "keys"], ["push", "-q", "origin", "main"]):
                subprocess.run(["git", *command], cwd=clone, env=env, check=True)
            with self.subTest(text=text), mock.patch.object(nightly, "REPOSITORY", clone), \
                    mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "sunrise-org/sunrise"}):
                if keys:
                    self.assertEqual(nightly.release_keys(), keys)
                else:
                    with self.assertRaisesRegex(SystemExit, "is no Ed25519 public key"):
                        nightly.release_keys()


class SdkBodyTests(unittest.TestCase):
    def index(self, previous="p" * 40, changes=(), notes=(), source="breaking"):
        surface = {"hash": "h"}
        if previous:
            surface.update(previous=previous, source=source, changes=list(changes), notes=list(notes))
        return {"build": {"commit": "c" * 40}, "surface": surface}

    @staticmethod
    def surface(**versions):
        return {"schema": 3, "hooks": [{"id": f"hook:{name}", "version": version} for name, version in versions.items()]}

    def test_hook_versions_come_from_the_two_surfaces(self):
        before = self.surface(tick=1, fall=2, gone=3, same=4)
        after = self.surface(tick=2, fall=2, same=4, added=1)
        self.assertEqual(nightly.hook_versions(before, after),
                         [("hook:added", None, 1), ("hook:gone", 3, None), ("hook:tick", 1, 2)])
        body = nightly.sdk_body(self.index(), before, after)
        self.assertIn("## Hook versions since sdk-" + "p" * 40, body)
        self.assertIn("- `hook:tick`: version 1 → 2", body)
        self.assertIn("- `hook:added`: new, version 1", body)
        self.assertIn("- `hook:gone`: removed (was version 3)", body)
        self.assertNotIn("hook:fall", body)
        self.assertNotIn("hook:same", body)

    def test_unchanged_versions_say_so_and_without_surfaces_there_is_no_section(self):
        same = self.surface(tick=2)
        self.assertIn("No hook's version changed.", nightly.sdk_body(self.index(), same, same))
        self.assertNotIn("Hook versions", nightly.sdk_body(self.index()))
        self.assertNotIn("Hook versions", nightly.sdk_body(self.index(previous=None), same, same))

    def test_the_version_lines_stop_whole_under_the_cap(self):
        before = self.surface(**{f"h{n:03}": 1 for n in range(100)})
        after = self.surface(**{f"h{n:03}": 2 for n in range(100)})
        with mock.patch.object(nightly, "GITHUB_RELEASE_BODY_LIMIT", 1200):
            body = nightly.sdk_body(self.index(), before, after)
        self.assertLessEqual(len(body), 1200)
        shown = body.count(": version 1 → 2")
        self.assertGreater(shown, 0)
        self.assertIn(f"The remaining hook versions ({100 - shown}) are in the two SDKs' surface.json `hooks`.", body)
        # The change notes' section still follows the cut list, under its own heading.
        self.assertIn("## Changes since sdk-" + "p" * 40, body)

    def test_both_lists_cut_stay_under_the_cap_with_the_changes_heading(self):
        before = self.surface(**{f"h{n:03}": 1 for n in range(100)})
        after = self.surface(**{f"h{n:03}": 2 for n in range(100)})
        changes = [f"item:{n:03}" for n in range(100)]
        notes = [{"ids": [id], "why": "w" * 40} for id in changes]
        for limit in (1200, 2000, 3000):
            with self.subTest(limit=limit), mock.patch.object(nightly, "GITHUB_RELEASE_BODY_LIMIT", limit):
                body = nightly.sdk_body(self.index(changes=changes, notes=notes), before, after)
                self.assertLessEqual(len(body), limit)
                self.assertIn("The remaining hook versions (", body)
                self.assertIn("## Changes since sdk-" + "p" * 40, body)
                self.assertIn("The remaining notes (", body)
                self.assertLess(body.index("The remaining hook versions ("), body.index("## Changes since sdk-"))
                self.assertLess(body.index("## Changes since sdk-"), body.index("The remaining notes ("))

    def test_every_cap_the_fixed_text_fits_holds_the_body_with_its_notices_dropped_first(self):
        before = self.surface(**{f"h{n:03}": 1 for n in range(100)})
        after = self.surface(**{f"h{n:03}": 2 for n in range(100)})
        changes = [f"item:{n:03}" for n in range(100)]
        index = self.index(changes=changes, notes=[{"ids": [id], "why": "w" * 40} for id in changes])
        with mock.patch.object(nightly, "GITHUB_RELEASE_BODY_LIMIT", 0):
            fixed = nightly.sdk_body(index, before, after)
        # What the build is, both headings and the verdict: no notice, no line of either list.
        self.assertNotIn("The remaining", fixed)
        self.assertIn("## Changes since sdk-", fixed)
        for limit in range(len(fixed), len(fixed) + 1500, 7):
            with self.subTest(limit=limit), mock.patch.object(nightly, "GITHUB_RELEASE_BODY_LIMIT", limit):
                body = nightly.sdk_body(index, before, after)
                self.assertLessEqual(len(body), limit)
                self.assertIn("## Changes since sdk-", body)

    def test_the_change_notes_have_their_own_section_after_the_hook_versions(self):
        notes = [{"ids": ["hook:tick"], "why": "WHY-TICK"}]
        body = nightly.sdk_body(self.index(changes=["hook:tick"], notes=notes),
                                self.surface(tick=1), self.surface(tick=2))
        versions = body.index("## Hook versions since sdk-")
        line = body.index("- `hook:tick`: version 1 → 2")
        changes = body.index("## Changes since sdk-")
        note = body.index("- WHY-TICK")
        self.assertLess(versions, line)
        self.assertLess(line, changes)
        self.assertLess(changes, note)
        self.assertNotIn("WHY-TICK", body[versions:changes])

    def test_notes_naming_the_earliest_change_come_first(self):
        notes = [{"ids": ["item:b"], "why": "WHY-LATE"},
                 {"ids": ["item:z", "hook:a"], "why": "WHY-BREAKING", "migrate": "use the new hook"}]
        body = nightly.sdk_body(self.index(changes=["hook:a", "item:b", "item:z"], notes=notes))
        self.assertLess(body.index("WHY-BREAKING"), body.index("WHY-LATE"))
        self.assertIn("Migrate: use the new hook", body)
        self.assertIn("`hook:a`", body)
        self.assertIn("Changes since sdk-" + "p" * 40, body)
        self.assertIn("breaking", body)

    def test_no_previous_says_there_is_no_comparison(self):
        body = nightly.sdk_body(self.index(previous=None))
        self.assertIn("c" * 40, body)
        self.assertIn("no comparison", body)
        self.assertNotIn("Changes since", body)

    def test_the_body_stops_at_a_whole_note_under_the_cap(self):
        notes = [{"ids": [f"item:{n}"], "why": f"NOTE-{n} " + "x" * 100} for n in range(10)]
        changes = [f"item:{n}" for n in range(10)]
        with mock.patch.object(nightly, "GITHUB_RELEASE_BODY_LIMIT", 800):
            body = nightly.sdk_body(self.index(changes=changes, notes=notes))
        self.assertLessEqual(len(body), 800)
        self.assertIn("NOTE-0 ", body)
        self.assertNotIn("NOTE-9 ", body)
        shown = body.count("NOTE-")
        self.assertIn(f"The remaining notes ({10 - shown}) are in sdk.json's `surface.notes`", body)
        for n in range(shown):
            self.assertIn("x" * 100, body.split(f"NOTE-{n} ")[1].split("\n")[0])

    def test_changes_no_note_names_are_counted_not_listed(self):
        changes = [f"item:{n}" for n in range(300)]
        notes = [{"ids": ["item:0"], "why": "WHY"}]
        body = nightly.sdk_body(self.index(changes=changes, notes=notes))
        self.assertIn("299 changed records", body)
        self.assertIn("cargo sunrise-mod sdk diff", body)
        self.assertNotIn("item:1`", body)
        self.assertNotIn("item:299", body)


if __name__ == "__main__":
    unittest.main()
