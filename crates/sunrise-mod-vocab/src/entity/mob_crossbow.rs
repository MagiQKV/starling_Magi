//! A mob loading and firing the crossbow in its hand for a mod: why
//! [`MobRef::load_crossbow`](crate::MobRef::load_crossbow) or
//! [`MobRef::shoot_crossbow`](crate::MobRef::shoot_crossbow) changed nothing.

/// Why a mob's crossbow was not loaded or fired. Every refusal changes nothing
/// and takes no ammunition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[derive(sunrise_mod_api_macros::Wire)]
pub enum MobCrossbowError {
    /// Asked on a client, with no game backend, with an ammunition stack the
    /// game cannot hold, or with no entity ids left for a shot.
    Unavailable,
    /// The handle names no live mob of the server level: gone, removed, dying
    /// or the Ender Dragon.
    Stale,
    /// A transaction is open (the level tick's own around each listener
    /// too), a suspended one is parked, a root commit is still telling its
    /// listeners, the mob's crossbow is mid-volley, or the mob is held out of
    /// the level for its own tick.
    Busy,
    /// The hand holds no `minecraft:crossbow`.
    NotCrossbow,
    /// Loading: the ammunition is empty, a stack the game cannot hold, or
    /// neither in `#minecraft:arrows` nor a firework rocket.
    InvalidAmmo,
    /// Loading: the crossbow already holds projectiles.
    AlreadyLoaded,
    /// Loading: the crossbow's enchantments draw nothing from this stack.
    NothingDrawn,
    /// Firing: the crossbow holds no projectiles.
    NotLoaded,
    /// Firing: the aim is zero, too long to normalise or not finite, the power
    /// is not in `0..=10`, or the inaccuracy is not in `0..=100`.
    InvalidShot,
}

impl std::fmt::Display for MobCrossbowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "no server game can take this call",
            Self::Stale => "the handle names no live mob of this server level",
            Self::Busy => "the mob cannot be changed just now",
            Self::NotCrossbow => "the hand holds no crossbow",
            Self::InvalidAmmo => "the stack is not crossbow ammunition",
            Self::AlreadyLoaded => "the crossbow is already loaded",
            Self::NothingDrawn => "nothing could be drawn from the ammunition",
            Self::NotLoaded => "the crossbow is not loaded",
            Self::InvalidShot => "the aim, power or inaccuracy is not usable",
        })
    }
}

impl std::error::Error for MobCrossbowError {}

impl From<crate::StackWriteError> for MobCrossbowError {
    fn from(error: crate::StackWriteError) -> Self {
        match error {
            crate::StackWriteError::Unavailable => Self::Unavailable,
            _ => Self::InvalidAmmo,
        }
    }
}

impl crate::NoBackend for MobCrossbowError {
    fn no_backend() -> Self {
        Self::Unavailable
    }
}
