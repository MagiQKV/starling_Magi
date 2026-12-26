"""Pin the actual parsed workflow's main queue and PR replacement behavior."""
import ast
from pathlib import Path
import re
import unittest

from tools.ci import vendored_yaml

ROOT = Path(__file__).resolve().parents[1]
yaml = vendored_yaml.load()

WORKFLOWS = [ROOT / ".github/workflows/dyna-ci.yml"]
# The daily run's legs: called by daily.yml or dispatched by hand, never on pull requests or main pushes (owner,
# 2026-11-12; CI tiers 2026-11-13).
DAILY_LEGS = [ROOT / ".github/workflows" / name for name in ("fn-replace-check.yml",
                                                                          "machine-sample.yml")]


def expression_value(expression, github, inputs=None, matrix=None, *, steps=None, job_status="success"):
    """Evaluate the context/equality/boolean subset used by the workflow tests.

    These contexts use nonzero PR numbers, lowercase event/ref strings and nonempty
    SHAs, whose truthiness/equality matches Actions. Boolean operators return their
    operands, so the group's fallback chain is exercised rather than pinned as text.
    For step conditions, job_status is the status when the condition is evaluated.
    """
    status_checks = {"always": True, "success": job_status == "success",
                     "failure": job_status == "failure", "cancelled": job_status == "cancelled"}

    def evaluate(node):
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, ast.Name):
            return {"github": github, "inputs": inputs or {}, "matrix": matrix or {},
                    "steps": steps or {}, "env": {}, "true": True, "false": False}[node.id]
        if isinstance(node, ast.Attribute):
            return evaluate(node.value).get(node.attr, "")
        if isinstance(node, ast.Compare) and len(node.ops) == 1 and isinstance(node.ops[0], (ast.Eq, ast.NotEq)):
            equal = evaluate(node.left) == evaluate(node.comparators[0])
            return equal if isinstance(node.ops[0], ast.Eq) else not equal
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
            if node.func.id in status_checks and not node.args and not node.keywords:
                return status_checks[node.func.id]
            if node.func.id == "format":
                template, *values = [evaluate(arg) for arg in node.args]
                for index, value in enumerate(values):
                    template = template.replace(f"{{{index}}}", str(value))
                return template
        if isinstance(node, ast.BoolOp):
            for value in node.values:
                result = evaluate(value)
                if isinstance(node.op, ast.Or) and result:
                    return result
                if isinstance(node.op, ast.And) and not result:
                    return result
            return result
        raise AssertionError(f"unsupported Actions expression syntax: {ast.dump(node)}")

    tree = ast.parse(expression.replace("&&", " and ").replace("||", " or ").strip(), mode="eval")
    # Actions implicitly checks success() when a condition has no status function.
    if not status_checks["success"] and not any(
        isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id in status_checks
        for node in ast.walk(tree)
    ):
        return False
    return evaluate(tree.body)


def concurrency_for(path, event, sha, number=None, ref="refs/heads/main", inputs=None, job=None,
                    matrix=None, run_id="1", run_attempt="1"):
    workflow = yaml.safe_load(path.read_text())
    policy = workflow["jobs"][job]["concurrency"] if job else workflow["concurrency"]
    github = {"event_name": event, "sha": sha, "ref": ref, "run_id": run_id, "run_attempt": run_attempt,
              "event": {"pull_request": {"number": number or ""}}}
    if number is not None:
        github["ref"] = f"refs/pull/{number}/merge"
    group = re.sub(r"\$\{\{(.*?)\}\}",
                   lambda match: str(expression_value(match.group(1), github, inputs, matrix)), policy["group"])
    cancel = policy["cancel-in-progress"]
    if isinstance(cancel, str):
        match = re.fullmatch(r"\$\{\{(.*?)\}\}", cancel)
        if match is None:
            raise AssertionError("cancellation must be a boolean or an Actions expression")
        cancel = expression_value(match.group(1), github, inputs, matrix)
    if not isinstance(cancel, bool):
        raise AssertionError("cancellation did not evaluate to a boolean")
    return group, cancel


