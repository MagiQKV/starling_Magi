use crate::game::BlockEntityDraw;

/// The hook points. Each does nothing in Sunrise.
#[cfg(feature = "client")]
impl crate::game::ClientGame<'_> {
    /// Before this window's player's first-person `left` or right arm is
    /// drawn (`RenderArmEvent`, in `renderPlayerArm` and `renderMapHand`):
    /// the empty main hand's arm, and the arms under a held map, never while
    /// the player is invisible. `player` and `player_entity_id` are the
    /// local player's UUID and entity id. `draw`'s pose stack starts at the
    /// arm model's origin, in blocks, posed as vanilla's arm is (with any
    /// `native_render_hand`), lit with the light at the eyes; add
    /// geometry with `native_draw_cube`, `native_draw_quad`, `native_draw_block`
    /// and `native_draw_item`. Set `canceled` to leave out vanilla's arm;
    /// what the mods drew stays. Client-side.
    pub(in crate::game) fn native_render_arm(
        &self,
        lp: &crate::game::ClientTurn,
        player: u128,
        player_entity_id: i32,
        left: bool,
        draw: &mut BlockEntityDraw,
        canceled: &mut bool,
    ) {
        self.fire_render_arm(lp, player, player_entity_id, left, draw, canceled);
    }
}

#[cfg(all(test, feature = "client"))]
#[path = "render_arm_tests.rs"]
mod tests;
