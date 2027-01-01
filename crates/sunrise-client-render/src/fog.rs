//! `FogRenderer` and its fog environments (atmospheric with rain fog, water
//! with water vision, lava, powder snow, blindness), the camera fog type
//! (`Camera.getFluidInCamera`) and the fog colour (`computeFogColor`: sunrise
//! tint, sky-colour mix, void darkness, water-vision brightening).
use crate::{
    biome::Biomes,
    blocks::{BlockFacts, Fluid},
    camera::NearPlane,
    environment::Sky,
    world::World,
};
pub use mod_api::client::fog::{FogData, FogType};
use std::path::Path;
use sunrise_core::{
    jmath,
    random::{LegacyRandom, RandomSource},
};
use sunrise_world::{
    dimension_type::Skybox,
    fluid::{FluidHeightWorld, FluidState},
    registry::BlockStateId,
};

/// Per-biome water fog end multipliers (`visual/water_fog_end_distance`).
#[derive(Default)]
pub struct FogTables {
    water_fog_end: Vec<f32>,
}
impl FogTables {
    pub fn load(root: &Path, biomes: &Biomes) -> Self {
        let mut water_fog_end = vec![1.0; biomes.list.len()];
        for (name, &id) in &biomes.index {
            let path = root.join(format!(
                "data/minecraft/worldgen/biome/{}.json",
                name.trim_start_matches("minecraft:")
            ));
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                continue;
            };
            let v = &json["attributes"]["minecraft:visual/water_fog_end_distance"];
            if v["modifier"].as_str() == Some("multiply")
                && let (Some(f), Some(slot)) =
                    (v["argument"].as_f64(), water_fog_end.get_mut(id as usize))
            {
                *slot = f as f32;
            }
        }
        Self { water_fog_end }
    }
}

/// Fog state that evolves over time.
#[derive(Clone, Debug)]
pub struct FogState {
    /// `LocalPlayer.waterVisionTime` (0..600).
    pub water_vision_time: i32,
    /// `AtmosphericFogEnvironment.rainFogMultiplier`.
    pub rain_fog_multiplier: f32,
    /// `LightmapRenderStateExtractor.blockLightFlicker`.
    pub block_light_flicker: f32,
    /// `LightmapRenderStateExtractor.random`: `RandomSource.create()`.
    flicker_random: LegacyRandom,
}
impl Default for FogState {
    fn default() -> Self {
        Self {
            water_vision_time: 0,
            rain_fog_multiplier: 0.0,
            block_light_flicker: 0.0,
            flicker_random: crate::random_source::create(),
        }
    }
}
impl FogState {
    /// `LightmapRenderStateExtractor.tick`: the torch light flickers.
    pub fn tick_flicker(&mut self) {
        let r = &mut self.flicker_random;
        let (a, b, c, d) = (
            r.next_float(),
            r.next_float(),
            r.next_float(),
            r.next_float(),
        );
        self.block_light_flicker += (a - b) * c * d * 0.1;
        self.block_light_flicker *= 0.9;
    }
    /// `LocalPlayer.aiStep`: water vision ramps up while the eye is in water, ten times faster
    /// for a spectator.
    pub fn tick(&mut self, eye_in_water: bool, spectator: bool) {
        self.water_vision_time = if eye_in_water {
            (self.water_vision_time + if spectator { 10 } else { 1 }).min(600)
        } else {
            (self.water_vision_time - 10).max(0)
        };
    }
    /// `LocalPlayer.getWaterVision`.
    pub fn water_vision(&self, eye_in_water: bool) -> f32 {
        self.water_vision_over(eye_in_water, 600.0)
    }
    /// The water vision a pack's `water_fog_brightening_time` gives: vanilla's ramp over that
    /// many ticks, of the 600 the game counts (more never reaches full).
    pub fn water_vision_over(&self, eye_in_water: bool, ticks: f32) -> f32 {
        if !eye_in_water {
            return 0.0;
        }
        let t = self.water_vision_time as f32 * 600.0 / ticks;
        if t >= 600.0 {
            return 1.0;
        }
        let a = (t / 100.0).clamp(0.0, 1.0);
        let b = if t < 100.0 {
            0.0
        } else {
            ((t - 100.0) / 500.0).clamp(0.0, 1.0)
        };
        a * 0.6 + b * 0.399_999_98
    }
}

