"""Trusted CLI subcommands for .github/workflows/mod-api-gate.yml and mod-api-gate-pr.yml."""

from __future__ import annotations

import argparse, hashlib, inspect, io, json, os, re, subprocess, sys, time, urllib.parse, zipfile
from pathlib import Path

_ROOT = Path(__file__).resolve().parents[2]
if str(_ROOT) not in sys.path:
    sys.path.insert(0, str(_ROOT))

from tools.ci.branch_mod_api_gate import (
    ApiError, NON_BREAKING_VERDICTS, VALID_VERDICTS, _has_ctl, check_repo_and_pr, enforce_branch_mod_api_gate,
    github_api_download_bytes, github_api_get, github_api_post, is_pr_number, is_protected_mod_api_branch, is_sha,
    is_valid_repo_id, lookup_repo_id, owner_ids_for_base, reject_duplicate_keys, verify_diff_sha256,
    verify_owner_approval,
)

STATUS_CONTEXT_PREFIX, TRIGGER_ARTIFACT_NAME, TRIGGER_ARTIFACT_FILE = "mod-api-gate", "mod-api-gate-pr", "trigger.json"
MAX_TRIGGER_ARCHIVE_BYTES, MAX_TRIGGER_JSON_BYTES, MAX_DISCOVERED_PRS = 8192, 256, 250
_POS_INT_RE = re.compile(r"^[1-9][0-9]{0,18}$")
_REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")


def _parse_pos_int(raw: str, label: str) -> int:
    if not isinstance(raw, str) or _POS_INT_RE.fullmatch(raw) is None:
        raise ValueError(f"invalid {label}: {raw!r}")
    return int(raw)

def _valid_base_ref(base_ref: object) -> bool:
    return isinstance(base_ref, str) and bool(base_ref) and not _has_ctl(base_ref) and not {"", ".", ".."}.intersection(base_ref.split("/"))

def status_context(base_ref: str) -> str:
    if not is_protected_mod_api_branch(base_ref) or not _valid_base_ref(branch := base_ref.removeprefix("refs/heads/")):
        raise ValueError(f"invalid protected mod-API base branch: {base_ref!r}")
    if branch.isascii() and branch == branch.lower() and "#" not in branch:
        return f"{STATUS_CONTEXT_PREFIX}/{branch}"
    return f"{STATUS_CONTEXT_PREFIX}/{branch}#{hashlib.sha256(branch.encode('utf-8')).hexdigest()[:12]}"

def _valid_target_url(value: str) -> str:
    if not isinstance(value, str) or not value or _has_ctl(value):
        return ""
    parsed = urllib.parse.urlsplit(value)
    return value if parsed.scheme in ("https", "http") and parsed.netloc else ""

def _make_fetch(token: str, api_url: str, api_get=None):
    if api_get is None:
        return lambda p, *, paginate=False, max_pages=50, allowed_paths=None: github_api_get(
            p, token=token, api_url=api_url, paginate=paginate, max_pages=max_pages, allowed_paths=allowed_paths)
    try:
        params = inspect.signature(api_get).parameters
    except (TypeError, ValueError):
        params = {}
    has_var_kw = any(p.kind == inspect.Parameter.VAR_KEYWORD for p in params.values())
    def _wrapped(p: str, *, paginate: bool = False, max_pages: int = 50, allowed_paths: frozenset[str] | None = None):
        kw: dict[str, object] = {"paginate": paginate}
        if has_var_kw or "max_pages" in params:
            kw["max_pages"] = max_pages
        if has_var_kw or "allowed_paths" in params:
            kw["allowed_paths"] = allowed_paths
        return api_get(p, **kw)
    return _wrapped

def _cap_prs(found: list[str], max_prs: int) -> tuple[list[str] | None, str]:
    return (None, f"found {len(found)} open PRs, exceeding cap {max_prs}") if len(found) > max_prs else (found, "")

