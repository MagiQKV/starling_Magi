use crate::game::server_side::trading::mob_key;
use sunrise_gameplay_common::game::lan_actions::guest_within_entity_range;

impl crate::game::ServerGame<'_> {
    /// `AbstractMountInventoryMenu.stillValid`: the mount is alive and the
    /// guest's eyes are within its live entity interaction range plus 4 of the
    /// mount's box (`Player.isWithinEntityInteractionRange(mount, 4.0)`).
    pub fn lan_mount_valid(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        g: &sunrise_sim::lan::guest::Guest,
        mob: u32,
    ) -> bool {
        mob_key(lp, mob)
            .and_then(|key| {
                sunrise_sim::mobs::mob_read(&lp.common.lv.bodies.mobs, &lp.common.lv.store, key)
            })
            .is_some_and(|r| {
                !r.base.is_removed()
                    && r.synced.alive()
                    && guest_within_entity_range(
                        &self.live_guest_view(lp, g),
                        &r.mob.bounds(r.base),
                        4.0,
                    )
            })
    }
}
