//! Level entry: the one locator both entries run first, the staged exact entries, and frame settlement (§3.1, §3.3).
use super::{LevelId, LevelSlotId, Levels, NotEntered, SlotState};
use crate::game::server_side::ServerTurn;
use sunrise_gameplay_common::game::transactions::{LevelKey, TransactionsGameExt as _};

pub(in crate::game) enum Located {
    Installed,
    Home(LevelSlotId),
}

pub(in crate::game) struct LevelLocator;

impl LevelLocator {
    /// The one check both entries run first, fast path included; the client-role refusal comes before it.
    pub(in crate::game) fn check(
        levels: &Levels,
        lp: &ServerTurn,
        id: LevelId,
    ) -> Result<Located, NotEntered> {
        if levels.poisoned.is_some() {
            return Err(NotEntered::Poisoned);
        }
        if !levels.holds_turn(lp) || id.scope != levels.scope {
            return Err(NotEntered::Stale);
        }
        let Some(slot) = levels.live(id.slot) else {
            return Err(NotEntered::Stale);
        };
        let life = match &slot.state {
            SlotState::Vacant { .. } => return Err(NotEntered::Stale),
            SlotState::Shell { .. } => return Err(NotEntered::ShellLevel),
            SlotState::Faulted { .. } => return Err(NotEntered::Faulted),
            SlotState::Home { life, .. } | SlotState::InTurn { life, .. } => life,
        };
        if life.key.instance != id.key.instance || slot.dim != id.key.dim {
            return Err(NotEntered::Stale);
        }
        levels.admits(life)?;
        if levels.incarnation(id.key.dim) != Some(id.opened) {
            return Err(NotEntered::Stale);
        }
        if levels.turn == Some(id.slot) && lp.common.lv.instance_id() == id.key.instance {
            Ok(Located::Installed)
        } else {
            Ok(Located::Home(id.slot))
        }
    }
}

impl Levels {
    /// The id of the exact lifetime `key` names while a slot carries it, whatever its phase; the locator judges it.
    fn id_of_key(&self, key: LevelKey, epoch: Option<mod_api::WorldEpoch>) -> Option<LevelId> {
        let slot = self.slot_of_key(key)?;
        Some(LevelId {
            key,
            slot,
            epoch,
            scope: self.scope,
            opened: self.incarnation(key.dim)?,
        })
    }
}

/// Why `settle_frames` stopped before the depth it was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::game) enum SettleFault {
    Abort(&'static str),
    NoFrame { depth: usize, len: usize },
}

impl crate::game::ServerGame<'_> {
    /// Abort any storage transactions left open above `depth`.
    pub fn abort_abandoned_transactions(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        depth: usize,
    ) {
        while self.common.transactions.len() > depth {
            let _ = self.close_storage_transaction(lp, false);
        }
    }

    /// Aborts every frame above `depth`; a frame that does not settle cleanly stops it with the fault.
    pub(in crate::game) fn settle_frames(
        &mut self,
        lp: &mut ServerTurn,
        depth: usize,
    ) -> Result<(), SettleFault> {
        while self.common.transactions.len() > depth {
            match self.close_storage_transaction(lp, false) {
                Some(settlement) if settlement.is_clean() => {}
                Some(settlement) => return Err(SettleFault::Abort(settlement.failure_summary())),
                None => {
                    return Err(SettleFault::NoFrame {
                        depth,
                        len: self.common.transactions.len(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Enters `id`: every refusal comes from `LevelLocator::check`, the installed fast path included.
    pub(in crate::game) fn run_in_level<R>(
        &mut self,
        lp: &mut ServerTurn,
        id: LevelId,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> Result<R, NotEntered> {
        if self.common.options.execution_role.is_client() {
            return Err(NotEntered::ClientRole);
        }
        if id.epoch != self.common.native_lifecycle.epoch() {
            return Err(NotEntered::Stale);
        }
        match LevelLocator::check(&self.server.levels.0, lp, id)? {
            Located::Installed => Ok(f(self, lp)),
            Located::Home(slot) => self.run_in_slot(lp, slot, f),
        }
    }

    /// `run_in_level` for a scheduled level tick: the entered frame is the one a level-tick transfer drain may stand in.
    pub(in crate::game) fn run_level_tick<R>(
        &mut self,
        lp: &mut ServerTurn,
        id: LevelId,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> Result<R, NotEntered> {
        if self.common.options.execution_role.is_client() {
            return Err(NotEntered::ClientRole);
        }
        if id.epoch != self.common.native_lifecycle.epoch() {
            return Err(NotEntered::Stale);
        }
        match LevelLocator::check(&self.server.levels.0, lp, id)? {
            Located::Installed => Ok(self.run_installed_level_tick(lp, f)),
            Located::Home(slot) => self.run_in_slot_level_tick(lp, slot, f),
        }
    }

    /// Enters the exact storage lifetime `key` names, or why it was not entered.
    pub(in crate::game) fn in_level_key<R>(
        &mut self,
        lp: &mut ServerTurn,
        key: LevelKey,
        f: impl FnOnce(&mut Self, &mut ServerTurn) -> R,
    ) -> Result<R, NotEntered> {
        if self.common.options.execution_role.is_client() {
            return Err(NotEntered::ClientRole);
        }
        let epoch = self.common.native_lifecycle.epoch();
        let id = self
            .server
            .levels
            .0
            .id_of_key(key, epoch)
            .ok_or(NotEntered::Stale)?;
        self.run_in_level(lp, id, f)
    }
}
