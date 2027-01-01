//! Pinned owning loan scope: one restore transition for a value lent out of an exact level (I-LVL.5).
use super::level_life::{LevelPin, SlotFault};
use super::levels::level_parts::{LevelAt, LevelPartsMut, PartsMiss};
use super::levels::{LevelId, NotEntered};
use crate::game::ServerGame;
use crate::game::server_side::ServerTurn;
use sunrise_level::world::loan::{LoanField, RandomField, RandomLoan, SettleReason};

pub(in crate::game) trait LevelLoanParts: Sized + 'static {
    const FIELD: &'static str;
    fn lend(parts: &mut LevelPartsMut<'_>) -> Result<Self, LoanError>;
    /// Gives the value back on refusal so it is never dropped into the wrong place.
    fn restore(self, parts: &mut LevelPartsMut<'_>) -> Result<(), (LoanError, Self)>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum LoanError {
    Absent,
    Occupied,
    WrongOwner,
}

impl From<SettleReason> for LoanError {
    fn from(reason: SettleReason) -> Self {
        match reason {
            SettleReason::WrongOwner => Self::WrongOwner,
            SettleReason::AlreadyOccupied => Self::Occupied,
        }
    }
}

/// `Level.random` lent whole: the stream itself moves out, with no placeholder left behind.
impl LevelLoanParts for RandomLoan {
    const FIELD: &'static str = RandomField::NAME;

    fn lend(parts: &mut LevelPartsMut<'_>) -> Result<Self, LoanError> {
        RandomLoan::lend_from(&mut parts.common.world.random).map_err(|_| LoanError::Absent)
    }

    fn restore(self, parts: &mut LevelPartsMut<'_>) -> Result<(), (LoanError, Self)> {
        self.settle_into(&mut parts.common.world.random)
            .map_err(|refusal| (refusal.reason.into(), refusal.loan))
    }
}

#[derive(Clone, Debug)]
pub(in crate::game) enum LoanFault {
    Refused(LoanError),
    OwnerUnreachable(PartsMiss),
    NotLent,
    NotParked,
}

/// Why a loan scope did not open; nothing was taken.
#[derive(Clone, Debug)]
pub(in crate::game) enum LoanOpenError {
    Entry(NotEntered),
    Owner(PartsMiss),
    Lend(LoanError),
}

enum LoanState<L> {
    Lent(L),
    Parked,
    Done,
    Faulted,
}

pub(in crate::game) struct LevelLoanScope<'s, 'g, L: LevelLoanParts> {
    game: &'s mut ServerGame<'g>,
    lp: &'s mut ServerTurn,
    pin: LevelPin,
    state: LoanState<L>,
    fault: Option<LoanFault>,
}

impl<'s, 'g, L: LevelLoanParts> LevelLoanScope<'s, 'g, L> {
    /// Pins `id` and lends from its exact parts; nothing is taken before the scope exists.
    pub(in crate::game) fn open(
        game: &'s mut ServerGame<'g>,
        lp: &'s mut ServerTurn,
        id: LevelId,
    ) -> Result<Self, LoanOpenError> {
        let pin = game
            .server
            .levels
            .0
            .pin(lp, id)
            .map_err(LoanOpenError::Entry)?;
        let loan = match game
            .server
            .levels
            .0
            .physical_parts_mut(lp, LevelAt::Pinned(&pin))
        {
            Ok(mut parts) => L::lend(&mut parts).map_err(LoanOpenError::Lend)?,
            Err(miss) => return Err(LoanOpenError::Owner(miss)),
        };
        Ok(Self {
            game,
            lp,
            pin,
            state: LoanState::Lent(loan),
            fault: None,
        })
    }

    /// The only restore: it moves the loan out of `Lent` first, so no path can restore the same value twice.
    fn settle(&mut self, next: LoanState<L>) -> Result<(), LoanFault> {
        let LoanState::Lent(loan) = std::mem::replace(&mut self.state, next) else {
            return Ok(());
        };
        let outcome = match self
            .game
            .server
            .levels
            .0
            .physical_parts_mut(self.lp, LevelAt::Pinned(&self.pin))
        {
            Ok(mut parts) => loan
                .restore(&mut parts)
                .map_err(|(e, l)| (LoanFault::Refused(e), l)),
            Err(miss) => Err((LoanFault::OwnerUnreachable(miss), loan)),
        };
        let Err((fault, kept)) = outcome else {
            return Ok(());
        };
        self.state = LoanState::Faulted;
        let key = self.pin.key();
        let error = format!("{fault:?}");
        self.game.server.levels.0.mark_faulted(
            key,
            SlotFault::LoanRestore {
                field: L::FIELD,
                error,
            },
        );
        self.game
            .server
            .orphaned
            .keep_loan(key, L::FIELD, Box::new(kept));
        self.fault.get_or_insert_with(|| fault.clone());
        Err(fault)
    }

    pub(in crate::game) fn run<R>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn, &mut L) -> R,
    ) -> Result<R, LoanFault> {
        let LoanState::Lent(loan) = &mut self.state else {
            return Err(LoanFault::NotLent);
        };
        Ok(f(&mut *self.game, &mut *self.lp, loan))
    }

    pub(in crate::game) fn park(&mut self) -> Result<(), LoanFault> {
        if !matches!(self.state, LoanState::Lent(_)) {
            return Err(LoanFault::NotLent);
        }
        self.settle(LoanState::Parked)
    }

    pub(in crate::game) fn run_parked<R>(
        &mut self,
        f: impl FnOnce(&mut ServerGame<'g>, &mut ServerTurn) -> R,
    ) -> Result<R, LoanFault> {
        if !matches!(self.state, LoanState::Parked) {
            return Err(LoanFault::NotParked);
        }
        Ok(f(&mut *self.game, &mut *self.lp))
    }

    pub(in crate::game) fn resume(&mut self) -> Result<(), LoanFault> {
        if !matches!(self.state, LoanState::Parked) {
            return Err(LoanFault::NotParked);
        }
        let lent = match self
            .game
            .server
            .levels
            .0
            .physical_parts_mut(self.lp, LevelAt::Pinned(&self.pin))
        {
            Ok(mut parts) => L::lend(&mut parts).map_err(LoanFault::Refused),
            Err(miss) => Err(LoanFault::OwnerUnreachable(miss)),
        };
        match lent {
            Ok(loan) => {
                self.state = LoanState::Lent(loan);
                Ok(())
            }
            Err(fault) => {
                self.state = LoanState::Faulted;
                if let LoanFault::Refused(_) = fault {
                    self.game.server.levels.0.mark_faulted(
                        self.pin.key(),
                        SlotFault::LoanRestore {
                            field: L::FIELD,
                            error: format!("{fault:?}"),
                        },
                    );
                }
                self.fault.get_or_insert_with(|| fault.clone());
                Err(fault)
            }
        }
    }

    /// Normal exit: the first recorded fault, or the restore's own result.
    pub(in crate::game) fn finish(mut self) -> Result<(), LoanFault> {
        self.settle(LoanState::Done)?;
        self.fault.take().map_or(Ok(()), Err)
    }
}

impl<L: LevelLoanParts> Drop for LevelLoanScope<'_, '_, L> {
    fn drop(&mut self) {
        let _ = self.settle(LoanState::Done);
    }
}
