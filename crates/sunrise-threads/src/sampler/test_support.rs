//! Linux sampling-test calibration, independent of rings, unwinding and aggregation.
//! The sampler itself is Linux-only. Dependent test crates opt in with the
//! `sampling-test-support` feature and gate their sampling tests on Linux.

use std::cell::Cell;
use std::sync::Mutex;

#[derive(Clone, Copy)]
struct Calibration {
    hz: f64,
    generation: u64,
}

pub(super) struct CalibrationCache {
    state: Mutex<Option<Calibration>>,
}

impl CalibrationCache {
    pub(super) const fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }

    /// The cached rate, measuring once when there is none. A failed first measurement panics, as
    /// the once-per-process `OnceLock` did: without a rate no test can scale its bounds.
    pub(super) fn hz(&self, measure: impl FnOnce() -> Option<f64>) -> f64 {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let cal = *guard.get_or_insert_with(|| Calibration {
            hz: measure().expect("CPU timer calibration failed"),
            generation: 1,
        });
        SEEN_GENERATION.with(|seen| seen.set(Some(cal.generation)));
        cal.hz
    }

    /// Re-measures when `seen_generation` is still the active calibration, keeping the highest
    /// observed rate. Contention on a busy runner can only coalesce or delay CPU timer signals
    /// (biasing a measurement downward); keeping the maximum recovers from a low startup reading
    /// without letting a loaded retry poison later runs.
    ///
    /// A refresh that delivers no signals keeps the rate the process already has and does not
    /// panic: the caller's retry loop goes on to its next sampling attempt, and the generation
    /// still advances so that attempt's failure re-measures again.
    fn refresh_if_stale(&self, seen_generation: u64, measure: impl FnOnce() -> Option<f64>) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(cal) = guard.as_mut() else {
            return;
        };
        if cal.generation != seen_generation {
            return;
        }
        if let Some(measured) = measure()
            && measured > cal.hz
        {
            cal.hz = measured;
        }
        cal.generation += 1;
    }
}

static HZ: CalibrationCache = CalibrationCache::new();

thread_local! {
    static SEEN_GENERATION: Cell<Option<u64>> = const { Cell::new(None) };
}

#[cfg(test)]
pub(super) fn attempt_read_rate() -> bool {
    SEEN_GENERATION.with(|seen| seen.get().is_some())
}

/// Measures the rate on a fresh thread: `None` when the kernel delivered no signals in the
/// measurement window (or the worker died), which a refresh answers by keeping the cached rate.
fn measure_cpu_hz_on_worker() -> Option<f64> {
    std::thread::spawn(super::os::measure_cpu_hz)
        .join()
        .ok()?
        .ok()
}

/// Effective CPU timer deliveries per second when requesting 1 kHz on this kernel.
/// A dedicated unregistered thread counts raw signals using the sampler's existing
/// once-installed handler. It never replaces handlers owned by concurrent tests.
/// When a [`first_passing_run`] attempt that read this rate fails, the next attempt
/// re-measures so a low reading taken under startup load does not stick for the process;
/// a re-measurement that fails keeps the rate already cached.
pub fn cpu_hz() -> f64 {
    HZ.hz(measure_cpu_hz_on_worker)
}

/// CPU workload duration targeting the number of timer deliveries that `nominal_ms`
/// would produce at 1 kHz. Saturation fixtures keep their fixed ring sizes and drop
/// bounds, but run enough CPU work to exercise the same number of signal deliveries.
pub fn cpu_ms_for_samples(nominal_ms: u64) -> u64 {
    (nominal_ms as f64 * 1000.0 / cpu_hz()).ceil() as u64
}

fn scale_cpu_count(nominal_at_1000_hz: u64, hz: f64) -> u64 {
    let scaled = (nominal_at_1000_hz as f64 * hz / 1000.0).ceil() as u64;
    if nominal_at_1000_hz == 0 {
        0
    } else {
        scaled.max(1)
    }
}

/// Scale a CPU sample-count bound specified for a requested 1 kHz timer.
/// Ceil and a nonzero minimum prevent calibration from erasing small bounds.
/// Wall-clock sample bounds and behavioral proportions must not use this scale.
pub fn cpu_count(nominal_at_1000_hz: u64) -> u64 {
    scale_cpu_count(nominal_at_1000_hz, cpu_hz())
}

/// The share of wall time, in thousandths, that this thread ran while `spin` burned `cpu_ms` of
/// CPU. On a loaded runner a spinning thread is preempted, and its wall samples then rightly say
/// waiting; tests judge the running label against this share.
pub fn spin_share_permille(cpu_ms: u64, spin: fn(u64)) -> u64 {
    let (wall, cpu) = (std::time::Instant::now(), super::os::thread_cpu_ns());
    spin(cpu_ms);
    let ran = super::os::thread_cpu_ns() - cpu;
    (ran * 1000 / (wall.elapsed().as_nanos() as u64).max(1)).min(1000)
}

pub(super) fn first_passing_run_with(
    cache: &CalibrationCache,
    mut measure: impl FnMut() -> Option<f64>,
    mut run: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for attempt in 0..5 {
        SEEN_GENERATION.with(|seen| seen.set(None));
        match run() {
            Ok(()) => return Ok(()),
            Err(failure) => {
                failures.push(failure);
                if attempt + 1 < 5
                    && let Some(seen_generation) = SEEN_GENERATION.with(Cell::take)
                {
                    cache.refresh_if_stale(seen_generation, &mut measure);
                }
            }
        }
    }
    Err(format!("no run of five passed:\n{}", failures.join("\n")))
}

