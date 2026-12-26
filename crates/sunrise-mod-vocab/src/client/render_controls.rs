//! Typed read/change surface for actual user-adjustable renderer controls and writable vanilla
//! video options on [`ClientOptionsClientHost`](crate::ClientOptionsClientHost).
//!
//! Only real, working renderer controls are exposed here (no internal engine fields, no no-op
//! switches, and no preset tables). Changes are sparse patches: only `Some(...)` fields are
//! applied so applying a preset or editing one control never writes back stale values for
//! unrelated settings.

/// Anti-aliasing mode for the world pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of anti-aliasing modes implemented by the renderer.
pub enum AntiAliasingMode {
    /// No post-process anti-aliasing.
    #[default]
    Off,
    /// Fast approximate anti-aliasing.
    Fxaa,
    /// Temporal anti-aliasing.
    Taa,
}

/// Temporal upscaling quality tier (requires TAA).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of upscaling tiers implemented by the renderer.
pub enum UpscalingMode {
    /// Native resolution (100%).
    #[default]
    Native,
    /// Quality tier.
    Quality,
    /// Balanced tier.
    Balanced,
    /// Performance tier.
    Performance,
    /// Ultra Performance tier.
    UltraPerformance,
}

/// Frame interpolation mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of frame generation modes implemented by the renderer.
pub enum FrameGenerationMode {
    /// No frame interpolation.
    #[default]
    Off,
    /// AMD FidelityFX Super Resolution 3.1 frame interpolation.
    Fsr31,
}

/// GPU terrain culling mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of GPU culling modes implemented by the renderer.
pub enum GpuCullingOption {
    /// GPU culling disabled.
    #[default]
    Off,
    /// GPU culling always enabled when offered.
    On,
    /// Automatic GPU culling when CPU-bound.
    Auto,
}

/// Reason GPU terrain culling is offered or unavailable on the active graphics device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of device capability states reported by the renderer.
pub enum GpuCullingSupport {
    /// Graphics device lacks required indirect-count/compute support.
    #[default]
    Unsupported,
    /// Software adapter (such as WARP or lavapipe).
    Software,
    /// Disabled after GPU culling buffers ran out of video memory.
    OutOfMemory,
    /// Unavailable on DX12 flat page groups.
    Dx12,
    /// Disabled after a graphics device loss until restart.
    DeviceLost,
    /// Supported and offered by the active device.
    Offered,
}

/// Entity occlusion culling mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of entity culling modes implemented by the renderer.
pub enum EntityCullingOption {
    /// No occlusion culling on entities.
    #[default]
    Off,
    /// Synchronous ray-march entity occlusion culling.
    Synchronous,
    /// Asynchronous worker-thread entity occlusion culling.
    Asynchronous,
}

/// Particle occlusion culling mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of particle culling modes implemented by the renderer.
pub enum ParticleCullingOption {
    /// No occlusion culling on particles.
    #[default]
    Off,
    /// Synchronous particle occlusion culling.
    Synchronous,
    /// Asynchronous worker-thread particle occlusion culling.
    Asynchronous,
}

/// Leaf face culling mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of leaf culling modes implemented by the renderer.
pub enum LeafCullingOption {
    /// Draw every leaf face as in vanilla fancy leaves.
    #[default]
    Off,
    /// Drop faces hidden behind two leaf/opaque layers.
    Hidden,
    /// Draw interior leaves surrounded on all six sides in the opaque layer.
    Solid,
    /// Like `Solid`, plus leaves with at most one open side.
    SolidAggressive,
    /// Drop faces shared between adjacent leaf blocks.
    Hollow,
}

/// Swapchain present mode when VSync is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of swapchain present modes implemented by the renderer.
pub enum PresentModeOption {
    /// Vanilla default selection (Fifo with VSync, else Immediate/Mailbox/Fifo).
    #[default]
    Auto,
    /// Vertical-synced FIFO queue.
    Fifo,
    /// Triple-buffered mailbox presentation.
    Mailbox,
    /// Uncapped immediate presentation.
    Immediate,
}

/// Frame pacing strategy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of frame pacing modes implemented by the renderer.
pub enum FramePacingOption {
    /// Sleep-based pacing without spin-waiting.
    #[default]
    Efficient,
    /// Sleep then spin until frame deadline (vanilla `FramerateLimiter`).
    Precise,
}

/// HDR output selection mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, sunrise_mod_api_macros::Wire)]
// exhaustive: fixed set of HDR output modes implemented by the renderer.
pub enum HdrOutputOption {
    /// SDR output only.
    #[default]
    Off,
    /// Request HDR output whenever offered.
    On,
    /// Follow the display's OS HDR state.
    Auto,
}

