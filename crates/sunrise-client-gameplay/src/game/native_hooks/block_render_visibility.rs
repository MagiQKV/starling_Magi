use sunrise_world::registry::BlockStateId;

/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Whether a mod hides `state` from the mesher (`hidden` starts false); asked once for every
    /// state at join and on `refresh_render_visibility`. Client-side.
    pub(in crate::game) fn native_block_render_visibility(
        &self,
        lp: &crate::game::ClientTurn,
        state: BlockStateId,
        hidden: &mut bool,
    ) {
        self.fire_block_render_visibility(lp, state, hidden);
    }
}
