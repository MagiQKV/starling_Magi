//! Direct move-control wishes, independent of navigation and terrain availability.
use super::commands::Target;
use super::native_mob_refs::{mob_row, mob_row_mut};
use mod_api::{MobRef, WantedPositionError};

impl crate::game::ServerGame<'_> {
    pub(in crate::game) fn mob_set_wanted_position(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        mob: MobRef,
        at: [f64; 3],
        speed: f64,
    ) -> Result<bool, WantedPositionError> {
        if at.iter().any(|v| !v.is_finite()) {
            return Err(WantedPositionError::NonFinitePosition);
        }
        if !speed.is_finite() {
            return Err(WantedPositionError::NonFiniteSpeed);
        }
        let Some(Target::Mob(id)) = self.native_entity_target(lp, mob.entity()) else {
            return Ok(false);
        };
        let Some((mob, _)) = mob_row_mut(lp, id).filter(|(_, b)| !b.is_removed()) else {
            return Ok(false);
        };
        mob.ai.mov.set_wanted(at[0], at[1], at[2], speed);
        Ok(true)
    }

    pub(in crate::game) fn mob_wanted_position(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: MobRef,
    ) -> Option<[f64; 3]> {
        let Target::Mob(id) = self.native_entity_target(lp, mob.entity())? else {
            return None;
        };
        Some(
            mob_row(lp, id)
                .filter(|(_, b)| !b.is_removed())?
                .0
                .ai
                .mov
                .wanted,
        )
    }

    pub(in crate::game) fn mob_speed_modifier(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        mob: MobRef,
    ) -> Option<f64> {
        let Target::Mob(id) = self.native_entity_target(lp, mob.entity())? else {
            return None;
        };
        Some(
            mob_row(lp, id)
                .filter(|(_, b)| !b.is_removed())?
                .0
                .ai
                .mov
                .speed_modifier,
        )
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt5 as _;