/// Read-only snapshot of the renderer's current hardware/display capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
// no wire: local client renderer capability snapshot.
pub struct RenderControlCapabilities {
    /// Whether GPU terrain culling is offered on the current device, and why if not.
    pub gpu_culling: GpuCullingSupport,
    /// Whether translucent quad batching is offered on the current device.
    pub translucent_batching_offered: bool,
    /// Whether the current display/surface offers HDR output.
    pub hdr_offered: bool,
    /// Whether HDR output is currently active on the swapchain.
    pub hdr_active: bool,
    /// Whether the 16-bit wide frame format (HDR Smooth Gradients) is supported.
    pub wide_frame_supported: bool,
    /// Whether HDR output is held back by the current graphics driver.
    pub hdr_held: bool,
    /// Whether the active shader pack owns world lighting (so HDR Lighting has no effect).
    pub hdr_pack_lights: bool,
}

/// Read-only snapshot of the current effective renderer controls (`sunrise-graphics.txt`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
// no wire: local client renderer control snapshot.
pub struct RenderControlsState {
    /// Render sky dome and celestial bodies.
    pub sky: bool,
    /// Render atmospheric fog.
    pub fog: bool,
    /// Render rain and snow weather.
    pub weather: bool,
    /// Tick animated block/fluid textures.
    pub animated_textures: bool,
    /// Dither cutout mipmaps instead of hard alpha test.
    pub dither_cutout_mips: bool,
    /// Internal render resolution scale percentage (`50..=200`).
    pub resolution_scale: u16,
    /// Dynamically adjust render resolution to hold `target_fps`.
    pub dynamic_resolution: bool,
    /// Target frame rate for dynamic resolution (`30..=240`).
    pub target_fps: u16,
    /// Anti-aliasing mode (`Off`, `Fxaa`, `Taa`).
    pub antialiasing: AntiAliasingMode,
    /// Temporal upscaling tier (applies when TAA is selected).
    pub upscaling: UpscalingMode,
    /// Contrast-adaptive sharpening strength (`0..=100`).
    pub upscaling_sharpness: u8,
    /// Screenshot supersampling multiplier (`1`, `2`, `4`, or `8`).
    pub screenshot_quality: u8,
    /// Frame interpolation mode (`Off` or `Fsr31`).
    pub frame_generation: FrameGenerationMode,
    /// Max chunk mesh uploads per frame (`0` = unlimited).
    pub chunk_updates: u16,
    /// Max chunk mesh upload bandwidth per frame in KiB (`0` = unlimited).
    pub upload_budget_kib: u32,
    /// Chunk meshing worker thread count (`0` = automatic; takes effect next start).
    pub workers: u16,
    /// Vanilla occlusion-graph cave culling.
    pub cave_culling: bool,
    /// GPU terrain culling mode.
    pub gpu_culling: GpuCullingOption,
    /// Entity occlusion culling mode.
    pub entity_culling: EntityCullingOption,
    /// Entity count threshold above which entity culling activates.
    pub entity_culling_precheck: u16,
    /// Particle occlusion culling mode.
    pub particle_culling: ParticleCullingOption,
    /// Leaf face culling mode.
    pub leaf_culling: LeafCullingOption,
    /// Draw ice blocks as opaque instead of translucent.
    pub opaque_ice: bool,
    /// Cache static shulker box block-entity geometry.
    pub cache_shulker_boxes: bool,
    /// Cache static sign block-entity geometry.
    pub cache_signs: bool,
    /// Cache static decorated pot block-entity geometry.
    pub cache_decorated_pots: bool,
    /// Cache static bell block-entity geometry.
    pub cache_bells: bool,
    /// Cache static chest block-entity geometry.
    pub cache_chests: bool,
    /// Cache static banner block-entity geometry.
    pub cache_banners: bool,
    /// Cache static copper golem statue geometry.
    pub cache_copper_golem_statues: bool,
    /// Battery-saving mode when running on battery power.
    pub battery_mode: bool,
    /// Swapchain present mode when VSync is off.
    pub present_mode: PresentModeOption,
    /// Frame pacing strategy.
    pub pacing: FramePacingOption,
    /// Batch translucent quads in indirect draws (takes effect next start/reload).
    pub translucent_batching: bool,
    /// HDR output mode (`Off`, `On`, `Auto`).
    pub hdr: HdrOutputOption,
    /// Use 16-bit frame buffer for smoother HDR gradients (takes effect next start/reload).
    pub hdr_smooth_gradients: bool,
    /// HDR black level lift in hundredths of a nit (`0` = none).
    pub hdr_black_level: u32,
    /// HDR peak luminance in nits (`0` = automatic).
    pub hdr_peak: u32,
    /// HDR paper white luminance in nits (`0` = automatic).
    pub hdr_paper_white: u32,
    /// HDR UI luminance in nits (`0` = automatic).
    pub hdr_ui_nits: u32,
    /// Enable HDR world lighting lift when HDR output is active.
    pub hdr_lighting: bool,
    /// Dynamic light sources around held/dropped items and entities.
    pub dynamic_lights: bool,
    /// Hide debris particles from breaking and mining blocks.
    pub hide_block_particles: bool,
}

