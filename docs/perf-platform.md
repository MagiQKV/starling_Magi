# Spec P: one performance platform: the `.hzperf` capture, the `sunrise-perf` dev tool, and the web UI

The design behind #15304. The contract, meaning the `.proto` schema and the fixtures, changes through review like
any other code (no CODEOWNERS).

It supersedes the output side of spec H (HTML report, PR 4b viewer), the `memory-diff` command and `.hzap` file of
spec D, `tools/bench_stats.py` of spec A, and every ad-hoc perf script. Producers stay as their specs define them (H
sampler, C GPU detail, D counters, A scenarios, B scene corpus).

The rule it serves (user, 2026-11-07): few good tools, not many. There is one file format and one dev tool that answers
questions about it. The web UI draws what that tool computes. Nothing new reads perf data any other way.

Audiences, all from day one:

- **AI agents**: `sunrise-perf summary` (1,500 tokens) and `sunrise-perf query`, from the CLI or `sunrise-perf mcp`.
- **Server owners**: `sunrise-report` writes a file; they drag it into the web UI (§7).
- **Developers**: the same CLI, `diff` with statistics, and the web UI's tree, flame graph and compare mode.

Line numbers are on `origin/main` = `1d63e0a5a3` unless a branch is named (`branch:path:line`). Vanilla citations are
in `.local/minecraft/26.3/sources/server/`.

## 1. Inventory: every perf tool today, and what happens to it

### On main

