//! Typed random-stream owners: one type per vanilla owner, so a function that names one refuses the others.
use super::{InvalidBound, LegacyPositionalRandom, LegacyRandom, PositionalRandom, RandomSource};
use crate::position::BlockPos;

macro_rules! owner_random {
    ($(#[$doc:meta])* $name:ident, $positional:ident, $make:ident, $level_owned:expr) => {
        $(#[$doc])*
        #[repr(transparent)]
        #[derive(Clone, Debug)]
        pub struct $name(LegacyRandom);

        impl $name {
            /// The one way to make this owner's random, so every wrapping site can be found.
            #[inline]
            pub const fn $make(random: LegacyRandom) -> Self {
                #[cfg(feature = "rng-count")]
                let random = random.with_level_owned($level_owned);
                Self(random)
            }

            /// The 48-bit generator state (differential tests compare it).
            #[inline]
            pub fn state(&self) -> u64 { self.0.state() }

            /// The cached second `nextGaussian` value, if one is pending.
            #[inline]
            pub fn cached_gaussian(&self) -> Option<f64> { self.0.cached_gaussian() }
        }


        impl RandomSource for $name {
            type Positional = $positional;
            #[inline]
            fn set_seed(&mut self, seed: i64) { self.0.set_seed(seed) }
            #[inline]
            fn next_int(&mut self) -> i32 { self.0.next_int() }
            #[inline]
            fn next_int_bound(&mut self, bound: i32) -> Result<i32, InvalidBound> { self.0.next_int_bound(bound) }
            #[inline]
            fn next_long(&mut self) -> i64 { self.0.next_long() }
            #[inline]
            fn next_boolean(&mut self) -> bool { self.0.next_boolean() }
            #[inline]
            fn next_float(&mut self) -> f32 { self.0.next_float() }
            #[inline]
            fn next_double(&mut self) -> f64 { self.0.next_double() }
            #[inline]
            fn next_gaussian(&mut self) -> f64 { self.0.next_gaussian() }
            /// A fork is typed as this owner's but is not it.
            #[inline]
            fn fork_positional(&mut self) -> $positional { $positional(self.0.fork_positional()) }
            /// A fork is typed as this owner's but is not it.
            #[inline]
            fn fork(&mut self) -> Self { Self(self.0.fork()) }
        }

        /// `fork_positional`'s factory: its randoms are typed as the owner's without being it.
        #[repr(transparent)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct $positional(LegacyPositionalRandom);

        impl PositionalRandom for $positional {
            type Source = $name;
            #[inline]
            fn at(&self, position: BlockPos) -> $name { $name(self.0.at(position)) }
            #[inline]
            fn from_seed(&self, seed: i64) -> $name { $name(self.0.from_seed(seed)) }
            #[inline]
            fn from_hash_of(&self, name: &str) -> $name { $name(self.0.from_hash_of(name)) }
            #[inline]
            fn from_hash_of_utf16(&self, name: &[u16]) -> $name { $name(self.0.from_hash_of_utf16(name)) }
        }
    };
}

owner_random!(
    /// An entity's own random, vanilla's `Entity.random`.
    EntityRandom,
    EntityPositional,
    own,
    false
);
owner_random!(
    /// The level's random, vanilla's `Level.random`.
    LevelRandom,
    LevelPositional,
    for_level,
    true
);
owner_random!(
    /// `WanderingTraderSpawner.random`, the spawner's own stream.
    SpawnerRandom,
    SpawnerPositional,
    for_spawner,
    false
);
owner_random!(
    /// `FishingHook.syncronizedRandom`, reseeded every tick; never an `EntityRandom`.
    HookSyncRandom,
    HookSyncPositional,
    for_hook,
    false
);
owner_random!(
    /// `RandomSource.create(lootTableSeed)`, a loot roll's own seeded stream.
    SeededLootRandom,
    SeededLootPositional,
    for_loot,
    false
);
owner_random!(
    /// The client listener's random for cosmetic draws, never gameplay.
    ClientRandom,
    ClientPositional,
    for_client,
    false
);

#[cfg(test)]
mod tests {
    use super::*;

    /// A wrapper draws exactly what the random it wraps would.
    #[test]
    fn owners_draw_as_the_wrapped_random() {
        fn draws(r: &mut impl RandomSource) -> [f64; 5] {
            let int = f64::from(r.next_int_bound(7).unwrap());
            [
                int,
                r.next_long() as f64,
                r.next_float().into(),
                r.next_double(),
                r.next_gaussian(),
            ]
        }
        let expected = draws(&mut LegacyRandom::new(42));
        assert_eq!(
            draws(&mut EntityRandom::own(LegacyRandom::new(42))),
            expected
        );
        assert_eq!(
            draws(&mut LevelRandom::for_level(LegacyRandom::new(42))),
            expected
        );
        assert_eq!(
            draws(&mut SpawnerRandom::for_spawner(LegacyRandom::new(42))),
            expected
        );
        assert_eq!(
            draws(&mut HookSyncRandom::for_hook(LegacyRandom::new(42))),
            expected
        );
        assert_eq!(
            draws(&mut SeededLootRandom::for_loot(LegacyRandom::new(42))),
            expected
        );
        assert_eq!(
            draws(&mut ClientRandom::for_client(LegacyRandom::new(42))),
            expected
        );
        let fork = LevelRandom::for_level(LegacyRandom::new(42)).fork();
        assert_eq!(fork.state(), LegacyRandom::new(42).fork().state());
    }
}
