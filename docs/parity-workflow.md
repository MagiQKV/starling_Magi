# Parity workflow

How parity work is run, checked and merged. What is ported and where it is checked: [Sunrise status](status.md) and [port ledger](port-ledger.md).

## Datafix downloads and author self-checks

Datafix generation owns a private writable root, defaulting to checkout `.local/datafix`.
`SUNRISE_DATAFIX_ROOT` overrides it (relative values resolve from the invoking working directory).
Minecraft input symlinks never select this output root. The tool refuses shared vanilla
roots and their ancestors, escaping default symlinks, escaping descendant symlinks, file roots and unwritable
ancestors before downloads, world generation or `generate.lock` creation. Choose a new private
directory on refusal; never change permissions on shared fixtures to bypass the guard.

Author `pr_ready` excludes datafix by default and prints one opt-in reminder. To explicitly
allow it among the affected harnesses, use a private directory. Local opt-in preflights the
root conservatively even when affected dependencies are unknown, and passes its validated
absolute path into subprocesses so a working-directory change cannot reinterpret it:

```sh
SUNRISE_DATAFIX_ROOT="$PWD/.local/datafix-private" python3 tools/pr_ready.py --datafix
```

Direct `tools/parity.py datafix` is also an explicit harness run and may download jars and
runtimes, launch servers and generate worlds. Metadata for cold Linux 1.8.9 alone lists
8,320,755 bytes for the server jar plus 235,129,362 bytes for the pinned legacy runtime:
243,450,117 bytes before JSON metadata and generated worlds. Other versions/runtimes add
more; cached payload can be zero. No runtime measurement is available for this repair.
The fork's active Dyna gate does not currently run datafix; upstream-style source selection
is not proof of active fork CI coverage. Fork issue #3027 tracks the separate coverage decision.

## Running the vanilla harnesses

Same-machine fixtures created with `lab.game_env` use `SUNRISE_TEST_LOOPBACK=1`: Sunrise
listens on loopback and does not scan or announce LAN worlds. This avoids Windows Firewall
permission prompts for newly compiled fixture executables. Set `SUNRISE_TEST_LOOPBACK=0`
explicitly when testing real network interfaces or multicast discovery. Local vanilla server
fixtures also set `server-ip=127.0.0.1`; use one installed JDK via `JAVA_HOME` and its `bin`
on `PATH`, rather than copying Java to each fixture directory. Keep the firewall enabled.

`tools/parity.py` runs the `tools/test_*_parity.py` harnesses in parallel and reruns only what a change can affect:

```sh
python3 tools/parity.py              # harnesses whose inputs changed, or that never passed
python3 tools/parity.py food light   # these harnesses, whatever their state
python3 tools/parity.py --failed     # the ones that failed last time
python3 tools/parity.py --all        # everything, ignoring earlier passes
python3 tools/parity.py --all --skip-named-only  # the daily’s automatic set
python3 tools/parity.py --fresh food # don't reuse vanilla oracle results
python3 tools/parity.py --repeat 3 food   # run it three times; the runs must agree
python3 tools/parity.py --hosts macmini,playsunrise   # with other machines (default: tools/parity_hosts.json's default list, empty)
python3 tools/parity.py --list       # what would run
python3 tools/parity.py --status     # last result of each harness
python3 tools/parity.py --changed origin/main      # those a branch's changes can affect
python3 tools/parity.py --changed-files paths.txt  # the same for listed paths, in a copy without Git (tools/pr_ready.py)
```

