use std::cell::Cell;
use std::hint::black_box;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::test_support::{
    CalibrationCache, attempt_read_rate, cpu_count, cpu_hz, cpu_ms_for_samples, ensure,
    first_passing_run, first_passing_run_with, spin_share_permille,
};
use super::*;

const fn at_1khz(unwind: Unwind, ring_samples: usize) -> Config {
    Config {
        hz: 1000,
        ring_samples,
        unwind,
        stack_copy_kib: 16,
        wall: false,
    }
}

const HZ_1K: Config = at_1khz(Unwind::Auto, 256);
const COPY_1K: Config = at_1khz(Unwind::StackCopy, 256);

fn cpu_ns() -> u64 {
    os::thread_cpu_ns()
}

#[inline(never)]
fn spin_known(cpu_ms: u64) {
    let (until, mut x) = (cpu_ns() + cpu_ms * 1_000_000, 1u64);
    while cpu_ns() < until {
        for _ in 0..1 << 20 {
            x = black_box(
                x.wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407),
            );
        }
    }
    black_box(x);
}

fn in_spin_known(record: &Record) -> bool {
    let f = spin_known as *const () as usize;
    record.stack().iter().any(|a| (f..f + 512).contains(a))
}

/// Frames of `recurse` in a record's stack.
fn recurse_frames(record: &Record) -> usize {
    let f = recurse as *const () as usize;
    record
        .stack()
        .iter()
        .filter(|a| (f..f + 512).contains(a))
        .count()
}

#[inline(never)]
fn recurse(depth: u32, cpu_ms: u64) -> u64 {
    if black_box(depth) == 0 {
        spin_known(cpu_ms);
        return 0;
    }
    black_box(recurse(depth - 1, cpu_ms)) + u64::from(depth)
}

/// Runs `f` with at least 20 KiB of live stack above it, so a 16 KiB copy is full.
#[inline(never)]
fn on_deep_stack<T>(f: impl FnOnce() -> T) -> T {
    let pad = [1u8; 20 << 10];
    black_box(&pad);
    let out = f();
    black_box(&pad);
    out
}

/// Runs `body` on a thread sampled under `name`, draining its ring as it goes.
fn sampled<T: Send + 'static>(
    name: &'static str,
    config: Config,
    body: fn() -> T,
) -> (Vec<Record>, Stats, T) {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    let (ready, wait) = mpsc::channel();
    let (go, start) = mpsc::channel::<()>();
    let (done_tx, done) = mpsc::channel();
    let worker = thread::spawn(move || {
        assert!(sampled_thread(name));
        ready.send(()).unwrap();
        start.recv().unwrap();
        let value = body();
        let _ = done_tx.send(());
        value
    });
    wait.recv().unwrap();
    let mut session = start_session(config, name);
    go.send(()).unwrap();
    let mut records = Vec::new();
    while done.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
        session.drain(|_, r| records.push(*r));
    }
    let value = worker.join().unwrap();
    let stats = session.stop(|_, r| records.push(*r));
    (records, stats, value)
}

fn start_session(config: Config, name: &'static str) -> Session {
    start(config, |n| n == name).expect("start sampling")
}

/// Drives [`first_passing_run_with`] through the real [`start_session`] helper: starting a
/// session must not mark the attempt as having read the CPU rate, so retries only calibrate when
/// the attempt itself reads the rate (e.g. via `cpu_hz()`, `cpu_count()` or `cpu_ms_for_samples()`).
/// `reads` marks the attempts that do; returns (attempts, calibrator runs).
fn session_retries(cache: &CalibrationCache, reads: &[bool]) -> (usize, usize) {
    let (attempt, measured) = (Cell::new(0usize), Cell::new(0usize));
    let measure = || {
        measured.set(measured.get() + 1);
        Some(1000.0)
    };
    first_passing_run_with(cache, measure, || {
        let _ = sampled("session-retry-check", Config::default(), || {});
        assert!(
            !attempt_read_rate(),
            "start_session must not read the calibrated CPU rate"
        );
        let i = attempt.get();
        attempt.set(i + 1);
        if reads[i] {
            assert_eq!(cache.hz(measure), 1000.0);
        }
        ensure(i + 1 == reads.len(), || format!("attempt {i} failed"))
    })
    .expect("every one of these retries passes on its last attempt");
    (attempt.get(), measured.get())
}