/// `FluidState.getHeightForCamera`, reading each block's state through `block`.
fn camera_fluid_height(
    block: &impl Fn([i32; 3]) -> BlockStateId,
    facts: &BlockFacts,
    b: [i32; 3],
) -> Option<(Fluid, f64)> {
    let s = facts.get(block(b));
    if s.fluid == Fluid::None {
        return None;
    }
    let above = facts.get(block([b[0], b[1] + 1, b[2]]));
    let source = s.fluid_level >= 8 && !s.fluid_falling;
    let height = if (source && above.full_collision) || above.fluid == s.fluid {
        1.0
    } else {
        f64::from(s.fluid_level) / 9.0
    };
    Some((s.fluid, height))
}
/// `Camera.getFluidInCamera`: water at the camera, then lava or powder snow
/// at the near plane's centre and corners. `seen` answers, for the state at each block read,
/// the state the camera sees there (`IBlockStateExtension.getStateAtViewpoint`); the fluid and
/// powder snow tests read the answer.
#[sunrise_mod_api_macros::replaceable]
pub fn fog_type(
    world: &World,
    facts: &BlockFacts,
    camera: [f64; 3],
    near: &NearPlane,
    seen: &dyn Fn(BlockStateId, [i32; 3]) -> BlockStateId,
) -> FogType {
    let block = |b: [i32; 3]| seen(world.block(b[0], b[1], b[2]), b);
    camera_fog_type(
        camera,
        near,
        |b| camera_fluid_height(&block, facts, b),
        |b| &*facts.get(block(b)).name == "minecraft:powder_snow",
    )
}
/// The raw state of the camera's own block as [`fog_type`] reads it in a frame, kept on its way
/// to `seen` and so before any `IBlockStateExtension.getStateAtViewpoint` substitution: the mod
/// fluid test ([`camera_mod_fluid`]) reads `Level.getFluidState` there, the raw state, and with
/// this sample reads that block no second time. Only the camera's block is kept: the near
/// plane's points [`fog_type`] reads for lava and powder snow are other tests.
pub struct CameraBlockSample {
    block: [i32; 3],
    state: std::cell::Cell<Option<BlockStateId>>,
}
impl CameraBlockSample {
    /// An empty sample for the camera at `camera`.
    pub fn new(camera: [f64; 3]) -> Self {
        Self {
            block: camera.map(|c| c.floor() as i32),
            state: std::cell::Cell::new(None),
        }
    }
    /// Keeps `state`, read at `at`, when `at` is the camera's block.
    #[inline(always)]
    pub fn record(&self, state: BlockStateId, at: [i32; 3]) {
        if at == self.block {
            self.state.set(Some(state));
        }
    }
    /// The camera block's raw state, if a read kept it.
    pub fn state(&self) -> Option<BlockStateId> {
        self.state.get()
    }
}
/// The mod fluid whose surface the camera at `at` is below ([`mod_fluid_at`]), from the raw
/// state `sample` kept of the camera's block, or read through `block` when no read kept it (a
/// replaced [`fog_type`] that reads no block). `fluid` answers a state's fluid. Water, lava and
/// a block with no fluid read nothing more; a mod fluid reads the block above for its height.
pub fn camera_mod_fluid(
    at: [f64; 3],
    sample: &CameraBlockSample,
    block: impl Fn([i32; 3]) -> BlockStateId,
    fluid: impl Fn(BlockStateId) -> FluidState,
) -> Option<sunrise_world::fluid::ModFluid> {
    let state = sample.state().unwrap_or_else(|| block(sample.block));
    mod_fluid_at(at, fluid(state), |p| fluid(block(p)))
}
/// The mod fluid whose surface `at` is below, as NeoForge reads the fluid a camera is in for
/// `IClientFluidTypeExtensions.modifyFogColor` and `modifyFogRender`: `camera`, the fluid in
/// `at`'s block, with `at`'s Y under the block's Y plus `FluidState.getHeight` there, that sum
/// taken in single precision as `(float) pos.getY() + getHeight(...)` is. `fluid` answers the
/// fluid state of the block above, the only other block `getHeight` reads. Water and lava
/// answer none, reading nothing: their looks are vanilla's.
pub fn mod_fluid_at(
    at: [f64; 3],
    camera: FluidState,
    fluid: impl Fn([i32; 3]) -> FluidState,
) -> Option<sunrise_world::fluid::ModFluid> {
    /// The blocks `FluidState.getHeight` reads: the fluid above decides; sturdiness does not.
    struct Column<F>(F);
    impl<F: Fn([i32; 3]) -> FluidState> FluidHeightWorld for Column<F> {
        type Error = std::convert::Infallible;
        fn fluid(&mut self, position: [i32; 3]) -> Result<FluidState, Self::Error> {
            Ok((self.0)(position))
        }
        fn sturdy_down(&mut self, _: [i32; 3]) -> Result<bool, Self::Error> {
            Ok(false)
        }
    }
    let mod_fluid = camera.kind().mod_fluid()?;
    let b = at.map(|c| c.floor() as i32);
    let height = camera
        .height_at(&mut Column(&fluid), b)
        .unwrap_or_else(|never| match never {});
    (at[1] < f64::from(b[1] as f32 + height)).then_some(mod_fluid)
}
/// `fog_type` over a block lookup: the fluid and its camera height, and
/// whether the block is powder snow.
fn camera_fog_type(
    camera: [f64; 3],
    near: &NearPlane,
    fluid: impl Fn([i32; 3]) -> Option<(Fluid, f64)>,
    powder_snow: impl Fn([i32; 3]) -> bool,
) -> FogType {
    let block = |p: [f64; 3]| {
        [
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        ]
    };
    let b = block(camera);
    if let Some((Fluid::Water, h)) = fluid(b)
        && camera[1] < f64::from(b[1]) + h
    {
        return FogType::Water;
    }
    for point in near.points() {
        let p: [f64; 3] = std::array::from_fn(|i| camera[i] + point[i]);
        let b = block(p);
        match fluid(b) {
            Some((Fluid::Lava, h)) if p[1] <= f64::from(b[1]) + h => return FogType::Lava,
            Some((Fluid::Lava, _)) => {}
            _ if powder_snow(b) => return FogType::PowderSnow,
            _ => {}
        }
    }
    FogType::Atmospheric
}

