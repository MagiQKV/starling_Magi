//! `sunrise-report [SECONDS]` and `sunrise-trace [SECONDS]` on the dedicated server's console, and `SUNRISE_TRACE`: record a window of ticks into `reports/profile-<time>Z.hzperf`.
use super::super::memory::{MEMORY_EVERY_S, flatten_report};
use super::super::{
    Dim,
    perf_remote::{Asked, Done},
    profile_capture_common::shown,
    tick_profile,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
pub(in crate::game) use sunrise_gameplay::dedicated::report::*;
use sunrise_level::chunk_streamer::job_stats;
use sunrise_perf_format::{
    files,
    v1::{GpuMode, Start, StopReason, SunriseOptions, Trigger},
};
use sunrise_sim::perf_net::Refusal;
use sunrise_sim::perf_types::Threads;
use sunrise_sim::server_perf::{
    self, CaptureEnd, CaptureOptions, SamplerOptions, ServerPerf, WorldCounts,
    traffic::{Conn, Wire},
    world::{LevelCounts, MobCost, MobCosts, WorkerJobs},
};
use sunrise_world::level::BlockId;

/// What a capture is asked to record, and how it was asked.
pub struct Plan {
    pub seconds: u32,
    pub samples: bool,
    pub timeline: bool,
    /// Where the capture is written when it is not `reports/`.
    pub file: Option<PathBuf>,
    pub trigger: Trigger,
    pub sampler: SamplerOptions,
}

/// Logs the captures whose files are done; with `wait`, every one still being finished.
pub(in crate::game::server_side) fn log_saved(perf: &mut ServerPerf, wait: bool) -> Vec<Done> {
    perf.take_saved(wait)
        .into_iter()
        .map(|saved| match saved {
            Ok(saved) => {
                for path in &saved.deleted {
                    log::info!("Sunrise: removed the oldest capture {}", path.display());
                }
                log::info!("Sunrise: {}", files::saved_line(&saved.path));
                Done::Saved {
                    path: shown(&saved.path),
                    file: saved.path.clone(),
                    removed: saved.deleted.iter().map(|p| shown(p)).collect(),
                }
            }
            Err(e) => {
                log::error!("Sunrise: could not write the performance capture: {e}");
                Done::Failed
            }
        })
        .collect()
}

impl crate::game::ServerGame<'_> {
    /// Starts a report: the recording the game side needs and the capture beside it.
    pub(super) fn record_report(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
        plan: &Plan,
    ) -> Option<PathBuf> {
        state.report = Some(Recording::start(plan.seconds));
        self.start_perf_capture(lp, state, plan)
    }

    /// Begins and ends the captures guests asked for, between two ticks.
    pub(super) fn serve_perf_requests(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
    ) {
        self.pump_perf_files();
        for asked in self.take_perf_asked() {
            match asked {
                Asked::Start { conn, name, wanted } => {
                    if state.report.is_some() || state.perf.capturing() || state.perf.finishing() {
                        self.perf_refused(conn, Refusal::AlreadyRunning);
                        continue;
                    }
                    let options = wanted.options();
                    let plan = Plan {
                        seconds: options.seconds.unwrap_or(MAX_SECONDS),
                        samples: options.samples,
                        timeline: options.timeline,
                        file: None,
                        trigger: Trigger::Remote,
                        sampler: SamplerOptions {
                            hz: options.hz,
                            over_ms: options.over_ms,
                            wall: options.wall,
                            all_threads: options.threads == Threads::All,
                        },
                    };
                    match self.record_report(lp, state, &plan) {
                        Some(path) => self.perf_started(conn, name, &wanted, &shown(&path)),
                        None => {
                            state.report = None;
                            log::error!("Sunrise: {name}'s server profile did not start");
                            self.perf_refused(conn, Refusal::Failed);
                        }
                    }
                }
                Asked::Stop(reason) => self.finish_perf_capture(lp, state, reason),
            }
        }
    }

    /// Opens the `.hzperf` that records beside a report, and logs where it goes.
    pub(super) fn start_perf_capture(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
        plan: &Plan,
    ) -> Option<PathBuf> {
        let options = self.capture_options(
            lp,
            plan,
            (state.view, state.max_players, state.compression),
            state.sunrise,
        );
        let t = state.perf_epoch.elapsed().as_secs_f64();
        match state.perf.start_capture(t, Path::new("reports"), options) {
            Ok(path) => {
                state.memory_due = None;
                log::info!("Sunrise: capturing to {}", path.display());
                Some(path)
            }
            Err(e) => {
                log::error!("Sunrise: could not start the performance capture: {e}");
                None
            }
        }
    }

    /// Every block's name by the id the sampler's context holds.
    pub(in crate::game::server_side) fn block_names(&self) -> Vec<String> {
        let table = &self.common.res.behaviours().table;
        (0..table.block_count() as u16)
            .map(|id| table.info(BlockId(id)).name.to_string())
            .collect()
    }

    /// What a capture of `plan` records of the server as it starts: the typed allowlists, the world and the connections.
    pub fn capture_options(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        plan: &Plan,
        (view, max_players, compression): ((u32, u32), usize, i32),
        sunrise: SunriseOptions,
    ) -> CaptureOptions {
        let start = Start {
            build: Some(server_perf::build()),
            machine: Some(server_perf::machine(server_perf::hardware())),
            settings: Some(server_perf::settings(
                view.0,
                view.1,
                max_players as u32,
                compression,
            )),
            mods: self.common.perf_mods(),
            game_rules: Some(server_perf::game_rules(&self.common.ui.rules)),
            sunrise_options: Some(sunrise),
            players: self.server.lan.as_ref().map_or(0, |h| {
                h.hub
                    .guests
                    .iter()
                    .filter(|g| g.participates_online())
                    .count() as u32
            }),
            ..Start::default()
        };
        CaptureOptions {
            window_s: Some(f64::from(plan.seconds)),
            trigger: plan.trigger,
            start,
            samples: plan.samples,
            sampler: plan.sampler,
            block_names: self.block_names(),
            levels: self.level_counts(lp),
            wire: self.wire_bytes(),
            gpu: GpuMode::Unspecified,
            timeline: plan.timeline.then(Default::default),
            file: plan.file.clone(),
        }
    }

    fn active_perf_view<'a>(
        &self,
        lp: &'a crate::game::server_side::ServerTurn,
    ) -> super::super::levels::EntityCountView<'a> {
        crate::game::levels::entity_counts(&lp.common.lv)
    }

    /// All typed entities in the active dimension, without allocating.
    pub(in crate::game) fn perf_entity_count(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> usize {
        self.active_perf_view(lp).total()
    }

    /// Health samples count every typed family using lengths only.
    pub fn perf_world_counts(&self, lp: &crate::game::server_side::ServerTurn) -> WorldCounts {
        let (mut chunks, mut entities) =
            (lp.common.lv.world.chunks.len(), self.perf_entity_count(lp));
        for (_, world, view) in self.server.levels.0.home_perf_views() {
            chunks += world.chunks.len();
            entities += view.total();
        }
        WorldCounts {
            players: self.server.lan.as_ref().map_or(0, |h| {
                h.hub
                    .guests
                    .iter()
                    .filter(|g| g.participates_online())
                    .count() as u32
            }),
            chunks: chunks as u32,
            entities: entities as u32,
        }
    }

    /// Capture snapshots resolve registry labels; gauges use the same view without labels.
    pub(in crate::game::server_side) fn level_counts(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Vec<LevelCounts> {
        let level = |dim: Dim,
                     world: &sunrise_level::world::World,
                     view: super::super::levels::EntityCountView<'_>| {
            let mut block_entities = BTreeMap::<String, u32>::new(); // LOOKUP
            // ORDER-FREE: counts summed into a sorted map
            for entity in world.block_entities.values() {
                *block_entities.entry(entity.id().to_owned()).or_default() += 1;
            }
            LevelCounts {
                dimension: dim.id().to_owned(),
                chunks: world.chunks.len() as u32,
                entities: view.registry_counts(),
                block_entities: block_entities.into_iter().collect(), // ORDER-FREE: sorted keys
            }
        };
        std::iter::once(level(
            lp.common.lv.dim(),
            &lp.common.lv.world,
            self.active_perf_view(lp),
        ))
        .chain(
            self.server
                .levels
                .0
                .home_perf_views()
                .map(|(dim, world, view)| level(dim, world, view)),
        )
        .collect()
    }

    /// Each player's connection: wire bytes (in, out), name, brand and view distance.
    pub fn wire_bytes(&self) -> Wire {
        self.server.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter_map(|g| {
                    Some(Conn {
                        id: g.conn,
                        bytes: g.sender.wire_bytes()?,
                        name: g.name.clone(),
                        brand: g.brand.clone(),
                        view_distance: g.view_distance.max(0) as u32,
                    })
                })
                .collect()
        })
    }

    fn take_server_memory_snapshot(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
        label: &str,
    ) {
        if let Some(cost) = state.perf.memory_cost() {
            let rows = cost.measure(|| flatten_report(&self.memory_value(lp)));
            let t = state.perf_epoch.elapsed().as_secs_f64();
            state.perf.memory_snapshot(t, label, &rows);
        }
    }

    /// A capture's memory snapshots: one as it starts, then every `MEMORY_EVERY_S`.
    pub(super) fn poll_server_memory_snapshot(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
    ) {
        if !state.perf.capturing() {
            state.memory_due = None;
            return;
        }
        let now = state.perf_epoch.elapsed().as_secs_f64();
        match state.memory_due {
            None => {
                self.take_server_memory_snapshot(lp, state, "start");
                state.memory_due = Some((now + MEMORY_EVERY_S, 0));
            }
            Some((due, taken)) if now >= due => {
                let taken = taken + 1;
                let label = format!("{}s", u64::from(taken) * MEMORY_EVERY_S as u64);
                self.take_server_memory_snapshot(lp, state, &label);
                state.memory_due = Some((due + MEMORY_EVERY_S, taken));
            }
            Some(_) => {}
        }
    }

    /// Waits until `next`, polling memory snapshots and recording between-tick streaming only while capturing.
    pub(super) fn wait_for_next_dedicated_tick(
        &mut self,
        state: &mut super::ServerState,
        next: &mut Instant,
        paused: bool,
    ) -> (Instant, Option<Duration>, Duration, Instant) {
        if !state.perf.capturing() {
            let wait_start = Instant::now();
            let (behind, idle) =
                self.with_turn(|g, lp| g.wait_for_next_server_tick(lp, next, paused));
            return (wait_start, behind, idle, Instant::now());
        }
        self.with_turn(|g, lp| g.poll_server_memory_snapshot(lp, state));
        let wait_start = Instant::now();
        let (behind, idle) =
            self.with_turn(|g, lp| g.wait_for_next_server_tick_with::<true>(lp, next, paused));
        // `MinecraftServer.finishMeasuringTaskExecutionTime` ends the wait phase before reporting.
        let tick_end = Instant::now();
        state
            .perf
            .between_tick_chunk_streaming(&sunrise_level::spans::take_raw());
        (wait_start, behind, idle, tick_end)
    }

    /// Ends the capture and the recording beside it, if they run; `log_saved` reports the file when it is done.
    pub(super) fn finish_perf_capture(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        state: &mut super::ServerState,
        reason: StopReason,
    ) {
        let recording = state.report.take();
        state.memory_due = None;
        if !state.perf.capturing() {
            return;
        }
        self.take_server_memory_snapshot(lp, state, "stop");
        let end = recording.map_or_else(CaptureEnd::default, |r| self.capture_end(lp, &r));
        let t = state.perf_epoch.elapsed().as_secs_f64();
        state.perf.begin_stop(t, reason, end);
    }

    /// What a finished recording leaves for the capture: the world as it stands, the sampled mob costs and the workers' time.
    pub fn capture_end(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        recording: &Recording,
    ) -> CaptureEnd {
        let span_ns = span_cost_nanos();
        let mob_ns = tick_profile::sample_cost_nanos();
        // Release this recording's span request; other recordings or SUNRISE_SPIKES may remain.
        if recording.all_threads {
            tick_profile::want_spans(tick_profile::SPANS_REPORT, false);
        }
        job_stats::enable(false);
        CaptureEnd {
            levels: self.level_counts(lp),
            mob_costs: MobCosts {
                costs: tick_profile::take()
                    .into_iter()
                    .map(|c| MobCost {
                        dimension: c.dimension.to_owned(),
                        kind: c.kind,
                        nanos: c.nanos,
                        mob_ticks: c.mob_ticks,
                    })
                    .collect(),
                sampled_ticks: recording.sampled_ticks,
            },
            jobs: job_stats::take()
                .into_iter()
                .map(|(kind, nanos, count)| WorkerJobs {
                    kind: kind.to_owned(),
                    nanos,
                    count,
                })
                .collect(),
            wire: self.wire_bytes(),
            span_ns,
            mob_ns,
            gpu: None,
            bench: Vec::new(),
        }
    }
}

