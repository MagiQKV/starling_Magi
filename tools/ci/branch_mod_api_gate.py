"""Branch-level mod-API gate for PRs targeting dev/*, nightly/*, and release/*."""

from __future__ import annotations

import hashlib, hmac, inspect, json, re, subprocess, urllib.error, urllib.parse, urllib.request
from pathlib import Path
from typing import TypeGuard

COUNCIL_PATH = ".github/council.txt"
FOUNDER_SOURCE_PATH = "tools/ci/nightly_set.py"
PROTECTED_PREFIXES = ("dev/", "nightly/", "release/")
VALID_VERDICTS = frozenset({"identical", "advisory", "additive", "conditional", "breaking"})
NON_BREAKING_VERDICTS = frozenset({"identical", "advisory", "additive"})
BREAKING_CLASSES = frozenset({"breaking", "conditional"})
_PR_EVENTS = frozenset({"pull_request", "pull_request_review"})
_EXPLICIT_PR_EVENTS = frozenset({"workflow_dispatch", "workflow_run", "push", "schedule"})
_CLASS_RANK = {"advisory": 0, "additive": 1, "conditional": 2, "breaking": 3}
_VALID_CHANGE_KINDS = frozenset({"added", "removed", "changed"})
_DECISIVE_STATES = frozenset({"APPROVED", "CHANGES_REQUESTED", "DISMISSED"})
_REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
_SHA_RE = re.compile(r"^[0-9a-f]{40}$")
_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
_PR_RE = re.compile(r"^[1-9][0-9]{0,6}$")
_USER_ID_RE = re.compile(r"^[1-9][0-9]{0,11}$")
_LOGIN_RE = re.compile(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$")
_FOUNDER_ID_RE = re.compile(r"^OWNER_ID(?:\s*:\s*int\s*\|\s*None)?\s*=\s*([1-9][0-9]{0,11})\s*(?:#.*)?$", re.MULTILINE)
_LINK_SEG_RE = re.compile(r'^<([^><\s\r\n]+)>((?:[ \t]*;[ \t]*[A-Za-z0-9_*.-]+=(?:"[^"\\]*(?:\\.[^"\\]*)*"|[^\s,;"<>]+))*)$')
_LINK_PARAM_RE = re.compile(r'[ \t]*;[ \t]*([A-Za-z0-9_*.-]+)=(?:"([^"\\]*(?:\\.[^"\\]*)*)"|([^\s,;"<>]+))')


class ApiError(RuntimeError):
    """Raised when a GitHub API request fails or returns untrusted data."""


def _has_ctl(value: str) -> bool:
    return "\0" in value or "\r" in value or "\n" in value

def is_protected_mod_api_branch(base_ref: str | None) -> bool:
    if not isinstance(base_ref, str) or not base_ref or _has_ctl(base_ref):
        return False
    branch = base_ref.removeprefix("refs/heads/")
    return not branch.startswith("refs/") and any(branch.startswith(p) and len(branch) > len(p) for p in PROTECTED_PREFIXES)

def is_sha(value: object) -> TypeGuard[str]:
    return isinstance(value, str) and value != "0" * 40 and _SHA_RE.fullmatch(value) is not None

def is_pr_number(value: object) -> bool:
    return isinstance(value, str) and _PR_RE.fullmatch(value) is not None

def is_valid_repo_id(value: object) -> TypeGuard[int]:
    return type(value) is int and value > 0

def check_repo_and_pr(repository: str, pr_number: str) -> str:
    if not isinstance(repository, str) or not _REPO_RE.fullmatch(repository):
        return f"invalid repository name: {repository!r}"
    return "" if is_pr_number(pr_number) else f"invalid pull request number: {pr_number!r}"

def parse_council_ids(text: str) -> frozenset[int]:
    return frozenset(
        int(w[0]) for raw in text.splitlines()
        if len(w := raw.split("#", 1)[0].split()) == 2 and _USER_ID_RE.fullmatch(w[0]) and _LOGIN_RE.fullmatch(w[1])
    )

def parse_founder_id(text: str) -> int | None:
    if not isinstance(text, str):
        return None
    matches = _FOUNDER_ID_RE.findall(text)
    return int(matches[0]) if len(matches) == 1 else None

def owner_ids_for_base(base_sha: str, git_text) -> tuple[frozenset[int], str]:
    if not is_sha(base_sha):
        return frozenset(), f"invalid base commit SHA: {base_sha!r}"
    try:
        text = git_text("show", f"{base_sha}:{COUNCIL_PATH}")
    except (OSError, subprocess.CalledProcessError) as error:
        return frozenset(), f"could not read {COUNCIL_PATH} from base {base_sha[:12]}: {error}"
    if not isinstance(text, str):
        return frozenset(), f"invalid {COUNCIL_PATH} content from base {base_sha[:12]}"
    ids = set(parse_council_ids(text))
    try:
        founder_text = git_text("show", f"{base_sha}:{FOUNDER_SOURCE_PATH}")
    except (OSError, subprocess.CalledProcessError):
        founder_text = None
    if isinstance(founder_text, str) and (founder_id := parse_founder_id(founder_text)) is not None:
        ids.add(founder_id)
    return (frozenset(ids), "") if ids else (frozenset(), f"no org-owner IDs found in {base_sha[:12]}:{COUNCIL_PATH}")

def reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key!r}")
        result[key] = value
    return result

