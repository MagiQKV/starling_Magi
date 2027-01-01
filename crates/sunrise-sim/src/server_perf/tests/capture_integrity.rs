use std::collections::BTreeSet;
use std::io::{self, Write};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use sunrise_perf::{Entry, Follower};
use sunrise_perf_format::CHANNEL_CAPACITY;
use sunrise_perf_format::v1::HealthSample;

use super::*;

#[derive(Clone, Default)]
struct StalledDisk {
    open: Arc<(Mutex<bool>, Condvar)>,
    flushes: Arc<(Mutex<usize>, Condvar)>,
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl StalledDisk {
    fn release(&self) {
        *self.open.0.lock().unwrap() = true;
        self.open.1.notify_all();
    }

    fn wait_flushes(&self, target: usize) {
        let (lock, cvar) = &*self.flushes;
        let (_guard, timeout) = cvar
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |n| {
                *n < target
            })
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "stalled disk did not flush {target} fields in time"
        );
    }
}

impl Write for StalledDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let (lock, cvar) = &*self.open;
        let (guard, timeout) = cvar
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |open| !*open)
            .unwrap();
        assert!(!timeout.timed_out(), "stalled disk was never released");
        drop(guard);
        self.bytes.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let (lock, cvar) = &*self.flushes;
        *lock.lock().unwrap() += 1;
        cvar.notify_all();
        Ok(())
    }
}

struct ReleaseOnDrop(StalledDisk);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn fill_channel(tx: &FieldSender) {
    let mut filled = false;
    for i in 0..=CHANNEL_CAPACITY {
        if !tx.send(Field::Health(HealthSample {
            side: S::Server as i32,
            t: i as f64,
            ..Default::default()
        })) {
            filled = true;
            break;
        }
    }
    assert!(filled, "expected writer channel to saturate");
}

fn sample_bench() -> BenchResult {
    BenchResult {
        side: S::Server as i32,
        format: sunrise_bench::FORMAT.to_owned(),
        report_json: r#"{"format":"sunrise-benchmark-report","version":1}"#.to_owned(),
        corpus_id: String::new(),
    }
}

#[test]
fn dropped_mid_capture_span_block_or_mark_sets_dropped_required_while_final_fields_survive() {
    // Subcase 1: mid-capture 5s SpanBlock drop under backpressure.
    {
        let disk = StalledDisk::default();
        let _guard = ReleaseOnDrop(disk.clone());
        let writer = WriterThread::spawn(disk.clone()).unwrap();
        let tx = writer.sender();
        let mut perf = ServerPerf::new(0.0, 250.0);
        perf.join_capture(0.0, 0.0, tx.clone(), PathBuf::new(), options(20.0))
            .unwrap();
        perf.tick(
            0.5,
            10.0,
            Some(TickDetail {
                cpu_ms: Some(9.0),
                spans: tick_spans(10.0),
            }),
            WorldCounts::default,
            Vec::new,
        );
        fill_channel(&tx);

        // Crossing BLOCK_S (5.0s) closes block 0 while the channel is full.
        perf.tick(
            5.5,
            12.0,
            Some(TickDetail {
                cpu_ms: Some(11.0),
                spans: tick_spans(12.0),
            }),
            WorldCounts::default,
            Vec::new,
        );
        let bench = sample_bench();
        assert!(perf.begin_stop(
            6.0,
            R::Normal,
            CaptureEnd {
                bench: vec![bench.clone()],
                ..CaptureEnd::default()
            },
        ));
        disk.release();

        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        assert!(saved.dropped_required);
        assert_eq!(saved.reason, R::Normal);

        drop(perf);
        drop(tx);
        let (disk, samples_missing) = writer.finish_with_sample_status(Ok(())).unwrap();
        assert!(!samples_missing);
        let bytes = disk.bytes.lock().unwrap().clone();
        let capture = sunrise_perf::read_capture(&bytes).unwrap();
        assert_eq!(capture.span_blocks.len(), 1);
        assert_eq!(capture.span_blocks[0].block, 1);
        assert_eq!(capture.span_blocks[0].units, 1);
        assert_eq!(
            text(&capture, capture.span_blocks[0].thread),
            "Server thread"
        );
        assert_eq!(capture.spans.len(), 1);
        assert_eq!(capture.spans[0].count, 2);
        assert_eq!(capture.bench, [bench]);
        assert_eq!(capture.stop.len(), 1);
        assert_eq!(capture.stop[0].reason(), R::Normal);
    }

    // Subcase 2: mid-capture Mark drop under backpressure.
    {
        let disk = StalledDisk::default();
        let _guard = ReleaseOnDrop(disk.clone());
        let writer = WriterThread::spawn(disk.clone()).unwrap();
        let tx = writer.sender();
        let mut perf = ServerPerf::new(0.0, 250.0);
        perf.join_capture(0.0, 0.0, tx.clone(), PathBuf::new(), options(10.0))
            .unwrap();
        perf.tick(
            0.5,
            10.0,
            Some(TickDetail {
                cpu_ms: Some(9.0),
                spans: tick_spans(10.0),
            }),
            WorldCounts::default,
            Vec::new,
        );
        fill_channel(&tx);

        assert!(perf.mark(1.0, "benchmark.travel.begin"));
        let bench = sample_bench();
        assert!(perf.begin_stop(
            2.0,
            R::Normal,
            CaptureEnd {
                bench: vec![bench.clone()],
                ..CaptureEnd::default()
            },
        ));
        disk.release();

        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        assert!(saved.dropped_required);
        assert_eq!(saved.reason, R::Normal);

        drop(perf);
        drop(tx);
        let (disk, samples_missing) = writer.finish_with_sample_status(Ok(())).unwrap();
        assert!(!samples_missing);
        let bytes = disk.bytes.lock().unwrap().clone();
        let capture = sunrise_perf::read_capture(&bytes).unwrap();
        assert!(capture.marks.is_empty());
        assert_eq!(capture.span_blocks.len(), 1);
        assert_eq!(capture.spans.len(), 1);
        assert_eq!(capture.spans[0].count, 1);
        assert_eq!(capture.bench, [bench]);
        assert_eq!(capture.stop.len(), 1);
        assert_eq!(capture.stop[0].reason(), R::Normal);
    }
}

