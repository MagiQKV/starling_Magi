//! A profiling session: the sampler's rings drained by a writer thread into bounded aggregates, reported at stop.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::sampler;

mod agg;
mod symbols;
mod tree;

pub use agg::{Aggregate, Frame, Key, MAX_TIME_BLOCKS, State, TickStats};
pub use symbols::{Sym, SymbolQuality, Symbols, symbol_quality, symbolize};
pub use tree::{FNode, Interner, ROOT, Resolved, Row, top_functions, weights};

const DRAIN_EVERY: Duration = Duration::from_millis(100);

/// Display names for the ids the context stores hold (0 is "none"); an id without a name shows as its number.
#[derive(Clone, Copy)]
pub struct Names {
    pub span: fn(u16) -> Option<String>,
    pub entity: fn(u16) -> Option<String>,
    pub block: fn(u16) -> Option<String>,
}

impl Default for Names {
    fn default() -> Self {
        Self {
            span: |_| None,
            entity: |_| None,
            block: |_| None,
        }
    }
}

/// Test-only control of the writer's elapsed clock, observing the previous drain.
#[cfg(test)]
pub type TestClock = dyn Fn(Instant, &Aggregate) -> Duration + Send + Sync;

#[derive(Clone)]
pub struct Config {
    pub sampler: sampler::Config,
    /// Sampled threads to profile by name; empty means every thread that opted in.
    pub threads: Vec<String>,
    /// Ticks (or frames) at least this long count as slow.
    pub ticks_over_ms: f64,
    /// Seconds per time block; a session longer than `MAX_TIME_BLOCKS` of them keeps the rest in the last block.
    pub block_s: f32,
    pub names: Names,
    #[cfg(test)]
    pub test_clock: Option<Arc<TestClock>>,
    #[cfg(test)]
    pub drain_every: Option<Duration>,
    #[cfg(test)]
    pub test_enrollment_error: Option<Arc<std::sync::Mutex<Option<io::Error>>>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            sampler: sampler::Config::default(),
            threads: Vec::new(),
            ticks_over_ms: 50.0,
            block_s: 1.0,
            names: Names::default(),
            #[cfg(test)]
            test_clock: None,
            #[cfg(test)]
            drain_every: None,
            #[cfg(test)]
            test_enrollment_error: None,
        }
    }
}

/// A snapshot of a running session, for a `status` command.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub elapsed: Duration,
    pub cpu_samples: u64,
    pub wall_samples: u64,
    pub ticks: u64,
    pub dropped: u64,
    pub nodes: usize,
}

#[derive(Default)]
struct Shared {
    cpu_samples: AtomicU64,
    wall_samples: AtomicU64,
    ticks: AtomicU64,
    dropped: AtomicU64,
    nodes: AtomicU64,
}

/// What a stopped session recorded.
pub struct Profile {
    pub agg: Aggregate,
    pub config: Config,
    pub stats: sampler::Stats,
    pub elapsed: Duration,
    pub started: SystemTime,
    /// CPU time the writer thread used (unwinding and aggregating), whole session.
    pub writer_cpu_ns: u64,
    pub enrollment_error: Option<String>,
}

struct Finished {
    agg: Aggregate,
    stats: sampler::Stats,
    writer_cpu_ns: u64,
    enrollment_error: Option<String>,
}

fn record_enrollment_error(slot: &mut Option<String>, error: Option<io::Error>) {
    if slot.is_none()
        && let Some(error) = error
    {
        eprintln!("Sunrise: could not sample a newly registered thread: {error}");
        *slot = Some(error.to_string());
    }
}

pub struct Session {
    rttime_wall_only: bool,
    config: Config,
    shared: Arc<Shared>,
    stop: mpsc::Sender<()>,
    writer: JoinHandle<Finished>,
    started: Instant,
    started_at: SystemTime,
}