def read_diff_verdict(diff_path: Path, *, expected_old_hash: str | None = None,
                      expected_new_hash: str | None = None) -> tuple[str | None, list[str], str]:
    path = Path(diff_path)
    try:
        data = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=reject_duplicate_keys)
    except (OSError, UnicodeDecodeError, ValueError) as error:
        return None, [], f"could not read surface diff JSON {path.name}: {error}"
    if not isinstance(data, dict):
        return None, [], "surface diff JSON must be an object"
    for field, expected in (("old", expected_old_hash), ("new", expected_new_hash)):
        value = data.get(field)
        if not isinstance(value, str) or not value:
            return None, [], f"surface diff JSON must contain a non-empty string {field!r} hash"
        if expected is not None and value != expected:
            return None, [], f"surface diff {field!r} hash {value!r} does not match expected {expected!r}"
    verdict, changes = data.get("verdict"), data.get("changes")
    if not isinstance(verdict, str) or verdict not in VALID_VERDICTS:
        return None, [], f"invalid or missing surface diff verdict: {verdict!r}"
    if not isinstance(changes, list):
        return None, [], "surface diff JSON must contain a list of change objects"
    seen_ids, breaking_ids, max_rank, max_class = set(), [], -1, "identical"
    for item in changes:
        if not isinstance(item, dict):
            return None, [], "surface diff JSON must contain a list of change objects"
        cid, kind, cls = item.get("id"), item.get("kind"), item.get("class")
        if not isinstance(cid, str) or not cid:
            return None, [], "surface diff change entry must have a non-empty string 'id'"
        if cid in seen_ids:
            return None, [], f"duplicate change id in surface diff: {cid!r}"
        seen_ids.add(cid)
        if not isinstance(kind, str) or kind not in _VALID_CHANGE_KINDS:
            return None, [], f"invalid change kind for {cid!r}: {kind!r}"
        if not isinstance(cls, str) or cls not in _CLASS_RANK:
            return None, [], f"invalid change class for {cid!r}: {cls!r}"
        if _CLASS_RANK[cls] > max_rank:
            max_rank, max_class = _CLASS_RANK[cls], cls
        if cls in BREAKING_CLASSES:
            breaking_ids.append(cid)
    expected_verdict = "identical" if not changes else max_class
    if verdict != expected_verdict:
        return None, [], f"inconsistent surface diff: verdict {verdict!r} does not match expected {expected_verdict!r}"
    return verdict, breaking_ids, ""

def verify_diff_sha256(diff_path: Path, expected_sha256: str) -> str:
    if not isinstance(expected_sha256, str) or _SHA256_RE.fullmatch(expected_sha256) is None:
        return f"invalid expected diff SHA-256 digest: {expected_sha256!r}"
    try:
        actual = hashlib.sha256(Path(diff_path).read_bytes()).hexdigest()
    except OSError as error:
        return f"could not read diff JSON for digest check: {error}"
    return "" if hmac.compare_digest(actual, expected_sha256) else f"diff JSON SHA-256 mismatch: expected {expected_sha256}, got {actual}"

