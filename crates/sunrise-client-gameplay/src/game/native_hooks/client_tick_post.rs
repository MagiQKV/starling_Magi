/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Once a client tick, after the window's tick ran (`ClientTickEvent.Post`).
    #[sunrise_mod_api_macros::replaceable]
    pub fn native_client_tick_post(&mut self, lp: &mut crate::game::ClientTurn) {
        self.fire_client_tick_post(lp);
    }
}
