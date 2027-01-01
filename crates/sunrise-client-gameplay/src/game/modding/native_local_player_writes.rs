//! Client-only local-player writes outside the unified `EntityRef` movement surface:
//! fall-flying start, local avatar body yaw, and the local walking tick's movement gate.
use crate::game::ClientGame;
use mod_api::{LevelWriteError, PlayerRef};
use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;

impl ClientGame<'_> {
    /// Sets the local player's fall-flying flag, so the next tick's glide detection sends
    /// `START_FALL_FLYING` as a jump-started glide does. `false` with no player of its own.
    pub fn start_local_player_gliding(&mut self, lp: &mut crate::game::ClientTurn) -> bool {
        match lp.common.pl.player.as_mut() {
            Some(body) => {
                body.fall_flying = true;
                true
            }
            None => false,
        }
    }

    /// Whether the local player can move itself rather than being held in place during its
    /// normal walking tick.
    pub(in crate::game::client_side) fn can_move_local_player(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> bool {
        !self.remote_riding()
            && lp.common.pl.sleeping.is_none()
            && self.client.screen != super::Screen::Dead
    }

    pub(in crate::game) fn player_set_body_yaw(
        &mut self,
        player: PlayerRef,
        yaw: f32,
    ) -> Result<bool, LevelWriteError> {
        if self.native_local_status(player).is_none() || self.native_client_level().is_none() {
            return Ok(false);
        }
        let Some(model) = self.client.player_model.as_mut() else {
            return Ok(false);
        };
        model.body_yaw = yaw;
        Ok(true)
    }
}