/// Everything `FogRenderer.setupFog` reads for one frame.
pub struct FogInputs<'a> {
    pub fog_type: FogType,
    pub sky: &'a Sky,
    /// Biome water fog colour (`visual/water_fog_color`).
    pub water_fog_color: [f32; 3],
    pub biome: u16,
    pub render_distance_chunks: i32,
    /// Extend ordinary Overworld atmosphere for terrain beyond vanilla's range (Sunrise Extras).
    pub distant_terrain: bool,
    /// The Cloud Distance option, in chunks.
    pub cloud_range_chunks: i32,
    pub camera_y: f64,
    pub min_y: i32,
    /// Flat worlds use a 1-block void darkness range.
    pub flat: bool,
    pub forward: [f32; 3],
    pub rain: f32,
    pub thunder: f32,
    /// Blindness: (remaining duration ticks, infinite).
    pub blindness: Option<(i32, bool)>,
    /// The darkness effect's blend factor, while the effect is on.
    pub darkness: Option<f32>,
    /// `GameRenderer.bossOverlayWorldDarkening`: a wither's bar dims the fog.
    pub darken_world: f32,
    /// `BossHealthOverlay.shouldCreateWorldFog`: a boss bar with
    /// `createWorldFog` is shown (the Ender Dragon's).
    pub boss_world_fog: bool,
    /// The camera entity is a spectator (`LavaFogEnvironment`).
    pub spectator: bool,
    /// The camera entity has Fire Resistance (`LavaFogEnvironment`).
    pub fire_resistance: bool,
    /// A camera following another entity uses full water vision instead of the local player's ramp.
    pub full_water_vision: bool,
    /// `GameRenderer.nightVisionScale` while Night Vision is on without
    /// Darkness, else 0 (`FogRenderer.computeFogColor`'s brightenFactor).
    pub night_vision: f32,
    /// The packs' `environment` fog settings (Polytone's).
    pub environment: crate::pack_palette::Environment,
    /// The packs' fluid modifiers' fog.
    pub fluid_fog: crate::pack_palette::FluidFogs,
}