| Tool | What it is | Fate |
|---|---|---|
| `sunrise-report [SECONDS\|stop\|status]` (dedicated console) and `sunrise-server report` | parsing and recording bookkeeping in `crates/sunrise-gameplay/src/dedicated/report.rs`, the `.hzperf` capture opened in `crates/sunrise-gameplay/src/game/interface/dedicated/report.rs` (`start_perf_capture`); console parse `game/dedicated.rs:1651-1687`; recorder fed each tick `dedicated.rs:1343-1356`; max 600 s (`report.rs:23`). Writes `reports/perf-<time>.json` (`"format": 2`, keys `report.rs:370-393`) and a 9-line `.txt` (`report.rs:414-533`) in the server folder. `sunrise-server report` POSTs the console line and polls `reports/` (`crates/sunrise-server/src/cli.rs:289-347`). Nothing in `tools/` or CI reads `perf-*.json`. | **Folds.** The command names stay; the output becomes one `.hzperf` (§3). Ticks go to `health` and `span_blocks`; `spans`, `worst_ticks` and `chunk_workers` go to `spans` and `workers`; `mob_costs` and `levels` go to `world`; `network` goes to `net`; `machine`, `config` and `process` go to `Start`; `overhead` goes to `Stop.overhead`. The `.txt` is gone: `sunrise-server report` prints a few lines from the capture (`sunrise_perf_format::server_brief`: TPS, MSPT, CPU, memory, players, heaviest tick phases) and the file's path, and `sunrise-perf summary` is the full text form. |
| `tick_profile.rs` | Mob cost by type, 1 tick in `SAMPLE_EVERY = 4` (`crates/sunrise-gameplay/src/tick_profile.rs:18`); span users bitmask `SPANS_SPIKES/REPORT/MOD` (`:40-56`). | **Stays as a producer** of `world.entity_costs`. Its span-user switch gains `SPANS_CAPTURE`. |
| `SUNRISE_SPIKES=MS` slow-frame / slow-tick lines | `crates/sunrise-client-render/src/spans.rs`; frame line `game.rs:20055-20058`, tick line `game/levels.rs:631-640`; dedicated default 250 ms (`dedicated.rs:673-676`). Parsed by `tools/pacing_bench.py:103` and by the ad-hoc scripts. | **Leaves the log entirely.** Slow ticks and frames go into the in-memory slow ring, which every capture carries (`slow`, §3). The env var stays as the ring's threshold. Vanilla's "Can't keep up!" warning is untouched (`dedicated.rs:316`, rate limit `:678`; vanilla `MinecraftServer.java:723`). |
| `SUNRISE_TRACE=FILE`, `sunrise-ctl trace`, console `sunrise-trace` | Chrome-trace JSON writer `spans.rs:303-454`, streamed with a 256 KiB buffer, global mutex per span while on; ctl row `commands.rs:587` (`mcp: false`); console max 300 s (`report.rs:563`). | **Folds.** The span timeline becomes `timeline` chunks of a capture, and Perfetto JSON becomes `sunrise-perf export --perfetto`. The three entry points stay as aliases that start a timeline-only capture. |
| `SUNRISE_STARTUP_TRACE=FILE` | JSON-lines startup steps, marks and counters (`spans.rs:456-641`); read by `tools/startup_trace.py`. | **Stays for now.** It runs before the game home and reports folder exist, and it streams line by line so a startup crash keeps what ran. It could fold in once `SUNRISE_PROFILE` covers startup (later). |
| `gpu-passes [on\|off]`, F3 pass timings, `SUNRISE_SHADER_PACK_TIMING` | `PassTiming` in `gfx/pack_timing.rs` (64 passes, 15-frame medians, `:16-20`, `:273-283`); ctl `game/control.rs:454-462`, row `commands.rs:586`; F3 `game/debug_lines.rs:160-176`; log line `pack_timing.rs:264-267`; bench metrics `benchmark.rs:119-150`. | **The producer folds into `gpu`.** `gpu-passes` stays as the live switch (`benchmark.rs` sends it in-process), and F3 stays as a live overlay. The `SUNRISE_SHADER_PACK_TIMING` log line is retired: `profile client start --gpu` records the same data. |
| `crates/sunrise-bench` (benchmark report v1) and `--benchmark SCENARIO` | `FORMAT = "sunrise-benchmark-report"`, `VERSION = 1` (`crates/sunrise-bench/src/lib.rs:18-19`); `Report` `:222-243`; telemetry upload via `for_upload` `:295-303`; written to `<game_dir>/benchmarks/`. Also written by the launcher (`https://github.com/sunrise-org/sunrise-launcher/blob/main/src/perf.rs`) and re-implemented by `tools/perf_bench.py:137-138`. | **Stays as the share and upload format** (telemetry contract, 128 KiB cap, launcher). A capture's `bench` field embeds reports verbatim. `sunrise-perf` also reads a bare `benchmarks/*.json`, so `diff` compares benchmark reports too. |
| `tools/server_bench.py` | Load driver: MSPT from `/tick query`, RSS/CPU, chunks/s, bot counts; report kind `sunrise-server-benchmark` (`:595-609`). Compares Sunrise with vanilla and other servers, which cannot write `.hzperf`. | **Stays as the driver.** For Sunrise it runs `sunrise-report` for the measure window by default and adds its run record with `sunrise-perf attach`. Use `--no-profile` to skip it or `--profile=ARGS` to configure it. This replaces `perf/streaming-caps`' `--sunrise-report` and `perf/sampler`'s `--console-at`. |
| `tools/perf_bench.py`, `graphics_bench.py`, `pacing_bench.py`, `entity_occlusion_bench.py`, `bench.py` | Client and server drivers with their own JSON. | **Stay as drivers**, out of scope. `pacing_bench.py` stops parsing `slow frame` log lines and runs `sunrise-perf query ticks --worst` on its capture (it needs each frame's span list). |
| `sunrise-telemetry` (opt-in) | `Perf` payload ≤ 4 KiB, 12 a day (`payload.rs:9-50`, `:212-237`); consent switches off by default (`consent.rs:1-40`); scrubber `scrub.rs:1-10`. | **Stays separate.** Consent, size caps and the upload path are a different contract. Telemetry never queues or uploads a `.hzperf`. |
| `alloc-census` | Compile feature; tagged mimalloc wrapper (`crates/sunrise-threads/src/heap_census.rs:182`); output as `heap_by_tag_mb` in `sunrise-ctl memory`. | **Producer.** Its snapshot goes into the capture's `memory` rows. |
| `sunrise-ctl memory`, `status`, `stats`, `bench`, `fly … raw` | Live control replies (`control.rs:529-689`, `commands.rs:344-597`). | **Stay** as live state for agents and the benchmark driver. Captures reuse their producers; `FrameStats` feeds `health`. |
| Dedicated `server-status`, supervisor metrics, Prometheus | `game/dedicated/status.rs:132-173`; supervisor 1 Hz samples `crates/sunrise-server/src/supervisor.rs:619-680`; `/api/v1/metrics/prometheus` (`api.rs:51-65`). | **Stay** for live external monitoring. `health` uses the same field names (`tps`, `mspt`, `rss`, `cpu`). Exporting counters there is a later PR (§3.6). |
| `/debug start\|stop`, `/jfr`, `/perf` | Vanilla commands (`game/commands/extra.rs:1006-1163`); `/perf` is listed but has no executor. | **Stay.** They are vanilla parity, not this platform; `/perf` is a separate parity item. Remote profiling borrows its permission level (§4.2). |
| F3+2/F3+3 charts, performance overlay | `debug_chart.rs`; crate `sunrise-perf-overlay`. | **Stay** (live UI). |
| `render-capture` / `scene_replay` | Input fixture: mesh state + camera, hundreds of MB to 1.45 GB, built from Mojang assets (spec B). | **Stays separate.** A scene capture is a renderer input, not a measurement. `scene_replay --json` results can be stored as a `bench` entry referencing the scene by `corpus_id`. |
| `SUNRISE_OCCLUSION_PROFILE` | Subsystem log lines every few seconds (`crates/sunrise-client-gameplay/src/occlusion_culling/mod.rs`). | **Fold when next touched**, as counters (§3.6). Nothing reads them yet. |
| `examples/*_bench.rs`, `*_profile.rs` | Microbenchmarks. | **Stay**, out of scope. |

### On local branches (not on main)

| Branch | What it adds | Fate |
|---|---|---|
| `perf/sampler-core` ⊂ `-stackcopy` ⊂ `-report` ⊂ `perf/sampler` ⊂ `perf/sampler-viewer` (= `perf/sampler-tree`, same tree `d5dc833c75`); `perf/sampler-context` is an outdated sibling | SIGPROF/SIGRTMIN per-thread timers, rings, `.eh_frame` stack copies (`perf/sampler-viewer:crates/sunrise-threads/src/sampler/linux.rs:39-77`, `sampler.rs:421-485`); context stores `sunrise_threads::work` (`work.rs:117-180`); bounded trie aggregation (`profile/agg.rs:8-37`); in-process symbolization; writer emitting `profile-*.html` + `.pb.gz` + `.folded` (`profile/write.rs:29-105`), with `viewer.js` inlined into every HTML (`profile/viewer.rs:10`, `:209-212`); `sunrise-report --profile`, `sunrise-ctl profile`, F3+O, `SUNRISE_PROFILE=DIR` (`crates/sunrise-client/src/profiling.rs:104-308`). | **The producer lands; the outputs fold.** Sampler, stack copies, context stores, aggregation, symbolization and the commands land as spec H plans them. `html.rs`, `viewer.rs`, `viewer.js` and the folded writer do not land: the `samples` field replaces them, the web UI (§7) replaces the HTML, and `sunrise-perf export` (§6.4) replaces the pprof and folded writers. **`perf/sampler-viewer` is not opened as is.** Its tree logic informs the web UI. |
| `perf/alloc-count` | Per-thread alloc counters (`crates/sunrise-threads/src/alloc_count.rs:35-171`) in `stats`/`bench` replies; `docs/memory.md`. | **The producer lands.** The counters become `health` fields (`allocs_per_s`, `alloc_mib_per_s`). `docs/memory.md` gains a capture section. Its conflict with `perf/sampler`'s 5-line `docs/memory.md` is resolved by keeping alloc-count's version. |
| `perf/bench-ab-statistics-impl` (A PR 1) | Hodges–Lehmann + exact Wilcoxon signed-rank CI (`crates/sunrise-bench/src/compare.rs:54-109`), verdicts, `Report.ab`; Python twin `tools/bench_stats.py`. | **Lands without `tools/bench_stats.py`.** The paired statistic stays in `sunrise-bench`: the game computes `Report.ab` and the launcher shows it, so it must ship, and `sunrise-perf` is not shipped. `sunrise-perf` reads `Report.ab`; it does not recompute it (§6.6). The Python vectors become Rust tests in `sunrise-bench`. |
| `perf/bench-travel` (= `perf/bench-ab`) | `--benchmark travel`, `--benchmark-set` (`perf/bench-travel:crates/sunrise-client/src/benchmark.rs:58-140`, `:476-518`). | **Lands as is.** It is a scenario, so a producer. `--benchmark …` records the run as a capture by default. |
| `perf/capture-format-v1`, `-packed`, `-journal` (= `perf/scene-corpus`) | Scene capture v1 (directory, `format`/`version` with `MAX_MAJOR`, `perf/capture-journal:crates/sunrise-client-render/src/gfx/capture.rs:765-779`), journal `HZJ1`. | **Stays separate** (input fixture). |
| `perf/gpu-pass-detail`, `-counters`, `-detail-output` (C PRs 1-3) | Dispatch parts, pipeline statistics, `gpu_pass_parts`/`gpu_counters` in stats JSON (`perf/gpu-pass-detail-output:crates/sunrise-client-render/src/gfx/pack_timing.rs:852`), F3 lines, `SUNRISE_GPU_PASS_DETAIL`. | **The producer lands.** Captures record the same data into `gpu`. `SUNRISE_GPU_PASS_DETAIL` becomes an alias of `profile client start --gpu=detail`. |
| `perf/streaming-caps` `212d478830` (S3-0) | Streaming `updates` and caps in `perf-*.json` (`perf/streaming-caps:crates/sunrise-client/src/game/dedicated/report.rs:216-225`), `server_bench.py --sunrise-report` (`:412-422`, `:477-478`). | **Absorbed.** `job_stats::take_updates()` (`streaming.rs:39-66`) feeds counters (`streaming.updates`, `streaming.cap{kind=decoration\|generation\|light}`). The bots-stderr fix lands alone; `--sunrise-report` becomes `--profile`. |
| `perf/hitch-fixes` | `culprit_with_wait`, `off-CPU` in the slow-frame line (`perf/hitch-fixes:crates/sunrise-client-render/src/spans.rs:228-269`). | **Lands into the slow ring, not the log.** `slow` keeps `cpu_ms` per slow frame, so "waited" is a query (`spans --slow` reports `waited_ms`). |
| `perf/tick-proof-tools` | Tick digest (`SUNRISE_TICK_DIGEST`). | **Stays separate:** it is a determinism proof, not a timing tool. |

### Ad-hoc scripts from the perf work → `sunrise-perf query`

These scripts are the requirements for §6. A query answers each of them, so none is needed again.

| Script | What it computed | Replacement |
|---|---|---|
| `slowticks.py` | Per span over slow-tick log lines: wall, cpu, waited ms per tick | `query spans --slow` |
| `spikes.py` | Per span over slow frames: total, frame count, worst | `query spans --slow --side client --thread render` |
| `inclusive.py` | Inclusive % per function from folded stacks, filtered by substring | `query hot --by total --match sunrise` |
| `s1_breakdown.py` | Inclusive share and ms/tick for ~40 regex-named frames | `query frames '/tick_lan$/' '/Hub>::tick_level$/' …` |
| `s1_children.py` | Children of the innermost `FUNC` frame, merged, as % and ms/tick | `query callees f:… --depth 1` |
| `s1_table.py`, `s3_table.py` | Same key frames across several runs, one column each | `query frames NAMES A.hzperf B.hzperf C.hzperf` (one column per capture) |
| `s1a_spans.py` | Mean span ms/tick over the last N seconds, plus MSPT | `query spans --from -60` |
| `s1b_table.py`, `s3a_table.py` | Runs table: MSPT, bots, chunks/s, worker cores, streaming caps, span ms | `query spans`/`series`/`world`/`bench` over several captures |
| `s3_counters.py` | Rates from ad-hoc `s3:` counter log lines | counters (§3.6) + `query series streaming.updates` |
| `s3_windows.py` | Slow-tick spans per 30 s window, with bot count | `query series span:tick_lan span:streaming h:players --every 30` |
| `h5_top.py` | Scraped tables out of the generated HTML | Obsolete: there is no HTML; `query hot` |
| `h5_perf_top.py` | Top self symbols from `perf script` | `query hot --by self` (the sampler matched `perf` on 8 of the top 10) |
| `*_profile.sh`, `*_fold.sh` | `perf record` + `inferno-collapse-perf` | `sunrise-report 60` / `sunrise-ctl profile start`; `sunrise-perf export --folded` if a folded file is still wanted |

## 2. Architecture

Two crates. The game links only the small one; everything that reads a capture lives in the other, whose program ships
beside the game as its own executable.

```
 producers                                                    shipped: sunrise-perf-format
 sunrise-threads: sampler, work contexts, aggregation, symbols ─┐  ┌─ generated types (Capture, …)
 sunrise-client-render: spans, FrameStats, PassTiming, streaming─┼─►│  gzip writer + writer thread
 game: tick_profile, lan hub bytes, levels, memory              ─┘  └─ health recorder, counter registry
                                                                         │
                                                       reports/profile-*.hzperf
                                                                         │
                                 never linked into the game: sunrise-perf (lib + bin)
                                         reader · follow reader · query · stats · summary · ids · diff · export
                                              │                    │                     │
                                       CLI subcommands      sunrise-perf mcp     wasm32 build ──► web UI
                                                                                                 (sunrise-site)
```

### 2.1 `crates/sunrise-perf-format` (shipped)

It holds exactly three things:

- **The generated types.** It holds the `.proto` files under `proto/sunrise/perf/v1/` and a `build.rs` that compiles
  them with `protox` (a pure-Rust `.proto` compiler, so neither volunteers nor CI install `protoc`). `prost-build`'s
  `compile_fds` turns the descriptor set into Rust types. The runtime dependency is `prost`.
- **The gzip writer.** It sits on `flate2` (pure-Rust backends only: `miniz_oxide` in standalone and wasm builds; in
  the game, Cargo's feature unification turns on the workspace's `zlib-rs`, also pure Rust). It runs on its own writer
  thread, which drains a bounded channel; a full channel makes the producer drop the message and count it, never
  block, except `Stop`, which waits (§3.4).
- **The in-memory health recorder and the counter registry** (§3.6), as pure data structures fed by the game.

One recorded exception: `files` (capture file names, retention, the saved line, `is_complete`) lives here because
`sunrise-server` and the game both need it and the server cannot depend on `sunrise-client` (§11, J).

Nothing else goes in: no reader, no query, no statistics, no JSON, no serde. It builds for `wasm32-unknown-unknown`, so
`sunrise-perf` and the web UI share its types. No size budget is set for now. If the crate grows, compile features
can gate parts of it later.

New dependencies: `prost` (runtime), `protox` and `prost-build` (build only). None of them is in `Cargo.lock` on
`1d63e0a5a3`.

### 2.2 `crates/sunrise-perf` (the reader)

It is a workspace member with `publish = false`, a dev tool built from source (`cargo build --release -p sunrise-perf`):
the release folders don't carry it (#2442), and no shipped program links its library. It is one library and one binary, `sunrise-perf`.
Modules: `read` (whole-file reader), `follow` (incremental reader), `ids` (§5.2), `query` (§6),
`stats` (§6.6), `summary` (§5), `export` (pprof, folded, Perfetto), `attach`, `cli`, `mcp` (§8), `wasm` (C-ABI exports
for the web UI, behind feature `wasm`).

Dependencies: `sunrise-perf-format`, `prost`, `flate2`, `serde_json` (query replies are JSON for agents; this is
not an export of the capture). It depends on no other internal crate. The library builds for `wasm32-unknown-unknown`,
so it uses no `libc`, no threads, no clock and no file system outside `cli` and `mcp`.

Benchmark reports are read through a small mirror struct of the fields `sunrise-perf` queries, rather than by
depending on `sunrise-bench`. That crate pulls in `sunrise-telemetry` (hardware probes, `getrandom`), which is not
known to build for wasm32. A dev-dependency test checks that a report written by `sunrise-bench` parses.

### 2.3 Dependency direction

| Crate | Depends on | Notes |
|---|---|---|
| `sunrise-perf-format` | `prost`, `flate2` (pure-Rust backends); build: `protox`, `prost-build` | no internal crates |
| `sunrise-client-render` | `sunrise-perf-format` | converts `sunrise_threads` aggregates, spans and `PassTiming` into messages (`perf_capture.rs`) |
| `sunrise-client-lib`, `sunrise-client` (game, dedicated server) | `sunrise-perf-format` | triggers, the writer, the remote channel (§4.2) |
| `sunrise-threads` | nothing new | stays free of internal dependencies; it keeps producing its in-memory `Profile` |
| `sunrise-perf` | `sunrise-perf-format` | never a dependency of another shipped program; a dev tool, built from source (`cargo build --release -p sunrise-perf`), not in the release folders (#2442) |
| web UI (`sunrise-org/sunny`) | `sunrise_perf.wasm`, a build artifact of this repo | draws only |

The conversion from `sunrise_threads::Profile` to the `samples` message lives in sunrise-client-render. It replaces
`profile/viewer.rs`, which today builds the same columnar data inside sunrise-threads
(`perf/sampler-viewer:crates/sunrise-threads/src/profile/viewer.rs:77-206`).

`sunrise-ctl` and `sunrise-server` gain no reading code. They trigger captures, and the game prints the written path
and the web UI's address.

## 3. The capture: `.hzperf`

Client frame totals count only redraw intervals that start after capture setup. The opening partial frame is outside the frame count, timing totals, and worst-frame list.

The CPU columns preserve measurement availability. Ignore the paired CPU value when `cpu_unmeasured` is
true on a `SpanCost`, `SpanTotal`, `SlowEvent` or `WorstUnit`, when `SpanSummary.cpu_total_unmeasured`
is true for the total, or when a zero-based row index occurs in `SpanBlock.cpu_unmeasured_rows`.
A sum is unmeasured when any of its contributions lacked a CPU measurement. The paired legacy CPU
field or array element is zero in that case. A measured value is encoded unchanged. Missing flags
and an empty row list retain the legacy interpretation, including numeric zero. Readers must leave
both CPU and waited unavailable on a flagged row. Compute waited as `max(wall - CPU, 0)` only when
CPU is available. The summary calls this “not measured” and JSON queries use null. Older readers
ignore the flags and see zero CPU, which can make their waited column equal the wall time. Span diff
compares wall time. Trace export uses wall durations, and stack exports use the selected sampler's
weights. These paths do not report span CPU or waited values.

### 3.1 Encoding

A `.hzperf` file is one gzip stream (RFC 1952, a single member) whose inflated bytes are one protobuf `Capture`
message. Sections are fields of `Capture`. There are no frames, no index and no per-section codecs. The format offers no
partial reads and no crash recovery: a reader inflates the whole stream. Readers are our own tools (`sunrise-perf` and
the web UI's wasm), never raw `protoc --decode`.

Why protobuf (decision Q2): the schema is the contract, decoding is fast and uses little memory, and the timeline
scales. As a measured point of comparison, the 2-minute server profile's columnar JSON is 547 KB raw and 120 KB
deflated. pprof stays an export.

### 3.2 Live-follow rules (part of the contract)

These rules let a reader watch a capture grow while it is being written.

1. **Whole fields only.** The writer appends whole top-level fields of `Capture` (tag, length, message) and nothing
   else. After each one it does a deflate sync flush (`FlushCompress::Sync` through `flate2`), so the bytes on disk always
   inflate to a whole number of top-level fields.
2. **Live data is repeated and appended.** Anything meant to be visible live (health samples, counters, the slow
   ring, span blocks, timeline chunks, marks, warnings, memory snapshots) is a `repeated` field. Each new value is one
   more element, appended. This relies on protobuf's rules that concatenated messages merge and that repeated fields
   append.
3. **End-only data is written last.** This covers the call-tree aggregate (`samples`), span totals and worst ticks,
   `gpu`, `net`, `workers` and `bench`. `Stop` is each side's last field.
4. **Every top-level field except `format` is repeated, and every message except the capture-wide `Attachment` carries its `side`.** Two sides' streams
   can then be concatenated without a singular field of one overwriting the other's (§4.2).
5. **The follow reader** (`sunrise_perf::follow`) inflates incrementally, buffers, and yields each top-level field once
   its last byte has arrived. A side is complete when its `Stop` has arrived. A file whose sides lack a `Stop` is a
   capture still being written, or one cut short by a crash. The whole-file reader refuses such a file with
   `this capture has no end for its server side: it is still being written or the game stopped` and never tries to
   salvage it.

The file is written under its final name, so `sunrise-perf follow` can open it while it grows. Retention (§3.7)
counts only finished files.

### 3.3 Schema and versioning

- **The contract** is `crates/sunrise-perf-format/proto/sunrise/perf/v1/*.proto`. A change to it, or to the fixtures,
  needs the contract owner's review.
- **Field rules are protobuf's.** Never reuse a field number. Removed fields are listed under `reserved`, both
  numbers and names. A new field is a new number; old readers skip it. A field never changes type or meaning. A change
  that would need that is a new field.
- **`Capture.format`** is `1`. It changes only if the live-follow rules themselves change. A reader refuses a larger
  value with `this capture is format N; this sunrise-perf reads up to M: update it`.
- **Frozen fixture:** `crates/sunrise-perf-format/tests/fixtures/v1.hzperf`, a few KB, written once by hand-built
  messages and never regenerated. It must always decode, with the values the test lists. Every later schema version
  adds its own frozen fixture beside it.
- **Unknown fields:** `prost` drops unknown fields when it decodes. So the tools that rewrite a capture (`attach`, the
  remote merge in §4.2) work on the wire bytes, never decode and re-encode, and keep fields they do not know.
- **Canonical JSON compatibility.** There is no JSON export for now, but no construct may break protobuf's canonical
  JSON mapping, so one can be added later. Concretely:
  - proto3 only, and no groups;
  - field names in `lower_snake_case`, with no two fields mapping to the same JSON name;
  - every enum has a `*_UNSPECIFIED = 0` value;
  - map keys are strings or integers only;
  - no `google.protobuf.Any`;
  - times are integer milliseconds or seconds as `double`, never a home-made string format.

  A test over the compiled descriptor set enforces this list.

### 3.4 Writing

- One writer thread per process, named `sunrise-perf-writer`, owns the file and the deflate state. Producers send
  finished messages through a bounded channel (4,096 messages). A full channel drops the message and increments
  `Stop.overhead.dropped_messages`. A tick or frame never waits on the writer.
- Strings in live data are interned: the first use of a string by a side appends a `StringEntry` (`side`, `id`, `text`),
  and messages refer to `id`. The end-only `samples` uses the same table.
- `t` is seconds since that side's `Start.started_unix_ms`. Ticks are the server's tick counter; frames are the client's
  frame counter. Units are in field names (`_ms`, `_mb`, `_bytes`, `_per_s`).

### 3.5 The `Capture` message

Sketch: the top-level field numbers are meant to be final; nested messages that a comment only describes (`Build`,
`Machine`, `Options`, `Functions`, `Overhead`, the enums `Kind`, `Trigger`, `WarningCode`, `StopReason`…) are spelled
out in `capture.proto`. Comments mark each
top-level field: **start** means written once per side when the capture starts, **live** means appended during the
capture, **end** means written once per side at stop, before `Stop`.

```proto
syntax = "proto3";
package sunrise.perf.v1;

message Capture {
  uint32 format = 1;                       // start: 1; the only singular field
  repeated Start start = 2;                // start: one per side, the side's first field
  repeated StringEntry strings = 3;        // live: interned strings, appended on first use
  repeated HealthWindow history = 4;       // start: the in-memory tiers from before the capture
  repeated SlowEvent slow_history = 5;     // start: the slow ring from before the capture
  repeated WorldSnapshot world = 6;        // start and end: label "start" / "stop"
  repeated Mark marks = 7;                 // live
  repeated Warning warnings = 8;           // live
  repeated HealthSample health = 9;        // live: one per second per side
  repeated CounterDef counter_defs = 10;   // live: appended when a counter first reports
  repeated CounterSample counters = 11;    // live: one per second per side
  repeated SlowEvent slow = 12;            // live
  repeated SpanBlock span_blocks = 13;     // live: one per block per thread
  repeated MemorySnapshot memory = 14;     // live: start and periodic; dedicated server also at stop
  repeated TimelineChunk timeline = 15;    // live: one per second per thread while the timeline is on
  repeated SpanSummary spans = 16;         // end
  repeated Workers workers = 17;           // end
  repeated SampleProfile samples = 18;     // end: the call-tree aggregate
  repeated GpuPasses gpu = 19;             // end: clients only
  repeated NetTraffic net = 20;            // end: servers, and a client's own bytes
  repeated BenchResult bench = 21;         // end
  repeated Attachment attachments = 22;    // end: added by drivers through sunrise-perf attach
  repeated Stop stop = 23;                 // end: the side's last field
  repeated GpuFrames gpu_frames = 24;      // live: clients only, the timed frames, a block about every second
}

enum Side { SIDE_UNSPECIFIED = 0; SIDE_CLIENT = 1; SIDE_SERVER = 2; }
enum Unit { UNIT_UNSPECIFIED = 0; UNIT_TICK = 1; UNIT_FRAME = 2; }

message StringEntry { Side side = 1; uint32 id = 2; string text = 3; }

message Start {
  Side side = 1;
  Kind kind = 2;                           // DEDICATED, INTEGRATED (single-player server thread), CLIENT
  Trigger trigger = 3;                     // CONSOLE, CTL, KEY (F3+O, old captures), ENV, BENCHMARK, REMOTE, COMMAND
  int64 started_unix_ms = 4;
  double uptime_s = 5;
  Build build = 6;                         // version, commit, profile, target, features, symbols (DWARF/SYMTAB/NONE)
  Machine machine = 7;                     // os, os_version, arch, cpu, cpu_threads, cpu_cores, ram_mb, cgroup limits, gpu
  Options options = 8;                     // hz, threads, ticks_over_ms, wall, timeline, gpu mode, samples on/off
  Settings settings = 9;                   // typed allowlist: view/simulation distance, max players, compression threshold
  GameRules game_rules = 10;               // typed allowlist
  SunriseOptions sunrise_options = 11;     // typed allowlist of Sunrise switches, boolean or numeric
  repeated Mod mods = 12;                  // id, version, kind, crate
  bool same_process = 13;                  // the integrated server shares the client's OS process
  uint32 players = 14;
  uint64 world_fs_used_mb = 15;
  uint64 world_fs_total_mb = 16;
  ClientSettings client_settings = 17;     // clients: render distance chosen and loaded, simulation distance, far terrain distance and on/off, graphics preset
}

message HealthSample {
  Side side = 1;
  double t = 2;
  optional float tps = 3;                  // servers
  optional float mspt_avg = 4;
  optional float mspt_p50 = 5;
  optional float mspt_p95 = 6;
  optional float mspt_max = 7;
  optional float fps = 8;                  // clients
  optional float frame_ms_p50 = 9;
  optional float frame_ms_p95 = 10;
  optional float frame_ms_p99 = 11;
  optional float frame_ms_max = 12;
  optional float frame_cpu_ms_p50 = 13;
  optional float frame_gpu_ms_p50 = 14;
  float cpu_process_cores = 15;
  float cpu_system_cores = 16;
  float rss_mb = 17;
  float physical_used_mb = 18;
  float swap_used_mb = 19;
  optional float allocator_commit_mb = 20;
  optional float allocs_per_s = 21;        // alloc-count builds
  optional float alloc_mib_per_s = 22;
  uint32 players = 23;
  uint32 chunks = 24;
  uint32 entities = 25;
}

message HealthWindow { Side side = 1; float step_s = 2; double t0 = 3; repeated HealthSample samples = 4; }

message CounterDef { Side side = 1; uint32 id = 2; uint32 name = 3; repeated Label labels = 4; uint32 unit = 5; }
message Label { uint32 key = 1; uint32 value = 2; }        // string ids
message CounterSample { Side side = 1; double t = 2; repeated uint32 ids = 3; repeated double values = 4; }

message SlowEvent {
  Side side = 1; double t = 2; Unit unit = 3; uint64 counter = 4; float wall_ms = 5; float cpu_ms = 6;
  repeated SpanCost top = 7;               // the 8 largest spans
  bool cpu_unmeasured = 8;
}
message SpanCost { uint32 name = 1; float wall_ms = 2; float cpu_ms = 3; uint32 depth = 4; bool cpu_unmeasured = 5; }

message SpanBlock {                        // per thread, per block of block_s (default 5 s)
  Side side = 1; uint32 thread = 2; uint32 block = 3; double t0 = 4; float block_s = 5; uint32 units = 6;
  repeated uint32 span = 7; repeated uint32 parent = 8;
  repeated float wall_ms = 9; repeated float cpu_ms = 10; repeated uint32 seen = 11;
  repeated uint32 cpu_unmeasured_rows = 12;
}

message TimelineChunk {                    // columnar events of one thread over about one second
  Side side = 1; uint32 thread = 2;
  repeated uint32 name = 3; repeated uint64 start_us = 4; repeated uint32 dur_us = 5; repeated uint32 depth = 6;
}

message MemorySnapshot { Side side = 1; double t = 2; uint32 label = 3; repeated uint32 path = 4; repeated double value_mb = 5; }
message Mark { Side side = 1; double t = 2; string name = 3; }
message Warning { Side side = 1; double t = 2; WarningCode code = 3; repeated double args = 4; }

message SpanSummary {
  Side side = 1; uint32 thread = 2; Unit unit = 3; uint64 count = 4;
  repeated SpanTotal spans = 5;            // name, parent, depth, wall_ms, cpu_ms, seen, cpu_unmeasured = 7
  Histogram histogram = 6;                 // edges_ms, counts
  repeated WorstUnit worst = 7;            // the 16 worst units with full span trees and cpu_unmeasured = 6
  double wall_ms_total = 8; double cpu_ms_total = 9; TimingSummary timing = 10;
  bool cpu_total_unmeasured = 11;
}

message Workers { Side side = 1; repeated WorkerKind kinds = 2; }  // kind, jobs, cpu_cores, ms_per_job

message SampleProfile {
  Side side = 1;
  repeated SampleKind kinds = 2;           // cpu (ms), wall (ms), alloc and live (bytes), with period
  repeated SampledThread threads = 3;      // name, units, slow_units, unit
  float block_s = 4;
  repeated BlockUnits block_units = 5;     // ticks or frames per block, per thread
  Functions functions = 6;                 // columnar, deduplicated: name, file, line, crate, addr
  Nodes nodes = 7;                         // columnar: parent, function, thread_root
  Contexts contexts = 8;                   // columnar: span, entity, block, dim (string ids), chunk_x, chunk_z (sint32)
  Weights weights = 9;                     // columnar: node, thread, kind, state, slow, context, block, count
}

message GpuPasses { Side side = 1; GpuDevice device = 2; repeated GpuPass passes = 3; repeated GpuCounter counters = 4; GpuSource source = 5; }
message GpuFrames { Side side = 1; repeated GpuFrame frames = 2; repeated float cpu_frame_ms = 3; }
message GpuFrame { GpuSource source = 1; double t = 2; optional float total_ms = 3; repeated GpuPass passes = 4; }
message NetTraffic { Side side = 1; float block_s = 2; repeated PlayerTraffic players = 3; }
message WorldSnapshot { Side side = 1; double t = 2; uint32 label = 3; repeated DimensionCounts dims = 4; repeated EntityCost entity_costs = 5; }
message BenchResult { Side side = 1; string format = 2; string report_json = 3; string corpus_id = 4; }
message Attachment { string name = 1; string media_type = 2; string body = 3; }

message Stop {
  Side side = 1; double t = 2; StopReason reason = 3;  // NORMAL, WINDOW_CAP, DISCONNECTED, SHUTDOWN
  Overhead overhead = 4;                   // fields listed below the sketch
}
```

Notes on fields:

- `Start.mods` includes loaded content and native mods. Native membership comes from the validated
  compiled inventory. Unknown code provenance remains unspecified. A crate name is recorded only
  when canonical metadata supplies one.
- `Stop.overhead`: `spans_ms_per_tick`, `spans_share`, `sampler_share_of_thread`, `writer_core_share`,
  `dropped_samples`, `dropped_messages`, `timeline_stopped_t`, `heap_samples`, `heap_sample_ns`,
  `memory_snapshot_ns`. The latter sums elapsed work across the completed sampling stages on
  the window, server and worker threads, including work on a discarded sample; it excludes time
  waiting for a request or reply.
- `Start.settings`, `game_rules` and `sunrise_options` are typed allowlists, never a dump of a file or of the
  environment (§4).
- `Start.build.symbols` tells the summary why inlined frames merged.
- Clients fill the `frame_*` fields and `fps`; servers fill `tps` and `mspt_*`. `cpu_*_cores` are in cores, not
  percent. There are no GC counts, because there is no GC: `allocs_per_s` and `allocator_commit_mb` take their place in
  the health bar.
- `SampleProfile.weights.state` is 0 for a CPU sample, 1 for wall running, 2 for wall waiting (as
  `perf/sampler-viewer:…/profile/agg.rs:17-37`).
- `SampleProfile` as built: `nodes` has no row for the thread or the wall-state frames, because `weights.thread` and
  `weights.state` carry them; a root node has `thread_root = 1 + thread index`. An inlined call is a chain of nodes, and
  `weights.node` is the innermost. `slow_over_ms` is the duration from which a tick counts as slow; read it there, because
  `Start.options.ticks_over_ms` is left unset. Nodes are unique per (parent, function): addresses of one function under one
  caller share a node. Time blocks are `block_s` long (1 s, at most 1800 of them: 30 minutes); the last block takes whatever follows it. A time range in a query selects every block it overlaps and the reply's `selection.from`/`to` say the blocks it used.
- Sample queries as built (they read `samples`; `meta`'s `Sections.samples` counts it):
  - Functions are merged by normalized name (`sunrise_perf::names`), so every monomorphization and address of one function is one row; ids are `f:` over that name, `p:` over the thread and the normalized frames.
  - Weights are `count × kind.period`; "per tick" divides by the thread's units in the selection (`block_units` over the window's blocks; slow units are scaled by the window's share, with a warning).
  - A function's inclusive time counts a recursion once (the outermost call). Percentages are shares of the selection's weight.
  - `callers` and `callees` rows are merged over occurrences and carry `f:` ids; `tree` rows carry `p:` ids where one call path explains them, else `f:`. `--depth` counts levels of children (`tree`) or of rows (`callers`, `callees`).
  - A chunk of (0, 0) in `contexts` means none was set. `split --by state` divides the selected kind, so use `--select wall` to see running against waiting. `group --by thread` ignores `--thread`.
  - `--where chunk=` takes `dimension/x,z` (a comma inside a chunk value continues it).
- `functions` is deduplicated, unlike the viewer blob's per-node names. This is what makes function ids (§5.2) and
  bottom-up views cheap.
- `addr` is the module-relative address, kept so that a later split-debug-file design can symbolize offline (the
  H 4b note). With `symbols = NONE`, names are `crate+0xOFF`.
- `block` is the time block. It multiplies keys by at most the blocks the session spans (one a second, up to 1800), and aggregation stays bounded by `MAX_KEYS = 1<<18`
  (`agg.rs:8-10`). When the table is full, further samples are dropped and counted in `dropped_samples`.
- `SpanBlock` replaces `perf-*.json`'s per-tick spans for statistics (§6.6). `SpanSummary.worst` keeps 16 ticks with
  full trees; today there are 10 ticks with 8 spans each (`report.rs:25`, `:159-171`).
- `NetTraffic.players` identifies players by join-order index (`p1`, `p2`, …): bytes and packets in and out per block,
  plus `joined_t` and `left_t`. Today's totals are at `report.rs:217-252`. A `by_packet` field comes later, because the
  hub does not count packets by type yet.
- `WorldSnapshot` holds chunks, block entities and entities by type per dimension (today `report.rs:297-341`).
  `entity_costs` holds timed ms/tick per type and dimension, from `tick_profile.rs` (today `mob_costs`,
  `report.rs:177-194`).
- `GpuPasses` holds `PassTiming` medians, C's dispatch parts and counters, `parts_mode` and `fragment_unit` (as
  `perf/gpu-pass-detail-output:…/pack_timing.rs:852`), plus adapter, backend and driver. The per-frame GPU time is the
  `frame_gpu_ms_p50` health field.
  - **As built:** one `GpuPasses` per timer (`source`: Sunrise's own passes or the shader pack's), written at stop
    from the medians over each timer's last 15 timed frames. A pass has `ms` (unset when only its parts or counters
    were seen), its `parts`, and `GpuCounter`s with the totals, the target's `pixels` and the segments. The device
    carries `fragment_unit` and `fragments_per_pixel` is derived when reading (`query gpu`), so the unit travels
    with the counts. `--gpu` without a device that times passes writes `WARNING_CODE_GPU_UNAVAILABLE` and no field.
    `Options.gpu` records `--gpu` as asked. `SUNRISE_SHADER_PACK_TIMING` and `SUNRISE_GPU_PASS_DETAIL` start a capture
    (`--gpu`, `--gpu=detail`) at launch; the renderer no longer reads them.
  - **Per frame:** every frame a timer times during a capture goes into `gpu_frames` (`GpuFrame`: its start on the
    capture clock, `total_ms` from its first timestamp to its last, each pass and part with a name's occurrences
    summed), about one block a second, with the CPU ms of every frame the window drew (`cpu_frame_ms`). `GpuPasses`
    `ms` is then the median over the whole capture. Where the device has timestamps inside passes
    (`GpuDevice.pass_split` = `DRAW_GROUPS`), the world passes are split into their draw groups (sky, solid terrain,
    entities, translucent terrain, clouds, weather, hand...) and compute passes into their dispatches in every timed
    frame; Metal keeps pass boundaries (`PASSES_ONLY`). `query gpu` adds each pass's and part's samples, p50, p95,
    p99, max and share of the GPU frame p50, and a summary row with the GPU and CPU frame percentiles and a `bound`
    verdict; `query gpu_frames` lists the frames, flagging those inside a slow frame.
- `Mark.name` is the only free text in a capture. It is typed by the person profiling (`profile mark NAME`).
  `Warning`s are codes with numbers, so tools render them in their own language.
- `BenchResult.report_json` embeds a `sunrise-benchmark-report` v1 verbatim (or `scene_replay --json`, with
  `corpus_id`).
- The span, world, net, memory and workers messages are spelled out in `capture.proto`. Their conventions:
  - String id 0 means none: a root span's `parent`, or an unset counter unit.
  - `SpanBlock.span[i]` ran under `parent[i]`; a span that runs under several parents is one row per parent, and tools
    merge them by name.
  - `SpanSummary` adds `wall_ms_total` and `cpu_ms_total`, the units' own time, so `%MSPT` has a denominator.
  - `Histogram.counts[i]` holds the units with a wall time in `[edges_ms[i-1], edges_ms[i])`, the first from 0, and the
    last bucket is open, so `counts` has one more entry than `edges_ms`.
  - `WorstUnit.spans` is the whole span tree, parents before children, with `depth`.
  - `PlayerTraffic` arrays start at the capture's start; a block before the player joined is 0.
  - `MemorySnapshot.value_mb` holds MB when the path's last key (before any `[name]`) ends in `_mb`, otherwise a count.
- What the dedicated server fills:
  - `span_blocks` and `spans` are for the thread `Server thread`, in blocks of 5 s from the capture's start. A tick's
    spans are merged by (name, parent name); `Histogram.edges_ms` is fixed in the server (`server_perf/spans.rs`).
  - `net` counts the wire bytes of each connection once a second and leaves `packets_in` and `packets_out` empty,
    because the hub does not count packets yet.
  - `world` has the labels `start` and `stop`; `entity_costs` and `workers` come at the stop. Loose entities are
    counted as `minecraft:item`, `minecraft:experience_orb`, `minecraft:minecart` and `minecraft:boat`, and all
    projectiles together as `sunrise:projectile`.
  - `Start.game_rules` and `Start.sunrise_options` are the allowlists in `capture.proto`; a field is added there
    when a switch starts to matter for what a tick costs.
  - `TickDetail.spans` holds the tick's own spans only; the spans recorded between ticks (the chunk pump) are left out
    of `span_blocks`, `spans` and a slow tick's `top`, so span sums stay consistent with the tick's wall time.
  - `SunriseOptions.max_view_distance` is always 0: the far ring it recorded was removed. Older captures still carry its distance.
  - `Overhead.mob_timing_ms_per_tick` and `mob_timing_share` price the mob tick sampling next to `spans_*`.
  - `memory` snapshots are `sunrise-ctl memory` flattened (described in `docs/memory.md`). The client requests a sample at the start and every 10 s, timestamps it at the request and writes it once the census completes. Stopping discards a pending sample instead of waiting for a reply or taking another one. The dedicated server still samples at start, every 10 s and at stop. A dedicated server names its columns `columns` (single player keeps `client_columns` and `server_columns`) and adds `entities`, `players`, `chunk_send`, `light_queue`, `generation_queue` and `allocator`. Every side has `named_mb` and `unattributed_mb`: `unattributed_mb = process.resident_mb - named_mb`, where `named_mb` adds the byte totals of the columns (a section the window and its server thread both hold once), `server_generation`, `entities`, `players`, `chunk_send`, the two queues, `renderer.cpu` (client) and the far tiles' `kept_mb`. All are estimates from capacities, so a negative `unattributed_mb` means overlap.
- `sunrise-perf query` rounds numbers to 3 decimals. `spans --slow` averages over the slow ticks; `ticks` and `tick`
  prefer a unit's whole tree from `spans.worst` over the 8 largest spans of `slow` and `slow_history`.

### 3.6 Health recorder and counter registry

- **Always on, in memory, on servers and clients.** The tiers are fixed: 1 s × 600 (10 min), 10 s × 360 (1 h),
  60 s × 1440 (24 h) and 15 min × 672 (7 days). With ~25 fields of f32 this is about 300 KB, constant however long the
  game runs. A capture copies the tiers into `history` at start, so even a 60 s capture shows TPS over 1, 5 and
  15 minutes and last night. After that, `health` gets one sample per second.
- **No health file.** Nothing is written to disk unless a capture runs. If a rolling health file is ever added, it is
  off by default.
- **The slow ring** keeps the last 256 ticks or frames over the `SUNRISE_SPIKES` threshold (dedicated default 250 ms,
  `dedicated.rs:673-676`), each with its top 8 spans. Captures copy it into `slow_history` at start and append new ones
  to `slow`.
- **Counters:** `sunrise_perf_format::counter("streaming.cap", &[("kind", "light")])` returns a handle; `add` and
  `set` are relaxed atomics. Names are dotted. Labels are part of a counter's identity from day one (`CounterDef.labels`),
  so a Prometheus exporter is one small PR later: it would map `CounterDef` straight onto metric names and labels.
  Counters are the one place where ad-hoc instrumentation goes, instead of new log lines like the `s3:` lines.
- **Memory:** the same categories as `sunrise-ctl memory`, flattened to paths. Clients record their start and
  periodic samples if they finish before the capture stops. Dedicated servers also record a final `stop` sample.
  `sunrise-perf query memory` without a label selects the last available sample.

### 3.7 Files and lifecycle

- **Where:** a dedicated server writes to `reports/` in its folder, as documented today (`docs/hosting.md:358-368`).
  A client writes to `<game home>/reports/`, beside `logs/` and `crash-reports/`. The game home is `--home`, else
  `SUNRISE_HOME`, else the platform data folder (`crates/sunrise-client-render/src/logging.rs:111-121`). Today the
  sampler branch writes into the working directory
  (`perf/sampler-viewer:crates/sunrise-client/src/game/profile_control.rs:10-12`). Moving to the game home also keeps
  agent runs isolated by their scratch `SUNRISE_HOME`. `SUNRISE_PROFILE=DIR` overrides the folder.
- **Names:** `profile-<YYYYMMDD-HHMMSS>Z.hzperf` (UTC).
- **On finish:** saving is local, Open is local, Share is the only upload, and none of the three reads the telemetry switches. An in-game `/profiler stop` saves the file and prints its name (a click opens the folder). Only a build with a captures part (`sunrise-official`: `Hooks::captures`, `sunrise-perf-share`) adds `[Open]` and `[Share]` to that line; they run `/profiler open <id>` and `/profiler share <id>`, `<id>` being the file's stem (no id: the last capture this player saved). Only the client's own buttons and the player's typing reach the local `/profiler`: a server's `run_command` click is sent to the server like any other, and on a server whose command tree has its own `profiler` a typed `/profiler` and its completion are the server's. Open serves the file once on 127.0.0.1 behind a random token and opens the viewer on it (`<viewer>#local=http://127.0.0.1:<port>/<token>`); Share uploads it (§7.3) and prints the link. A build without the part replies "not available in this build" and `profile stop` has no `open_at`. Control-socket, environment and dedicated-console captures print the local path; `sunrise-ctl profile open|share FILE` and `sunrise-perf open|share FILE` do the same from outside. A server capture a Sunrise client asks for arrives in the client's `reports/` and gets the same buttons; a Java client on a Sunrise server gets none, and a plain dedicated server (no captures part, by design) prints the file's path in its log. The viewer and upload addresses are `sunrise-addresses`' `PERF_VIEWER` and `PERF_CAPTURES` (`SUNRISE_PERF_VIEWER`, `SUNRISE_PERF_CAPTURES` override them).
- **Retention:** after writing, the game deletes the oldest `profile-*.hzperf` beyond 30 files or 1 GiB in that folder,
  and logs what it deleted. Files that don't match the pattern, for example files the user renamed, are never touched.
  Old `perf-*.json` and `.txt` files are left alone.
- **Caps:** the window is at most 600 s, as today (`report.rs:23`). The timeline stops after 60 s or 256 MiB of
  chunks, whichever comes first, and records `Stop.overhead.timeline_stopped_t` and a warning.

### 3.8 Who writes what

| Field | Dedicated `sunrise-report` | Client `profile client` / `/profiler` | Single player, both sides | Remote server via `profile server` | `--benchmark` |
|---|---|---|---|---|---|
| start, history, slow, health, counters, marks, warnings, stop | server | client | both | server (on the server and in the client's file) | client |
| span_blocks, spans | server | client, with individual frame timings | both | server | client, with individual frame timings |
| samples | by default where the sampler exists (Linux today); `--no-samples` | by default | both | by default | by default |
| gpu | — | with `--gpu` (on when F3 pass timing is on) | client | — | yes |
| net | yes | its own bytes | server | server | — |
| world, workers | yes | integrated server only | server | server | — |
| timeline | `sunrise-trace` | `--timeline`, `trace` | both | `--timeline` | — |
| bench | — | — | — | — | yes |

`sunrise-report` samples by default. Its measured cost is about 0.05% of the tick thread plus 0.13% of a core for the
writer (measured during the sampler work). `--no-samples` turns it off.

## 4. Capturing, permissions and privacy

### 4.1 Triggers (in the game; they only start and stop the writer)

```
sunrise-ctl profile [server|client] start [--seconds S] [--hz N] [--over MS] [--threads main|all]
                                          [--wall] [--gpu[=detail]] [--timeline] [--no-samples]
sunrise-ctl profile [server|client] stop|status
sunrise-ctl profile mark NAME
```

On Linux, if either `RLIMIT_RTTIME` limit is zero, a capture that samples stacks uses only the wall clock and records `WARNING_CODE_RTTIME_WALL_ONLY`. Select wall samples rather than the default CPU samples when querying stacks from these captures: a capture can have samples yet return no CPU stacks by design.

A capture that asks for stack samples where no sampler can start (a platform without a sampler backend, or a thread the sampler cannot take) records `WARNING_CODE_SAMPLER_UNAVAILABLE` for that side, which has no samples.

- **No side given:** both sides, as separate sections (`side`) of one capture. In single player the server thread is
  the window's own `serving` Game, so it needs no permission (`game/integrated.rs`). On a remote server, §4.2 applies;
  if that is refused, the capture holds the client side and a warning says why.
- **`client`:** the window only. **`server`:** the server only. In single player that is the integrated server
  thread; when connected to a server, it is that server, through §4.2.
- **`stop`** replies with the written path and the web UI's address. **`status`** gives the running sides, elapsed
  time and bytes written.
- **`/profiler start|stop [client|server]`** in chat runs `profile start` / `profile stop`. **`SUNRISE_PROFILE=DIR`** captures the whole run and
  writes it into DIR at exit.
- **As built:** in single player a bare `profile` writes both sides into the window's file. The server thread
  (`game/integrated/capture.rs`) is handed the file's writer, a clone of its sender, and the capture's start as an
  instant, so both sides' `t` count from the same zero; it writes `Start` (kind `INTEGRATED`), its ticks, spans,
  mob costs and `tick` thread samples, and its own `Stop`, and the window finishes the file once both are in. A bare
  `profile start` before a world opens, `SUNRISE_PROFILE` and `/profiler` are joined by the server when it comes up (once per
  capture). `profile server start` makes a file of the server thread alone (on a server joined over the network, see §4.2).
  `stop` ends the capture with every side it holds (a `--side` it does not hold is an error), `status` lists
  the sides that run, and `mark` goes to every running side or the one `--side` names. Replies list `sides`, server first; on `start` they are the sides asked for, and `status` and `stop` confirm which wrote. A `mark` reply's `t` is the window's game clock for every side, while the file stores it from the capture's start. With `--threads all`
  the window's sampler claims every opted-in thread, the server thread included, so the server side has no samples of its own.
- **As built:** `crates/sunrise-client/src/perf_net.rs` is the wire (a `Request` of `Start` or `Stop`, a `Reply` of
  `Started`, `Finished` or `Refused`, and the client's `Link` state) and `game/perf_remote.rs` the server's half. A request
  is checked where it arrives: the guest must be a Sunrise client (brand `sunrise`) and at operator level 4, else
  `Denied`; the guest's switches are held to `profile start`'s limits on decode and never carry a file or a GPU switch. A
  `Start` is carried out between two ticks by the server thread (`Target::Own`, trigger `REMOTE`) or by a dedicated
  server's tick loop (`serve_perf_requests`, which maps it to the `sunrise-report` capture); a second one while any
  capture runs, the console's or `profile server` included, gets `AlreadyRunning`. Only the guest that started a
  capture may stop it (`NotRunning` otherwise). The server answers `Started` with its `reports/` file and `Finished` once
  the file is whole, whichever way the capture ended (stop, window or shutdown), and logs `Sunrise: NAME started a server
  profile (...)` and `Sunrise: NAME's server profile saved to PATH`. The client treats a server as Sunrise when its brand
  is `sunrise`: `sunrise:block_registry` is only sent when content mods are loaded, so it would miss ordinary Sunrise
  servers. `profile server start|stop` on such a server waits for those answers (10 s for the first); a bare `profile start`
  also sends `Start` and a refusal becomes the warning `SERVER_NOT_SUNRISE`, `SERVER_DENIED` or `SERVER_ALREADY_RUNNING` in
  the client's file, and `Started` leaves the mark `server_started`. The server's file follows.
  For tests only, `sunrise-ctl lan op NAME LEVEL` sets a connected guest's operator level on a LAN host.
- **As built:** `Finished` carries the size of the server's file, and that many bytes follow as `Chunk` replies of at most
  32 KiB. The server sends a chunk only when one is due, at least 125 ms after the last (never above 256 KiB in any second), and
  only while the guest has at most 64 KiB queued, so gameplay packets go first. The client feeds the chunks to
  `sunrise_perf_format::PartMerger`, which inflates the stream and yields whole top-level fields without `format`, unknown fields
  included. A window capture that asked for the server (a bare `profile start`) keeps its writer open from `Started` on and appends
  those fields to its own stream, so its file finishes once the part has arrived. `profile server stop` alone saves the server's gzip
  bytes unchanged as a file of its own in the client's `reports/` (with retention) and replies with that path. A lost connection, a
  bad stream, an error from the server or 30 s without progress ends the transfer: the window's file keeps the whole fields received
  and gets `SERVER_PART_INCOMPLETE` after the client's `Stop` (the cut is only known then), plus a server `Stop` with reason
  `DISCONNECTED` when the part had begun without one, so the whole-file reader still opens it; a file of its own is removed.
- **As built:** `profile client` captures the window only. A client capture without `--seconds` stops at the 600 s window cap with
  `STOP_REASON_WINDOW_CAP`, so `SUNRISE_PROFILE` records the first 10 minutes of a run. The client's slow ring takes
  frames over `SUNRISE_SPIKES`, else 50 ms. The health gauges (process and machine probes) are read on a thread of their
  own so a frame never waits on `ps`.
- **As built:** `--timeline` on `profile start` and `sunrise-report`, `sunrise-ctl trace FILE [SECONDS]`,
  `SUNRISE_TRACE=FILE` (client once the first hardware probe has finished, server from its first tick) and `sunrise-trace [SECONDS]` start a
  timeline-only capture; with FILE it is written exactly there and retention leaves the folder alone. One `timeline`
  chunk per thread per second, `start_us` since the capture began, `thread` a string id of the thread name (threads
  alive together under one name get `#2`, `#3`). The process has one timeline: a second capture asking for it
  records without. A thread keeps at most 262144 spans between two drains (one second); a thread busier than that drops
  the rest silently, so a very dense second can be incomplete. A cap warning carries `[seconds recorded, bytes written]`.
- **Benchmark:** `--benchmark SCENE` starts a client capture once the benchmark world loads and
  embeds the report when it stops. Use `--no-profile` to skip recording. Add `--profile-startup` to open the same capture before loading resources.
  The startup capture marks resource loading and world open. Both modes mark benchmark phases and record
  client frame intervals in `span_blocks[].frames`. Time before the first rendered frame is part of the
  capture clock and sample data. `--profile-threads main|all` defaults to `main` (the render thread).
  On Linux, `all` also samples opted-in threads that start later, including `Render submit` when enabled.
  The capture's 600-second cap is measured from its own start.
- **Dedicated console:** `sunrise-report [SECONDS|stop|status] [--no-samples]` and `sunrise-server report` capture the
  server side.
- The `profile` row in `sunrise-ctl` stays a trigger; it has no reading subcommands.

### 4.2 Profiling a dedicated or remote server from a client

1. **Is it Sunrise?** A Sunrise server sends `sunrise:block_registry` during configuration
   (`crates/sunrise-client/src/lan/conn.rs:1331`), and the client records it (`net.rs:1121`). Without it,
   `profile server` fails with `this server isn't running Sunrise` (translation key `sunrise.perf.not_sunrise`), and
   `profile` with no side captures the client only, with that warning.
2. **Request.** The client sends `Start` options on a Sunrise-only custom payload channel, `sunrise:perf`.
3. **Permission.** The server requires operator level 4, as vanilla's `/perf` does
   (`net/minecraft/server/commands/PerfCommand.java:38`, `Commands.LEVEL_OWNERS`). A LAN host applies the same rule to
   its guests. A refusal replies `Denied`. As vanilla's `commands.perf.alreadyRunning` does, only one server capture
   runs at a time; a second request gets `AlreadyRunning`.
4. **Log.** The server logs who profiled and when, at start and stop:
   `Sunrise: Steve started a server profile (60 s, samples on)` and `Sunrise: Steve's server profile saved to
   reports/profile-20261107-143204Z.hzperf`. The capture names each connection's player too (§4.3).
5. **Server copy.** The server writes its side as any server capture, into its own `reports/` (with retention).
6. **Transfer.** At stop, the server sends the finished file's gzip bytes to the admin's client on `sunrise:perf` in
   chunks of 32 KiB, rate-limited to 256 KiB/s and lower under bandwidth pressure. Gameplay packets go first, so the
   transfer never delays them.
7. **Merge.** Every top-level field of the server's stream carries `side = SERVER`, and only `format` is singular. So
   the client merges without decoding: it inflates the server's stream and appends those bytes, minus the leading
   `format` field, to its own deflate stream before closing. The client's file stays one gzip stream. For
   `profile server` alone, the client saves the server's bytes unchanged.
8. **Alignment.** The client records a `server_started` mark when the server acknowledges the start, which aligns the
   two sides' `t` to within one round trip.
9. **Failure.** If the client disconnects mid-transfer, its own side is closed with warning `SERVER_PART_INCOMPLETE`.
   The server's copy remains on the server.

### 4.3 Privacy: what never goes into a capture

This is the same promise as `perf-*.json` (`report.rs:8-9`) and the telemetry rules (`docs/telemetry.md:57`, `:63`),
enforced by construction. Every message is typed, and the only strings from outside our code are registry ids, mod ids
and versions, function and file base names, and `Mark.name`.

| Never | How |
|---|---|
| UUIDs, account ids, skins | `net` names each connection by player name, client brand and view distance, nothing else; `world` counts types only |
| IP addresses, server address, LAN/relay codes, MOTD | not in any message |
| World seed, world name, level folder name | not in any message; `settings` is an allowlist without `level-seed`/`level-name` |
| Entity custom names, sign/book/chat/command text | contexts hold registry ids (entity type, block type), never component data |
| User paths (home, game dir, working dir) | symbol file names are base names only (as the sampler already does, commit `bd412b6d62`); no paths in `Start` |
| Environment variables, command line, host name, MAC, serials | `sunrise_options` is an allowlist of Sunrise switches with boolean or numeric values |
| Block coordinates | only chunk coordinates |

Included on purpose: chunk coordinates per dimension, entity and block type names, mod ids and versions. This is spec
H's decision ("they are what a server owner needs to find the lag"). Player names are included too: a server owner has to know which connection floods or lags. The web UI's first screen and the summary's footer
say so in one line.

Test: a fixture dedicated server has named players, a seed, a world name, a custom-named mob, a
sign and a connected player's IP. It writes a capture; the test inflates it and asserts that none of those strings
occurs in the bytes, except the players' names, which `net` must hold.

That is two checks. `a_capture_of_a_server_with_names_text_and_a_seed_holds_none_of_them` (in `report.rs`) has no
connected player and is `#[ignore]`d: it needs `SUNRISE_TEST_RESOURCES`, so run it with `--ignored`. IP addresses are
covered by `tools/server_perf_e2e.py`, which joins bots named `SteveSecret` from `127.0.0.1` to a fixture server and checks
the capture names them in `net` (build with `cargo build --profile fast -p sunrise-game -p sunrise-bots -p sunrise-perf`, then run
`python3 tools/server_perf_e2e.py --bin-dir target/fast`). It is not in CI yet: run it by hand before merging a change to what a capture holds.

Uploads (§7.3) change nothing in the file: what a shared capture holds is exactly what the local one holds. Sharing is
an explicit action (the UI's Share button, `sunrise-perf share`, or `[Share]` and `/profiler share` in game); a capture is never uploaded by stopping it;
the upload server stores the bytes as sent, keeps no account data, logs no capture contents, and drops IPs from its
logs after the rate-limit window.

## 5. The agent report: `sunrise-perf summary`

### 5.1 Rules

- **Budget:** 1,500 tokens by default (≈ 6 KB, measured as bytes / 4); `--budget N` raises or lowers it. Sections are
  cut from the bottom of their lists, never mid-row. The last line always survives.
- **Order:** what an agent needs first.
  1. One header: what, where, how long, build.
  2. Health verdict.
  3. Where the tick goes (spans).
  4. Hot functions.
  5. Splits by context.
  6. Worst ticks.
  7. One line each for net, memory, GPU and world.
  8. Warnings and measured cost.
  9. `next:`, the exact drill-down commands.

  A capture with both sides gives each side its own header, health and spans, server first.
- **Units:** every column header names its unit: ms/tick on servers, ms/frame on clients. "ms/tick" from samples is
  samples × period ÷ ticks in the selection, so on a fully busy tick thread the CPU column sums to about the MSPT.
- **Ids:** every row ends in a stable id in brackets, which every `query` accepts.
- **Baseline:** with `--baseline B.hzperf`, numeric rows gain `Δ` and a verdict word from §6.6: `slower`, `faster`,
  `~` (within noise, or negligible), or `?` (too few blocks). Rows absent from one side say `new` or `gone`.

### 5.2 Stable ids

An id is `<kind>:<key>`. The same thing gets the same id in every capture whose build has the same function names. Ids
carry no side: `--side` selects it, so an id from a server-only capture works on a both-sides capture.

| Kind | Key | Example |
|---|---|---|
| `s` span | its name | `s:tick_lan` |
| `f` function | 8 lowercase base32 characters of FNV-1a 64 over the normalized name | `f:2n7xq4ka` |
| `p` call path | the same hash over the thread name and normalized frames, root to node | `p:k3m0d9tr` |
| `e` entity type, `b` block type, `d` dimension, `t` thread | registry or thread name | `e:zombie`, `b:hopper`, `d:the_nether`, `t:tick` |
| `c` chunk | `dimension/x,z` | `c:overworld/12,-4` |
| `k` tick or frame | its counter | `k:48812` |
| `g` GPU pass, `n` player, `m` memory row, `h` health field, `x` counter | name / join index / flattened path / field / name and labels | `g:terrain`, `n:p17`, `m:heap_by_tag_mb[chunk columns]`, `h:mspt_p95`, `x:streaming.cap{kind=light}` |

Normalization rules are the ones `inclusive.py` and `s1_children.py` needed:

- closures `{closure#N}` become `{closure}`;
- generic arguments are removed;
- `<X as Trait>::f` becomes `X::f`.

The short display name is the last two path segments (`Game::tick_blocks`); the full name is in the JSON. With 8
characters (40 bits), the probability of a collision among 20,000 functions is about 2×10⁻⁴. If two functions in one
capture collide anyway, the later one in table order gets `~2` appended.

### 5.3 Example: a 200-bot server

`sunrise-perf summary reports/profile-20261107-143204Z.hzperf` (≈ 1,250 tokens):

```
profile-20261107-143204Z.hzperf: dedicated server, 120.0 s, 1152 ticks, Sunrise 0.42.1 (1d63e0a5a3) release, Linux x86_64, 24 threads
health  TPS 9.6/20 (1m 9.5, 5m 9.8, 15m 11.2) · MSPT p50 98.7 p95 141.3 p99 188.0 max 312.4 ms · 1152 of 1152 ticks over 50 ms
        CPU 3.1 cores (system 7.9 of 24) · RSS 5.8 GB (+212 MB over the window) · 200 players · 61,842 chunks · 9,310 entities
tick phases            ms/tick  %MSPT  cpu ms  waited
  tick_lan               41.3   39.6   40.0     1.3   [s:tick_lan]
  level_overworld        38.9   37.3   38.6     0.3   [s:level_overworld]
    tick_blocks          14.1   13.5   14.0     0.1   [s:tick_blocks]
    tick_mobs             9.8    9.4    9.8     0.0   [s:tick_mobs]
    streaming             6.2    6.0    5.1     1.1   [s:streaming]
    spawn_natural         3.9    3.7    3.9     0.0   [s:spawn_natural]
  lan_waypoints          12.4   11.9   12.4     0.0   [s:lan_waypoints]
  level_the_nether        2.1    2.0    2.1     0.0   [s:level_the_nether]
hot functions, tick thread, CPU, all ticks    self ms/tick  total ms/tick
  Waypoints::tick_level                          6.10         12.2   [f:2n7xq4ka]
  Hub::track_entities                            3.42         14.8   [f:x0c41mvh]
  PalettedContainer::get                         2.95          2.95  [f:9qe2b7ws]
  ChunkEncoder::bodies_with                      2.61          5.30  [f:m4t8yh2c]
  mi_free                                        1.31          1.31  [f:t5ga8w0n]
  Sim::set_block_limit                           0.95          3.15  [f:vd3k1z8p]
  HashMap<TickTypeId,…>::get                     0.85          0.85  [f:j7r2n5qa]
  Clientbound::encode                            0.81          4.02  [f:c6w9e3fu]
by entity type (sampled ms/tick): zombie 3.1 [e:zombie] · item 2.2 [e:item] · villager 1.4 [e:villager] · skeleton 0.9 [e:skeleton]
by block type: hopper 1.2 [b:hopper] · water 0.8 [b:water] · redstone_wire 0.4 [b:redstone_wire]
by chunk: overworld/12,-4 1.9 [c:overworld/12,-4] · overworld/13,-4 1.1 [c:overworld/13,-4] · the_nether/-3,7 0.6 [c:the_nether/-3,7]
worst ticks: 312.4 ms at 71.4 s (tick_lan 180.2, streaming 61.0) [k:48812] · 288.0 ms at 15.0 s (spawn_natural 120.5) [k:47681]
net     out 38.1 MiB/s, in 1.2 MiB/s · per player out p50 180 p95 240 max 410 KiB/s [n:p17 max]
memory  heap: chunk columns 2104 MB (+96) [m:heap_by_tag_mb[chunk columns]] · lod 410 MB (+0) · entities 220 MB (+31)
workers generate 2.31 cores · light 0.88 · decorate 0.52 · mesh 0.00 (server)
cost    spans 0.61 ms/tick (0.6% of MSPT) · sampler 0.05% of tick thread · writer 0.13% of a core · 0 samples dropped
note    chunk coordinates and entity/block type names are included; no names, UUIDs, addresses, seed or world name
next    sunrise-perf query callers f:2n7xq4ka · sunrise-perf query split s:tick_lan --by thread · sunrise-perf query ticks --worst 5
```

With `--baseline reports/profile-20261107-101500Z.hzperf`, the phase table becomes:

```
tick phases            ms/tick    Δ ms   verdict       [id]
  tick_lan               41.3    -12.8   faster        [s:tick_lan]
  level_overworld        38.9     +0.4   ~             [s:level_overworld]
  lan_waypoints          12.4    -14.9   faster        [s:lan_waypoints]
```

The header gains `baseline: profile-20261107-101500Z.hzperf, same build kind, 24 vs 24 blocks of 5 s`.

## 6. Queries: `sunrise-perf` subcommands

### 6.1 Command grammar

```
sunrise-perf summary [FILE|latest] [--baseline FILE] [--budget TOKENS] [--side S] [--thread T] [--slow|--all] [--json]
sunrise-perf query   OP [ARGS] [FILE...] [FILTERS]                     JSON always
sunrise-perf diff    A B [--min-ms X] [--json]
sunrise-perf list    [DIR]                                             one line per capture
sunrise-perf follow  [FILE|latest] [--every S] [--json]                health and slow events as they are written
sunrise-perf export  [FILE|latest] --pprof|--folded|--perfetto [--out PATH] [--side S] [--thread T] [--select K] [--slow]
sunrise-perf attach  FILE --name NAME --body JSONFILE                  adds an Attachment at the wire level
sunrise-perf mcp                                                       §8
```

`FILE` defaults to `latest`: the newest finished `.hzperf` in `--dir DIR`, else in `$SUNRISE_HOME/reports`, else in
`./reports`. A bare `benchmarks/*.json` is accepted wherever a capture is.

### Capture comparison workload

`diff A B` and `summary --baseline A B` lead with each capture's workload on the selected side. Players,
loaded chunks and entities use the mean of the live health samples. Without live health, the server's start record
supplies player count and the latest populated world snapshot supplies chunk and entity counts. Client render distance
comes from the capture's settings or embedded benchmark report. Window resolution comes from the benchmark report.
A warning lists recorded values whose difference exceeds 10% of A, using pixel count for resolution. Server
comparisons also show mean MSPT scaled per 1,000 loaded chunks and per 1,000 entities when those counts are positive.
These ratios describe the workload and timing together, including work such as networking and terrain that has a
different cost per object. JSON puts the workload under each entry in `captures`.

### 6.2 Operations

| OP | Arguments | Answers | Replaces |
|---|---|---|---|
| `hot` | `--by self\|total`, `--match TEXT` | functions ranked | `inclusive.py`, `h5_perf_top.py` |
| `tree` | `ID` (`p:` or `f:`; merged over its occurrences), `--depth N`, `--min-pct X` | top-down subtree | the viewer's tree |
| `callers` | `ID`, `--depth N` | bottom-up callers of a function, merged across the tree | the viewer's bottom-up view |
| `callees` | `ID`, `--depth N` | children of a function, merged | `s1_children.py` |
| `split` | `ID`, `--by span\|entity\|block\|chunk\|dim\|thread\|state\|slow` | that node's or span's weight split by one context | the viewer's detail panel |
| `group` | `--by span\|entity\|block\|chunk\|dim\|thread` | total sampled weight per context value | group tables, mob costs |
| `frames` | no names; `--side client`, `--worst N`, `--over MS` | individual client frame intervals and durations from one capture; chronological unless ranked | |
| `frames` | `NAME…` (id, exact short name or `/regex/`), `--total` | inclusive and self per name; one column per capture; total sample weight with `--total` | `s1_breakdown.py`, `s1_table.py`, `s3_table.py` |
| `spans` | `--names a,b`, `--slow` | per span or lap: ms/tick, cpu, waited, seen; one column per capture | `slowticks.py`, `spikes.py`, `s1a_spans.py` |
| `ticks` | `--worst N`, `--over MS` | worst ticks/frames with span trees, from `spans.worst`, `slow_history` and `slow` | worst-ticks lines |
| `tick` | `k:ID` | one tick's span tree, and `hot`: the top 30 functions of the samples in the 1 s blocks overlapping the tick (slow samples only when the tick is slow), with `samples_from`/`samples_to` for the window used; a second's worth, not the tick's own samples | |
| `series` | `FIELD…` (`h:` fields, `span:NAME`, `x:` counters), `--every S` | time series, resampled; `--from` before 0 reaches into `history`; the web UI and MCP can add `stats` (min, mean over the window, median, p95, max, last) to each series | `s3_windows.py`, `s3_counters.py` |
| `world`, `net`, `gpu`, `gpu_frames`, `meta`, `bench`, `marks`, `warnings` | section filters | the section, filtered and ranked | `s3a_table.py`, `s1b_table.py` |
| `memory` | `--diff [LABEL_A LABEL_B]`, `--min-mb X` | a snapshot, or spec D's diff of two (`grew_mb`, `shrank_mb`, `counts`, `only_in_a/b`) | spec D's `memory-diff` |
| `memory_labels` (`memory-labels`) | | every snapshot as `{label, t, side, rows}` in time order | |
| `counters` | | every counter as `{id, name, unit, kind, labels, side, samples}` | |

Without function names, `frames` defaults to the client side and lists each frame by `k:` id,
`start_t` and `t` (start and end in seconds since capture start), and `wall_ms`. `--from` and
`--to` filter on the end time, and `--limit` controls the number of rows when `--worst` is omitted.
Older captures lack `span_blocks[].frames` and remain readable. For those captures, `query ticks --side client`
shows the retained worst and slow frames.

With function names, `frames --total` gives estimated inclusive and self milliseconds (bytes for
allocation samples) over the selected sample blocks. Benchmark captures use one-second blocks.
The reply's `selection.from` and `selection.to` show the bounds used.

Completed captures with lap metadata label `query spans` rows with `kind: "span"` or `kind: "lap"`.
The sampler records the active named span. A lap gets its label when its interval ends, so a
`--where span=…` filter on a lap reports the enclosing span to use. Captures made before lap
metadata was stored omit the row kind.

Dedicated captures also record the chunk pump's wall and CPU work between ticks in
`spans[].between_tick_chunk_streaming`. The summary prints it alongside the tick phases. Worker
waits and sleep are outside that phase. MSPT, tick histograms and slow-tick spans cover the tick
itself.

Filters, common to the sample-based ops:

| Filter | Meaning |
|---|---|
| `--side client\|server` | default `server` when the capture has one, else `client` |
| `--thread T` | thread name; default the side's main thread (`tick` on servers, `render` on clients) |
| `--select cpu\|running\|waiting\|wall\|alloc\|live` | sample kind and state; default `cpu` |
| `--slow` / `--all` | only samples of ticks over the threshold, or every tick (default: all) |
| `--where k=v[,k=v]` | AND of `span`, `entity`, `block`, `chunk`, `dim`; a repeated key is OR (`entity=zombie,entity=husk`) |
| `--from T --to T` | seconds; negative counts from the end (`-60`); `mark:NAME` |
| `--limit N` | rows (default 25) |

An ambiguous name returns an error that lists the candidates with their ids, so an agent can pick one without a second
search.

### 6.3 JSON shapes

These are query replies, not a capture export. Every reply has one envelope:

```json
{"ok": true, "op": "hot",
 "captures": [{"file": "profile-20261107-143204Z.hzperf", "sides": ["server"], "kind": "dedicated", "seconds": 120.0}],
 "selection": {"side": "server", "thread": "tick", "select": "cpu", "slow": false, "where": {}, "from": 0.0, "to": 120.0,
               "ticks": 1152, "samples": 27007},
 "unit": "ms_per_tick", "rows": [], "warnings": []}
```

Row shapes:

| OP | Row |
|---|---|
| `hot` | `{"id": "f:2n7xq4ka", "name": "Waypoints::tick_level", "full": "sunrise_client_lib::lan::waypoints::Waypoints::tick_level", "file": "waypoints.rs", "line": 211, "self": 6.10, "total": 12.2, "self_pct": 5.9, "total_pct": 11.7, "samples": 3513}` |
| `tree`, `callers`, `callees` | `{"id": "p:…", "function": "f:…", "name": "…", "total": 1.2, "self": 0.1, "pct": 1.1, "samples": 690, "children": [ … ], "folded": {"rows": 17, "total": 0.08}}` |
| `split`, `group` | `{"by": "entity", "key": "e:zombie", "label": "zombie", "value": 3.1, "pct": 21.0, "samples": 1786}` |
| `frames` | `{"id": "k:12", "start_t": 1.625, "t": 2.875, "wall_ms": 1250.0}` |
| `frames NAME…` | `{"id": "f:2n7xq4ka", "name": "Waypoints::tick_level", "full": "waypoints::Waypoints::tick_level", "values": [41.3, 54.1], "self": [1.2, 1.7], "samples": [25, 30]}`, one value per capture |
| `spans` | `{"id": "s:tick_lan", "name": "tick_lan", "values": [41.3, 54.1], "cpu": [40.0, 52.2], "waited": [1.3, 1.9]}`, one value per capture |
| `ticks` | `{"id": "k:48812", "t": 71.35, "wall_ms": 312.4, "cpu_ms": 290.1, "spans": [["tick", 0, 312.4, 290.1]]}` |
| `series` | `{"field": "h:mspt_p95", "step_s": 30, "t": [0, 30, 60, 90], "values": [130.2, 141.0, 152.3, 140.8]}` |
| `diff` rows | `{"id": "s:tick_lan", "a": 54.1, "b": 41.3, "diff": -12.8, "diff_pct": -23.7, "ci95": [-14.0, -11.6], "confidence": 0.95, "blocks": [24, 24], "verdict": "faster"}` |

Numbers are computed unrounded and printed rounded to 3 significant decimals, as spec A rounds.

### 6.4 Exports

- `--pprof`: the hand-encoded writer from `perf/sampler-viewer:crates/sunrise-threads/src/profile/pprof.rs`, moved to
  `sunrise_perf::export`. It carries labels `span`, `entity`, `block`, `chunk`, `dim`, `slow` and `state`, and one
  sample type per kind.
  Samples also carry `side` and `thread` labels, and both sides share one function table.
- All three: `sunrise-perf export [FILE|latest] --pprof|--folded|--perfetto [--out PATH] [--side] [--thread] [--select] [--slow]`;
  without `--out` the bytes go to stdout.
- `--folded`: one line per stack (`side;thread;frame;...;frame count`), for `inferno` and old scripts; it counts `--select` (cpu by default), and waiting wall samples end in `[waiting]`.
- `--perfetto`: the Chrome trace JSON of `spans.rs:303-454` (the same `{"ph":"X"}` events and thread-name metadata),
  built from the `timeline` chunks. Both sides become separate processes in the trace.
- The web UI offers the same three, through the same wasm code.

### 6.5 Agent session, worked

Goal: the 200-bot server runs at TPS 9.6. Find what to fix, then check the fix.

1. `sunrise-perf summary` gives the report in §5.3. `tick_lan` is 40% of the tick and `lan_waypoints` takes
   12.4 ms/tick; `Waypoints::tick_level` has the most self time.
2. `sunrise-perf query callers f:2n7xq4ka --depth 3`:
   ```json
   {"ok": true, "op": "callers", "unit": "ms_per_tick", "rows": [
     {"id": "p:r8d2kq0m", "name": "Game::lan_update_waypoints", "total": 12.2, "pct": 11.7, "samples": 3513,
      "children": [{"id": "p:b1n6zx4e", "name": "Game::tick_lan", "total": 12.2, "pct": 11.7, "samples": 3513,
                    "children": [{"id": "p:h0w3vy7s", "name": "Game::tick_server", "total": 12.2, "samples": 3513}]}]}]}
   ```
3. `sunrise-perf query split f:2n7xq4ka --by dim` gives `overworld 11.9`, `the_nether 0.3`. Then
   `sunrise-perf query callees f:2n7xq4ka --depth 1` gives `Waypoints::update_or_create 7.4`, `waypoint_team 2.9`,
   `(self) 6.1`. The cost is per player pair, not per dimension.
4. `sunrise-perf query series h:players span:lan_waypoints --every 30` shows `lan_waypoints` growing faster than the
   player count: `[3.1, 6.0, 9.8, 12.4]` ms/tick for `[50, 100, 150, 200]` players. That is quadratic, which matches
   spec S1.
5. After the fix, take a new capture under the same load, then run
   `sunrise-perf diff reports/profile-20261107-101500Z.hzperf latest --min-ms 0.5`:
   ```
   A profile-20261107-101500Z.hzperf  B profile-20261107-143204Z.hzperf  (24 vs 24 blocks of 5 s, server tick thread, CPU)
   MSPT p50         124.0 → 98.7    -25.3 ms   CI [-28.1, -22.0]  faster
   s:lan_waypoints   27.3 → 12.4    -14.9 ms   CI [-15.6, -14.1]  faster
   s:tick_lan        54.1 → 41.3    -12.8 ms   CI [-14.0, -11.6]  faster
   s:level_overworld 38.5 → 38.9     +0.4 ms   CI [-0.6, +1.3]    ~ within noise
   f:2n7xq4ka        19.8 → 6.1     -13.7 ms   CI [-14.4, -13.0]  faster
   warning: A's MSPT drifts upward over its window (Theil–Sen +0.21 ms/s): bots were still joining
   ```

While the capture in step 5 runs, `sunrise-perf follow latest` prints one health line per second, so an agent sees
the load settle before stopping it.

### 6.6 Statistics (`sunrise_perf::stats`)

- **Two captures** (two runs, not paired): each capture's window is cut into time blocks of `block_s` (default 5 s;
  at most 32 blocks).
  - **Block values.** Per block, a metric's value is its ms/tick in that block. Samples use the `block` column of
    `weights`; spans use `span_blocks`; health uses the mean of the block's `health` samples.
  - **Effect.** The effect is the two-sample Hodges–Lehmann shift: the median of all `b_j − a_i`.
  - **Confidence interval.** The 95% CI is the exact Mann–Whitney interval for up to 32 + 32 blocks, computed by
    dynamic programming over the U distribution.
  - **Why blocks and medians.** Blocks, not ticks, because neighbouring ticks are correlated. Medians, because tick
    times are heavy-tailed.
- **Verdicts** (spec A's words):
  - `too_few_blocks`: fewer than 6 blocks on a side;
  - `within_noise`: the CI contains 0;
  - `negligible`: |effect| < max(0.05 ms, 2% of A);
  - `slower` or `faster` otherwise.
- **Drift warning:** the Theil–Sen slope of each side's per-block MSPT. If its CI excludes 0 and the slope × window
  exceeds 5% of the median, the result says the window was not steady.
- **Paired designs** (spec A's B A A B blocks in one run): the game computes `Report.ab` with `sunrise-bench`'s
  Hodges–Lehmann and exact Wilcoxon code, which must ship for the launcher. `sunrise-perf diff` on two benchmark
  reports prints `ab` when present and never recomputes it. Without `ab`, each `Frames` repeat is a block for the
  two-capture statistic.
- Spec B's nightly regression rule (permutation test, MAD history) stays in its own tool. It is a CI policy over a
  history, not a question about two captures.

## 7. The web UI (`sunrise-org/sunny`)

### 7.1 What it is and where it lives

- **Location and stack.** The browser UI and upload API live in `sunrise-org/sunny`, the website repository behind playsunrise.net. The UI has its own root layout under `app/perf/`; helpers live under `lib/perf/`, translations under `messages/perf/`, and static assets under `public/perf/`. The routes are `/perf`, `/perf/c/<id>` and `/api/perf/captures`; configuration stays in environment variables. The game's defaults are playsunrise.net's (`PERF_VIEWER` and `PERF_CAPTURES` in `sunrise-addresses`), and `SUNRISE_PERF_VIEWER` and `SUNRISE_PERF_CAPTURES` point a build elsewhere.
- **The wasm does the computing.** The page loads `sunrise_perf.wasm`, the `sunrise-perf` library built for
  `wasm32-unknown-unknown` with feature `wasm`, for reading, queries and statistics. The UI only draws, and every
  number it shows comes from a wasm call. So the web UI and the CLI cannot disagree, and no second implementation
  needs shared test vectors (as `bench_stats.py` did for `compare.rs`).
- **The wasm interface** is a C ABI with JSON in and out. It has no `wasm-bindgen` dependency.

  | Export | Does |
  |---|---|
  | `hp_alloc(len) -> ptr`, `hp_free(ptr, len)` | memory for the UI to pass bytes in |
  | `hp_open(ptr, len) -> handle` | decodes a file; returns an error JSON on failure |
  | `hp_query(handle, req_ptr, req_len) -> reply` | the request is the same op and filters as `sunrise-perf query`, as JSON; the reply is §6.3's envelope |
  | `hp_summary(handle, req) -> text` | the §5 summary |
  | `hp_diff(a, b, req) -> reply` | the §6.6 statistics |
  | `hp_export(handle, kind) -> bytes` | pprof, folded or Perfetto |
  | `hp_close(handle)` | frees a decoded capture |

  A ~60-line `sunrise_perf.js` shipped beside the wasm wraps these, so the UI does not manage wasm memory itself.
  The wasm returns data, ids and warning codes, never English sentences except `summary`. UI strings live in the
  UI's own translation files (`messages/perf/` in the site repository, translation-ready from the start).
- **The build.** `cargo xtask perf-wasm` writes `target/perf-wasm/{sunrise_perf.wasm,sunrise_perf.js}`. The `perf-wasm` workflow tests the ABI and uploads that bundle. The site imports the matching reader and wrapper with `npm run perf:import -- SUNRISE_SOURCE_DIR PERF_WASM_DIR`, records their source revision and checksums, and checks them before every build. Normal site builds need Node only.
- **Local first, upload by choice.** The page opens a `.hzperf` from a file picker or drag and drop and reads it in
  the browser; nothing leaves the machine unless the user presses **Share**, which uploads and pins it through §7.3
  after a one-line notice of what the file holds (§4.3) and returns a link `…/perf/c/<id>`. Opening a link fetches the capture
  from the same API. Compare mode opens two files or two links. The page's CSP allows `connect-src 'self'` only.
- **No HTML from the game.** There is no `profile-*.html`, and no per-report JS or CSS.
### 7.2 Features

These are spark-style features, plus what `perf/sampler-viewer` already had.

| Feature | Data |
|---|---|
| Health bar: TPS 1/5/15 min, MSPT min/median/p95/max, CPU process and system, memory process/physical/swap, disk, allocator counts (in place of GC) | `history`, `health`, `Start` |
| Metadata panel: platform, OS, CPU, uptime, capture duration; tabs for memory, network, flags (build features and Sunrise switches), config (`settings`), world, game rules, mods; one tab per side | `Start`, `world`, `net`, `memory` |
| Call tree "all": ms per tick, %, self %, samples; single-child chains collapsed (`a > b > c`, expandable); siblings under 0.05% folded into "N smaller"; lazy rendering of expanded rows only | `tree` (as `perf/sampler-viewer:…/viewer.js:62-117`) |
| Colour by crate: `sunrise_world`, `sunrise_client*`, `sunrise_*`, std/core/alloc, third-party, native mods | `functions.crate` |
| Group by none/thread/span/entity/block/chunk/dimension; selection: all ticks, slow ticks only, wall running, wall waiting, allocations, live bytes; side and thread pickers | `group`, filters |
| Detail panel: the selected node's split by every context (top 10 each) and its merged callers | `split`, `callers` |
| Search (highlight, auto-open), focus a node, collapse all, auto-open the hottest path | `tree`, `hot` |
| Flat view: top 250 functions, top-down or bottom-up, sorted by total or self | `hot` |
| Mods view: the profile split by mod, from `functions.crate` mapped through `Start.mods[].crate` | `group --by mod` |
| Merge mode: when on, identical functions merge regardless of caller path; wrapper frames (`spans::time`, `FnOnce::call_once` and others in a `known.rs` table) are hidden | `tree --merge` |
| Info points: tooltips on well-known frames and spans (`tick_blocks`, `tick_lan`, `streaming`…), keyed by stable id | the UI's translations, keyed `s:`/`f:` ids |
| Flame graph (canvas) for the current selection | `tree` |
| Ticks tab: tick-time histogram, worst ticks; clicking one shows its span tree | `ticks`, `tick` |
| GPU, Network, World, Bench and Marks tabs | their queries |
| Compare: two files; every view shows Δ and the §6.6 verdict colour | `hp_diff` |
| Copy id: every row copies its stable id, so a human can hand an agent `f:2n7xq4ka` | §5.2 |
| Export: pprof, folded, Perfetto | `hp_export` |
| Short names, with the full name on hover | `hot.full` |

### 7.3 Upload API (Next.js route handlers)

Same conventions as the site's API: JSON replies, `cache-control: no-store` on every JSON reply, errors as
`{"error": {"code": "...", "message": "..."}}` with a matching status. Paths are relative to the app.

| Method and path | Request | Reply |
|---|---|---|
| `POST /api/perf/captures` | body: the raw `.hzperf` bytes, `content-type: application/vnd.sunrise.perf` (or `application/octet-stream`);  | `201 {"id": "k3m0d9tr2q", "url": "https://…/perf/c/k3m0d9tr2q", "delete_token": "…", "shared": false, "expires_utc": "<upload + 1 h>", "bytes": 182311, "summary": {"kind": "dedicated", "seconds": 120.0, "version": "0.42.1"}}` |
| `GET /api/perf/captures/{id}` | | the raw bytes, `content-type: application/vnd.sunrise.perf`, `cache-control: public, max-age=31536000, immutable` (a capture never changes) |
| `GET /api/perf/captures/{id}/meta` | | `200 {"id", "bytes", "created_utc", "expires_utc", "summary"}`, `no-store` |
| `POST /api/perf/captures/{id}/share` | header `authorization: Bearer <delete_token>` | `200 {"id", "url", "shared": true, "expires_utc"}`: pins the capture (§ retention) |
| `DELETE /api/perf/captures/{id}` | header `authorization: Bearer <delete_token>` | `204` |

- **Validation on upload:** the server decodes the capture with the same wasm/`sunrise-perf` reader (built for the
  server's runtime) and refuses anything that is not a valid `.hzperf` (`415 invalid_capture`), a newer major format
  (`422 unsupported_format`) or over the size cap (`413 too_large`, default 64 MiB). It stores the bytes as uploaded,
  never re-encoded.
- **Ids:** 10 random base32 characters; links are unguessable, not listed anywhere.
- **Storage:** an S3-compatible bucket, configured through the `PERF_S3_*` environment variables.
- **Retention, two states:** every upload starts **temporary** and is deleted 1 hour after upload (enough to open it
  in the UI from another machine or hand it to an agent). `POST …/share` pins it as **shared**: it then lives 30 days
  (`PERF_SHARED_DAYS`) or until deleted with the token. A sweep runs every 5 minutes. When the bucket is above
  90 % of its size (`PERF_S3_*`), new uploads get `507 storage_full`; shared captures are never evicted early.
- **Abuse limits:** per-IP rate limit (default 20 uploads an hour), size cap, no executable content served (the bytes
  are only ever served with the capture content type).
- **The CLI:** `sunrise-perf share FILE` uploads and pins (posts to `PERF_UPLOAD_URL`, else `SUNRISE_PERF_CAPTURES`, else the address list's) and
  prints the link and delete token; `sunrise-perf upload FILE` makes a 1-hour temporary upload; `sunrise-perf summary|query|diff` accept a share link wherever they accept a file.
- **The game:** nothing uploads by itself. `[Share]` or `/profiler share [id]` uploads the capture in the background and prints a clickable `/perf/c/<id>` link in chat; a failure keeps the file and offers `/profiler share` to retry. An adjacent `.hzperf.share.json` receipt stores the endpoint and owner/delete token (mode 0600 on Unix), so a retry after a failed share pin reuses the upload; when the server no longer has that upload (404 or 410 on the pin) the capture is uploaded again and the receipt replaced. Control-socket, environment and dedicated report captures remain local unless explicitly shared through the CLI. Do not share the owner receipt.

## 8. `sunrise-perf mcp`

`sunrise-perf mcp` is an MCP server on stdio, in the dev tool, registered by a developer or agent with for example
`claude mcp add sunrise-perf -- sunrise-perf mcp`. It is a small JSON-RPC loop of its own, in the style of
`crates/sunrise-server/src/mcp.rs`, without depending on that crate. Each tool calls the same library function as the
CLI subcommand of the same name, so CLI and MCP replies are identical.

| Tool | Params | Returns |
|---|---|---|
| `perf_summary` | `file`, `baseline`, `budget`, `side`, `thread`, `slow` | the summary text (it has no structured form, so there is no `json` flag) |
| `perf_query` | `op`, `args`, `files`, `filters` | §6.3's envelope |
| `perf_diff` | `a`, `b`, `min_ms`, `side`, `thread`, `limit` | `{text, reply}`: the text table and the rows `diff --json` prints |
| `perf_list` | `dir` | captures with time, sides, kind, seconds, size |
| `perf_follow` | `file`, `cursor` | `{events, cursor, done}`: every `follow --json` event (health samples unthrottled) written since `cursor`, the next cursor, and `done: true` once every side has its `Stop` |

The tools open only files ending in `.hzperf`; `perf_diff` also takes benchmark-report `.json`. Anything else is refused whatever it holds. A `perf_follow` cursor is the number of top-level fields already read; each call re-reads the file, so no state outlives it.

What leaves the game: there are no `profile-summary`, `-query`, `-diff`, `-list` or `-export` rows in `sunrise-ctl`
(`crates/sunrise-client/src/bin/sunrise-ctl/commands.rs:314-617`). There are no such tools in `sunrise-server mcp`
(`crates/sunrise-server/src/mcp.rs:32-207`), and no `game_profile_*` tools in the launcher's MCP
(`https://github.com/sunrise-org/sunrise-launcher/blob/main/src/game_tools.rs:1-4`). An agent drives the game with `sunrise-ctl profile …`, as with every other
`sunrise-ctl` command, and reads the result with `sunrise-perf`.

## 9. Migration

| Today | After | Kept |
|---|---|---|
| `reports/perf-*.json` + `.txt` | `reports/profile-*.hzperf`; the command prints the path and the web UI's address | `sunrise-report`, `sunrise-server report` (same words); old files left in place |
| `sunrise-report --profile` (branch) | samples by default; `--no-samples` | `--profile` accepted as a no-op for one release |
| `sunrise-report monitor [MS\|off]` (branch) | sets the slow ring's threshold at runtime | same |
| `profile-*.html/.pb.gz/.folded` (branch, never shipped) | not written; the web UI and `sunrise-perf export` | none needed |
| `sunrise-ctl profile start\|stop\|status\|mark` (branch) | `sunrise-ctl profile [server\|client] …`; no side means both | same words |
| `SUNRISE_PROFILE=DIR` | writes a `.hzperf` into DIR at exit | same |
| `SUNRISE_SPIKES=MS` + `slow tick … : spans` / `slow frame` lines | threshold of the slow ring; no log line at all | env var |
| "Can't keep up!" (`dedicated.rs:316`) | unchanged, exactly as vanilla prints it | — |
| `SUNRISE_TRACE=FILE`, `trace FILE SECS`, `sunrise-trace SECS` | a timeline-only capture; with FILE, the `.hzperf` is written there, otherwise into `reports/`; Perfetto JSON comes from `sunrise-perf export --perfetto` | all three names |
| `SUNRISE_SHADER_PACK_TIMING` log | `profile client start --gpu` | env var: starts pass timing and logs where the capture goes |
| `SUNRISE_GPU_PASS_DETAIL` (branch) | `profile client start --gpu=detail` | env var |
| `server_bench.py --sunrise-report` / `--console-at` (branches) | `--profile[=ARGS]` | `--sunrise-report` as an alias for one release |
| `tools/bench_stats.py` (branch) | `sunrise-bench`'s Rust tests for `ab`; `sunrise-perf diff` for two captures | dropped |
| spec D `memory-diff A.json B.json` (spec) | `sunrise-perf query memory --diff` | not built |
| spec D `.hzap` + `tools/alloc_profile.py` (spec) | allocation samples in `samples` (kinds `alloc` and `live`, `crates/sunrise-threads/src/heap_sample.rs`) | |
| `pacing_bench.py` regex on `slow frame` lines | `sunrise-perf query ticks --side client --worst N` on its capture, frames over the threshold only | |

Docs: `docs/hosting.md:358-379` (report, trace, slow ticks), `docs/graphics.md:134-136`, `docs/benchmark.md:79-82`,
`docs/memory.md`, `docs/agent-control.md:152`, and `docs/sunrise-ctl-commands.md` (regenerated). New:
`docs/perf-platform.md` (this design), and a "Performance captures" section in `docs/hosting.md` for server owners:
how to run `sunrise-report`, where the file goes, how to open it in the web UI, and how to profile from a client with
level 4.

## 10. Overhead budgets

Each producer measures its own cost during the capture and writes it to `Stop.overhead`. The summary's `cost` line
prints it, and adds a warning when a budget is exceeded.

| Producer | When on | Budget | Known measurement |
|---|---|---|---|
| Health recorder and slow ring | always, in memory | < 0.05% of the tick/render thread; one `/proc` read per second off-thread | status.rs and the supervisor already sample at this rate |
| Spans aggregate | during a capture; always on dedicated servers (it feeds the slow ring) | ≤ 1% of MSPT | "usually well under 1%" (`docs/hosting.md`), calibrated per machine (`report.rs:282-293`) |
| CPU samples, 250 Hz | during a capture | < 1% of the sampled thread; writer < 0.5% of a core | ~0.05% + 0.13% of a core (measured during the sampler work) |
| Wall samples | `--wall` | < 1% of the sampled thread | same handler |
| Heap samples (`alloc`, `live`) | with the CPU samples, one session per process; every 512 KiB on average (`SUNRISE_HEAP_SAMPLE_KIB`, 0 turns it off) | < 3% of MSPT; off: one relaxed load per alloc and per free | 200 walking bots: 1.2% of the tick thread's CPU, most of it `.eh_frame` unwinding (~40-70 µs a sample without frame pointers); captures +22-35%. Off: within the margin of error |
| Context stores | always (plain stores) | < 2 ns each | within the margin of error |
| Alloc counters | `alloc-count` builds | +1-2 ns per allocation | `docs/memory.md` on `perf/alloc-count` |
| Counters | always | one relaxed atomic per `add` | |
| Mob cost timing | during a capture | 1 tick in 4, two clock reads per mob | `tick_profile.rs:4-5`, `:16` |
| GPU pass timing | `--gpu` | ≤ 0.1 ms GPU per frame; never a CPU wait | async readback (`pack_timing.rs:16-20`) |
| GPU detail | `--gpu=detail` | half the timed frames, plus one calibration wait at enable | C's alternation (`perf/gpu-pass-detail-output:…/pack_timing.rs:342-353`, `:767`) |
| Timeline | `--timeline` | ≤ 3% while on; capped at 60 s | global mutex per span (`spans.rs:335`, `:363`) |
| Memory snapshots | during a capture | The client copies column references, then counts the sections off the frame thread. The client never waits for the server reply. | |
| Writer: encode, deflate, sync flush per field | during a capture | off the game threads; never blocks a tick; < 0.5% of a core | sync flush costs a few bytes per field |
| Symbolization | at stop | off the game threads | already on the "sunrise-profile-report" thread |
| Remote transfer | after stop | ≤ 256 KiB/s, behind gameplay packets | |

## 11. Decision log (review of 2026-11-07)

| # | Decision |
|---|---|
| Q1 | All three audiences (agents, server owners, developers) from day one; built by volunteers, no number stated. |
| Q2 | Protobuf, extension `.hzperf`. Chosen for schema-as-contract, decode speed and memory, and timeline scale (the 2-min profile is 547 KB as columnar JSON, 120 KB deflated). |
| Q3 | Files only in v1; the counter registry is label-ready, so a Prometheus exporter is one small PR later. |
| Q4 | The game ships only `sunrise-perf-format` (generated types, gzip writer, health recorder; Q4's original "framed writer" is superseded by Q9). Everything that reads lives in `sunrise-perf`, a separate dev tool built from source (not in the release folders since #2442), including `sunrise-perf mcp` and the wasm build. No reading commands or MCP tools in sunrise-ctl or sunrise-server; the game prints the path and the web UI's address. |
| Q5 | Local files first: nothing uploads unless the player presses Share (§7.3). |
| Q9 | One gzip stream holding one protobuf `Capture`; no frames, index, crash recovery or partial reads; our tools only. The live-follow rules (§3.2) are part of the contract. |
| Q10 | Whole-file gzip/deflate, pure Rust (`flate2`). |
| Q11 | The `.proto` files are the contract. No JSON export for now, but nothing that breaks the canonical JSON mapping. |
| Q12 | Codegen with `protox` in `build.rs`. |
| Q13 | No size budget for now; compile flags later if needed. |
| Q14 | `sunrise-ctl profile start\|stop\|status\|mark` stays in the game as a trigger. |
| Q16 | No always-on health file; if ever added, off by default. The in-memory rings stay. |
| Q17 | `sunrise-report` samples by default; `--no-samples` turns it off. |
| Q18 | Client captures go to `<game home>/reports/`; retention keeps 30 files or 1 GiB, and renamed files are untouched. |
| Q19, Q23 | Sunrise's slow-tick and slow-frame span lists leave the log entirely. Vanilla's "Can't keep up!" stays exactly as vanilla prints it. |
| Q20 | `tools/bench_stats.py` is dropped. |
| Q21 | The web UI loads `sunrise-perf` as wasm for reading, queries and statistics; the UI only draws. |
| Q22, Q24 | `sunrise-ctl profile server\|client`; no side means both, in one capture. A dedicated or remote server needs operator level 4 (as vanilla's `/perf`; this refines Q22's "admin"). The capture is sent back in rate-limited chunks over a Sunrise-only channel, a copy stays in the server's `reports/`, and the server logs who profiled and when. Non-Sunrise servers: "this server isn't running Sunrise". |
| B | `sunrise-perf` is built from source by whoever needs it (agents included); no published dev artifact. |
| C | The `sunrise-ctl profile` trigger is exposed over MCP (`mcp: true`). |
| D | `ab_bench.py`'s relaunch mode calls `sunrise-perf diff` instead of the dropped `bench_stats.py`. |
| E | New dependencies `prost`, `prost-build`, `protox` accepted. |
| G | No CODEOWNERS: the contract changes through review like any other code. |
| J | `sunrise-perf-format::files` (capture file naming, retention, the saved line, `is_complete`) lives in the format crate although §2.1 lists three things: `sunrise-server` writes and finds captures too and cannot depend on `sunrise-client`. Do not move it back. |

## Capture-wide timing lows

`SpanSummary.timing` optionally records the unit count and average duration of the slowest 1% and 0.1% of all captured frames or ticks. Each tail contains `ceil(count / 100)` or `ceil(count / 1000)` units. These are tail means, not p99 or p99.9 thresholds. The recorder retains up to one million f32 durations per active side (about 4 MiB), sorts once at capture completion, and writes only the summary. Invalid durations or exceeding that bound omit the timing summary instead of silently using a partial sample.

`sunrise-perf query meta` and the shared WASM reader expose `timing.count`, `slowest_1pct_ms`, `slowest_01pct_ms`, `low_1pct`, and `low_01pct`. FPS lows are `1000 / tail_mean_ms`. Tick lows are work-based TPS capacity, `min(20, 1000 / tail_mean_ms)`, and exclude scheduling delays. The website shows both lows and both tail durations, with the captured count and rounding rule. Old captures remain readable and have no timing lows; the reader never reconstructs them from health percentiles, coarse buckets, or the small worst-unit list. Benchmarks already store both FPS lows and the website exposes both.
