use sunrise_core::nbt::Tag;

/// The hook points. Each does nothing in Sunrise.
impl crate::game::ServerGame<'_> {
    /// NeoForge's `CustomClickActionEvent`: a server player's client sent a `custom`
    /// click action (a dialog button or a text component's click event): its id and
    /// optional payload. Vanilla only logs it; set `cancel` to skip that. Only play-phase
    /// clicks are reported: one sent during configuration (no player yet) is not. The
    /// player is not swapped in. Server-side.
    pub(in crate::game) fn native_custom_click_action(
        &mut self,
        lp: &mut crate::game::server_side::ServerTurn,
        player: u128,
        player_entity_id: i32,
        name: &str,
        id: &str,
        payload: Option<&Tag>,
        cancel: &mut bool,
    ) {
        self.fire_custom_click_action(lp, player, player_entity_id, name, id, payload, cancel);
    }
}
