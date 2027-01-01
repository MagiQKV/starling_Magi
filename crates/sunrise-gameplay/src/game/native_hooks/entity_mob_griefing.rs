use mod_api::EntityRef;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// `EntityMobGriefingEvent` (`EventHooks.canEntityGrief`): may `entity`
    /// change the world? `can_grief` starts as the `mob_griefing` rule.
    pub(in crate::game) fn native_entity_mob_griefing(
        &self,
        lp: &crate::game::server_side::ServerTurn,
        entity: EntityRef,
        can_grief: &mut bool,
    ) {
        self.fire_entity_mob_griefing(lp, entity, can_grief);
    }
}
