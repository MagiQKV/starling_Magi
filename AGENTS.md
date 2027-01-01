# Sunrise: a map for agents

Minecraft: Java Edition 26.3 rewritten in Rust (wgpu). Vanilla is the specification wherever it has the
feature: Sunrise behaves and looks bit-exactly like it on the same machine, while its code is free to differ
([CONTRIBUTING.md](CONTRIBUTING.md#vanilla-first)). Read [CONTRIBUTING.md](CONTRIBUTING.md) once;
this page tells you where things are.
Feature → files → harness for the most-changed areas: [docs/architecture.md](docs/architecture.md).

## Rules that bite

- **Never commit Mojang's files**: game jars, assets, decompiled source, prepared resources (`.local/`).
  `tools/check_public_tree.py` rejects them; `git config core.hooksPath .githooks` runs it on commit.
- **Keep your runs away from real player data.** Any game or launcher you start gets fresh `mktemp -d`
  folders in `SUNRISE_HOME` (logs, crash reports, telemetry consent, recordings; not saves), `SUNRISE_LAUNCHER_HOME`, `XDG_DATA_HOME` and
  `XDG_CONFIG_HOME`, plus `SUNRISE_LAUNCHER_NO_SELF_UPDATE=1` and `SUNRISE_NO_AUDIO=1`. Saves, `options.txt` and
  caches go in the game folder, by default the working directory: start the game from a scratch folder with
  `--game-dir` pointing at it, or they land in the repo root, hidden by `.gitignore`. For the
  launcher, `SUNRISE_LAUNCHER_TRASH`, `SUNRISE_LAUNCHER_CLIPBOARD` and `SUNRISE_LAUNCHER_DESKTOP` pointing into the scratch home. Never write to
  `~/.local/share/{applications,sunrise,sunrise-launcher}` or `~/.local/bin`.
- **Mark what an agent posts.** A PR body starts with `> 🤖 Opened by <login>'s AI agent` and a blank line, where
  `<login>` is the GitHub account the PR is opened from (`gh api user --jq .login`). Issues say "Filed by", reviews
  "Review by". Every comment starts with `🤖 Agent:`. That line is the only mark: commits carry no
  `Co-Authored-By:` and PR bodies no "Generated with" line.
- Everything players run is Rust. Python/Java only for dev tools and harness drivers in `tools/`.
- Sunrise-only features follow [docs/design-system.md](docs/design-system.md) and are off by default where
  they would change the vanilla look.
- One concern per PR, at whatever size it needs; no line limit. Labels: `feature` (players get something new), `skip-release` (they see no
  change), none for a fix. Agents never add `release-now`: the maintainer decides it. Merges reach players through the
  nightly, published by the daily run when every leg is green ([docs/release-flow.md](docs/release-flow.md#daily-run)).
- **CI tiers** ([CONTRIBUTING.md](CONTRIBUTING.md#ci-tiers)): every PR push runs `format` and `verify-static`; rollups,
  syncs and main pushes add `lint`, `verify` (unit tests only) and `launcher`; the ignored-test shards,
  `fn-replace-check`, the SDK build and its linkage probe, the machine-sample build and the modding book's
  quickstart run once a day (`daily.yml`). A new test that needs prepared resources, boots the game, starts a
  child process, uses the network or takes 2 s or more is `#[ignore]`d with a row in `tools/ci/ignored-tests/`;
  say in the PR when you could not run it. A daily red becomes an issue listing the suspect PRs, fixed by an
  ordinary PR. `tools/ci/move_to_daily.py` moves a `verify` test that needs resources, a child process or the
  network. Builds: Dev (a commit of main, gate green; published as
  `dev-<date>-<short>`, which no launcher offers), nightly (published by a fully green daily run), release (cut from a nightly).
- **No hardcoded user-facing strings.** Keep UI translation-ready from the start. In the launcher ([sunrise-org/sunrise-launcher](https://github.com/sunrise-org/sunrise-launcher)), wrap visible text with `tr("...")` or `trf("... {arg} ...", &[("arg", &val)])` from `crate::i18n` instead of raw string literals or `format!`. In the game, use translation keys (`Text::tr`, `lang::get`), never hardcoded English strings.
- **Claim before you start**: comment `/claim` on the issue (no issue yet: open one, then claim it). An assigned
  issue is taken, and so is one labelled `in progress` (claimed on Discord): pick another. `/unclaim` when you stop;
  a claim with no open PR linking it is released after 5 days. The issues free to claim, without reading threads:
  `gh issue list --search 'is:open no:assignee -label:"in progress" -label:tracker -label:proposal -label:"not claimable" -linked:pr'`
- **Machine translations stay unreviewed.** `tools/lang_review/` records only text a person who speaks the language
  wrote or checked; never `lang_coverage.py --mark-reviewed` machine text ([docs/translations.md](docs/translations.md)).
- **Controllers reach what registers.** Draw controls with a registering helper (`ui::button`, `settings_shell::foot_button`); `graphics_style::button` and `screen_draw::button` only paint, and registering one part of a screen ends its crosshair, so register all of it.
- **Render passes keep HDR's light.** A pass that reads, filters or redraws the world's picture (upscaling,
  anti-aliasing, sharpening, frame generation, post effects, captures) follows [docs/hdr-passes.md](docs/hdr-passes.md).
- **Vanilla's arithmetic, randomness, data, order and decoding have one owner each.** Use `sunrise_core::mth` for `Mth`
  and `sunrise_core::jmath` for `Math`, never std float math or a local angle wrap. Draw randomness from a named owner
  (`EntityRandom`, `LevelRandom` and their siblings), borrowed with `get`/`get_mut`: owners have no `Deref`, and a
  fresh entity takes `fresh_entity_random()`. Read vanilla tag and id lists from data, not literals. Use a Java
  collection port where order is observable and mark each map or set `ORDER:` or `LOOKUP`. A decoder refuses bad
  data, or cites the vanilla default it applies. Each rule has a shrink-only ratchet in `tools/ci/` (`check_java_math.py`,
  `check_random_sources.py`, `check_hardcoded_data.py`, `check_iteration_order.py`, `check_java_strings.py`,
  `no_silent_fallback.py`, `vanilla_rule_owners.py`), configured by `tools/ci/practices_manifest.toml`; a baseline only shrinks.
- **Docs say where and how, not how many.** Point to where a thing lives and the command that lists or measures it.
  Don't write counts, growing lists, timings or current status into a doc: they go stale, and the next agent
  spends a turn fixing them.
- **Contract details go in rustdoc, not concept pages.** A PR that adds or changes a hook, method or edge case updates its `///` doc comment or `#[notes]`, not a concept page in `docs/modding/src/concepts/`; runnable Rust snippets belong in `docs/modding/examples/` via `{{#include}}`.

## Which side code goes on

- **Server** (`sunrise-gameplay`) decides outcomes and owns world writes, ticking, commands, saving, entity tracking, and the LAN and dedicated host.
- **Client** (`sunrise-client-gameplay`) renders, handles screens and input, plays sounds, applies packets, and predicts only what vanilla's client predicts. The server's answer wins. Vanilla uses `ClientLevel`/`MultiPlayerGameMode` and `ServerLevel`/`ServerPlayerGameMode`.
- **Common** (`sunrise-gameplay-common` or a lower crate) holds shared types, pure reads, and block and item logic both sides run.
- **Shell** (`sunrise-client`) owns startup and wiring for both sides and tests that need both. Put gameplay in the crate that owns it.
- **Dependencies point down.** The side crates cannot reach each other, even indirectly, and lower crates cannot reach either side or the shell. The `--no-default-features` server binary omits the client crates. Check `sides` in `tools/layers.json`, `tools/check_layers.py`, and the manifest checks in `tools/ci/check_gameplay_layers.py`.
- When the client needs a server function, extract the shared part into common or a lower crate, or have the server send the result through a packet, level event, or the tracker. Keep client state on the client. Server logic uses its own world, player and connection state and receives player input in packets.
- Use `ServerHost` for server writes, `ClientHost` for client writes, and `Host` for shared reads ([Mod API](#mod-api-the-clean-break)).
- Put server, client and shared tests in their owning crates. Use the shell's `crates/sunrise-client/src/cut_layout/` for tests that need a joined pair. Server-configuration tests must compile with the client feature off.
- `cfg(test)` applies only to the crate under test. Use `cfg(any(test, feature = "test-support"))` for helpers linked by another crate's tests and enable `test-support` in the consuming crate's dev-dependency.
- Carry a platform gate (`#[cfg(target_os = …)]`) with a module's declaration and re-exports.
- Set shared startup inputs in both the window launcher and the dedicated start, including the vanilla resource root used to load the language file.
- Reach each module from the crate root with `mod` and declare spliced fragments with `include!()` (`tools/ci/check_unreached_sources.py`).

Before opening a PR that touches gameplay crates, run both lint commands from `.github/workflows/dyna-ci.yml`:

```sh
python3 tools/ci/check_warnings.py cargo clippy --keep-going --workspace --all-targets
python3 tools/ci/check_warnings.py cargo clippy --keep-going --target-dir target/server-lint \
  -p sunrise-client -p sunrise-game -p sunrise-mod-host --all-targets --no-default-features
```

## Mod API: the clean break

Sunrise (sunrise-org/sunrise) is where the native mod API is built: hooks, the `Host`, handles, Parts,
attachments and mod loading. The mod API is taking **one clean
break**, and every change to it follows these rules. Reviews block a PR that breaks any of them.

- **No compatibility paths.** No aliases, shims, deprecated names, migration or fallback code, version
  gates, or "kept for old mods" branches. Old mods rebuild; the compiler says what moved. Removing an old
  path updates every caller, the catalog, docs, tests and sunrise-machine-sample in the same change.
- **One hook per moment.** A hook with a NeoForge 26.3 counterpart takes its name, side and full contract.
  Two hooks at the same vanilla call site (including `_v1`/`_v2` pairs) merge into that one, and the old
  one is deleted, not kept beside it. A veto before an action and a notice after it are separate moments
  when vanilla runs code between them. A hook whose vanilla call site is gone is removed from the catalog.
- **Every hook gets a `Host`.** Hooks that fire inside client-lib split into decide, fire, apply: client-lib
  decides, the game fires the hook with a `Host`, then applies. The listener's writes and the apply run in
  one transaction, and the apply re-checks the decision's preconditions and refuses (never recomputes) if
  they changed.
- **`Host` shape.** A small shared `Host` (handle constructors, registries, settings, `transaction`), with
  `ServerHost: Host` and `ClientHost: Host` generated from each catalog entry's `side`, so a wrong-side
  call doesn't compile; a hook that fires on both sides gets a typed `HostSide`. Per-object methods live on
  handles (reads take `&dyn Host`, writes `&mut dyn ServerHost`), and the ID-based helper a handle method
  covers is removed when it lands. Drawing goes through a `DrawContext` given only to render and screen
  hooks. Items, fluids and energy go through Parts under transactions. Commands, players, messages and
  scheduling are small service traits reached from `Host`; attachments live on handles. Don't add a
  method to `Host` that has a natural receiver.
- **One dependency model.** Mods declare required and optional dependencies in `[dependencies]` in
  `sunrise-mod.toml`, using semver constraints on manifest versions. The game dispatches in dependency
  order. Native mods link through Cargo; a library mod can publish functions and statics to its
  dependents, which share one copy of the library.
- **Native binaries target the exact game build.** The loader checks the build ID a native mod was built
  against. `.smod` is the one package format for both native and content-only mods.
- **DRY.** One implementation per behaviour: reuse the existing helper, write path or generator rule, and
  let the catalog and generator own repetition instead of hand-written match arms.
- **SOLID.** Each module, trait and handle has one job; traits stay small and split by side and concern;
  new behaviour comes in through the catalog, handles and parts; mods depend on `mod_api`, never on game
  internals.
- **Neat.** Names, layout and docs match the code around them. No dead code, leftover TODO paths, or
  anything a later PR must tidy up.
- **Fast.** No allocation, string building or scan over every mod on hot paths (tick, per-entity and
  per-block hooks). Dispatch only to the mods and parts that subscribe, resolve keys once at load, and a
  PR that touches a hot path states its tick-time effect.

## Don't lose time

Where agent time goes: reading code, compiling `sunrise-client`, waiting in loops, and work someone else had
already done.

- **Check nobody else is on it.** Before you write code, look at the issue's linked pull requests and run
  `gh pr list --state open --search "<issue number, function or file name>"`; then `/claim`.
- **Find code with the map, not by reading.** Start from [docs/agent-code-map.md](docs/agent-code-map.md) and
  `python3 tools/port_ledger.py where Class.method`. Read the function you change and its callers, not whole
  files.
- **Compile cheaply while you work.** `cargo check -p <crate>` after an edit. Run the checks at the end with `pr_ready.py` and use both CI lint commands above for gameplay changes. `cargo clippy -p sunrise-client` and `cargo build -p sunrise-client` are the
  slowest commands here: never after every edit, and build the game only when you need to run it.
- **Don't wait in loops.** Start a long command in the background and carry on, or wait for it once. No
  `sleep` or `until grep` polling of builds, harnesses or CI.
- **One test per changed behaviour.** None for a refactor or a file move, none that reads source text, and no
  harness where vanilla has nothing to compare (Sunrise's own features). Performance work is proven by the area's
  bit-exact harnesses (add one first if none covers the code) and a before/after benchmark.
- **A red check isn't always yours.** When `verify` fails in a test your change can't reach, say so in the pull
  request and move on; don't hunt it.
- **Unsure about a rule? Finish the work.** Within the agreed scope, take the reading that lets you finish and say
  in the pull request which one you took; this yields to the parking, scope and two-review escalation rules below.
- **A finding is not a new task.** When your work shows that something else is wrong, or that the proper fix is a
  wider change than the one you were given, finish or park your own change and write the finding in the pull request
  or an issue. Don't widen the change, and don't start the wider one: the maintainers decide what happens to it.
- **No first step without the end state.** A change that takes several pull requests starts from one target the
  maintainers agreed to, and its steps are derived from that. A first step designed alone gets cut open again by the
  second; two plans that touch the same code need one target and one order before either is built on.
- **Don't start a core change to unblock a small one.** If a fix needs shared code changed (the tick loop, player
  turns, level entry, the entity tracker and store, the transport), park the fix and raise the core change.
- **Look before you build.** Before writing a tool, a harness or a mechanism, check `tools/` and search the
  repository for one that already does it, and say in the pull request what you found.
- **Two reviews failed on the same point? The approach is wrong.** Change the approach or stop, not a third round.

## Crates

See [docs/agent-code-map.md](docs/agent-code-map.md#crates) for the full crate ownership table, top-level folders, subsystem file map, symbol locations, `ServerGame`/`ClientGame`/`CommonGame` layout, single-player server-thread wiring, and moving/renaming checklists.

## Write tests with signal

- Test observable behavior, not words in docs, comments or source. Keep checks for machine-consumed contracts.
- Use independent expected values or a vanilla oracle; do not derive the answer from the code under test.
- Test outcomes, not only calls to stubs. Use mocks to isolate behavior, not as the behavior itself.
- Skip tests of trivial constants, derives and getters, or behavior already covered by another test.
- One test per changed behaviour is enough. A refactor or a move that changes no behaviour gets no new test.
- Avoid pinning implementation details; a harmless refactor should not break a behavior test.
- Make slow tests faster without removing cases or weakening their coverage.
- Never delete parity harnesses or tests that pin vanilla behaviour: they are the spec.
- No workarounds: when a harness differs, fix the cause until it matches bit for bit; never add a tolerance, rounding,
  a special case or a compensating patch to pass it. Removing one, from the code or a harness, is welcome while the
  harnesses stay bit-exact: smaller code is a goal.

## Build and test fast

```sh
python3 tools/pr_ready.py                  # self-check; paste its block in the PR
python3 tools/pr_ready.py --quick          # list affected harnesses without running them
cargo test -p <owning-crate> --lib <module>::tests::   # unit tests for one area
cargo test --workspace --lib --bins --tests          # CI's unit-test targets (run --doc separately)
cargo test -p sunrise-sim --lib mod_content::tests:: -- --ignored   # prepared-data content-root tests
cargo build --profile fast -p sunrise-game        # optimized, quick to link: use it to play or run lan_e2e
python3 tools/parity.py --changed origin/main       # the harnesses your branch can affect (CI's parity job)
python3 tools/parity.py --changed-files paths.txt --list   # which harnesses cover these files, without running them
python3 tools/parity.py mob_ai sculk       # named harnesses
python3 tools/lan_e2e.py --check chest     # two real games over LAN (server-thread host)
python3 tools/agent_control_e2e.py         # sunrise-ctl / MCP end to end
python3 tools/lang_coverage.py --summary   # one line per language: how many keys it carries and what it misses
python3 tools/lang_coverage.py --summary --show-keys   # the same, then the keys behind the counts
```

- GPU tests share `gfx::test_gpu::lock()`: bind the guard before creating GPU objects so it outlives
  every resource, queue, device and instance, including GPU-owning workers (join them before unlocking).
  Helpers returning GPU objects leave the guard with their caller; helpers returning only CPU data may
  own it themselves, without another outer guard. CPU-only tests need no guard. Run renderer coverage
  with `cargo test -p sunrise-client-render --lib -- gfx::`; no global serial-test flag.
- For a player-facing change, drive the game once with `sunrise-ctl` (launch, the action, a `state` or `screenshot`)
  and report the result in the PR's "Tried in game" line; never claim it when it was not run.
- Harnesses and the game need `.local/` (`minecraft/`, `sunrise-client/26.3`, `datagen/`, `tools/`): see [docs/parity-workflow.md](docs/parity-workflow.md). Fresh git worktrees start without `.local/`; symlink `.local/{minecraft,sunrise-client,datagen}` read-only from an existing prepared checkout instead of re-running `sunrise-prepare`. Without local vanilla data, `pr_ready.py --quick` lists affected harnesses for CI instead of running them.
- Checking PRs: keep one warm worktree and move it between heads with `git checkout --detach <sha>`. Never share one `CARGO_TARGET_DIR` between worktrees (build-script outputs like `sunrise-mod-api-gen`'s can collide), and preserve the warm `target/` when cleaning (don't `git clean -x` or `-X` it away).
- Run `python3 tools/ci/format_scan.py` for Cargo formatting and per-file checks on included Rust sources.
- Drive the game: `target/fast/sunrise-ctl --socket $PWD/ctl.sock launch --world W --creative --offscreen --wait --resources $PWD/.local/sunrise-client/26.3` (looks for `sunrise-client` beside `sunrise-ctl` before falling back to a launcher install and forwards extra game arguments), then `sunrise-ctl --socket … state|keys|turn|command|screenshot|quit` ([docs/sunrise-ctl-commands.md](docs/sunrise-ctl-commands.md)).
- Full local CI static-check list, `--pull-request-merge`, `surface_report.py`, `changes/*.toml`, fixture/probe details, and build-profile rules: [docs/agent-checks.md](docs/agent-checks.md).

## Vanilla reference

- Start parity work from the port ledger, not grep: `python3 tools/port_ledger.py issue N` (or `where
  Class.method`, `what file:line`), and `check --base origin/main` before the PR. How:
  [.claude/skills/vanilla-parity/SKILL.md](.claude/skills/vanilla-parity/SKILL.md), [docs/port-ledger.md](docs/port-ledger.md).
- Decompiled sources: `.local/minecraft/26.3/sources/{client,server}/` (`python3 tools/lab.py decompile`).
- Bytecode queries (callers through lambdas, every overload):
  `python3 tools/rea_vanilla.py method net.minecraft.world.level.block.DispenserBlock dispenseFrom`.
- A harness runs the oracle against the real 26.3 jars and the Rust probe on the same inputs, then compares
  their JSON. Oracle runs are cached by `tools/parity_shim.py`; `--fresh` reruns them.
- Match vanilla's `Math` results with `sunrise_core::jmath`, and vanilla's RNG with `sunrise_core::random`:
  random draws must happen in vanilla's order, in performance work too ([CONTRIBUTING.md](CONTRIBUTING.md#vanilla-first)).

## Traps

- **Server sounds are gameplay output.** Server `game/network/lan/mod.rs` starts capture with the hub.
  `game/server_side/server_effects.rs` queues sounds, and `lan_broadcast_effects` in
  `game/network/lan_actions/effects_server.rs` forwards them. Preserve the capture and drain order.
- **Drop order matters.** Keep `player_autosaves` before `session_lock` in Server `game.rs` and
  `game/server_side.rs` so writes finish while the world is locked. Render `streaming.rs` aborts generation
  on `MeshStreamer` drop and leaves its `ChunkStreamer` to drain saves. Pool `Registration` waits for
  running jobs (`crates/sunrise-threads/src/jobs.rs`).
- **A search for a method on the concrete type can miss its definition.** Check Common extension traits,
  macros and included fragments. Search field names without the receiver to catch accesses through
  `self.common`, wrappers and multiline chains.
- **Render dirtiness is consumed.** Render `streaming.rs` drains `World.dirty_sections` during mesh
  processing. Check authoritative block publication through the server's block log and tracker.
- **Mod API contracts live in the vocabulary.** Use rustdoc in `crates/sunrise-mod-vocab/src/` for
  timing and isolation guarantees.

## Docs worth knowing

[docs/parity-workflow.md](docs/parity-workflow.md) (runner, gate, shards, scopes) ·
[docs/native-client.md](docs/native-client.md) (options, controls, sunrise-ctl) ·
[docs/server-levels.md](docs/server-levels.md) (levels per dimension) ·
[docs/status.md](docs/status.md) (what is ported) · [docs/known-issues.md](docs/known-issues.md) ·
[docs/release-flow.md](docs/release-flow.md) · [docs/README.md](docs/README.md) (index).
