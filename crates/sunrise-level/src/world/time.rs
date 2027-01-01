//! The server-global clocks a level reads, passed by value to code below the game crates.

/// The totals of the two day clocks a level can read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DayClock {
    /// The Overworld clock's total (`WorldClocks.OVERWORLD`).
    pub overworld: i64,
    /// The End clock's total (`WorldClocks.THE_END`).
    pub end: i64,
}

/// The game time and day clocks as of one tick (`ServerLevelData.getGameTime`, `getDayTime`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct WorldTime {
    pub game_time: i64,
    pub day: DayClock,
}

impl WorldTime {
    pub const fn new(game_time: i64, overworld: i64, end: i64) -> Self {
        Self {
            game_time,
            day: DayClock { overworld, end },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn a_time_is_a_24_byte_value_that_copies() {
        assert_eq!(std::mem::size_of::<WorldTime>(), 24);
        let time = WorldTime::new(1000, 6000, -5);
        let copy = time;
        assert_eq!(time, copy);
        assert_eq!(copy.game_time, 1000);
        assert_eq!(
            copy.day,
            DayClock {
                overworld: 6000,
                end: -5
            }
        );
    }

    #[test]
    fn the_default_time_is_zero_and_times_differ_by_any_field() {
        assert_eq!(WorldTime::default(), WorldTime::new(0, 0, 0));
        let times: HashSet<WorldTime> = [
            WorldTime::new(1, 2, 3),
            WorldTime::new(0, 2, 3),
            WorldTime::new(1, 0, 3),
            WorldTime::new(1, 2, 0),
            WorldTime::new(1, 2, 3),
        ]
        .into();
        assert_eq!(times.len(), 4);
    }
}
