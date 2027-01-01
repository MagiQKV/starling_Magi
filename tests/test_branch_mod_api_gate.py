"""Unit and end-to-end tests for the branch-level mod-API gate (dev/*, nightly/*, release/*)."""

import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock
import urllib.error

from tools.ci import branch_mod_api_gate as gate

ROOT = Path(__file__).resolve().parents[1]
_SPEC = importlib.util.spec_from_file_location("surface_report", ROOT / "tools/ci/surface_report.py")
surface_report = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(surface_report)

REPO = "sunrise-org/sunrise"
PR = "42"
BASE_SHA = "1" * 40
HEAD_SHA = "2" * 40
OTHER_SHA = "3" * 40
OWNER_1 = 11256132
OWNER_2 = 94451745
ATTACKER = 99999991
BASE_COUNCIL = f"{OWNER_1} owner1\n{OWNER_2} owner2\n"
MERGE_COMMIT = f"tree {'a' * 40}\nparent {BASE_SHA}\nparent {HEAD_SHA}\nauthor x\n\nMerge PR\n"
OLD_HASH = "old-surface-hash"
NEW_HASH = "new-surface-hash"
DIFF_BREAKING = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "breaking",
                 "changes": [{"id": "fn:removed", "kind": "removed", "class": "breaking"}]}
DIFF_CONDITIONAL = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "conditional",
                    "changes": [{"id": "fn:changed", "kind": "changed", "class": "conditional"}]}
DIFF_ADDITIVE = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive",
                 "changes": [{"id": "fn:added", "kind": "added", "class": "additive"}]}
DIFF_IDENTICAL = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "identical", "changes": []}
DIFF_ADVISORY = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "advisory",
                 "changes": [{"id": "internal:x", "kind": "changed", "class": "advisory"}]}

TRUSTED_STAGE_STUB = r"""
import json, sys
from pathlib import Path
args = sys.argv[1:]
if args[0] == "surface":
    tag = OLD_HASH if args[1].endswith("base") else NEW_HASH
    Path(args[2]).write_text(json.dumps({"hash": tag}), encoding="utf-8")
elif args[0] == "surface-catalogs":
    pass
elif args[0] == "surface-diff":
    Path(args[args.index("--json") + 1]).write_text(json.dumps(DIFF_PAYLOAD), encoding="utf-8")
else:
    sys.exit(2)
"""


def review(uid, login, state, commit_id=HEAD_SHA):
    return {"user": {"id": uid, "login": login}, "state": state, "commit_id": commit_id}


def python_stub(path: Path, source: str, **values) -> str:
    path.write_text("".join(f"{name} = {value!r}\n" for name, value in values.items()) + source, encoding="utf-8")
    return str(path)


class ScopedOs:
    def __init__(self, environ: dict[str, str]):
        self.environ = environ

    def __getattr__(self, name):
        return getattr(os, name)


class LoopbackApiServer:
    def __init__(self, handler_fn):
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                status, headers, body = handler_fn(self.path, outer.url)
                self.send_response(status)
                for key, value in headers:
                    self.send_header(key, value)
                self.end_headers()
                if body is not None:
                    self.wfile.write(body)

            def log_message(self, _fmt, *_args):
                return

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.timeout = 5
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


