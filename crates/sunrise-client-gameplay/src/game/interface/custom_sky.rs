//! Custom skies (`sunrise_client::custom_sky`, OptiFine's format): each frame, the layers of the
//! world's sky whose day, weather, biome and height hold at the camera, handed to the renderer,
//! which draws them over the vanilla sky. A pack without layers hands it none.
use super::*;
use sunrise_client::custom_sky::{Conditions, Weather};

/// The layers' eased brightness between frames, and when the last frame was.
#[derive(Default)]
pub(in crate::game) struct CustomSkyView {
    state: sunrise_client::custom_sky::State,
    last: Option<std::time::Instant>,
}

impl crate::game::ClientGame<'_> {
    /// Fills the renderer's custom sky layers for this frame; `camera` is the eye's position.
    /// Nothing for the title screen, the Nether (it has no sky) or a sky a shader pack draws.
    pub(in crate::game::client_side) fn custom_sky_frame(
        &mut self,
        lp: &mut crate::game::ClientTurn,
        camera: [f64; 3],
        sky: &sunrise_level::environment::Sky,
        (rain, thunder): (f32, f32),
        lightning: bool,
        title: bool,
    ) {
        let Some(mut draws) = self
            .client
            .renderer
            .0
            .as_mut()
            .map(|r| std::mem::take(r.custom_sky_draws()))
        else {
            return;
        };
        draws.clear();
        let world = match lp.common.lv.dim() {
            Dim::Overworld | Dim::Extra(_) => Some(0),
            Dim::End => Some(1),
            Dim::Nether => None,
        };
        let now = std::time::Instant::now();
        let seconds = self
            .client
            .custom_sky
            .last
            .replace(now)
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        if let Some(world) = world.filter(|&w| {
            !title && self.client.settings.sunrise.sky && self.client.client_pack.custom_sky.has(w)
        }) {
            let mut state = std::mem::take(&mut self.client.custom_sky.state);
            // Level.isThundering / isRaining.
            let weather = if thunder > 0.9 && rain > 0.2 {
                Weather::Thunder
            } else if rain > 0.2 {
                Weather::Rain
            } else {
                Weather::Clear
            };
            let conditions = Conditions {
                day_time: self.common.day_time(&lp.common.lv),
                weather,
                biome: self.biome_at(lp, camera),
                y: camera[1].floor() as i32,
            };
            self.client.client_pack.custom_sky.draws(
                world,
                &conditions,
                sky.sun_angle / 360.0,
                seconds,
                &mut state,
                &mut draws,
            );
            self.client.custom_sky.state = state;
        }
        if let Some(renderer) = self.client.renderer.0.as_mut() {
            *renderer.custom_sky_draws() = draws;
            // Custom lightmaps (OptiFine's format): the world and weather this frame's light
            // texture is for, only when the pack has some. The Nether has one too; another
            // world takes the Overworld's.
            if !title && renderer.has_custom_lightmap() {
                let world = match lp.common.lv.dim() {
                    Dim::Overworld | Dim::Extra(_) => 0,
                    Dim::Nether => -1,
                    Dim::End => 1,
                };
                renderer.set_lightmap_weather(sunrise_client::custom_lightmap::Weather {
                    world: Some(world),
                    rain,
                    thunder,
                    lightning,
                });
            }
        }
    }
}