def _extract_trigger_from_zip(archive_bytes: bytes) -> dict[str, object]:
    try:
        with zipfile.ZipFile(io.BytesIO(archive_bytes)) as zf:
            infos = zf.infolist()
            if len(infos) != 1 or infos[0].filename != TRIGGER_ARTIFACT_FILE or not (0 < infos[0].file_size <= MAX_TRIGGER_JSON_BYTES):
                raise ApiError("invalid trigger artifact archive contents")
            with zf.open(infos[0], "r") as handle:
                raw = handle.read(MAX_TRIGGER_JSON_BYTES + 1)
    except ApiError:
        raise
    except Exception as error:
        raise ApiError(f"corrupt trigger artifact archive: {error}") from None
    if not raw or len(raw) > MAX_TRIGGER_JSON_BYTES:
        raise ApiError("trigger artifact payload exceeds size limit")
    try:
        doc = json.loads(raw.decode("utf-8"), object_pairs_hook=reject_duplicate_keys)
    except (UnicodeDecodeError, ValueError) as error:
        raise ApiError(f"malformed trigger artifact JSON: {error}") from None
    if not isinstance(doc, dict):
        raise ApiError(f"invalid payload in trigger artifact: {doc!r}")
    keys = set(doc.keys())
    if keys == {"pr"}:
        if type(pr_val := doc["pr"]) is not int or not is_pr_number(str(pr_val)):
            raise ApiError(f"invalid PR payload in trigger artifact: {doc!r}")
        return {"pr": pr_val}
    if keys == {"push_ref"}:
        ref_val = doc["push_ref"]
        if (type(ref_val) is not str or not ref_val.startswith("refs/heads/")
                or not is_protected_mod_api_branch(ref_val) or not _valid_base_ref(ref_val.removeprefix("refs/heads/"))):
            raise ApiError(f"invalid push_ref payload in trigger artifact: {doc!r}")
        return {"push_ref": ref_val}
    raise ApiError(f"invalid payload in trigger artifact: {doc!r}")

def _parse_event_prs(event_prs_json: str, max_prs: int) -> tuple[list[str] | None, str]:
    if not event_prs_json.strip():
        return [], ""
    try:
        raw_prs = json.loads(event_prs_json)
    except ValueError as error:
        return None, f"malformed workflow_run pull_requests JSON: {error}"
    raw_prs = [] if raw_prs is None else raw_prs
    if not isinstance(raw_prs, list):
        return None, "workflow_run pull_requests must be a JSON list"
    found: list[str] = []
    for item in raw_prs:
        if not isinstance(item, dict) or type(num := item.get("number")) is not int or not is_pr_number(str(num)):
            return None, "invalid pull request entry in workflow_run payload"
        if (s := str(num)) not in found:
            found.append(s)
    return _cap_prs(found, max_prs) if found else ([], "")

def _list_open_pulls(fetch, repository: str, *, token: str, api_url: str, repo_id: int | None = None,
                     api_get=None, branch: str | None = None, max_pages: int = 20) -> list[dict]:
    rid = repo_id if repo_id is not None else (lookup_repo_id(repository, token=token, api_url=api_url) if api_get is None else None)
    allowed = frozenset({f"/repos/{repository}/pulls", *([f"/repositories/{rid}/pulls"] if rid is not None else [])})
    query = f"state=open&base={urllib.parse.quote(branch, safe='')}&per_page=100" if branch else "state=open&per_page=100"
    pulls = fetch(f"repos/{repository}/pulls?{query}", paginate=True, max_pages=max_pages, allowed_paths=allowed)
    if not isinstance(pulls, list) or not all(isinstance(p, dict) for p in pulls):
        raise ApiError("invalid pull requests listing response")
    return pulls

def _open_prs_for_branch(fetch, repository: str, branch: str, *, token: str, api_url: str,
                         api_get=None, max_prs: int = MAX_DISCOVERED_PRS) -> tuple[list[str] | None, str]:
    try:
        pulls = _list_open_pulls(fetch, repository, token=token, api_url=api_url, api_get=api_get, branch=branch)
    except ApiError as error:
        return None, f"failed to list open PRs for {branch}: {error}"
    numbers: set[int] = set()
    for item in pulls:
        if item.get("state") == "open":
            if type(num := item.get("number")) is not int or not is_pr_number(str(num)):
                return None, "invalid pull request number in branch listing"
            if "base" in item and (not isinstance(base := item["base"], dict) or base.get("ref") != branch):
                return None, f"invalid base ref in branch listing for PR #{num}"
            numbers.add(num)
    return _cap_prs([str(n) for n in sorted(numbers)], max_prs)