class BranchClassificationTests(unittest.TestCase):
    def test_protected_branches_preserve_exact_suffixes(self):
        refs = (
            "dev/26.3", "nightly/26.3", "release/26.3", "dev/26.4",
            "refs/heads/dev/26.3", "refs/heads/nightly/26.3", "refs/heads/release/26.3",
            "dev/26.3\u00a0beta", "dev/26.3 ", "dev/26.3\t",
        )
        for ref in refs:
            with self.subTest(ref=ref):
                self.assertTrue(gate.is_protected_mod_api_branch(ref))

    def test_non_protected_and_malformed_branches(self):
        refs = (
            "main", "refs/heads/main", "", None, "dev", "dev/", "nightly/", "release/",
            "feature/dev/26.3", "refs/tags/release/26.3", "refs/heads/refs/heads/dev/26.3",
            " dev/26.3", "dev/26.3\n", "dev/26.3\r", "dev/26.3\0",
        )
        for ref in refs:
            with self.subTest(ref=ref):
                self.assertFalse(gate.is_protected_mod_api_branch(ref))

    def test_import_does_not_import_nightly_set_or_read_checkout_council(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            mod_dir = root / "tools/ci"
            mod_dir.mkdir(parents=True)
            (root / "tools/__init__.py").write_text("", encoding="utf-8")
            (mod_dir / "__init__.py").write_text("", encoding="utf-8")
            shutil.copy2(ROOT / "tools/ci/branch_mod_api_gate.py", mod_dir / "branch_mod_api_gate.py")
            (root / ".github").mkdir()
            council = root / ".github/council.txt"
            council.write_bytes(b"\xff\xfe\x00broken")
            code = (
                "import sys\n"
                f"sys.path.insert(0, {str(root)!r})\n"
                "import tools.ci.branch_mod_api_gate as g\n"
                "assert 'tools.ci.nightly_set' not in sys.modules\n"
                "assert 'nightly_set' not in sys.modules\n"
                "assert g.is_protected_mod_api_branch('dev/26.3')\n"
            )
            env = {k: v for k, v in os.environ.items() if k != "PYTHONPATH"}
            proc = subprocess.run([sys.executable, "-c", code], env=env, capture_output=True, text=True, timeout=15)
            self.assertEqual(proc.returncode, 0, proc.stderr)


class DiffAndOwnerUnitTests(unittest.TestCase):
    def test_read_diff_verdict_enforces_full_diff_contract(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "diff.json"
            self.assertEqual(gate.read_diff_verdict(path)[0], None)
            invalid_payloads = [
                "{bad json",
                "[]",
                '{"old":"a","new":"b","verdict":"identical","verdict":"breaking","changes":[]}',
                json.dumps({"new": NEW_HASH, "verdict": "identical", "changes": []}),
                json.dumps({"old": "", "new": NEW_HASH, "verdict": "identical", "changes": []}),
                json.dumps({"old": OLD_HASH, "verdict": "identical", "changes": []}),
                json.dumps({"old": OLD_HASH, "new": "", "verdict": "identical", "changes": []}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "unknown", "changes": []}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "breaking", "changes": "not-a-list"}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive", "changes": [
                    {"id": "fn:a", "kind": "added", "class": "additive"},
                    {"id": "fn:a", "kind": "added", "class": "additive"},
                ]}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive", "changes": [
                    {"id": "fn:a", "kind": "renamed", "class": "additive"},
                ]}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive", "changes": [
                    {"id": "fn:a", "kind": "added", "class": "minor"},
                ]}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive", "changes": []}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "identical", "changes": [
                    {"id": "fn:a", "kind": "added", "class": "additive"},
                ]}),
                json.dumps({"old": OLD_HASH, "new": NEW_HASH, "verdict": "conditional", "changes": [
                    {"id": "fn:a", "kind": "removed", "class": "breaking"},
                ]}),
            ]
            for raw in invalid_payloads:
                with self.subTest(raw=raw):
                    path.write_text(raw, encoding="utf-8")
                    verdict, _, err = gate.read_diff_verdict(path)
                    self.assertIsNone(verdict)
                    self.assertTrue(err)
            path.write_text(json.dumps(DIFF_BREAKING), encoding="utf-8")
            self.assertEqual(
                gate.read_diff_verdict(path, expected_old_hash=OLD_HASH, expected_new_hash=NEW_HASH),
                ("breaking", ["fn:removed"], ""),
            )
            self.assertIsNone(gate.read_diff_verdict(path, expected_old_hash="wrong")[0])
            self.assertIsNone(gate.read_diff_verdict(path, expected_new_hash="wrong")[0])

    def test_owner_ids_for_base_reads_only_base_sha_council(self):
        calls = []

        def git_text(*args):
            calls.append(args)
            if args == ("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"):
                return BASE_COUNCIL
            if args == ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}"):
                raise subprocess.CalledProcessError(128, ["git", *args])
            raise AssertionError(f"unexpected git call: {args}")

        ids, err = gate.owner_ids_for_base(BASE_SHA, git_text)
        self.assertEqual(err, "")
        self.assertEqual(ids, frozenset({OWNER_1, OWNER_2}))
        self.assertNotIn(ATTACKER, ids)
        self.assertEqual(calls, [("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"),
                                 ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}")])
        self.assertIn("invalid base commit SHA", gate.owner_ids_for_base("not-a-sha", git_text)[1])

        def fail_show(*_args):
            raise subprocess.CalledProcessError(128, ["git", "show"])

        self.assertIn("could not read", gate.owner_ids_for_base(BASE_SHA, fail_show)[1])

    def test_owner_ids_for_base_adds_founder_id_from_base_only(self):
        calls = []

        def git_text(*args):
            calls.append(args)
            if args == ("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"):
                return f"{OWNER_2} owner2\n"
            if args == ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}"):
                return f"# trusted base copy\nOWNER_ID: int | None = {OWNER_1}  # UMCEKO\n"
            raise AssertionError(f"unexpected git call: {args}")

        with mock.patch.object(Path, "read_text", side_effect=AssertionError("must not read checkout")):
            ids, err = gate.owner_ids_for_base(BASE_SHA, git_text)
        self.assertEqual(err, "")
        self.assertEqual(ids, frozenset({OWNER_1, OWNER_2}))
        self.assertEqual(calls, [("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"),
                                 ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}")])

    def test_parse_founder_id_handles_typing_comments_and_rejects_invalid(self):
        for raw, want in (
            (f"OWNER_ID: int | None = {OWNER_1}  # UMCEKO\n", OWNER_1),
            ("OWNER_ID = 42\n", 42),
            ("OWNER_ID:int|None=7 # inline\n", 7),
            ("OWNER_ID: int | None = None\n", None),
            ("OWNER_ID = 0\n", None),
            ("OWNER_ID = 0123\n", None),
            ("OWNER_ID = 'abc'\n", None),
            ("OWNER_ID = -5\n", None),
            (f"OWNER_ID = {OWNER_1}\nOWNER_ID = {OWNER_2}\n", None),
            (None, None),
        ):
            with self.subTest(raw=raw):
                self.assertEqual(gate.parse_founder_id(raw), want)

    def test_verify_owner_approval_records_ghost_and_dismissal_lifecycle(self):
        owners = frozenset({OWNER_1, OWNER_2})
        for payload in (
            {"not": "a-list"},
            ["bad-entry"],
            [review(True, "owner1", "APPROVED")],
            [{"user": "bad", "state": "APPROVED", "commit_id": HEAD_SHA}],
            [{"user": {"id": OWNER_1, "login": "owner1"}, "commit_id": HEAD_SHA}],
            [{"user": {"id": OWNER_1, "login": "owner1"}, "state": "APPROVED"}],
            [{"user": {"id": OWNER_1, "login": "owner1"}, "state": "APPROVED", "commit_id": "bad"}],
        ):
            with self.subTest(payload=payload):
                ok, _ = gate.verify_owner_approval(
                    REPO, PR, HEAD_SHA, owners, api_get=lambda _path, paginate=False, p=payload: p
                )
                self.assertFalse(ok)
        ghost_only = [{"user": None, "state": "APPROVED", "commit_id": HEAD_SHA}]
        ok, detail = gate.verify_owner_approval(
            REPO, PR, HEAD_SHA, owners, api_get=lambda _path, paginate=False: ghost_only
        )
        self.assertFalse(ok)
        self.assertIn("no org-owner approval", detail)
        # Single review object transitions APPROVED -> DISMISSED in place (GitHub's real dismissal mutation).
        live_review = review(OWNER_1, "owner1", "APPROVED")
        api = lambda _path, paginate=False: [live_review]
        self.assertTrue(gate.verify_owner_approval(REPO, PR, HEAD_SHA, owners, api_get=api)[0])
        live_review["state"] = "DISMISSED"
        ok, detail = gate.verify_owner_approval(REPO, PR, HEAD_SHA, owners, api_get=api)
        self.assertFalse(ok)
        self.assertIn("no org-owner approval", detail)

    def test_verify_owner_approval_decision_rules(self):
        owners = frozenset({OWNER_1, OWNER_2})
        for label, reviews, expected_ok, needle in (
            ("non-owner approved", [review(ATTACKER, "attacker", "APPROVED")], False, "no org-owner approval"),
            ("stale owner approval", [review(OWNER_1, "owner1", "APPROVED", OTHER_SHA)], False, "stale approval"),
            ("approved then changes_requested",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_1, "owner1", "CHANGES_REQUESTED")],
             False, "CHANGES_REQUESTED"),
            ("owner1 approved owner2 changes_requested",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_2, "owner2", "CHANGES_REQUESTED")],
             False, "CHANGES_REQUESTED"),
            ("owner approved exact head", [review(OWNER_1, "owner1", "APPROVED")], True, "verified"),
            ("owner approved then commented",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_1, "owner1", "COMMENTED")],
             True, "verified"),
        ):
            with self.subTest(label=label):
                ok, detail = gate.verify_owner_approval(
                    REPO, PR, HEAD_SHA, owners, api_get=lambda _path, paginate=False, r=reviews: r
                )
                self.assertIs(ok, expected_ok)
                self.assertIn(needle, detail)

    def test_non_breaking_fast_path_still_validates_pr_context_before_api(self):
        with tempfile.TemporaryDirectory() as directory:
            for payload in (DIFF_ADDITIVE, DIFF_IDENTICAL):
                diff_path = Path(directory) / f"{payload['verdict']}.json"
                diff_path.write_text(json.dumps(payload), encoding="utf-8")
                cases = (
                    ("missing pr_number", dict(pr_number="")),
                    ("invalid repository", dict(repository="not-a-repo")),
                    ("missing pr_head_sha", dict(pr_head_sha="")),
                    ("mismatched merge_base_sha", dict(merge_base_sha=OTHER_SHA)),
                    ("mismatched merge_head_sha", dict(merge_head_sha=OTHER_SHA)),
                )
                for label, overrides in cases:
                    with self.subTest(verdict=payload["verdict"], label=label):
                        api_calls = []
                        kwargs = dict(
                            event="pull_request", base_ref="dev/26.3", pr_number=PR, pr_head_sha=HEAD_SHA,
                            merge_base_sha=BASE_SHA, merge_head_sha=HEAD_SHA, base_sha=BASE_SHA,
                            repository=REPO, token="tok", diff_path=diff_path,
                            git_text=lambda *_a: BASE_COUNCIL,
                            api_get=lambda p, paginate=False: api_calls.append(p),
                        )
                        kwargs.update(overrides)
                        code, text = gate.enforce_branch_mod_api_gate(**kwargs)
                        self.assertEqual(code, 1, text)
                        self.assertEqual(api_calls, [])


