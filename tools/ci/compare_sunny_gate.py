"""Compare signed Sunny CI receipts with a verified Sunrise GitHub Actions attempt."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys


REPO = "sunrise-org/sunrise"
REPO_ID = "1438526794"
TARGET = "refs/heads/main"
WORKFLOW = ".github/workflows/dyna-ci.yml"
WORKFLOW_ID = 412698787
WORKFLOW_BLOB = "b257fb751c0f53791b0afd073282df0497cca5b2"
ACTIONS_APP = 15368
DISPATCH_FIELDS = ("repo", "target", "policy_ref", "toolchain_digest", "inputs_digest", "image_digest", "memory",
                   "checks", "parity_max_seconds", "trusted_main")
CHECK_FIELDS = ("name", "argv", "max_seconds")
RECEIPT_FIELDS = {"kind", "version", "repo", "github_repo_id", "pr", "target", "base", "head", "generation",
                  "checked_tree", "policy_digest", "toolchain_digest", "inputs_digest", "job", "lease",
                  "runner", "operator", "image_digest", "checks"}
CHECKS = ("changes", "verify-static", "lint", "verify", "format")
PARITY = "affected-parity"
OUTCOMES = {"pass", "fail", "timeout", "error"}
ACTIONS_OUTCOMES = {"success": "pass", "failure": "fail", "timed_out": "timeout"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique_object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate JSON key")
    return result


def decode(data):
    return json.loads(data, object_pairs_hook=unique_object)


def hex_id(value, length):
    return isinstance(value, str) and re.fullmatch(rf"[0-9a-f]{{{length}}}", value) and value != "0" * length


def digest(dispatch, base, harnesses):
    require(set(dispatch) == set(DISPATCH_FIELDS), "unexpected dispatch fields")
    dispatch = {key: dispatch[key] for key in DISPATCH_FIELDS}
    require(dispatch["repo"] == REPO and dispatch["target"] == TARGET and dispatch["trusted_main"] is False,
            "expected the Sunrise PR gate policy")
    require(hex_id(dispatch["policy_ref"], 40) and all(hex_id(dispatch[key], 64)
            for key in ("toolchain_digest", "inputs_digest")), "dispatch pins must be filled")
    require(tuple(check["name"] for check in dispatch["checks"]) == CHECKS, "unexpected dispatch jobs")
    require(all(set(check) == set(CHECK_FIELDS) for check in dispatch["checks"]), "unexpected dispatch job fields")
    dispatch["checks"] = [{key: check[key] for key in CHECK_FIELDS} for check in dispatch["checks"]]
    checks = dispatch["checks"].copy()
    if harnesses is not None:
        checks.append({"name": PARITY, "argv": ["python3", "tools/parity.py", "--changed", base],
                       "max_seconds": dispatch["parity_max_seconds"]})
    data = json.dumps(["sunny-ci-v1", dispatch, checks], separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(data.encode()).hexdigest()


def git(*args):
    return subprocess.check_output(["git", *args], text=True, timeout=30).strip()


def verify_attempt(evidence):
    require(evidence["repo"] == REPO and evidence["github_repo_id"] == REPO_ID and evidence["target"] == TARGET,
            "wrong GitHub repository or target")
    require(evidence["event"] == "pull_request" and evidence["workflow_id"] == WORKFLOW_ID
            and evidence["path"] == WORKFLOW and evidence["app_id"] == ACTIONS_APP, "wrong workflow or check source")
    require(all(type(evidence[key]) is int and evidence[key] > 0
                for key in ("pr", "run_id", "run_attempt")), "missing run, attempt or PR identity")
    require(type(evidence["heavy"]) is bool and evidence["cancelled"] is False,
            "expected a verified heavy-route decision and uncancelled attempt")
    base, head, merge, tree = (evidence[key] for key in ("base", "head", "merge", "checked_tree"))
    require(all(hex_id(value, 40) for value in (base, head, merge, tree)), "invalid commit or tree ID")
    require(git("rev-list", "--parents", "-n", "1", merge).split() == [merge, base, head],
            "test merge parents differ from the stated revision")
    require(git("rev-parse", f"{merge}^{{tree}}", f"{head}^{{tree}}").splitlines() == [tree, tree],
            "GitHub test merge and Sunny head have different trees")
    require(git("rev-parse", f"{merge}:{WORKFLOW}") == WORKFLOW_BLOB, "GitHub tested an unreviewed workflow")
    subprocess.run(["git", "merge-base", "--is-ancestor", base, head], check=True, timeout=30)

    conclusions = {}
    for job in evidence["jobs"]:
        name = job["name"]
        if name not in CHECKS:
            continue
        require(name not in conclusions, f"duplicate Actions job {name}")
        require(job["run_id"] == evidence["run_id"] and job["run_attempt"] == evidence["run_attempt"]
                and job["head_sha"] == head and job["status"] == "completed", f"unbound Actions job {name}")
        conclusions[name] = job["conclusion"]
    require(set(conclusions) == set(CHECKS), "incomplete Actions job list")
    if conclusions["changes"] != "success" or evidence["heavy"]:
        expected = {"changes", "verify-static", "lint", "verify"}
    else:
        expected = {"changes", "verify-static", "format"}
    for name, conclusion in conclusions.items():
        require(conclusion in ACTIONS_OUTCOMES if name in expected else conclusion == "skipped",
                f"unexpected Actions conclusion for {name}: {conclusion}")
    return {name: ACTIONS_OUTCOMES[conclusions[name]] for name in CHECKS if name in expected}


def outcomes(entries, names):
    reports = {}
    for entry in entries:
        require(set(entry) == {"name", "outcome"}, "unexpected receipt outcome fields")
        name, outcome = entry["name"], entry["outcome"]
        require(name in names and name not in reports and outcome in OUTCOMES, f"invalid receipt outcome for {name}")
        reports[name] = outcome
    return {name: reports.get(name, "missing") for name in names}


def verify_receipt(data, signature, allowed_signers, evidence, dispatch):
    receipt = decode(data)
    require(RECEIPT_FIELDS <= set(receipt) <= RECEIPT_FIELDS | {"parity_harnesses", "snapshot_digest"},
            "unexpected receipt fields")
    runner = receipt["runner"]
    require(isinstance(runner, str) and re.fullmatch(r"[A-Za-z0-9_.:-]+", runner), "invalid runner principal")
    result = subprocess.run(["ssh-keygen", "-Y", "verify", "-f", str(allowed_signers), "-I", runner,
                             "-n", "sunny-runner", "-s", str(signature)], input=data, capture_output=True, timeout=30)
    require(result.returncode == 0, f"invalid SSHSIG or unapproved runner {runner}")
    require(receipt["kind"] == "ci-gate" and type(receipt["version"]) is int and receipt["version"] == 1
            and receipt.get("snapshot_digest") is None, "expected a v1 CI gate receipt")
    for field in ("repo", "github_repo_id", "pr", "target", "base", "head", "checked_tree", "generation"):
        require(type(receipt[field]) is type(evidence[field]) and receipt[field] == evidence[field],
                f"receipt differs from the expected revision in {field}")
    require(type(receipt["generation"]) is int and receipt["generation"] > 0, "invalid receipt generation")
    for key in ("job", "lease", "operator", "image_digest"):
        require(isinstance(receipt[key], str) and receipt[key], f"missing receipt {key}")
    for key in ("toolchain_digest", "inputs_digest"):
        require(receipt[key] == dispatch[key], f"receipt {key} differs from policy")
    if dispatch["image_digest"] is not None:
        require(receipt["image_digest"] == dispatch["image_digest"], "receipt image differs from policy")

    harnesses = evidence["parity_harnesses"]
    if harnesses is not None:
        require(isinstance(harnesses, list) and all(isinstance(name, str) and name for name in harnesses)
                and harnesses == sorted(set(harnesses)), "invalid trusted harness selection")
        parity = outcomes(receipt["parity_harnesses"], harnesses)
    else:
        require(receipt.get("parity_harnesses") is None, "unexpected receipt harnesses")
        parity = {}
    require(receipt["policy_digest"] == digest(dispatch, evidence["base"], harnesses), "receipt policy digest differs")
    checks = outcomes(receipt["checks"], CHECKS if harnesses is None else (*CHECKS, PARITY))
    if checks.get(PARITY) == "pass":
        require(not {"fail", "timeout"}.intersection(parity.values()), "parity check disagrees with its harnesses")
    return runner, checks, parity


def compare(actions, runner, parity):
    incomplete = {"error", "missing"}
    result = 0
    for job, outcome in runner.items():
        expected = actions.get(job)
        if outcome in incomplete:
            status = "incomplete evidence"
            result = 2
        elif expected is None:
            status = "Sunny only"
        elif expected == outcome:
            status = "match"
        else:
            status = "DIFF"
            result = max(result, 1)
        print(f"{job:16}  {expected or '—':8}  {outcome:8}  {status}")
    for name, outcome in sorted(parity.items()):
        if outcome in incomplete:
            print(f"  {name}: {outcome} (incomplete evidence)")
            result = 2
        else:
            print(f"  {name}: {outcome}")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--github", required=True, type=Path, help="verified attempt and exact revision JSON")
    parser.add_argument("--dispatch", required=True, type=Path, help="rendered dispatcher policy JSON")
    parser.add_argument("--allowed-signers", required=True, type=Path)
    parser.add_argument("--receipt", required=True, nargs=2, action="append", type=Path, metavar=("JSON", "SIG"))
    args = parser.parse_args()
    try:
        evidence = decode(args.github.read_bytes())
        dispatch = decode(args.dispatch.read_bytes())
        actions = verify_attempt(evidence)
        result = 0
        for payload, signature in args.receipt:
            runner, checks, parity = verify_receipt(payload.read_bytes(), signature, args.allowed_signers,
                                                   evidence, dispatch)
            print(f"Actions run {evidence['run_id']} attempt {evidence['run_attempt']} vs {runner}")
            print(f"{'Job':16}  {'Actions':8}  {'Sunny':8}  Comparison")
            result = max(result, compare(actions, checks, parity))
        return result
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"Cannot compare: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