def _open_protected_prs(fetch, repository: str, *, token: str, api_url: str, api_get=None,
                        match_head_sha: str | None = None) -> tuple[list[str] | None, list[str], str]:
    try:
        pulls = _list_open_pulls(fetch, repository, token=token, api_url=api_url, api_get=api_get)
    except ApiError as error:
        return None, [], f"failed to list open PRs: {error}"
    all_nums, matched_nums = set(), set()
    for item in pulls:
        if item.get("state") != "open":
            continue
        base = item.get("base")
        if not isinstance(base, dict) or not isinstance(base_ref := base.get("ref"), str):
            return None, [], "invalid pull request base metadata in open PR listing"
        if not is_protected_mod_api_branch(base_ref):
            continue
        if type(num := item.get("number")) is not int or not is_pr_number(str(num)):
            return None, [], "invalid pull request number in open PR listing"
        all_nums.add(num)
        if match_head_sha is not None:
            head = item.get("head")
            if not isinstance(head, dict) or not is_sha(item_head := head.get("sha")):
                return None, [], f"invalid head SHA for PR #{num} in open PR listing"
            if item_head == match_head_sha:
                matched_nums.add(num)
    return [str(n) for n in sorted(all_nums)], [str(n) for n in sorted(matched_nums)], ""

def discover_prs(*, event: str, repository: str, token: str, api_url: str = "https://api.github.com",
                 pr: str = "", run_id: str = "", event_prs_json: str = "", push_ref: str = "",
                 run_conclusion: str = "", run_head_sha: str = "", run_event: str = "",
                 run_head_branch: str = "", github_ref: str = "", default_branch: str = "",
                 max_prs: int = MAX_DISCOVERED_PRS, api_get=None, download_bytes=None) -> tuple[list[str] | None, str]:
    if not isinstance(repository, str) or not _REPO_RE.fullmatch(repository):
        return None, f"invalid repository name: {repository!r}"
    if type(max_prs) is not int or max_prs < 1:
        return None, f"invalid max_prs: {max_prs!r}"
    if event == "workflow_dispatch":
        if (not isinstance(github_ref, str) or not github_ref or not isinstance(default_branch, str)
                or not default_branch or not _valid_base_ref(default_branch)
                or github_ref != f"refs/heads/{default_branch}"):
            return None, f"workflow_dispatch refused on non-default ref {github_ref!r} (expected refs/heads/{default_branch!r})"
        return ([pr], "") if is_pr_number(pr) else (None, f"invalid pull request number: {pr!r}")
    fetch = _make_fetch(token, api_url, api_get)
    if event == "schedule":
        all_prs, _, err = _open_protected_prs(fetch, repository, token=token, api_url=api_url, api_get=api_get)
        return (None, err) if all_prs is None else _cap_prs(all_prs, max_prs)
    if event == "workflow_run":
        if run_event != "push":
            found_event, err = _parse_event_prs(event_prs_json, max_prs)
            if found_event is None or found_event:
                return found_event, err
        if run_conclusion and run_conclusion != "success":
            if run_event == "push":
                if is_protected_mod_api_branch(run_head_branch) and _valid_base_ref(branch := run_head_branch.removeprefix("refs/heads/")):
                    return _open_prs_for_branch(fetch, repository, branch, token=token, api_url=api_url, api_get=api_get, max_prs=max_prs)
                all_prs, _, err = _open_protected_prs(fetch, repository, token=token, api_url=api_url, api_get=api_get)
                return (None, err) if all_prs is None else _cap_prs(all_prs, max_prs)
            all_prs, matched, err = _open_protected_prs(
                fetch, repository, token=token, api_url=api_url, api_get=api_get,
                match_head_sha=run_head_sha if is_sha(run_head_sha) else None)
            return (None, err) if all_prs is None else _cap_prs(matched if matched else all_prs, max_prs)
        try:
            run_int = _parse_pos_int(run_id, "workflow_run id")
            listing = fetch(f"repos/{repository}/actions/runs/{run_int}/artifacts?per_page=100", paginate=False)
        except (ValueError, ApiError) as error:
            return None, f"failed to inspect triggering workflow_run artifacts: {error}"
        if not isinstance(listing, dict) or not isinstance(artifacts := listing.get("artifacts"), list):
            return None, "invalid workflow_run artifacts listing"
        named = [item for item in artifacts if isinstance(item, dict) and item.get("name") == TRIGGER_ARTIFACT_NAME]
        if not named:
            return [], ""
        if len(named) != 1:
            return None, f"expected one {TRIGGER_ARTIFACT_NAME} artifact, found {len(named)}"
        art, wr = named[0], named[0].get("workflow_run")
        if (art.get("expired") is not False or not is_valid_repo_id(art_id := art.get("id"))
                or type(size := art.get("size_in_bytes")) is not int or not (0 < size <= MAX_TRIGGER_ARCHIVE_BYTES)
                or not isinstance(wr, dict) or wr.get("id") != run_int):
            return None, "trigger artifact metadata failed validation"
        dl = download_bytes or (lambda p: github_api_download_bytes(p, token=token, api_url=api_url, max_bytes=MAX_TRIGGER_ARCHIVE_BYTES))
        try:
            payload = _extract_trigger_from_zip(dl(f"repos/{repository}/actions/artifacts/{art_id}/zip"))
        except ApiError as error:
            return None, str(error)
        if "pr" in payload:
            return _cap_prs([str(payload["pr"])], max_prs)
        branch = str(payload["push_ref"]).removeprefix("refs/heads/")
        return _open_prs_for_branch(fetch, repository, branch, token=token, api_url=api_url, api_get=api_get, max_prs=max_prs)
    if event == "push":
        if not is_protected_mod_api_branch(push_ref) or not _valid_base_ref(branch := push_ref.removeprefix("refs/heads/")):
            return None, f"push ref {push_ref!r} is not a protected mod-API branch"
        return _open_prs_for_branch(fetch, repository, branch, token=token, api_url=api_url, api_get=api_get, max_prs=max_prs)
    return None, f"unsupported discovery event: {event!r}"