CI runs the automatic harnesses only in the [daily on main's head](release-flow.md#parity-on-main), not on pull requests or rollups. The daily posts harness names and outcomes; its logs stay private on the runner. One selection, several shares: the plan job computes the selection once from the tested commit and splits it (`tools/ci/parity_shards.py` names the count), each runner runs exactly its share (`tools/parity.py --harness-file`), and `tools/ci/parity_verdict.py --merge` turns the shares into the one file the daily summary reads, refusing a run whose shares miss a planned harness or run one twice. A commit of main from before the shares runs as one job, as it did then.

The Linux daily also runs `save_kill` and `save_corruption` through this runner, like
`dedicated_crash_save`. To run them directly on Linux with prepared resources, use
`python3 tools/test_save_kill_parity.py` and `python3 tools/test_save_corruption_parity.py`.
They boot a dedicated server in disposable worlds and exercise its real save and load paths.
The kill check uses `SUNRISE_CRASH_FIXTURE` to stop a writer at a named publish boundary,
then sends SIGKILL and reopens the world. This tests process death, not disk power loss.
The corruption check changes copies of the saves and checks recovery, refusal, or chunk regeneration.
Neither runs in the PR or rollup gate.

Each harness runs unmodified under a tracer that records the files it depended on: its Python modules, its Java oracle and the oracle sources javac pulled in, other repository files it read, and the Rust sources of the probes it ran (from Cargo's `.d` dep-info files). A pass stands until one of those files, the pinned vanilla artifacts, `Cargo.lock` or the Rust/Java toolchains change. State and logs are in `.local/parity-runner/`; each harness's own outputs stay in its `.local/<name>/` directory.

Vanilla oracle runs are reused as well. `tools/parity_shim.py` stands in for `java` and `javac`: it records each oracle run's outputs and the content of every file under the paths its arguments name, and replays the run while those are unchanged. After a Rust-only change a harness pays only for its Rust side (`block_update`: 53 s to 5 s). Files an oracle writes outside its named paths aren't tracked, so a harness that fails while reusing oracle results is rerun fresh, and stops reusing them if it then passes. `--fresh` never reuses them; `--all` allows reuse only when
`PARITY_ORACLE_KEEP` is set, naming a folder that outlives the checkout, which the shim keeps runs in besides the
checkout's own cache. The daily names its CI host's keep (`$DYNA_CI_KEEP/oracles`). Replay applies only to the launches the
shim supports (`java` and `javac` found on PATH, stdin not a pipe) and to the input files it tracks: those under the
paths the arguments and the oracle variables name. A run is replayed only for the same command, JVM option and oracle
variables and JDK content on byte-identical tracked inputs, while every harness's Rust side runs. With a keep, only
`$JAVA_HOME/bin/java` and `javac` themselves are reused, from either cache: one reached through a wrapper or JDK selector
always runs, since the JDK behind it can change. A kept run is replayed only where none of its outputs exists yet. A harness
that failed with reuse enabled and then passed fresh runs fresh for 30 days.

Probes build into `.local/parity-target/` with release optimisation but no LTO and 16 codegen units. On ludodesktop that rebuilds every `sunrise-world` probe in 3 seconds after a one-line change, against 122 seconds with the release profile. Rust gives these settings identical results (no fast-math; overflow checks as in release), and the full harness suite passes under them. Probes that harnesses build in the dev profile get `opt-level = 3` too, keeping their overflow checks and debug assertions. Harnesses must locate binaries through `cargo metadata` or `lab.cargo_target()`, never a hard-coded `target/`.

The probes of `sunrise-world` and of `sunrise-client` are one binary per crate, `world_probe` and `client_probe` (`cargo build --release -p sunrise-world --example world_probe`): a harness runs `world_probe <name> [arguments]`, and `<name>` is a module in `crates/<crate>/examples/probe/` (add it to the `mod` list and the `probes!` list in its `main.rs`; read arguments with `crate::args()` or `crate::args_os()`, which drop the name). Code several probes share goes in `examples/probe/support/` or a module of its own. Linking one binary instead of ~250 examples is most of what a probe build used to cost. Each crate's probe has its own target name (set in its `Cargo.toml`, `protocol_probe` too): Cargo copies every crate's examples into one `<profile>/examples/` directory, and with one shared name a harness could run the binary another harness had just copied there. The runner counts only the probes a harness ran, the probes and support modules they name, their own subdirectories and `dispatch.rs` as its dependencies, not `main.rs`, which only lists the probes: editing one probe reruns only its harnesses, and adding one reruns none.

Passes are shared between worktrees. A harness's key depends only on the content of its dependencies, not on where they are, so every pass is also written to `parity-shared/` beside the shared vanilla data (`PARITY_SHARED` overrides it). A worktree whose files match those a harness passed with, in any worktree, counts that pass without running the harness: after merging the integration branch, an agent's gate only runs the harnesses its own changes affect.

All runners on a machine share `PARITY_MACHINE_JOBS` slots (default: half the CPU threads), so several agents' runs together can't overload it. Parallel harnesses are also admitted by memory: each harness's recorded peak is reserved, within three quarters of the memory available at the start, and a harness starts only if the memory free at that moment still leaves 2 GB. `-j` caps the count here (default: `PARITY_LOCAL_JOBS`, else 3 while other machines help or a third of the CPU threads alone, within `$FLEET_LOAD_JOBS`).

### Harnesses that start the game

The game logs into `SUNRISE_HOME` and falls back to the player's own game folder when it is unset, so a harness that starts the game, `sunrise-ctl`, the launcher or the dedicated server builds the environment with `lab.game_env(**extra)`: no audio, and fresh scratch folders for `SUNRISE_HOME`, `SUNRISE_LAUNCHER_HOME`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME`, removed when the harness exits (a folder you pass, or that the environment already has, is kept). The runner also gives each harness its own `SUNRISE_HOME` under `.local/parity-runner/game-home/`. `tests/test_game_home.py` fails for a script in `tools/` that starts the game without it.

A harness builds the vanilla game: `sunrise-game` with `--no-default-features --features audio` (`lab.VANILLA_GAME`, the one place it is defined), so its default feature `sunrise-extras` (with `friends`) is off and only sound stays on; a harness that builds `sunrise-client` takes the same flags. Code that no Cargo feature gates yet is still compiled in ([forking.md](forking.md) lists the gates), so the build leaves out what those features gate, not every Extra. A harness that runs sunrise-client's parity fixtures builds them the same way (`lab.parity_fixtures()`), and so does the CI warm-up (`.github/workflows/parity.yml`). Harnesses that test an Extra (`frame_identity`, `hdr_auto_flip`, `friends_integration`) build the game with its extras and are `named_only`; they and `lan_integration` (`tools/lan_e2e.py`) build into a target folder of their own (`lab.extras_game()`: `extras/` under the target folder), so a build with the extras never replaces the vanilla programs the other harnesses run. The runner's prebuild repeats each harness's recorded build, its target folder included, except builds made from another worktree (`frame_identity`'s base) and game builds recorded before the harness named its variant.

`frame_identity` (`tools/test_frame_identity_parity.py`) holds the picture where a change shouldn't move it. Its oracle is the base build, not vanilla: pictures of the game hold Minecraft's textures and can't be committed. It builds `BASE_SHA` (else the merge-base with `origin/main`) in a worktree and target folder of its own under `.local/frame-identity/`, kept between runs so a later base rebuilds incrementally, draws fixed scenes offscreen with each build under `SUNRISE_STILL=1` (HDR off; the Golden Hour pack in SDR and with offscreen HDR output; HDR turned off in a running game), and requires identical pixels, writing `diff-<scene>.png` where they aren't. Both builds draw on lavapipe where Mesa's Vulkan driver is installed, else on the machine's default adapter. When the change touches only `tools/`, `tests/`, `.github/` or Markdown outside `crates/`, the base reuses the change's binaries (`--build-base` builds it anyway), so the run checks that two runs of one build agree. It is `named_only` in `tools/parity_hosts.json`, since it fails any change that moves the picture on purpose; a change that must leave the picture alone runs it by name with `python3 tools/parity.py frame_identity`.

### Other machines

Harnesses can also run on the Mac mini, the desktop and playsunrise (`tools/parity_hosts.json` describes them; `desktop` and `playsunrise` use their CI runner's environment and vanilla data, the desktop's entry describes its retired setup and refuses work; its `default` list is empty, so pass `--hosts macmini,playsunrise` or set `PARITY_HOSTS`, after copying `shared-local/` to `~/code/sunrise-parity/shared-local` on each host). The runner mirrors the worktree there with rsync (not `.git`, `.local`, `target` or ignored files) into `~/code/sunrise-parity/remote/<host><path>`, whose `.local` links to the vanilla data in `~/code/sunrise-parity/shared-local`, and starts `tools/parity.py --worker` over ssh. The worker builds the probes (about 80 s the first time) and runs what it is sent under the same tracer, admitting harnesses against its own free memory. One queue, longest first, feeds every machine, remote ones first: the Mac takes up to 14 harnesses, the desktop 8, playsunrise 3 (on CPUs 0-3: its CI runner has 4-7). Each pass comes back with the content hash of every file it depended on, so it is keyed on exactly what ran, and logs come back to `.local/parity-runner/logs/`; state, sharing and `gate.py` work as before. If a host can't be reached, or drops out, its harnesses run here.

Harnesses a host can't run are listed in the file: `local_only` (`save_roundtrip` runs the game on a virtual screen) and each host's `exclude`. A host's `exclude` also holds when `parity.py` runs on that host itself, as its CI runner does: the harness is skipped there with its reason (playsunrise skips `remote_fireball` and `remote_fireworks`, which its CPU-starved CI slice fails even on bare main), unless named on the command line. The daily uses Dyna’s Linux runner instead. The Mac excludes nothing: vanilla's `Math.sin`, `pow`, `log` and the like don't round the same on an Apple silicon Mac as on Linux (HotSpot uses fdlibm there, Intel's stubs on x86-64), and Rust's float functions round like neither (they call the platform libm), so code that mirrors a vanilla `Math` call uses `sunrise_core::jmath`, which computes what HotSpot computes on the host architecture. The ThinkPad no longer runs harnesses (2026-10-26): playsunrise is the Linux host that is always on.

