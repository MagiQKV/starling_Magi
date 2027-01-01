//! The randoms vanilla creates unseeded: `RandomSource.create()` (sounds,
//! screens, the torch flicker, a raid's random) and an entity's own random
//! (`Entity.random`). Each is seeded from one shared counter and the clock, as
//! `RandomSupport.generateUniqueSeed` does. Kept out of `sunrise_core::random`,
//! whose streams are only ever seeded explicitly.
use sunrise_core::random::{ClientRandom, EntityRandom, LegacyRandom, SeededLootRandom};

/// `RandomSource.create()`.
pub fn create() -> LegacyRandom {
    LegacyRandom::new(unique_seed())
}

/// An entity's own random (`Entity.random`), `RandomSource.create()` as
/// vanilla's is. Draws from an entity's own random never touch the level's.
pub fn entity() -> LegacyRandom {
    create()
}

/// A new entity's random, `RandomSource.create()` as `Entity.random` is; the one fresh-entity constructor.
pub fn fresh_entity_random() -> EntityRandom {
    EntityRandom::own(LegacyRandom::new(unique_seed()))
}

/// A client listener's cosmetic random, `RandomSource.create()` as vanilla's is; the one fresh-client constructor.
pub fn fresh_client_random() -> ClientRandom {
    ClientRandom::for_client(LegacyRandom::new(unique_seed()))
}

/// A client listener's cosmetic random from an explicit seed.
pub fn seeded_client(seed: i64) -> ClientRandom {
    ClientRandom::for_client(LegacyRandom::new(seed))
}

/// A loot table's random from an explicit seed.
pub fn seeded_loot(seed: i64) -> SeededLootRandom {
    SeededLootRandom::for_loot(LegacyRandom::new(seed))
}

/// `RandomSupport.SEED_UNIQUIFIER`'s start and step.
const UNIQUIFIER_START: i64 = 8_682_522_807_148_012;
const UNIQUIFIER_STEP: i64 = 1_181_783_497_276_652_981;

/// Seeds recorded by a diagnostic serial run and replayed by its grouped copy. Client threads
/// continue to allocate normal seeds; verification never rewinds the process-wide counter.
pub struct SeedReplay {
    seeds: Vec<i64>,
    next: std::sync::atomic::AtomicUsize,
}
impl SeedReplay {
    pub fn complete(&self) -> bool {
        self.next.load(std::sync::atomic::Ordering::Relaxed) == self.seeds.len()
    }
}

enum SeedScope {
    Record(Vec<i64>),
    Replay(std::sync::Arc<SeedReplay>),
}

struct RestoreSeeds(Option<SeedScope>);
impl Drop for RestoreSeeds {
    fn drop(&mut self) {
        SEEDS.with(|s| *s.borrow_mut() = self.0.take());
    }
}

thread_local! {
    /// This thread's uniquifier under `SUNRISE_TEST_SEEDS`.
    static THREAD_UNIQUIFIER: std::cell::Cell<i64> = const { std::cell::Cell::new(UNIQUIFIER_START) };
    static SEEDS: std::cell::RefCell<Option<SeedScope>> = const { std::cell::RefCell::new(None) };
}

/// Run the serial diagnostic copy, retaining the actual seeds it allocated (including clocks).
pub fn record_seeds<R>(f: impl FnOnce() -> R) -> (R, std::sync::Arc<SeedReplay>) {
    let _restore = RestoreSeeds(SEEDS.with(|s| s.replace(Some(SeedScope::Record(Vec::new())))));
    let result = f();
    let seeds = SEEDS.with(|s| match s.take() {
        Some(SeedScope::Record(seeds)) => seeds,
        _ => unreachable!("recording scope restored"),
    });
    (
        result,
        std::sync::Arc::new(SeedReplay {
            seeds,
            next: std::sync::atomic::AtomicUsize::new(0),
        }),
    )
}

/// Replay the serial copy's seeds on this thread; an extra or missing allocation makes
/// `complete` false.
pub fn replay_seeds<R>(seeds: std::sync::Arc<SeedReplay>, f: impl FnOnce() -> R) -> R {
    let _restore = RestoreSeeds(SEEDS.with(|s| s.replace(Some(SeedScope::Replay(seeds)))));
    f()
}