class LoopbackApiTests(unittest.TestCase):
    def start_server(self, handler_fn) -> LoopbackApiServer:
        srv = LoopbackApiServer(handler_fn)
        self.addCleanup(srv.close)
        return srv

    def _write_diff(self, payload):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        path = Path(tmp.name) / "diff.json"
        path.write_text(json.dumps(payload), encoding="utf-8")
        return path

    @staticmethod
    def _council_git(*args):
        if args == ("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"):
            return BASE_COUNCIL
        if args == ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}"):
            raise subprocess.CalledProcessError(128, ["git", *args])
        raise AssertionError(f"unexpected git call: {args}")

    def test_reviews_pagination_allows_matching_repo_id_and_rejects_mismatch(self):
        repo_id, pr = 123456, "77"

        def handler_for(next_path, page2_reviews):
            def handler(path, base_url):
                if path.startswith(f"/repos/{REPO}/pulls/{pr}/reviews?per_page=100"):
                    link = f'<{base_url}{next_path}>; rel="next"'
                    return 200, [("Content-Type", "application/json"), ("Link", link)], json.dumps(
                        [review(OWNER_1, "owner1", "APPROVED")]).encode()
                if path == next_path:
                    return 200, [("Content-Type", "application/json")], json.dumps(page2_reviews).encode()
                return 404, [], b"{}"
            return handler

        good_next = f"/repositories/{repo_id}/pulls/{pr}/reviews?per_page=100&page=2"
        srv_ok = self.start_server(handler_for(good_next, [review(OWNER_2, "owner2", "APPROVED")]))
        code, text = gate.enforce_branch_mod_api_gate(
            event="pull_request", base_ref="dev/26.3", pr_number=pr, pr_head_sha=HEAD_SHA,
            merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, repo_id=repo_id, token="tok",
            diff_path=self._write_diff(DIFF_BREAKING), git_text=self._council_git, api_url=srv_ok.url,
        )
        self.assertEqual(code, 0, text)
        srv_rev = self.start_server(handler_for(good_next, [review(OWNER_1, "owner1", "CHANGES_REQUESTED")]))
        code, text = gate.enforce_branch_mod_api_gate(
            event="pull_request", base_ref="dev/26.3", pr_number=pr, pr_head_sha=HEAD_SHA,
            merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, repo_id=repo_id, token="tok",
            diff_path=self._write_diff(DIFF_BREAKING), git_text=self._council_git, api_url=srv_rev.url,
        )
        self.assertEqual(code, 1, text)
        self.assertIn("CHANGES_REQUESTED", text)
        for bad_next in (f"/repositories/999999/pulls/{pr}/reviews?page=2",
                         f"/repositories/{repo_id}/pulls/88/reviews?page=2"):
            with self.subTest(bad_next=bad_next):
                srv_bad = self.start_server(handler_for(bad_next, []))
                code, text = gate.enforce_branch_mod_api_gate(
                    event="pull_request", base_ref="dev/26.3", pr_number=pr, pr_head_sha=HEAD_SHA,
                    merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, repo_id=repo_id, token="tok",
                    diff_path=self._write_diff(DIFF_BREAKING), git_text=self._council_git, api_url=srv_bad.url,
                )
                self.assertEqual(code, 1, text)
                self.assertIn("different path", text)

    def test_reviews_same_origin_redirect_to_disallowed_path_fails_closed(self):
        srv = self.start_server(lambda p, u: (
            (302, [("Location", f"{u}/repos/{REPO}/pulls/88/reviews")], b"") if "/pulls/77/" in p
            else (200, [("Content-Type", "application/json")], b"[]")))
        with self.assertRaisesRegex(gate.ApiError, "disallowed path"):
            gate.github_api_get(f"repos/{REPO}/pulls/77/reviews", token="tok", api_url=srv.url,
                                paginate=True, allowed_paths=gate.review_allowed_paths(REPO, "77", 123456))

    def test_pagination_collects_page_two_approval_and_revocation(self):
        def page_handler(page1_reviews, page2_reviews):
            def handler(path, base_url):
                if path.startswith(f"/repos/{REPO}/pulls/{PR}/reviews?per_page=100") and "page=2" not in path:
                    link = f'<{base_url}/repos/{REPO}/pulls/{PR}/reviews?per_page=100&page=2>; rel="next"'
                    return 200, [("Content-Type", "application/json"), ("Link", link)], json.dumps(page1_reviews).encode()
                if "page=2" in path:
                    return 200, [("Content-Type", "application/json")], json.dumps(page2_reviews).encode()
                return 404, [], b"{}"
            return handler

        srv = self.start_server(page_handler([review(ATTACKER, "other", "APPROVED")], [review(OWNER_1, "owner1", "APPROVED")]))
        code, text = gate.enforce_branch_mod_api_gate(
            event="pull_request", base_ref="dev/26.3", pr_number=PR, pr_head_sha=HEAD_SHA,
            merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, token="tok",
            diff_path=self._write_diff(DIFF_BREAKING), git_text=self._council_git, api_url=srv.url,
        )
        self.assertEqual(code, 0, text)
        self.assertIn("verified", text)

        srv_rev = self.start_server(page_handler([review(OWNER_1, "owner1", "APPROVED")], [review(OWNER_1, "owner1", "CHANGES_REQUESTED")]))
        code, text = gate.enforce_branch_mod_api_gate(
            event="pull_request", base_ref="dev/26.3", pr_number=PR, pr_head_sha=HEAD_SHA,
            merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, token="tok",
            diff_path=self._write_diff(DIFF_BREAKING), git_text=self._council_git, api_url=srv_rev.url,
        )
        self.assertEqual(code, 1, text)
        self.assertIn("CHANGES_REQUESTED", text)

    def test_strict_link_pagination_redirects_and_errors_fail_closed(self):
        path_prefix = f"/repos/{REPO}/pulls/{PR}/reviews"
        cases = (
            ("off-origin link", lambda _p, _u: (200, [("Link", '<https://evil.example/reviews?page=2>; rel="next"')], b"[]"),
             {"paginate": True}, "off-origin pagination URL"),
            ("malformed link", lambda _p, _u: (200, [("Link", "not-a-valid-link")], b"[]"),
             {"paginate": True}, "malformed Link header"),
            ("multiple next links", lambda _p, u: (
                200, [("Link", f'<{u}{path_prefix}?page=2>; rel="next", <{u}{path_prefix}?page=3>; rel="next"')], b"[]"),
             {"paginate": True}, "multiple rel=next"),
            ("changed path link", lambda _p, u: (
                200, [("Link", f'<{u}/repos/other/other/pulls/1/reviews?page=2>; rel="next"')], b"[]"),
             {"paginate": True}, "different path"),
            ("cross-origin redirect", lambda _p, _u: (302, [("Location", "https://evil.example/reviews")], b""),
             {"paginate": False}, "cross-origin redirect"),
            ("max pages exceeded", lambda _p, u: (200, [("Link", f'<{u}{path_prefix}?page=2>; rel="next"')], b"[]"),
             {"paginate": True, "max_pages": 2}, "exceeded 2 pages"),
            ("http 403", lambda _p, _u: (403, [], b'{"message":"boom"}'), {"paginate": True}, "HTTP 403"),
            ("http 500", lambda _p, _u: (500, [], b'{"message":"boom"}'), {"paginate": True}, "HTTP 500"),
            ("malformed json", lambda _p, _u: (200, [], b"not-json"), {"paginate": True}, "malformed JSON"),
        )
        for label, fn, kwargs, needle in cases:
            with self.subTest(label=label):
                srv = self.start_server(fn)
                with self.assertRaisesRegex(gate.ApiError, needle):
                    gate.github_api_get(f"repos/{REPO}/pulls/{PR}/reviews", token="tok",
                                        api_url=srv.url, timeout=5, **kwargs)

    def test_network_error_raises_api_error_deterministically(self):
        with mock.patch.object(urllib.request.OpenerDirector, "open",
                               side_effect=urllib.error.URLError("connection refused")):
            with self.assertRaisesRegex(gate.ApiError, "request failed"):
                gate.github_api_get(f"repos/{REPO}/pulls/{PR}/reviews", token="tok",
                                    api_url="http://127.0.0.1:9", timeout=2)

    def test_schedule_event_enforces_gate_on_protected_branches(self):
        srv_empty = self.start_server(lambda _p, _u: (200, [("Content-Type", "application/json")], b"[]"))
        srv_ok = self.start_server(lambda _p, _u: (
            200, [("Content-Type", "application/json")], json.dumps([review(OWNER_1, "owner1", "APPROVED")]).encode()))
        diff = self._write_diff(DIFF_BREAKING)
        for branch in ("dev/26.3", "nightly/26.3", "release/26.3"):
            with self.subTest(branch=branch):
                code, text = gate.enforce_branch_mod_api_gate(
                    event="schedule", base_ref=branch, pr_number="77", pr_head_sha=HEAD_SHA,
                    merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, token="tok",
                    diff_path=diff, git_text=self._council_git, api_url=srv_empty.url,
                )
                self.assertEqual(code, 1, text)
                self.assertIn("no org-owner approval", text)
                code, text = gate.enforce_branch_mod_api_gate(
                    event="schedule", base_ref=branch, pr_number="77", pr_head_sha=HEAD_SHA,
                    merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, token="tok",
                    diff_path=diff, git_text=self._council_git, api_url=srv_ok.url,
                )
                self.assertEqual(code, 0, text)
                self.assertIn("allowed", text)
        code, text = gate.enforce_branch_mod_api_gate(
            event="schedule", base_ref="main", pr_number="77", pr_head_sha=HEAD_SHA,
            merge_head_sha=HEAD_SHA, base_sha=BASE_SHA, repository=REPO, token="tok",
            diff_path=diff, git_text=self._council_git, api_url=srv_empty.url,
        )
        self.assertEqual(code, 0, text)


