use mod_api::{LevelRef, RandomDraw};
use sunrise_core::random::LevelRandom;
use sunrise_gameplay_common::game::api_values::with_live_level_random;

impl crate::game::ServerGame<'_> {
    /// Lend the named level's live stream directly.
    pub(in crate::game) fn with_level_random(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        level: LevelRef,
        draw: RandomDraw<'_>,
    ) {
        let Some(random) = self.level_random_mut(lp, level) else {
            return;
        };
        with_live_level_random(random, draw);
    }

    /// Select a current, resident server level's stream without bringing the level into place.
    pub(in crate::game) fn level_random_mut<'a>(
        &'a mut self,
        lp: &'a mut crate::game::server_side::ServerTurn,
        level: LevelRef,
    ) -> Option<&'a mut LevelRandom> {
        if !self.common.is_logical_server() || !self.level_handle_current(lp, level) {
            return None;
        }
        let world = if level.dimension() == lp.common.lv.dim().key() {
            &mut lp.common.lv.world
        } else {
            self.server
                .levels
                .0
                .home_mut_of(level.dimension_id())
                .map(|l| &mut l.common.world)?
        };
        Some(world.random.get_mut())
    }
}
