//! `ByIdMap` out-of-bounds strategies for a wire id that indexes a vanilla enum or table.
use std::fmt;

/// What a decoder does with an id that no entry carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ById {
    /// `OutOfBoundsStrategy.ZERO`: the entry at index 0.
    Zero,
    /// `OutOfBoundsStrategy.WRAP`: `Mth.positiveModulo(id, len)`.
    Wrap,
    /// `OutOfBoundsStrategy.CLAMP`: `Mth.clamp(id, 0, len - 1)`.
    Clamp,
    /// No `ByIdMap` fallback: the decode fails, as `IdMap.byIdOrThrow` does.
    Throw,
}

/// An id that the strategy refuses, or any id into an empty table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfRange {
    pub id: i32,
    pub len: usize,
}

impl fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "id {} is outside 0..{}", self.id, self.len)
    }
}

impl std::error::Error for OutOfRange {}

impl ById {
    /// The table index `id` selects among `len` continuous entries.
    pub fn index(self, id: i32, len: usize) -> Result<usize, OutOfRange> {
        let out = OutOfRange { id, len };
        if len == 0 {
            return Err(out);
        }
        if let Ok(index) = usize::try_from(id)
            && index < len
        {
            return Ok(index);
        }
        match self {
            Self::Zero => Ok(0),
            Self::Wrap => Ok(i64::from(id).rem_euclid(len as i64) as usize),
            Self::Clamp => Ok(if id < 0 { 0 } else { len - 1 }),
            Self::Throw => Err(out),
        }
    }

    /// The entry of `table` that `id` selects.
    pub fn get<T>(self, table: &[T], id: i32) -> Result<&T, OutOfRange> {
        self.index(id, table.len()).map(|index| &table[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_strategy_resolves_ids_as_by_id_map_does() {
        let table = ["a", "b", "c"];
        let picks = |strategy: ById| {
            [-4, -3, -1, 0, 2, 3, 7, i32::MIN, i32::MAX].map(|id| strategy.get(&table, id).copied())
        };
        assert_eq!(
            picks(ById::Zero),
            [
                Ok("a"),
                Ok("a"),
                Ok("a"),
                Ok("a"),
                Ok("c"),
                Ok("a"),
                Ok("a"),
                Ok("a"),
                Ok("a")
            ]
        );
        assert_eq!(
            picks(ById::Wrap),
            [
                Ok("c"),
                Ok("a"),
                Ok("c"),
                Ok("a"),
                Ok("c"),
                Ok("a"),
                Ok("b"),
                Ok("b"),
                Ok("b")
            ]
        );
        assert_eq!(
            picks(ById::Clamp),
            [
                Ok("a"),
                Ok("a"),
                Ok("a"),
                Ok("a"),
                Ok("c"),
                Ok("c"),
                Ok("c"),
                Ok("a"),
                Ok("c")
            ]
        );
        let refused = |id| Err(OutOfRange { id, len: 3 });
        assert_eq!(
            picks(ById::Throw),
            [
                refused(-4),
                refused(-3),
                refused(-1),
                Ok("a"),
                Ok("c"),
                refused(3),
                refused(7),
                refused(i32::MIN),
                refused(i32::MAX),
            ]
        );
    }

    #[test]
    fn an_empty_table_refuses_every_id() {
        for strategy in [ById::Zero, ById::Wrap, ById::Clamp, ById::Throw] {
            assert_eq!(strategy.index(0, 0), Err(OutOfRange { id: 0, len: 0 }));
        }
    }
}
