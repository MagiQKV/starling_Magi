//! Save visibility while authoritative rows are lent out.

impl crate::game::ServerGame<'_> {
    /// `EnderDragon.kill` (`/kill`): removes the entity without hurting it; the fight's dragon ends the fight there and then, with no experience.
    pub fn kill_dragon(&mut self, lp: &mut crate::game::server_side::ServerTurn, id: u32) {
        let Some(key) = mod_api::EntityId::new(id)
            .and_then(|id| lp.common.lv.store.by_id(id))
            .and_then(|occupant| occupant.entity_key())
        else {
            return;
        };
        let Some(alive) = lp.common.lv.bodies.dragons.get(key).map(|d| d.alive()) else {
            return;
        };
        let Some(position) = lp.common.lv.store.base(key).map(|base| base.position()) else {
            return;
        };
        // Only the fight's own dragon (`dragonFight`) ends it.
        let fight = self.is_fight_dragon(lp);
        let _save_lease = sunrise_gameplay_common::game::transactions::SaveGateLease::enter();
        self.edit_server(lp)
            .remove(key, sunrise_sim::store::base::RemovalReason::Killed);
        lp.common
            .lv
            .bodies
            .remove(sunrise_sim::store::family::Family::Dragon, key);
        // remove, then gameEvent(ENTITY_DIE), before the fight hears of it.
        self.dragon_died_event(lp, id, position, alive);
        crate::game::record_departure!(
            lp.common.lv.dim(),
            id,
            "minecraft:ender_dragon",
            Some("killed")
        );
        if fight {
            self.dragon_killed(lp);
        }
    }
}
