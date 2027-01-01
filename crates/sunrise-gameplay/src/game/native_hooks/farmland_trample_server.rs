use super::*;
use sunrise_world::block_landing::FarmlandTrample;

/// The hook point. It does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// Apply the owning-host decision inside `FarmlandBlock.fallOn`, while the
    /// landing is paused. The caller resumes fall damage even when this refuses.
    pub(crate) fn trample_farmland(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: u32,
        player: bool,
        trample: FarmlandTrample,
    ) {
        let FarmlandTrample {
            position: pos,
            state,
            base,
            distance,
            ..
        } = trample;
        let at = [pos.x, pos.y, pos.z];
        let dimension = lp.common.lv.dim();
        let still = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
            lp.common.lv.dim() == dimension
                && !game.server.world_debug
                && lp.common.lv.world.is_loaded_at(pos.x, pos.y, pos.z)
                && !lp.common.lv.world.carrier_fences.locks_cell(&at)
                && lp.common.lv.world.block(pos.x, pos.y, pos.z) == state
        };
        if !still(self, lp) {
            return;
        }
        let applied = if mod_api::__private::listened(mod_api::HookId::FarmlandTrample) {
            let Some(living) = self.entity(lp, entity).and_then(|e| self.living(lp, e)) else {
                return;
            };
            self.storage_transaction_settled(lp, |game, lp, _| {
                let mut cancel = false;
                game.native_farmland_trample(lp, living, pos, state, distance, &mut cancel);
                if cancel {
                    return Ok::<bool, ()>(false);
                }
                let valid = |game: &Self, lp: &crate::game::server_side::ServerTurn| {
                    game.entity(lp, entity) == Some(living.entity()) && still(game, lp)
                };
                let applied = game
                    .storage_transaction(lp, |game, lp, _| {
                        game.apply_farmland_trample(lp, trample, valid, true)
                            .then_some(())
                            .ok_or(())
                    })
                    .is_ok();
                Ok(applied)
            })
            .unwrap_or(false)
        } else {
            self.apply_farmland_trample(lp, trample, still, false)
        };
        if applied {
            let who = if player {
                Who::Player
            } else {
                Who::Mob(entity)
            };
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::BlockGameEvent(
                    "minecraft:block_change",
                    at,
                    Some(who),
                    base,
                ),
            );
        }
    }
}

use sunrise_gameplay_common::game::native_entity_refs_common::NativeEntityRefsCommonGameExt1 as _;
