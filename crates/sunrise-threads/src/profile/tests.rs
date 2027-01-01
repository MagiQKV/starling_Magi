use std::hint::black_box;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::agg::{MAX_KEYS, MAX_NODES};
use super::*;
use crate::sampler::test_support::{cpu_count, cpu_ms_for_samples, ensure, first_passing_run};
use crate::sampler::{self, Context, Kind, Record};
use crate::unwind::MAX_FRAMES;

fn cpu_ns() -> u64 {
    sampler::thread_cpu_ns()
}

#[inline(never)]
fn spin_fast(cpu_ms: u64) {
    spin(cpu_ms);
    black_box(0);
}

#[inline(never)]
fn spin_slow(cpu_ms: u64) {
    spin(cpu_ms);
    black_box(1);
}

#[inline(always)]
fn spin(cpu_ms: u64) {
    let (until, mut x) = (cpu_ns() + cpu_ms * 1_000_000, 1u64);
    while cpu_ns() < until {
        for _ in 0..1 << 16 {
            x = black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
        }
    }
    black_box(x);
}

fn within(addr: usize, f: usize) -> bool {
    (f..f + 512).contains(&addr)
}

/// True when the trie path of `key` passes through an address inside `f`.
fn path_has(agg: &Aggregate, key: &Key, f: fn(u64)) -> bool {
    let f = f as *const () as usize;
    agg.path(key.node)
        .iter()
        .any(|&n| matches!(agg.frame(n), Frame::Addr(a) if within(a as usize + 1, f) || within(a as usize, f)))
}

fn config(wall: bool) -> Config {
    Config {
        sampler: sampler::Config {
            hz: 1000,
            ring_samples: 512,
            unwind: sampler::Unwind::StackCopy,
            stack_copy_kib: 16,
            wall,
        },
        ticks_over_ms: 50.0,
        ..Config::default()
    }
}

/// Runs `body` on a thread opted in as `name`, profiled for exactly its duration.
fn profiled(name: &'static str, config: Config, body: fn()) -> (Profile, Status) {
    let _guard = sampler::TEST_SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner());
    let (ready, wait) = mpsc::channel();
    let (go, start) = mpsc::channel::<()>();
    let (done_tx, done) = mpsc::channel();
    let worker = thread::spawn(move || {
        assert!(sampler::sampled_thread(name));
        ready.send(()).unwrap();
        start.recv().unwrap();
        body();
        let _ = done_tx.send(());
    });
    wait.recv().unwrap();
    let session = super::start(Config {
        threads: vec![name.into()],
        ..config
    })
    .expect("start profiling");
    go.send(()).unwrap();
    let mut mid = session.status();
    while done.recv_timeout(Duration::from_millis(20)) == Err(mpsc::RecvTimeoutError::Timeout) {
        mid = session.status();
    }
    worker.join().unwrap();
    (session.stop().expect("stop profiling"), mid)
}

fn synthetic(kind: Kind, tick: u64, value: u64, stack: &[usize]) -> Record {
    let mut frames = [0; MAX_FRAMES];
    frames[..stack.len()].copy_from_slice(stack);
    Record {
        kind,
        depth: stack.len() as u8,
        ctx: Context {
            tick,
            entity_type: 7,
            chunk: (-3, 9),
            ..Context::default()
        },
        value,
        frames,
    }
}

#[test]
fn only_samples_of_ticks_over_the_threshold_are_slow() {
    let mut agg = Aggregate::new(50_000_000);
    for tick in 1..=6u64 {
        for _ in 0..(tick * 3) {
            agg.add(
                "tick",
                &synthetic(Kind::Cpu, tick, 0, &[0x1000 + tick as usize, 0x2000]),
            );
        }
        let ns = if tick == 4 { 80_000_000 } else { 9_000_000 };
        agg.add("tick", &synthetic(Kind::Tick, tick, ns, &[]));
    }
    agg.add("tick", &synthetic(Kind::Cpu, 7, 0, &[0x1007, 0x2000]));
    agg.finish();
    let slow: u64 = agg
        .counts
        .iter()
        .filter(|(k, _)| k.slow)
        .map(|(_, n)| n)
        .sum();
    let all: u64 = agg.counts.values().sum();
    assert_eq!((slow, all), (12, 3 * 21 + 1));
    assert!(
        agg.counts
            .iter()
            .filter(|(k, _)| k.slow)
            .all(|(k, _)| { matches!(agg.frame(k.node), Frame::Addr(a) if a == 0x1004) })
    );
    let ticks = &agg.ticks[&0];
    assert_eq!((ticks.count, ticks.slow, ticks.max_ns), (6, 1, 80_000_000));
    assert_eq!(ticks.worst[0], (4, 80_000_000));
}

