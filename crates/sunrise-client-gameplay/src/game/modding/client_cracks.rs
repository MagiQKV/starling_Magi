//! Client crack state belongs to one level and expires independently of new updates.
#[cfg(feature = "client")]
use super::Mining;

#[cfg(feature = "client")]
pub struct ClientCrack {
    pub pos: [i32; 3],
    pub stage: u8,
    pub updated_at: i64,
    pub positions: Vec<[i32; 3]>,
}

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    pub fn expire_client_cracks(&mut self, _lp: &mut crate::game::ClientTurn) {
        let now = self.level_data.game_time;
        if now % 20 != 0 {
            return;
        }
        self.client
            .destroying
            .retain(|_, crack| now.saturating_sub(crack.updated_at) <= 400);
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub(in crate::game) fn client_expire_cracks(&mut self, lp: &mut crate::game::ClientTurn) {
        self.expire_client_cracks(lp);
    }

    pub fn reset_client_world(&mut self, lp: &mut crate::game::ClientTurn, seed: i64) {
        self.reset_client_world_in(lp, seed, lp.common.lv.dim());
    }

    pub(in crate::game) fn reset_client_world_in(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        seed: i64,
        dim: sunrise_gameplay_common::game::Dim,
    ) {
        self.install_client_world(
            lp,
            sunrise_gameplay_common::game::world_for_mods(self.common.res.facts().air, seed),
            dim,
        );
    }

    pub(in crate::game) fn install_client_world(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        world: sunrise_level::world::World,
        dim: sunrise_gameplay_common::game::Dim,
    ) {
        self.abort_abandoned_transactions(lp, 0);
        self.client.destroying.clear();
        self.client.mining_crack = None;
        lp.common.pl.mining = None;
        self.client
            .native_shaders
            .translation
            .world_changed(self.client.renderer.0.as_deref_mut());
        let resolve = |name: Option<&str>| {
            self.common.ui.clocks.clock_for(name).unwrap_or_else(|_| {
                log::error!("level {} follows unknown clock {name:?}", dim.id());
                sunrise_gameplay_common::game::clocks::ClockId::NONE
            })
        };
        let clock = match self.client.remote.as_ref() {
            Some(r) => match r.dimension.default_clock.as_deref() {
                Some(name) => resolve(Some(name)),
                None => sunrise_gameplay_common::game::clocks::ClockId::NONE,
            },
            None => {
                let default_clock = self.common.dimension_type_of(dim).default_clock.clone();
                resolve(default_clock.as_deref())
            }
        };
        let old = sunrise_gameplay_common::game::CommonLevel::replace_lifetime(
            &mut lp.common.lv,
            dim,
            clock,
            world,
            &self.common.transactions,
        );
        drop(old);
    }

    /// Preserve the stage's stored display answer across prediction updates.
    pub fn set_client_mining(&mut self, lp: &mut crate::game::ClientTurn, mining: Option<Mining>) {
        let keep = mining.as_ref().is_some_and(|next| {
            lp.common
                .pl
                .mining
                .as_ref()
                .is_some_and(|old| old.pos == next.pos)
        });
        if !keep {
            self.client.mining_crack = None;
        }
        lp.common.pl.mining = mining;
        self.update_local_crack(lp);
    }

    pub(in crate::game) fn update_local_crack(&mut self, lp: &mut crate::game::ClientTurn) {
        let Some((pos, stage)) = lp
            .common
            .pl
            .mining
            .as_ref()
            .and_then(|mining| Some((mining.pos, mining.stage()?)))
        else {
            self.client.mining_crack = None;
            return;
        };
        if self
            .client
            .mining_crack
            .as_ref()
            .is_some_and(|crack| crack.pos == pos && crack.stage == stage)
        {
            return;
        }
        // Mark this stage before dispatch, so a reentrant update cannot ask twice.
        self.client.mining_crack = Some(ClientCrack {
            pos,
            stage,
            updated_at: self.level_data.game_time,
            positions: Vec::new(),
        });
        self.with_break_progress_positions(lp, pos, stage, |game, lp, positions| {
            if let Some(mining) = &lp.common.pl.mining
                && mining.pos == pos
                && mining.stage() == Some(stage)
                && let Some(crack) = &mut game.client.mining_crack
                && crack.pos == pos
                && crack.stage == stage
            {
                crack.positions = positions;
            }
        });
    }
}
