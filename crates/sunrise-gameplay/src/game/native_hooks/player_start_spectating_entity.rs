/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// A server player started spectating `entity_id`, after their camera moved to it
    /// (`ServerPlayer.setCamera`) and their client was told. Server-side.
    pub(in crate::game) fn native_player_start_spectating_entity(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        name: &str,
        entity_id: i32,
    ) {
        self.fire_player_start_spectating_entity(lp, player, name, entity_id);
    }
}