/// `FogRenderer.setupFog` + `computeFogColor`.
pub fn setup_fog(tables: &FogTables, state: &FogState, input: &FogInputs) -> FogData {
    let rd = input.render_distance_chunks as f32 * 16.0;
    let sky = input.sky;
    let eye_in_water = input.fog_type == FogType::Water;
    let water_vision = if input.full_water_vision && eye_in_water {
        1.0
    } else {
        state.water_vision(eye_in_water)
    };
    // Base colour of the applicable environment.
    let mut color = match input.fog_type {
        FogType::Lava => rgb(0x99_1A00),
        FogType::PowderSnow => rgb(input.environment.powder_snow_fog.unwrap_or(0x9F_BACC)),
        FogType::Water => input.water_fog_color,
        FogType::Atmospheric => {
            // AtmosphericFogEnvironment.getBaseColor reads attributes even when no sky is drawn.
            let mut fog = sky.fog_color;
            if input.render_distance_chunks >= 4 {
                use sunrise_core::geometry::trig::{DEG_TO_RAD, Mth};
                let sun_x = if (sky.sun_angle * DEG_TO_RAD).msin() > 0.0 {
                    -1.0
                } else {
                    1.0
                };
                let looking = input.forward[0] * sun_x;
                let alpha = sky.sunrise_color[3];
                if looking > 0.0 && alpha > 0.0 {
                    let t = looking * alpha;
                    fog = std::array::from_fn(|i| fog[i] + (sky.sunrise_color[i] - fog[i]) * t);
                }
            }
            let mut sky_color = sky.sky_color;
            if input.rain > 0.0 {
                let m = 1.0 - input.rain * 0.5;
                let mb = 1.0 - input.rain * 0.4;
                sky_color = [sky_color[0] * m, sky_color[1] * m, sky_color[2] * mb];
            }
            if input.thunder > 0.0 {
                let m = 1.0 - input.thunder * 0.5;
                sky_color = sky_color.map(|c| c * m);
            }
            let sky_fog_end =
                jmath::min_f32(sky.sky_fog_end / 16.0, input.render_distance_chunks as f32);
            let mix = 0.25 + (sky_fog_end / 32.0).clamp(0.0, 1.0) * 0.75;
            let mix = 1.0 - jmath::pow(f64::from(mix), 0.25) as f32;
            std::array::from_fn(|i| fog[i] + (sky_color[i] - fog[i]) * mix)
        }
    };
    // Void darkness and blindness.
    let range = if input.flat { 1.0 } else { 32.0 };
    let mut darkness =
        ((range + input.min_y as f32 - input.camera_y as f32) / range).clamp(0.0, 1.0);
    if let Some((duration, infinite)) = input.blindness {
        darkness = if !infinite && duration < 20 {
            darkness.max(duration as f32 / 20.0)
        } else {
            1.0
        };
    } else if let Some(blend) = input.darkness {
        // DarknessFogEnvironment.getModifiedDarkness.
        darkness = darkness.max(blend);
    }
    if darkness > 0.0 && !matches!(input.fog_type, FogType::Lava | FogType::PowderSnow) {
        let brightness = (1.0 - darkness) * (1.0 - darkness);
        color = color.map(|c| c * brightness);
    }
    // FogRenderer.computeFogColor: a boss bar's world darkening.
    if input.darken_world > 0.0 {
        let t = input.darken_world;
        color[0] += (color[0] * 0.7 - color[0]) * t;
        color[1] += (color[1] * 0.6 - color[1]) * t;
        color[2] += (color[2] * 0.6 - color[2]) * t;
    }
    let env = &input.environment;
    let brighten = if eye_in_water && input.full_water_vision {
        water_vision
    } else if eye_in_water {
        state.water_vision_over(true, env.water_fog_brightening_time) * env.water_fog_brightening
    } else {
        input.night_vision
    };
    if color.iter().all(|&c| c != 0.0) {
        let scale = 1.0 / color[0].max(color[1]).max(color[2]);
        color = color.map(|c| c + (c * scale - c) * brighten);
    }
    let mut fog = FogData {
        color: [color[0], color[1], color[2], 1.0],
        environmental_start: 0.0,
        environmental_end: 1024.0,
        render_distance_start: 0.0,
        render_distance_end: rd,
        sky_end: rd,
        cloud_end: 2048.0,
    };
    match input.fog_type {
        FogType::Lava => {
            // LavaFogEnvironment.setupFog.
            (fog.environmental_start, fog.environmental_end) = if input.spectator {
                (-8.0, rd * 0.5)
            } else if input.fire_resistance {
                (0.0, 5.0)
            } else {
                (0.25, 1.0)
            };
            fog.sky_end = fog.environmental_end;
            fog.cloud_end = fog.environmental_end;
        }
        FogType::PowderSnow => {
            // PowderedSnowFogEnvironment.setupFog.
            (fog.environmental_start, fog.environmental_end) = if input.spectator {
                (-8.0, rd * 0.5)
            } else {
                (0.0, 2.0)
            };
            fog.sky_end = fog.environmental_end;
            fog.cloud_end = fog.environmental_end;
        }
        _ if input.blindness.is_some() => {
            let (duration, infinite) = input.blindness.unwrap_or((0, true));
            let end = env.blindness_fog_distance;
            let distance = if infinite {
                end
            } else {
                rd + (end - rd) * (duration as f32 / 20.0).min(1.0)
            };
            fog.environmental_start = distance * 0.25;
            fog.environmental_end = distance;
            fog.sky_end = distance * 0.8;
            fog.cloud_end = distance * 0.8;
        }
        _ if input.darkness.is_some() => {
            // DarknessFogEnvironment.setupFog: closing in to 15 blocks.
            let blend = input.darkness.unwrap_or(0.0);
            let distance = rd + (env.darkness_fog_distance - rd) * blend;
            fog.environmental_start = distance * 0.75;
            fog.environmental_end = distance;
            fog.sky_end = distance;
            fog.cloud_end = distance;
        }
        FogType::Water => {
            fog.environmental_start = -8.0;
            let factor = tables
                .water_fog_end
                .get(input.biome as usize)
                .copied()
                .unwrap_or(1.0);
            fog.environmental_end = 96.0 * factor * water_vision.max(0.25);
            fog.sky_end = fog.environmental_end;
            fog.cloud_end = fog.environmental_end;
        }
        FogType::Atmospheric => {
            fog.environmental_start = sky.fog_start + -160.0 * state.rain_fog_multiplier;
            let min_end = sky.fog_end.min(96.0);
            fog.environmental_end = min_end.max(sky.fog_end + -256.0 * state.rain_fog_multiplier);
            fog.sky_end = jmath::min_f32(rd, sky.sky_fog_end);
            fog.cloud_end = ((input.cloud_range_chunks * 16) as f32).min(sky.cloud_fog_end);
            if input.boss_world_fog {
                fog.environmental_start = fog.environmental_start.min(10.0);
                fog.environmental_end = fog.environmental_end.min(env.boss_fog_distance);
                fog.sky_end = fog.environmental_end;
                fog.cloud_end = fog.environmental_end;
            }
        }
    }
    // A pack's fluid modifier over its fluid's fog, after everything else (wiki "Custom Colors").
    let fluid = match input.fog_type {
        FogType::Lava => input.fluid_fog.lava,
        FogType::Water if input.blindness.is_none() && input.darkness.is_none() => {
            input.fluid_fog.water
        }
        _ => None,
    };
    if let Some(f) = fluid {
        if let Some(rgb) = f.color {
            let [r, g, b] = self::rgb(rgb);
            fog.color = [r, g, b, 1.0];
        }
        let end = fog.environmental_end * f.radius;
        let start = end - (end - fog.environmental_start * f.radius) * f.fade;
        (fog.environmental_start, fog.environmental_end) = (start, end);
        (fog.sky_end, fog.cloud_end) = (end, end);
    }
    let span = (rd / 10.0).clamp(4.0, 64.0);
    fog.render_distance_start = rd - span;
    fog.render_distance_end = rd;
    if input.distant_terrain
        && input.fog_type == FogType::Atmospheric
        && input.blindness.is_none()
        && input.darkness.is_none()
        && !input.boss_world_fog
        && sky.fog_end >= 1024.0
    {
        let scale = (rd / 1024.0).max(1.0);
        fog.environmental_start *= scale;
        fog.environmental_end *= scale;
    }
    fog
}
/// Sunrise's Fog option turned off (`sunrise-graphics.txt` `fog:false`):
/// no distance fog, in any dimension: the dimension's and biome's own fog
/// (`visual/fog_start_distance`, `fog_end_distance`: the Nether's ends at 96
/// blocks) and the render-distance fog. The fog of the fluid or powder snow
/// the camera is in, blindness, darkness and a boss's world fog keep their
/// limits. Vanilla has no such option.
pub fn clear_distance_fog(fog: &mut FogData, input: &FogInputs) {
    if input.fog_type == FogType::Atmospheric
        && input.darkness.is_none()
        && !input.boss_world_fog
        && input.blindness.is_none()
    {
        (fog.render_distance_start, fog.render_distance_end) = (1e9, 2e9);
        (fog.environmental_start, fog.environmental_end) = (1e9, 2e9);
    }
}
/// What `AtmosphericFogEnvironment.updateRainFogState` eases the rain fog toward: the rain, where
/// the sky reaches the eye, halved in a biome without precipitation.
pub fn rain_fog_target(rain: f32, sky_light: u8, biome_rains: bool) -> f32 {
    let sky = ((f32::from(sky_light) - 8.0) / 7.0).clamp(0.0, 1.0);
    rain * sky * if biome_rains { 1.0 } else { 0.5 }
}
/// `LevelRenderer.addSkyPass`: the logical sky pass, before drawing policy such as boss fog
/// or Sunrise's sky setting. NeoForge posts `RenderLevelStageEvent.AfterSky` inside this pass.
pub fn sky_pass_present(fog_type: FogType, effect_blocks_sky: bool, skybox: Skybox) -> bool {
    skybox != Skybox::None && !camera_blocks_sky(fog_type, effect_blocks_sky)
}