def _split_link_segments(header: str) -> list[str]:
    segments, start, in_angle, in_quote, escape = [], 0, False, False, False
    for idx, ch in enumerate(header):
        if in_quote:
            escape, in_quote = (False, True) if escape else (ch == "\\", ch != '"')
        elif in_angle:
            if ch == "<":
                raise ApiError("malformed Link header: nested '<'")
            in_angle = ch != ">"
        elif ch in "<>\"":
            if ch == ">":
                raise ApiError("malformed Link header: stray '>'")
            in_angle, in_quote = ch == "<", ch == '"'
        elif ch == ",":
            segments.append(header[start:idx])
            start = idx + 1
    if in_angle or in_quote:
        raise ApiError("malformed Link header: unclosed delimiter")
    return [*segments, header[start:]]

def _next_link(headers) -> str | None:
    if headers is None:
        return None
    values = (headers.get_all("Link") or []) if hasattr(headers, "get_all") else (
        [v for k, v in headers.items() if isinstance(k, str) and k.lower() == "link"] if isinstance(headers, dict) else [])
    next_url: str | None = None
    for header in values:
        if not isinstance(header, str):
            raise ApiError("malformed Link header")
        for raw_segment in _split_link_segments(header):
            if (match := _LINK_SEG_RE.fullmatch(raw_segment.strip(" \t"))) is None:
                raise ApiError(f"malformed Link header segment: {raw_segment!r}")
            for param in _LINK_PARAM_RE.finditer(match.group(2)):
                if param.group(1).lower() != "rel":
                    continue
                raw_rel = re.sub(r"\\(.)", r"\1", param.group(2)) if param.group(2) is not None else param.group(3)
                if "next" in raw_rel.lower().split():
                    if next_url is not None:
                        raise ApiError("multiple rel=next entries in Link header")
                    next_url = match.group(1)
    return next_url

class _SameOriginRedirect(urllib.request.HTTPRedirectHandler):
    def __init__(self, expected_origin: tuple[str, str], allowed_paths: frozenset[str] | None = None):
        self._expected_origin, self._allowed_paths = expected_origin, allowed_paths
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        resolved = urllib.parse.urljoin(req.full_url, newurl)
        parsed = urllib.parse.urlsplit(resolved)
        if (parsed.scheme, parsed.netloc) != self._expected_origin:
            raise ApiError(f"refusing cross-origin redirect to {resolved!r}")
        if self._allowed_paths is not None and parsed.path not in self._allowed_paths:
            raise ApiError(f"refusing redirect to disallowed path: {resolved!r}")
        return super().redirect_request(req, fp, code, msg, headers, resolved)

class _NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def _is_safe_https_or_loopback(parsed: urllib.parse.SplitResult) -> bool:
    return (parsed.scheme == "https" or (parsed.scheme == "http" and parsed.hostname in ("127.0.0.1", "localhost"))) and bool(parsed.netloc) and not parsed.username and not parsed.password

