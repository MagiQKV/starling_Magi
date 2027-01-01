//! Server-side absorption read and write for native mods (`LivingEntity.getAbsorptionAmount`
//! and `setAbsorptionAmount`).
use super::commands::Target;
use super::native_mob_refs::mob_row_mut;
use crate::game::ServerGame;
use mod_api::LivingRef;

impl ServerGame<'_> {
    /// Server arm for `LivingEntity.getAbsorptionAmount`.
    pub(in crate::game) fn server_living_absorption(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        living: LivingRef,
    ) -> Option<f32> {
        let target = self.server_living_read_target(lp, living)?;
        super::native_living_body::body_absorption(self.native_living_body(lp, target)?)
    }

    /// Sets the entity's absorption amount (`LivingEntity.setAbsorptionAmount`),
    /// cut to `0..=max_absorption`. No heal or damage hook runs. A player's new
    /// amount reaches their client and the trackers through the synced data.
    /// False for a stale handle, a non-finite amount, an armor stand or the
    /// dragon.
    pub(in crate::game) fn living_set_absorption(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        living: LivingRef,
        amount: f32,
    ) -> bool {
        if !amount.is_finite() {
            return false;
        }
        match self.native_living_target(lp, living) {
            Some(t @ (Target::Player | Target::Guest(_))) => self
                .for_player(lp, t, |g, lp| {
                    lp.common.pl.player.as_ref()?;
                    g.journal_player_health(lp);
                    lp.common.pl.player.as_mut()?.set_health(amount, true).ok()
                })
                .flatten()
                .is_some(),
            Some(Target::Mob(id)) => {
                self.journal_mob_health(lp, id);
                let Some((m, base)) = mob_row_mut(lp, id) else {
                    return false;
                };
                if base.is_removed() {
                    return false;
                }
                let key = base.key();
                let max = sunrise_sim::mobs::armor::max_absorption(m);
                m.absorption = if amount < 0.0 {
                    0.0
                } else {
                    amount.min(max.max(0.0))
                };
                self.edit_server(lp)
                    .request_sync(key, sunrise_sim::store::entity_store::SyncBits::NEEDS);
                true
            }
            _ => false,
        }
    }
}

use sunrise_gameplay_common::game::native_living_body::NativeLivingBodyGameExt1 as _;
