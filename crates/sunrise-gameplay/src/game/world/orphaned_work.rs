//! Values a broken owner could not take back: kept by exact lifetime, never dropped and never written into another level.
use std::any::Any;
use sunrise_gameplay_common::game::transactions::LevelKey;

/// A loaned value whose restore failed (I-LVL.5).
pub(in crate::game) struct OrphanLoan {
    pub(in crate::game) level: LevelKey,
    pub(in crate::game) field: &'static str,
    pub(in crate::game) value: Box<dyn Any>,
}

#[derive(Default)]
pub(in crate::game) struct OrphanedWork {
    loans: Vec<OrphanLoan>,
}

impl OrphanedWork {
    pub(in crate::game) fn keep_loan(
        &mut self,
        level: LevelKey,
        field: &'static str,
        value: Box<dyn Any>,
    ) {
        log::error!(
            "kept the {field} loan of {} after its restore failed",
            level.dim.id()
        );
        self.loans.push(OrphanLoan {
            level,
            field,
            value,
        });
    }

    pub(in crate::game) fn loans(&self) -> &[OrphanLoan] {
        &self.loans
    }

    /// Takes every loan kept for `level`'s exact lifetime, in the order they were kept.
    pub(in crate::game) fn take_loans(&mut self, level: LevelKey) -> Vec<OrphanLoan> {
        let (taken, kept) = std::mem::take(&mut self.loans)
            .into_iter()
            .partition(|loan| loan.level == level);
        self.loans = kept;
        taken
    }

    pub(in crate::game) fn is_empty(&self) -> bool {
        self.loans.is_empty()
    }
}
