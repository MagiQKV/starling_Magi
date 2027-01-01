/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// The client accepted a play login and initialized its level and player
    /// identity (NeoForge's `ClientPlayerNetworkEvent.LoggingIn`). `player_id`
    /// is the server's entity ID. Client-side,
    /// once per connection, including single player.
    pub(in crate::game) fn native_client_player_logging_in(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        player_id: i32,
        uuid: u128,
    ) {
        self.fire_client_player_logging_in(lp, player_id, uuid);
    }
}