def validate_api_request(path: str, *, token: str, api_url: str) -> tuple[str, tuple[str, str], str, dict[str, str]]:
    if not isinstance(token, str) or not token or _has_ctl(token):
        raise ApiError("missing or invalid GitHub API token")
    if not isinstance(api_url, str) or not api_url or _has_ctl(api_url):
        raise ApiError("invalid GitHub API URL")
    base = urllib.parse.urlsplit(api_url.rstrip("/"))
    if not _is_safe_https_or_loopback(base) or not isinstance(path, str) or not path or _has_ctl(path):
        raise ApiError(f"refusing unsupported GitHub API URL or path: {api_url!r}")
    origin, url = (base.scheme, base.netloc), f"{api_url.rstrip('/')}/{path.lstrip('/')}"
    parsed = urllib.parse.urlsplit(url)
    if (parsed.scheme, parsed.netloc) != origin:
        raise ApiError("GitHub API request path escaped expected origin")
    headers = {"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json", "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "sunrise-mod-api-gate"}
    return url, origin, base.path.rstrip("/"), headers

def review_allowed_paths(repository: str, pr_number: str, repo_id: int | None = None) -> frozenset[str]:
    return frozenset({f"/repos/{repository}/pulls/{pr_number}/reviews", *([f"/repositories/{repo_id}/pulls/{pr_number}/reviews"] if repo_id is not None else [])})

def _http_err(error: urllib.error.HTTPError, prefix: str = "GitHub API") -> ApiError:
    code, reason = error.code, error.reason
    error.close()
    return ApiError(f"{prefix} HTTP {code}: {reason}")

def github_api_get(path: str, *, token: str, api_url: str = "https://api.github.com",
                   paginate: bool = False, timeout: int = 20, max_pages: int = 50,
                   allowed_paths: frozenset[str] | None = None) -> object:
    url, origin, prefix, headers = validate_api_request(path, token=token, api_url=api_url)
    parsed_initial = urllib.parse.urlsplit(url)
    valid_paths: frozenset[str] | None = None
    if allowed_paths is not None:
        normalized: set[str] = set()
        for entry in allowed_paths:
            if not isinstance(entry, str) or not entry.startswith("/") or _has_ctl(entry):
                raise ApiError(f"invalid allowed API path: {entry!r}")
            normalized.add(f"{prefix}{entry}" if prefix and not entry.startswith(f"{prefix}/") else entry)
        valid_paths = frozenset(normalized)
        if parsed_initial.path not in valid_paths:
            raise ApiError(f"initial request path {parsed_initial.path!r} is not in allowed paths")
    elif paginate:
        valid_paths = frozenset({parsed_initial.path})
    opener = urllib.request.build_opener(_SameOriginRedirect(origin, valid_paths))

    def _fetch(target_url: str) -> tuple[object, object]:
        try:
            with opener.open(urllib.request.Request(target_url, headers=headers), timeout=timeout) as response:
                final = urllib.parse.urlsplit(response.geturl())
                if (final.scheme, final.netloc) != origin:
                    raise ApiError("GitHub API response redirected off-origin")
                if valid_paths is not None and final.path not in valid_paths:
                    raise ApiError(f"GitHub API response redirected to disallowed path: {response.geturl()!r}")
                return json.loads(response.read().decode("utf-8")), response.headers
        except ApiError:
            raise
        except urllib.error.HTTPError as error:
            raise _http_err(error) from None
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            raise ApiError(f"GitHub API request failed: {error}") from None
        except (UnicodeDecodeError, ValueError) as error:
            raise ApiError(f"GitHub API returned malformed JSON: {error}") from None

    if not paginate:
        return _fetch(url)[0]
    if max_pages < 1:
        raise ApiError("max_pages must be positive")
    assert valid_paths is not None
    items, current = [], url
    for _ in range(max_pages):
        payload, resp_headers = _fetch(current)
        if not isinstance(payload, list):
            raise ApiError("expected JSON list from paginated GitHub API response")
        items.extend(payload)
        next_url = _next_link(resp_headers)
        if next_url is None:
            return items
        if _has_ctl(next_url):
            raise ApiError("invalid pagination Link URL")
        parsed_next = urllib.parse.urlsplit(next_url)
        if (parsed_next.scheme, parsed_next.netloc) != origin:
            raise ApiError(f"refusing off-origin pagination URL: {next_url!r}")
        if parsed_next.path not in valid_paths:
            raise ApiError(f"refusing pagination URL with different path: {next_url!r}")
        current = next_url
    raise ApiError(f"GitHub API pagination exceeded {max_pages} pages")

def github_api_post(path: str, payload: dict[str, object], *, token: str,
                    api_url: str = "https://api.github.com", timeout: int = 20) -> object:
    url, origin, _, headers = validate_api_request(path, token=token, api_url=api_url)
    headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=json.dumps(payload).encode("utf-8"), headers=headers, method="POST")
    try:
        with urllib.request.build_opener(_NoRedirect()).open(req, timeout=timeout) as resp:
            final = urllib.parse.urlsplit(resp.geturl())
            if (final.scheme, final.netloc) != origin:
                raise ApiError("GitHub API POST redirected off-origin")
            raw = resp.read()
            return json.loads(raw.decode("utf-8")) if raw else {}
    except ApiError:
        raise
    except urllib.error.HTTPError as error:
        raise _http_err(error) from None
    except (urllib.error.URLError, TimeoutError, OSError, UnicodeDecodeError, ValueError) as error:
        raise ApiError(f"GitHub API POST failed: {error}") from None