use sunrise_gameplay_common::game::memory_common::MemoryCommonGameExt1 as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::commands::pregen::PregenTask;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, mpsc};
    use sunrise_perf_format::{
        BETWEEN_TICK_CHUNK_STREAMING, PartMerger, ProtoMessage, v1::Capture,
    };
    use sunrise_server_files::user_lists::{BanList, IpBanList, OpList, WhiteList};
    use sunrise_sim::pregen::{Pregen, Shape};

    struct ClearSpans;

    impl Drop for ClearSpans {
        fn drop(&mut self) {
            let _ = sunrise_level::spans::take_raw();
        }
    }

    fn queue_pregen(game: &mut crate::game::ServerGame<'_>) {
        let now = Instant::now();
        game.server.cmds.0.pregen = Some(PregenTask {
            pregen: Pregen::new((0, 0), 0, Shape::Square),
            dim: Dim::Overworld,
            paused: false,
            ran: Duration::ZERO,
            resumed: now,
            reported: now,
            moved: now,
            owner: None,
        });
    }

    fn decode_server_capture(path: &Path) -> Capture {
        let bytes = std::fs::read(path).unwrap();
        let mut merger = PartMerger::new();
        let inflated = merger.push(&bytes).unwrap();
        merger.finish().unwrap();
        Capture::decode(inflated.as_slice()).unwrap()
    }

    fn span_name(capture: &Capture, id: u32) -> &str {
        capture
            .strings
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.text.as_str())
            .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn wait_for_next_dedicated_tick_records_between_tick_streaming_only_while_capturing() {
        let _lock = tick_profile::spans_test_lock();
        let _clear = ClearSpans;
        let _ = sunrise_level::spans::take_raw();
        let dir = tempfile::tempdir().unwrap();
        let capture_path = dir.path().join("capture.hzperf");
        let (_tx, console) = mpsc::channel();
        let lists = super::super::Lists {
            ops: OpList::new(dir.path().join("ops.json")),
            white: WhiteList::new(dir.path().join("whitelist.json")),
            bans: BanList::new(dir.path().join("banned-players.json")),
            ip_bans: IpBanList::new(dir.path().join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
        };
        let mut state = super::super::ServerState {
            lists: Arc::new(Mutex::new(lists)),
            console,
            empty_ticks: 0,
            pause_when_empty_seconds: 0,
            ticks: VecDeque::new(),
            paused: false,
            broadcast_console: false,
            broadcast_rcon: false,
            op_level: 4,
            report: None,
            memory_due: None,
            perf: ServerPerf::new(0.0, 250.0),
            perf_epoch: Instant::now(),
            sunrise: SunriseOptions::default(),
            view: (2, 2),
            max_players: 1,
            compression: 256,
            game_mode: 0,
            force_game_mode: false,
        };
        let mut resources = None;
        let mut fixture = crate::game::game_tests::tests::server_game(&mut resources);
        let game = fixture.game_mut();

        queue_pregen(game);
        let _ = sunrise_level::spans::take_raw();
        let mut next = Instant::now();
        let _ = game.wait_for_next_dedicated_tick(&mut state, &mut next, false);
        assert!(
            !sunrise_level::spans::take_raw()
                .iter()
                .any(|s| s.name == BETWEEN_TICK_CHUNK_STREAMING)
        );
        assert!(state.memory_due.is_none());

        let plan = Plan {
            seconds: 60,
            samples: false,
            timeline: false,
            file: Some(capture_path.clone()),
            trigger: Trigger::Console,
            sampler: SamplerOptions::default(),
        };
        game.with_turn(|g, lp| {
            let path = g.record_report(lp, &mut state, &plan);
            assert_eq!(path.as_deref(), Some(capture_path.as_path()));
            let mut tick_detail = None;
            g.tick_server_spans(lp, false, |timing| {
                if let Some(recording) = &mut state.report {
                    recording.add(false);
                }
                tick_detail = Some(sunrise_sim::server_perf::TickDetail {
                    cpu_ms: timing.cpu_ms,
                    spans: timing.raw,
                });
            })
            .unwrap();
            state.perf.tick(
                state.perf_epoch.elapsed().as_secs_f64(),
                1.0,
                tick_detail,
                || g.perf_world_counts(lp),
                || g.wire_bytes(),
            );
        });
        queue_pregen(game);
        let mut next = Instant::now();
        let _ = game.wait_for_next_dedicated_tick(&mut state, &mut next, false);
        assert!(state.memory_due.is_some());
        game.with_turn(|g, lp| g.finish_perf_capture(lp, &mut state, StopReason::Normal));
        assert!(state.memory_due.is_none());
        let saved = state.perf.take_saved(true).pop().unwrap().unwrap();
        let capture = decode_server_capture(&saved.path);
        let summary = &capture.spans[0];
        let between = summary
            .between_tick_chunk_streaming
            .as_ref()
            .expect("expected between_tick_chunk_streaming summary");
        assert_eq!(
            span_name(&capture, between.name),
            BETWEEN_TICK_CHUNK_STREAMING
        );
        assert!(between.seen >= 1);
        assert!(between.wall_ms >= 0.0);
        assert!(
            !summary
                .spans
                .iter()
                .any(|s| span_name(&capture, s.name) == BETWEEN_TICK_CHUNK_STREAMING)
        );
    }
}