#[test]
fn normal_capture_reports_zero_required_drops_and_effective_gpu_mode() {
    let scratch = Scratch::new("capture-integrity-normal");
    let cases = [
        (GpuMode::Off, R::Normal),
        (GpuMode::Passes, R::Normal),
        (GpuMode::Detail, R::WindowCap),
        (GpuMode::Off, R::WindowCap),
    ];
    for (i, (gpu, reason)) in cases.into_iter().enumerate() {
        let dir = scratch.0.join(format!("case-{i}"));
        let mut perf = ServerPerf::new(0.0, 250.0);
        let mut opts = options(5.0);
        opts.gpu = gpu;
        perf.start_capture(0.0, &dir, opts).unwrap();
        perf.tick(
            0.5,
            10.0,
            Some(TickDetail {
                cpu_ms: Some(9.0),
                spans: tick_spans(10.0),
            }),
            WorldCounts::default,
            Vec::new,
        );
        assert!(perf.mark(1.0, "phase.begin"));
        let saved = perf
            .stop_capture(2.0, reason, CaptureEnd::default())
            .unwrap()
            .unwrap();
        assert!(!saved.dropped_required);
        assert!(!saved.samples_missing);
        assert_eq!(saved.gpu, gpu);
        assert_eq!(saved.reason, reason);

        let capture = read(&saved.path);
        assert_eq!(capture.start[0].options.as_ref().unwrap().gpu(), gpu);
        assert_eq!(capture.stop[0].reason(), reason);
        assert_eq!(capture.marks.len(), 1);
    }
}

