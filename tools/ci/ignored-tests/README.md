# Ignored-test policy rows

`tools/ci/ignored_tests.py` reads every `*.txt` file here, in file-name order. Each file holds one topic: a
policy (`parity-harness.txt`, `gpu.txt`, `flaky.txt`, ...) or one tracked failure, named for
its issue (`issue-2177.txt`). A lane that adds a known failure writes its own file; fixing it deletes that file.
A test may be listed in one file only: a second listing fails naming both files.

One row per line, `#` starts a comment line:

    PACKAGE TEST REFERENCE [flaky|harness|gpu|needs|needs-plain] [# note]
    PACKAGE TEST TARGET daily REASON [# note]
    PACKAGE TEST WHO manual # WHY

REFERENCE is the issue or PR that tracks it (for `needs`, the environment variable). A listed test that passes
fails the job until its row is removed, so a file only shrinks; `flaky` lets one pass. `harness` marks a parity
harness's own step: its harness runs it with the environment it needs, and the job skips it. `gpu` marks a test
that needs a graphics adapter: it runs, and must pass, only where the runner has a Vulkan driver. `needs` marks a
test that reads an input only its harness provides: refused by name when the variable is unset, run and required
to pass when it is set. `ignored_tests.py --needs VARIABLE --one-process-each` runs one variable's tests, each
alone in its own process.

`needs-plain` has the same variable and refusal policy as `needs`, but is not an ignored test or a known
failure. The one-process runner selects it with `--exact` without `--ignored`; ordinary data shards skip it
when the variable is absent and require it to pass when present.

`daily` marks a test moved out of `verify` into the daily run (CONTRIBUTING.md "CI tiers"): it is
`#[ignore = "daily"]` in its source, and its row, in a new `daily-PACKAGE-TOPIC.txt` with the rows sorted,
names its cargo target
(`lib`, `bin:NAME` or `test:NAME`) and why it is a daily test (`slow`, `game-boot`, `resources`, `child-process`,
`network`, `gpu`, `hardware-gpu`, `windows`, `own-sdk`, or `stable-line` for a check `verify` runs too that a
stable release's green daily must include). A daily row is not a known failure: when selected, its test must run
and pass. Its package's shard runs it when that shard builds its target, and the `daily-rows` leg runs every
other one except the tests run by the Windows or book quickstart jobs. For `gpu` daily rows, a missing adapter
fails the test instead of skipping it; these are distinct from the adapter-gated `gpu` policy rows above.
A `hardware-gpu` daily row is selected only if the Vulkan probe reports a non-CPU adapter. It must run and
pass when selected. On a software-only runner or when the probe finds no adapter, its shard reports it by
name as skipped in the log and the daily summary, not as passed or missing.
An `own-sdk` row names an integration test that needs the daily head's SDK. The daily calls
`book-quickstart.yml` with `own_sdk: true`, and that workflow runs the test by exact name after setting
`SUNRISE_SDK_BASE`. No generic shard selects it.
A `windows` row must name an integration test (`test:NAME`) in the game workspace. The Cargo target root
must be the package's `tests/NAME.rs` and begin with `#![cfg(windows)]` after any comments. Library,
binary and launcher-workspace targets cannot use this reason. No Linux shard or `daily-rows` leg runs or expects
it: the daily's `windows-runtime-leases.yml` job runs it by exact name (`ignored_tests.py --windows-rows --run`),
fails if it does not run, and reports its result to the daily summary. verify-static fails a row no leg runs. `python3 tools/ci/move_to_daily.py apply LIST` writes the
attribute and the row (its docstring has the list format). The attribute is the source's mark and the row is the
daily run's list of what must run: an attribute without a row in a package no shard covers would run nowhere.
The launcher's tests are daily tests of its own repository (sunrise-org/sunrise-launcher), not rows here.
verify-static also checks both directions statically: a `#[ignore = "daily"]` function with no row, or a row with no
such function, fails (`check_ignored_test_rows.py`). Daily selection matches the package, Cargo target and complete
logical libtest path, including inline modules. Game area folders do not add path segments: the source-only
`sunrise-game-discovery` CLI calls the build script's canonical discovery and traverses Rust modules with `syn`.
The guard invokes that small helper once for all targets; it does not build Game, the SDK or prepared resources.

Every descriptive `#[ignore = "..."]` other than `daily` fails unless its exact package, logical test path and
reason appear in `tools/ci/ignored-test-exceptions.json`, with a concrete rationale. These are not prefix
exemptions: a new test or a changed reason needs its own review. Exceptions cover separate parity runners, opt-in measurements and fixture writers, interactive/device tests, and intentionally destructive or
private-input checks. Their existing `harness`, `needs`, `gpu` or `manual` rows retain who runs them; these tests
must not be indiscriminately selected as prepared-resource daily tests. Ordinary prepared-resource tests instead
use `daily` and one `resources` or `child-process` row here.

A test gets prepared data one way: `prepared_test_root::prepared_root(&[INPUTS])` (`crates/sunrise-core/src/prepared_test_root.rs`,
included with `#[path]` by each target that reads prepared data, with input lists and stamp checks in
`sunrise_core::prepared_test_support`). It resolves `SUNRISE_TEST_RESOURCES`, else the checkout's
`.local/sunrise-client/<version>`, and fails the test naming each required input that is missing or unreadable; it
returns no `Option` or `Result`. `check_ignored_test_rows.py` fails a test that reaches it unless the test is
`#[ignore = "daily"]` with its exact row, and fails a path to it that the static check cannot follow. "Reaches" is
resolved by `sunrise-game-discovery --references` over each target's own source, with no list of helpers: through
functions, methods, constants, macros, `use` renames and re-exports, so a wrapper is found by what it calls. A helper
in another crate is that crate's own target and is not followed.
With `--base SHA` (verify-static passes the PR's base) it also refuses legacy acquisition added since the base: a
function that newly reaches a read of `SUNRISE_TEST_RESOURCES`, `SUNRISE_RESOURCES`, `SUNRISE_MESH_TEST_RESOURCES` or
`SUNRISE_FISHING_RESOURCES`, or of a `.local/sunrise-client` path, or calls a name that may, compared by Cargo target (package and target), file (followed through renames), function and what it
spells, so a file already in debt that another target newly builds inherits no exemption. `--pull-request-merge`
(verify-static passes it with `--base`, as `check_addresses.py` does) compares with the first parent of CI's
pull-request merge (`tools/merge_base.py`). The base is read cheaply: one `git diff -M --name-status` gives the
changed paths; a change with no Rust or `Cargo.toml` file (or vocabulary export fragment) scans and archives
nothing; otherwise only the targets with a changed file (every legacy target when a manifest changed) are scanned,
from a `git archive` of their crates and the manifests of the base, listed from its tree without fetching blobs.
Existing debt stays until its lane migrates it, and a lane deletes its old accessors in the same change. The static
resolution is approximate (a use inside a function binds for it alone, a name that does not resolve is compared only
with items visible from where it is spelled, a method call reaches only functions with a `self` receiver); it is name
resolution over source, not control-flow analysis, and a refusal names the chain to the read.

`python3 tools/ci/ignored_inventory.py` emits the machine-readable inventory with canonical identities and ignore
reasons. It accepts `SUNRISE_GAME_DISCOVERY=/absolute/path/to/sunrise-game-discovery` to reuse a built helper;
otherwise it builds/runs only that lightweight package. Comments, examples in strings and unreferenced source
copies are not treated as runnable tests.

The #4451 source inventory found 3,996 actual Rust ignore attributes in 1,139 files, including 3,022 non-daily
descriptive attributes in 853 files (not string/comment examples). Of those, 3,021 have runnable canonical
identities: 2,896 become daily rows (2,872 `resources`, 24 `child-process`), and 125 retain exact documented
exceptions: 77 manual/measurement cases, 22 parity-harness steps, 23 separately supplied inputs, and three
adapter-gated GPU cases. Ordinary `needs SUNRISE_TEST_RESOURCES`/`SUNRISE_RESOURCES` rows are migrated, not treated
as external-fixture exceptions. The fishing RNG step specifically needs the independent oracle supplied by
`tools/test_fishing_rng_parity.py`, not just prepared resources; every parity assertion stays in that harness step.

One preserved source copy, `crates/sunrise-client/src/mobs/living_tests.rs`, is not declared or included by any
Cargo target. Its `living_jump_power_respects_honey_block_and_jump_boost` attribute retains the exact reason
`requires prepared vanilla resources; run explicitly with --ignored`. It has no logical libtest identity while
uncompiled; no prefix exemption is granted. If a target declares it later, its descriptive reason fails the guard
until it is explicitly scheduled. No tests or assertions are removed from this source copy or the migrated tests.

`manual` marks an ignored test that never runs in the daily shards, in `manual-<package>.txt`: WHO runs it
(`by-hand`, `subprocess` for a child process its parent test starts, or the workflow file that runs it) and the note says why (a benchmark, a fixture writer, a real GPU, the OS keychain, ...). The shards
skip it.

A rowless `#[ignore]` in a target a package's shard builds (`sunrise-client`'s targets, the other shard packages'
libraries) still runs every day with `--include-ignored` and must pass, so it needs no row. Anywhere else it would run
nowhere, so verify-static fails it until it has a row: `daily` to run it in the daily run, or `manual` to say who does.

verify-static fails an un-ignored test that starts a child process (`check_process_tests.py`): it runs a
`Command`, directly or through a helper of its file or one listed in `tools/ci/process-spawns.txt` or in a file of `tools/ci/process-spawns/`. Such a test is a
`daily` row with reason `child-process` unless a more specific requirement governs where it can run.

`verify` times its test binaries (`tools/ci/run_test_binaries.py --time-limits 2,5`): a test over 5 s is rerun once,
alone after all binary workers finish, with the same binary and environment. It fails by name if that isolated
rerun also exceeds 5 s, fails, or has no passing timed record; both times are printed. The 2 s warnings stay as they
are, so a warned test stays until someone moves it. Initial times are wall time with three binaries and their test
threads running at once, not isolated measurements. Documentation examples and `verify`'s Python steps are not timed.

Tests that assert process-wide save admission isolate themselves, not the whole shard. For example,
`game::server_side::visibility_unwind_tests::visibility_listener_unwind_does_not_block_an_outside_save` uses Game's
`in_own_process` helper to run its callback, unwind and disk-save assertions in an exact-selected child
process. Because it spawns a child process, it is scheduled under a `daily` `child-process` row in
`daily-sunrise-client.txt` and runs through the normal parallel shard selection, without a failure-policy row or
special runner selector. Other fixtures' outstanding leases must not be worked around by weakening
the process-wide `passes_settled` save gate.
