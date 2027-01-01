/// The hook point after the client replaces its player.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// After the client replaces its player on respawn or dimension change
    /// (NeoForge's `ClientPlayerNetworkEvent.Clone`). Client-side.
    pub(in crate::game) fn native_client_player_clone(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        old_id: i32,
        new_id: i32,
        uuid: u128,
        died: bool,
        dimension_changed: bool,
    ) {
        // The new LocalPlayer has no collision exclusions; a mod sets them again in the hook.
        if let Some(body) = lp.common.pl.player.as_mut() {
            body.collision_exclusions.clear();
        }

        // Starling: the new body's health is not compared with the old one's (pad.rs).
        self.pad_player_replaced();
        self.fire_client_player_clone(lp, old_id, new_id, uuid, died, dimension_changed);
    }
}