#[test]
fn a_session_retry_recalibrates_only_after_an_attempt_read_the_rate() {
    // The sleeping and spinning wall-sample tests read no rate: their retries never calibrate.
    assert_eq!(
        session_retries(&CalibrationCache::new(), &[false, false]),
        (2, 0)
    );
    // An attempt that read the rate and failed re-measures before the next attempt (the initial
    // read plus the refresh), and that attempt's own read does not re-measure again.
    assert_eq!(
        session_retries(&CalibrationCache::new(), &[true, false]),
        (2, 2)
    );
}

fn cpu(records: &[Record]) -> Vec<&Record> {
    records.iter().filter(|r| r.kind == Kind::Cpu).collect()
}

fn busy_function_is_in_its_threads_samples(name: &'static str, config: Config) {
    first_passing_run(|| {
        let (records, stats, ()) = sampled(name, config, || spin_known(200));
        let samples = cpu(&records);
        let found = samples.iter().filter(|r| in_spin_known(r)).count();
        let (lo, hi) = (cpu_count(140), cpu_count(260));
        ensure((lo..=hi).contains(&(samples.len() as u64)), || {
            format!(
                "{} samples for 200 ms of CPU at 1 kHz (expected {lo}..={hi} at {:.0} Hz)",
                samples.len(),
                cpu_hz()
            )
        })?;
        ensure(found * 10 >= samples.len() * 8, || {
            format!("{found} of {} samples hold spin_known", samples.len())
        })?;
        ensure(
            (stats.samples, stats.dropped) == (samples.len() as u64, 0),
            || format!("{stats:?} for {} drained samples", samples.len()),
        )
    });
}

#[test]
fn a_busy_function_is_in_its_threads_samples() {
    busy_function_is_in_its_threads_samples("t-busy", HZ_1K);
}

#[test]
fn a_busy_function_is_found_by_unwinding_a_stack_copy() {
    busy_function_is_in_its_threads_samples("t-busy-copy", COPY_1K);
}

fn deep_recursion_unwinds(name: &'static str, config: Config) {
    first_passing_run(|| {
        let (records, ..) = sampled(name, config, || {
            recurse(40, 150);
        });
        let samples = cpu(&records);
        let deep = samples.iter().filter(|r| recurse_frames(r) >= 35).count();
        ensure(samples.len() as u64 > cpu_count(80), || {
            format!("{} samples", samples.len())
        })?;
        ensure(deep * 10 >= samples.len() * 8, || {
            format!(
                "{deep} of {} samples hold at least 35 of the 41 recurse frames",
                samples.len()
            )
        })
    });
}

#[test]
fn a_forty_deep_recursion_unwinds_from_a_stack_copy() {
    deep_recursion_unwinds("t-deep-copy", COPY_1K);
}

#[test]
fn a_forty_deep_recursion_unwinds_in_this_builds_default_mode() {
    deep_recursion_unwinds("t-deep", HZ_1K);
}

#[test]
#[ignore = "daily"]
fn an_allocating_thread_survives_ten_seconds_of_signals() {
    first_passing_run(|| {
        let (_, stats, (loops, bad)) = sampled("t-alloc", COPY_1K, || {
            let (mut loops, mut bad, mut keep) = (0u64, 0u64, Vec::<Vec<u8>>::new());
            let until = cpu_ns() + 10_000_000_000;
            while cpu_ns() < until {
                for i in 0..2000usize {
                    let block = vec![(i % 251) as u8; 16 + i % 4096];
                    bad += black_box(&block).iter().any(|&b| b != (i % 251) as u8) as u64;
                    keep.push(block);
                    if keep.len() > 64 {
                        keep.swap_remove(i % 64);
                    }
                    loops += 1;
                }
            }
            (loops, bad)
        });
        // Corruption fails at once: no later run may excuse it.
        assert!(
            loops > 0 && bad == 0,
            "{bad} corrupted blocks in {loops} allocations"
        );
        ensure(stats.samples > cpu_count(5000), || {
            format!("only {} samples in 10 s of CPU at 1 kHz", stats.samples)
        })
    });
}

