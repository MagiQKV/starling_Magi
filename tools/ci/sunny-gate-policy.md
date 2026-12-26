# Sunrise's Sunny CI gate policy

The candidate scope is open, ready PRs against `refs/heads/main` in `sunrise-org/sunrise` (GitHub ID
`1438526794`). Test the exact head tree, with the exact leased base as its ancestor. The policy authoring
change enables nothing. Trusted-main, merge status publication, runner enrollment and workflow retirement
are separate changes.

## Job mapping

This maps the PR jobs in [dyna-ci.yml at fba938df580](https://github.com/sunrise-org/sunrise/blob/fba938df5801a4826731fb654080d0c632963496/.github/workflows/dyna-ci.yml).
The sealed [job entry point](sunny_gate.py) lists the checks and literal commands in execution order.

| Job | GitHub Actions applicability | Sunny applicability | Limit |
| --- | --- | --- | --- |
| `changes` | Outside schedules and prepare-output checks. PRs must be ready. Same-repo rollups and syncs, non-PR events and accepted PR dispatches take the heavy route. A missing heavy output defaults to true. | Every lease. Verify the exact checkout and ancestry. Heavy PRs select all checks. On the light route use the pinned selector and the staged history to classify Rust and tooling paths. | 900 s |
| `verify-static` | Every uncancelled run with a non-skipped `changes`. A failed selection fails the job. | Every lease. Keep extension tags, launcher mirrors, tracked artifacts and history, hotspots, vocabulary, layers, ignored-test policy, source reachability, port map, fixture guards, API stand-ins and the other static checks in the entry point. Keep the Rust and tooling step selectors. | 2,700 s |
| `lint` | Uncancelled heavy route or non-skipped failed `changes`. | Every lease. Repository hygiene always runs. For selected Rust, run source API boundary and formatting, workspace Clippy, no-default-features server Clippy, vanilla extras-off Clippy, generated API signatures after workspace Clippy passes, and the release SDK warning checks for host and Windows GNU. | 4,500 s |
| `verify` | Uncancelled heavy route or non-skipped failed `changes`. | Every lease. For selected Rust, build workspace libraries, binaries and integration tests in the test profile, retry killed compiles at `-j1`, run the existing timeout and network-guarded tests, build the head's stage generator, compare exact base and head with their own exporters, and test workspace documentation. Keep Vulkan hidden on this leg and on static checks. | 3,000 s |
| `format` | Only after successful light selection. | Every lease. Keep a separate result for shadow comparison with the light job. Run repository hygiene, then source boundary and formatting when Rust is selected. | 900 s |
| `affected-parity` | Outside this workflow. | Only when the verified owning teams include parity or engine, using the exact selection described below. | 19,800 s |

The dispatcher has a fixed job list and signed receipts have no skipped outcome. The ordinary route therefore
also runs lint and verify with Rust applicability from the trusted selector. Unselected Rust work inside a job
is successful only after the job's applicable work succeeds. Format deliberately overlaps lint. Each job
gets its own clean checkout, so it derives the same selection independently and fails when that selection
cannot be established. The trusted selector runs the same history comparison used by the Actions fallback.
It reads the candidate's tracked files as data and gets the gated helper paths from the pinned workflow and
helpers. The Actions API file-list shortcut has no role in offline execution.

Action checkout, history fetch and dependency setup become verified staging. The runner supplies job logs and
private cache overlays. The current Dyna routing, recovery artifacts, GitHub summaries, cache writes, green-tree
reuse and main-push-only mod-host map upload stay in Actions. Compiler coverage uses a fixed four Cargo build
slots, with serial native/server and SDK substeps. Workspace Cargo checks add `--locked`. Setup comes from the
sealed runtime and cache instead of apt, rustup downloads or GitHub cache services. The workspace excludes
daily-only tests as in Actions. The workflow has Linux, server, vanilla and Windows GNU compile legs and no
standalone Wasm target leg. The mod API surface check does build and run the stage exporter. Daily SDK staging
and independent workflow coverage stay in their respective workflows.

## Runtime and limits

- Linux x86-64. Rust **1.99.1** from `tools/ci/rust-version`, with Cargo, rustfmt, Clippy and Rust std for
  `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-gnu`. Pin Python 3.12, Git, OpenSSH, GCC, MinGW, the
  local sccache with Unix socket support, the host development headers listed in `runner-packages.txt`, and the compiled Sunny entry launcher in the
  toolchain manifest. Pin actionlint and other check dependencies when the sealed runtime includes them.
- Require Sunny memory class `alone` (16 GiB). Start shadow workers with an 8-CPU, 16-GiB, 4,096-PID slot,
  an 80-GiB disposable filesystem, a separate bounded cache filesystem and a 4-GiB sandbox tmpfs.
  Allow 32,400 seconds for the supervisor with parity (31,800 seconds of checks plus staging and teardown).
  These are initial shadow limits. Record cold-run peaks and timeouts before enabling any gate.
- Prepare locked local Cargo inputs, including MinGW and the base and head surface reports' dependency
  inputs, in the worker's private overlays. Keep compiler outputs and Cargo writable cache contents local.
  Use a read-only runtime, deny network egress, and keep GitHub API credentials outside candidate jobs.
  Supply scratch game homes and set `SUNRISE_TELEMETRY_URL=off` and `CARGO_INCREMENTAL=0` from the trusted
  runtime.
- Scope Git metadata to the staged checkout while keeping its object store read-only. The worker must
  let fixture repositories created by the tooling suite use their own Git metadata through normal
  discovery.
- Supply namespace-local TCP loopback with egress denied for the full tooling suite and for affected
  parity harnesses that use local servers. Prove the pinned tooling command can run its existing
  temporary-repository and loopback fixtures in that profile. Verify these prerequisites at admission.
  A missing capability is an infrastructure error. Keep the policy unconfigured until the worker meets
  these prerequisites.
- For parity only, provide Xvfb, lavapipe, JDK **25** and verified prepared Minecraft **26.3** inputs in the
  runtime. Verify the runtime manifests and keep the vanilla files outside Git.
- Install the reviewed checkout under `/opt/sunny/sunrise` in the sealed runtime. The trusted admission
  path must provide `/run/sunny/sunrise-pr.json` read-only for this lease. It carries `base`, `head`,
  the boolean `heavy` from the pinned `pr_gate.py` using verified PR facts, and `body` as text or explicit
  null. Capture the body after verifying the exact PR, base, head and target, and use it only as data.
  A fresh body or changed route needs fresh evidence. Missing staging inputs are infrastructure errors
  and must be caught before invoking a candidate job. The current worker does not supply this leased
  metadata or bind changes to it. Keep the policy unconfigured until that path exists.

[sunny-gate-policy.json](sunny-gate-policy.json) contains the `sunny-ci-v1` dispatch fields. Before enrollment,
fill `policy_ref` with the immutable reviewed commit that supplies the entry point and selectors. Fill
`toolchain_digest` and `inputs_digest` with the verified runtime manifests' SHA-256 digests, matching
the worker's `.sunny-toolchain` and `.sunny-inputs` markers. Keep this rendered object identical in the
dispatcher and worker `dispatch` config. The template's null pins make it ineligible for enrollment. The
optional image digest stays null unless a specific image is required.

For parity or engine ownership, compute the affected set with the trusted equivalent of
`python3 tools/parity.py --changed "$SUNNY_BASE"` on the exact head and with fresh result state.
Preserve the trusted base/head dependency-map selection and selected shards, and provide the exact sorted
set in the lease. Include the signed per-harness outcomes. A present empty set is meaningful for an
explicit zero-harness selection. The worker runs each named harness using its trusted local
`parity_harnesses` entry, using only verified runtime vanilla data. Use
`python3 tools/parity.py --hosts '' --fresh <exact-harness-or-shard>` for the installed harness entry point
after preparing its private scratch and display environment. The lease's literal aggregate argv and timeout
are part of the dispatch digest. A candidate script or a run's cache cannot revise the leased set.
Some current parity harnesses use TCP loopback to control a local game server. The current worker
denies IP sockets and cannot run those harnesses as written. Keep them in the trusted selection and
treat missing sandbox capability as an infrastructure gap before enrollment.

## Shadow comparison

From a checkout containing the relevant Git objects, run:

```sh
python3 tools/ci/compare_sunny_gate.py \
  --github verified-attempt.json --dispatch rendered-dispatch.json \
  --allowed-signers approved-runners \
  --receipt receipt.json receipt.json.sig
```

Repeat `--receipt` to inspect additional signed reports for the same revision. Allowed-signers principals
are Sunny runner IDs mapped to their approved public keys, under SSHSIG namespace `sunny-runner`. Export
those keys from the trusted registry, accounting for revocation. Use the original signed JSON bytes and
the corresponding OpenSSH signature. The script checks signatures and exact evidence, and never posts a
status or treats an author report as a gating pass.

Produce `verified-attempt.json` on the trusted observation side. The script takes it as an input; keep it
outside candidate checkouts. Record:

- `repo`, string `github_repo_id`, `target`, integer `pr`, and integer Sunny `generation`.
- `base`, `head`, `merge` and `checked_tree`, as full Git IDs. Use the attempt's original PR revision and
  exact GitHub test merge checkout, sourced from trusted checkout evidence for that attempt. A current PR
  API response alone does not establish what an older run tested. The script verifies that the test merge has
  exactly the stated base and head in that order, its tree equals the head's, and it ran the pinned workflow blob.
- `event` (`pull_request`), workflow `path` (`.github/workflows/dyna-ci.yml`), integer `workflow_id`
  (`412698787`), integer `app_id` (`15368`), integer `run_id` and `run_attempt`, boolean `cancelled`
  and the original boolean `heavy` from trusted selection. Bind every job's check run to the Actions app
  and that run's check suite when collecting evidence.
- `jobs`, from the paginated GitHub Actions run-attempt jobs endpoint, with each job's `name`, `head_sha`,
  `run_id`, `run_attempt`, `status` and `conclusion`. Keep explicit skipped rows. The comparator rejects
  missing, duplicated, neutral and cancelled required jobs, and never fills in a missing result from a
  different attempt.
- `parity_harnesses`, from trusted selection for this revision. Use null when parity is inapplicable, or a
  sorted list including explicit `[]` for a selected empty set.

Compare ordinary and integration PRs with known passing and failing shared checks, including the launcher
mirror announcement and an unchanged PR body during each controlled comparison. Keep the attempt, job
source, exact tree and signed receipt together. The comparator returns 0 for matching shared outcomes
(including matching failures), 1 for differences, and 2 for invalid, unbound or incomplete evidence.
It prints Sunny-only jobs and harness outcomes separately since there is no matching Actions result.
An `error` or missing outcome for any dispatched job or selected harness makes the evidence incomplete,
even when every available shared comparison matches.

## Workflow inventory for retirement

This policy maps the five dyna-checks jobs. Keep the rest of the workflow and PR consumers in place while
shadowing. Check the remaining coverage before retiring any triggers on main:

| Current path | Coverage to preserve |
| --- | --- |
| `dyna-ci.yml` | Map the five candidate jobs above and retire candidate dispatch only after overlap. Keep trusted main pushes used by release evidence. |
| `ci.yml` | Map fork verification and the `ci:verify` label path, including independent tree, Rust and launcher coverage. Keep trusted schedules and dispatch. |
| `cargo-sunrise-mod.yml` | Map selected PR tooling build and tests. Keep tag releases and trusted reusable callers. |
| `dco.yml`, `modding-book.yml` | Preserve informational DCO verification and the selected book build. Keep trusted docs and Pages. |
| `cancel-on-close.yml`, `merge-updates.yml`, `overlap-note.yml`, `pr-labels.yml` | Verify lease cancellation, notices, overlap evidence and routing or release label consumers before retirement. |
| `fork-review-batch.yml`, `fork-claim.yml`, `triage-command.yml` | Retire candidate paths after equivalent classification and dispatch. Keep unrelated trusted triage. |
| `mod-tool.yml`, `nightly-command.yml`, `nightly-build.yml` | Keep verified main-push producer paths and release inputs. Retire main's unmerged PR pick routes after the switch. |

The active `release/26.3` and `nightly/26.3` refs both pointed to `a2dac1ee752` when this mapping was
written. Their workflow blobs differ from main's. Their own `tools/release_train.py` still reads
`dyna-checks` push evidence on main for nightly and snapshot selection. Retaining trusted main-push evidence
is required for that path. Prove train continuity under the later trigger retirement before cutting over.