def github_api_download_bytes(path: str, *, token: str, api_url: str = "https://api.github.com",
                              max_bytes: int = 8192, timeout: int = 20) -> bytes:
    url, _, _, headers = validate_api_request(path, token=token, api_url=api_url)
    opener = urllib.request.build_opener(_NoRedirect())
    # Never forward Authorization across artifact download redirects (pre-signed storage rejects or leaks it).
    try:
        with opener.open(urllib.request.Request(url, headers=headers), timeout=timeout) as resp:
            data = resp.read(max_bytes + 1)
    except urllib.error.HTTPError as error:
        loc = error.headers.get("Location") if error.headers else None
        if error.code not in (301, 302, 303, 307, 308) or not loc or _has_ctl(loc):
            raise _http_err(error) from None
        error.close()
        target = urllib.parse.urljoin(url, loc)
        if not _is_safe_https_or_loopback(urllib.parse.urlsplit(target)):
            raise ApiError(f"refusing unsupported artifact redirect URL: {target!r}")
        try:
            with opener.open(urllib.request.Request(target, headers={"User-Agent": "sunrise-mod-api-gate"}), timeout=timeout) as dl:
                data = dl.read(max_bytes + 1)
        except urllib.error.HTTPError as dl_err:
            raise _http_err(dl_err, "artifact download") from None
        except (urllib.error.URLError, TimeoutError, OSError) as dl_err:
            raise ApiError(f"artifact download failed: {dl_err}") from None
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        raise ApiError(f"GitHub API request failed: {error}") from None
    if len(data) > max_bytes:
        raise ApiError(f"artifact archive exceeds {max_bytes} bytes")
    return data

def _call_api_get(api_get, path: str, *, paginate: bool = False, allowed_paths: frozenset[str] | None = None):
    try:
        params = inspect.signature(api_get).parameters
    except (TypeError, ValueError):
        params = {}
    accepts_allowed = "allowed_paths" in params or any(p.kind == inspect.Parameter.VAR_KEYWORD for p in params.values())
    return api_get(path, paginate=paginate, allowed_paths=allowed_paths) if accepts_allowed else api_get(path, paginate=paginate)

def verify_owner_approval(repository: str, pr_number: str, head_sha: str,
                          owner_ids: frozenset[int], *, api_get, repo_id: int | None = None) -> tuple[bool, str]:
    if err := check_repo_and_pr(repository, pr_number):
        return False, err
    if not is_sha(head_sha):
        return False, f"invalid PR head commit SHA: {head_sha!r}"
    if repo_id is not None and not is_valid_repo_id(repo_id):
        return False, f"invalid repository id: {repo_id!r}"
    if not owner_ids or any(not is_valid_repo_id(uid) for uid in owner_ids):
        return False, "empty or invalid org-owner allowlist"
    allowed = review_allowed_paths(repository, pr_number, repo_id)
    reviews = _call_api_get(api_get, f"repos/{repository}/pulls/{pr_number}/reviews?per_page=100",
                            paginate=True, allowed_paths=allowed)
    if not isinstance(reviews, list) or not all(isinstance(item, dict) for item in reviews):
        return False, "invalid GitHub reviews response: expected a list of objects"
    latest: dict[int, tuple[str, str, str]] = {}
    for review in reviews:
        state, user = review.get("state"), review.get("user")
        if not isinstance(state, str) or not state:
            return False, "invalid review state record"
        if user is None:
            continue
        if not isinstance(user, dict) or not is_valid_repo_id(uid := user.get("id")):
            return False, "invalid review user record"
        if uid not in owner_ids or state not in _DECISIVE_STATES:
            continue
        if not is_sha(commit_id := review.get("commit_id")):
            return False, f"invalid or missing commit_id on org-owner {state} review"
        raw_login = user.get("login")
        latest[uid] = (state, commit_id, raw_login if isinstance(raw_login, str) and raw_login else f"id:{uid}")
    if blockers := sorted(login for st, c, login in latest.values() if st == "CHANGES_REQUESTED" and c == head_sha):
        return False, f"blocked by org-owner CHANGES_REQUESTED review on {head_sha[:12]} by {', '.join(blockers)}"
    if approvers := sorted(login for st, c, login in latest.values() if st == "APPROVED" and c == head_sha):
        return True, f"org-owner approval verified on {head_sha[:12]} by {', '.join(approvers)}"
    if stale := sorted(login for st, c, login in latest.values() if st == "APPROVED" and c != head_sha):
        return False, (f"no org-owner approval on {head_sha[:12]} (stale approval on older commit by "
                       f"{', '.join(stale)} — re-approve {head_sha[:12]}; a PR label or migration note is not sufficient)")
    return False, (f"no org-owner approval on {head_sha[:12]} (an org owner from {COUNCIL_PATH} "
                   "must approve this exact commit; a PR label or migration note is not sufficient)")