#[test]
fn context_shares_follow_the_work() {
    first_passing_run(|| {
        let (records, ..) = sampled("t-context", HZ_1K, || {
            for _ in 0..8 {
                set_entity_type(1);
                spin_known(30);
                set_entity_type(2);
                spin_known(10);
            }
        });
        let samples = cpu(&records);
        ensure(samples.len() as u64 > cpu_count(200), || {
            format!("{} samples", samples.len())
        })?;
        let share = |t| {
            samples.iter().filter(|r| r.ctx.entity_type == t).count() as f64 / samples.len() as f64
        };
        ensure(
            (share(1) - 0.75).abs() < 0.1 && (share(2) - 0.25).abs() < 0.1,
            || format!("A {} B {}", share(1), share(2)),
        )
    });
}

#[test]
fn only_the_slow_ticks_samples_are_kept() {
    first_passing_run(|| {
        let (records, ..) = sampled("t-ticks", HZ_1K, || {
            for tick in 1..=6u64 {
                set_tick(tick);
                let started = cpu_ns();
                spin_known(if tick == 4 { 100 } else { 5 });
                tick_end(cpu_ns() - started);
            }
        });
        let kept: Vec<_> = slow_tick_samples(&records, 50_000_000).collect();
        ensure(
            cpu(&records).len() > kept.len() + cpu_count(5) as usize,
            || "the fast ticks sampled too".into(),
        )?;
        ensure(
            kept.len() as u64 > cpu_count(50) && kept.iter().all(|r| r.ctx.tick == 4),
            || format!("kept {} samples", kept.len()),
        )?;
        let markers: Vec<_> = records
            .iter()
            .filter(|r| r.kind == Kind::Tick)
            .map(|r| r.ctx.tick)
            .collect();
        ensure(markers == [1, 2, 3, 4, 5, 6], || {
            format!("markers {markers:?}")
        })?;
        let found = kept.iter().filter(|r| in_spin_known(r)).count();
        ensure(found * 10 >= kept.len() * 8, || {
            format!("{found} of {} kept samples hold spin_known", kept.len())
        })
    });
}

#[test]
fn a_full_ring_drops_and_counts() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    first_passing_run(|| {
        let cpu_ms = cpu_ms_for_samples(100);
        let (ready, registered) = mpsc::channel();
        let (go, begin) = mpsc::channel();
        let worker = thread::spawn(move || {
            assert!(sampled_thread("t-full"));
            ready.send(()).unwrap();
            begin.recv().unwrap();
            spin_known(cpu_ms);
        });
        registered.recv().unwrap();
        let session = start_session(at_1khz(Unwind::StackCopy, 4), "t-full");
        go.send(()).unwrap();
        // Do not drain until the workload finishes: a slow CPU timer must still
        // saturate this fixed-size ring, independently of wall-clock drain cadence.
        worker.join().unwrap();
        let mut records = Vec::new();
        let stats = session.stop(|_, record| records.push(*record));
        ensure(records.len() as u64 == stats.samples, || {
            format!(
                "{} of {} written samples drained",
                records.len(),
                stats.samples
            )
        })?;
        ensure(stats.dropped > 20, || format!("{stats:?}"))?;
        let attempts = stats.samples + stats.dropped;
        ensure((60..=140).contains(&attempts), || {
            format!("{attempts} signals for calibrated CPU work targeting 100 timer deliveries")
        })
    });
}