def _fetch_live_pr(fetch, repository: str, pr_number: str) -> tuple[int, str, str, str, object, object]:
    data = fetch(f"repos/{repository}/pulls/{pr_number}", paginate=False)
    if not isinstance(data, dict) or data.get("state") != "open":
        raise ApiError(f"pull request #{pr_number} is not open or returned invalid metadata")
    base, head = data.get("base"), data.get("head")
    base_repo = base.get("repo") if isinstance(base, dict) else None
    if not isinstance(base, dict) or not isinstance(head, dict) or not isinstance(base_repo, dict):
        raise ApiError("invalid pull request metadata: missing base or head")
    if base_repo.get("full_name") != repository or not is_valid_repo_id(repo_id := base_repo.get("id")):
        raise ApiError("pull request base repository does not match current repository or lacks valid id")
    base_ref, reported_base, head_sha = base.get("ref"), base.get("sha"), head.get("sha")
    if not _valid_base_ref(base_ref) or not is_sha(reported_base) or not is_sha(head_sha):
        raise ApiError("invalid pull request base ref, base SHA, or head SHA")
    return repo_id, base_ref, reported_base, head_sha, data.get("mergeable"), data.get("merge_commit_sha")

def _fetch_live_ref(fetch, repository: str, base_ref: str) -> str:
    ref_data = fetch(f"repos/{repository}/git/ref/heads/{urllib.parse.quote(base_ref, safe='')}", paginate=False)
    ref_obj = ref_data.get("object") if isinstance(ref_data, dict) else None
    if not isinstance(ref_data, dict) or ref_data.get("ref") != f"refs/heads/{base_ref}" or not isinstance(ref_obj, dict) or ref_obj.get("type") != "commit" or not is_sha(live_base := ref_obj.get("sha")):
        raise ApiError("invalid live base ref proof: expected exact branch and commit SHA")
    return live_base