#[test]
fn return_addresses_resolve_inside_the_calling_instruction() {
    let mut agg = Aggregate::new(u64::MAX);
    agg.add("t", &synthetic(Kind::Cpu, 0, 0, &[0x5000, 0x6000, 0x7000]));
    agg.finish();
    let key = *agg.counts.keys().next().unwrap();
    let frames: Vec<_> = agg.path(key.node).iter().map(|&n| agg.frame(n)).collect();
    assert_eq!(
        frames,
        [
            Frame::Thread(0),
            Frame::Addr(0x6fff),
            Frame::Addr(0x5fff),
            Frame::Addr(0x5000)
        ]
    );
    assert_eq!((key.entity, key.chunk), (7, (-3, 9)));
}

#[test]
fn a_sixty_second_session_at_one_khz_stays_bounded() {
    let mut agg = Aggregate::new(50_000_000);
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let samples = 60 * 1000;
    for i in 0..samples {
        let stack: Vec<usize> = (0..MAX_FRAMES)
            .map(|_| 0x1000 + (next() % 400) as usize * 16)
            .collect();
        let mut record = synthetic(Kind::Cpu, i / 20, 0, &stack);
        record.ctx.chunk = ((next() % 5000) as i32, (next() % 5000) as i32);
        agg.add("tick", &record);
        if i % 20 == 19 {
            agg.add("tick", &synthetic(Kind::Tick, i / 20, 1_000_000, &[]));
        }
    }
    agg.finish();
    let counted: u64 = agg.counts.values().sum();
    assert!(agg.nodes() <= MAX_NODES, "{} trie nodes", agg.nodes());
    assert!(
        agg.counts.len() <= MAX_KEYS,
        "{} counters",
        agg.counts.len()
    );
    assert_eq!(
        counted + agg.lost,
        samples,
        "every sample is counted or reported lost"
    );
    assert!(
        agg.truncated > 0,
        "random 64-deep stacks must reach the node cap"
    );
}

#[test]
fn a_realistic_session_needs_few_nodes() {
    let mut agg = Aggregate::new(50_000_000);
    for i in 0..60_000usize {
        let stack = [0x1000 + i % 3, 0x2000 + i % 2, 0x3000, 0x4000];
        agg.add("tick", &synthetic(Kind::Cpu, 0, 0, &stack));
    }
    agg.finish();
    assert!(
        agg.nodes() < 30,
        "{} nodes for 6 distinct stacks",
        agg.nodes()
    );
    assert_eq!(agg.counts.values().sum::<u64>(), 60_000);
}

fn ticks_with_one_slow() {
    for tick in 1..=6u64 {
        sampler::set_tick(tick);
        let started = cpu_ns();
        if tick == 4 {
            spin_slow(120);
        } else {
            spin_fast(8);
        }
        sampler::tick_end(cpu_ns() - started);
    }
}