#[test]
fn a_session_that_needs_a_larger_ring_than_the_threads_first_gets_one() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    // A thread's ring only grows, so every run samples a fresh thread: on the same thread, a run whose large ring fell
    // short of samples left the large ring behind, and no later small run could drop (#1490).
    first_passing_run(|| {
        let cpu_ms = cpu_ms_for_samples(100);
        let (ready, wait) = mpsc::channel();
        let (go, work) = mpsc::channel::<()>();
        let (done, finished) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            sampled_thread("t-grow");
            ready.send(()).unwrap();
            while work.recv().is_ok() {
                on_deep_stack(|| spin_known(cpu_ms));
                done.send(()).unwrap();
            }
        });
        wait.recv().unwrap();
        let run = |config: Config| {
            let session = start_session(config, "t-grow");
            go.send(()).unwrap();
            finished.recv().unwrap();
            session.stop(|_, _| {})
        };
        let small = run(at_1khz(Unwind::StackCopy, 4));
        let outcome =
            ensure(small.dropped > 20, || format!("small ring: {small:?}")).and_then(|()| {
                let large = run(at_1khz(Unwind::StackCopy, 512));
                ensure(large.dropped == 0 && large.samples > 60, || {
                    format!("large ring: {large:?}")
                })
            });
        drop(go);
        worker.join().unwrap();
        outcome
    });
}

#[test]
fn a_stopped_session_leaves_no_timer_and_a_missing_thread_is_an_error() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    let (ready, wait) = mpsc::channel();
    let (go, work) = mpsc::channel::<()>();
    let (done, finished) = mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        sampled_thread("t-stop");
        ready.send(()).unwrap();
        work.recv().unwrap();
        spin_known(100);
        done.send(()).unwrap();
        work.recv().ok();
    });
    wait.recv().unwrap();
    assert_eq!(
        start(HZ_1K, |n| n == "no-such-thread")
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::NotFound)
    );
    let stats = start_session(HZ_1K, "t-stop").stop(|_, _| {});
    go.send(()).unwrap();
    finished.recv().unwrap();
    let state = REGISTRY
        .lock()
        .unwrap()
        .threads
        .iter()
        .find(|s| s.name == "t-stop")
        .cloned()
        .unwrap();
    assert_eq!(
        (
            stats.samples,
            state.samples.load(Relaxed),
            state.ring().unwrap().head.load(Relaxed)
        ),
        (0, 0, 0)
    );
    drop(go);
    worker.join().unwrap();
}

#[test]
#[ignore = "measurement: cargo test -p sunrise-threads --release handler_cost -- --ignored --nocapture"]
fn handler_cost_per_sample() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    assert!(sampled_thread("t-cost"));
    let mut reads: Vec<u64> = (0..1001)
        .map(|_| cpu_ns().wrapping_neg().wrapping_add(cpu_ns()))
        .collect();
    reads.sort_unstable();
    eprintln!(
        "two back-to-back thread CPU clock reads: median {} ns",
        reads[500]
    );
    let fixed_work = || {
        let (started, mut x) = (cpu_ns(), 1u64);
        for _ in 0..300_000_000u64 {
            x = black_box(
                x.wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407),
            );
        }
        black_box(x);
        cpu_ns() - started
    };
    for (hz, unwind) in [
        (250, Unwind::StackCopy),
        (1000, Unwind::StackCopy),
        (250, Unwind::FramePointer),
    ] {
        let (mut extra, mut own) = (Vec::new(), Vec::new());
        for _ in 0..31 {
            let off = on_deep_stack(fixed_work);
            let session = start_session(
                Config {
                    hz,
                    unwind,
                    ..Config::default()
                },
                "t-cost",
            );
            let on = on_deep_stack(fixed_work);
            let stats = session.stop(|_, _| {});
            extra.push((on as f64 - off as f64) / stats.samples.max(1) as f64);
            own.push(stats.handler_ns.unwrap_or(0.0));
        }
        extra.sort_by(f64::total_cmp);
        own.sort_by(f64::total_cmp);
        eprintln!(
            "{hz} Hz {unwind:?}, 16 KiB of stack: extra CPU per sample median {:.0} ns, quartiles {:.0} to {:.0} (31 pairs); handler's own clock median {:.0} ns",
            extra[15], extra[7], extra[23], own[15]
        );
    }
}

