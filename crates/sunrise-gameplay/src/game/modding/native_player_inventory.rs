//! A player's inventory by vanilla's slot numbers (`Inventory.getItem`/`setItem`).
//! Reads lend the current slots; writes go through the authoritative server.
use super::commands::items::Slot;
use mod_api::{PlayerDataRefusal, PlayerRef};
use sunrise_gameplay_common::game::native_server::{SLOTS, inventory_slot};
use sunrise_items::items::ItemStack;

/// The authority refusals shared by writes to a server player's own state.
pub(in crate::game) enum PlayerWriteRefusal {
    Stale,
    Client,
    Dead,
}

impl From<PlayerWriteRefusal> for PlayerDataRefusal {
    fn from(error: PlayerWriteRefusal) -> Self {
        match error {
            PlayerWriteRefusal::Stale => Self::Stale,
            PlayerWriteRefusal::Client => Self::Client,
            PlayerWriteRefusal::Dead => Self::Dead,
        }
    }
}

impl crate::game::ServerGame<'_> {
    /// Why a `give_stack` action is refused before it starts: a client, a handle
    /// with no online player, or a dead player.
    pub(in crate::game) fn player_write_gate(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        player: PlayerRef,
    ) -> Result<(), PlayerWriteRefusal> {
        if !self.common.is_logical_server() {
            return Err(PlayerWriteRefusal::Client);
        }
        let view = self
            .player_handle_view(lp, player)
            .ok_or(PlayerWriteRefusal::Stale)?;
        if self.player_in_turn(view.key()) {
            return Ok(());
        }
        match self.player_key_row(view.key()) {
            None => Err(PlayerWriteRefusal::Stale),
            Some(_) if view.body().death.dead => Err(PlayerWriteRefusal::Dead),
            Some(_) => Ok(()),
        }
    }

    /// `Inventory.setItem`, in the player's turn: the tick's inventory sync tells the client.
    pub(in crate::game) fn player_set_inventory_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal> {
        if self.common.is_logical_server() && self.suspended_record_mut(lp, player).is_some() {
            let target = inventory_slot(slot).ok_or(PlayerDataRefusal::SlotOutOfRange {
                slot,
                last: SLOTS - 1,
            })?;
            return self.set_suspended_inventory_slot(lp, player, &target, stack);
        }
        let turn = self.native_resident_player_turn(lp, player)?;
        let target = inventory_slot(slot).ok_or(PlayerDataRefusal::SlotOutOfRange {
            slot,
            last: SLOTS - 1,
        })?;
        let set = turn.run(lp, self, |game, lp| {
            let set = game.slot_set(lp, &target, stack.filter(|s| s.count > 0));
            if set
                && lp.common.pl.player.is_some()
                && let Some((record, _)) = game.acting_record(lp)
            {
                game.after_commit(
                    lp,
                    sunrise_gameplay_common::game::transactions::After::InventoryTrigger(record),
                );
            }
            set
        });
        if set == Some(true) {
            Ok(())
        } else {
            Err(PlayerDataRefusal::Stale)
        }
    }

    /// `Inventory.setItem` on a suspended record: written with no turn, its trigger queued for that player's own turn end.
    fn set_suspended_inventory_slot(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: PlayerRef,
        target: &Slot,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal> {
        self.journal_player(lp, player.uuid());
        let (key, record) = self
            .suspended_record_mut(lp, player)
            .ok_or(PlayerDataRefusal::Stale)?;
        let has_body = record.common.player.is_some();
        let stack = stack.filter(|s| s.count > 0);
        let items = record.parts().items;
        let set = match target {
            Slot::Inv(i) => items
                .inventory
                .get_mut(*i)
                .map(|held| *held = stack)
                .is_some(),
            Slot::Armor(i) => items.armor.get_mut(*i).map(|held| *held = stack).is_some(),
            Slot::Offhand => {
                *items.offhand = stack;
                true
            }
            Slot::Equipment(i) => items.equipment.set(*i, stack),
            _ => false,
        };
        if !set {
            return Err(PlayerDataRefusal::Stale);
        }
        if has_body {
            self.after_commit(
                lp,
                sunrise_gameplay_common::game::transactions::After::InventoryTrigger(key),
            );
        }
        Ok(())
    }
}

use sunrise_gameplay_common::game::transactions::TransactionsGameExt as _;
