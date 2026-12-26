# Local CI checks and build details

Full local equivalents of CI's `format`, `verify-static`, and `verify` checks, plus build/fixture details moved out of [AGENTS.md](../AGENTS.md).

## Checks CI runs that you can run locally

`.github/workflows/dyna-ci.yml` splits static checks across `format`, `verify-static` and `verify`:

```sh
# Source and manifest checks (no Cargo)
python3 tools/ci/check_repository_hygiene.py                 # format / lint
python3 tools/ci/check_gameplay_layers.py                    # verify-static
python3 tools/ci/check_api_boundary.py --source-only         # format / lint (ENGINE set is hardcoded, separate from layers.json)
python3 tools/check_public_tree.py                           # verify-static (CI adds --range BASE..HEAD or --history)
python3 tools/ci/surface_extension_tags.py --check           # verify-static
python3 tools/sync_upstream.py --check                       # verify-static
python3 tools/check_addresses.py --base origin/main          # verify-static local; CI: ${BASE_SHA:+--base "$BASE_SHA" --pull-request-merge}
python3 tools/hotspots/check_guards.py --base origin/main    # verify-static local; CI: ${BASE_SHA:+--base "$BASE_SHA" --pull-request-merge}
python3 tools/hotspots/check_lists.py && python3 tools/hotspots/check_stand_ins.py
python3 tools/check_mod_vocabulary_state.py                  # verify-static
python3 tools/ci/check_port_map_paths.py --base origin/main  # verify-static (--refresh prunes resolved stale rows)
python3 tools/ci/check_game_boot_tests.py && python3 tools/ci/reexec_include_ignored.py --check
python3 -m unittest discover -s tools/ci -p 'test_prepared_*.py' -v   # verify-static
python3 -m unittest tests/test_ci_test_scope.py              # targeted example before the full suite

# Python tests (some compile Rust fixtures)
python3 -m unittest discover -s tests -v --durations=25      # verify-static

# Invoke Cargo, rustfmt, or discovery binaries
python3 tools/ci/format_scan.py                              # format / lint
python3 tools/check_layers.py --base origin/main             # verify-static local (tools/layers.json); CI: ${BASE_SHA:+--base "$BASE_SHA" --pull-request-merge}
bash tools/ci/check_hook_wiring.sh                           # verify-static (all target cfgs without building sunrise-client)
python3 tools/ci/check_ignored_test_rows.py                  # verify-static
python3 tools/ci/check_unreached_sources.py                  # verify-static (sunrise-game-discovery)
python3 tools/ci/check_mod_gpu_access.py                     # verify-static
python3 tools/ci/parity_fixtures_manifest.py --check         # generated manifest
python3 tools/ci/check_process_tests.py && python3 tools/ci/check_nested_locks.py && python3 tools/ci/check_extras_features.py && python3 tools/ci/check_parity_harness_builds.py
```

- **PR merge flag (`--pull-request-merge`):** CI passes `--base "$BASE_SHA" --pull-request-merge` to `check_launcher_mirrors.py`, `check_addresses.py`, `check_guards.py`, `check_port_map_paths.py` and `check_layers.py` when `BASE_SHA` is set from the PR event (otherwise `--base` is omitted). This flag requires a two-parent `HEAD` whose first parent is at or descended from `--base`. For a local topic branch, use `--base origin/main`.
- **Mod API surface check (`verify`):** when heavy `verify` requires Rust checks for a PR or a dispatch with a PR input, it builds `sunrise-stage` and runs `python3 tools/ci/surface_report.py` after the build succeeds (without `--trees`, building the base commit's own `sunrise-stage` and comparing the public mod API and published loops, excluding advisory listed internals); `surface.gate` in `tools/ci/surface.toml` controls whether breaking changes without new change notes fail the job (not whether the report runs). Local form: build the head tool (`cargo build -p sunrise-stage --bin sunrise-stage`), archive the base into a fresh directory (`base_dir=$(mktemp -d) && git archive origin/main | tar -x -C "$base_dir"`), then run `SUNRISE_STAGE_TOOL=$PWD/target/debug/sunrise-stage python3 tools/ci/surface_report.py --trees "$base_dir" "$PWD"` (add `--with-internals` for an internals audit, or `--build-base-tool` when the generator changed). Dump exact `internal:*` IDs with `target/debug/sunrise-stage surface "$PWD" /tmp/out.json --with-internals`.
- **Change notes in `crates/sunrise-mod-vocab/changes/`:** `.toml` files are validated against CI's default non-internals diff and fail as stale if they name `internal:*` IDs; use `.md` for internals-only or narrative notes.
- **Gameplay lint:** use both commands in [Which side code goes on](../AGENTS.md#which-side-code-goes-on) for the workspace and server configurations.

## Build, fixture, and worktree details

- Enable `--features sunrise-client/state-digest` with `-p sunrise-game` for `tools/state_digest_scene.py`
  and `tools/state_digest_compare.py`. The shell's manifest forwards `state-digest` to `sunrise-gameplay`.
- Keep the test-profile overrides for `sunrise-client` and `sunrise-client-lib` to limit rustc memory, and
  `lto = "off"` in `[profile.fast]` for incremental builds (`Cargo.toml`). Keep
  `sunrise-client-lib/default` in the `sunrise-game` default features so game and probe builds can reuse the
  same client feature set (`crates/sunrise-game/Cargo.toml`).
- Find a harness with `python3 tools/parity.py --all --list`. A harness pairs a vanilla oracle with a Rust probe
  (`ls crates/*/examples/probe`), a game fixture such as `crates/sunrise-gameplay/src/game/interface/dispense_fixture.rs`,
  or a `#[test]` that calls a single `run_<test>()` helper. Harnesses select those helper fixtures through
  `lab.parity_fixtures()` and the `sunrise-parity-fixtures` executable ([parity workflow](parity-workflow.md#sunrise-client-fixtures)).
- Native mods compile against a pinned prebuilt SDK; `[[native.mixin]]` rows compile into a function-replacement patch library.
  Use `native-build --trust-native-code`; the launcher never rebuilds the game for a mod.
- Probes build into `.local/parity-target/`; harnesses find binaries via `lab.cargo_target()`, never `target/`.
- Harness selection uses Cargo dep-info and reachable-code narrowing (`tools/parity_reach.py`).
  The control tool and client probes use `sunrise-client-lib`, below gameplay. Inspect the actual selection
  with `python3 tools/parity.py --changed-files paths.txt --list`.
- Integration-test files under `crates/sunrise-client/tests/` are registered by the `sunrise-client-lib`
  manifest. Joined gameplay unit tests live under `crates/sunrise-client/src/cut_layout/`.
- Linux desktop builds use `libasound2-dev` and `libudev-dev`. Build the headless game with
  `cargo build -p sunrise-game --no-default-features`.
