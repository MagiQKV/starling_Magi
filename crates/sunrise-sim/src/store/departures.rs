use mod_api::{EntityId, EntityTypeKey};

/// One live entity as a level announces it (I-SET.5: the id is the incarnation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LiveRecord {
    pub id: EntityId,
    pub kind: EntityTypeKey,
    pub persistent: bool,
}

/// One departure: a record that left the level, released only at root commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DepartureEvent {
    Removed(LiveRecord),
    Transferred(LiveRecord),
}

impl DepartureEvent {
    pub const fn record(self) -> LiveRecord {
        match self {
            Self::Removed(record) | Self::Transferred(record) => record,
        }
    }
}

/// Departures staged inside open scopes; a nested commit keeps them and an abort truncates to the mark.
#[derive(Clone, Debug, Default)]
pub struct Departures {
    staged: Vec<DepartureEvent>,
    released: Vec<DepartureEvent>,
}

/// A position in the staged buffer, taken when a scope opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DepartureMark(usize);

impl Departures {
    pub fn mark(&self) -> DepartureMark {
        DepartureMark(self.staged.len())
    }

    pub fn stage(&mut self, event: DepartureEvent) {
        self.staged.push(event);
    }

    /// Drops everything staged since `mark`.
    pub fn abort_to(&mut self, mark: DepartureMark) {
        self.staged.truncate(mark.0);
    }

    /// Root commit: moves every staged departure, in order, to the released queue.
    pub fn release_at_root_commit(&mut self) {
        self.released.append(&mut self.staged);
    }

    pub fn staged(&self) -> &[DepartureEvent] {
        &self.staged
    }

    pub fn released(&self) -> &[DepartureEvent] {
        &self.released
    }

    pub fn is_empty(&self) -> bool {
        self.staged.is_empty() && self.released.is_empty()
    }

    /// Takes the released departures a drain point delivers.
    pub fn drain_released(&mut self) -> std::vec::Drain<'_, DepartureEvent> {
        self.released.drain(..)
    }
}