def _open_sibling_prs(fetch, repository: str, repo_id: int, base_ref: str, head_sha: str, pr_number: str,
                      *, token: str, api_url: str, api_get=None) -> list[str]:
    pulls = _list_open_pulls(fetch, repository, token=token, api_url=api_url, repo_id=repo_id, api_get=api_get, branch=base_ref)
    matching: set[int] = set()
    for item in pulls:
        num = item.get("number")
        if item.get("state") != "open" or type(num) is not int or not is_pr_number(str(num)):
            raise ApiError("invalid pull request entry in open PR listing")
        base, head = item.get("base"), item.get("head")
        base_repo = base.get("repo") if isinstance(base, dict) else None
        if (not isinstance(base, dict) or not isinstance(head, dict) or not isinstance(base_repo, dict)
                or base.get("ref") != base_ref or base_repo.get("full_name") != repository
                or ("id" in base_repo and base_repo["id"] != repo_id) or not is_sha(item_head := head.get("sha"))):
            raise ApiError(f"invalid metadata for PR #{num} in open PR listing")
        if item_head == head_sha:
            matching.add(num)
    if int(pr_number) not in matching:
        raise ApiError(f"PR #{pr_number} not present in live open PR listing for {base_ref}")
    return [str(n) for n in sorted(matching) if str(n) != pr_number]

def _status_description(description: str) -> str:
    return " ".join(description.split())[:140]

def _status_unchanged(fetch, repository: str, head_sha: str, ctx: str, state: str, desc: str = "") -> bool:
    try:
        combined = fetch(f"repos/{repository}/commits/{head_sha}/status", paginate=False)
    except ApiError:
        return False
    if not isinstance(combined, dict) or not isinstance(statuses := combined.get("statuses"), list):
        return False
    ctx_fold = ctx.casefold()
    want_desc = _status_description(desc)
    for entry in statuses:
        if isinstance(entry, dict) and isinstance(entry_ctx := entry.get("context"), str) and entry_ctx.casefold() == ctx_fold:
            if entry.get("state") != state:
                return False
            return True if state == "failure" else entry.get("description") == want_desc
    return False

def _post_status(repository: str, head_sha: str, context: str, state: str, description: str, target_url: str,
                 *, token: str, api_url: str, api_post=None) -> None:
    body: dict[str, object] = {"state": state, "context": context, "description": _status_description(description)}
    if valid_url := _valid_target_url(target_url):
        body["target_url"] = valid_url
    (api_post or (lambda p, b: github_api_post(p, b, token=token, api_url=api_url)))(f"repos/{repository}/statuses/{head_sha}", body)


