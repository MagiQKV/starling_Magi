//! An item in use, tick by tick (`LivingEntity.startUsingItem`, `updatingUsingItem`,
//! `releaseUsingItem`, `stopUsingItem`): eating and drinking, goat horns, bundles, and the
//! vibrations a use makes.
use super::*;

impl crate::game::ServerGame<'_> {
    /// `Consumable.startConsuming` on the server for a held consumable.
    pub fn server_start_eating(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        info: &sunrise_items::items::ItemInfo,
    ) -> bool {
        let Some(stack) = self.common.held(&lp.common).cloned() else {
            return false;
        };
        let Some(consumable) = self.consumable(&stack) else {
            return false;
        };
        if sunrise_sim::item_sync::food(&stack, info.food).is_some()
            && (lp.common.pl.player.is_none()
                || !self.can_eat(
                    lp,
                    Some(&stack),
                    sunrise_sim::item_sync::can_always_eat(&stack, info.can_always_eat),
                ))
        {
            return false;
        }
        // Instant consumables finish at once without starting a use countdown.
        if item_use_common::consumes_at_once(consumable.ticks()) {
            // Cooldown from ItemStack.use's applyAfterUseComponentSideEffects.
            self.apply_use_cooldown(lp, &stack);
            self.finish_consuming(lp, info, &consumable, &stack);
            return true;
        }
        self.start_using_item(lp);
        true
    }
    /// `InstrumentItem.use` for a goat horn: the player holds it up for the
    /// instrument's `use_duration`, its sound plays at the player
    /// (`SoundSource.RECORDS`, volume `range / 16`), `INSTRUMENT_PLAY` is
    /// posted, the used statistic counts and the horn is on cooldown as long.
    /// A horn whose instrument is unknown fails, which still ends the click.
    pub(in crate::game::server_side) fn use_instrument(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) {
        let Some(instrument) = self.items().instrument(stack) else {
            return;
        };
        self.start_using_item(lp);
        self.server_play_player_bound_sound(
            lp,
            &instrument.sound,
            2,
            instrument.range / 16.0,
            1.0,
            true,
        );
        self.post_entity_event(
            lp,
            "minecraft:instrument_play",
            sunrise_sim::mobs::Who::Player,
        );
        if instrument.use_duration > 0.0 {
            let group = sunrise_items::cooldowns::group(stack, None);
            self.add_cooldown(lp, group, instrument.use_ticks());
        }
        self.award_stat(lp, "used", &stack.item, 1);
    }
    /// `SpyglassItem.releaseUsing` / `finishUsingItem` (after 1200 ticks).
    pub(in crate::game) fn stop_spyglass(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        if let Some(at) = self.common.eye_position(&lp.common) {
            self.server_play_sound("minecraft:item.spyglass.stop_using", at, 1.0, 1.0);
        }
    }
    pub(in crate::game) fn server_on_start_using_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) {
        self.use_vibration(lp, stack, "minecraft:item_interact_start");
        self.server.crossbow_sounds = [false; 2];
    }
    pub fn tick_using_server(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        assert!(
            self.is_logical_server(),
            "tick_using_server called on Client role"
        );
        let Some(hand) = self.common.used_hand(&lp.common) else {
            return;
        };
        self.with_hand(lp, hand, Self::tick_used_item);
    }
    /// `LivingEntity.updatingUsingItem` for the item in use, its hand acting.
    pub(in crate::game::server_side) fn tick_used_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        let Some((slot, ticks)) = lp.common.pl.using else {
            return;
        };
        // An emptied hand is a used-up stack (`/clear`, a broken shield): its
        // `useItem` is empty too, so the use ends without a vibration.
        let Some(stack) = self.common.stack_in(&lp.common, slot).cloned() else {
            lp.common.pl.using = None;
            lp.common.pl.use_start = Default::default();
            return;
        };
        // The may-still-use check (`isSameItem`, then a part's `canContinueUsing`):
        // a refused use stops for the stack it began with, without a release;
        // one that goes on takes the hand's stack as its own (`useItem = held`).
        if let Some(began) = lp.common.pl.use_start.item.take() {
            if !self.can_continue_using(
                lp,
                &began,
                &stack,
                Some(self.own_entity_id(lp)),
                self.common.hand,
            ) {
                self.stop_using_item(lp, &began);
                return;
            }
            lp.common.pl.use_start.item = Some(stack.clone());
        }
        let hand_changed = self.use_hand_changed(lp, slot);
        if !self.server_acting_use(lp) || hand_changed {
            lp.common.pl.using = None;
            self.release_used_item(lp, &stack, ticks, hand_changed);
            return;
        }
        // ServerPlayer.updateUsingItem: USING_ITEM every tick of the use.
        self.trigger_using_item(lp, &stack);
        let Some(info) = self.items().get(&stack.item).cloned() else {
            lp.common.pl.using = None;
            return;
        };
        let going_on = self.use_item_ticked(lp, &stack, ticks);
        // A mod's tick released it: nothing of this use is left to run.
        if lp.common.pl.using != Some((slot, ticks)) {
            return;
        }
        // updateUsingItem decrements even when the event suppressed the effects.
        if !going_on {
            lp.common.pl.using = Some((slot, ticks.saturating_add(1)));
            if lp.common.pl.use_start.ticks_set && &*stack.item != "minecraft:crossbow" {
                self.complete_using_item(lp, slot, &stack, &info);
            }
            return;
        }
        self.tick_used_item_effects(lp, slot, ticks, &stack, &info);
        // Re-read the counter after onUseTick: a Part can extend or shorten
        // the use through LivingRef. Never release a bow on this path.
        if item_use_common::ticks_left(lp.common.pl.use_duration, ticks.saturating_add(1)) <= 0
            && lp.common.pl.using == Some((slot, ticks.saturating_add(1)))
            && &*stack.item != "minecraft:crossbow"
        {
            self.complete_using_item(lp, slot, &stack, &info);
        }
    }
    /// `ItemStack.onUseTick` and the ordinary item-specific countdown.
    fn tick_used_item_effects(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        ticks: u32,
        stack: &ItemStack,
        info: &sunrise_items::items::ItemInfo,
    ) {
        if self.blocks_attacks(lp, stack).is_some() {
            // ShieldItem: used for 72000 ticks, i.e. until released.
            if self.item_on_use_tick(lp, stack, ticks) {
                lp.common.pl.using = Some((slot, ticks + 1));
            }
            return;
        }
        if self.tick_drinking(lp, slot, ticks, stack) {
            return;
        }
        if &*stack.item == "minecraft:bow" {
            lp.common.pl.using = Some((slot, ticks + 1));
            return;
        }
        if &*stack.item == "minecraft:crossbow" {
            self.tick_crossbow(lp, slot, ticks, stack);
            return;
        }
        // TridentItem and EnderEyeItem: used until released (an eye's
        // getUseDuration 0 never counts down to finishUsingItem).
        if matches!(&*stack.item, "minecraft:trident" | "minecraft:ender_eye") {
            lp.common.pl.using = Some((slot, ticks + 1));
            return;
        }
        // ItemStack.onUseTick: a spear stabs what its speed allows, until released.
        if sunrise_sim::spear_sim::Kinetic::of(&stack.item).is_some() {
            self.spear_tick(lp, stack, ticks);
            lp.common.pl.using = Some((slot, ticks + 1));
            return;
        }
        if &*stack.item == "minecraft:spyglass" {
            // SpyglassItem.getUseDuration (1200, as a mod left it), then
            // completeUsingItem: finishUsingItem lowers it, and the finish hook.
            match item_use::count_down(ticks, lp.common.pl.use_duration) {
                Some(ticks) => lp.common.pl.using = Some((slot, ticks)),
                None => self.complete_using_item(lp, slot, stack, info),
            }
            return;
        }
        if self.items().instrument(stack).is_some() {
            // The shared updateUsingItem countdown, including a mod's replacement.
            lp.common.pl.using = Some((slot, ticks + 1));
            return;
        }
        if &*stack.item == "minecraft:brush" {
            self.tick_brush(lp, stack, slot, ticks);
            return;
        }
        if info.bundle {
            self.tick_bundle(lp, slot, ticks);
            return;
        }
        if self.mod_use(lp, stack) {
            self.tick_mod_use(lp, slot, ticks, stack);
            return;
        }
        let Some(consumable) = self.consumable(stack) else {
            lp.common.pl.using = None;
            return;
        };
        // ItemStack.onUseTick: Consumable.shouldEmitParticlesAndSounds with
        // the remaining ticks before this tick counts them down.
        // the duration is getUseDuration's when the use started, as a mod's
        // Start and Tick left it.
        let remaining = lp.common.pl.use_duration - ticks as i32;
        if remaining > 0 && consumable.should_emit(remaining) {
            self.emit_consume(lp, &consumable, stack, 5);
        }
        if !self.item_on_use_tick(lp, stack, ticks) {
            return;
        }
        match item_use::count_down(ticks, lp.common.pl.use_duration) {
            Some(ticks) => lp.common.pl.using = Some((slot, ticks)),
            None => self.complete_using_item(lp, slot, stack, info),
        }
    }
    /// `BundleItem.onUseTick`: the first tick and then every second tick
    /// from the 11th on drops a stack. `updateUsingItem` owns completion.
    pub(in crate::game::server_side) fn tick_bundle(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        ticks: u32,
    ) {
        const USE_DURATION: i32 = 200;
        let remaining = item_use_common::ticks_left(lp.common.pl.use_duration, ticks);
        if remaining == USE_DURATION || (remaining < USE_DURATION - 10 && remaining % 2 == 0) {
            self.drop_bundle_content(lp, slot);
        }
        lp.common.pl.using = Some((slot, ticks + 1));
    }
    /// `LivingEntity.releaseUsingItem` (`Item.releaseUsing`) for `stack`,
    /// used for `ticks`, its hand acting: a bow or a trident lets go (not
    /// when its hand changed), a spyglass stops scoping, and a mod's own
    /// release follows. A mod's `Stop` may skip the release. `stopUsingItem`
    /// ends the use after it.
    pub(in crate::game::server_side) fn release_used_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        ticks: u32,
        hand_changed: bool,
    ) {
        let canceled = !hand_changed && !self.use_item_stopped(lp, stack, ticks);
        let (release, spyglass) = item_use::release_parts(canceled, hand_changed);
        match &*stack.item {
            "minecraft:bow" if release => {
                self.release_bow(lp, stack, self.ticks_held(lp, stack, ticks))
            }
            "minecraft:trident" if release => {
                self.release_trident(lp, self.ticks_held(lp, stack, ticks))
            }
            "minecraft:spyglass" if spyglass => self.stop_spyglass(lp),
            _ => {}
        }
        if release {
            self.mod_release_using(lp, stack, ticks);
        }
        let time_left = item_use_common::ticks_left(lp.common.pl.use_duration, ticks);
        self.end_use(lp, stack, self.hand, time_left);
    }
    /// Ends the current use through [`Self::stop_using_item`]. With no stack left in
    /// the use's slot there is nothing to vibrate, but the use still ends.
    pub fn stop_active_item_use(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        match lp.common.pl.use_start.item.clone().or_else(|| {
            lp.common
                .pl
                .using
                .and_then(|(slot, _)| self.common.stack_in(&lp.common, slot))
                .cloned()
        }) {
            Some(stack) => self.stop_using_item(lp, &stack),
            None => {
                lp.common.pl.using = None;
                lp.common.pl.use_start = Default::default();
            }
        }
    }

    /// A command or a mod puts `stack` in inventory `slot` (`/item replace`, a
    /// mod's slot write). When that slot's item is in use and `stack` isn't the
    /// same item, `useItem` keeps the old stack, so the use stops with its
    /// vibration, even for air: an emptied hand alone reads as used up.
    /// The stop is for the stack the use began with, whatever the slot holds now.
    pub(in crate::game::server_side) fn stop_use_replaced(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        slot: usize,
        stack: Option<&ItemStack>,
    ) {
        if !lp.common.pl.using.is_some_and(|(used, _)| used == slot) {
            return;
        }
        let new = stack.map(|s| &s.item);
        if let Some(item) = lp
            .common
            .pl
            .use_start
            .item
            .take_if(|item| Some(&item.item) != new)
        {
            self.stop_using_item(lp, &item);
        } else if lp.common.pl.use_start.item.is_none()
            && self
                .common
                .stack_in(&lp.common, slot)
                .is_some_and(|s| Some(&s.item) != new)
        {
            self.stop_active_item_use(lp);
        }
    }

    /// `LivingEntity.updatingUsingItem`'s may-still-use check, one rule for both
    /// sides: `ItemStack.isSameItem(held, began)`, then the parts of `began`'s
    /// item (`IItemExtension.canContinueUsing`) may answer either way.
    pub(in crate::game) fn can_continue_using(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        began: &ItemStack,
        held: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
    ) -> bool {
        let mut can_continue = began.item == held.item;
        if mod_api::__private::item_listens(mod_api::HookId::CanContinueUsing, &began.item) {
            self.native_can_continue_using(lp, began, held, entity, hand, &mut can_continue);
        }
        can_continue
    }

    /// `LivingEntity.stopUsingItem`: the use of `stack` is over (`useItem` and
    /// its remaining ticks are cleared), and when the use effects of the stack
    /// ask for it, `ItemStack.causeUseVibration` sends an `ITEM_INTERACT_FINISH`
    /// game event from the player, at its feet.
    /// Then the parts of `stack`'s item hear `on_stop_using`.
    pub fn stop_using_item(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
    ) {
        let hand = item_use_common::hand_of(lp.common.pl.using).unwrap_or(self.common.hand);
        let time_left = lp.common.pl.using.map_or(0, |(_, ticks)| {
            item_use_common::ticks_left(lp.common.pl.use_duration, ticks)
        });
        self.end_use(lp, stack, hand, time_left);
    }
    /// [`Self::stop_using_item`] for a use in `hand` stopped with `time_left` ticks left.
    fn end_use(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        hand: Hand,
        time_left: i32,
    ) {
        lp.common.pl.using = None;
        lp.common.pl.use_start = Default::default();
        self.use_vibration(lp, stack, "minecraft:item_interact_finish");
        self.stopped_using(lp, stack, Some(self.own_entity_id(lp)), hand, time_left);
    }
    /// `IItemExtension.onStopUsing` of `stack`, its use by `entity` (a player's
    /// id or a mob's) in `hand` cleared `time_left` ticks before its end (0 for a
    /// finished use): only the parts of its item hear it.
    pub(in crate::game) fn stopped_using(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        time_left: i32,
    ) {
        if mod_api::__private::item_listens(mod_api::HookId::OnStopUsing, &stack.item) {
            self.native_on_stop_using(lp, stack, entity, hand, time_left);
        }
    }
    /// `ItemStack.causeUseVibration` for `stack` used by the player: the
    /// `event` game event (`ITEM_INTERACT_START` when the use begins,
    /// `ITEM_INTERACT_FINISH` when it ends) from the player, at its feet, when
    /// the stack's use effects ask for interaction vibrations (the default).
    pub(in crate::game) fn use_vibration(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        stack: &ItemStack,
        event: &'static str,
    ) {
        if !self.common.is_logical_server() || !self.use_vibrates(stack) {
            return;
        }
        let Some(p) = lp.common.pl.player.as_ref().map(|p| p.position) else {
            return;
        };
        let ctx = self.player_context(lp, None);
        self.post_game_event(lp, event, [p.x, p.y, p.z], ctx);
    }
}

impl crate::game::ServerGame<'_> {
    /// Whether the use effects of `stack` ask for interaction vibrations.
    pub(in crate::game::server_side) fn use_vibrates(&self, stack: &ItemStack) -> bool {
        item_use::interact_vibrations(
            stack,
            self.items().get(&stack.item).map(|i| i.interact_vibrations),
        )
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
use sunrise_gameplay_common::game::native_hooks::can_continue_using::GameHooks as _;
use sunrise_gameplay_common::game::native_hooks::on_stop_using::GameHooks as _;
use sunrise_gameplay_common::game::player_identity::PlayerIdentityGameExt1 as _;
