use crate::game::ServerGame;

impl ServerGame<'_> {
    pub fn put_equipment_modifiers(&mut self, lp: &mut crate::game::server_side::ServerTurn) {
        let mut applied = std::mem::take(&mut lp.pl.applied_modifiers);
        let ran = self.apply_equipment_modifiers_with(lp, &mut applied);
        lp.pl.applied_modifiers = applied;
        if !ran {
            return;
        }
        if let Some(player) = lp.common.pl.player.as_mut() {
            let _ = player.clamp_health_to_max();
        }
        self.apply_enchantment_attributes(lp);
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;
