use crate::wire::{Reader, Wire, WireError, WireSchema, Writer};
use std::{
    fmt,
    num::{NonZeroU32, NonZeroU64},
};

/// A zero where a nonzero identity token is required.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
// exhaustive: a unit error with no fields; nothing can be added to it.
pub struct ZeroId;

impl fmt::Display for ZeroId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an identity token is never zero")
    }
}

impl std::error::Error for ZeroId {}

macro_rules! nonzero_token {
    ($name:ident, $nz:ty, $raw:ty, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name($nz);

        impl $name {
            /// The token for a raw value; `None` for zero.
            pub const fn new(raw: $raw) -> Option<Self> {
                match <$nz>::new(raw) {
                    Some(nz) => Some(Self(nz)),
                    None => None,
                }
            }

            /// The raw value, never zero.
            pub const fn get(self) -> $raw {
                self.0.get()
            }
        }

        impl From<$nz> for $name {
            fn from(nz: $nz) -> Self {
                Self(nz)
            }
        }

        impl From<$name> for $nz {
            fn from(token: $name) -> Self {
                token.0
            }
        }

        impl From<$name> for $raw {
            fn from(token: $name) -> Self {
                token.0.get()
            }
        }

        impl TryFrom<$raw> for $name {
            type Error = ZeroId;

            fn try_from(raw: $raw) -> Result<Self, ZeroId> {
                Self::new(raw).ok_or(ZeroId)
            }
        }

        impl Wire for $name {
            const MIN: usize = std::mem::size_of::<$raw>();
            fn describe(_: &mut WireSchema) -> u64 {
                WireSchema::leaf(concat!(
                    stringify!($name),
                    ":",
                    stringify!($raw),
                    "-le-nonzero:v1"
                ))
            }
            fn put(&self, out: &mut Writer) {
                out.put(&self.get());
            }
            fn take(input: &mut Reader<'_>) -> Result<Self, WireError> {
                Self::new(input.take::<$raw>()?).ok_or(WireError::Invalid(stringify!($name)))
            }
        }
    };
}

nonzero_token!(
    EntityId,
    NonZeroU32,
    u32,
    "An entity's game-wide wire id (Java `int`), never reused while the world is open."
);
nonzero_token!(
    Incarnation,
    NonZeroU64,
    u64,
    "The generation of whatever holds a wire id: one body, one replica, or `ENTITY` for a non-player."
);
nonzero_token!(
    PlayerRecord,
    NonZeroU64,
    u64,
    "An opaque player-record incarnation token, minted only from a server `PlayerKey`."
);
nonzero_token!(
    ReplicaSerial,
    NonZeroU64,
    u64,
    "A client-session-wide monotonic replica serial, never reused across registries."
);

impl EntityId {
    /// The id for a Java `int` read off the wire, keeping all 32 bits; `None` only for zero.
    pub const fn from_wire(wire: i32) -> Option<Self> {
        Self::new(wire as u32)
    }

    /// The id as the Java `int` the wire carries.
    pub const fn wire(self) -> i32 {
        self.get() as i32
    }
}

impl Incarnation {
    /// The incarnation of a non-player entity: its id is already unique.
    pub const ENTITY: Self = Self(NonZeroU64::MIN);
}

impl ReplicaSerial {
    /// The first serial of a client session.
    pub const FIRST: Self = Self(NonZeroU64::MIN);

    /// The serial after this one; `None` only after `u64::MAX` draws.
    pub const fn next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(next) => Some(Self(next)),
            None => None,
        }
    }
}

const _: () = {
    assert!(size_of::<Option<EntityId>>() == 4);
    assert!(size_of::<Option<Incarnation>>() == 8);
    assert!(size_of::<Option<PlayerRecord>>() == 8);
    assert!(size_of::<Option<ReplicaSerial>>() == 8);
};