def resolve_pr_live(*, repository: str, pr_number: str, token: str, api_url: str = "https://api.github.com",
                    invalidate_pending: bool = False, publish_failure: bool = False, skip_if_unchanged: bool = False,
                    target_url: str = "", refresh_seconds: float = 30.0, poll_seconds: float = 3.0,
                    api_get=None, api_post=None, clock=time.monotonic, sleeper=time.sleep) -> tuple[dict[str, str] | None, str]:
    if err := check_repo_and_pr(repository, pr_number):
        return None, err
    fetch = _make_fetch(token, api_url, api_get)
    deadline, waiting, last_head_sha, last_base_ref = clock() + refresh_seconds, "GitHub has not returned a fresh test merge", None, ""

    def fail(reason: str) -> tuple[None, str]:
        if (publish_failure or invalidate_pending) and last_head_sha is not None and last_base_ref:
            try:
                ctx = status_context(last_base_ref)
                desc = _status_description(f"PR #{pr_number} -> {last_base_ref}: {reason}")
                if not (skip_if_unchanged and _status_unchanged(fetch, repository, last_head_sha, ctx, "failure", desc)):
                    _post_status(repository, last_head_sha, ctx, "failure", desc,
                                 target_url, token=token, api_url=api_url, api_post=api_post)
            except (ApiError, ValueError):
                pass
        return None, reason

    while True:
        try:
            repo_id, base_ref, reported_base, head_sha, mergeable, merge_sha = _fetch_live_pr(fetch, repository, pr_number)
        except ApiError as error:
            return fail(str(error))
        if not is_protected_mod_api_branch(base_ref):
            return {"active": "false", "pr_number": pr_number, "repo_id": str(repo_id),
                    "base_ref": base_ref, "base_sha": reported_base, "head_sha": head_sha, "merge_sha": ""}, ""
        if invalidate_pending and (head_sha, base_ref) != (last_head_sha, last_base_ref):
            try:
                _post_status(repository, head_sha, status_context(base_ref), "pending",
                             f"PR #{pr_number} -> {base_ref}: evaluating mod-API gate",
                             target_url, token=token, api_url=api_url, api_post=api_post)
            except (ApiError, ValueError) as error:
                return None, f"failed to invalidate stale commit status on {head_sha[:12]}: {error}"
        last_head_sha, last_base_ref = head_sha, base_ref
        if mergeable is not None and type(mergeable) is not bool:
            return fail("invalid pull request mergeability")
        if mergeable is None:
            waiting = "GitHub is still computing the test merge"
        else:
            candidate: tuple[str, str, str] | None = None
            if mergeable is True:
                if not is_sha(merge_sha):
                    return fail("GitHub did not name a valid test merge SHA")
                try:
                    commit = fetch(f"repos/{repository}/git/commits/{merge_sha}", paginate=False)
                except ApiError as error:
                    return fail(f"GitHub API check failed for test merge commit: {error}")
                parents = commit.get("parents") if isinstance(commit, dict) else None
                if (not isinstance(commit, dict) or commit.get("sha") != merge_sha or not isinstance(parents, list)
                        or len(parents) != 2 or not all(isinstance(p, dict) and is_sha(p.get("sha")) for p in parents)):
                    return fail("invalid test merge commit proof: expected named SHA and two parents")
                candidate = (merge_sha, parents[0]["sha"], parents[1]["sha"])
            try:
                live_base = _fetch_live_ref(fetch, repository, base_ref)
            except ApiError as error:
                return fail(str(error))
            if candidate is None:
                if reported_base == live_base:
                    return fail("pull request conflicts with live base; no test merge available")
                waiting = "GitHub reports a conflict against an older base"
            elif (candidate[1], candidate[2]) == (live_base, head_sha):
                return {"active": "true", "pr_number": pr_number, "repo_id": str(repo_id), "base_ref": base_ref,
                        "base_sha": live_base, "head_sha": head_sha, "merge_sha": candidate[0]}, ""
            else:
                waiting = "test merge parents do not match live base and observed PR head"
        if (left := deadline - clock()) <= 0:
            return fail(f"no fresh test merge within selection budget: {waiting}")
        sleeper(min(poll_seconds, left))

