//! Server-side sheep dyeing (`DyeItem.interactLivingEntity`).
use crate::game::ServerGame;
use sunrise_sim::store::key::EntityKey;
use {sunrise_sim::first_person_sim::Hand, sunrise_sim::mobs::sheep_dye};

impl ServerGame<'_> {
    /// `DyeItem.interactLivingEntity` on the server: applies wool dye, broadcasts the
    /// sound excluding the actor, and consumes the dye in survival.
    pub(in crate::game) fn server_interact_sheep_dye(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        hand: Hand,
    ) -> bool {
        let Some(mut stack) = self.with_hand(lp, hand, |g, lp| g.held(&lp.common).cloned()) else {
            return false;
        };
        let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) else {
            return false;
        };
        let Some(synced) = sunrise_sim::mobs::mob_synced_ref(&lp.common.lv.store, key) else {
            return false;
        };
        if !sheep_dye::interact(m, synced, &mut stack, false) {
            return false;
        }
        self.play_mob_bound_sound(lp, key, "minecraft:item.dye.use", 7, 1.0, 1.0, true);
        if !lp.common.pl.creative {
            self.with_hand(lp, hand, |g, lp| {
                g.consume_player_slot(lp, g.held_slot(&lp.common), 1)
            });
        }
        true
    }
}

use sunrise_gameplay_common::game::held_items::HeldItemsGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
