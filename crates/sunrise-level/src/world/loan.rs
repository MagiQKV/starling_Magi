//! A level field lent to one operation at a time, read only through named accessors.
use std::marker::PhantomData;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_core::random::LevelRandom;

pub trait LoanField {
    const NAME: &'static str;
}

pub struct RandomField;
impl LoanField for RandomField {
    const NAME: &'static str = "random";
}

/// Identifies the one `Lendable` a loan may settle back into.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LoanOwnerId(NonZeroU64);

impl LoanOwnerId {
    fn mint() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NonZeroU64::MIN.saturating_add(NEXT.fetch_add(1, Ordering::Relaxed)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LendRefusal {
    pub field: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettleReason {
    WrongOwner,
    AlreadyOccupied,
}

/// A refused settle: the destination is untouched and `loan` comes back as it was.
pub struct SettleRefusal<L> {
    pub reason: SettleReason,
    pub loan: L,
}

impl<L> std::fmt::Debug for SettleRefusal<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettleRefusal")
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// A value taken out of one `Lendable`, carrying that field's owner identity.
pub struct OwnedLoan<T, F> {
    owner: LoanOwnerId,
    value: T,
    field: PhantomData<fn() -> F>,
}

impl<T, F> OwnedLoan<T, F> {
    pub fn owner(&self) -> LoanOwnerId {
        self.owner
    }

    pub fn get_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

pub struct Lendable<T, F> {
    owner: LoanOwnerId,
    value: Option<T>,
    field: PhantomData<fn() -> F>,
}

impl<T, F: LoanField> Lendable<T, F> {
    pub fn new(value: T) -> Self {
        Self {
            owner: LoanOwnerId::mint(),
            value: Some(value),
            field: PhantomData,
        }
    }

    pub fn owner(&self) -> LoanOwnerId {
        self.owner
    }

    pub fn is_lent(&self) -> bool {
        self.value.is_none()
    }

    #[track_caller]
    pub fn get(&self) -> &T {
        match &self.value {
            Some(value) => value,
            None => lent_access(F::NAME),
        }
    }

    #[track_caller]
    pub fn get_mut(&mut self) -> &mut T {
        match &mut self.value {
            Some(value) => value,
            None => lent_access(F::NAME),
        }
    }

    pub fn lend(&mut self) -> Result<OwnedLoan<T, F>, LendRefusal> {
        match self.value.take() {
            Some(value) => Ok(OwnedLoan {
                owner: self.owner,
                value,
                field: PhantomData,
            }),
            None => Err(LendRefusal { field: F::NAME }),
        }
    }

    /// Checks owner and vacancy before writing, so a refusal changes nothing and returns the loan.
    pub fn settle(&mut self, loan: OwnedLoan<T, F>) -> Result<(), SettleRefusal<OwnedLoan<T, F>>> {
        let reason = if loan.owner != self.owner {
            SettleReason::WrongOwner
        } else if self.value.is_some() {
            SettleReason::AlreadyOccupied
        } else {
            self.value = Some(loan.value);
            return Ok(());
        };
        Err(SettleRefusal { reason, loan })
    }
}

#[cold]
#[inline(never)]
#[track_caller]
fn lent_access(name: &'static str) -> ! {
    panic!("level field `{name}` is lent to a loan and cannot be accessed")
}

type RandomOwner = Lendable<LevelRandom, RandomField>;

/// The level's random while one operation holds it; every nested draw reborrows `random`.
pub struct RandomLoan {
    owner: LoanOwnerId,
    pub random: LevelRandom,
}

impl RandomLoan {
    pub fn lend_from(field: &mut RandomOwner) -> Result<Self, LendRefusal> {
        let loan = field.lend()?;
        Ok(Self {
            owner: loan.owner,
            random: loan.value,
        })
    }

    /// Refuses on another field's loan or an occupied field, giving the loan back with its stream state.
    pub fn settle_into(self, field: &mut RandomOwner) -> Result<(), SettleRefusal<Self>> {
        let loan = OwnedLoan {
            owner: self.owner,
            value: self.random,
            field: PhantomData,
        };
        field.settle(loan).map_err(|refusal| SettleRefusal {
            reason: refusal.reason,
            loan: Self {
                owner: refusal.loan.owner,
                random: refusal.loan.value,
            },
        })
    }

    #[cfg(test)]
    pub(crate) fn forged(owner: LoanOwnerId, random: LevelRandom) -> Self {
        Self { owner, random }
    }
}

/// A hit evaluated without the level's random, as a preview does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOnlyLevel;

impl std::fmt::Display for ReadOnlyLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the level is read-only and has no random to draw from")
    }
}
impl std::error::Error for ReadOnlyLevel {}

/// A caller that gets `Err` does not run its draw.
pub trait DamageLevelRandom {
    fn random(&mut self) -> Result<&mut LevelRandom, ReadOnlyLevel>;
}