#[test]
fn a_session_keeps_the_slow_tick_apart_and_reports_status_while_running() {
    first_passing_run(|| {
        let (profile, mid) = profiled("p-ticks", config(false), ticks_with_one_slow);
        let agg = &profile.agg;
        let slow: Vec<_> = agg
            .counts
            .iter()
            .filter(|(k, _)| k.slow && k.state == State::Cpu)
            .collect();
        let slow_n: u64 = slow.iter().map(|(_, n)| **n).sum();
        ensure(slow_n > cpu_count(60), || format!("{slow_n} slow samples"))?;
        ensure(
            slow.iter().all(|(k, _)| path_has(agg, k, spin_slow)),
            || "a slow sample outside spin_slow".into(),
        )?;
        let fast: Vec<_> = agg
            .counts
            .iter()
            .filter(|(k, _)| !k.slow && k.state == State::Cpu)
            .collect();
        ensure(
            fast.iter().all(|(k, _)| !path_has(agg, k, spin_slow)),
            || "a fast sample inside spin_slow".into(),
        )?;
        let fast_n: u64 = fast.iter().map(|(_, n)| **n).sum();
        ensure(fast_n > cpu_count(20), || format!("{fast_n} fast samples"))?;
        // One 120 ms slow tick and five 8 ms fast ticks: 75% of CPU work is slow.
        let slow_share = slow_n as f64 / (slow_n + fast_n) as f64;
        ensure((slow_share - 0.75).abs() < 0.1, || {
            format!("slow share {slow_share}: {slow_n} slow / {fast_n} fast samples")
        })?;
        let ticks = &agg.ticks[&0];
        ensure((ticks.count, ticks.slow) == (6, 1), || {
            format!("{} ticks, {} slow", ticks.count, ticks.slow)
        })?;
        ensure(mid.cpu_samples > 0, || {
            format!("the writer drained during the session: {mid:?}")
        })?;
        ensure(
            profile.writer_cpu_ns > 0 && profile.stats.samples > cpu_count(100),
            || format!("writer {} ns, {:?}", profile.writer_cpu_ns, profile.stats),
        )
    });
}

fn sleeps() {
    thread::sleep(Duration::from_millis(250));
}

#[test]
fn wall_samples_of_a_sleeping_thread_are_waiting() {
    first_passing_run(|| {
        let (profile, _) = profiled("p-wall-sleep", config(true), sleeps);
        let agg = &profile.agg;
        let (waiting, running) = (
            agg.total(State::Waiting, false),
            agg.total(State::Running, false),
        );
        ensure(waiting > 60, || {
            format!("{waiting} waiting samples in 250 ms at 1 kHz")
        })?;
        ensure(running * 10 <= waiting, || {
            format!("{running} running vs {waiting} waiting")
        })?;
        ensure(
            agg.counts
                .keys()
                .filter(|k| k.state == State::Waiting)
                .all(|k| {
                    agg.path(k.node)
                        .iter()
                        .any(|&n| matches!(agg.frame(n), Frame::Wall(State::Waiting)))
                }),
            || "a waiting sample without its wall frame".into(),
        )
    });
}

/// The CPU share `spins` received, in thousandths of its wall time.
static SPIN_SHARE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn spins() {
    let share = crate::sampler::test_support::spin_share_permille(200, spin_fast);
    SPIN_SHARE.store(share, std::sync::atomic::Ordering::Relaxed);
}

#[test]
fn a_wall_session_also_records_cpu_samples_without_mixing_them() {
    first_passing_run(|| {
        let (profile, _) = profiled("p-wall-spin", config(true), spins);
        let agg = &profile.agg;
        let (cpu, running, waiting) = (
            agg.total(State::Cpu, false),
            agg.total(State::Running, false),
            agg.total(State::Waiting, false),
        );
        let share = SPIN_SHARE.load(std::sync::atomic::Ordering::Relaxed);
        // Below a third of a CPU the runner is too busy to tell running from waiting.
        ensure(share >= 333, || {
            format!("the spinning thread ran only {share}/1000 of the time")
        })?;
        // Wall samples filed as CPU ones, or the other way round, leave one count near zero.
        ensure(cpu > cpu_count(100) && running + waiting > 100, || {
            format!("cpu {cpu} running {running} waiting {waiting}")
        })?;
        // A preempted spinner is rightly waiting: running follows the CPU it received, give or
        // take a fifth.
        ensure(
            running * 1000 >= (running + waiting) * (share - 200),
            || format!("{waiting} waiting vs {running} running, with {share}/1000 of the CPU"),
        )
    });
}

#[inline(never)]
fn caller_a() {
    black_box(11u64);
}

#[inline(never)]
fn caller_b() {
    black_box(22u64);
}

#[inline(never)]
fn spin_fast_unit() {
    spin_fast(0);
}