#[test]
#[ignore = "measurement: cargo test -p sunrise-threads --release unwind_cost -- --ignored --nocapture"]
fn unwind_cost_per_sample() {
    eprintln!(
        "frame pointers in this build: {}",
        unwind::frame_pointers_present()
    );
    for depth in [0, 40] {
        let (records, stats, _) = match depth {
            0 => sampled("t-unwind-0", COPY_1K, || on_deep_stack(|| recurse(0, 1500))),
            _ => sampled("t-unwind-40", COPY_1K, || {
                on_deep_stack(|| recurse(40, 1500))
            }),
        };
        let frames = cpu(&records).iter().map(|r| r.stack().len()).sum::<usize>();
        eprintln!(
            "recursion {depth}: {} samples, {:.1} frames each, unwind {:.0} ns per sample (wall, writer thread), handler {:.0} ns",
            records.len(),
            frames as f64 / cpu(&records).len().max(1) as f64,
            stats.unwind_ns.unwrap_or(0.0),
            stats.handler_ns.unwrap_or(0.0)
        );
    }
}

fn wall_samples(name: &'static str, body: fn()) -> (usize, usize, Stats) {
    let config = Config {
        wall: true,
        ..COPY_1K
    };
    let (records, stats, ()) = sampled(name, config, body);
    let wall: Vec<_> = records.iter().filter(|r| r.kind == Kind::Wall).collect();
    let running = wall.iter().filter(|r| r.value == 1).count();
    (wall.len(), running, stats)
}

#[test]
fn a_sleeping_thread_has_wall_samples_that_are_not_running() {
    first_passing_run(|| {
        let (wall, running, _) =
            wall_samples("t-wall-sleep", || thread::sleep(Duration::from_millis(300)));
        ensure((60..=450).contains(&wall), || {
            format!("{wall} wall samples in 300 ms at 1 kHz")
        })?;
        ensure(running * 10 <= wall, || {
            format!("{running} of {wall} marked running while asleep")
        })
    });
}

#[test]
fn a_spinning_thread_has_wall_samples_that_are_running() {
    let config = Config {
        wall: true,
        ..COPY_1K
    };
    first_passing_run(|| {
        let (records, stats, share) = sampled("t-wall-spin", config, || {
            spin_share_permille(200, spin_known)
        });
        let wall = records.iter().filter(|r| r.kind == Kind::Wall).count();
        let running = records
            .iter()
            .filter(|r| r.kind == Kind::Wall && r.value == 1)
            .count();
        ensure((60..=600).contains(&wall), || {
            format!("{wall} wall samples in 200 ms at 1 kHz")
        })?;
        // Below a third of a CPU the runner is too busy to tell running from waiting.
        ensure(share >= 333, || {
            format!("the spinning thread ran only {share}/1000 of the time")
        })?;
        // Running samples follow the CPU the thread received, give or take a fifth: a sampler
        // that calls a spinning thread waiting (or labels by anything but its CPU time) falls
        // far below.
        ensure(running * 1000 >= wall * (share as usize - 200), || {
            format!(
                "{running} of {wall} marked running while spinning, with {share}/1000 of the CPU"
            )
        })?;
        ensure(stats.samples as usize > wall, || {
            format!("the CPU timer sampled too: {stats:?}")
        })
    });
}

#[test]
fn late_registered_short_lived_thread_is_armed_at_registration_and_preserved_after_exit() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    first_passing_run(|| {
        let cpu_ms = cpu_ms_for_samples(40);
        let (anchor_ready, anchor_registered) = mpsc::channel();
        let (anchor_stop, anchor_done) = mpsc::channel::<()>();
        let anchor = thread::spawn(move || {
            assert!(sampled_thread("t-late-anchor"));
            anchor_ready.send(()).unwrap();
            let _ = anchor_done.recv();
        });
        anchor_registered.recv().unwrap();

        let session = start_following(HZ_1K, |n| n == "t-late-anchor" || n == "t-late-short")
            .expect("start following session");
        let active_id = session.active_id.expect("following session has active id");

        let late = thread::spawn(move || {
            assert!(sampled_thread("t-late-short"));
            spin_known(cpu_ms);
        });
        late.join().unwrap();

        let mut records = Vec::new();
        let stats = session.stop(|name, record| {
            if name == "t-late-short" {
                records.push(*record);
            }
        });
        drop(anchor_stop);
        anchor.join().unwrap();

        {
            let registry = REGISTRY.lock().unwrap();
            assert!(
                !registry.active.iter().any(|a| a.id == active_id),
                "stopped following session left active entry {active_id}"
            );
            assert!(
                registry.threads.iter().all(|s| s.name != "t-late-short"),
                "exited late thread remained in registry"
            );
        }

        let samples = cpu(&records);
        let found = samples.iter().filter(|r| in_spin_known(r)).count();
        ensure(samples.len() >= 15, || {
            format!("{} CPU samples from short-lived late thread", samples.len())
        })?;
        ensure(found * 10 >= samples.len() * 8, || {
            format!("{found} of {} samples hold spin_known", samples.len())
        })?;
        ensure(stats.dropped == 0, || format!("dropped samples: {stats:?}"))
    });
}

