/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Override an entity's outline colour.
    pub(in crate::game) fn native_entity_outline(
        &self,
        lp: &crate::game::ClientTurn,
        entity_id: u32,
        kind: &str,
        outline: &mut Option<u32>,
    ) {
        self.fire_entity_outline(lp, entity_id, kind, outline);
    }
}