fn assert_counter_stream_order(bytes: &[u8], expected_name: &str, expect_samples: bool) {
    let entries = Follower::new().push(bytes).unwrap();
    let mut seen_strings = BTreeSet::new();
    let mut seen_defs = BTreeSet::new();
    let mut sample_count = 0usize;
    for entry in entries {
        match entry {
            Entry::Field(Field::String(s)) => {
                seen_strings.insert(s.id);
            }
            Entry::Field(Field::CounterDef(def)) => {
                assert!(
                    seen_strings.contains(&def.name),
                    "counter def {} referenced undefined name string {}",
                    def.id,
                    def.name
                );
                for label in &def.labels {
                    assert!(seen_strings.contains(&label.key));
                    assert!(seen_strings.contains(&label.value));
                }
                if def.unit != 0 {
                    assert!(seen_strings.contains(&def.unit));
                }
                seen_defs.insert(def.id);
            }
            Entry::Field(Field::Counters(sample)) => {
                sample_count += 1;
                for id in &sample.ids {
                    assert!(
                        seen_defs.contains(id),
                        "counter sample referenced undefined counter id {id}"
                    );
                }
            }
            _ => {}
        }
    }
    let capture = sunrise_perf::read_capture(bytes).unwrap();
    let target = capture
        .counter_defs
        .iter()
        .find(|def| text(&capture, def.name) == expected_name)
        .expect("expected counter definition in capture");
    if expect_samples {
        assert!(sample_count > 0, "expected at least one counter sample");
        assert!(
            capture
                .counters
                .iter()
                .any(|sample| sample.ids.contains(&target.id))
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn sampler_start_failure_sets_samples_missing() {
    let _turn = crate::server_perf::SAMPLED_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::thread::spawn(|| {
        assert!(sunrise_threads::sampler::sampled_thread("tick"));
        let conflicting =
            sunrise_threads::sampler::start(sunrise_threads::sampler::Config::default(), |name| {
                name == "tick"
            })
            .expect("claim tick thread");

        let scratch = Scratch::new("capture-integrity-sampler-start-failed");
        let mut perf = ServerPerf::new(0.0, 250.0);
        let mut opts = options(5.0);
        opts.samples = true;
        perf.start_capture(0.0, &scratch.0, opts).unwrap();
        let saved = perf
            .stop_capture(1.0, R::Normal, CaptureEnd::default())
            .unwrap()
            .unwrap();
        drop(conflicting);

        assert!(saved.samples_missing);
        let capture = read(&saved.path);
        assert!(capture.samples.is_empty());
        assert!(
            capture
                .warnings
                .iter()
                .any(|w| w.code() == WarningCode::SamplerUnavailable)
        );
        assert!(
            capture
                .warnings
                .iter()
                .any(|w| w.code() == WarningCode::SampleTableUnavailable)
        );
    })
    .join()
    .unwrap();
}

#[test]
fn dropped_counter_def_is_retried_and_flushed_before_samples() {
    let counter_name = "test_dropped_def_counter";
    let counter = sunrise_perf_format::counter(counter_name, &[]);
    counter.add(7);

    // Subcase 1: deferred while saturated, then retried mid-capture before the next CounterSample.
    {
        let disk = StalledDisk::default();
        let _guard = ReleaseOnDrop(disk.clone());
        let writer = WriterThread::spawn(disk.clone()).unwrap();
        let tx = writer.sender();
        let mut perf = ServerPerf::new(0.0, 250.0);
        perf.join_capture(0.0, 0.0, tx.clone(), PathBuf::new(), options(10.0))
            .unwrap();
        fill_channel(&tx);

        perf.tick(1.5, 10.0, None, WorldCounts::default, Vec::new);
        assert!(
            !perf
                .session
                .as_ref()
                .unwrap()
                .pending_counter_defs
                .is_empty()
        );

        disk.release();
        disk.wait_flushes(CHANNEL_CAPACITY);

        perf.tick(2.5, 10.0, None, WorldCounts::default, Vec::new);
        assert!(
            perf.session
                .as_ref()
                .unwrap()
                .pending_counter_defs
                .is_empty()
        );

        assert!(perf.begin_stop(3.0, R::Normal, CaptureEnd::default()));
        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        assert!(!saved.dropped_required);
        assert!(!saved.samples_missing);

        drop(perf);
        drop(tx);
        let (disk, samples_missing) = writer.finish_with_sample_status(Ok(())).unwrap();
        assert!(!samples_missing);
        let bytes = disk.bytes.lock().unwrap().clone();
        assert_counter_stream_order(&bytes, counter_name, true);
    }

    // Subcase 2: still pending at begin_stop, flushed losslessly in Session::finish.
    {
        let disk = StalledDisk::default();
        let _guard = ReleaseOnDrop(disk.clone());
        let writer = WriterThread::spawn(disk.clone()).unwrap();
        let tx = writer.sender();
        let mut perf = ServerPerf::new(0.0, 250.0);
        perf.join_capture(0.0, 0.0, tx.clone(), PathBuf::new(), options(10.0))
            .unwrap();
        fill_channel(&tx);

        perf.tick(1.5, 10.0, None, WorldCounts::default, Vec::new);
        assert!(
            !perf
                .session
                .as_ref()
                .unwrap()
                .pending_counter_defs
                .is_empty()
        );

        assert!(perf.begin_stop(2.0, R::Normal, CaptureEnd::default()));
        disk.release();
        let saved = perf.take_saved(true).pop().unwrap().unwrap();
        assert!(!saved.dropped_required);
        assert!(!saved.samples_missing);

        drop(perf);
        drop(tx);
        let (disk, samples_missing) = writer.finish_with_sample_status(Ok(())).unwrap();
        assert!(!samples_missing);
        let bytes = disk.bytes.lock().unwrap().clone();
        assert_counter_stream_order(&bytes, counter_name, false);
    }
}