def _resolve_head_sha(event: str, pr_head_sha: str, merge_head_sha: str | None) -> tuple[str | None, str]:
    if (event in _PR_EVENTS and not is_sha(pr_head_sha)) or (pr_head_sha and not is_sha(pr_head_sha)) or (
            merge_head_sha is not None and not is_sha(merge_head_sha)):
        return None, "missing or invalid PR head SHA"
    if pr_head_sha and merge_head_sha is not None and pr_head_sha != merge_head_sha:
        return None, "PR head SHA does not match the test merge commit's second parent"
    head_sha = pr_head_sha or (merge_head_sha or "")
    return (head_sha, "") if is_sha(head_sha) else (None, "missing or invalid PR head SHA")

def lookup_repo_id(repository: str, *, token: str, api_url: str) -> int | None:
    try:
        meta = github_api_get(f"repos/{repository}", token=token, api_url=api_url, paginate=False)
    except ApiError:
        return None
    return rid if isinstance(meta, dict) and meta.get("full_name") == repository and is_valid_repo_id(rid := meta.get("id")) else None

def enforce_branch_mod_api_gate(*, event: str, base_ref: str, pr_number: str, pr_head_sha: str,
                                merge_head_sha: str | None, base_sha: str, repository: str, token: str,
                                diff_path: Path, git_text, merge_base_sha: str | None = None,
                                expected_old_hash: str | None = None, expected_new_hash: str | None = None,
                                repo_id: int | None = None, api_get=None,
                                api_url: str = "https://api.github.com") -> tuple[int, str]:
    if not is_protected_mod_api_branch(base_ref) or not (event in _PR_EVENTS or (event in _EXPLICIT_PR_EVENTS and bool(pr_number))):
        return 0, ""
    fail_context = lambda reason: (1, f"Branch mod-API gate ({base_ref}): REFUSED — {reason}.\n")
    if not is_sha(base_sha):
        return fail_context(f"invalid base commit SHA {base_sha!r}")
    if repo_id is not None and not is_valid_repo_id(repo_id):
        return fail_context(f"invalid repository id {repo_id!r}")
    if merge_base_sha is not None and merge_base_sha != base_sha:
        return fail_context("base SHA does not match the test merge commit's first parent")
    head_sha, head_err = _resolve_head_sha(event, pr_head_sha, merge_head_sha)
    if head_sha is None:
        return fail_context(head_err)
    if err := check_repo_and_pr(repository, pr_number):
        return fail_context(err)
    verdict, breaking_ids, diff_err = read_diff_verdict(diff_path, expected_old_hash=expected_old_hash, expected_new_hash=expected_new_hash)
    if verdict is None:
        return fail_context(diff_err)
    if verdict in NON_BREAKING_VERDICTS and not breaking_ids:
        return 0, f"Branch mod-API gate ({base_ref}): passed (verdict: {verdict}).\n"
    refuse = lambda reason: (1, f"Branch mod-API gate ({base_ref}): REFUSED breaking mod-API change ({verdict}) — {reason}.\n")
    resolved_repo_id = repo_id
    if api_get is None:
        if not isinstance(token, str) or not token or _has_ctl(token):
            return refuse("missing or invalid GH_TOKEN for org-owner approval check")
        resolved_repo_id = resolved_repo_id if resolved_repo_id is not None else lookup_repo_id(repository, token=token, api_url=api_url)
        fetch_api = lambda path, *, paginate=False, allowed_paths=None: github_api_get(
            path, token=token, api_url=api_url, paginate=paginate, allowed_paths=allowed_paths)
    else:
        fetch_api = api_get
    owner_ids, owner_err = owner_ids_for_base(base_sha, git_text)
    if not owner_ids:
        return refuse(owner_err)
    try:
        approved, detail = verify_owner_approval(repository, pr_number, head_sha, owner_ids, api_get=fetch_api, repo_id=resolved_repo_id)
    except ApiError as error:
        return refuse(f"GitHub API check failed: {error}")
    return (0, f"Branch mod-API gate ({base_ref}): breaking change ({verdict}) allowed — {detail}.\n") if approved else refuse(detail)
