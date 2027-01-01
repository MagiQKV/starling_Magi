//! The client's open use prediction (`BlockStatePredictionHandler.startPredicting`) and mods' writes in it.
use crate::game::ClientGame;
use mod_api::{BlockUpdateFlags, Compound, Hand};
use sunrise_core::position::BlockPos;
use sunrise_gameplay_common::game::cake_eligibility::CakeEligibilityGameExt1 as _;
use sunrise_gameplay_common::game::commands_common::Slot;
use sunrise_gameplay_common::game::native_server::inventory_slot;
use sunrise_gameplay_common::game::remote::dry_level::DryLevel;
use sunrise_gameplay_common::game::side_ops::modapi_hooks::UsePrediction;
use sunrise_items::items::ItemStack;
use sunrise_world::registry::BlockStateId;

impl ClientGame<'_> {
    /// Runs `run` with a use of the block at `click` predicting under `sequence`.
    pub fn with_use_prediction<T>(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sequence: i32,
        click: [i32; 3],
        run: impl FnOnce(&mut Self, &mut crate::game::ClientTurn) -> T,
    ) -> T {
        let open = UsePrediction {
            sequence,
            click,
            ..UsePrediction::default()
        };
        let outer = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.use_prediction.replace(open));
        // The creative inventory sync sends only the player's own edits, none of a prediction's.
        let before = self.creative_stacks(lp);
        let result = run(self, lp);
        self.remote_synced_since(lp, &before);
        let closed = self
            .client
            .remote
            .as_mut()
            .and_then(|r| std::mem::replace(&mut r.use_prediction, outer));
        if closed.is_some_and(|closed| closed.dropped) {
            self.abandon_use_prediction(lp, sequence);
        }
        result
    }

    pub(in crate::game) fn use_prediction(&self) -> Option<UsePrediction> {
        self.client.remote.as_ref()?.use_prediction
    }

    /// The open use's request will get no ack: a mod canceled its send.
    pub(in crate::game) fn mark_use_dropped(&mut self) {
        if let Some(open) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.use_prediction.as_mut())
        {
            open.dropped = true;
        }
    }

    /// Settles what only `sequence` predicted back to what the server holds, as its ack would.
    pub(in crate::game) fn abandon_use_prediction(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        sequence: i32,
    ) {
        if let Err(error) = self.abandon_predictions(lp, sequence) {
            log::warn!("settling the dropped use {sequence}: {error}");
        }
    }

    /// Abandons the uses whose held request a mod dropped before it went out.
    pub(in crate::game) fn abandon_dropped_uses(&mut self, lp: &mut crate::game::ClientTurn) {
        let dropped = self
            .client
            .remote
            .as_mut()
            .map(|r| std::mem::take(&mut r.abandoned_uses))
            .unwrap_or_default();
        for sequence in dropped {
            self.abandon_use_prediction(lp, sequence);
        }
    }

    /// `ClientLevel.setBlock` while predicting: the write and its shape updates, each kept for the ack.
    pub fn predict_set_block(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        state: BlockStateId,
        flags: BlockUpdateFlags,
    ) -> bool {
        let Some(open) = self.use_prediction() else {
            return false;
        };
        let [x, y, z] = pos;
        if !lp.common.lv.world.is_loaded_at(x, y, z) {
            return false;
        }
        let at = BlockPos::new(x, y, z);
        let Some(changes) = self.with_block_use_level(lp, |b, level, live| {
            let mut dry = DryLevel::new(level);
            dry.reads = Some(live);
            let mut ticks = sunrise_world::level::Ticks::default();
            b.set_block(&mut dry, &mut ticks, at, state, flags.bits())
                .then(|| dry.changed.into_iter().collect::<Vec<_>>())
        }) else {
            return false;
        };
        let click = BlockPos::new(open.click[0], open.click[1], open.click[2]);
        if changes.iter().any(|&(changed, _)| changed == click)
            && let Some(open) = self
                .client
                .remote
                .as_mut()
                .and_then(|r| r.use_prediction.as_mut())
        {
            open.wrote_click = true;
        }
        self.predict_blocks(lp, &changes, open.sequence);
        true
    }

    /// A block acknowledgement only reconciles state. A resident entity keeps
    /// these fields until another local write or a server data update changes them.
    pub fn predict_set_block_entity_data(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        pos: [i32; 3],
        data: &Compound,
    ) -> bool {
        use sunrise_core::nbt::Tag;
        use sunrise_gameplay_common::game::native_block_entity_read::mod_payload;
        use sunrise_level::containers::BlockEntity;

        let [x, y, z] = pos;
        if self.use_prediction().is_none() || !lp.common.lv.world.is_loaded_at(x, y, z) {
            return false;
        }
        let Some(BlockEntity::Mod(entity)) = lp.common.lv.world.block_entities.get_mut(&(x, y, z))
        else {
            return false;
        };
        let tag = Tag::Compound(mod_payload(data.clone()));
        if sunrise_game_data::nbt_path::too_deep(&tag, 0) {
            return false;
        }
        let Tag::Compound(data) = tag else {
            unreachable!()
        };
        if entity.nbt == data {
            return false;
        }
        entity.nbt = data;
        true
    }

    /// `Inventory.setItem` while predicting: the slot keeps the write until the server's slot sync.
    pub fn predict_set_inventory_slot(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> bool {
        if self.use_prediction().is_none() || client_slot_stack(lp, slot).is_none() {
            return false;
        }
        let stack = stack.filter(|s| s.count > 0);
        let main = slot as usize == lp.common.pl.selected;
        if !self.client_set_inventory_slot(lp, slot, stack) {
            return false;
        }
        if let Some(open) = self
            .client
            .remote
            .as_mut()
            .and_then(|r| r.use_prediction.as_mut())
        {
            open.wrote_main |= main;
            open.wrote_off |= inventory_slot(slot) == Some(Slot::Offhand);
        }
        true
    }

    /// `FoodData.eat(nutrition, saturationModifier)` on this client's player while
    /// predicting a block use; as in vanilla, no block ack undoes it and only the
    /// server's health packet corrects it. False outside a predicted use or when
    /// no local player body is present.
    pub fn predict_feed(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        nutrition: i32,
        saturation_modifier: f32,
    ) -> bool {
        if self.use_prediction().is_none() {
            return false;
        }
        let Some(player) = lp.common.pl.player.as_mut() else {
            return false;
        };
        player.health.food.eat(nutrition, saturation_modifier);
        let (food, saturation) = (player.health.food.food, player.health.food.saturation);
        if let Some(remote) = self.client.remote.as_mut() {
            remote.health.1 = food;
            remote.health.2 = saturation;
        }
        true
    }

    /// `Inventory.setItem` on this client's player, by `inventory_slot`'s numbers; false past them.
    pub(in crate::game) fn client_set_inventory_slot(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> bool {
        match inventory_slot(slot) {
            Some(Slot::Inv(i)) => lp.common.pl.inventory[i] = stack,
            Some(Slot::Armor(i)) => lp.common.pl.armor[i] = stack,
            Some(Slot::Offhand) => lp.common.pl.offhand = stack,
            Some(Slot::Equipment(i)) => {
                lp.common.pl.equipment.set(i, stack);
            }
            _ => return false,
        }
        true
    }

    /// Re-reads `held` when a mod's predicted write changed this hand's slot.
    pub(in crate::game) fn refresh_predicted_held(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        hand: Hand,
        held: &mut Option<ItemStack>,
    ) {
        if self
            .use_prediction()
            .is_some_and(|open| open.wrote_hand(hand))
        {
            *held = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned());
        }
    }
}

/// `Inventory.getItem` on this client's player, by `inventory_slot`'s numbers.
fn client_slot_stack(lp: &crate::game::ClientTurn, slot: u32) -> Option<Option<ItemStack>> {
    Some(match inventory_slot(slot)? {
        Slot::Inv(i) => lp.common.pl.inventory.get(i)?.clone(),
        Slot::Armor(i) => lp.common.pl.armor[i].clone(),
        Slot::Offhand => lp.common.pl.offhand.clone(),
        Slot::Equipment(i) => lp.common.pl.equipment.get(i).cloned(),
        _ => return None,
    })
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
