use std::{fmt::Debug, hash::Hash};

/// A storage address: one slot of one store at one generation; it never crosses a callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityKey {
    slot: u32,
    r#gen: u32,
}

impl EntityKey {
    /// Only the store that owns the slots mints keys.
    #[doc(hidden)]
    pub const fn from_parts(slot: u32, r#gen: u32) -> Self {
        Self { slot, r#gen }
    }

    /// The slot index.
    pub const fn slot(self) -> u32 {
        self.slot
    }

    /// The slot's generation at the time the key was minted.
    pub const fn r#gen(self) -> u32 {
        self.r#gen
    }
}

/// What a store places in sections, the tick list and the riding graph.
pub trait Occupant: Copy + Eq + Hash + Debug + 'static {}

impl Occupant for EntityKey {}