#[inline(never)]
fn spin_slow_unit() {
    spin_slow(0);
}

fn addr(f: fn()) -> usize {
    f as *const () as usize
}

/// Function-start stacks, innermost first; callers sit one byte in so the call-site lookup stays inside them.
fn stack_of(fns: &[fn()]) -> Vec<usize> {
    fns.iter()
        .enumerate()
        .map(|(i, f)| addr(*f) + usize::from(i != 0))
        .collect()
}

fn addresses(agg: &Aggregate) -> Vec<u64> {
    agg.counts
        .keys()
        .flat_map(|k| agg.path(k.node))
        .filter_map(|n| match agg.frame(n) {
            Frame::Addr(a) => Some(a),
            _ => None,
        })
        .collect()
}

fn synthetic_tree() -> Aggregate {
    let mut agg = Aggregate::new(50_000_000);
    let shapes: [(&[fn()], u64, u64); 4] = [
        (&[spin_fast_unit, caller_a], 1, 5),
        (&[spin_fast_unit, caller_b], 1, 2),
        (&[caller_a], 1, 1),
        (&[spin_slow_unit, caller_a], 2, 3),
    ];
    for (tick, tick_ns) in [(1u64, 9_000_000u64), (2, 80_000_000)] {
        for (fns, _, n) in shapes.iter().filter(|s| s.1 == tick) {
            for _ in 0..*n {
                agg.add("t", &synthetic(Kind::Cpu, tick, 0, &stack_of(fns)));
            }
        }
        agg.add("t", &synthetic(Kind::Tick, tick, tick_ns, &[]));
    }
    agg.finish();
    agg
}

fn short(res: &Resolved, id: u32) -> String {
    res.name(id).rsplit("::").next().unwrap().to_string()
}

#[test]
fn the_merged_tree_names_functions_and_counts_known_weights() {
    let agg = synthetic_tree();
    let res = Resolved::new(&agg, &symbolize(addresses(&agg)));
    let all = res.flame(&weights(&agg, |_| true));
    let thread = &all.kids[0];
    assert_eq!(
        (res.name(thread.name), thread.own, thread.total),
        ("thread t", 0, 11)
    );
    let shape = |node: &FNode| -> Vec<(String, u64, u64)> {
        let mut kids: Vec<_> = node
            .kids
            .iter()
            .map(|k| (short(&res, k.name), k.own, k.total))
            .collect();
        kids.sort();
        kids
    };
    assert_eq!(
        shape(thread),
        [("caller_a".into(), 1, 9), ("caller_b".into(), 0, 2)]
    );
    let a = thread
        .kids
        .iter()
        .find(|k| short(&res, k.name) == "caller_a")
        .unwrap();
    assert_eq!(
        shape(a),
        [
            ("spin_fast_unit".into(), 5, 5),
            ("spin_slow_unit".into(), 3, 3)
        ]
    );

    let rows: Vec<_> = top_functions(&res, &all, 10)
        .into_iter()
        .map(|r| (short(&res, r.name), r.own, r.total))
        .collect();
    assert_eq!(
        rows,
        [
            ("spin_fast_unit".to_string(), 7, 7),
            ("spin_slow_unit".to_string(), 3, 3),
            ("caller_a".to_string(), 1, 9),
            ("caller_b".to_string(), 0, 2),
        ]
    );

    let slow = res.flame(&weights(&agg, |k| k.slow));
    assert_eq!(slow.total, 3);
    let slow_rows: Vec<_> = top_functions(&res, &slow, 10)
        .into_iter()
        .map(|r| (short(&res, r.name), r.own, r.total))
        .collect();
    assert_eq!(
        slow_rows,
        [
            ("spin_slow_unit".to_string(), 3, 3),
            ("caller_a".to_string(), 0, 3)
        ]
    );
}