/// `RandomSupport.generateUniqueSeed`. Under `SUNRISE_STILL` (screenshots that
/// come out the same every run) the clock is left out, so the seeds repeat run
/// to run, in the order they are taken. Under `SUNRISE_TEST_SEEDS` the clock is
/// left out too and each thread steps a uniquifier of its own, as the parity
/// oracles' agent makes vanilla do (docs/parity-workflow.md, "Randoms that
/// repeat"): the client's draws then don't shift the server thread's.
static UNIQUIFIER: std::sync::atomic::AtomicI64 =
    std::sync::atomic::AtomicI64::new(UNIQUIFIER_START);

pub fn unique_seed() -> i64 {
    use std::sync::atomic::Ordering;
    let replay = SEEDS.with(|s| match &*s.borrow() {
        Some(SeedScope::Replay(replay)) => {
            let at = replay.next.fetch_add(1, Ordering::Relaxed);
            replay.seeds.get(at).copied()
        }
        _ => None,
    });
    if let Some(seed) = replay {
        return seed;
    }
    let seed = allocate_seed();
    SEEDS.with(|s| {
        if let Some(SeedScope::Record(seeds)) = &mut *s.borrow_mut() {
            seeds.push(seed);
        }
    });
    seed
}

fn allocate_seed() -> i64 {
    use std::sync::atomic::Ordering;
    if test_seeds() {
        return THREAD_UNIQUIFIER.with(|u| {
            u.set(u.get().wrapping_mul(UNIQUIFIER_STEP));
            u.get()
        });
    }
    let mut current = UNIQUIFIER.load(Ordering::Relaxed);
    let next = loop {
        let next = current.wrapping_mul(UNIQUIFIER_STEP);
        match UNIQUIFIER.compare_exchange(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(v) => current = v,
        }
    };
    if still() {
        return next;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64);
    next ^ nanos
}

/// `SUNRISE_STILL=1`, read once, as the clock's `still_requested` reads it.
fn still() -> bool {
    static STILL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STILL.get_or_init(|| std::env::var("SUNRISE_STILL").is_ok_and(|v| v == "1"))
}

/// `SUNRISE_TEST_SEEDS=1`, a dev switch for parity harnesses, read once.
pub fn test_seeds() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("SUNRISE_TEST_SEEDS").is_ok_and(|v| v == "1");
        if on {
            log::warn!(
                "SUNRISE_TEST_SEEDS=1: unseeded randoms repeat run to run (parity harnesses only)"
            );
        }
        on
    })
}

/// A harness's sync step: the calling thread's uniquifier from now on. Only
/// under `SUNRISE_TEST_SEEDS`, where the clock is left out.
pub fn set_thread_uniquifier(value: i64) -> Result<(), &'static str> {
    if !test_seeds() {
        return Err("setting the seed uniquifier needs SUNRISE_TEST_SEEDS=1");
    }
    THREAD_UNIQUIFIER.with(|u| u.set(value));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::random::RandomSource;

    /// One shared counter: seeds taken back to back never repeat, even when
    /// the clock hasn't moved between them.
    #[test]
    fn each_seed_and_each_random_is_new() {
        let seeds: std::collections::HashSet<i64> = (0..1000).map(|_| unique_seed()).collect();
        assert_eq!(seeds.len(), 1000);
        assert_ne!(create().next_long(), create().next_long());
    }

    #[test]
    fn replay_is_scoped_and_detects_missing_or_extra_seeds() {
        let (expected, tape) = record_seeds(|| [unique_seed(), unique_seed()]);
        replay_seeds(std::sync::Arc::clone(&tape), || {
            assert_eq!(unique_seed(), expected[0]);
            assert!(!tape.complete(), "one allocation is missing");
            assert_eq!(unique_seed(), expected[1]);
            assert!(tape.complete());
            unique_seed();
            assert!(!tape.complete(), "an extra allocation is detected");
        });
        let caught = std::panic::catch_unwind(|| {
            record_seeds(|| panic!("recording panics"));
        });
        assert!(caught.is_err());
        let (fresh, fresh_tape) = record_seeds(unique_seed);
        replay_seeds(fresh_tape, || assert_eq!(unique_seed(), fresh));
    }

    #[test]
    fn fresh_entity_random_takes_one_seed_and_replays() {
        let (drawn, tape) = record_seeds(|| fresh_entity_random().next_long());
        replay_seeds(std::sync::Arc::clone(&tape), || {
            assert_eq!(fresh_entity_random().next_long(), drawn);
        });
        assert!(tape.complete());
        assert_eq!(
            drawn,
            EntityRandom::own(LegacyRandom::new(tape.seeds[0])).next_long()
        );
    }
}
