//! Ticking eligibility through the same predicates as the server's tick phases.
use crate::game::ServerGame;
use mod_api::LevelRef;

impl ServerGame<'_> {
    fn native_tick_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        // The tick-area predicates read the installed level's turn state.
        if self.handle_dim(lp, level) != Ok(lp.common.lv.dim()) {
            return None;
        }
        Some(
            self.level_in_world_bounds(lp, level, pos)?
                && self.chunk(lp, level, [pos[0] >> 4, pos[2] >> 4]).is_some(),
        )
    }

    pub(in crate::game) fn level_entity_ticking(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        Some(
            self.native_tick_position(lp, level, pos)?
                && self.entity_ticking_area(lp)(pos[0], pos[2]),
        )
    }

    pub(in crate::game) fn level_should_tick_blocks_at(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Option<bool> {
        Some(
            self.native_tick_position(lp, level, pos)? && self.block_ticking_at(lp, pos[0], pos[2]),
        )
    }
}

use sunrise_gameplay_common::game::native_level_refs_common::NativeLevelRefsCommonGameExt1 as _;
