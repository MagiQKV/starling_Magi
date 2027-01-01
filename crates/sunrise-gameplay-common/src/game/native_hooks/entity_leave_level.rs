pub trait GameHooks<'__sg>: crate::game::SideGame<'__sg> {
    /// An entity leaves `dimension` on either logical side (NeoForge's
    /// `EntityLeaveLevelEvent`, vanilla's `EntityCallbacks.onTrackingEnd`):
    /// on the server when an entity is removed or its chunk unloads; on the
    /// client when the client level stops tracking an entity (`RemoveEntities`,
    /// dimension change, or disconnect).
    fn native_entity_leave_level(
        &mut self,
        lp: &mut crate::game::Turn<Self::TurnSide>,
        dimension: &str,
        entity: u32,
        kind: &str,
    ) {
        crate::game::native_hooks::fire::FireHooks::fire_entity_leave_level(
            self, lp, dimension, entity, kind,
        );
    }
}
impl<'__sg, G: crate::game::SideGame<'__sg>> GameHooks<'__sg> for G {}
