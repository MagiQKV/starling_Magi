use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

/// FNV-1a 64-bit digest for deterministic per-bot workload fingerprints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Digest(u64);

impl Digest {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    pub(crate) fn new() -> Self {
        Self(Self::OFFSET)
    }

    fn mix_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    pub(crate) fn mix_u64(&mut self, v: u64) {
        self.mix_bytes(&v.to_le_bytes());
    }

    pub(crate) fn mix_u32(&mut self, v: u32) {
        self.mix_bytes(&v.to_le_bytes());
    }

    pub(crate) fn mix_i32(&mut self, v: i32) {
        self.mix_bytes(&v.to_le_bytes());
    }

    pub(crate) fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

impl Default for Digest {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn chunk_of(pos: [f64; 3]) -> [i32; 2] {
    [(pos[0].floor() as i32) >> 4, (pos[2].floor() as i32) >> 4]
}

/// Per-bot spatial, movement and target trace accumulated over a measurement window.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) struct BotTrace {
    pub(crate) start_chunk: Option<[i32; 2]>,
    pub(crate) end_chunk: Option<[i32; 2]>,
    pub(crate) chunk_transitions: u64,
    pub(crate) chunks_digest: Digest,
    pub(crate) moves_digest: Digest,
    pub(crate) targets_digest: Digest,
}

impl BotTrace {
    pub(crate) fn reset(&mut self, chunk: Option<[i32; 2]>) {
        self.start_chunk = chunk;
        self.end_chunk = chunk;
        self.chunk_transitions = 0;
        self.chunks_digest = Digest::new();
        if let Some([cx, cz]) = chunk {
            self.chunks_digest.mix_i32(cx);
            self.chunks_digest.mix_i32(cz);
        }
        self.moves_digest = Digest::new();
        self.targets_digest = Digest::new();
    }

    pub(crate) fn record_chunk(&mut self, tick: u64, chunk: [i32; 2]) {
        if self.start_chunk.is_none() {
            self.reset(Some(chunk));
        } else if self.end_chunk != Some(chunk) {
            self.end_chunk = Some(chunk);
            self.chunk_transitions += 1;
            self.chunks_digest.mix_u64(tick);
            self.chunks_digest.mix_i32(chunk[0]);
            self.chunks_digest.mix_i32(chunk[1]);
        }
    }

    pub(crate) fn record_move(
        &mut self,
        tick: u64,
        pos: [f64; 3],
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        self.moves_digest.mix_u64(tick);
        self.moves_digest.mix_u64(pos[0].to_bits());
        self.moves_digest.mix_u64(pos[1].to_bits());
        self.moves_digest.mix_u64(pos[2].to_bits());
        self.moves_digest.mix_u32(yaw.to_bits());
        self.moves_digest.mix_u32(pitch.to_bits());
        self.moves_digest.mix_u64(u64::from(on_ground));
    }

    pub(crate) fn record_hotbar(&mut self, tick: u64, slot: i16) {
        self.targets_digest.mix_u64(1);
        self.targets_digest.mix_u64(tick);
        self.targets_digest.mix_i32(i32::from(slot));
    }

    pub(crate) fn record_placement(&mut self, tick: u64, pos: [i32; 3], face: i32) {
        self.targets_digest.mix_u64(2);
        self.targets_digest.mix_u64(tick);
        self.targets_digest.mix_i32(pos[0]);
        self.targets_digest.mix_i32(pos[1]);
        self.targets_digest.mix_i32(pos[2]);
        self.targets_digest.mix_i32(face);
    }

    pub(crate) fn record_attack(&mut self, tick: u64, target_pos: [f64; 3]) {
        self.targets_digest.mix_u64(3);
        self.targets_digest.mix_u64(tick);
        self.targets_digest.mix_i32(target_pos[0].floor() as i32);
        self.targets_digest.mix_i32(target_pos[1].floor() as i32);
        self.targets_digest.mix_i32(target_pos[2].floor() as i32);
    }

    pub(crate) fn record_move_target(&mut self, tick: u64, target: [f64; 3]) {
        self.targets_digest.mix_u64(4);
        self.targets_digest.mix_u64(tick);
        self.targets_digest.mix_i32(target[0].floor() as i32);
        self.targets_digest.mix_i32(target[2].floor() as i32);
    }

