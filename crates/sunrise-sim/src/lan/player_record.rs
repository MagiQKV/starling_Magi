use super::PlayerKey;
use mod_api::PlayerRecord;
use std::num::{NonZeroU32, NonZeroU64};

/// Names one player body: the serial of a respawn or dimension-change body of one record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BodyGuard(NonZeroU64);

impl BodyGuard {
    /// The first body of a session's guards.
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    pub const fn new(raw: u64) -> Option<Self> {
        match NonZeroU64::new(raw) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// The guard of the next body; `None` only after `u64::MAX` bodies.
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

/// The exact body of a player record: the record's key and that body's guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlayerBody {
    pub key: PlayerKey,
    pub guard: BodyGuard,
}

/// Packs a `PlayerKey` into a `PlayerRecord` token and back; the token is never built from a UUID.
#[derive(Clone, Copy, Debug)]
pub struct PlayerRecordMint;

impl PlayerRecordMint {
    pub const fn mint(key: PlayerKey) -> PlayerRecord {
        let raw = ((key.generation().get() as u64) << 32) | key.index() as u64;
        match PlayerRecord::new(raw) {
            Some(record) => record,
            None => unreachable!(),
        }
    }

    /// The key a token packs; `None` for a value `mint` never produced.
    pub fn key_of(record: PlayerRecord) -> Option<PlayerKey> {
        let raw = record.get();
        let generation = NonZeroU32::new((raw >> 32) as u32)?;
        Some(PlayerKey::from_parts(raw as u32, generation))
    }

    /// Whether `record` names the slot's current occupant: a removed record's token stays refused.
    pub fn is_current(record: PlayerRecord, current: PlayerKey) -> bool {
        Self::mint(current) == record
    }

    /// The generation a slot takes when reused; `None` retires a slot whose generation would wrap.
    pub const fn next_generation(generation: NonZeroU32) -> Option<NonZeroU32> {
        generation.checked_add(1)
    }
}

const _: () = assert!(size_of::<PlayerBody>() == 16);