#[test]
fn symbolizing_names_real_functions_and_leaks_no_path() {
    let targets = [
        spin_fast as *const () as u64,
        spin_slow as *const () as u64,
        0x10,
    ];
    let symbols = symbolize(targets);
    assert!(
        symbols.frames(targets[0])[0]
            .name
            .ends_with("tests::spin_fast")
    );
    assert!(
        symbols.frames(targets[1])[0]
            .name
            .ends_with("tests::spin_slow")
    );
    assert_eq!(symbols.frames(0x10)[0].name, "[unmapped 0x10]");
    assert!(symbols.frames(0x99).is_empty());
    let secrets = [
        std::env::var("HOME").unwrap_or_default(),
        std::env::current_exe().unwrap().display().to_string(),
    ];
    for sym in targets.iter().flat_map(|&t| symbols.frames(t)) {
        let shown = format!("{} {:?}", sym.name, sym.file);
        assert!(
            secrets
                .iter()
                .filter(|s| s.len() > 3)
                .all(|s| !shown.contains(s.as_str())),
            "{shown}"
        );
        assert!(
            sym.file.as_deref().is_none_or(|f| !f.contains('/')),
            "{:?}",
            sym.file
        );
    }
}

fn two_functions() {
    spin_slow(150);
    spin_fast(20);
}

#[test]
#[ignore = "daily"]
fn a_live_session_puts_the_function_that_ran_longest_first() {
    first_passing_run(|| {
        let (profile, _) = profiled("p-top", config(false), two_functions);
        let res = Resolved::new(&profile.agg, &symbolize(addresses(&profile.agg)));
        let flame = res.flame(&weights(&profile.agg, |_| true));
        ensure(flame.total == profile.agg.cpu_samples, || {
            format!(
                "flame {} of {} samples",
                flame.total, profile.agg.cpu_samples
            )
        })?;
        let total_of = |name: &str| {
            top_functions(&res, &flame, usize::MAX)
                .into_iter()
                .find(|r| short(&res, r.name) == name)
                .map_or(0, |r| r.total)
        };
        let (slow, fast) = (total_of("spin_slow"), total_of("spin_fast"));
        ensure(fast > 0 && slow > 3 * fast && slow <= flame.total, || {
            format!("{slow} vs {fast} of {}", flame.total)
        })
    });
}

#[test]
fn symbols_keep_the_module_offset_and_the_binary_has_names() {
    let at = spin_fast as *const () as u64 + 1;
    let symbols = symbolize([at, 0x10]);
    let offset = symbols.module_offset(at);
    assert!(offset > 0 && offset < at, "{offset:#x} for {at:#x}");
    assert_eq!(symbols.module_offset(0x10), 0);
    assert_eq!(symbols.module_offset(0x99), 0);
    assert_ne!(symbol_quality(), SymbolQuality::None);
}

#[test]
fn samples_and_ticks_fall_in_the_time_block_current_when_they_were_added() {
    let mut agg = Aggregate::new(50_000_000);
    for (block, tick) in [(0, 1), (2, 2), (2, 3), (5000, 4)] {
        agg.set_time_block(block);
        agg.add("t", &synthetic(Kind::Cpu, tick, 0, &[0x1000]));
        agg.add("t", &synthetic(Kind::Tick, tick, 1_000_000, &[]));
    }
    agg.finish();
    let mut per_block = [0u64; MAX_TIME_BLOCKS];
    for (key, n) in &agg.counts {
        per_block[key.time_block as usize] += n;
    }
    assert_eq!(
        (per_block[0], per_block[2], per_block[MAX_TIME_BLOCKS - 1]),
        (1, 2, 1)
    );
    assert_eq!(per_block.iter().sum::<u64>(), 4);
    assert_eq!(agg.block_ticks[&0][..3], [1, 0, 2]);
    assert_eq!(agg.block_ticks[&0].len(), MAX_TIME_BLOCKS);
    assert_eq!(agg.time_blocks(), MAX_TIME_BLOCKS);
}

