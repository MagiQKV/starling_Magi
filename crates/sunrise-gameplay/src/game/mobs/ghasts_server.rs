use crate::game::ServerGame;
use sunrise_gameplay_common::game::item_abilities::ability;
use sunrise_sim::mobs::happy_ghast;
use sunrise_sim::store::key::EntityKey;

impl ServerGame<'_> {
    /// `HappyGhast.mobInteract`. Returns whether the click was used.
    pub fn interact_happy_ghast(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        key: EntityKey,
        item: &str,
    ) -> bool {
        let lv = &lp.common.lv;
        let Some(read) = sunrise_sim::mobs::mob_read(&lv.bodies.mobs, &lv.store, key) else {
            return false;
        };
        let (m, base) = (read.mob, read.base);
        let id = base.id.get();
        if !read.synced.alive() || Some(id) == self.server_acting_vehicle_id(lp) {
            return false;
        }
        if m.is_baby() {
            // Animal.mobInteract: food grows it up.
            return false;
        }
        let at = m.center(base).components();
        let pos = base.position();
        let harnessed = m.extra.body_id().is_some();
        let sneaking = self.server_acting_sneak(lp);
        // Equippable.equipOnInteract: a harness goes on a bare adult.
        if self.item_tagged("minecraft:harnesses", item) && !harnessed {
            let held = lp.common.pl.inventory[lp.common.pl.selected]
                .clone()
                .map(|mut stack| {
                    stack.count = 1;
                    stack
                });
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.set_body_stack(held);
            }
            self.server_play_sound("minecraft:entity.happy_ghast.equip", at, 1.0, 1.0);
            self.consume_held(lp);
            self.mob_equip_event(lp, id, [pos.x, pos.y, pos.z], true);
            return true;
        }
        // Equippable.canBeSheared: shears take the harness off again.
        if self.held_shears(lp, ability::SHEARS_REMOVE_ARMOR)
            && harnessed
            && !sneaking
            && let Some(harness) = lp
                .common
                .lv
                .bodies
                .mobs
                .get_mut(key)
                .and_then(|m| m.take_body_equipment())
        {
            self.server_play_sound("minecraft:entity.happy_ghast.unequip", at, 1.0, 1.0);
            self.spawn_item(lp, harness, at, [0.0, 0.2, 0.0], 10);
            self.damage_held_tool(lp);
            self.mob_equip_event(lp, id, [pos.x, pos.y, pos.z], false);
            return true;
        }
        if harnessed && !sneaking {
            // doPlayerRide: `startRiding` without `force` asks `canAddPassenger`, so a fifth rider is refused.
            let aboard = self.seated_passenger_count(lp, id);
            let refused = lp
                .common
                .lv
                .bodies
                .mobs
                .get(key)
                .is_some_and(|m| !sunrise_sim::mobs::riders::can_add_passenger(m, aboard));
            if refused || !self.native_may_board(lp, id) {
                return true;
            }
            self.break_leash(lp, id, true, false);
            let was_empty = aboard == 0;
            // addPassenger: the rider is not standing on top, so no still timeout.
            if let Some(m) = lp.common.lv.bodies.mobs.get_mut(key) {
                m.extra.counter = 0;
            }
            lp.common.pl.mount.reset_jump();
            if was_empty {
                let lv = &lp.common.lv;
                let down = lv
                    .bodies
                    .mobs
                    .get(key)
                    .zip(lv.store.base(key))
                    .map(|(m, base)| happy_ghast::goggles(true, m, base));
                if let Some(down) = down {
                    let _ = self.handle_mob_events(lp, vec![down]);
                }
            }
            self.start_riding(lp, id);
            return true;
        }
        false
    }
}

use sunrise_gameplay_common::game::creatures::ModGameExt1 as _;

use sunrise_gameplay_common::game::item_use_stacks::ItemUseStacksGameExt1 as _;
