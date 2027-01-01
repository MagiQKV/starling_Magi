/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// NeoForge's `ClientPauseChangeEvent.Pre`: cancel a proposed pause change.
    pub(in crate::game) fn native_client_pause_change_pre(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        paused: bool,
        cancel: &mut bool,
    ) {
        self.fire_client_pause_change_pre(lp, paused, cancel);
    }
    /// NeoForge's `ClientPauseChangeEvent.Post`: the pause state changed.
    pub(in crate::game) fn native_client_pause_change_post(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        paused: bool,
    ) {
        self.fire_client_pause_change_post(lp, paused);
    }
}
