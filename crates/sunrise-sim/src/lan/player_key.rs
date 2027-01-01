//! The name of one player record: a slot index and the generation of its occupant.
use std::num::NonZeroU32;

/// Names a player record in a [`PlayerStore`](super::PlayerStore); a removed record's key stays refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerKey {
    index: u32,
    generation: NonZeroU32,
}

impl PlayerKey {
    /// The console's record: the slab never allocates index `u32::MAX`.
    pub const CONSOLE: Self = Self {
        index: u32::MAX,
        generation: NonZeroU32::MIN,
    };

    pub const fn index(self) -> u32 {
        self.index
    }

    pub const fn generation(self) -> NonZeroU32 {
        self.generation
    }

    /// Only the store that owns the slots mints keys.
    #[doc(hidden)]
    pub const fn from_parts(index: u32, generation: NonZeroU32) -> Self {
        Self { index, generation }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn key(index: u32, generation: u32) -> PlayerKey {
        PlayerKey::from_parts(index, NonZeroU32::new(generation).unwrap())
    }

    #[test]
    fn a_key_reports_its_parts() {
        let key = key(7, 3);
        assert_eq!((key.index(), key.generation().get()), (7, 3));
    }

    #[test]
    fn keys_are_equal_only_when_index_and_generation_match() {
        let keys: HashSet<PlayerKey> = [key(1, 1), key(1, 2), key(2, 1), key(1, 1)].into();
        assert_eq!(keys.len(), 3);
        assert_eq!(key(4, 9), key(4, 9));
        assert_ne!(key(4, 9), key(4, 10));
    }

    #[test]
    fn an_optional_key_is_eight_bytes() {
        assert_eq!(std::mem::size_of::<Option<PlayerKey>>(), 8);
    }
}
