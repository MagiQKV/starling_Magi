use mod_api::EntityRef;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// `EntityTravelToDimensionEvent`: `entity` is about to travel to the level
    /// `dimension` because of `cause` (`nether_portal`, `end_portal`,
    /// `end_gateway` or `teleport`), before it moves. Set `cancel` to keep it
    /// where it is (`server_travel.rs`).
    pub(in crate::game) fn native_entity_travel_to_dimension(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        entity: EntityRef,
        dimension: &str,
        cause: &str,
        cancel: &mut bool,
    ) {
        self.fire_entity_travel_to_dimension(lp, entity, dimension, cause, cancel);
    }
}
