use super::*;

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1;

#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// `LivingEntity.updatingUsingItem` on a server client: an item held in
    /// use (`held_until_released`), and a consumable's eating animation and
    /// its crumbs until the server's USE_ITEM_COMPLETE. The server sends the
    /// stack, its hunger and the sounds.
    pub fn remote_tick_using(&mut self, lp: &mut crate::game::ClientTurn) {
        self.side_tick_client_item_use(lp);
        let Some((slot, ticks)) = lp.common.pl.using else {
            return;
        };
        // The may-still-use check (`ItemStack.isSameItem`, then a part's
        // `canContinueUsing`) reads the active hand, even when that hand is now
        // holding a different hotbar slot.
        let offhand = slot == sunrise_gameplay_common::game::held_items::OFFHAND_SLOT;
        let (hand_slot, hand) = if offhand {
            (slot, Hand::Off)
        } else {
            (lp.common.pl.selected, Hand::Main)
        };
        let held = self.common.stack_in(&lp.common, hand_slot).cloned();
        let began = lp.common.pl.use_start.item.clone();
        let goes_on = began
            .as_ref()
            .zip(held.as_ref())
            .is_some_and(|(began, held)| {
                self.can_continue_using(lp, began, held, Some(self.own_entity_id(lp)), hand)
            });
        let Some(stack) = held.filter(|_| goes_on) else {
            lp.common.pl.using = None;
            lp.common.pl.use_start = Default::default();
            // Another item stops the use (`stopUsingItem`); an emptied hand is used up.
            if let Some(began) =
                began.filter(|_| self.common.stack_in(&lp.common, hand_slot).is_some())
            {
                let time_left = ticks_left(lp.common.pl.use_duration, ticks);
                self.stopped_using(lp, &began, Some(self.own_entity_id(lp)), hand, time_left);
            }
            return;
        };
        lp.common.pl.use_start.item = Some(stack.clone());
        lp.common.pl.using = Some((hand_slot, ticks));
        // A client cancel skips this tick's effects; the countdown and release continue.
        if !self.use_item_ticked(lp, &stack, ticks) {
            lp.common.pl.using = Some((hand_slot, ticks.saturating_add(1)));
            return;
        }
        // BrushItem.onUseTick: with no block aimed the use ends (the server
        // ends it too); a stroke shows its dust. Its sounds are the server's.
        if &*stack.item == "minecraft:brush" {
            let elapsed = 201i32.wrapping_sub(ticks_left(lp.common.pl.use_duration, ticks));
            let hit = self.pick(lp);
            if let Some(hit) = &hit
                && elapsed % 10 == 5
            {
                self.brush_dust(lp, hit, offhand);
            }
            if hit.is_none() {
                self.send_action(lp, 6);
            }
            lp.common.pl.using = hit.and(Some((hand_slot, ticks + 1)));
            return;
        }
        // A bundle's 200-tick use ends with the server's entity event 9, not here.
        if self.items().get(&stack.item).is_some_and(|i| i.bundle) {
            lp.common.pl.using = Some((hand_slot, ticks + 1));
            return;
        }
        // A drawn bow, a charging crossbow, a raised shield...: held until
        // the button lets go.
        if self.held_until_released(lp, &stack) {
            if self.mod_use(lp, &stack) || self.blocks_attacks(lp, &stack).is_some() {
                self.item_on_use_tick(lp, &stack, ticks);
            }
            lp.common.pl.using = Some((hand_slot, ticks + 1));
            return;
        }
        // A goat horn is held up for its instrument's use duration.
        if self.items().instrument(&stack).is_some() {
            lp.common.pl.using = Some((hand_slot, ticks + 1));
            return;
        }
        let Some(consumable) = self.consumable(&stack) else {
            lp.common.pl.using = None;
            return;
        };
        // Consumable.startConsuming eats one with no use time at once, without
        // a use (nor a USE_ITEM_COMPLETE).
        if consumable.ticks() <= 0 {
            lp.common.pl.using = None;
            return;
        }
        // Consumable.shouldEmitParticlesAndSounds, as in tick_used_item. The
        // countdown goes on past zero (LivingEntity.updateUsingItem completes
        // only on the server) until the server's USE_ITEM_COMPLETE.
        // getUseItemRemainingTicks: the duration this use started with.
        let remaining = lp.common.pl.use_duration - ticks as i32;
        if remaining > 0 && consumable.should_emit(remaining) {
            // `emit_consume` plays the eat sound and spawns the bites (when the
            // item has consume particles), as `tick_used_item` does on the
            // player's own server.
            self.emit_consume(lp, &consumable, &stack, 5);
        }
        self.item_on_use_tick(lp, &stack, ticks);
        lp.common.pl.using = Some((hand_slot, ticks + 1));
    }
    /// MultiPlayerGameMode.useItem for `hand`, if it holds something: whether
    /// the click ends there, as far as this client can tell (`use_ends_click`).
    #[sunrise_mod_api_macros::replaceable]
    pub fn remote_use_item(&mut self, lp: &mut crate::game::ClientTurn, hand: Hand) -> bool {
        // MultiPlayerGameMode.useItem: spectators pass before sending or predicting.
        if self.common.spectator(&lp.common) {
            return false;
        }
        let Some(held) = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned()) else {
            return false;
        };
        // Starling: the server finds what a bucket acts on from this look, so it is the finger's
        // with tap to interact (#1320: water poured where the view pointed).
        let (yaw, pitch) = self.interaction_rotation(lp);
        let seq = self.next_sequence();
        self.send(
            lp,
            S::UseItem(play::UseItem {
                hand: hand_id(hand),
                sequence: seq,
                yaw,
                pitch,
            }),
        );
        let Some(info) = self.items().get(&held.item).cloned() else {
            return false;
        };
        // MultiPlayerGameMode.useItem's prediction: an item cooling down
        // passes (its packet still goes).
        let group = sunrise_items::cooldowns::group(&held, info.use_cooldown.as_ref());
        if lp.common.pl.cooldowns.is_on_cooldown(&group) {
            return false;
        }
        if let Some(handled) = self.client_item_interaction(lp, hand, &held) {
            return handled;
        }
        // a mod's item used over time starts here too, as the server starts it.
        if self.with_hand(lp, hand, |g, lp| g.start_mod_use(lp, &held)) {
            return true;
        }
        // Item.use: Equippable.swapWithEquipmentSlot runs on this client too, so
        // the armor slot and the hand change at once (the server confirms).
        if info.equip_slot.is_some()
            && self.with_hand(lp, hand, |g, lp| g.client_equip_from_hand(lp, &held))
        {
            // Equippable.swapWithEquipmentSlot's SUCCESS (SwingSource.CLIENT).
            self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
            return true;
        }
        // `ItemStack.use` runs on this client too: a bucket's own ray and its
        // pick/empty contents decide whether the click succeeds (a failed
        // fill or pickup leaves the hand alone), and the blocks it sets are
        // this use's prediction.
        if &*held.item == "minecraft:bucket"
            || sunrise_items::items::bucket_contents(&held.item).is_some()
        {
            let (succeeded, changes, sounds) =
                self.with_hand(lp, hand, |g, lp| g.remote_use_bucket(lp, &held));
            if let Some(changes) = changes {
                self.predict_blocks(lp, &changes, seq);
            }
            // `BucketItem.emptyContents` / evaporate: `playSound(player, …)` on
            // this client; the server leaves the actor out (#4684).
            self.play_predicted_sounds(lp, &sounds);
            // BucketItem.use's SUCCESS (SwingSource.CLIENT) on this client.
            if succeeded {
                self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
            }
            return succeeded;
        }
        // SpawnEggItem.use on the client succeeds after a SOURCE_ONLY block
        // hit; the server alone tests LiquidBlock and the placement permission.
        if held.item.ends_with("_spawn_egg") {
            let succeeded = self.bucket_hit(lp).is_some()
                && sunrise_sim::block_entity_item::item_entity_data(&held, self.common.res.items())
                    .is_some_and(|data| self.common.spawn_egg_allowed(&data.kind));
            if succeeded {
                self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
            }
            return succeeded;
        }
        // KnowledgeBookItem.use on this client: the book is used up either
        // way. With recipes it is SUCCESS (swings, ends the click); with none
        // it is FAIL, and the other hand gets its turn. The recipes go as
        // their NBT on the wire, and the item's own default is an empty list,
        // so a stack whose patch sets them has some.
        if &*held.item == "minecraft:knowledge_book" {
            /// `DataComponents.RECIPES`' registry id (26.3).
            const RECIPES: i32 = 68;
            let has_recipes = held
                .wire_patch()
                .is_some_and(|p| sunrise_protocol::item::WirePatch::adds(&p, RECIPES))
                || held
                    .data()
                    .and_then(|d| d.other("minecraft:recipes"))
                    .is_some_and(|t| matches!(t, Tag::List(l) if !l.is_empty()));
            self.with_hand(lp, hand, ItemUseStacksGameExt1::consume_held);
            if has_recipes {
                self.client_apply_use_cooldown(lp, &held);
                self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
            }
            return has_recipes;
        }
        // Food starts being eaten (Consumable.startConsuming). A food that
        // can't be eaten (full and not always-edible) fails the use
        // (InteractionResult.FAIL): startUseItem tries the other hand, and
        // no cooldown or use animation starts.
        let eating = self.with_hand(lp, hand, |g, lp| g.client_start_eating(lp, &info));
        if info.food.is_some() && !eating {
            return false;
        }
        // A bucket, a glass bottle or a boat with nothing to fill, empty or
        // place PASSes or FAILs: startUseItem goes on to the off hand (a
        // Riptide trident there charges).
        if self.with_hand(lp, hand, |g, lp| g.use_finds_no_target(lp, &held)) {
            return false;
        }
        let instant_cooldown = !info.consumable.as_ref().is_some_and(|c| c.ticks() > 0);
        if self.with_hand(lp, hand, |g, lp| g.remote_use_book(lp, &held)) {
            if instant_cooldown {
                self.client_apply_use_cooldown(lp, &held);
            }
            // WritableBookItem.use's SUCCESS (SwingSource.CLIENT).
            self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
            return true;
        }
        // BowItem.use and CrossbowItem.use FAIL with nothing to shoot: no
        // itemUsed (the hand doesn't dip) and the other hand's turn comes.
        if !self.with_hand(lp, hand, |g, lp| g.remote_start_held_use(lp, &held)) {
            return false;
        }
        // Predict non-consumable use cooldown after held-use eligibility checks so a
        // custom shield with an immediate use_cooldown still raises on its first click.
        if instant_cooldown {
            self.client_apply_use_cooldown(lp, &held);
        }
        let gliding = lp.common.pl.player.as_ref().is_some_and(|p| p.fall_flying);
        // FireworkRocketItem.use while gliding: SUCCESS (SwingSource.PREDICTED),
        // so startUseItem swings this hand itself; a vanilla server swings it
        // for the other players only.
        if gliding && &*held.item == "minecraft:firework_rocket" {
            self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
        }
        // A stack's own `blocks_attacks` raises it as a shield's does; a
        // use the server's patch gives it is CONSUME too (no swing).
        let blocks = self.blocks_attacks(lp, &held).is_some() || self.patched_held_use(&held);
        let ends = use_ends_click(&info, gliding) || blocks;
        // MultiPlayerGameMode.useItem: `ItemStack.use`'s SUCCESS swings
        // (SwingSource.CLIENT); CONSUME does not — a bow, crossbow, trident
        // or spear starting its charge, and `ItemUtils.startUsingInstantly`'s
        // food, drink, spyglass, shield and goat horn.
        if ends && !blocks && remote_use_swings(&held, info.consumable.is_some()) {
            self.with_hand(lp, hand, PresentationSideGameExt::swing_arm);
        }
        ends
    }
}

use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;

use sunrise_gameplay_common::game::side_ops::player::PlayerSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::pick_ray::PickRayGameExt1 as _;
