//! A level lifetime's owed leave notices over the W1 ledger (I-SET.6), with the drain's in-flight rows and counts.
use std::collections::VecDeque;
pub use sunrise_sim::store::departures::{DepartureEvent, DepartureMark, Departures, LiveRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeProgress {
    Pending,
    Attempted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DepartureCounts {
    pub notified: u64,
    pub faulted: u64,
}

/// Owed leave notices of one level lifetime, in removal order; lives in the level's persist box and retires with it.
#[derive(Clone, Debug, Default)]
pub struct PendingDepartures {
    pub ledger: Departures,
    inflight: VecDeque<(DepartureEvent, NoticeProgress)>,
    draining: bool,
    pub counts: DepartureCounts,
}

impl PendingDepartures {
    /// Moves rows released at root commit behind the in-flight ones; every reader below sees them after this.
    pub fn collect_released(&mut self) {
        self.inflight.extend(
            self.ledger
                .drain_released()
                .map(|event| (event, NoticeProgress::Pending)),
        );
    }

    /// Nothing staged, released or in flight.
    pub fn owes_nothing(&mut self) -> bool {
        self.collect_released();
        self.inflight.is_empty() && self.ledger.staged().is_empty()
    }

    /// Released and in-flight rows still owed a notice.
    pub fn owed(&mut self) -> usize {
        self.collect_released();
        self.inflight.len()
    }

    pub fn is_draining(&self) -> bool {
        self.draining
    }

    /// Starts a drain: released rows join the in-flight queue behind any row an earlier drain left.
    pub fn begin_drain(&mut self) {
        self.draining = true;
        self.collect_released();
    }

    /// Marks the front row attempted and returns it; a row already attempted was cut by an unwind and is counted faulted.
    pub fn attempt_front(&mut self) -> Option<DepartureEvent> {
        while let Some((_, NoticeProgress::Attempted)) = self.inflight.front() {
            self.inflight.pop_front();
            self.counts.faulted += 1;
        }
        let (event, progress) = self.inflight.front_mut()?;
        *progress = NoticeProgress::Attempted;
        Some(*event)
    }

    /// Settles the attempted front row: told, or faulted inside its hook.
    pub fn settle_front(&mut self, told: bool) {
        if let Some((_, NoticeProgress::Attempted)) = self.inflight.front() {
            self.inflight.pop_front();
            if told {
                self.counts.notified += 1;
            } else {
                self.counts.faulted += 1;
            }
        }
    }

    pub fn end_drain(&mut self) {
        self.draining = false;
    }
}