The file's `solo` list names harnesses that drive game windows (`remote_fireworks`, `server_player_sculk`, `world_reopen`, ...). On a machine where `parity.py` has 4 CPUs or fewer, such as playsunrise's CI runner, each of them runs alone, after the others: there frames are drawn on the CPU, and beside other harnesses a screenshot or a control request took more ticks than the check allows. `PARITY_SOLO=1` or `0` forces this on or off.

### Any command on playsunrise: `tools/remote.sh`

For Linux work that doesn't need a whole parity run (a crate's tests, a few harnesses, a server build), `tools/remote.sh <worktree> <command...>` runs the command on playsunrise at the worktree's commit and streams its output back; its exit status is the command's. Commit and push first: the host fetches the commit from GitHub, and nothing else leaves this machine (no files, no credentials, no environment). Each worktree keeps one checkout there, `~/remote-work/<name>` with its own `target/`, so the next run only rebuilds what changed, and one run per name goes at a time. The command runs niced in the host's CI slice, pinned to CPUs 0-3 (`--cpus`): the CI runner has 4-7, so these runs do not slow the other runner tasks. A benchmark asks for its CPUs with `--cpus 0-3 --exclusive` (and says so in its pull request): it starts only when no other run uses them, and later runs wait for it to end. The command gets scratch game and launcher homes and the vanilla data linked as CI links it; a command naming `parity`, `lan_e2e` or `sunrise-prepare` also gets `.local/sunrise-client`, prepared as CI prepares it. Whatever the command leaves running (a game, a daemon) is stopped when it ends, and stopping `remote.sh` (or losing the connection) stops the command on the host. Logs stay in `~/remote-work/<name>.logs/`; `--list` shows the checkouts, `--gc [DAYS]` removes old ones.

```sh
tools/remote.sh .claude/worktrees/my-fix cargo test -p sunrise-world --lib   # 33 s, warm
tools/remote.sh . python3 tools/parity.py food                               # 19 s warm (4 min the first time); here: 188 s, 229 CPU-seconds
```

The host is lent by a partner who keeps hypervisor access: send it no secret, token or credential, and never take a result from it as a CI result.

### Shards and Rust scopes

A harness can declare, at the top level of its script:

- `PARITY_SHARDS = N`: it runs as `NAME#1` to `NAME#N`, in parallel, each told its share in `PARITY_SHARD=i/N` (`test_datafix_parity.py` upgrades every sixth world). `NAME` on the command line or in `--known-failures` means all of them.
- `PARITY_RUST_SCOPE = [...]`: the Rust sources its probes can reach, as path prefixes. Cargo's dep-info names every file of every crate a probe links, so without it a probe of `sunrise-world` depends on all 350 of its files. The runner keeps only the scope's files if the scope is closed: nothing in it names a module, crate-root re-export or macro outside it (`crate::`, `super::`, other workspace crates; comments and strings ignored), declares a module it doesn't cover, or includes source, and nothing outside it implements anything for a type it defines. Crate roots then count without their declarations of other modules, so adding a module elsewhere doesn't rerun the harness. If the scope isn't closed the runner says why and keeps every file. `datafix` depends on 41 files this way, not 354.
- `PARITY_MANUAL = "<how to run it>"`: the script is a proof someone runs by hand with arguments (a Java side, then a native side against its reference), not a harness. `parity.py` leaves it out of every run, the daily included, and names that text when it is asked for it by name.

### Which harnesses a change affects

