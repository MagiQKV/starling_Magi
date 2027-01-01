use crate::game::ServerGame;
use {
    sunrise_items::items::ItemStack, sunrise_sim::first_person_sim::Hand,
    sunrise_sim::first_person_sim::SwingAnimation, sunrise_sim::first_person_sim::swing_duration,
};

impl ServerGame<'_> {
    /// The item whose attack damage and speed modifiers the player has (`attack_item`).
    pub(in crate::game::server_side) fn attack_item_info(
        &self,
        lp: &crate::game::server_side::ServerTurn,
    ) -> Option<&sunrise_items::items::ItemInfo> {
        self.items().get(lp.pl.attack_item.as_deref()?)
    }
    /// Server-side `LivingEntity.swing` handler called via `side_ops::presentation`.
    pub(in crate::game) fn server_swing_hand(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        hand: Hand,
        animation: SwingAnimation,
    ) -> bool {
        if self.native_entity_swing_event(lp, hand) {
            return false;
        }
        let effects = &lp.common.pl.potion_effects;
        let dig_speed = effects
            .amplifier("haste")
            .max(effects.amplifier("conduit_power"));
        let fatigue = effects.amplifier("mining_fatigue");
        let duration = swing_duration(animation, dig_speed, fatigue);
        if lp.common.pl.swing.start_if_able(hand, animation, duration) {
            lp.common.pl.swings_started += 1;
        }
        true
    }
    /// A swing the clicker's client makes itself, so it goes to the others only.
    pub(in crate::game) fn note_predicted_swing(&mut self) {
        self.server.predicted_swings += 1;
    }
    /// A vanilla use the client predicts for its main hand only.
    pub(in crate::game::server_side) fn swing_arm_predicted_main(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
    ) {
        if self.common.hand == Hand::Main {
            self.swing_arm_predicted(lp);
        } else {
            self.swing_arm(lp);
        }
    }
    #[inline(always)]
    #[allow(dead_code)]
    pub(in crate::game) fn tick_hand_server(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        reset: bool,
        changed: bool,
        main: Option<&ItemStack>,
    ) {
        if reset {
            lp.pl.attack_ticks = 0;
        }
        if changed {
            self.apply_equipment(lp);
        }
        lp.pl.attack_item = main.map(|s| s.item.clone());
    }
}

use sunrise_gameplay_common::game::side_ops::presentation::PresentationSideGameExt as _;

use sunrise_gameplay_common::game::tables::GameItems as _;

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::native_hooks::item_attack::ItemAttackGameExt2 as _;