class SurfaceReportIntegrationTests(unittest.TestCase):
    def start_api(self, reviews, calls_out=None, status=200):
        def handler(path, _base_url):
            if calls_out is not None:
                calls_out.append(path)
            if status != 200:
                return status, [], b'{"message":"fail"}'
            return 200, [("Content-Type", "application/json")], json.dumps(reviews).encode("utf-8")

        srv = LoopbackApiServer(handler)
        self.addCleanup(srv.close)
        return srv.url

    def run_main(self, *, event="pull_request", base_ref="dev/26.3", pr="", pr_number=PR, pr_head_sha=HEAD_SHA,
                 token="secret-gh-token", api_url="", diff_payload=DIFF_BREAKING, head_diff_payload=None,
                 report_code=0, write_diff=True, git_fn=None, env_extra=None):
        with tempfile.TemporaryDirectory() as directory:
            summary = Path(directory) / "summary.md"
            env = {key: val for key, val in os.environ.items() if key not in ("SUNRISE_STAGE_TOOL", "JOBS")}
            env.update({
                "EVENT": event, "PR": pr, "PR_NUMBER": pr_number, "PR_HEAD_SHA": pr_head_sha,
                "GITHUB_REPOSITORY": REPO, "GITHUB_API_URL": api_url,
                "GITHUB_STEP_SUMMARY": str(summary), "RUNNER_TEMP": directory,
                "SUNRISE_STAGE_TOOL": "/no/tool", **(env_extra or {}),
            })
            if base_ref is not None:
                env["BASE_REF"] = base_ref
            else:
                env.pop("BASE_REF", None)
            if token is not None:
                env["GH_TOKEN"] = token
            else:
                env.pop("GH_TOKEN", None)

            def default_git(*args):
                if args == ("cat-file", "-p", "HEAD"):
                    return MERGE_COMMIT
                if args == ("show", f"{BASE_SHA}:{gate.COUNCIL_PATH}"):
                    return BASE_COUNCIL
                if args == ("show", f"{BASE_SHA}:{gate.FOUNDER_SOURCE_PATH}"):
                    raise subprocess.CalledProcessError(128, ["git", *args])
                raise AssertionError(f"unexpected git call (must not read head council): {args}")

            def fake_report(_tool, _base, _head, work, _gate_on, **_kwargs):
                if write_diff:
                    (work / "diff.json").write_text(json.dumps(head_diff_payload or diff_payload), encoding="utf-8")
                return report_code, "Surface: report\n"

            def fake_base_tool(_sha, work):
                stub = python_stub(work / "base_stage.py", TRUSTED_STAGE_STUB,
                                   OLD_HASH=OLD_HASH, NEW_HASH=NEW_HASH, DIFF_PAYLOAD=diff_payload)
                return [sys.executable, stub] if write_diff else [sys.executable, "-c", "import sys; sys.exit(1)"]

            with (mock.patch.object(surface_report, "os", ScopedOs(env)),
                  mock.patch.object(surface_report, "git", side_effect=git_fn or default_git),
                  mock.patch.object(surface_report, "unpack", return_value="tree"),
                  mock.patch.object(surface_report, "report", side_effect=fake_report),
                  mock.patch.object(surface_report, "base_tool", side_effect=fake_base_tool),
                  mock.patch.object(surface_report, "landed_notes", return_value={}),
                  contextlib.redirect_stdout(io.StringIO()) as out):
                code = surface_report.main([])
            return code, out.getvalue()

    def test_main_pr_and_absent_base_ref_skip_api_while_empty_base_ref_fails(self):
        calls = []
        url = self.start_api([], calls_out=calls)
        code, out = self.run_main(base_ref="main", api_url=url, diff_payload=DIFF_BREAKING)
        self.assertEqual(code, 0, out)
        self.assertEqual(calls, [])
        code, out = self.run_main(base_ref=None, api_url=url, diff_payload=DIFF_BREAKING)
        self.assertEqual(code, 0, out)
        self.assertEqual(calls, [])
        code, out = self.run_main(base_ref="", api_url=url, diff_payload=DIFF_BREAKING)
        self.assertEqual(code, 1, out)
        self.assertIn("missing BASE_REF", out)
        self.assertEqual(calls, [])

        def fail_git(*args):
            raise subprocess.CalledProcessError(128, ["git", *args])

        code, out = self.run_main(base_ref="main", api_url=url, git_fn=fail_git)
        self.assertEqual(code, 0, out)
        self.assertIn("No surface report", out)

    def test_candidate_additive_cannot_override_trusted_base_breaking(self):
        url = self.start_api([])
        code, out = self.run_main(
            base_ref="dev/26.3", api_url=url,
            diff_payload=DIFF_BREAKING, head_diff_payload=DIFF_ADDITIVE,
        )
        self.assertEqual(code, 1, out)
        self.assertIn("REFUSED breaking mod-API change (breaking)", out)

    def test_protected_branches_non_breaking_pass_without_token_or_api_calls(self):
        calls = []
        url = self.start_api([], calls_out=calls)
        for branch in ("dev/26.3", "nightly/26.3", "release/26.3"):
            for payload in (DIFF_ADDITIVE, DIFF_IDENTICAL, DIFF_ADVISORY):
                with self.subTest(branch=branch, verdict=payload["verdict"]):
                    code, out = self.run_main(base_ref=branch, token=None, api_url=url, diff_payload=payload)
                    self.assertEqual(code, 0, out)
                    self.assertEqual(calls, [])

    def test_protected_branches_breaking_and_conditional_fail_closed_without_valid_approval(self):
        cases = [
            ("no approval", [], "no org-owner approval"),
            ("non-owner approval", [review(ATTACKER, "attacker", "APPROVED")], "no org-owner approval"),
            ("stale approval", [review(OWNER_1, "owner1", "APPROVED", OTHER_SHA)], "stale approval"),
            ("approved then changes_requested",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_1, "owner1", "CHANGES_REQUESTED")],
             "CHANGES_REQUESTED"),
            ("dismissed approval",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_1, "owner1", "DISMISSED")],
             "no org-owner approval"),
            ("owner conflict",
             [review(OWNER_1, "owner1", "APPROVED"), review(OWNER_2, "owner2", "CHANGES_REQUESTED")],
             "CHANGES_REQUESTED"),
        ]
        for branch in ("dev/26.3", "nightly/26.3", "release/26.3"):
            for payload in (DIFF_BREAKING, DIFF_CONDITIONAL):
                for label, reviews, needle in cases:
                    with self.subTest(branch=branch, verdict=payload["verdict"], label=label):
                        url = self.start_api(reviews)
                        code, out = self.run_main(
                            base_ref=branch, api_url=url, diff_payload=payload,
                            env_extra={"PR_LABELS": json.dumps(["breaking-approved"])},
                        )
                        self.assertEqual(code, 1, out)
                        self.assertIn(needle, out)

    def test_protected_branches_allow_exact_owner_approval_and_still_fail_gate_errors(self):
        for branch in ("dev/26.3", "nightly/26.3", "release/26.3"):
            url = self.start_api([review(OWNER_1, "owner1", "APPROVED"), review(OWNER_1, "owner1", "COMMENTED")])
            with self.subTest(branch=branch, mode="pull_request"):
                code, out = self.run_main(base_ref=branch, api_url=url, diff_payload=DIFF_BREAKING)
                self.assertEqual(code, 0, out)
                self.assertIn("allowed", out)
            with self.subTest(branch=branch, mode="workflow_dispatch"):
                code, out = self.run_main(event="workflow_dispatch", pr=PR, pr_number=PR, pr_head_sha="",
                                          base_ref=branch, api_url=url, diff_payload=DIFF_BREAKING)
                self.assertEqual(code, 0, out)
                self.assertIn("allowed", out)
            with self.subTest(branch=branch, mode="surface_diff_gate_failed"):
                code, out = self.run_main(base_ref=branch, api_url=url, diff_payload=DIFF_BREAKING, report_code=1)
                self.assertEqual(code, 1, out)

    def test_missing_context_corrupt_diff_token_api_errors_and_unfetchable_base_fail_closed(self):
        url_ok = self.start_api([review(OWNER_1, "owner1", "APPROVED")])
        url_403 = self.start_api([], status=403)
        inconsistent = {"old": OLD_HASH, "new": NEW_HASH, "verdict": "additive",
                        "changes": [{"id": "fn:a", "kind": "removed", "class": "breaking"}]}
        for label, kwargs, needle in (
            ("missing PR_HEAD_SHA", dict(pr_head_sha="", api_url=url_ok), "missing or invalid PR head SHA"),
            ("mismatched PR_HEAD_SHA", dict(pr_head_sha=OTHER_SHA, api_url=url_ok), "second parent"),
            ("missing GH_TOKEN", dict(token=None, api_url=url_ok), "missing or invalid GH_TOKEN"),
            ("http 403", dict(api_url=url_403), "HTTP 403"),
            ("trusted export failed", dict(write_diff=False, api_url=url_ok), "Trusted base surface export failed"),
            ("inconsistent diff.json", dict(diff_payload=inconsistent, api_url=url_ok), "inconsistent surface diff"),
        ):
            with self.subTest(label=label):
                code, out = self.run_main(base_ref="dev/26.3", **kwargs)
                self.assertEqual(code, 1, out)
                self.assertIn(needle, out)

        def fail_git(*args):
            raise subprocess.CalledProcessError(128, ["git", *args])

        code, out = self.run_main(base_ref="dev/26.3", api_url=url_ok, git_fn=fail_git)
        self.assertEqual(code, 1, out)
        self.assertIn("No surface report", out)