/// Starts sampling the opted-in threads `config` selects, with a writer thread draining them.
pub fn start(config: Config) -> io::Result<Session> {
    let mut session = if config.threads.is_empty() {
        sampler::start_following(config.sampler, |_| true)?
    } else {
        sampler::start(config.sampler, |name| {
            config.threads.iter().any(|w| w == name)
        })?
    };
    let rttime_wall_only = session.rttime_wall_only();
    let shared = Arc::new(Shared::default());
    let slow_ns = (config.ticks_over_ms.max(0.0) * 1e6) as u64;
    let block = Duration::from_secs_f32(config.block_s.max(0.001));
    let begun = Instant::now();
    let (stop, stopped) = mpsc::channel::<()>();
    let publish = shared.clone();
    #[cfg(test)]
    let test_clock = config.test_clock.clone();
    #[cfg(test)]
    let drain_every = config.drain_every.unwrap_or(DRAIN_EVERY);
    #[cfg(test)]
    let test_enrollment_error = config.test_enrollment_error.clone();
    #[cfg(not(test))]
    let drain_every = DRAIN_EVERY;
    let writer = thread::Builder::new()
        .name("sunrise-profile".into())
        .spawn(move || {
            crate::heap_sample::ignore_this_thread();
            let cpu0 = sampler::thread_cpu_ns();
            let mut agg = Aggregate::new(slow_ns);
            let in_block = |agg: &mut Aggregate| {
                let elapsed = begun.elapsed();
                #[cfg(test)]
                let elapsed = test_clock
                    .as_ref()
                    .map_or(elapsed, |clock| clock(begun, agg));
                agg.set_time_block((elapsed.as_secs_f64() / block.as_secs_f64()) as usize)
            };
            let mut enrollment_error: Option<String> = None;
            while stopped.recv_timeout(drain_every) == Err(mpsc::RecvTimeoutError::Timeout) {
                in_block(&mut agg);
                session.drain(|name, record| agg.add(name, record));
                let error = session.take_enrollment_error();
                #[cfg(test)]
                let error = error.or_else(|| {
                    test_enrollment_error
                        .as_ref()
                        .and_then(|slot| slot.lock().unwrap().take())
                });
                record_enrollment_error(&mut enrollment_error, error);
                publish.cpu_samples.store(agg.cpu_samples, Relaxed);
                publish.wall_samples.store(agg.wall_samples, Relaxed);
                publish.ticks.store(agg.tick_markers, Relaxed);
                publish.dropped.store(session.stats().dropped, Relaxed);
                publish.nodes.store(agg.nodes() as u64, Relaxed);
            }
            in_block(&mut agg);
            let error = session.detach_enrollment();
            #[cfg(test)]
            let error = error.or_else(|| {
                test_enrollment_error
                    .as_ref()
                    .and_then(|slot| slot.lock().unwrap().take())
            });
            record_enrollment_error(&mut enrollment_error, error);
            let stats = session.stop(|name, record| agg.add(name, record));
            agg.finish();
            Finished {
                agg,
                stats,
                writer_cpu_ns: sampler::thread_cpu_ns().saturating_sub(cpu0),
                enrollment_error,
            }
        })?;
    Ok(Session {
        rttime_wall_only,
        config,
        shared,
        stop,
        writer,
        started: Instant::now(),
        started_at: SystemTime::now(),
    })
}

impl Session {
    /// Whether a zero RTTIME limit switched the sampler to wall-clock mode.
    pub fn rttime_wall_only(&self) -> bool {
        self.rttime_wall_only
    }

    pub fn status(&self) -> Status {
        let s = &self.shared;
        Status {
            elapsed: self.started.elapsed(),
            cpu_samples: s.cpu_samples.load(Relaxed),
            wall_samples: s.wall_samples.load(Relaxed),
            ticks: s.ticks.load(Relaxed),
            dropped: s.dropped.load(Relaxed),
            nodes: s.nodes.load(Relaxed) as usize,
        }
    }

    /// Cancels the timers, drains what is left and returns the aggregates.
    pub fn stop(self) -> io::Result<Profile> {
        let elapsed = self.started.elapsed();
        let _ = self.stop.send(());
        let done = self
            .writer
            .join()
            .map_err(|_| io::Error::other("the profile writer thread panicked"))?;
        Ok(Profile {
            agg: done.agg,
            config: self.config,
            stats: done.stats,
            elapsed,
            started: self.started_at,
            writer_cpu_ns: done.writer_cpu_ns,
            enrollment_error: done.enrollment_error,
        })
    }
}

#[cfg(test)]
mod tests;