/// Sparse update for renderer controls passed to
/// [`ClientOptionsClientHost::apply_render_controls`](crate::ClientOptionsClientHost::apply_render_controls).
///
/// Only `Some(...)` fields are modified; `None` fields are left untouched so applying a preset or
/// changing one option never overwrites unrelated settings.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
// no wire: local client renderer control patch.
pub struct RenderControlsChange {
    /// Update sky dome and celestial body rendering.
    pub sky: Option<bool>,
    /// Update atmospheric fog rendering.
    pub fog: Option<bool>,
    /// Update rain and snow weather rendering.
    pub weather: Option<bool>,
    /// Update animated block/fluid texture ticking.
    pub animated_textures: Option<bool>,
    /// Update cutout mipmap dithering (triggers pack reload when changed).
    pub dither_cutout_mips: Option<bool>,
    /// Update internal render resolution scale percentage (`50..=200`).
    pub resolution_scale: Option<u16>,
    /// Update dynamic resolution scaling toggle.
    pub dynamic_resolution: Option<bool>,
    /// Update dynamic resolution target FPS (`30..=240`).
    pub target_fps: Option<u16>,
    /// Update anti-aliasing mode.
    pub antialiasing: Option<AntiAliasingMode>,
    /// Update temporal upscaling tier.
    pub upscaling: Option<UpscalingMode>,
    /// Update upscaling sharpening strength (`0..=100`).
    pub upscaling_sharpness: Option<u8>,
    /// Update screenshot supersampling multiplier (`1`, `2`, `4`, or `8`).
    pub screenshot_quality: Option<u8>,
    /// Update frame interpolation mode.
    pub frame_generation: Option<FrameGenerationMode>,
    /// Update max chunk mesh uploads per frame (`0` = unlimited).
    pub chunk_updates: Option<u16>,
    /// Update max chunk mesh upload bandwidth per frame in KiB (`0` = unlimited).
    pub upload_budget_kib: Option<u32>,
    /// Update chunk meshing worker thread count (`0` = automatic; next start).
    pub workers: Option<u16>,
    /// Update vanilla occlusion-graph cave culling.
    pub cave_culling: Option<bool>,
    /// Update GPU terrain culling mode.
    pub gpu_culling: Option<GpuCullingOption>,
    /// Update entity occlusion culling mode.
    pub entity_culling: Option<EntityCullingOption>,
    /// Update entity count precheck threshold for entity culling.
    pub entity_culling_precheck: Option<u16>,
    /// Update particle occlusion culling mode.
    pub particle_culling: Option<ParticleCullingOption>,
    /// Update leaf face culling mode.
    pub leaf_culling: Option<LeafCullingOption>,
    /// Update opaque ice rendering toggle.
    pub opaque_ice: Option<bool>,
    /// Update shulker box block-entity caching toggle.
    pub cache_shulker_boxes: Option<bool>,
    /// Update sign block-entity caching toggle.
    pub cache_signs: Option<bool>,
    /// Update decorated pot block-entity caching toggle.
    pub cache_decorated_pots: Option<bool>,
    /// Update bell block-entity caching toggle.
    pub cache_bells: Option<bool>,
    /// Update chest block-entity caching toggle.
    pub cache_chests: Option<bool>,
    /// Update banner block-entity caching toggle.
    pub cache_banners: Option<bool>,
    /// Update copper golem statue caching toggle.
    pub cache_copper_golem_statues: Option<bool>,
    /// Update battery-saving mode toggle.
    pub battery_mode: Option<bool>,
    /// Update swapchain present mode when VSync is off.
    pub present_mode: Option<PresentModeOption>,
    /// Update frame pacing strategy.
    pub pacing: Option<FramePacingOption>,
    /// Update translucent quad batching (next start/reload).
    pub translucent_batching: Option<bool>,
    /// Update HDR output mode.
    pub hdr: Option<HdrOutputOption>,
    /// Update 16-bit HDR smooth gradients frame format (next start/reload).
    pub hdr_smooth_gradients: Option<bool>,
    /// Update HDR black level lift in hundredths of a nit.
    pub hdr_black_level: Option<u32>,
    /// Update HDR peak luminance in nits (`0` = automatic).
    pub hdr_peak: Option<u32>,
    /// Update HDR paper white luminance in nits (`0` = automatic).
    pub hdr_paper_white: Option<u32>,
    /// Update HDR UI luminance in nits (`0` = automatic).
    pub hdr_ui_nits: Option<u32>,
    /// Update HDR world lighting lift toggle.
    pub hdr_lighting: Option<bool>,
    /// Update dynamic lights toggle.
    pub dynamic_lights: Option<bool>,
    /// Update hide block-break particles toggle.
    pub hide_block_particles: Option<bool>,
}

/// Sparse update for persistent vanilla video options passed to
/// [`ClientOptionsClientHost::apply_vanilla_video_options`](crate::ClientOptionsClientHost::apply_vanilla_video_options).
///
/// Only `Some(...)` fields are modified, using vanilla validation, live effects, and `options.txt`
/// persistence.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[non_exhaustive]
// no wire: local client vanilla video option patch.
pub struct VanillaVideoOptionsChange {
    /// Render distance in chunks (`2..=128` when extended render overrides are active, else `2..=32`).
    pub render_distance: Option<u8>,
}