fn camera_blocks_sky(fog_type: FogType, effect_blocks_sky: bool) -> bool {
    matches!(fog_type, FogType::Lava | FogType::PowderSnow) || effect_blocks_sky
}

/// Whether to suppress the engine's sky drawing: the camera can block it, and
/// `GameRenderer.renderLevel` also suppresses it under a boss bar's world fog.
pub fn sky_pass_skipped(fog_type: FogType, effect_blocks_sky: bool, boss_world_fog: bool) -> bool {
    camera_blocks_sky(fog_type, effect_blocks_sky) || boss_world_fog
}
/// `AtmosphericFogEnvironment.updateRainFogState`.
pub fn update_rain_fog(
    state: &mut FogState,
    rain: f32,
    sky_light: u8,
    biome_rains: bool,
    delta_ticks: f32,
) {
    let target = rain_fog_target(rain, sky_light, biome_rains);
    state.rain_fog_multiplier += (target - state.rain_fog_multiplier) * delta_ticks * 0.2;
}
/// The rain fog at its target at once: a frozen world under `SUNRISE_STILL`, where the rain sits
/// at its level and easing would wait for ticks that do not come.
pub fn settle_rain_fog(state: &mut FogState, rain: f32, sky_light: u8, biome_rains: bool) {
    state.rain_fog_multiplier = rain_fog_target(rain, sky_light, biome_rains);
}
fn rgb(c: u32) -> [f32; 3] {
    [
        (c >> 16 & 255) as f32 / 255.0,
        (c >> 8 & 255) as f32 / 255.0,
        (c & 255) as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inputs(sky: &Sky) -> FogInputs<'_> {
        FogInputs {
            fog_type: FogType::Atmospheric,
            sky,
            water_fog_color: [0.0, 0.0, 0.2],
            biome: 0,
            render_distance_chunks: 12,
            distant_terrain: false,
            cloud_range_chunks: 128,
            camera_y: 70.0,
            min_y: -64,
            flat: false,
            forward: [0.0, 0.0, 1.0],
            rain: 0.0,
            thunder: 0.0,
            blindness: None,
            darkness: None,
            darken_world: 0.0,
            boss_world_fog: false,
            spectator: false,
            fire_resistance: false,
            full_water_vision: false,
            night_vision: 0.0,
            environment: Default::default(),
            fluid_fog: Default::default(),
        }
    }
    #[test]
    fn atmospheric_sky_fog_distance_propagates_nan() {
        let sky = Sky {
            fog_color: [0.2, 0.3, 0.5],
            sky_color: [0.8, 0.7, 0.5],
            sky_fog_end: f32::NAN,
            ..Sky::default()
        };
        let fog = setup_fog(&FogTables::default(), &FogState::default(), &inputs(&sky));
        assert!(fog.color[..3].iter().all(|channel| channel.is_nan()));
        assert!(fog.sky_end.is_nan());
    }

    #[test]
    fn lava_fog_starts_when_a_near_plane_corner_dips_under_the_surface() {
        // Flowing lava (amount 4) on y 64: the camera sees its surface at 64 + 4/9.
        let surface = 64.0 + 4.0 / 9.0;
        let fluid = |b: [i32; 3]| (b[1] == 64).then_some((Fluid::Lava, 4.0 / 9.0));
        let fog = |y: f64, pitch: f32| {
            let mut camera = crate::camera::Camera::default();
            camera.set_rotation(0.0, pitch);
            let near = camera.near_plane(70.0, 1600.0, 900.0);
            camera_fog_type([0.5, y, 0.5], &near, fluid, |_| false)
        };
        // Looking level, the near plane reaches tan(35 degrees) * 0.05 = 0.035 below the eye.
        assert_eq!(fog(surface + 0.02, 0.0), FogType::Lava);
        assert_eq!(fog(surface + 0.05, 0.0), FogType::Atmospheric);
        // The eye itself is not tested: looking up, the whole plane is above it.
        assert_eq!(fog(surface - 0.01, -90.0), FogType::Atmospheric);
    }
    #[test]
    fn logical_sky_pass_matches_the_camera_and_dimension_gate() {
        use FogType::*;
        for (fog, effect_blocks_sky, skybox, pass) in [
            (Atmospheric, false, Skybox::Overworld, true),
            (Water, false, Skybox::End, true),
            (Atmospheric, false, Skybox::None, false),
            (Lava, false, Skybox::Overworld, false),
            (PowderSnow, false, Skybox::End, false),
            (Atmospheric, true, Skybox::Overworld, false),
        ] {
            assert_eq!(sky_pass_present(fog, effect_blocks_sky, skybox), pass);
        }
    }
    #[test]
    fn the_dragon_fights_world_fog_leaves_out_the_sky() {
        use FogType::*;
        // GameRenderer.renderLevel: no sky pass under a createWorldFog boss bar, in clear air
        // as in water.
        assert!(sky_pass_skipped(Atmospheric, false, true));
        assert!(sky_pass_skipped(Water, false, true));
        // LevelRenderer.addSkyPass's own conditions.
        assert!(sky_pass_skipped(Lava, false, false));
        assert!(sky_pass_skipped(PowderSnow, false, false));
        assert!(sky_pass_skipped(Atmospheric, true, false));
        assert!(!sky_pass_skipped(Atmospheric, false, false));
        assert!(!sky_pass_skipped(Water, false, false));
    }
    #[test]
    fn boss_world_fog_closes_in() {
        // AtmosphericFogEnvironment.setupFog under a createWorldFog boss bar.
        let sky = Sky {
            fog_end: 1024.0,
            cloud_fog_end: 2048.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        input.boss_world_fog = true;
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(
            (fog.environmental_start, fog.environmental_end),
            (0.0, 96.0)
        );
        assert_eq!((fog.sky_end, fog.cloud_end), (96.0, 96.0));
        // Under water the water environment applies instead.
        input.fog_type = FogType::Water;
        let water = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(water.environmental_start, -8.0);
    }
    #[test]
    fn fog_off_clears_the_nether_fog_too() {
        // The Nether's visual/fog_start_distance and fog_end_distance (10, 96)
        // end before the render distance; the Fog option still clears them.
        let nether = Sky {
            fog_start: 10.0,
            fog_end: 96.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let input = inputs(&nether);
        let mut fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(fog.environmental_end, 96.0);
        clear_distance_fog(&mut fog, &input);
        assert!(fog.environmental_start >= 1e9 && fog.render_distance_start >= 1e9);
    }
    #[test]
    fn a_packs_environment_moves_effect_fog_and_its_colours() {
        let sky = Sky {
            fog_start: 10.0,
            fog_end: 96.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let environment = crate::pack_palette::Environment {
            powder_snow_fog: Some(0xFF0000),
            blindness_fog_distance: 40.0,
            water_fog_brightening: 0.0,
            ..Default::default()
        };
        let mut input = inputs(&sky);
        input.blindness = Some((-1, true));
        input.environment = environment;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).environmental_end,
            40.0
        );
        input.blindness = None;
        input.fog_type = FogType::PowderSnow;
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(fog.color, [1.0, 0.0, 0.0, 1.0]);
        // Under water for the full 600 ticks: vanilla washes the fog out to a full channel; a
        // brightening of 0 keeps the colour given.
        let mut state = FogState::default();
        for _ in 0..600 {
            state.tick(true, false);
        }
        input.fog_type = FogType::Water;
        input.water_fog_color = [0.1, 0.2, 0.4];
        let washed = setup_fog(&tables, &state, &inputs_with(&input, Default::default())).color;
        assert_eq!(washed[2], 1.0);
        let kept = setup_fog(&tables, &state, &input).color;
        assert_eq!(&kept[..3], &[0.1, 0.2, 0.4]);
    }
    #[test]
    fn a_fluid_modifier_scales_and_colours_its_fog_last() {
        let sky = Sky {
            fog_start: 10.0,
            fog_end: 96.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        input.fog_type = FogType::Lava;
        input.fire_resistance = true;
        let vanilla = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(
            (vanilla.environmental_start, vanilla.environmental_end),
            (0.0, 5.0)
        );
        input.fluid_fog.lava = Some(crate::pack_palette::FluidFog {
            color: Some(0x00FF00),
            radius: 2.0,
            fade: 0.5,
        });
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(fog.color, [0.0, 1.0, 0.0, 1.0]);
        // The end doubles; half the fade from 0 to 10 starts it at 5.
        assert_eq!(
            (fog.environmental_start, fog.environmental_end),
            (5.0, 10.0)
        );
        assert_eq!((fog.sky_end, fog.cloud_end), (10.0, 10.0));
    }
    fn inputs_with<'a>(
        input: &FogInputs<'a>,
        environment: crate::pack_palette::Environment,
    ) -> FogInputs<'a> {
        FogInputs {
            environment,
            ..*input
        }
    }
    #[test]
    fn fog_off_keeps_fluid_and_effect_fog() {
        let sky = Sky {
            fog_start: 10.0,
            fog_end: 96.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let kept = |input: &FogInputs| {
            let mut fog = setup_fog(&tables, &FogState::default(), input);
            let before = fog;
            clear_distance_fog(&mut fog, input);
            fog == before
        };
        for fog_type in [FogType::Lava, FogType::PowderSnow, FogType::Water] {
            let mut input = inputs(&sky);
            input.fog_type = fog_type;
            assert!(kept(&input), "{fog_type:?}");
        }
        let mut input = inputs(&sky);
        input.blindness = Some((100, false));
        assert!(kept(&input));
        let mut input = inputs(&sky);
        input.darkness = Some(0.5);
        assert!(kept(&input));
        let mut input = inputs(&sky);
        input.boss_world_fog = true;
        assert!(kept(&input));
    }
    #[test]
    fn boss_darkening_dims_fog_color() {
        // FogRenderer.computeFogColor: lerp toward 70/60/60% of each channel.
        let sky = Sky {
            fog_color: [1.0, 1.0, 1.0],
            sky_color: [1.0, 1.0, 1.0],
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        input.darken_world = 1.0;
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert!((fog.color[0] - 0.7).abs() < 1.0e-5);
        assert!((fog.color[1] - 0.6).abs() < 1.0e-5);
        assert!((fog.color[2] - 0.6).abs() < 1.0e-5);
    }
    #[test]
    fn void_darkness_starts_32_above_the_floor() {
        let sky = Sky {
            fog_end: 1024.0,
            fog_color: [0.5; 3],
            sky_color: [0.5; 3],
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        // The End's floor is y 0: y 16 is halfway into the darkness.
        input.min_y = 0;
        input.camera_y = 16.0;
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(fog.color[0], 0.5 * 0.25);
        input.camera_y = 32.0;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).color[0],
            0.5
        );
    }
    #[test]
    fn render_distance_fog_span() {
        let sky = Sky {
            fog_end: 1024.0,
            sky_fog_end: 512.0,
            fog_color: [0.5; 3],
            sky_color: [0.5; 3],
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let fog = setup_fog(&tables, &FogState::default(), &inputs(&sky));
        // 12 chunks = 192 blocks, span clamp(19.2, 4, 64).
        assert!((fog.render_distance_start - (192.0 - 19.2)).abs() < 1e-4);
        assert_eq!(fog.render_distance_end, 192.0);
        assert_eq!(fog.sky_end, 192.0);
    }
    #[test]
    fn distant_atmosphere_extends_without_extending_environmental_overrides() {
        let sky = Sky {
            fog_end: 1024.,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.],
        };
        let mut input = inputs(&sky);
        input.render_distance_chunks = 1024;
        input.distant_terrain = true;
        let fog = setup_fog(&tables, &FogState::default(), &input);
        assert_eq!(fog.environmental_end, 16384.);
        input.fog_type = FogType::Water;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).environmental_end,
            24.
        );
        input.fog_type = FogType::Atmospheric;
        input.darkness = Some(1.);
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).environmental_end,
            15.
        );
        input.darkness = None;
        input.boss_world_fog = true;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).environmental_end,
            96.
        );
    }
    #[test]
    fn cloud_fog_ends_at_the_cloud_distance() {
        let sky = Sky {
            fog_end: 1024.0,
            cloud_fog_end: 2048.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        input.render_distance_chunks = 2;
        input.cloud_range_chunks = 64;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).cloud_end,
            1024.0
        );
        input.cloud_range_chunks = 128;
        assert_eq!(
            setup_fog(&tables, &FogState::default(), &input).cloud_end,
            2048.0
        );
    }
    #[test]
    fn water_vision_ramps() {
        let mut s = FogState::default();
        for _ in 0..100 {
            s.tick(true, false);
        }
        assert!((s.water_vision(true) - 0.6).abs() < 1e-6);
        for _ in 0..500 {
            s.tick(true, false);
        }
        assert_eq!(s.water_vision(true), 1.0);
        assert_eq!(s.water_vision(false), 0.0);
    }
    #[test]
    fn nonlocal_camera_uses_full_water_vision() {
        let sky = Sky::default();
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let mut input = inputs(&sky);
        input.fog_type = FogType::Water;
        // Just in: vanilla's water vision is 0, so the fog ends at a quarter of 96 blocks.
        let mut state = FogState::default();
        state.tick(true, false);
        let first = setup_fog(&tables, &state, &input);
        assert_eq!(first.environmental_end, 24.0);
        for _ in 0..600 {
            state.tick(true, false);
        }
        let settled = setup_fog(&tables, &state, &input);
        assert_eq!(settled.environmental_end, 96.0);
        input.full_water_vision = true;
        let mut fresh = FogState::default();
        fresh.tick(true, false);
        let clear = setup_fog(&tables, &fresh, &input);
        assert_eq!(clear.environmental_end, settled.environmental_end);
        assert_eq!(clear.color, settled.color);
    }
    /// Settling puts the rain fog at its target exactly, where a tick of easing moves it a fifth
    /// of the way, as before.
    #[test]
    fn settled_rain_fog_is_its_target_and_easing_is_unchanged() {
        assert_eq!(
            rain_fog_target(1.0, 15, false),
            0.5,
            "a dry biome halves it"
        );
        assert_eq!(rain_fog_target(1.0, 8, true), 0.0, "no sky, no rain fog");
        let start = FogState {
            rain_fog_multiplier: 0.1,
            ..FogState::default()
        };
        let mut settled = start.clone();
        settle_rain_fog(&mut settled, 0.5, 15, true);
        assert_eq!(settled.rain_fog_multiplier, 0.5);
        let mut eased = start;
        update_rain_fog(&mut eased, 0.5, 15, true, 1.0);
        assert_eq!(
            eased.rain_fog_multiplier.to_bits(),
            (0.1f32 + (0.5f32 - 0.1) * 1.0 * 0.2).to_bits()
        );
    }
    #[test]
    fn rain_fog_pulls_fog_in() {
        let sky = Sky {
            fog_end: 1024.0,
            ..Sky::default()
        };
        let tables = FogTables {
            water_fog_end: vec![1.0],
        };
        let state = FogState {
            rain_fog_multiplier: 1.0,
            ..FogState::default()
        };
        let fog = setup_fog(&tables, &state, &inputs(&sky));
        assert_eq!(fog.environmental_start, -160.0);
        assert_eq!(fog.environmental_end, 768.0);
    }

    #[test]
    fn a_spectator_sees_clearly_under_water_ten_times_sooner() {
        let mut swimmer = FogState::default();
        let mut spectator = FogState::default();
        for _ in 0..60 {
            swimmer.tick(true, false);
            spectator.tick(true, true);
        }
        // LocalPlayer.getWaterVision after 60 ticks: 60 and 600 ticks of vision.
        assert!((swimmer.water_vision(true) - 0.36).abs() < 1e-6);
        assert_eq!(spectator.water_vision(true), 1.0);
        // Out of the water both lose it 10 a tick.
        spectator.tick(false, true);
        assert_eq!(spectator.water_vision_time, 590);
    }

    /// #5433: the camera is in a mod's fluid below its surface: the block's Y plus the fluid's
    /// height, 1 under the same fluid and its amount over 9 otherwise, summed in single
    /// precision. Water, another mod's fluid above and the air above the surface are not.
    #[test]
    fn the_camera_is_in_a_mod_fluid_below_its_surface() {
        use sunrise_world::fluid::{FluidKind, ModFluid};
        /// The camera's block read from `column`, as the frame's sample gives it.
        fn in_column(at: [f64; 3], column: impl Fn([i32; 3]) -> FluidState) -> Option<ModFluid> {
            mod_fluid_at(at, column(at.map(|c| c.floor() as i32)), &column)
        }
        let (oil, tar) = (ModFluid::for_test(0), ModFluid::for_test(1));
        let oil_source = FluidState::new(FluidKind::Mod(oil), 8, false);
        let oil_flowing = FluidState::new(FluidKind::ModFlowing(oil), 4, false);
        let tar_source = FluidState::new(FluidKind::Mod(tar), 8, false);
        let water = FluidState::WATER;
        let column = |y: i32, cells: [FluidState; 2]| {
            move |p: [i32; 3]| match p[1] - y {
                0 => cells[0],
                1 => cells[1],
                _ => FluidState::EMPTY,
            }
        };
        let empty = FluidState::EMPTY;
        // A source, 8/9 of a block deep with air above.
        assert_eq!(
            in_column([0.5, 0.88, 0.5], column(0, [oil_source, empty])),
            Some(oil)
        );
        assert_eq!(
            in_column([0.5, 0.9, 0.5], column(0, [oil_source, empty])),
            None
        );
        // A flowing amount of 4 is 4/9 deep.
        assert_eq!(
            in_column([0.5, 0.4, 0.5], column(0, [oil_flowing, empty])),
            Some(oil)
        );
        assert_eq!(
            in_column([0.5, 0.5, 0.5], column(0, [oil_flowing, empty])),
            None
        );
        // The same fluid above fills the block; another mod's does not.
        let filled = column(0, [oil_source, oil_flowing]);
        assert_eq!(in_column([0.5, 0.95, 0.5], filled), Some(oil));
        let other = column(0, [oil_source, tar_source]);
        assert_eq!(in_column([0.5, 0.95, 0.5], other), None);
        assert_eq!(
            in_column([0.5, 0.5, 0.5], column(0, [tar_source, empty])),
            Some(tar)
        );
        // Water keeps vanilla's look.
        assert_eq!(in_column([0.5, 0.5, 0.5], column(0, [water, empty])), None);
        // At Y 100 the surface is `100f32 + 8f32 / 9f32`, below the double sum: a camera
        // between the two is above it.
        let surface = f64::from(100.0_f32 + 8.0_f32 / 9.0_f32);
        assert!(surface < 100.0 + 8.0 / 9.0);
        let between = (surface + (100.0 + 8.0 / 9.0)) / 2.0;
        let at_100 = column(100, [oil_source, empty]);
        assert_eq!(in_column([0.5, between, 0.5], at_100), None);
        assert_eq!(in_column([0.5, surface, 0.5], at_100), None);
        assert_eq!(in_column([0.5, surface - 1e-6, 0.5], at_100), Some(oil));
    }

    /// #5433: the frame's mod fluid test reads the camera's block no second time. Given the
    /// sample `fog_type`'s read of that block keeps (recorded here by hand; the client's fog
    /// daily checks that the real call fills it), a camera in water, lava, air or stone reads
    /// nothing more, and one in a mod fluid reads only the block above, for the height. A read
    /// of another block (a near-plane point) keeps nothing, so the test reads the
    /// camera's block itself, once. The sample keeps the state as read, not the one a viewpoint
    /// substitution answers.
    #[test]
    fn the_mod_fluid_test_reuses_the_camera_blocks_raw_sample() {
        use std::cell::Cell;
        use sunrise_world::fluid::{FluidKind, ModFluid};
        let oil = ModFluid::for_test(0);
        let [air, water, lava, oil_block, stone] = [0, 1, 2, 3, 4].map(BlockStateId);
        let fluid = |state: BlockStateId| match state.0 {
            1 => FluidState::WATER,
            2 => FluidState::new(FluidKind::Lava, 8, false),
            3 => FluidState::new(FluidKind::Mod(oil), 8, false),
            _ => FluidState::EMPTY,
        };
        let camera = [0.5, 64.5, 0.5];
        let reads = Cell::new(Vec::new());
        let world = |at_camera: BlockStateId| {
            let reads = &reads;
            move |p: [i32; 3]| {
                let mut seen = reads.take();
                seen.push(p);
                reads.set(seen);
                if p == [0, 64, 0] { at_camera } else { air }
            }
        };
        for (state, expected, above) in [
            (water, None, false),
            (lava, None, false),
            (air, None, false),
            (stone, None, false),
            (oil_block, Some(oil), true),
        ] {
            let block = world(state);
            let sample = CameraBlockSample::new(camera);
            // `fog_type`'s reads: a near-plane point, then the camera's block.
            sample.record(block([0, 63, 0]), [0, 63, 0]);
            assert_eq!(sample.state(), None);
            sample.record(block([0, 64, 0]), [0, 64, 0]);
            reads.take();
            assert_eq!(camera_mod_fluid(camera, &sample, block, fluid), expected);
            let expected_reads: &[[i32; 3]] = if above { &[[0, 65, 0]] } else { &[] };
            assert_eq!(reads.take(), expected_reads, "{state:?}");
        }
        // No read kept the camera's block: the test reads it, once.
        let block = world(water);
        let sample = CameraBlockSample::new(camera);
        assert_eq!(camera_mod_fluid(camera, &sample, block, fluid), None);
        assert_eq!(reads.take(), [[0, 64, 0]]);
        // The raw oil a viewpoint substitution shows as water is still oil to the test.
        let block = world(oil_block);
        let sample = CameraBlockSample::new(camera);
        let raw = block([0, 64, 0]);
        let seen = |state: BlockStateId, at: [i32; 3]| {
            sample.record(state, at);
            water
        };
        assert_eq!(seen(raw, [0, 64, 0]), water);
        reads.take();
        assert_eq!(camera_mod_fluid(camera, &sample, block, fluid), Some(oil));
        assert_eq!(reads.take(), [[0, 65, 0]]);
    }
}