#[test]
fn dropping_following_session_disarms_and_unclaims_uncollected_late_thread() {
    let _guard = TEST_SESSIONS.read().unwrap_or_else(|e| e.into_inner());
    first_passing_run(|| {
        let cpu_ms = cpu_ms_for_samples(40);
        let (anchor_ready, anchor_registered) = mpsc::channel();
        let (anchor_stop, anchor_done) = mpsc::channel::<()>();
        let anchor = thread::spawn(move || {
            assert!(sampled_thread("t-drop-anchor"));
            anchor_ready.send(()).unwrap();
            let _ = anchor_done.recv();
        });
        anchor_registered.recv().unwrap();

        let session = start_following(HZ_1K, |n| n == "t-drop-anchor" || n == "t-drop-late")
            .expect("start following session");
        let active_id = session.active_id.expect("following session has active id");

        let (late_ready, late_registered) = mpsc::channel();
        let (late_go, late_work) = mpsc::channel::<u64>();
        let (late_done, late_finished) = mpsc::channel();
        let late = thread::spawn(move || {
            assert!(sampled_thread("t-drop-late"));
            late_ready.send(()).unwrap();
            // Handshake after drop(session) ensures any pre-disarm signal finished before snapshotting.
            late_work.recv().unwrap();
            late_done.send(()).unwrap();
            while let Ok(ms) = late_work.recv() {
                spin_known(ms);
                late_done.send(()).unwrap();
            }
        });
        late_registered.recv().unwrap();

        drop(session);

        let state = {
            let registry = REGISTRY.lock().unwrap();
            assert!(
                !registry.active.iter().any(|a| a.id == active_id),
                "dropped following session left active entry {active_id}"
            );
            registry
                .threads
                .iter()
                .find(|s| s.name == "t-drop-late")
                .cloned()
                .unwrap()
        };
        assert!(!state.armed.load(Acquire), "late thread remained armed");
        assert!(!state.claimed.load(Acquire), "late thread remained claimed");

        late_go.send(0).unwrap();
        late_finished.recv().unwrap();
        let samples_before = state.samples.load(Relaxed);
        let head_before = state.ring().unwrap().head.load(Relaxed);

        late_go.send(cpu_ms).unwrap();
        late_finished.recv().unwrap();
        assert_eq!(
            (
                state.samples.load(Relaxed),
                state.ring().unwrap().head.load(Relaxed),
            ),
            (samples_before, head_before),
            "disarmed late thread recorded samples while spinning"
        );

        let follow_up = start(HZ_1K, |n| n == "t-drop-late").expect("reclaim dropped late thread");
        late_go.send(cpu_ms).unwrap();
        late_finished.recv().unwrap();
        let mut records = Vec::new();
        let stats = follow_up.stop(|_, record| records.push(*record));

        drop(late_go);
        drop(anchor_stop);
        late.join().unwrap();
        anchor.join().unwrap();

        let samples = cpu(&records);
        ensure(samples.len() >= 15, || {
            format!(
                "reclaimed late thread only produced {} CPU samples",
                samples.len()
            )
        })?;
        ensure(stats.dropped == 0, || format!("dropped samples: {stats:?}"))
    });
}