def publish_status(*, repository: str, pr_number: str, repo_id: int, base_ref: str, base_sha: str, head_sha: str,
                   surface_result: str, gate_result: str, verdict: str, target_url: str, token: str,
                   git_text, api_url: str = "https://api.github.com", skip_if_unchanged: bool = False,
                   api_get=None, api_post=None) -> tuple[int, str]:
    if err := check_repo_and_pr(repository, pr_number):
        return 1, err
    if not is_valid_repo_id(repo_id) or not is_sha(base_sha) or not is_sha(head_sha):
        return 1, "invalid publish-status parameters"
    try:
        ctx = status_context(base_ref)
    except ValueError:
        return 1, "invalid publish-status parameters"
    fetch = _make_fetch(token, api_url, api_get)
    passed, downgraded, reason = (surface_result == "success" and gate_result == "success"), False, ""
    siblings: list[str] = []
    if passed:
        if verdict not in VALID_VERDICTS:
            passed, downgraded, reason = False, True, f"invalid verdict {verdict!r}"
        else:
            try:
                live_rid, live_ref, _, live_head, _, _ = _fetch_live_pr(fetch, repository, pr_number)
                if (live_rid, live_ref, live_head) != (repo_id, base_ref, head_sha):
                    passed, downgraded, reason = False, True, "live PR state changed before status publish"
                elif _fetch_live_ref(fetch, repository, base_ref) != base_sha:
                    passed, downgraded, reason = False, True, "live base branch moved before status publish"
                else:
                    owner_ids: frozenset[int] = frozenset()
                    if verdict not in NON_BREAKING_VERDICTS:
                        owner_ids, owner_err = owner_ids_for_base(base_sha, git_text)
                        ok, detail = (verify_owner_approval(repository, pr_number, head_sha, owner_ids, api_get=fetch, repo_id=repo_id)
                                      if owner_ids else (False, owner_err))
                        if not ok:
                            passed, downgraded, reason = False, True, detail
                    if passed:
                        siblings = _open_sibling_prs(fetch, repository, repo_id, base_ref, head_sha, pr_number,
                                                     token=token, api_url=api_url, api_get=api_get)
                        if siblings and verdict not in NON_BREAKING_VERDICTS:
                            for sibling_pr in siblings:
                                sib_ok, sib_detail = verify_owner_approval(
                                    repository, sibling_pr, head_sha, owner_ids, api_get=fetch, repo_id=repo_id)
                                if not sib_ok:
                                    passed, downgraded, reason = (
                                        False, True,
                                        f"sibling PR #{sibling_pr} sharing {head_sha[:12]} on {base_ref} lacks approval: {sib_detail}",
                                    )
                                    break
            except ApiError as error:
                passed, downgraded, reason = False, True, f"live re-verification failed: {error}"
    state = "success" if passed else "failure"
    if passed:
        shared_prs = sorted({int(pr_number), *(int(s) for s in siblings)})
        pr_label = f"PR #{shared_prs[0]}" if len(shared_prs) == 1 else f"PRs {','.join(f'#{n}' for n in shared_prs)}"
        desc = _status_description(f"{pr_label} -> {base_ref} ({base_sha[:9]}..{head_sha[:9]}): {verdict}")
    else:
        desc = _status_description(f"PR #{pr_number} -> {base_ref}: {reason or f'surface={surface_result}, gate={gate_result}'}")
    if skip_if_unchanged and _status_unchanged(fetch, repository, head_sha, ctx, state, desc):
        return (1 if downgraded else 0), f"Unchanged {ctx}={state} on {head_sha[:12]} ({desc}); skipped status write.\n"
    try:
        _post_status(repository, head_sha, ctx, state, desc, target_url, token=token, api_url=api_url, api_post=api_post)
    except ApiError as error:
        return 1, f"failed to publish commit status on {head_sha[:12]}: {error}"
    return (1 if downgraded else 0), f"Published {ctx}={state} on {head_sha[:12]} ({desc}).\n"


def _git_text(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=_ROOT, check=True, capture_output=True, text=True).stdout

def _emit_outputs(outputs: dict[str, str]) -> None:
    lines = "".join(f"{k}={v}\n" for k, v in outputs.items())
    if output_path := os.environ.get("GITHUB_OUTPUT"):
        with open(output_path, "a", encoding="utf-8") as handle:
            handle.write(lines)
    else:
        sys.stdout.write(lines)

def _append_summary(text: str) -> None:
    if summary_path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary_path, "a", encoding="utf-8") as handle:
            handle.write(f"### Branch mod-API gate\n\n```text\n{text}```\n")