`--changed` and `--changed-files` narrow each harness's Rust sources to those its probes can reach (`tools/parity_reach.py`), so a change to one module of `sunrise-client` no longer reruns every harness whose probe links the crate. The narrowing works on items, not files: from the probe modules a harness ran (or the binary it built), a free item (fn, type, const, static) is reached when a reached item names it in its own module, through a path or an import of a module that is named, or through a glob import; an inherent impl's methods count one by one once their type is reached and their name is mentioned; a trait impl counts once its trait and its type are reached (std's traits and types always are); a macro counts once invoked. Names match by spelling, so the result only over-approximates. A reached file's parent modules count through their `mod` declarations of it, compared with the merge base; Rust files a change adds take part, a dependency that was deleted counts as changed, code under `#[cfg(test)]` never counts, and a harness whose probe can't be found keeps every source. Parses are cached by content in `reach-cache.json` of the shared parity folder (beside `passes/`), so a new worktree starts warm; a harness's search stops as soon as it reaches a changed file, and after `PARITY_REACH_BUDGET` seconds (default 180) the remaining harnesses count every source their probes link, so choosing never holds a slow machine for long. `--by-crate` turns the narrowing off. With `--changed`, `Cargo.lock` and `Cargo.toml` changes that only add, remove or move workspace crates (a crate split: no registry or git package, version, feature, dependency or build setting changed across them, compared with the merge base) don't count: the moved code counts through its sources. A workspace crate's feature that such a change defines or turns on is allowed only where every source naming it changed too (the new crate's own files). #2160's split went from 352 harnesses to 123 this way (its own changes to the runner still select them all). On the last 20 pull requests merged on 2026-10-25, the harnesses picked went from 2255 to 1061 (2384 to 1592 harness-minutes; game-binary harnesses, which link all of `game/`, set the floor), and every harness a CI parity run failed in the week before was still picked; every source file a sample of probes executed (LLVM `-C instrument-coverage`) is among those kept. Building the graph takes 15 s cold, under a second warm, and up to a minute and a half on a change that reaches many harnesses.

## The gate

`tools/gate.py` is what a branch must pass before it is integrated: the public-tree check, rustfmt, clippy with warnings denied, the Rust and Python tests, then the harnesses whose inputs changed. It stops at the first failure and writes `.local/gate.json`. `--known-failures a,b` lets harnesses that already fail on the integration branch keep failing. `--quick` checks formatting, lints and Python tests only; `--no-parity` skips the harnesses.

The gate also looks for flaky harnesses: a harness whose script, oracle (Java under `mods/sunrise/src/test`) or probe (a crate's example or binary) is new or changed since the merge base with `--flake-base` (default `parity-base`) must pass three runs in a row. The later runs reuse the first one's oracle results, so they cost only the Rust side, and run on the same machine; a harness whose runs disagree is reported `FLAKY` and fails the gate. A pass records how many runs it held over, so a later gate doesn't repeat it.

## Parallel work: worktrees and the integration branch

Parity work happens in one worktree and branch per area, next to an integration worktree that has the integration branch (`parity-base`, pushed as `t3/achieve-full-parity`) checked out. All worktrees share the vanilla data through `.local/` links to a `shared-local/` directory beside them.

```sh
python3 tools/supervise.py status                       # branches, progress, unpushed work, last gate
python3 tools/supervise.py new dispensers               # new worktree and branch from the integration branch
python3 tools/supervise.py save                         # commit and push unfinished work before agents stop
python3 tools/supervise.py check                        # which branches merge cleanly, alone and together
python3 tools/supervise.py integrate parity/dispensers  # merge, gate, push; undo the merge if the gate fails
python3 tools/supervise.py integrate --ready            # every parity/* branch with new commits, one gate
```

An agent working an area merges the integration branch first, uses `tools/parity.py` on its harnesses while it works, runs `tools/gate.py` before its last commit and pushes its branch. Integration happens only through `supervise.py integrate`, which runs the gate with the harnesses already failing on the integration branch as known failures: a branch may leave those failing, or fix them, but must not make any other harness fail.

`check` and `integrate` start by trial-merging the candidates with `git merge-tree`, in the object database, without touching any worktree: each branch alone, every pair, then the largest set without conflicts, merged in turn. That takes about a second for ten branches and names the conflicting files. `integrate` merges that set, gates it once (formatting, lints and tests before the long harness run; the flake check covers everything the branches change) and pushes. If the gate fails it tries each half of the set in turn, so the branches that pass still land; `--no-bisect` turns that off.

On ludodesktop, source `~/code/sunrise-parity/env.sh` first: it sets the ALSA build path and the Cargo job cap. Debug builds carry line tables only (`[profile.dev]` in `Cargo.toml`), which keeps backtraces readable while keeping each worktree's build small; a fresh worktree builds `sunrise-client` and its tests in under a minute.

## sunrise-client fixtures

A harness that needs a sunrise-client fixture runs it from the `sunrise-parity-fixtures` program, which
`lab.parity_fixtures()` builds (the server and client gameplay's fixtures, the client built as the vanilla game) and returns. Its command line and
report are libtest's: filters, `--exact`, `--list`; a filter that selects nothing exits 101. Its package,
`crates/sunrise-parity-fixtures`, a dev tool, compiles sunrise-client's sources as the program with `cfg(test)` set,
so test-only code compiles while the `#[test]` functions stay out. It takes sunrise-client's dependencies and
features with its dev-dependencies, which sunrise-client itself may not ship (docs/layers.md); its manifest is
written by `tools/ci/parity_fixtures_manifest.py`, which you rerun after changing sunrise-client's. A harness never builds the `sunrise-client` lib test: its one
rustc outgrows a parity runner's memory, and `tests/test_dyna_ci.py` refuses a harness that does.

A fixture is a `#[test]` under `game` whose body is one call to a function beside it named `run_<test>`;
the package's `build.rs` finds every such test and lists it, so nothing is registered by hand. List them with
`$(python3 -c 'from tools import lab; print(lab.parity_fixtures())') --list`.

## Server execution in game fixtures

`SUNRISE_COMMAND_SCRIPT` runs on the integrated server's `Server thread`, with the
headless client joined through the normal memory connection. Commands use the connected
owner's body and dimension. The script owns the clock: each `tick` calls `tick_server`,
while login and portal arrival pump connection-only passes. The client acknowledges
terrain and teleports without predicting movement, matching the command oracle's stationary
player. Script and save errors return through server shutdown; output keeps the existing
styled messages and `CommandResultCallback` schema.

`SUNRISE_DISPENSE_FIXTURE` and `SUNRISE_SCULK_FIXTURE` are component probes. They construct
a server `Game` on a server thread and retain the oracles' synthetic levels, seeded random
streams and explicit entity/block phases. A synthetic sculk player controls warning levels,
not client input; dispenser probes call one activation without running unrelated world ticks.
Keep those controls when extending the fixtures. Player interactions belong in connected-client
coverage alongside the components:

```sh
python3 tools/test_command_exec_parity.py
python3 tools/test_dispenser_parity.py
python3 tools/test_sculk_parity.py
python3 tools/lan_e2e.py --check machines --check fireball --check sculk_container
```

The LAN checks open and fill machines through the guest's inventory packets, observe a
powered dispenser's projectile on both clients, and open a chest to activate a sculk sensor
and shrieker. They supplement the deterministic component comparisons.

### Randoms that repeat

Vanilla seeds every unseeded random (`RandomSource.create()`: each entity's own, the level's, a raid's...) from `RandomSupport.generateUniqueSeed`, a shared uniquifier XORed with `System.nanoTime()`, and numbers entities from `ServerLevel.ENTITY_COUNTER`; Sunrise ports both (`random_source::unique_seed`, `Game.server.next_entity`). A command script can make what they decide comparable exactly: a dropped item's position, primed TNT's kick, a dispensed item's motion, which tick of four a resting item moves on.

- `{"op": "sync_randoms", "uniquifier": U, "entity_id": E, "level_seed": S}`, run on the server thread of both engines, sets that thread's uniquifier to `U`, the entity-id counter to `E` (the next entity is `E + 1`) and the random of the player's level to seed `S`. Startup creates a different number of randoms in each engine, so sync right before what you compare, and give each case its own values (Sunrise keeps an entity's UUID by id).
- A script with this step runs vanilla under `tools/seed_agent.py`'s agent (`SeedAgent.java`, built with the JDK's class-file API): `generateUniqueSeed` steps a uniquifier of the calling thread's own, from vanilla's start and by vanilla's factor, without the clock. Sunrise runs with `SUNRISE_TEST_SEEDS=1`, which does the same in `unique_seed`; the step fails without it. Per thread, so worker threads and Sunrise's client don't shift the server thread's seeds. The agent jar is an oracle input (`tools/parity_shim.py`).
- `tools/seed_sync_corpus.py` is the example and the proof, a harness of its own (`python3 tools/parity.py seed_sync`): a script that syncs runs on fixed seeds to its end, so the groups after a sync would draw from them, and a group that passes on most seeds could fail on those every time. `--unsynced-randoms` leaves the steps out, and the same fields then differ run to run.

One draw too many or too few shifts every later value, so read the first field that differs. Not covered: randoms on other threads (worldgen and chunk loading: keep scenarios in loaded chunks), the levels other than the player's, randoms created before the step (the server's, the level's sound seeds) except the level's own, `Level.randValue` (random-tick positions) and other `ThreadLocalRandom` or `Math.random` draws, and anything a tick draws from the level's random before what you read (each tick shuffles the chunks near players with it, even with `spawn_mobs` off).

### State digest

Build with `-p sunrise-game --features sunrise-client/state-digest` to produce the `sunrise-client` executable.
Run with `SUNRISE_STATE_DIGEST=<file>` to write one line per level tick. The feature is off by default.
The digest covers typed entities in join order and their sampled random sources, entities outside the typed lists,
seat order and rider links, saved UUIDs, live shared fields, players, block entities in ticker order, and scheduled
ticks. It includes the level random, `Level.randValue`, the entity ID counter and the join counter.
Retained vehicles and passengers, saved entity memory, and portal state have their own groups.
Groups prefixed with `server_` sample owners shared by the levels once, on the last level pass of each server tick.
Their value is `-` on earlier level passes.
`digest-sync U E S` on the dedicated console runs `sync_randoms` with `SUNRISE_TEST_SEEDS=1`.
`SUNRISE_STATE_DIGEST_DETAIL=1` adds a raw line per typed entity, block entity and player. Player lines
contain labelled values or component hashes and list non-zero statistics in key order. With details from both
runs, the comparators print player component differences at the first tick where the `players` group differs.

- `tools/state_digest_scene.py BINARY RESOURCES TEMPLATE OUT` runs a fixed dedicated-server scene and writes
  `OUT/digest.txt`. It freezes the server and steps a fixed number of ticks. `--generate` makes the forceloaded
  flat template once. The scene includes occupied boats and minecarts, a nested passenger tree, a frame, a painting,
  an armor stand and a mob leashed to a fence. Random ticks are off unless `--random-ticks`.
  `SUNRISE_SCENE_GATE` names an optional script to wait on before each run.
- `tools/state_digest_players.py BINARY RESOURCES TEMPLATE OUT BOTS` adds two scripted `sunrise-bots` players.
  The dedicated scene requires a game built with `state-digest` and bots with `--scene-ticks` support.
  The tool sets `SUNRISE_TEST_SCENE_TICKS=1`, which gates whole server ticks, including frozen player ticks.
  The driver loads the spawn and player view chunks, advances two configuration ticks per bot, then admits
  that bot on the next tick once its configuration has finished. After twelve frozen warmup ticks, it checks
  the placement age, `minecraft:play_time` and `effects_tick` for Alice and Bob, pins the randoms again and opens the
  measured window. The final game time verifies how many measured ticks ran.
  `--nether` sends Bob to the Nether. The dedicated `--nether` and `--coverage` fixtures allow
  flight so scripted stand positions can survive a missing floor. `--compare A B` compares levels and fails on a mismatch in the
  per-tick `players` group or final `players.txt`. The `--integrated` run still uses wall-clock timing and
  lacks `digest-sync`. It uses `sunrise-ctl` beside the game binary by default or a copy selected with `--ctl PATH`.
- `--coverage` on either scene tool adds commands for code the default scene never runs (foxes, dolphins and allays that pick up items, a fox that spits out what it held, mobs that pick up loot, tridents, a furnace, a brewing stand, a village with five claimed beds for the cat, a saved wandering-trader delay that runs out inside the window, the siege spawner, and the gamerules and night time they need) and makes `--ticks` default to 2500. With `state_digest_players.py` Alice stands in the village and gets a Loyalty trident back, and her pickup is placed beside her. The tool writes `OUT/coverage.txt` with the spots reached, the saved trader delay and chance, and Alice's pickup stats. A missed spot fails the run. Both comparators check that file when present. The dedicated player coverage scene uses the same tick gate as the default scene.
- Check rendering, prediction, sounds, packets and other saved stats with their own harnesses, `lan_e2e` or the game. Harness selection uses the crate graph. For a move into `sunrise-gameplay` or `sunrise-client-gameplay` (#2210), inspect `tools/parity.py --changed-files paths.txt --list` or name the harness directly. A stale dependency record can retain the previous source paths when its probe is unavailable.
- `tools/state_digest_compare.py A/digest.txt B/digest.txt` names the earliest differing group and reports each group’s first differing step and game time. First compare two runs of the same binary. With either comparator, repeat `--ignore-group GROUP` for observed run-to-run differences that should remain visible without failing the comparison. The player comparator also accepts `player_summary` for `players.txt`. Compare runs built with the same digest groups and Rust toolchain.
- Keep the measured window free of chunk loading, generation and lighting, and of trial spawners, ominous item spawners and `/item modify` (clock-seeded UUIDs and loot random).

### State transcript

The state transcript compares what the integrated server does with the same scripted scene in vanilla and
Sunrise. Start with the pinned server artifacts and prepared client resources from the vanilla harness setup.
Use the JDK from the research lock on `PATH`.

```sh
python3 tools/test_state_transcript_parity.py --scene base --repeat
python3 tools/test_state_transcript_parity.py --scene riding --binary target/fast/sunrise-client
```

The harness is manual and `parity.py` leaves it out. An existing client binary needs the
`sunrise-client/state-digest` feature. Use `--only vanilla` or `--only sunrise` to record one engine.
`--repeat` checks that fresh runs of each selected engine produce byte-identical transcripts with the oracle
cache disabled before comparing across engines. The harness checks each engine's reported view and
simulation distances, scene chunk readiness, and the clock and membership before the scene summons.

Each run writes its script, fixture manifest, logs and transcripts to a fresh directory under
`.local/state_transcript/<scene>/`. The cross-engine comparison writes `report.json` there.
Keep those outputs local.

The transcript covers overworld entities in the ticking set, their stored order, actual turns and departures,
and the recorded member and level fields. A turn can survive its entity's removal from the ticking set.
The riding group covers vehicles and passengers. Leashes, block and inventory state, packets, rendering,
and other levels are outside the comparison.

`tools/state_transcript_compare.py A B` validates the records and script and fixture provenance. Read the
earliest differing point first, then the first difference in each group. The report includes the entity,
field, values from both files, and nearby lines for the earliest difference. Later differences can follow
from that first one. Member state is paired by id and type up to the first divergence in the id sequence
at each point. The report counts any points with unmatched member state as uncompared. An unknown value
is counted even when both engines report it. Only differences between known values enter the earliest
difference or differing-point count. Repeat `--ignore-group GROUP`
to keep a group visible while omitting it from the result. Use `--json PATH` to save the report.
The comparator exits with 0 when the included groups match and have full coverage, 1 for a difference,
unknown value or uncompared state, and 2 for invalid input.

### Packet capture

A build with `--features net-trace` on `sunrise-game` or `sunrise-client` (off by default and compiled out; enabling it on `sunrise-sim` alone is for transport tests without gameplay tick updates) and `SUNRISE_PACKET_CAPTURE=<dir>` pointing at a fresh empty directory atomically claims `<dir>` via `.capture-claim` (failing server startup immediately if `<dir>` is nonempty, already claimed, or unwritable) and records each play connection into `<player>-<conn>.pkt` plus an atomically renamed `manifest.tsv` on server shutdown (covering process crashes and termination, not OS/power-loss durability). Each packet is assigned its per-connection sequence number on the connection's network worker only after framing succeeds—covering reliable sends (after holding and transaction scopes commit), prepared and pairing payloads, keep-alives, kicks, and live droppable payloads in exact wire order without changing pending-byte refund timing—while prepared decompression, hashing (packet id plus length and XXH3-128 of the uncompressed payload after the packet id), file opens/writes, and overflow logging run off both game and network threads on one bounded writer thread (capped in both entry count and retained bytes). The `tick` column is the owning server's world game time at admission for reliable sends and at worker selection for keep-alives, kicks, and droppable sends (so frozen ticks share one game time and pre-advance work carries the previous value). On shutdown, capture seals the play admission gate, waits up to a deadline for active sessions to acknowledge close, drains accepted records, and writes `# end` footers and `# manifest v2` with a terminal session count; incomplete, truncated, overflowed, timed-out, or unflushed recordings fail validation. To compare two runs, record each into its own empty directory and run `python3 tools/packet_capture_compare.py A B` (optionally pinning `--run-id-a` / `--run-id-b`): it validates the manifest, claim, unique connection IDs, contiguous per-player ordinals, filenames, and `# end` footers, matches connections by exact `(player, ordinal)`, prints the first difference per connection (sequence number, tick, packet id and name, lengths, and hashes), and exits non-zero on any difference, unequal count, unmatched connection, or invalid/incomplete capture. Pass `--ignore` (off by default; `--help` lists the protocol packets carrying wall-clock fields) only when needed—filtered passes prove equality solely for retained records, and controlled parity runs should avoid clock-dependent commands (such as `/debug stop`) and network-driven chunk batching.

For offline TCP packet order, start
`python3 tools/net_capture.py proxy --listen 25570 --target 127.0.0.1:25565 --out .local/a.jsonl --full --seal`
and connect the bots or a watching client to `127.0.0.1:25570`. Disconnect them, let both directions reach EOF,
then stop the proxy with Ctrl+C. Repeat with a fresh path for B. Compare with
`python3 tools/net_capture.py diff .local/a.jsonl .local/b.jsonl --order`. This checks bundle boundaries and compares
exact clientbound IDs and decoded payloads, matching by login name and reconnect ordinal where available, and by
accept ID otherwise. Exit codes are 0 for a match, 1 for a difference, and 2 for an invalid or incomplete capture.

To compare marker-delimited intervals in a scene, capture a single watcher and choose two unique, top-level play
packets as exclusive anchors on each side. A tick function can increment `#c` on objective `t`. In this setup vanilla
sends the score update at the opening of tick N, while Sunrise sends `lan_sync_scoreboard()` near the close of tick N
(before `flush_attachment_sync()` and `flush_native_sounds()` in the same `tick_lan()` pass). With vanilla in A and
Sunrise in B, use `--between` with markers N and N+1 for vanilla, and `--between-b` with markers N-1 and N for Sunrise;
interpreting the window as one tick requires a scene where the traffic under comparison falls on the expected side of
each marker. Using the same anchors on both sides compares different intervals and can report a misleading difference.
This example uses the full `set_score` payloads for tick 240.

```sh
python3 tools/net_capture.py diff .local/vanilla.jsonl .local/sunrise.jsonl --order \
  --between set_score:0223630174f0010000 set_score:0223630174f1010000 \
  --between-b set_score:0223630174ef010000 set_score:0223630174f0010000 \
  --ignore keep_alive,player_info_update,player_info_remove,chunk_batch_start,chunk_batch_finished,level_chunk_with_light,light_update
```

Use the actual lowercase payload hex from each capture. The optional `--ignore` reports the number of excluded
packets of each name in the selected interval. Unequal counts per connection fail comparison unless you explicitly
pass `--allow-unequal-ignored`. Choose exclusions with their effect on retained packets in mind.
Use `--mask` for values that can differ by construction across runs. Use `add_entity.uuid` for UUIDs,
`add_entity.velocity` and `set_entity_motion.velocity` for changes such as a primed TNT’s kick, and
`add_entity.rotation` for pitch, yaw, and head yaw at creation.
`set_time.game_time` masks the game time. `set_time.clock_values` masks each clock’s total ticks and partial tick,
leaving the clock IDs, order, and rates exact. Repeat the flag or pass comma-separated names. The diff reports how
many packets each mask touched on each side.

Two runs of the same server are byte-comparable only if their random state is pinned by seeding both runs the same
way, as the state digest scenes do. These masks leave later effects of randomness exact, including movement deltas
after a random kick, fuse values, and random entity data. Pin the random state or narrow the comparison by window
and packet kind. The tool does not offer `set_entity_data.<index>` masks because skipping earlier entries safely
requires a complete Python decoder for every entity data value type, kept in step with the protocol crate.

Entity IDs still compare exactly. The tool rewrites no IDs: turning them into first-seen ordinals is sound only with a mapping
built over the whole capture that covers every ID-bearing field, and a partial rewrite can make a retargeted packet compare equal.
Use `--all` for every differing hunk. For older captures without a footer, `--allow-unsealed` compares complete
JSONL rows and warns that completeness is unverified.

For packet comparisons of the dedicated player scene, bots acknowledge chunk batches at nine chunks per tick.
The server sends a play Ping after each tick and before advancing from a console command batch.
The bots read the preceding packets, send any chunk and teleport acknowledgements and their scripted tick input,
then reply with Pong. The server stages that input for the next tick. Chunk availability is prepared before
joining, so the usual chunk sender and tracker can run on fixed ticks. Keep-alives and advancement grant timestamps
still use wall time. Compare with `--ignore keep_alive,update_advancements` to discard those packet IDs.
In the flat template, one remaining payload difference is the saved chunks' bottom sky light layer.
Depending on the order in which neighboring columns publish light support, `level_chunk_with_light`
can encode that dark layer as an empty-mask bit or a 2,048-byte zero array. The comparison reports
that difference even when the chunks, send ticks and entity tracking packets agree.

### Fuzzing scenarios

`tools/parity_fuzz.py` runs generated scenarios in vanilla and Sunrise and reports each divergence group with a shrunk reproduction. A batch of scenarios runs as one command-exec script (`test_command_exec_parity.py --groups-file`). It is a separate tool: `parity.py` never selects it.

```sh
python3 tools/parity_fuzz.py --smoke --binary target/fast/sunrise-client  # fixed scenarios that must match
python3 tools/parity_fuzz.py persist --seed 1                            # summon or place, unload and reload, read
python3 tools/parity_fuzz.py spawn --seed 1                              # each spawn mechanism, read tick by tick
python3 tools/parity_fuzz.py --replay scenarios.json                      # run saved scenario steps, not a regenerated seed
python3 tools/parity_fuzz.py --promote group.json --name case-name         # save passing reproductions
python3 tools/parity_fuzz.py --corpus                                     # replay all saved cases
```

- **Scenarios.** A scenario stores its seed and steps: summon or place with NBT, run a command, tick, activate a dispenser, reload a chunk, or read saved state. Each gets a forceloaded chunk away from the player. Both engines tick to the same game time before syncing their randoms ("Randoms that repeat"). A reload removes the forced ticket and ticks with chunk I/O enabled. A guard checks that the chunk is no longer loaded and vanilla has released its pending unload before it is forced back in; Sunrise's own unload is not read directly, it is inferred from the `/execute unless loaded` result. The load waits for terrain, lighting and entities without advancing game time. Summoned entities get fixed UUIDs.
- **Families** (`tools/parity_fuzz_scenarios.py`). `persist` reads an entity or block entity with changed fields before and after a reload. It discovers vanilla's saved fields and caches them as `defaults.json` in the work directory; a crashed discovery is not cached. The default field order and set of types affect generation, so keep the steps when sharing a case. `spawn` uses its own tables, then reads the new entity across ticks. Item-drop reads observe all items in the scenario area as an unordered collection, preserving duplicate stacks: the order of entities in an area query is not something the scenarios pin down, so an order difference is not reported here.
- **Comparison.** A `/data get` read is parsed as SNBT and compared field by field. Key order and the order of `attributes` records do not matter. Other commands compare like the harness (feedback, styles, results). Each batch also runs the same script in vanilla alone: a read that differs between the two vanilla runs is counted as `vanilla-unstable`, not compared against Sunrise.
- **Grouping and shrinking.** Each diverging read is grouped by family, subject type, whether the read came after a reload, and first differing field. Each group's smallest scenario is shrunk (steps and NBT keys dropped, tick counts halved) while that group's divergence stays, trying all edits of a round in one batch. `report.json` in the work directory lists the groups, largest first, each with its shrunk and original scenario, rendered commands, and differences. This report includes vanilla output; do not publish it.
- **Promotion and corpus.** After fixing a divergence, save its group from the private report as JSON and promote it in the fix PR. The tool replays both the shrunk and original inputs, refuses anything that does not match, and writes one JSON file under `tools/fuzz_corpus/` with only the input scenarios and provenance. You can also promote a standalone saved scenario; it supplies both inputs and has no known divergence signature. `--corpus` discovers the files in that directory and replays both inputs of each case together. It exits nonzero and names any cases that did not match. The corpus is report-only, not a `parity.py` harness or release gate.
- **Daily report.** On a writing run of main's head, `parity-fuzz.yml` runs after vanilla parity. It runs smoke, the promoted corpus, the scenarios in open fuzz issues, and a fresh seed window for each family derived from the UTC date. It shrinks only new groups, within a cap. The fuzz issues are leads: replay the input and check the field and random stream before changing the game. A passing replay closes an existing issue unless the run still sees the same signature. The raw report and logs stay on the runner under `fuzz/` in its keep folder (`$DYNA_CI_KEEP`, else `keep/` under `$DYNA_CI_BUILD`); runs older than 14 days are removed; the `fuzz-scenarios` artifact has only scenario inputs and signatures. Fuzz results never hold the SDK or Nightly.

### Fuzzing the shader-pack translator

`tools/shader_fuzz.py` is a robustness fuzzer of `crates/sunrise-shaders`: no reference picture, only invariants every load must keep. The work is done by the `shader_fuzz` example of `sunrise-render-shaderpack`, the crate that holds the game's own pack inputs (`pack_atlas::game_inputs`, which `Renderer::pack_inputs` also calls). It adds no dependency.

```sh
python3 tools/shader_fuzz.py --smoke                                  # the seed programs unmutated, which must pass
python3 tools/shader_fuzz.py --seed 1 --count 500                     # cases from the committed seed pack only
python3 tools/shader_fuzz.py --corpus ~/shaderpacks --budget 1200 --jobs 4   # as many cases as 20 minutes make
python3 tools/shader_fuzz.py --replay 1234567 --corpus ~/shaderpacks --time-limit 20 --memory-limit 2048 --size-limit 16  # a group's case again, as the run prints it
```

- **Run controls.** `--budget` alone generates cases until the budget ends, `--count` alone that many, both until the first is reached; with neither, 200 cases.
- **Corpus.** The hand-written seed pack (`crates/sunrise-render-shaderpack/examples/shader_fuzz/seeds/`), and with `--corpus` every pack (zip or folder) of a local folder. Third-party packs are read, never committed. The run only lists the corpus (names and paths, as `sunrise_shaders::candidates` lists a `shaderpacks` folder). Each of the `--jobs` case processes opens and reads the pack of each case it makes, within `--memory-limit` and `--time-limit`: a pack that exhausts memory, hangs or crashes the loader while it is read is that case's failure (step `sample`), and the run goes on; a pack that doesn't open, a dimension without programs, or a pack the case process can't write to its folder (a file name the run can't write, a file beside a folder of the same name; printed) makes no case: each is printed with why, and counted under `skipped` in the summary and `report.json`. A run in which no case ran fails (exit 1), as one with failures does. A case takes one pack, whole and as it is, one dimension's folder (as the game picks it), one or two of its programs (both stages, or compute shaders only) for the steps to edit, and flat or grid terrain inputs. Unmutated, it loads exactly as the pack does: every file the loader reads is there, and so is what the other programs decide for the case's programs (a shadow pass a reader of the shadow map turns on, terrain drawn in two parts, a fallback, buffer formats). The steps edit the programs' stage files and what they include, as the loader's preprocessor finds it. Terrain inputs follow the pack's `separateAo`, as the game sets them.
- **Steps.** One to six mutations, each named and drawn from its own SplitMix64 seed: `declaration` (mixed declarators, `struct S {…} a, b;`, anonymous structs, interface, uniform and buffer blocks, arrays on the type or the name), `include` (chains past the preprocessor's depth, cycles, diamonds, paths out of the pack), `preprocessor` (deep and unbalanced conditionals, recursive and doubling macros, odd directives), `array_size`, `collide` (names of the game's inputs, the translator's `hz_` names, later keywords such as `sample`, `filter`, `input`), `numeric` (huge, NaN, negative, malformed literals), `truncate`, `encoding` (BOM, CRLF, invalid UTF-8, NUL), `duplicate`, `reorder`, and `properties` (`shaders.properties` values and keys; never `program.*`, which turns programs off without a note by design).
- **Invariants.** Each case loads twice through the game loader in an eval worker: no panic; within `--time-limit` and `--memory-limit`; every stage in the active dimension folder stays within `--size-limit` after preprocessing and image-layout adjustment, including disabled or rejected stages; every loaded module validates in naga; diagnostics must identify real source or property subjects; only a typed refusal for that exact program or compute-stage path (or an exact-subject split-terrain fallback) explains its absence; expected compute stages keep their individual identities; both loads give the same modules, interfaces, settings, stage sizes and notes. A run also isolates pack opening and case generation in its case processes, so a pack that exhausts memory, hangs or crashes while being read is reported as that case's failure.
- **Grouping and shrinking.** A failure's group is its invariant, first failing step (`base` when the unmutated case fails) and detail. Each group's smallest case is shrunk within `--shrink-seconds`: steps are dropped, then files, then line runs are halved to single lines, then files are tried again. Candidate expectations follow that candidate's active folder, loader-enabled programs and compute stages, effective option macros, parsed image settings and source includes. For a refusal, required stage files are kept so a missing file cannot stand in for a rejected program. The pack folder and `case.txt` are written under `groups/`; `report.json` lists generated seeds or fixed smoke IDs (`smoke:N`) and `replay_args` with the seed pack, corpus when used, and the time, memory and size limits. It also records how each case process and eval worker ended. Only `time` depends on timing: a case near the limit can land on either side.
## Reading vanilla

Game jars, decompiled sources and reports live in the gitignored `.local/`, rebuilt from your own copy of the game;
nothing of Mojang's is committed or downloaded by the tools ([README](native-client.md#run-from-a-checkout)):

```sh
python3 tools/lab.py prepare --server-jar ~/Downloads/server.jar   # checks the pinned jars (research-lock.json)
python3 tools/lab.py decompile    # Vineflower: .local/minecraft/26.3/sources/{client,server}/
python3 tools/lab.py status       # coverage reports under .local/minecraft/26.3/reports/
```

`tools/rea_vanilla.py` queries the shipped bytecode through [REA](https://github.com/morluto/rea) (a headless JADX)
for what text search misses: every caller of a method including lambdas and bridges, every overload, or a second
decompiler's view of a method whose Vineflower output looks wrong:

```sh
python3 tools/rea_vanilla.py class net.minecraft.world.level.block.DispenserBlock
python3 tools/rea_vanilla.py method net.minecraft.world.level.block.DispenserBlock dispenseFrom
python3 tools/rea_vanilla.py callers net.minecraft.server.level.ServerLevel tickChunk
python3 tools/rea_vanilla.py --jar server-game classes DedicatedServer
```

REA and JADX are pinned in `research-lock.json` and downloaded into `.local/tools/` on first use; each query takes
about five seconds. Decompiled bodies are a reading aid: the bytecode and the oracle harnesses are the reference.

## Player-facing integration and deterministic fixtures

`python3 tools/lan_e2e.py` runs every LAN check with an integrated server thread,
the same path as normal single player. `python3 tools/test_friends.py --client
target/fast/sunrise-client --relay target/fast/sunrise-relay --baseline` covers
plain LAN, direct invitations, a local relay and ended invitations in that mode.
Run Linux games under `xvfb-run -a` when no display is available. Each
process gets scratch game, launcher, XDG data and config homes; audio
and launcher self-update are disabled.

`lan_integration` and `friends_integration` register these suites with `parity.py`.
`friends_integration` tests Play with Friends, a Sunrise Extra with no vanilla
oracle, and `lan_integration` is the whole LAN suite (~40 minutes on a loaded
runner, and single checks flake under load), so `tools/parity_hosts.json` lists
both under `named_only`: no automatic selection (`--changed`, `--failed`,
`--flake-check`, or the daily) picks them; they run when named or explicitly
selected with local `--all`. LAN writes `results.json`
with the host mode and each result beside its screenshots and logs. A skipped
case is recorded explicitly and does not count as passing coverage.

A harness that fails while reusing oracle results runs once more from scratch, and stops reusing
them if that run passes; it counts as failed either way, and its first failure is its outcome.
`parity.py` prints the fresh run's outcome on its own line and a `RETRIED` line with both, and the
daily keeps both runs' logs in the private runner logs. No rerun turns a failure into a pass: a
harness that fails now and then is a daily red, fixed at its cause.

The game-binary fixture audit keeps these complementary direct rule tests:

- `command_harness.rs`: command feedback, styled spans and result callbacks,
  held player position, explicit ticks and portal completion matching
  `VanillaCommandExecOracle`. LAN `commands`, `feedback`, `styles`, `levels` and
  `portals` cover command input, packet feedback and travel across the boundary.
- `dispense_fixture.rs`: seeded synthetic worlds, block/event traces, item
  use/mining and combat hooks matching `VanillaDispenserOracle`. These isolate
  rule results and RNG order; LAN machines, crafting, clicks, fireball, mining
  and combat exercise real input and server handling separately. The new
  `dispenser_input_host` / `dispenser_input_guest` checks press a button and
  verify authoritative inventory consumption and exactly one drop on both clients.
- `sculk_fixture.rs`: scripted events and exact per-tick sculk/warden traces
  matching `VanillaSculkOracle`; introducing wall-clock network ticks would
  destroy that deterministic oracle contract. `sculk_input_host` and
  `sculk_input_guest` separately exercise real footsteps reaching a sensor;
  failures remain visible rather than changing the oracle trace.
- `net_harness.rs`: already a real network client of a dedicated server; keep
  its handshake, world loading, chat and command packet assertions.

Library probes, `lan_bot`'s protocol hub fixture, generation/save tests and
streaming/mesh tests remain fast deterministic coverage. They do not become
full game launches. Setup and authoritative reads use the owning server;
interactions stay on the client. `server-hold on|off` provides a prediction-test
barrier between server ticks, including player packet handling, while transport
threads and control calls remain responsive. `stall MILLISECONDS` stalls only
the window to test recovery from a hung frame without process signals interrupting
socket reads. Neither mechanism changes normal gameplay.
