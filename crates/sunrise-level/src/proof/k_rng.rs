//! PR-2: the K-RNG owner types over W0 and W1 only; no `LevelLoanScope` call exists in this wave.
use crate::world::loan::{
    DamageLevelRandom, LendRefusal, Lendable, RandomField, RandomLoan, ReadOnlyLevel, SettleReason,
};
use sunrise_core::random::LevelRandom;
use sunrise_world::loot::roll_random::{InvalidBound, RollRandom};

pub type LevelRandomField = Lendable<LevelRandom, RandomField>;

/// Reads through `get_mut` and coerces the owner to `&mut dyn RollRandom` with no deref.
pub fn draw_through_get_mut(field: &mut LevelRandomField, bound: i32) -> Result<i32, InvalidBound> {
    let stream: &mut dyn RollRandom = field.get_mut();
    stream.next_int_bound(bound)
}

fn inner(stream: &mut dyn RollRandom, bound: i32) -> Result<i32, InvalidBound> {
    Ok(stream.next_int_bound(bound)? + i32::from(stream.next_boolean()))
}

fn outer(stream: &mut dyn RollRandom, bound: i32) -> Result<i32, InvalidBound> {
    Ok(inner(stream, bound)? + inner(stream, bound)?)
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoanedDrawError {
    Lend(LendRefusal),
    Settle(SettleReason),
    Bound(InvalidBound),
}

/// One loan, two levels of internal `&mut` stream nesting, then the owner goes back to the field.
pub fn loaned_draw(field: &mut LevelRandomField, bound: i32) -> Result<i32, LoanedDrawError> {
    let mut loan = RandomLoan::lend_from(field).map_err(LoanedDrawError::Lend)?;
    let drawn = outer(&mut loan.random, bound);
    loan.settle_into(field)
        .map_err(|refusal| LoanedDrawError::Settle(refusal.reason))?;
    drawn.map_err(LoanedDrawError::Bound)
}

pub struct LoanedHit(pub RandomLoan);
impl DamageLevelRandom for LoanedHit {
    fn random(&mut self) -> Result<&mut LevelRandom, ReadOnlyLevel> {
        Ok(&mut self.0.random)
    }
}

pub struct ReadOnlyHit;
impl DamageLevelRandom for ReadOnlyHit {
    fn random(&mut self) -> Result<&mut LevelRandom, ReadOnlyLevel> {
        Err(ReadOnlyLevel)
    }
}

/// `None` when the level refuses its random: the draw does not run.
pub fn hit_draw<L: DamageLevelRandom>(
    level: &mut L,
    bound: i32,
) -> Option<Result<i32, InvalidBound>> {
    let random = level.random().ok()?;
    Some(random.next_int_bound(bound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::random::LegacyRandom;

    fn level_random(seed: i64) -> LevelRandom {
        LevelRandom::for_level(LegacyRandom::new(seed))
    }

    fn field() -> LevelRandomField {
        Lendable::new(level_random(7))
    }

    #[test]
    fn loan_returns_the_owner_and_bound_errors_propagate() {
        let mut f = field();
        assert!(loaned_draw(&mut f, 10).is_ok());
        assert!(!f.is_lent());
        assert_eq!(
            loaned_draw(&mut f, 0),
            Err(LoanedDrawError::Bound(InvalidBound))
        );
        assert!(!f.is_lent());
        assert_eq!(draw_through_get_mut(&mut f, -1), Err(InvalidBound));
    }

    #[test]
    #[should_panic(expected = "is lent")]
    fn reading_a_lent_field_faults() {
        let mut f = field();
        let _loan = RandomLoan::lend_from(&mut f).unwrap();
        f.get_mut();
    }

    #[test]
    fn lending_a_lent_field_is_refused_and_keeps_the_first_loan() {
        let mut f = field();
        let first = RandomLoan::lend_from(&mut f).unwrap();
        assert_eq!(
            RandomLoan::lend_from(&mut f).err(),
            Some(LendRefusal { field: "random" })
        );
        assert!(first.settle_into(&mut f).is_ok());
        assert!(!f.is_lent());
    }

    #[test]
    fn settling_into_another_levels_vacant_field_is_refused_with_the_stream_intact() {
        let mut a = field();
        let mut b = field();
        let mut loan_a = RandomLoan::lend_from(&mut a).unwrap();
        let loan_b = RandomLoan::lend_from(&mut b).unwrap();
        loan_a.random.next_long();
        let mut expected = level_random(7);
        expected.next_long();
        let refusal = loan_a.settle_into(&mut b).unwrap_err();
        assert_eq!(refusal.reason, SettleReason::WrongOwner);
        assert!(b.is_lent());
        let mut returned = refusal.loan;
        assert_eq!(returned.random.next_long(), expected.next_long());
        assert!(loan_b.settle_into(&mut b).is_ok());
        assert!(returned.settle_into(&mut a).is_ok());
    }

    #[test]
    fn settling_into_an_occupied_field_is_refused_and_leaves_both_streams_untouched() {
        let mut f = field();
        let mut forged = RandomLoan::forged(f.owner(), level_random(9));
        forged.random.next_long();
        let mut loan_stream = level_random(9);
        loan_stream.next_long();
        let refusal = forged.settle_into(&mut f).unwrap_err();
        assert_eq!(refusal.reason, SettleReason::AlreadyOccupied);
        assert!(!f.is_lent());
        assert_eq!(f.get_mut().next_long(), level_random(7).next_long());
        let mut returned = refusal.loan;
        assert_eq!(returned.random.next_long(), loan_stream.next_long());
    }

    #[test]
    fn read_only_hit_does_not_draw() {
        assert_eq!(hit_draw(&mut ReadOnlyHit, 6), None);
        let mut f = field();
        let mut hit = LoanedHit(RandomLoan::lend_from(&mut f).unwrap());
        assert!(matches!(hit_draw(&mut hit, 6), Some(Ok(_))));
    }
}