    pub(crate) fn record_heading(&mut self, tick: u64, heading: f64) {
        self.targets_digest.mix_u64(5);
        self.targets_digest.mix_u64(tick);
        self.targets_digest.mix_u64(heading.to_bits());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundaryKind {
    Snapshot,
    GameTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundaryRequest {
    pub(crate) bot_tick: u64,
    pub(crate) kind: BoundaryKind,
    pub(crate) reset_trace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DrainOutcome {
    Drained(i64),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FenceStep {
    Done,
    Retry,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GametimeAction {
    None,
    EmitBoundary {
        bot_tick: u64,
        drained_game_tick: i64,
        game_tick: i64,
    },
}

struct DrainState {
    replied: Vec<bool>,
    remaining: usize,
    max_tick: Option<i64>,
    error: Option<String>,
}

struct FenceState {
    bot_tick: u64,
    drained_game_tick: i64,
    awaiting_reply: bool,
    retry_ready: bool,
    error: Option<String>,
}

#[derive(Default)]
struct CohortState {
    released_tick: u64,
    limit_tick: u64,
    waiting_for_all: bool,
    pending: Option<BoundaryRequest>,
    drain: Option<DrainState>,
    fence: Option<FenceState>,
    trace_gen: u64,
    stopped: bool,
}

/// Synchronizes controlled bot ticks in lockstep at 20 Hz and coordinates all-bot drain/fence boundaries.
pub(crate) struct Cohort {
    state: Mutex<CohortState>,
    tick_cv: Condvar,
    pacer_cv: Condvar,
    done_cv: Condvar,
}

impl Default for Cohort {
    fn default() -> Self {
        Self {
            state: Mutex::new(CohortState::default()),
            tick_cv: Condvar::new(),
            pacer_cv: Condvar::new(),
            done_cv: Condvar::new(),
        }
    }
}

impl Cohort {
    fn lock(&self) -> std::sync::MutexGuard<'_, CohortState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn run_free(&self) {
        let mut s = self.lock();
        s.limit_tick = u64::MAX;
        s.pending = None;
        self.pacer_cv.notify_all();
        self.tick_cv.notify_all();
    }

    pub(crate) fn schedule(
        &self,
        target_tick: Option<u64>,
        kind: BoundaryKind,
        reset_trace: bool,
    ) -> u64 {
        let mut s = self.lock();
        let target = target_tick.map_or(s.released_tick, |n| n.max(s.released_tick));
        s.limit_tick = target;
        s.pending = Some(BoundaryRequest {
            bot_tick: target,
            kind,
            reset_trace,
        });
        self.pacer_cv.notify_all();
        self.tick_cv.notify_all();
        self.done_cv.notify_all();
        target
    }

    pub(crate) fn stop(&self) {
        let mut s = self.lock();
        s.stopped = true;
        self.tick_cv.notify_all();
        self.pacer_cv.notify_all();
        self.done_cv.notify_all();
    }

    pub(crate) fn bump_trace_gen(&self) -> u64 {
        let mut s = self.lock();
        s.trace_gen += 1;
        s.trace_gen
    }

    pub(crate) fn begin_drain(&self, bot_count: usize) {
        let mut s = self.lock();
        s.fence = None;
        s.drain = Some(DrainState {
            replied: vec![false; bot_count],
            remaining: bot_count,
            max_tick: None,
            error: None,
        });
    }

    pub(crate) fn fail_drain(&self, reason: String) {
        let mut s = self.lock();
        if let Some(drain) = s.drain.as_mut()
            && drain.error.is_none()
        {
            drain.error = Some(reason);
        }
        self.done_cv.notify_all();
    }

    pub(crate) fn wait_drain(&self, timeout: Duration) -> DrainOutcome {
        let deadline = Instant::now() + timeout;
        let mut s = self.lock();
        loop {
            if s.stopped {
                s.drain = None;
                return DrainOutcome::Failed("bot driver stopped during drain barrier".into());
            }
            let Some(drain) = s.drain.as_ref() else {
                return DrainOutcome::Failed("drain barrier was not armed".into());
            };
            if let Some(err) = drain.error.clone() {
                s.drain = None;
                return DrainOutcome::Failed(err);
            }
            if drain.remaining == 0 {
                let tick = drain.max_tick;
                s.drain = None;
                return match tick {
                    Some(t) => DrainOutcome::Drained(t),
                    None => DrainOutcome::Failed("drain barrier had zero bots".into()),
                };
            }
            let now = Instant::now();
            if now >= deadline {
                let missing = drain.remaining;
                s.drain = None;
                return DrainOutcome::Failed(format!(
                    "drain barrier timed out waiting for {missing} bot gametime replies"
                ));
            }
            let (guard, _) = self
                .done_cv
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s = guard;
        }
    }

    pub(crate) fn begin_fence(&self, bot_tick: u64, drained_game_tick: i64) {
        let mut s = self.lock();
        s.fence = Some(FenceState {
            bot_tick,
            drained_game_tick,
            awaiting_reply: true,
            retry_ready: false,
            error: None,
        });
    }

    pub(crate) fn arm_fence_retry(&self) {
        let mut s = self.lock();
        if let Some(fence) = s.fence.as_mut() {
            fence.awaiting_reply = true;
            fence.retry_ready = false;
        }
    }

    pub(crate) fn fail_fence(&self, reason: String) {
        let mut s = self.lock();
        if let Some(fence) = s.fence.as_mut()
            && fence.error.is_none()
        {
            fence.error = Some(reason);
        }
        self.done_cv.notify_all();
    }

    pub(crate) fn clear_fence(&self) {
        self.lock().fence = None;
    }

    pub(crate) fn on_debug_sample(&self) {
        let mut s = self.lock();
        if let Some(fence) = s.fence.as_mut()
            && !fence.awaiting_reply
        {
            fence.retry_ready = true;
            self.done_cv.notify_all();
        }
    }

    pub(crate) fn wait_fence_step(&self, backoff: Duration, deadline: Instant) -> FenceStep {
        let mut s = self.lock();
        let mut retry_at: Option<Instant> = None;
        loop {
            if s.stopped {
                s.fence = None;
                return FenceStep::Failed("bot driver stopped during fence barrier".into());
            }
            let Some(fence) = s.fence.as_ref() else {
                return FenceStep::Done;
            };
            if let Some(err) = fence.error.clone() {
                s.fence = None;
                return FenceStep::Failed(err);
            }
            let now = Instant::now();
            if now >= deadline {
                s.fence = None;
                return FenceStep::Failed(
                    "fence barrier timed out waiting for server tick to advance past drain".into(),
                );
            }
            if !fence.awaiting_reply {
                if fence.retry_ready {
                    return FenceStep::Retry;
                }
                let due = *retry_at.get_or_insert(now + backoff);
                if now >= due {
                    return FenceStep::Retry;
                }
                let wait = due.min(deadline) - now;
                let (guard, _) = self
                    .done_cv
                    .wait_timeout(s, wait)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                s = guard;
                continue;
            }
            let (guard, _) = self
                .done_cv
                .wait_timeout(s, deadline - now)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            s = guard;
        }
    }

    pub(crate) fn on_gametime_reply(&self, bot_index: usize, tick: i64) -> GametimeAction {
        let mut s = self.lock();
        if let Some(drain) = s.drain.as_mut() {
            if let Some(slot) = drain.replied.get_mut(bot_index)
                && !*slot
            {
                *slot = true;
                drain.remaining -= 1;
                drain.max_tick = Some(drain.max_tick.map_or(tick, |m| m.max(tick)));
                if drain.remaining == 0 {
                    self.done_cv.notify_all();
                }
            }
            return GametimeAction::None;
        }
        if bot_index == 0
            && let Some(fence) = s.fence.as_mut()
            && fence.awaiting_reply
        {
            if tick > fence.drained_game_tick {
                let bot_tick = fence.bot_tick;
                let drained_game_tick = fence.drained_game_tick;
                s.fence = None;
                self.done_cv.notify_all();
                return GametimeAction::EmitBoundary {
                    bot_tick,
                    drained_game_tick,
                    game_tick: tick,
                };
            }
            fence.awaiting_reply = false;
            self.done_cv.notify_all();
        }
        GametimeAction::None
    }

    pub(crate) fn on_bot_offline(&self, bot_index: usize) {
        let mut s = self.lock();
        if let Some(drain) = s.drain.as_mut()
            && drain.replied.get(bot_index).is_some_and(|done| !*done)
            && drain.error.is_none()
        {
            drain.error = Some(format!("bot {bot_index} disconnected before drain reply"));
        }
        if bot_index == 0
            && let Some(fence) = s.fence.as_mut()
            && fence.error.is_none()
        {
            fence.error = Some("observer disconnected before fence reply".into());
        }
        self.tick_cv.notify_all();
        self.done_cv.notify_all();
    }

    pub(crate) fn notify_bot_change(&self) {
        let _s = self.lock();
        self.tick_cv.notify_all();
        self.done_cv.notify_all();
    }

    pub(crate) fn notify_bot_completed(&self, completed_tick: u64) {
        let s = self.lock();
        if s.waiting_for_all && completed_tick >= s.released_tick {
            self.done_cv.notify_all();
        }
    }

    /// Blocks a controlled bot until tick `completed + 1` is released; returns `(next_tick, trace_gen)`.
    pub(crate) fn wait_for_tick(
        &self,
        completed: u64,
        still_running: impl Fn() -> bool,
    ) -> Option<(u64, u64)> {
        let mut s = self.lock();
        while !s.stopped && still_running() {
            if s.released_tick > completed {
                return Some((completed + 1, s.trace_gen));
            }
            s = self
                .tick_cv
                .wait(s)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        None
    }

    /// Runs the 20 Hz lockstep pacer until `stop()`, never releasing tick `t + 1` before all live bots finish `t`.
    pub(crate) fn run_pacer(
        &self,
        tick_interval: Duration,
        all_reached: impl Fn(u64) -> bool,
        mut on_boundary: impl FnMut(BoundaryRequest),
    ) {
        let mut next_tick_at: Option<Instant> = None;
        loop {
            let boundary = {
                let mut s = self.lock();
                loop {
                    if s.stopped {
                        return;
                    }
                    if s.released_tick < s.limit_tick {
                        while !s.stopped && !all_reached(s.released_tick) {
                            s.waiting_for_all = true;
                            s = self
                                .done_cv
                                .wait(s)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                        s.waiting_for_all = false;
                        if s.stopped {
                            return;
                        }
                        if s.released_tick >= s.limit_tick {
                            continue;
                        }
                        let now = Instant::now();
                        let due = match next_tick_at {
                            Some(t)
                                if now.saturating_duration_since(t) <= Duration::from_secs(1) =>
                            {
                                t
                            }
                            _ => now,
                        };
                        if now < due {
                            let (guard, _) = self
                                .pacer_cv
                                .wait_timeout(s, due - now)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            s = guard;
                            continue;
                        }
                        s.released_tick += 1;
                        next_tick_at = Some(due + tick_interval);
                        self.tick_cv.notify_all();
                        continue;
                    }
                    next_tick_at = None;
                    if let Some(req) = s.pending {
                        break req;
                    }
                    s = self
                        .pacer_cv
                        .wait(s)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            {
                let mut s = self.lock();
                while !s.stopped && !all_reached(boundary.bot_tick) {
                    s.waiting_for_all = true;
                    s = self
                        .done_cv
                        .wait(s)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                s.waiting_for_all = false;
                if s.stopped {
                    return;
                }
                if s.pending == Some(boundary) {
                    s.pending = None;
                } else {
                    continue;
                }
            }
            on_boundary(boundary);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };
    use std::thread;

    #[test]
    fn trace_distinguishes_chunk_paths_within_chunk_moves_and_targets() {
        let mut a = BotTrace::default();
        let mut b = BotTrace::default();
        a.reset(Some([1, 2]));
        b.reset(Some([1, 2]));
        assert_eq!(a, b);
        a.record_chunk(10, [2, 2]);
        a.record_chunk(20, [1, 2]);
        b.record_chunk(10, [0, 2]);
        b.record_chunk(20, [1, 2]);
        assert_eq!(a.start_chunk, b.start_chunk);
        assert_eq!(a.end_chunk, b.end_chunk);
        assert_eq!(a.chunk_transitions, b.chunk_transitions);
        assert_ne!(a.chunks_digest, b.chunks_digest);

        let mut m1 = BotTrace::default();
        let mut m2 = BotTrace::default();
        m1.reset(Some([0, 0]));
        m2.reset(Some([0, 0]));
        m1.record_heading(0, 1.0);
        m2.record_heading(0, 1.0);
        m1.record_move(1, [2.0, 70.0, 2.0], 0.0, 0.0, false);
        m1.record_move(2, [3.0, 70.0, 2.0], 0.0, 0.0, false);
        m2.record_move(1, [2.5, 70.0, 2.0], 0.0, 0.0, false);
        m2.record_move(2, [3.0, 70.0, 2.0], 0.0, 0.0, false);
        m1.record_chunk(2, [0, 0]);
        m2.record_chunk(2, [0, 0]);
        assert_eq!(m1.chunks_digest, m2.chunks_digest);
        assert_eq!(m1.targets_digest, m2.targets_digest);
        assert_ne!(m1.moves_digest, m2.moves_digest);

        let mut c = BotTrace::default();
        let mut d = BotTrace::default();
        c.reset(Some([0, 0]));
        d.reset(Some([0, 0]));
        c.record_placement(4, [10, 70, 20], 1);
        d.record_placement(4, [11, 70, 20], 1);
        assert_ne!(c.targets_digest, d.targets_digest);
    }

    #[test]
    fn pacer_never_releases_next_tick_until_all_peers_finish_current_tick() {
        let cohort = Arc::new(Cohort::default());
        let done: Vec<Arc<AtomicU64>> = (0..2).map(|_| Arc::new(AtomicU64::new(0))).collect();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let (bot0_tick1_tx, bot0_tick1_rx) = std::sync::mpsc::channel();
        let (blocked_tx, blocked_rx) = std::sync::mpsc::sync_channel(1);
        let fast = {
            let (c, counter) = (cohort.clone(), done[0].clone());
            thread::spawn(move || {
                let mut tick = 0;
                while let Some((next, _)) = c.wait_for_tick(tick, || true) {
                    tick = next;
                    counter.store(tick, Ordering::Release);
                    c.notify_bot_completed(tick);
                    if tick == 1 {
                        let _ = bot0_tick1_tx.send(());
                    }
                }
            })
        };
        let slow = {
            let (c, counter) = (cohort.clone(), done[1].clone());
            thread::spawn(move || {
                let mut tick = 0;
                while let Some((next, _)) = c.wait_for_tick(tick, || true) {
                    if next == 1 {
                        let _ = release_rx.recv();
                    }
                    tick = next;
                    counter.store(tick, Ordering::Release);
                    c.notify_bot_completed(tick);
                }
            })
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let pacer = {
            let (c, done) = (cohort.clone(), done.clone());
            thread::spawn(move || {
                c.run_pacer(
                    Duration::from_millis(1),
                    |target| {
                        let reached = done.iter().all(|d| d.load(Ordering::Acquire) >= target);
                        if target == 1 && !reached {
                            let _ = blocked_tx.try_send(());
                        }
                        reached
                    },
                    |req| {
                        let counts: Vec<u64> =
                            done.iter().map(|d| d.load(Ordering::Acquire)).collect();
                        tx.send((req, counts)).unwrap();
                    },
                );
            })
        };
        cohort.schedule(Some(4), BoundaryKind::Snapshot, false);
        bot0_tick1_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        blocked_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        // Fast peer finished tick 1 and pacer blocked on slow peer; tick 2 must not be released.
        assert_eq!(done[0].load(Ordering::Acquire), 1);
        assert_eq!(done[1].load(Ordering::Acquire), 0);
        release_tx.send(()).unwrap();
        let (req, counts) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(req.bot_tick, 4);
        assert_eq!(counts, vec![4, 4]);
        cohort.stop();
        pacer.join().unwrap();
        fast.join().unwrap();
        slow.join().unwrap();
    }

    #[test]
    fn drain_waits_for_all_bots_and_fence_retries_until_strictly_after_drain() {
        let cohort = Arc::new(Cohort::default());
        cohort.begin_drain(2);
        assert_eq!(cohort.on_gametime_reply(0, 100), GametimeAction::None);
        assert_eq!(cohort.on_gametime_reply(1, 102), GametimeAction::None);
        assert_eq!(
            cohort.wait_drain(Duration::from_secs(1)),
            DrainOutcome::Drained(102)
        );

        cohort.begin_fence(20, 102);
        // First fence probe lands in the same tick 102: must retry instead of emitting.
        assert_eq!(cohort.on_gametime_reply(0, 102), GametimeAction::None);
        assert_eq!(
            cohort.wait_fence_step(
                Duration::from_millis(1),
                Instant::now() + Duration::from_secs(1),
            ),
            FenceStep::Retry
        );
        cohort.arm_fence_retry();
        assert_eq!(
            cohort.on_gametime_reply(0, 103),
            GametimeAction::EmitBoundary {
                bot_tick: 20,
                drained_game_tick: 102,
                game_tick: 103,
            }
        );
        assert_eq!(
            cohort.wait_fence_step(
                Duration::from_millis(1),
                Instant::now() + Duration::from_secs(1),
            ),
            FenceStep::Done
        );
    }

    #[test]
    fn drain_and_fence_fail_cleanly_on_disconnect_without_deadlock() {
        let cohort = Arc::new(Cohort::default());
        cohort.begin_drain(2);
        assert_eq!(cohort.on_gametime_reply(0, 50), GametimeAction::None);
        cohort.on_bot_offline(1);
        assert!(matches!(
            cohort.wait_drain(Duration::from_secs(1)),
            DrainOutcome::Failed(msg) if msg.contains("bot 1 disconnected")
        ));

        cohort.begin_fence(10, 50);
        cohort.on_bot_offline(0);
        assert!(matches!(
            cohort.wait_fence_step(
                Duration::from_millis(1),
                Instant::now() + Duration::from_secs(1),
            ),
            FenceStep::Failed(msg) if msg.contains("observer disconnected")
        ));
    }
}