#[test]
fn a_live_session_cuts_its_samples_into_blocks_of_block_s() {
    use std::sync::{Arc, Mutex, atomic::AtomicBool};

    let _guard = sampler::TEST_SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner());

    // CPU-budgeted work has no wall-time upper bound when the thread is descheduled.
    // Advance a controlled elapsed clock only after the live sampler filled each bucket.
    // Keep the production elapsed / block_s calculation, and wait for a notification
    // rather than sleeping or polling session status for an assumed duration.
    let (complete, completed) = mpsc::channel();
    let progress = Mutex::new((0u16, 0u64, Some(complete)));
    let block_s = 0.1;
    let block = Duration::from_secs_f32(block_s);
    let config = Config {
        block_s,
        test_clock: Some(Arc::new(move |_: Instant, agg: &Aggregate| {
            let mut progress = progress.lock().unwrap();
            // CPU keys stay pending until a tick marker, a full pending buffer or
            // finish(). The monotonic counter includes this drain's pending samples.
            if agg.cpu_samples > progress.1 {
                progress.1 = agg.cpu_samples;
                if progress.0 < 5 {
                    progress.0 += 1;
                } else if let Some(complete) = progress.2.take() {
                    complete.send(()).unwrap();
                }
            }
            // Stay within each bucket, away from floating-point boundary rounding.
            block * u32::from(progress.0) + block / 2
        })),
        threads: vec!["p-blocks".into()],
        ..config(false)
    };
    let running = Arc::new(AtomicBool::new(true));
    let work = running.clone();
    let (ready, registered) = mpsc::channel();
    let (go, start) = mpsc::channel();
    let worker = thread::spawn(move || {
        assert!(sampler::sampled_thread("p-blocks"));
        ready.send(()).unwrap();
        start.recv().unwrap();
        // This is the CPU workload being sampled, not a wait for test progress.
        while work.load(Relaxed) {
            spin_fast(1);
        }
    });
    registered.recv().unwrap();
    let session = super::start(config).expect("start profiling");
    go.send(()).unwrap();
    let completion = completed.recv_timeout(Duration::from_secs(10));
    // Always release and join the workload, including on a notification timeout.
    running.store(false, Relaxed);
    worker.join().unwrap();
    let profile = session.stop().expect("stop profiling");
    completion.expect("live samples in every controlled time block");
    let blocks: std::collections::BTreeSet<u16> =
        profile.agg.counts.keys().map(|k| k.time_block).collect();
    assert_eq!(blocks, (0..=5).collect());
}

#[test]
fn all_threads_session_samples_short_lived_and_persistent_late_threads() {
    let _guard = sampler::TEST_SESSIONS
        .write()
        .unwrap_or_else(|e| e.into_inner());
    first_passing_run(|| {
        let cpu_ms = cpu_ms_for_samples(40);
        let (anchor_ready, anchor_registered) = mpsc::channel();
        let (anchor_stop, anchor_done) = mpsc::channel::<()>();
        let anchor = thread::spawn(move || {
            assert!(sampler::sampled_thread("p-all-anchor"));
            anchor_ready.send(()).unwrap();
            let _ = anchor_done.recv();
        });
        anchor_registered.recv().unwrap();

        let session = super::start(Config {
            threads: Vec::new(),
            drain_every: Some(Duration::from_secs(60)),
            ..config(false)
        })
        .expect("start all-threads profile");

        let short = thread::spawn(move || {
            assert!(sampler::sampled_thread("p-all-short"));
            spin_slow(cpu_ms);
        });
        let (persist_done_tx, persist_done) = mpsc::channel();
        let (persist_stop_tx, persist_stop) = mpsc::channel::<()>();
        let persist = thread::spawn(move || {
            assert!(sampler::sampled_thread("p-all-persist"));
            spin_fast(cpu_ms);
            persist_done_tx.send(()).unwrap();
            let _ = persist_stop.recv();
        });

        short.join().unwrap();
        persist_done.recv().unwrap();
        let profile = session.stop().expect("stop all-threads profile");

        drop(persist_stop_tx);
        persist.join().unwrap();
        drop(anchor_stop);
        anchor.join().unwrap();

        let agg = &profile.agg;
        let check_thread = |name: &str, func: fn(u64)| -> Result<(), String> {
            let idx = agg
                .threads
                .iter()
                .position(|t| t == name)
                .ok_or_else(|| format!("missing thread {name} in {:?}", agg.threads))?
                as u16;
            let mut total = 0u64;
            let mut matching = 0u64;
            for (key, &count) in &agg.counts {
                if key.state == State::Cpu
                    && agg.path(key.node).first().copied().map(|n| agg.frame(n))
                        == Some(Frame::Thread(idx))
                {
                    total += count;
                    if path_has(agg, key, func) {
                        matching += count;
                    }
                }
            }
            ensure(matching >= 15, || {
                format!("{name}: only {matching} matching CPU samples (total {total})")
            })?;
            ensure(matching * 10 >= total * 8, || {
                format!("{name}: {matching} of {total} CPU samples matched expected function")
            })
        };
        check_thread("p-all-short", spin_slow)?;
        check_thread("p-all-persist", spin_fast)?;
        ensure(profile.enrollment_error.is_none(), || {
            format!(
                "unexpected enrollment error: {:?}",
                profile.enrollment_error
            )
        })?;
        ensure(profile.stats.dropped == 0, || {
            format!("dropped samples: {:?}", profile.stats)
        })
    });
}