def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Trusted CLI for the branch-level mod-API gate.")
    sub = parser.add_subparsers(dest="command", required=True)
    p_disc, p_res, p_chk, p_pub = (sub.add_parser(n) for n in ("discover", "resolve-pr", "check", "publish-status"))
    p_disc.add_argument("--event", required=True)
    for flag in ("--pr", "--run-id", "--event-prs-json", "--push-ref", "--run-conclusion", "--run-head-sha",
                 "--run-event", "--run-head-branch", "--github-ref", "--default-branch"):
        p_disc.add_argument(flag, default="")
    p_disc.add_argument("--max-prs", type=int, default=MAX_DISCOVERED_PRS)
    p_res.add_argument("--pr", required=True)
    p_res.add_argument("--invalidate-pending", action="store_true")
    p_res.add_argument("--publish-failure", action="store_true")
    p_res.add_argument("--skip-if-unchanged", action="store_true")
    p_res.add_argument("--target-url", default="")
    for flag in ("--event", "--base-ref", "--pr", "--repo-id", "--base-sha", "--head-sha", "--expected-diff-sha256"):
        p_chk.add_argument(flag, required=True)
    p_chk.add_argument("--diff-json", type=Path, required=True)
    p_chk.add_argument("--expected-old-hash", default=None)
    p_chk.add_argument("--expected-new-hash", default=None)
    for flag in ("--pr", "--repo-id", "--base-ref", "--base-sha", "--head-sha", "--surface-result", "--gate-result", "--verdict", "--target-url"):
        p_pub.add_argument(flag, required=True)
    p_pub.add_argument("--skip-if-unchanged", action="store_true")
    for sp in (p_disc, p_res, p_chk, p_pub):
        sp.add_argument("--repository", default=os.environ.get("GITHUB_REPOSITORY", ""))
        sp.add_argument("--api-url", default=os.environ.get("GITHUB_API_URL") or "https://api.github.com")
    return parser

def main(argv: list[str] | None = None) -> int:
    args, token = _build_parser().parse_args(argv), os.environ.get("GH_TOKEN", "")
    if args.command == "discover":
        prs, err = discover_prs(event=args.event, repository=args.repository, token=token, api_url=args.api_url,
                                pr=args.pr, run_id=args.run_id, event_prs_json=args.event_prs_json,
                                push_ref=args.push_ref, run_conclusion=args.run_conclusion,
                                run_head_sha=args.run_head_sha, run_event=args.run_event,
                                run_head_branch=args.run_head_branch, github_ref=args.github_ref,
                                default_branch=args.default_branch, max_prs=args.max_prs)
        if prs is None:
            return print(f"::error::{err}", file=sys.stderr) or 1
        _emit_outputs({"prs": json.dumps(prs), "has_prs": "true" if prs else "false", "ref_ok": "true"})
        return 0
    if args.command == "resolve-pr":
        outputs, err = resolve_pr_live(repository=args.repository, pr_number=args.pr, token=token, api_url=args.api_url,
                                       invalidate_pending=args.invalidate_pending, publish_failure=args.publish_failure,
                                       skip_if_unchanged=args.skip_if_unchanged, target_url=args.target_url)
        if outputs is None:
            return print(f"::error::{err}", file=sys.stderr) or 1
        _emit_outputs(outputs)
        return 0
    try:
        repo_id = _parse_pos_int(args.repo_id, "repository id")
    except ValueError as error:
        return print(f"::error::{error}", file=sys.stderr) or 1
    if args.command == "check":
        if not is_protected_mod_api_branch(args.base_ref) or not is_pr_number(args.pr):
            code, text = 1, f"Branch mod-API gate ({args.base_ref}): REFUSED — invalid protected branch or PR number.\n"
        elif digest_err := verify_diff_sha256(args.diff_json, args.expected_diff_sha256):
            code, text = 1, f"Branch mod-API gate ({args.base_ref}): REFUSED — {digest_err}.\n"
        else:
            code, text = enforce_branch_mod_api_gate(
                event=args.event, base_ref=args.base_ref, pr_number=args.pr, pr_head_sha=args.head_sha,
                merge_base_sha=args.base_sha, merge_head_sha=args.head_sha, base_sha=args.base_sha, repository=args.repository,
                repo_id=repo_id, token=token, diff_path=args.diff_json, expected_old_hash=args.expected_old_hash,
                expected_new_hash=args.expected_new_hash, git_text=_git_text, api_url=args.api_url)
    else:
        code, text = publish_status(
            repository=args.repository, pr_number=args.pr, repo_id=repo_id, base_ref=args.base_ref, base_sha=args.base_sha,
            head_sha=args.head_sha, surface_result=args.surface_result, gate_result=args.gate_result, verdict=args.verdict,
            target_url=args.target_url, token=token, git_text=_git_text, api_url=args.api_url,
            skip_if_unchanged=args.skip_if_unchanged)
    if text:
        print(text, end="")
        _append_summary(text)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
