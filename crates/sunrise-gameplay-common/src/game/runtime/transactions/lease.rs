//! Leases on exact level lifetimes held by gameplay-common data (I-SET.1).
use super::level_key::LevelKey;

/// A move-only handle on one level lifetime, held by gameplay-common data; released exactly once through its host.
#[derive(Debug, PartialEq, Eq, Hash)]
#[must_use = "a lease is released through `LeaseHost::release`"]
pub struct LevelLeaseToken {
    key: LevelKey,
    slot: u32,
    generation: u32,
}

/// Proof that the caller is a lease host; only `LeaseHost` implementors construct it.
pub struct LeaseMint(());

impl LeaseMint {
    #[doc(hidden)]
    pub fn for_host<H: LeaseHost + ?Sized>(_: &H) -> Self {
        Self(())
    }
}

impl LevelLeaseToken {
    pub fn mint(_: &LeaseMint, key: LevelKey, slot: u32, generation: u32) -> Self {
        Self {
            key,
            slot,
            generation,
        }
    }

    pub fn key(&self) -> LevelKey {
        self.key
    }

    pub fn slot(&self) -> (u32, u32) {
        (self.slot, self.generation)
    }

    /// Consumes the token without running its leak path; only a host's `release` calls it.
    pub fn retire(self, _: &LeaseMint) -> (LevelKey, u32, u32) {
        let this = std::mem::ManuallyDrop::new(self);
        (this.key, this.slot, this.generation)
    }
}

impl Drop for LevelLeaseToken {
    fn drop(&mut self) {
        lease_leaks::note(self.slot, self.generation)
    }
}

pub trait LeaseHost {
    /// `None`: the lifetime is not live (an expected skip, never a fault).
    fn lease(&mut self, key: LevelKey) -> Option<LevelLeaseToken>;
    /// A second token on the same pin; infallible while `of` is valid.
    fn lease_again(&mut self, of: &LevelLeaseToken) -> Result<LevelLeaseToken, LeaseFault>;
    fn release(&mut self, token: LevelLeaseToken) -> Result<LevelKey, LeaseFault>;
    /// Checked token-to-exact-key resolution.
    fn resolve(&self, token: &LevelLeaseToken) -> Result<LevelKey, LeaseFault>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseFault {
    UnknownSlot,
    StaleGeneration,
    KeyMismatch,
    LifetimeEnded,
}

/// Tokens dropped without `release`, by `(slot, generation)`; a host reconciles them at turn rest and stop.
pub mod lease_leaks {
    use std::cell::RefCell;

    thread_local! {
        static LEAKS: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn note(slot: u32, generation: u32) {
        LEAKS.with(|leaks| leaks.borrow_mut().push((slot, generation)));
    }

    /// Reserves room for `additional` leaks so the leak path never allocates; called at host creation.
    pub fn reserve(additional: usize) {
        LEAKS.with(|leaks| leaks.borrow_mut().reserve(additional));
    }

    /// Hands every recorded leak to `out` in drop order and forgets it.
    pub fn drain(mut out: impl FnMut(u32, u32)) {
        let taken = LEAKS.with(|leaks| std::mem::take(&mut *leaks.borrow_mut()));
        for &(slot, generation) in &taken {
            out(slot, generation);
        }
        LEAKS.with(|leaks| {
            let mut leaks = leaks.borrow_mut();
            if leaks.is_empty() {
                let mut taken = taken;
                taken.clear();
                *leaks = taken;
            }
        });
    }
}