#[test]
fn enrollment_error_surfaces_in_profile_on_drain_and_stop() {
    use std::sync::Mutex;

    let mut slot = None;
    record_enrollment_error(&mut slot, Some(io::Error::other("first error")));
    record_enrollment_error(&mut slot, Some(io::Error::other("second error")));
    assert_eq!(slot.as_deref(), Some("first error"));

    let _guard = sampler::TEST_SESSIONS
        .read()
        .unwrap_or_else(|e| e.into_inner());

    // Drain path: error consumed during periodic drain survives into Profile.
    {
        let (anchor_ready, anchor_registered) = mpsc::channel();
        let (anchor_stop, anchor_done) = mpsc::channel::<()>();
        let anchor = thread::spawn(move || {
            assert!(sampler::sampled_thread("p-enroll-err-drain"));
            anchor_ready.send(()).unwrap();
            let _ = anchor_done.recv();
        });
        anchor_registered.recv().unwrap();

        let (drained_tx, drained_rx) = mpsc::channel();
        let clock_state = Mutex::new((0u32, Some(drained_tx)));
        let injected = Arc::new(Mutex::new(Some(io::Error::other(
            "simulated drain enrollment failure",
        ))));
        let session = super::start(Config {
            threads: vec!["p-enroll-err-drain".into()],
            drain_every: Some(Duration::from_millis(5)),
            test_clock: Some(Arc::new(move |_, _| {
                let mut state = clock_state.lock().unwrap();
                state.0 += 1;
                if state.0 >= 2
                    && let Some(tx) = state.1.take()
                {
                    let _ = tx.send(());
                }
                Duration::ZERO
            })),
            test_enrollment_error: Some(injected.clone()),
            ..config(false)
        })
        .expect("start profiling");
        let drained = drained_rx.recv_timeout(Duration::from_secs(5));
        let consumed_before_stop = injected.lock().unwrap().is_none();
        let profile = session.stop().expect("stop profiling");
        drop(anchor_stop);
        anchor.join().unwrap();
        drained.expect("writer completed drain iteration");
        assert!(consumed_before_stop);
        assert_eq!(
            profile.enrollment_error.as_deref(),
            Some("simulated drain enrollment failure")
        );
    }

    // Stop path: error surfaced at detach_enrollment survives into Profile.
    {
        let (anchor_ready, anchor_registered) = mpsc::channel();
        let (anchor_stop, anchor_done) = mpsc::channel::<()>();
        let anchor = thread::spawn(move || {
            assert!(sampler::sampled_thread("p-enroll-err-stop"));
            anchor_ready.send(()).unwrap();
            let _ = anchor_done.recv();
        });
        anchor_registered.recv().unwrap();

        let injected = Arc::new(Mutex::new(Some(io::Error::other(
            "simulated stop enrollment failure",
        ))));
        let session = super::start(Config {
            threads: vec!["p-enroll-err-stop".into()],
            drain_every: Some(Duration::from_secs(60)),
            test_enrollment_error: Some(injected),
            ..config(false)
        })
        .expect("start profiling");
        let profile = session.stop().expect("stop profiling");
        drop(anchor_stop);
        anchor.join().unwrap();
        assert_eq!(
            profile.enrollment_error.as_deref(),
            Some("simulated stop enrollment failure")
        );
    }
}
