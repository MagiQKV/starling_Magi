//! Sunrise's extras in the game (`docs/extras.md`).
//! Each hook does nothing while its extra is off and no mod uses it.

use super::Screen;
use std::time::Duration;
use sunrise_client::{
    extras::Corner,
    extras_hud::{self, Corners},
    hud::HudBatch,
};

#[derive(Default)]
pub(in crate::game) struct ExtrasState {
    /// Captured before pre listeners; shared by the draw and post listeners.
    pub(in crate::game) frame_partial_ticks: Option<(f32, f32)>,
}

impl crate::game::ClientGame<'_> {
    /// Once per frame: capture frame timing and dispatch frame preparation.
    pub fn extras_frame(&mut self, lp: &mut crate::game::ClientTurn, elapsed: Duration) {
        let (world_partial_tick, partial_tick) = self.frame_partial_ticks(lp);
        self.client.extras.frame_partial_ticks = Some((world_partial_tick, partial_tick));
        self.native_render_frame_pre(lp, elapsed, world_partial_tick, partial_tick);
        // A clear a mod asked for (in this frame's `RenderFrameEvent.Pre`, or after the last
        // frame was drawn) lands before this frame's particles are drawn, paused or not.
        self.apply_mod_particle_clear();
        self.recipes_received_now(lp);
    }
    /// The Sunrise hook layers (hidden with F1 by the caller).
    #[sunrise_mod_api_macros::replaceable]
    pub(in crate::game::client_side) fn draw_extras(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        batch: &mut HudBatch,
    ) {
        let mut corners = Corners::new(batch.width, batch.height, self.effect_rows_height(lp));
        // The layers crates registered (`sunrise_hooks::hud`): none, no canvas.
        let layers = sunrise_hooks::hud::engine::all();
        if !layers.is_empty() {
            let shown = Corner::ALL.map(|corner| !(self.client.debug && corner == Corner::TopLeft));
            extras_hud::draw_layers(layers, batch, &self.client.gui.atlas, &mut corners, shown);
        }
    }
    /// The height the status effect icons take at the top right
    /// (`Hud.extractEffects`: beneficial at y 1, harmful at y 26).
    pub(in crate::game::client_side) fn effect_rows_height(
        &self,
        lp: &crate::game::ClientTurn,
    ) -> f32 {
        let effects = &lp.common.pl.potion_effects.list;
        if effects.is_empty() || self.client.screen != Screen::Playing {
            return 0.0;
        }
        let harmful = effects.iter().any(|e| {
            sunrise_level::brewing::effect(e.id)
                .is_some_and(|d| d.category != sunrise_level::brewing::Category::Beneficial)
        });
        if harmful { 50.0 } else { 25.0 }
    }
}
