use sunrise_gameplay_common::game::lan_actions::guest_within_entity_range;

impl crate::game::ServerGame<'_> {
    /// `AbstractMountInventoryMenu.stillValid`: the mount is alive and the
    /// guest's eyes are within its live entity interaction range plus 4 of the
    /// mount's box (`Player.isWithinEntityInteractionRange(mount, 4.0)`).
    pub fn lan_mount_valid(&self, g: &sunrise_sim::lan::guest::Guest, mob: u32) -> bool {
        self.common
            .entities
            .mobs
            .iter()
            .find(|m| m.core.id == mob)
            .is_some_and(|m| {
                m.alive() && guest_within_entity_range(&self.live_guest_view(g), &m.bounds(), 4.0)
            })
    }
}
