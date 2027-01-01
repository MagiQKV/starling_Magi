//! A save directory's close: every write is admitted while it is open, and `retire` waits for them.
use super::*;
use std::sync::{MutexGuard, PoisonError};

/// What a write to a retired save directory returns; `error.downcast_ref::<SaveClosed>()` finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveClosed;

impl std::fmt::Display for SaveClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the world is closed")
    }
}

impl std::error::Error for SaveClosed {}

/// What `retire` could not finish, the same for every caller of it.
#[derive(Debug, Clone)]
pub struct RetireFailed(Arc<[String]>);

impl RetireFailed {
    pub fn failures(&self) -> &[String] {
        &self.0
    }
}

impl std::fmt::Display for RetireFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("; "))
    }
}

impl std::error::Error for RetireFailed {}

/// Where a save directory is in its close, read without waiting.
#[derive(Debug, Clone)]
pub enum Retirement {
    Open,
    Retiring,
    Retired(std::result::Result<(), RetireFailed>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Open,
    Retiring,
    Retired,
}

struct Admission {
    state: State,
    active_writes: usize,
    outcome: Option<std::result::Result<(), RetireFailed>>,
}

pub(super) struct Lifecycle {
    admission: Mutex<Admission>,
    changed: Condvar,
    refusal_logged: std::sync::atomic::AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    injected: Mutex<Option<std::io::Error>>,
    #[cfg(test)]
    writers_started: std::sync::atomic::AtomicUsize,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            admission: Mutex::new(Admission {
                state: State::Open,
                active_writes: 0,
                outcome: None,
            }),
            changed: Condvar::new(),
            refusal_logged: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            injected: Default::default(),
            #[cfg(test)]
            writers_started: Default::default(),
        }
    }
}

impl Lifecycle {
    fn lock(&self) -> MutexGuard<'_, Admission> {
        self.admission
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, admission: MutexGuard<'a, Admission>) -> MutexGuard<'a, Admission> {
        self.changed
            .wait(admission)
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn retirement(&self) -> Retirement {
        let admission = self.lock();
        match admission.state {
            State::Open => Retirement::Open,
            State::Retiring => Retirement::Retiring,
            State::Retired => Retirement::Retired(admission.outcome.clone().unwrap_or(Ok(()))),
        }
    }

    #[cfg(test)]
    pub(super) fn note_writer_started(&self) {
        self.writers_started.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn writers_started(&self) -> usize {
        self.writers_started.load(Ordering::Relaxed)
    }
}

/// Proof that the save directory was open when a write began; `retire` waits for it to drop.
pub(super) struct WriteTicket<'a>(&'a Lifecycle);

impl Drop for WriteTicket<'_> {
    fn drop(&mut self) {
        let mut admission = self.0.lock();
        admission.active_writes -= 1;
        self.0.changed.notify_all();
    }
}

/// Settles a retire that unwinds, so its waiters are released.
struct Retiring<'a>(&'a Lifecycle, bool);

impl Drop for Retiring<'_> {
    fn drop(&mut self) {
        if self.1 {
            return;
        }
        let mut admission = self.0.lock();
        admission.state = State::Retired;
        admission.outcome = Some(Err(RetireFailed(Arc::from(vec![
            "retiring the save directory panicked".to_owned(),
        ]))));
        self.0.changed.notify_all();
    }
}

impl Lifecycle {
    /// Admit a write to the directory at `root`; `SaveClosed` once retiring. Hold the ticket for the whole write.
    pub(super) fn admit(&self, root: &Path) -> std::result::Result<WriteTicket<'_>, SaveClosed> {
        let mut admission = self.lock();
        if admission.state != State::Open {
            drop(admission);
            if !self.refusal_logged.swap(true, Ordering::Relaxed) {
                log::warn!(
                    "{}: the world is closed; a save write was refused",
                    root.display()
                );
            }
            return Err(SaveClosed);
        }
        admission.active_writes += 1;
        Ok(WriteTicket(self))
    }

    /// Stops admitting, waits for admitted writes, then runs `io` once; every caller gets the same outcome.
    pub(super) fn retire(
        &self,
        io: impl FnOnce() -> Vec<String>,
    ) -> std::result::Result<(), RetireFailed> {
        let mut admission = self.lock();
        loop {
            match admission.state {
                State::Retired => return admission.outcome.clone().unwrap_or(Ok(())),
                State::Retiring => admission = self.wait(admission),
                State::Open => break,
            }
        }
        admission.state = State::Retiring;
        let mut guard = Retiring(self, false);
        while admission.active_writes > 0 {
            admission = self.wait(admission);
        }
        drop(admission);
        let failures = io();
        let outcome = if failures.is_empty() {
            Ok(())
        } else {
            Err(RetireFailed(failures.into()))
        };
        let mut admission = self.lock();
        admission.state = State::Retired;
        admission.outcome = Some(outcome.clone());
        self.changed.notify_all();
        guard.1 = true;
        outcome
    }
}

impl SaveDir {
    /// Admit a write; `SaveClosed` once retiring. Hold the ticket for the whole write.
    pub(super) fn admit(&self) -> std::result::Result<WriteTicket<'_>, SaveClosed> {
        self.lifecycle.admit(&self.root)
    }

    /// Finish admitted writes, join the writer, close cached regions; later writes get `SaveClosed`.
    pub fn retire(&self) -> std::result::Result<(), RetireFailed> {
        self.lifecycle.retire(|| self.retire_io())
    }

    /// Whether `retire` has run and what it reported; an unwound retire reads `Retired(Err)`.
    pub fn retirement(&self) -> Retirement {
        self.lifecycle.retirement()
    }

    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_retire_error_for_test(&self, error: std::io::Error) {
        let mut injected = self
            .lifecycle
            .injected
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        injected.get_or_insert(error);
    }

    /// Drain and join the writer, then close every cached region file. Every failure is logged.
    fn retire_io(&self) -> Vec<String> {
        let mut failures = Vec::new();
        self.outstanding.begin_drain();
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(writer) = writer
            && !writer.finish()
        {
            failures.push("the region writer panicked".to_owned());
        }
        if let Err(error) = self.outstanding.write_result(true) {
            failures.push(error.to_string());
        }
        failures.extend(self.outstanding.take_record_failures());
        #[cfg(any(test, feature = "test-support"))]
        {
            let injected = self
                .lifecycle
                .injected
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            failures.extend(injected.map(|error| error.to_string()));
        }
        for (folder, cache) in [
            (Folder::Region, &self.regions),
            (Folder::Entities, &self.entity_regions),
            (Folder::Poi, &self.poi_regions),
        ] {
            let closed = match cache.lock() {
                Ok(mut cache) => cache.retire(),
                Err(_) => vec![((0, 0), std::io::Error::other("region cache poisoned"))],
            };
            failures.extend(closed.into_iter().map(|((rx, rz), error)| {
                format!("closing {} region [{rx}, {rz}]: {error}", folder.name())
            }));
        }
        for failure in &failures {
            log::error!("{}: {failure}", self.root.display());
        }
        failures
    }
}
