use std::sync::Arc;
use sunrise_level::world::{HealthRules, WeatherParams};

/// Game-wide level data shared across the active and parked levels.
#[derive(Clone, Debug, Default)]
pub struct LevelData {
    pub game_time: i64,
    /// The clear, rain and thunder timers and flags; each level keeps only its own fade.
    pub weather: WeatherParams,
    /// The game rules and difficulty a player's health reads.
    pub health_rules: HealthRules,
    /// Block states a sculk listener watches, built once per game from the sculk tables.
    pub sculk_watched: Arc<[bool]>,
    /// The carrier data folder existed when the world opened (the store's first-use gate).
    pub carrier_data_existed_at_open: bool,
}

impl LevelData {
    pub fn sculk_watches(&self, state: u32) -> bool {
        self.sculk_watched
            .get(state as usize)
            .copied()
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::LevelData;
    use std::sync::Arc;

    #[test]
    fn sculk_watches_reads_the_table_and_is_false_past_its_end() {
        let mut data = LevelData::default();
        assert!(!data.sculk_watches(0));
        data.sculk_watched = Arc::from([false, true, false]);
        assert!(!data.sculk_watches(0));
        assert!(data.sculk_watches(1));
        assert!(!data.sculk_watches(2));
        assert!(!data.sculk_watches(3));
        assert!(!data.sculk_watches(u32::MAX));
    }
}
