/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// A viewed level's sound reached this client (`viewed_level_sound`): where in the player's
    /// level it plays, if anywhere. Client-side.
    pub(in crate::game) fn native_viewed_level_sound(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        call: mod_api::__private::ViewedLevelSoundCall<'_>,
    ) {
        self.fire_viewed_level_sound(lp, call);
    }
}