# Starling's repository drops Sunrise's dyna-ci and daily workflows (it builds its own APK); the other tests still
# import this module's parser and helpers.
@unittest.skipUnless(WORKFLOWS[0].exists(), "Sunrise's dyna-ci workflow is not in this repository")
class ConcurrencyTests(unittest.TestCase):
    def test_a_newer_main_push_replaces_the_older_and_a_main_dispatch_finishes(self):
        for path in WORKFLOWS + [ROOT / ".github/workflows/modding-book.yml"]:
            with self.subTest(workflow=path.name):
                first = concurrency_for(path, "push", "a" * 40)
                next_push = concurrency_for(path, "push", "b" * 40)
                self.assertEqual(first[0], next_push[0], "only the newest main head needs its checks")
                self.assertIs(next_push[1], True, "a newer main push cancels the older run")
        snapshot = concurrency_for(WORKFLOWS[0], "workflow_dispatch", "c" * 40)
        snapshot_again = concurrency_for(WORKFLOWS[0], "workflow_dispatch", "d" * 40)
        self.assertNotEqual(snapshot[0], snapshot_again[0], "a gate dispatched on a main commit is never replaced")
        self.assertNotEqual(snapshot[0], concurrency_for(WORKFLOWS[0], "push", "c" * 40)[0])
        self.assertIs(snapshot[1], False)

    def test_a_main_push_run_started_again_for_a_release_is_never_cancelled(self):
        first = concurrency_for(WORKFLOWS[0], "push", "a" * 40)
        again = concurrency_for(WORKFLOWS[0], "push", "a" * 40, run_attempt="2")
        next_push = concurrency_for(WORKFLOWS[0], "push", "b" * 40)
        self.assertNotEqual(again[0], next_push[0], "the next push does not cancel a release's gate")
        self.assertNotEqual(again[0], first[0])
        self.assertIs(again[1], False, "a release's gate never cancels a running main gate")

    def test_pr_updates_cancel_only_the_same_pr_group(self):
        for path in WORKFLOWS + [ROOT / ".github/workflows" / name for name in ("modding-book.yml", "dco.yml")]:
            with self.subTest(workflow=path.name):
                first = concurrency_for(path, "pull_request", "a" * 40, 101)
                update = concurrency_for(path, "pull_request", "b" * 40, 101)
                other_pr = concurrency_for(path, "pull_request", "c" * 40, 102)
                main = concurrency_for(path, "push", "d" * 40)
                self.assertEqual(first[0], update[0], "updates must replace checks for the same PR")
                self.assertNotEqual(first[0], other_pr[0], "one PR must not cancel another PR")
                self.assertNotEqual(first[0], main[0], "a PR must not cancel main")
                for _, cancel in (first, update, other_pr):
                    self.assertIs(cancel, True, "PR events must still cancel their previous checks")

    def test_pr_dispatches_on_one_main_head_stay_apart(self):
        for path in WORKFLOWS:
            with self.subTest(workflow=path.name):
                sha = "e" * 40
                one = concurrency_for(path, "workflow_dispatch", sha, inputs={"pr": "201"})
                other = concurrency_for(path, "workflow_dispatch", sha, inputs={"pr": "202"})
                main = concurrency_for(path, "push", sha)
                self.assertNotEqual(one[0], other[0], "two reviewers' dispatches must not replace each other")
                self.assertNotEqual(one[0], main[0], "a dispatch must not hold main's run")

    def test_daily_legs_never_run_on_pull_requests_or_pushes(self):
        for path in DAILY_LEGS + [ROOT / ".github/workflows/ignored-tests.yml"]:
            with self.subTest(workflow=path.name):
                triggers = yaml.load(path.read_text(), Loader=yaml.BaseLoader)["on"]
                self.assertEqual(set(triggers), {"workflow_call", "workflow_dispatch"})
                # fn-replace-check also takes the daily run's routing, decided when the run started.
                inputs = {"commit", "self_hosted"} if path.name == "fn-replace-check.yml" else {"commit"}
                self.assertEqual(set(triggers["workflow_call"]["inputs"]), inputs)

    def test_daily_calls_finish_and_hand_dispatches_keep_apart(self):
        for path in DAILY_LEGS:
            with self.subTest(workflow=path.name):
                daily = concurrency_for(path, "workflow_dispatch", "a" * 40, ref="refs/heads/main",
                                        inputs={"commit": "a" * 40}, run_id="10")
                daily_branch = concurrency_for(path, "workflow_dispatch", "a" * 40, ref="refs/heads/suspect",
                                               inputs={"commit": "a" * 40}, run_id="11")
                main_dispatch = concurrency_for(path, "workflow_dispatch", "b" * 40, run_id="12")
                main_again = concurrency_for(path, "workflow_dispatch", "b" * 40, run_id="13")
                branch = concurrency_for(path, "workflow_dispatch", "c" * 40, ref="refs/heads/suspect")
                branch_again = concurrency_for(path, "workflow_dispatch", "d" * 40, ref="refs/heads/suspect")
                other_branch = concurrency_for(path, "workflow_dispatch", "c" * 40, ref="refs/heads/other")
                for _, cancel in (daily, daily_branch, main_dispatch, main_again):
                    self.assertIs(cancel, False, "a daily leg and a main dispatch always finish")
                self.assertNotIn(daily_branch[0], (branch[0], daily[0]),
                                 "a hand dispatch on a branch never displaces a daily leg")
                self.assertNotEqual(main_dispatch[0], main_again[0], "a dispatch on main is never folded into another")
                self.assertEqual(branch[0], branch_again[0], "a newer dispatch on a branch replaces the older")
                self.assertIs(branch_again[1], True)
                self.assertNotEqual(other_branch[0], branch[0], "other refs never displace each other")

if __name__ == "__main__":
    unittest.main()