class TokenIsolationTests(unittest.TestCase):
    def test_tool_env_strips_github_tokens(self):
        fake = {"PATH": os.environ.get("PATH", ""), "GH_TOKEN": "gh-secret", "GITHUB_TOKEN": "gha-secret", "KEEP": "1"}
        with mock.patch.object(surface_report, "os", ScopedOs(fake)):
            env = surface_report._tool_env({"EXTRA": "2"})
        self.assertNotIn("GH_TOKEN", env)
        self.assertNotIn("GITHUB_TOKEN", env)
        self.assertEqual(env["KEEP"], "1")
        self.assertEqual(env["EXTRA"], "2")

    def test_subprocess_tools_never_receive_github_tokens(self):
        stub_src = r"""
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
seen = {"GH_TOKEN": os.environ.get("GH_TOKEN"), "GITHUB_TOKEN": os.environ.get("GITHUB_TOKEN")}
with open(LOG, "a", encoding="utf-8") as fh:
    fh.write(json.dumps([args[0], seen]) + "\n")
if args[0] == "surface":
    Path(args[2]).write_text("{}\n")
elif args[0] == "surface-diff":
    Path(args[args.index("--json") + 1]).write_text(json.dumps({"verdict": "additive", "changes": []}))
"""
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            log = work / "env.jsonl"
            tool = [sys.executable, python_stub(work / "stage.py", stub_src, LOG=str(log))]
            base, head = work / "base", work / "head"
            for side in (base, head):
                marker = side / surface_report.SOURCE_LAYOUT
                marker.parent.mkdir(parents=True, exist_ok=True)
                marker.write_text(surface_report.source_layout(surface_report.ROOT) + "\n")
            fake_env = {**os.environ, "GH_TOKEN": "gh-secret", "GITHUB_TOKEN": "gha-secret"}
            with mock.patch.object(surface_report, "os", ScopedOs(fake_env)):
                code, out = surface_report.report(tool, base, head, work, True, abi=True)
            self.assertEqual(code, 0, out)
            entries = [json.loads(line) for line in log.read_text().splitlines()]
            self.assertTrue({"surface", "surface-diff"}.issubset({cmd for cmd, _ in entries}))
            for cmd, seen in entries:
                with self.subTest(cmd=cmd):
                    self.assertEqual(seen, {"GH_TOKEN": None, "GITHUB_TOKEN": None})

    def test_build_tool_and_tree_tool_strip_github_tokens(self):
        fake_env = {**os.environ, "GH_TOKEN": "gh-secret", "GITHUB_TOKEN": "gha-secret"}
        seen_envs = []
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            exe = work / "sunrise-stage"
            exe.touch()
            artifact = json.dumps({"reason": "compiler-artifact", "target": {"name": "sunrise-stage", "kind": ["bin"]},
                                   "profile": {"test": False}, "executable": str(exe)}) + "\n"

            def fake_run(cmd, **kwargs):
                seen_envs.append((cmd[0], kwargs.get("env")))
                if "--target-dir" in cmd:
                    target = Path(cmd[cmd.index("--target-dir") + 1])
                    suffix = ".exe" if sys.platform == "win32" else ""
                    built = target / "debug" / f"sunrise-stage{suffix}"
                    built.parent.mkdir(parents=True, exist_ok=True)
                    built.write_text("bin")
                    return subprocess.CompletedProcess(cmd, 0, "", "")
                return subprocess.CompletedProcess(cmd, 0, artifact, "")

            with (mock.patch.object(surface_report, "os", ScopedOs(fake_env)),
                  mock.patch.object(surface_report.subprocess, "run", side_effect=fake_run)):
                surface_report.build_tool([])
                surface_report.tree_tool(work, work, work / "target")
        self.assertEqual(len(seen_envs), 2)
        for _prog, env in seen_envs:
            self.assertIsNotNone(env)
            self.assertNotIn("GH_TOKEN", env)
            self.assertNotIn("GITHUB_TOKEN", env)


if __name__ == "__main__":
    unittest.main()