/// Runs a live sampling measurement up to five times and passes on the first run whose checks all
/// hold, panicking with every run's failure otherwise. A thread's CPU timer fires on the
/// scheduler's tick while it runs and its wall timer while the runner gets to deliver it, so on a
/// loaded runner one run can see far fewer samples, or skewed shares, than its work is worth. If
/// a failed attempt read [`cpu_hz`], calibration is retried before the next attempt so a low
/// startup reading cannot fail every retry; a retry that fails to measure keeps the rate it had.
/// A sampler fault fails the same check in every run and still fails the test.
pub fn first_passing_run(run: impl FnMut() -> Result<(), String>) {
    if let Err(failures) = first_passing_run_with(&HZ, measure_cpu_hz_on_worker, run) {
        panic!("{failures}");
    }
}

/// One check of a [`first_passing_run`] measurement: `Err(why())` when `ok` is false.
pub fn ensure(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::{CalibrationCache, ensure, first_passing_run_with, scale_cpu_count};

    #[test]
    fn a_low_initial_calibration_recovers_on_retry_without_degrading_later_runs() {
        let cache = CalibrationCache::new();
        let readings = [650.0, 1000.0, 620.0];
        let next_reading = Cell::new(0usize);
        let measure = || {
            let i = next_reading.get();
            next_reading.set(i + 1);
            Some(readings[i])
        };

        // First call sees a low 650 Hz reading so 202 samples exceeds the upper bound; the retry
        // recalibrates to 1000 Hz and passes without widening the bound.
        let mut attempts = 0usize;
        first_passing_run_with(&cache, measure, || {
            attempts += 1;
            let hz = cache.hz(measure);
            let lo = scale_cpu_count(140, hz);
            let hi = scale_cpu_count(260, hz);
            ensure((lo..=hi).contains(&202), || {
                format!("202 outside {lo}..={hi} at {hz} Hz")
            })
        })
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(next_reading.get(), 2);

        // A later transient failure that triggers recalibration under load (620 Hz) must not
        // overwrite the higher 1000 Hz rate for the following attempt.
        let mut second_attempts = 0usize;
        first_passing_run_with(&cache, measure, || {
            second_attempts += 1;
            let hz = cache.hz(measure);
            if second_attempts == 1 {
                return Err("transiently starved run".into());
            }
            let lo = scale_cpu_count(140, hz);
            let hi = scale_cpu_count(260, hz);
            ensure((lo..=hi).contains(&202), || {
                format!("202 outside {lo}..={hi} at {hz} Hz")
            })
        })
        .unwrap();
        assert_eq!(second_attempts, 2);
        assert_eq!(next_reading.get(), 3);
    }

    #[test]
    fn a_retry_that_did_not_read_cpu_hz_skips_recalibration() {
        let cache = CalibrationCache::new();
        let calls = Cell::new(0usize);
        let mut attempts = 0usize;
        first_passing_run_with(
            &cache,
            || {
                calls.set(calls.get() + 1);
                Some(1000.0)
            },
            || {
                attempts += 1;
                ensure(attempts == 2, || "wall retry".into())
            },
        )
        .unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn a_failed_refresh_keeps_the_previous_rate_and_the_retry_loop_continues() {
        let cache = CalibrationCache::new();
        // 700 Hz at startup, then a refresh that delivers no signals, then 1000 Hz.
        let next_reading = Cell::new(0usize);
        let measure = || {
            let i = next_reading.get();
            next_reading.set(i + 1);
            match i {
                0 => Some(700.0),
                1 => None,
                _ => Some(1000.0),
            }
        };
        let mut seen = Vec::new();
        first_passing_run_with(&cache, measure, || {
            let hz = cache.hz(measure);
            seen.push(hz);
            ensure(seen.len() == 3, || {
                format!("attempt {} at {hz} Hz", seen.len())
            })
        })
        .unwrap();
        // The failed refresh left 700 Hz in place for the second attempt; the third one saw the
        // 1000 Hz the following refresh measured.
        assert_eq!(seen, [700.0, 700.0, 1000.0]);
        assert_eq!(next_reading.get(), 3);
    }

    #[test]
    fn every_attempts_failure_survives_a_failed_refresh() {
        let cache = CalibrationCache::new();
        // The first measurement succeeds; every refresh after it delivers no signals.
        let next_reading = Cell::new(0usize);
        let measure = || {
            let i = next_reading.get();
            next_reading.set(i + 1);
            (i == 0).then_some(1000.0)
        };
        let mut attempts = 0usize;
        let error = first_passing_run_with(&cache, measure, || {
            attempts += 1;
            let _hz = cache.hz(measure);
            Err(format!("run {attempts} failed"))
        })
        .unwrap_err();
        assert_eq!(attempts, 5);
        for attempt in 1..=5 {
            assert!(error.contains(&format!("run {attempt} failed")), "{error}");
        }
    }

    #[test]
    #[should_panic(expected = "CPU timer calibration failed")]
    fn a_failed_initial_calibration_still_panics() {
        CalibrationCache::new().hz(|| None);
    }
}
