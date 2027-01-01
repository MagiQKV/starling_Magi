pub use crate::game::server_side::players::PlayerRecord;

impl PlayerRecord {
    /// The guest's `Player.attackStrengthTicker` outside its turn.
    pub(in crate::game) fn attack_ticks(&self) -> i32 {
        self.server.attack_ticks
    }
    /// The main-hand item of the guest's last tick (`Game.attack_item`).
    pub(in crate::game) fn attack_item(&self) -> Option<&str> {
        self.server.attack_item.as_deref()
    }
    /// The item in use: its slot and for how many ticks.
    pub(in crate::game) fn using(&self) -> Option<(usize, u32)> {
        self.common.using
    }
    /// `LivingEntity.getUsedItemHand` of the item in use, none when none is.
    pub(in crate::game) fn used_hand(&self) -> Option<sunrise_sim::first_person_sim::Hand> {
        sunrise_gameplay_common::game::item_use_common::hand_of(self.common.using)
    }
    /// `LivingEntity.useItemRemaining` of the item in use, 0 when none is.
    pub(in crate::game) fn use_remaining(&self) -> i32 {
        sunrise_gameplay_common::game::item_use_common::remaining_of(
            self.common.using,
            self.common.use_duration,
        )
    }
    /// Sets `useItemRemaining`; false when no item is in use.
    pub(in crate::game) fn set_use_remaining(&mut self, remaining: i32) -> bool {
        sunrise_gameplay_common::game::item_use_common::set_remaining(
            self.common.using,
            &mut self.common.use_duration,
            remaining,
        )
    }
}

pub(in crate::game) struct ItemRules<'a>(
    pub(in crate::game) &'a sunrise_items::items::Items,
    pub(in crate::game) &'a sunrise_items::enchant::Enchantments,
    pub(in crate::game) Option<&'a dyn sunrise_sim::menu::SlotRules>,
    pub(in crate::game) Option<&'a sunrise_sim::menu::StackedOutcome>,
    pub(in crate::game) Vec<sunrise_level::containers::ModContainerInsertRule>,
);

impl Rules for ItemRules<'_> {
    fn items(&self) -> &sunrise_items::items::Items {
        self.0
    }
    fn enchantments(&self) -> &sunrise_items::enchant::Enchantments {
        self.1
    }
    fn max_stack(&self, item: &str) -> u32 {
        self.0.get(item).map_or(64, |i| i.max_stack)
    }
    fn slot_rules(&self) -> Option<&dyn sunrise_sim::menu::SlotRules> {
        self.2
    }
    fn stacked(&self) -> Option<&sunrise_sim::menu::StackedOutcome> {
        self.3
    }
    fn mod_container_insert_rule(
        &self,
        slot: usize,
        current: Option<&sunrise_items::items::ItemStack>,
        offered: &sunrise_items::items::ItemStack,
    ) -> bool {
        sunrise_level::containers::mod_container_insert_allowed(
            self.4.get(slot).copied().unwrap_or_default(),
            current,
            offered,
        )
    }
}

impl PlayerRecord {
    pub(in crate::game) fn decay_recipe_checks(&mut self) {
        self.server.recipe_checks = self.server.recipe_checks.saturating_sub(1);
    }
    /// A dig that ends without a break, an abort or a STOP from out of reach: the guest holds
    /// attack no more (`digging` is `as_player`'s left button and `tick_mining`'s `forced_hit`),
    /// while the clock `destroy_pos` names stays for the STOP that comes when the guest is back
    /// in reach (#4124).
    pub(in crate::game) fn dig_ended(&mut self) {
        self.server.digging = None;
        self.common.mining = None;
    }
    /// The `ServerPlayerGameMode.destroyProgressStart` a STOP on `pos` is measured from: the clock
    /// belongs to the block the START named (`destroyPos`), and only a START writes either, so a
    /// dig resumed after a fall still runs on the first START's ticks (#4124).
    pub(in crate::game) fn dig_start_for(&self, pos: [i32; 3]) -> Option<u64> {
        (self.server.destroy_pos == Some(pos)).then_some(self.server.dig_start)
    }
    /// The guest can make a recipe check if it has room in its burst budget.
    pub(in crate::game) fn recipe_check_available(&self) -> bool {
        self.server.recipe_checks < RECIPE_CHECK_LIMIT
    }
}

/// What `ServerPlayerGameMode.handleBlockBreakAction`'s STOP_DESTROY_BLOCK branch does with a
/// guest's STOP.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::game) enum StopDig {
    /// A block the last START did not name: the STOP is not this dig's.
    Other,
    /// Already broken, by the guest's own tick: only the crack goes.
    Gone,
    /// The dig the START counts is at least 70 % done: the block breaks outright.
    Break,
    /// Less than that: the server finishes it alone from that same START.
    Delay(u64),
}

/// The STOP branch's decision: a STOP is measured from the START that named its block
/// (`destroyPos`, which an abort or a STOP from out of reach leaves alone), whose ticks times
/// `getDestroyProgress` decide between the break and the delayed dig (#4124).
pub(in crate::game) fn stop_dig(
    play: &PlayerRecord,
    pos: [i32; 3],
    air: bool,
    ticks: u64,
    per_tick: f32,
) -> StopDig {
    match play.dig_start_for(pos) {
        None => StopDig::Other,
        Some(_) if air => StopDig::Gone,
        Some(start) if per_tick * (ticks - start + 1) as f32 >= 0.7 => StopDig::Break,
        Some(start) => StopDig::Delay(start),
    }
}

#[cfg(test)]
pub(in crate::game) mod recipe_check_budget_tests {
    use super::PlayerRecord;
    use sunrise_gameplay_common::game::lan_actions::RECIPE_CHECK_COST;

    #[test]
    fn ten_checks_at_once_then_one_each_tick() {
        let mut play = PlayerRecord::default();
        for _ in 0..10 {
            assert!(play.recipe_check_available());
            play.server.recipe_checks += RECIPE_CHECK_COST;
        }
        assert!(!play.recipe_check_available());
        for _ in 0..20 {
            play.decay_recipe_checks();
            assert!(play.recipe_check_available());
            play.server.recipe_checks += RECIPE_CHECK_COST;
            assert!(!play.recipe_check_available());
        }
        for _ in 0..20 {
            play.decay_recipe_checks();
        }
        assert_eq!(play.server.recipe_checks, 0);
    }
}
