//! Sunrise's own graphics settings, beyond vanilla's options: kept in
//! `sunrise-graphics.txt` next to `options.txt` so that file stays exactly
//! vanilla's. Every default reproduces vanilla's rendering; only choices the
//! player makes here depart from it.
use std::{fs, path::Path};

pub const FILE: &str = "sunrise-graphics.txt";
/// Written beside it before a window's HDR output is switched on, naming the graphics driver it
/// starts on ([`hdr_marker_text`]), and removed once the first HDR frame is presented. Found at
/// the next start, it means HDR output took the game down there: HDR output is held back on
/// that driver ([`Graphics::hdr_failed_start`]), and the mode stays as the player chose it.
pub const HDR_MARKER: &str = "sunrise-hdr-pending";
/// The marker's text for a window whose HDR output starts on `driver`
/// (`gfx::output::window_driver`).
pub(crate) fn hdr_marker_text(driver: &str) -> String {
    format!("driver:{driver}\n")
}
/// The driver a marker names; empty for one written before markers named it.
fn marker_driver(text: &str) -> &str {
    text.lines()
        .find_map(|line| line.strip_prefix("driver:"))
        .unwrap_or_default()
        .trim()
}

/// What the system reports for the display HDR output goes to, in nits in HDR output's
/// scale: where its SDR white sits (the desktop's white) and the peak. Each renderer keeps its
/// own display's (`gfx::DisplayReading`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reported {
    pub paper_white: u32,
    pub peak: u32,
    /// The peak is the system's own figure (DXGI's `MaxLuminance`): the display's, or a
    /// calibration profile's (Windows HDR Calibration), which Sunrise can't tell apart. Auto
    /// uses it, and the HDR page offers calibration.
    pub peak_guessed: bool,
}

/// Whether HDR is set up for the display, and whether the player kept the system's setup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdrSetup {
    /// The system says nothing: the player calibrates.
    Unknown,
    /// The system says, but not where its peak comes from: the page offers calibration.
    Guessed,
    /// Peak Brightness and Paper White follow the system.
    Automatic,
    /// The system said, and the player changed them anyway.
    Changed,
}

/// The top of Peak Brightness's scale: `peak_nits_at(PEAK_STEPS)` is PQ's 10 000 nits.
pub const PEAK_STEPS: u32 = 52;
/// Peak Brightness's value at `step` of its scale, the slider's and calibration's: 200 to
/// 2000 nits by 50, where most displays' peaks are, then up to PQ's 10 000 by 500.
pub(crate) fn peak_nits_at(step: u32) -> u32 {
    match step.min(PEAK_STEPS) {
        s @ 0..=36 => 200 + s * 50,
        s => 2000 + (s - 36) * 500,
    }
}
/// Where `nits` sits on Peak Brightness's scale ([`peak_nits_at`]), between steps for a value
/// off it.
pub(crate) fn peak_step_of(nits: f32) -> f32 {
    let step = if nits <= 2000.0 {
        (nits - 200.0) / 50.0
    } else {
        36.0 + (nits - 2000.0) / 500.0
    };
    step.clamp(0.0, PEAK_STEPS as f32)
}
/// The steps of Paper White's and UI Brightness's scale: Auto (0), then 10 to 480 nits by 10.
pub const NITS_STEPS: u32 = 48;
/// Paper White's or UI Brightness's setting at slider position `v`, 0 to 1 ([`NITS_STEPS`]).
pub(crate) fn nits_at(v: f32) -> u32 {
    (v * NITS_STEPS as f32).round() as u32 * 10
}
/// Where a Paper White or UI Brightness setting sits on its slider, 0 to 1.
pub(crate) fn nits_position(nits: u32) -> f32 {
    nits as f32 / (NITS_STEPS * 10) as f32
}
/// A saved Paper White or UI Brightness: Auto (0), or 10 to 480 nits.
fn nits_setting(nits: u32) -> u32 {
    match nits {
        0 => 0,
        n => n.clamp(10, 480),
    }
}

/// Simple-level presets. `Custom` leaves every option as the player set it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Preset {
    /// Every saving on, over the lowest settings (`preset::table`).
    FullPerformance,
    Performance,
    Balanced,
    Quality,
    Ultra,
    #[default]
    Custom,
}
impl Preset {
    pub const ALL: [Preset; 6] = [
        Preset::FullPerformance,
        Preset::Performance,
        Preset::Balanced,
        Preset::Quality,
        Preset::Ultra,
        Preset::Custom,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Preset::FullPerformance => "full_performance",
            Preset::Performance => "performance",
            Preset::Balanced => "balanced",
            Preset::Quality => "quality",
            Preset::Ultra => "ultra",
            Preset::Custom => "custom",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Preset::FullPerformance => "Full Performance",
            Preset::Performance => "Performance",
            Preset::Balanced => "Balanced",
            Preset::Quality => "Quality",
            Preset::Ultra => "Ultra",
            Preset::Custom => "Custom",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .unwrap_or_default()
    }
}

/// Entity occlusion strategy. The synchronous mode preserves the original
/// same-frame CPU test; asynchronous results only hide a mesh when their
/// camera, bounds and occluder evidence still match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EntityCullingMode {
    #[default]
    Off,
    Synchronous,
    Asynchronous,
}
impl EntityCullingMode {
    pub const ALL: [EntityCullingMode; 3] = [
        EntityCullingMode::Off,
        EntityCullingMode::Synchronous,
        EntityCullingMode::Asynchronous,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Synchronous => "sync",
            Self::Asynchronous => "async",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Synchronous => "Synchronous",
            Self::Asynchronous => "Asynchronous",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            // Keep graphics files written before the mode selector readable.
            "true" | "synchronous" | "sync" => Self::Synchronous,
            "false" | "off" => Self::Off,
            "asynchronous" | "async" => Self::Asynchronous,
            _ => Self::default(),
        }
    }
}

/// Particle visibility strategy, independent of Entity Culling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ParticleCullingMode {
    #[default]
    Off,
    Synchronous,
    Asynchronous,
}
impl ParticleCullingMode {
    pub const ALL: [ParticleCullingMode; 3] = [
        ParticleCullingMode::Off,
        ParticleCullingMode::Synchronous,
        ParticleCullingMode::Asynchronous,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Synchronous => "sync",
            Self::Asynchronous => "async",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Synchronous => "Synchronous",
            Self::Asynchronous => "Asynchronous",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "synchronous" | "sync" => Self::Synchronous,
            "asynchronous" | "async" => Self::Asynchronous,
            "off" => Self::Off,
            _ => Self::default(),
        }
    }
}

/// How the swapchain presents frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PresentMode {
    /// Vanilla's choice: Fifo with VSync on, else the first of Immediate,
    /// Mailbox and Fifo the surface supports. The other modes apply only
    /// with VSync off: VSync on always presents with Fifo.
    #[default]
    Auto,
    Fifo,
    Mailbox,
    Immediate,
}
impl PresentMode {
    pub const ALL: [PresentMode; 4] = [
        PresentMode::Auto,
        PresentMode::Fifo,
        PresentMode::Mailbox,
        PresentMode::Immediate,
    ];
    pub fn name(self) -> &'static str {
        match self {
            PresentMode::Auto => "auto",
            PresentMode::Fifo => "fifo",
            PresentMode::Mailbox => "mailbox",
            PresentMode::Immediate => "immediate",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PresentMode::Auto => "Auto (VSync)",
            PresentMode::Fifo => "FIFO",
            PresentMode::Mailbox => "Mailbox",
            PresentMode::Immediate => "Immediate",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.name() == s)
            .unwrap_or_default()
    }
}

/// The graphics API the renderer runs on. Windows picks Vulkan, DirectX 12 or
/// OpenGL; Linux picks Vulkan or OpenGL; macOS always uses its one backend
/// (Metal). Applies at the next start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GraphicsApi {
    /// Vulkan, then DirectX 12 (Windows), then OpenGL when neither has a surface, adapter or device.
    #[default]
    Auto,
    Vulkan,
    Dx12,
    /// OpenGL, for GPUs with no Vulkan or DirectX 12 driver (Windows and Linux).
    OpenGl,
}
impl GraphicsApi {
    pub const ALL: [GraphicsApi; 4] = [
        GraphicsApi::Auto,
        GraphicsApi::Vulkan,
        GraphicsApi::Dx12,
        GraphicsApi::OpenGl,
    ];
    /// The APIs this system offers, in the order the setting cycles through
    /// them: DirectX 12 is Windows' third backend, and macOS has no choice.
    pub fn choices() -> &'static [GraphicsApi] {
        const WINDOWS: [GraphicsApi; 4] = [
            GraphicsApi::Auto,
            GraphicsApi::Vulkan,
            GraphicsApi::Dx12,
            GraphicsApi::OpenGl,
        ];
        const LINUX: [GraphicsApi; 3] =
            [GraphicsApi::Auto, GraphicsApi::Vulkan, GraphicsApi::OpenGl];
        const MACOS: [GraphicsApi; 1] = [GraphicsApi::Auto];
        if cfg!(windows) {
            &WINDOWS
        } else if cfg!(target_os = "macos") {
            &MACOS
        } else {
            &LINUX
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            GraphicsApi::Auto => "auto",
            GraphicsApi::Vulkan => "vulkan",
            GraphicsApi::Dx12 => "dx12",
            GraphicsApi::OpenGl => "opengl",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            GraphicsApi::Auto => "Auto",
            GraphicsApi::Vulkan => "Vulkan",
            GraphicsApi::Dx12 => "DirectX 12",
            GraphicsApi::OpenGl => "OpenGL",
        }
    }
    /// The API a name stands for, ignoring case; `None` for anything else.
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|api| api.name().eq_ignore_ascii_case(s.trim()))
    }
    /// `SUNRISE_GRAPHICS_API` (auto, vulkan, dx12 or opengl) if set, else the setting.
    pub fn with_env(self) -> Self {
        crate::options_ui::extras_env("SUNRISE_GRAPHICS_API")
            .and_then(|v| Self::from_name(&v))
            .unwrap_or(self)
    }
}

/// What the frame limiter does in the last half millisecond before a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pacing {
    /// Sleep the whole wait: no CPU spent spinning, a little less precise; frames
    /// keep to a fixed grid of slots, so late wake-ups don't lower the frame rate.
    #[default]
    Efficient,
    /// Vanilla's `FramerateLimiter`: sleep, then spin until the deadline.
    Precise,
}

/// How finely far terrain is drawn (`FarDetail` in the LOD options).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FarDetail {
    /// Each tile level starts at eight times its size from the camera.
    #[default]
    Full,
    /// Coarser levels start at half that distance: about a quarter of the
    /// far quads, for GPUs that far terrain slows down. Changes the picture.
    Reduced,
    /// At a quarter of it: about a sixteenth of Full's far quads, for phones,
    /// whose GPUs are held back by geometry (on an Adreno 740, Full at LOD
    /// distance 128 drew 2.5 million far quads for 11 ms a frame). Far cells
    /// span 1/64 to 1/32 of their distance.
    Mobile,
}
impl FarDetail {
    pub fn name(self) -> &'static str {
        match self {
            FarDetail::Full => "full",
            FarDetail::Reduced => "reduced",
            FarDetail::Mobile => "mobile",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FarDetail::Full => "Full",
            FarDetail::Reduced => "Reduced",
            FarDetail::Mobile => "Mobile",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "reduced" => FarDetail::Reduced,
            "mobile" => FarDetail::Mobile,
            _ => FarDetail::Full,
        }
    }
    /// How many times far terrain's levels start at half Full's distance
    /// (`lod::Plan`): each time, about a quarter of the far quads.
    pub fn coarseness(self) -> u8 {
        match self {
            FarDetail::Full => 0,
            FarDetail::Reduced => 1,
            FarDetail::Mobile => 2,
        }
    }
}

/// Frame generation: a frame made between each two real ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FrameGeneration {
    #[default]
    Off,
    /// AMD FidelityFX Super Resolution 3.1's frame interpolation, ported to WGSL.
    Fsr31,
}
impl FrameGeneration {
    pub const ALL: [FrameGeneration; 2] = [FrameGeneration::Off, FrameGeneration::Fsr31];
    pub fn name(self) -> &'static str {
        match self {
            FrameGeneration::Off => "off",
            FrameGeneration::Fsr31 => "fsr3.1",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            FrameGeneration::Off => "Off",
            FrameGeneration::Fsr31 => "FSR 3.1",
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.name() == s)
            .unwrap_or_default()
    }
}

/// What the section mesher does with leaf faces inside a canopy. Terrain
/// geometry only: entities, particles and block entities are untouched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LeafCullingMode {
    /// Every leaf face, as vanilla's fancy leaves draw them.
    #[default]
    Off,
    /// Drops a face between two leaves when the leaf it faces has a leaf or
    /// a full opaque cube behind it too: that face only shows through two
    /// cutout layers. The faces behind the outer layer stay, so a crown
    /// looks the same from outside. The faced leaf must be in the section
    /// (as `Hollow`), so the block behind it is at most a border cell of the
    /// next section, whose edits remesh this one.
    Hidden,
    /// Leaves surrounded on all six sides by leaves or full opaque cubes draw
    /// in the opaque layer, so their cutouts no longer show the layers behind.
    Solid,
    /// Like `Solid`, but a leaf with one open side draws opaque too: the
    /// exposed shell thins by a layer and the canopy looks chunkier.
    SolidAggressive,
    /// Drops the faces two leaves share. Faces toward air, cavities, partial
    /// models, unknown neighbours and section boundaries stay.
    Hollow,
}
impl LeafCullingMode {
    pub const ALL: [LeafCullingMode; 5] = [
        LeafCullingMode::Off,
        LeafCullingMode::Hidden,
        LeafCullingMode::Solid,
        LeafCullingMode::SolidAggressive,
        LeafCullingMode::Hollow,
    ];
    pub fn name(self) -> &'static str {
        match self {
            LeafCullingMode::Off => "off",
            LeafCullingMode::Hidden => "hidden",
            LeafCullingMode::Solid => "solid",
            LeafCullingMode::SolidAggressive => "solid_aggressive",
            LeafCullingMode::Hollow => "hollow",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LeafCullingMode::Off => "Off",
            LeafCullingMode::Hidden => "Hidden Faces",
            LeafCullingMode::Solid => "Solid",
            LeafCullingMode::SolidAggressive => "Solid Aggressive",
            LeafCullingMode::Hollow => "Hollow",
        }
    }
    /// Whether this mode draws interior leaf faces in the solid layer.
    pub fn is_interior(self) -> bool {
        matches!(
            self,
            LeafCullingMode::Solid | LeafCullingMode::SolidAggressive
        )
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name() == s)
            .unwrap_or_default()
    }
}

/// TAA upscaling: the world renders this much smaller than the resolution scale's size,
/// and TAA builds the full-size picture from the jittered frames (FSR's and DLSS's ratios).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Upscaling {
    #[default]
    Native,
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}
impl Upscaling {
    pub const ALL: [Upscaling; 5] = [
        Upscaling::Native,
        Upscaling::Quality,
        Upscaling::Balanced,
        Upscaling::Performance,
        Upscaling::UltraPerformance,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Upscaling::Native => "native",
            Upscaling::Quality => "quality",
            Upscaling::Balanced => "balanced",
            Upscaling::Performance => "performance",
            Upscaling::UltraPerformance => "ultraPerformance",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Upscaling::Native => "Native",
            Upscaling::Quality => "Quality",
            Upscaling::Balanced => "Balanced",
            Upscaling::Performance => "Performance",
            Upscaling::UltraPerformance => "Ultra Performance",
        }
    }
    /// Output pixels per rendered pixel, along each axis.
    pub fn ratio(self) -> f32 {
        match self {
            Upscaling::Native => 1.0,
            Upscaling::Quality => 1.5,
            Upscaling::Balanced => 1.7,
            Upscaling::Performance => 2.0,
            Upscaling::UltraPerformance => 3.0,
        }
    }
    fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|u| u.name() == s)
            .unwrap_or_default()
    }
}

static REDUCED_SUGGESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the settings suggest Reduced far detail: set when the renderer
/// starts, on the GPUs `lod_capped` names (far terrain slows them most).
pub(crate) fn suggest_reduced_far_detail(on: bool) {
    REDUCED_SUGGESTED.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub(crate) fn reduced_far_detail_suggested() -> bool {
    REDUCED_SUGGESTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The Screenshot Quality choices, times the game's resolution.
pub const SCREENSHOT_QUALITIES: [u32; 4] = [1, 2, 4, 8];
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HdrMode {
    #[default]
    Off,
    On,
    Auto,
}
impl HdrMode {
    pub const ALL: [Self; 3] = [Self::Off, Self::On, Self::Auto];
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::On => "true",
            Self::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::Auto => "Auto",
        }
    }
    fn parse(value: &str, default: Self) -> Self {
        match value {
            "false" | "off" => Self::Off,
            "true" | "on" => Self::On,
            "auto" => Self::Auto,
            _ => default,
        }
    }
}

static TRANSLUCENT_BATCHING_OFFERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Whether the device can batch translucent quads (`Graphics::translucent_batching`): set when
/// the renderer starts; not without indirect multi-draw or on OpenGL, which loops over a
/// multi-draw's entries on the CPU, nor where vanilla frames draw flat (they read the section
/// arena's translucent quads). Where it can't, the settings grey its switch out.
pub(crate) fn offer_translucent_batching(on: bool) {
    TRANSLUCENT_BATCHING_OFFERED.store(on, std::sync::atomic::Ordering::Relaxed);
}
// Starling: `pub`, as client_options_client.rs (sunrise-client-gameplay) reads it for the mods'
// render controls; Sunrise's `pub(crate)` does not build there.
pub fn translucent_batching_offered() -> bool {
    TRANSLUCENT_BATCHING_OFFERED.load(std::sync::atomic::Ordering::Relaxed)
}

pub use sunrise_level::tick_mode::ParallelTickMode;

/// GPU Culling's setting: off, on where it is offered, or Auto, which has it on only where the
/// CPU limits the frame and it makes the frame faster (`autotune::GpuCullingAuto`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GpuCullingMode {
    #[default]
    Off,
    On,
    Auto,
}
impl GpuCullingMode {
    pub const ALL: [GpuCullingMode; 3] = [
        GpuCullingMode::Off,
        GpuCullingMode::On,
        GpuCullingMode::Auto,
    ];
    /// The value in `sunrise-graphics.txt`: `true` and `false` as the switch wrote them.
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "false",
            Self::On => "true",
            Self::Auto => "auto",
        }
    }
    /// The word `sunrise-ctl gpu-culling` takes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Auto => "auto",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::Auto => "Auto",
        }
    }
    fn parse(s: &str, default: Self) -> Self {
        match s {
            "true" | "on" => Self::On,
            "false" | "off" => Self::Off,
            "auto" => Self::Auto,
            _ => default,
        }
    }
}

/// Whether GPU Culling (`Graphics::gpu_culling`) can be switched on here, and why not: set when a
/// renderer starts, and again when its pass can't be set up or its buffers stop fitting in video
/// memory. Where it isn't offered the settings grey its switch out with the reason, and the saved
/// value waits for a renderer that offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuCullingOffer {
    /// No count draws the GPU wrote, compute shaders or working first instances (OpenGL, Metal,
    /// Vulkan without `VK_KHR_draw_indirect_count`, Intel Gen11/Gen12's Vulkan driver), vanilla
    /// frames drawn flat, or a pass the driver couldn't build.
    Unsupported = 0,
    /// A software adapter (WARP, lavapipe): the pass would run on the CPU, beside the frame.
    Software = 1,
    /// Its buffers stopped fitting in video memory: off until the next renderer.
    OutOfMemory = 2,
    /// DX12 with flat page groups, whose count draws leave each draw's base vertex out of
    /// what the near sections' packed faces are read by (`gpu_culling::loses_base_vertex`).
    Dx12 = 3,
    /// The graphics device was lost while its frames were drawn (`lose_gpu_culling`): off
    /// for the renderers after it, until Sunrise restarts.
    DeviceLost = 5,
    Offered = 4,
}
impl GpuCullingOffer {
    /// The greyed switch's tooltip; `None` where it is offered.
    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Unsupported => Some("Your GPU or graphics API doesn't support it."),
            Self::Software => Some("Not with software rendering, which runs it on the CPU."),
            Self::OutOfMemory => Some("Out of video memory: off until the next start."),
            Self::Dx12 => Some("Not on DirectX 12 yet: try the Vulkan graphics API."),
            Self::DeviceLost => Some("The graphics device was lost: off until the next start."),
            Self::Offered => None,
        }
    }
}
static GPU_CULLING_OFFER: std::sync::atomic::AtomicU8 =
    std::sync::atomic::AtomicU8::new(GpuCullingOffer::Unsupported as u8);
pub(crate) fn offer_gpu_culling(offer: GpuCullingOffer) {
    GPU_CULLING_OFFER.store(offer as u8, std::sync::atomic::Ordering::Relaxed);
}
pub fn gpu_culling_offer() -> GpuCullingOffer {
    match GPU_CULLING_OFFER.load(std::sync::atomic::Ordering::Relaxed) {
        1 => GpuCullingOffer::Software,
        2 => GpuCullingOffer::OutOfMemory,
        3 => GpuCullingOffer::Dx12,
        4 => GpuCullingOffer::Offered,
        5 => GpuCullingOffer::DeviceLost,
        _ => GpuCullingOffer::Unsupported,
    }
}
/// Set once the graphics device was lost while GPU culling drew the frames (the game's
/// `recover_device`): the renderers made after it don't offer it (`GpuCullingOffer::DeviceLost`),
/// so a fault in its frames can't lose the device again after every recovery.
static GPU_CULLING_LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn lose_gpu_culling() {
    GPU_CULLING_LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}
pub(crate) fn gpu_culling_lost() -> bool {
    GPU_CULLING_LOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// The farthest LOD Distance, in chunks, on integrated GPUs other than
/// Apple's: they share the CPU's memory bandwidth, and past it far terrain
/// costs them more frame time than it is worth.
pub const INTEGRATED_LOD_DISTANCE: u32 = 128;
/// Whether `INTEGRATED_LOD_DISTANCE` applies to this adapter. Apple's GPUs
/// are integrated too, with memory and bandwidth enough for every distance.
pub(crate) fn lod_capped(info: &wgpu::AdapterInfo) -> bool {
    info.device_type == wgpu::DeviceType::IntegratedGpu && !info.name.starts_with("Apple")
}
/// A LOD distance as far terrain uses it on this adapter, at `far_detail`.
pub fn lod_distance_capped(distance: u32, info: &wgpu::AdapterInfo, far_detail: FarDetail) -> u32 {
    let distance = distance.min(crate::lod::MAX_CHUNKS);
    if !lod_capped(info) {
        distance
    } else if far_detail == FarDetail::Mobile {
        distance.min(INTEGRATED_MOBILE_LOD_DISTANCE)
    } else {
        distance.min(INTEGRATED_LOD_DISTANCE)
    }
}
impl Graphics {
    /// `lod_distance` as far terrain uses it on this adapter.
    pub fn lod_distance_on(&self, info: &wgpu::AdapterInfo) -> u32 {
        lod_distance_capped(self.lod_distance, info, self.far_detail)
    }
    /// Whether the selected packs leave vanilla's block models in place.
    /// Entity culling assumes those; leaf culling checks leaf resources separately.
    /// The same check including packs overlaid by the connected server.
    /// Their ids are namespaced as `server/...`, so an active server pack
    /// disables model-dependent occlusion assumptions.
    pub fn vanilla_models_with_server_packs<'a>(
        &self,
        resource_packs: impl IntoIterator<Item = &'a str>,
        server_packs: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        resource_packs
            .into_iter()
            .chain(server_packs)
            .all(|id| id == "vanilla")
    }
    /// The leaf culling the mesher may apply. Packs that replace a leaf resource
    /// (see [`crate::packs::replaces_leaves`]) fall back to `Off`, which draws vanilla's leaves.
    pub fn leaf_culling_for(&self, leaves_replaced: bool) -> LeafCullingMode {
        if leaves_replaced {
            LeafCullingMode::Off
        } else {
            self.leaf_culling
        }
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Graphics {
    /// Records no engine setting recognized; a registered store may replace them on save.
    pub(crate) unclaimed: Vec<(String, String)>,
    pub preset: Preset,
    /// Distant surface terrain range, in chunks; 0 disables LODs.
    pub lod_distance: u32,
    /// How finely far terrain is drawn; Full unless the player picks Reduced.
    pub far_detail: FarDetail,
    /// Far terrain from servers' BlueMap web maps; no server has one unless
    /// the player names it (`blueMap:` lines).
    pub blue_map: crate::bluemap::Settings,
    /// Skip sections hidden behind closed ones (vanilla's occlusion graph).
    pub cave_culling: bool,
    /// Near solid terrain culled, and its draws listed, on the GPU (`gfx::gpu_culling`), where it
    /// is offered (`gpu_culling_offer`). Off by default (GPU Culling, Performance graphics); it
    /// applies at once, and no preset sets it, nor does changing it leave the preset. Every save
    /// writes it, so a default turned on later needs a new key, as `batchTranslucent` did. Its
    /// key is `gpuCullingMode`; saves also write `gpuCulling`, which builds from before it read,
    /// and `gpuCullingWritten`, the same value again, so a later change there is told apart
    /// (`Graphics::parse`). An older file's `gpuCulling` reads Auto as Off, because every preset
    /// set Auto then. Auto turns it on only where the CPU limits the frame and it makes the frame
    /// faster (`autotune`).
    pub gpu_culling: GpuCullingMode,
    /// Skip drawing entities hidden behind opaque terrain, synchronously or asynchronously.
    pub entity_culling: EntityCullingMode,
    /// Minimum entity population for coarse AABB culling; zero disables it.
    pub entity_culling_precheck: u32,
    /// Skip particles outside the view or hidden behind opaque terrain.
    pub particle_culling: ParticleCullingMode,
    /// Terrain leaf faces inside a canopy (see [`LeafCullingMode`]); `Off` draws
    /// vanilla's fancy leaves. See [`Graphics::leaf_culling_for`] and
    /// [`crate::packs::replaces_leaves`].
    pub leaf_culling: LeafCullingMode,
    /// Draw regular ice opaque in the solid pass, without its see-through texture.
    pub opaque_ice: bool,
    /// Cache settled shulker-box models.
    pub cache_shulker_boxes: bool,
    /// Cache sign-text geometry.
    pub cache_signs: bool,
    /// Cache decorated pots outside their wobble animation.
    pub cache_decorated_pots: bool,
    /// Cache bells while they are not ringing.
    pub cache_bells: bool,
    /// Cache closed chests, including copper variants.
    pub cache_chests: bool,
    /// Cache banner poles while leaving their flags animated.
    pub cache_banners: bool,
    /// Cache copper-golem statue models.
    pub cache_copper_golem_statues: bool,
    /// Meshed sections uploaded per frame; 0 uploads all that are ready.
    pub chunk_updates: u32,
    /// Section mesh bytes uploaded per frame (`Renderer::mesh_upload_bytes`), in KiB; 0 is
    /// unlimited.
    pub upload_budget_kib: u32,
    /// The block textures' video memory (their top mip level), in MiB; 0 leaves it to
    /// Sunrise (`sprites::DEFAULT_TEXTURE_BUDGET`). Applies when resources next load.
    pub texture_budget_mib: u32,
    pub sky: bool,
    pub fog: bool,
    pub weather: bool,
    pub animated_textures: bool,
    /// Dithers the small mip levels of cutouts from 64 texels up, so a high-resolution pack's
    /// fine plants keep their coverage in the distance; off is vanilla's look.
    pub dither_cutout_mips: bool,
    pub present_mode: PresentMode,
    pub pacing: Pacing,
    /// Chunk worker threads; 0 uses every core but one. Applies at the next start.
    pub workers: u32,
    /// Parallel Tick (Performance graphics, beside Worker Threads): applies from the next tick,
    /// and no preset sets it.
    pub parallel_tick: ParallelTickMode,
    /// World resolution as a percentage of the window's (50..=200).
    pub resolution_scale: u32,
    /// Dynamic Resolution: below 100%, `resolution_scale` is the floor, and the scale rises
    /// toward 100% while the GPU keeps `target_fps` (`crate::dynamic_resolution`). Off by default.
    pub dynamic_resolution: bool,
    /// The frame rate Dynamic Resolution keeps (30..=240).
    pub target_fps: u32,
    /// FXAA over the world.
    pub fxaa: bool,
    /// TAA over the world (FXAA is off while it is on).
    pub taa: bool,
    /// TAA upscaling; anything but `Native` comes with `taa` on.
    pub upscaling: Upscaling,
    /// How much the upscaled picture is sharpened, 0..=100 (percent of the most).
    pub upscaling_sharpness: u32,
    /// F2 screenshots at this many times the game's resolution: 1, 2, 4 or 8.
    pub screenshot_quality: u32,
    /// Frame generation (Sunrise setting), off by default.
    pub frame_generation: FrameGeneration,
    /// HDR output (HDR10, or scRGB), where the display path offers it.
    pub hdr: HdrMode,
    /// HDR paper white (where SDR white sits), in nits; 0 is Auto: the desktop's SDR
    /// white, as the system reports it ([`Graphics::paper_white_nits`]).
    pub hdr_paper_white: u32,
    /// HDR peak brightness the world's highlights reach, in nits (200..=10 000); 0 is Auto:
    /// what the system reports for the display ([`Graphics::peak_nits`]).
    pub hdr_peak: u32,
    /// HDR black level: the display's darkest black, in hundredths of a nit; 0, the default,
    /// lifts nothing. Shadows are lifted onto it, and the HDR metadata says it.
    pub hdr_black_level: u32,
    /// HDR brightness of the HUD and menus, in nits; 0 is Auto: at paper white
    /// ([`Graphics::ui_nits`]). The first-person hand stays at the world's.
    pub hdr_ui_nits: u32,
    /// HDR Lighting: Sunrise's lift of light sources and the sun above paper white; lit surfaces
    /// stay at it. Off, HDR output shows the same picture as SDR, for shader packs or the vanilla
    /// look.
    pub hdr_lighting: bool,
    /// The graphics driver whose last start ended before HDR output showed a frame (the
    /// marker found, [`HDR_MARKER`]): a window on it stays SDR whatever the mode, until the
    /// mode is changed or the window starts on another driver ([`Graphics::hdr_held`]).
    /// Empty for a marker that named no driver: the first one seen holds it.
    pub hdr_failed_start: Option<String>,
    /// Battery mode: at most 60 frames per second in a world and 30 in menus
    /// or behind other windows, and half the worker threads. Off by default;
    /// it changes when frames are drawn, never what they show or the ticks.
    pub battery: bool,
    /// Reuse the shader pack's last shadow map when sun, view, scene revision and
    /// pack uniforms still match. Off by default: vanilla loaders redraw every frame
    /// (or every `shadowInterval`), and a hit with a stale key shows old shadows.
    pub shadow_cache: bool,
    /// The graphics API (Windows only; see `GraphicsApi`).
    pub api: GraphicsApi,
    /// Translucent quads in vertex buffers of their own (`gfx`'s translucent arena), so their
    /// back-to-front draws go out in a few calls, for a little more video memory. On by
    /// default (Translucent Batching, Advanced graphics); read when a renderer is made (start,
    /// resource-pack reload), where it is offered (`translucent_batching_offered`). Its key is
    /// `batchTranslucent`: `translucentBatching`, which every save wrote as false while it was
    /// off by default and had no switch, stays ignored.
    pub translucent_batching: bool,
    /// Smooth Gradients (HDR page, on by default): with HDR output on, the frame is drawn in
    /// 16 bits, so dark gradients don't band (`Renderer::frame_format`). Read when a renderer
    /// is made (start, resource-pack reload), like `translucent_batching`, where the renderer's
    /// device draws it (`EffectiveOutput::wide_frame_supported`).
    pub hdr_smooth_gradients: bool,
    /// Hardware ray tracing (ray queries): asked of a device whose adapter offers it,
    /// when this is on (off by default). Falls back to a plain device when the
    /// ray-tracing one fails to open.
    pub ray_tracing: bool,
    /// Mali Fast Terrain (experimental): Adreno's cheaper solid terrain, flat draws and quad cache
    /// on a Mali GPU behind Android's Vulkan (`gfx::adreno::adreno_vulkan`). Off by default; saved
    /// only when on.
    pub mali_fast_terrain: bool,
    /// Starling: Submit Thread, the frame's commands finished, submitted and presented on a thread of
    /// their own (`gfx::submit`). On by default; saved only when off. Applies at the next start.
    pub submit_thread: bool,
    /// Starling: Turn Off Heavy Packs, the safeguard that turns the picked shader pack off when the
    /// graphics device is lost with it on (`shader_pack_lost_device`). On by default; saved only
    /// when off, for a player who would rather keep the pack and try again.
    pub shader_pack_guard: bool,
    /// The native `sunrise:<manifest-id>` or classic filename picked in `shaderpacks/`; empty: none. Its key is
    /// not `shaderPack`, which versions before the clean-room rewrite saved and which stays
    /// ignored.
    pub shader_pack: String,
    /// The picked `shaders/` pack's profile (`profile.<name>`): empty for
    /// `SUNRISE_SHADER_PROFILE`'s, `default` for the pack's own defaults.
    pub shader_profile: String,
    /// Iris compatibility (Sunrise Settings › Shaders), by the pack's file or folder name in
    /// `shaderpacks/`, for the packs where the player chose On or Off; any other pack is on
    /// Auto. Kept by name, apart from the pack's own options and profiles, so a pack replaced
    /// under the same name keeps it. Each is a `shaderPackIrisCompat:<on|off>:<name>` line.
    pub iris_compat: std::collections::BTreeMap<String, IrisCompat>,
}

/// Whether a shader pack gets `IS_IRIS` and `IRIS_VERSION`, the macros that select its Iris path
/// (decision D-8 in docs/cleanroom/).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IrisCompat {
    /// When its programs test them (`sunrise_shaders::asks_for_identity`).
    #[default]
    Auto,
    On,
    Off,
}

impl IrisCompat {
    /// The mode after this one, as the switch steps it (before it with `back`).
    pub fn step(self, back: bool) -> Self {
        match (self, back) {
            (Self::Auto, false) | (Self::Off, true) => Self::On,
            (Self::On, false) | (Self::Auto, true) => Self::Off,
            (Self::Off, false) | (Self::On, true) => Self::Auto,
        }
    }
    /// Its word in `sunrise-graphics.txt`; Auto is never written.
    fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

impl Graphics {
    /// The Iris compatibility chosen for pack `name`.
    pub fn iris_compat_of(&self, name: &str) -> IrisCompat {
        self.iris_compat.get(name).copied().unwrap_or_default()
    }
    /// Chooses `mode` for pack `name`; Auto forgets the choice.
    pub fn set_iris_compat(&mut self, name: &str, mode: IrisCompat) {
        match mode {
            IrisCompat::Auto => _ = self.iris_compat.remove(name),
            mode => _ = self.iris_compat.insert(name.to_owned(), mode),
        }
    }
}
impl Default for Graphics {
    fn default() -> Self {
        Self {
            unclaimed: Vec::new(),
            preset: Preset::Custom,
            lod_distance: 0,
            far_detail: FarDetail::Full,
            blue_map: crate::bluemap::Settings::default(),
            cave_culling: true,
            gpu_culling: GpuCullingMode::Off,
            entity_culling: EntityCullingMode::Off,
            entity_culling_precheck: 64,
            particle_culling: ParticleCullingMode::Off,
            leaf_culling: LeafCullingMode::Off,
            opaque_ice: false,
            cache_shulker_boxes: false,
            // Sign text has used its renderer cache independently of the new model caches.
            cache_signs: true,
            cache_decorated_pots: false,
            cache_bells: false,
            cache_chests: false,
            cache_banners: false,
            cache_copper_golem_statues: false,
            chunk_updates: 0,
            upload_budget_kib: 0,
            texture_budget_mib: 0,
            sky: true,
            fog: true,
            weather: true,
            animated_textures: true,
            dither_cutout_mips: false,
            present_mode: PresentMode::Auto,
            pacing: Pacing::Efficient,
            workers: 0,
            parallel_tick: ParallelTickMode::Off,
            resolution_scale: 100,
            dynamic_resolution: false,
            target_fps: 60,
            fxaa: false,
            taa: false,
            upscaling: Upscaling::Native,
            upscaling_sharpness: 85,
            screenshot_quality: 1,
            frame_generation: FrameGeneration::Off,
            hdr: HdrMode::Off,
            hdr_paper_white: 0,
            hdr_peak: 0,
            hdr_black_level: 0,
            hdr_ui_nits: 0,
            hdr_lighting: true,
            hdr_failed_start: None,
            battery: false,
            shadow_cache: false,
            api: GraphicsApi::Auto,
            translucent_batching: true,
            hdr_smooth_gradients: true,
            ray_tracing: false,
            mali_fast_terrain: false,
            submit_thread: true,
            shader_pack_guard: true,
            shader_pack: String::new(),
            shader_profile: String::new(),
            iris_compat: std::collections::BTreeMap::new(),
        }
    }
}
fn bool_text(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}
impl Graphics {
    /// Clamp every bounded numeric field to the limits `parse` gives them, for the mod API's
    /// live writes (`ClientOptionsClientHost::apply_render_controls`).
    pub fn normalize(&mut self) {
        self.entity_culling_precheck = self.entity_culling_precheck.min(512);
        self.chunk_updates = self.chunk_updates.min(512);
        self.upload_budget_kib = self.upload_budget_kib.min(65536);
        self.texture_budget_mib = self.texture_budget_mib.min(16384);
        self.workers = self.workers.min(64);
        self.resolution_scale = self.resolution_scale.clamp(50, 200);
        self.target_fps = self.target_fps.clamp(30, 240);
        self.upscaling_sharpness = self.upscaling_sharpness.min(100);
        if !SCREENSHOT_QUALITIES.contains(&self.screenshot_quality) {
            self.screenshot_quality = match self.screenshot_quality {
                0..=1 => 1,
                2..=3 => 2,
                4..=7 => 4,
                _ => 8,
            };
        }
        self.hdr_paper_white = nits_setting(self.hdr_paper_white);
        self.hdr_ui_nits = nits_setting(self.hdr_ui_nits);
        self.hdr_peak = match self.hdr_peak {
            0 => 0,
            n => n.clamp(200, 10_000),
        };
        self.hdr_black_level = self.hdr_black_level.min(100);
    }
    pub fn load(dir: &Path) -> Self {
        let text = fs::read_to_string(dir.join(FILE)).unwrap_or_default();
        Self::load_text(dir, &text)
    }

    /// Load the shared settings text already read for the registered stores.
    pub(super) fn load_text(dir: &Path, text: &str) -> Self {
        let mut g = Self::parse(text);
        g.blue_map.servers = match fs::read_to_string(dir.join(crate::bluemap::SERVERS_FILE)) {
            Ok(text) => crate::bluemap::Settings::parse_servers(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                log::warn!("{}: {e}; no BlueMap is named", crate::bluemap::SERVERS_FILE);
                Vec::new()
            }
        };
        let marker = dir.join(HDR_MARKER);
        if let Ok(text) = fs::read_to_string(&marker)
            && fs::remove_file(&marker).is_ok()
            && g.hdr != HdrMode::Off
        {
            g.hdr_failed_start = Some(marker_driver(&text).to_owned());
            g.save(dir);
            log::warn!(
                "the last start ended before HDR output showed a frame; HDR output stays off with that graphics driver until the HDR mode is changed (graphics option hdrFailedStart, in {FILE})"
            );
        }
        // Starling: and only when the process that left it crashed or hung (`ended_without_crash`).
        let marker = dir.join(RENDERER_MARKER);
        let written = fs::metadata(&marker).and_then(|m| m.modified()).ok();
        let mut driver_died = fs::remove_file(&marker).is_ok();
        if driver_died && ended_without_crash(written) {
            driver_died = false;
            log::info!(
                "the last start ended before its first frame, closed or killed but not in a crash: \
                 the graphics API stays {}",
                g.api.name()
            );
        }
        // The pipelines the driver compiled before (`gfx::vulkan_pipeline_cache`) go too: data a
        // driver dies reading would otherwise end every start that goes back to Vulkan.
        #[cfg(target_os = "android")]
        if driver_died {
            let _ = fs::remove_file(crate::gfx::vulkan_pipeline_cache(
                &crate::logging::private_home(),
            ));
        }
        if driver_died
            && cfg!(target_os = "android")
            // A custom GPU driver keeps Vulkan: its own start counter (gpu_drivers::note_start)
            // sets it aside after repeated crashes, instead of swinging the API to OpenGL ES.
            && crate::gpu_drivers::active().is_none()
            && after_driver_crash(g.api) != g.api
        {
            g.api = after_driver_crash(g.api);
            g.save(dir);
            log::warn!(
                "the last start ended inside the graphics driver before its first frame; the \
                 graphics API is OpenGL ES now (Video Settings, or graphicsApi in {FILE})"
            );
        }
        // Ray Tracing (experimental, #470): the renderers this start makes read it.
        RAY_TRACING_WANTED.store(g.ray_tracing, std::sync::atomic::Ordering::Relaxed);
        MALI_FAST_TERRAIN_WANTED.store(g.mali_fast_terrain, std::sync::atomic::Ordering::Relaxed);
        SUBMIT_THREAD_WANTED.store(g.submit_thread, std::sync::atomic::Ordering::Relaxed);
        g
    }
    /// Whether HDR output is held back on a window whose graphics driver is `driver`
    /// (`gfx::output::window_driver`): the last start on it ended before HDR output
    /// showed a frame ([`Graphics::hdr_failed_start`]).
    pub(crate) fn hdr_held(&self, driver: &str) -> bool {
        self.hdr_failed_start
            .as_deref()
            .is_some_and(|failed| failed.is_empty() || failed == driver)
    }
    /// The window's renderer runs on `driver`: a failed start that named no driver is this
    /// one's now, and another driver's (a driver update, another GPU) is dropped, so HDR output
    /// is tried again. True when it changed.
    pub fn settle_failed_start(&mut self, driver: &str) -> bool {
        match self.hdr_failed_start.as_deref() {
            Some("") => self.hdr_failed_start = Some(driver.to_owned()),
            Some(failed) if failed != driver => self.hdr_failed_start = None,
            _ => return false,
        }
        true
    }
    /// `before`, as Undo brings it back, but never the hold on a driver HDR output failed to
    /// start on: that stays as it is now, and goes when Undo changes the mode, as any change of
    /// the mode drops it.
    pub(crate) fn undone_to(&self, before: &Self) -> Self {
        Self {
            hdr_failed_start: self
                .hdr_failed_start
                .clone()
                .filter(|_| self.hdr == before.hdr),
            ..before.clone()
        }
    }
    pub fn parse(text: &str) -> Self {
        let mut g = Self::default();
        // UI Brightness: `hdrUiNits`, else an older file's share of Paper White.
        let (mut ui_nits, mut ui_share) = (None, None);
        // GPU Culling: `gpuCullingMode`, an older build's `gpuCulling`, and the marker beside it.
        let (mut gpu_culling, mut gpu_culling_before, mut gpu_culling_written) = (None, None, None);
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            let flag = |d: bool| match value {
                "true" => true,
                "false" => false,
                _ => d,
            };
            let number = |d: u32| value.parse().unwrap_or(d);
            match key.trim() {
                "preset" => g.preset = Preset::parse(value),
                "lodDistance" => {
                    g.lod_distance = number(g.lod_distance).min(crate::lod::MAX_CHUNKS)
                }
                "farDetail" => g.far_detail = FarDetail::parse(value),
                "blueMapRadius" => {
                    if let Some(radius) = crate::bluemap::Settings::parse_radius(value) {
                        g.blue_map.radius = radius;
                    }
                }
                "caveCulling" => g.cave_culling = flag(g.cave_culling),
                "gpuCullingMode" => gpu_culling = Some(GpuCullingMode::parse(value, g.gpu_culling)),
                "gpuCulling" => {
                    gpu_culling_before = Some(GpuCullingMode::parse(value, g.gpu_culling))
                }
                "gpuCullingWritten" => {
                    gpu_culling_written = Some(GpuCullingMode::parse(value, g.gpu_culling))
                }
                "entityCulling" => g.entity_culling = EntityCullingMode::parse(value),
                "entityCullingPrecheck" => {
                    g.entity_culling_precheck = number(g.entity_culling_precheck).min(512)
                }
                "particleCulling" => g.particle_culling = ParticleCullingMode::parse(value),
                "leafCulling" => g.leaf_culling = LeafCullingMode::parse(value),
                "opaqueIce" => g.opaque_ice = flag(g.opaque_ice),
                "parallelTick" => g.parallel_tick = ParallelTickMode::parse(value),
                "blockEntityCache" => {
                    let enabled = flag(false);
                    g.cache_shulker_boxes = enabled;
                    g.cache_signs = enabled;
                    g.cache_decorated_pots = enabled;
                    g.cache_bells = enabled;
                    g.cache_chests = enabled;
                    g.cache_banners = enabled;
                    g.cache_copper_golem_statues = enabled;
                }
                "blockEntityCacheShulkerBoxes" => {
                    g.cache_shulker_boxes = flag(g.cache_shulker_boxes)
                }
                "blockEntityCacheSigns" => g.cache_signs = flag(g.cache_signs),
                "blockEntityCacheDecoratedPots" => {
                    g.cache_decorated_pots = flag(g.cache_decorated_pots)
                }
                "blockEntityCacheBells" => g.cache_bells = flag(g.cache_bells),
                "blockEntityCacheChests" => g.cache_chests = flag(g.cache_chests),
                "blockEntityCacheBanners" => g.cache_banners = flag(g.cache_banners),
                "blockEntityCacheCopperGolemStatues" => {
                    g.cache_copper_golem_statues = flag(g.cache_copper_golem_statues)
                }
                "chunkUpdates" => g.chunk_updates = number(g.chunk_updates).min(512),
                "uploadBudgetKiB" => g.upload_budget_kib = number(g.upload_budget_kib).min(65536),
                "textureBudgetMiB" => {
                    g.texture_budget_mib = number(g.texture_budget_mib).min(16384);
                }
                "sky" => g.sky = flag(g.sky),
                "fog" => g.fog = flag(g.fog),
                "weather" => g.weather = flag(g.weather),
                "animatedTextures" => g.animated_textures = flag(g.animated_textures),
                "ditherCutoutMips" => g.dither_cutout_mips = flag(g.dither_cutout_mips),
                "presentMode" => g.present_mode = PresentMode::parse(value),
                "framePacing" => {
                    g.pacing = if value == "precise" {
                        Pacing::Precise
                    } else {
                        Pacing::Efficient
                    }
                }
                "workers" => g.workers = number(g.workers).min(64),
                "resolutionScale" => g.resolution_scale = number(g.resolution_scale).clamp(25, 200),
                "dynamicResolution" => g.dynamic_resolution = flag(g.dynamic_resolution),
                "targetFps" => g.target_fps = number(g.target_fps).clamp(30, 240),
                "fxaa" => g.fxaa = flag(g.fxaa),
                "taa" => g.taa = flag(g.taa),
                "upscaling" => g.upscaling = Upscaling::parse(value),
                "upscalingSharpness" => {
                    g.upscaling_sharpness = number(g.upscaling_sharpness).min(100)
                }
                "screenshotQuality" => {
                    g.screenshot_quality = Some(number(0))
                        .filter(|q| SCREENSHOT_QUALITIES.contains(q))
                        .unwrap_or(1)
                }
                "frameGeneration" => g.frame_generation = FrameGeneration::parse(value),
                "hdr" => g.hdr = HdrMode::parse(value, g.hdr),
                "hdrLighting" => g.hdr_lighting = flag(g.hdr_lighting),
                "hdrPaperWhite" => g.hdr_paper_white = nits_setting(number(g.hdr_paper_white)),
                "hdrUiNits" => ui_nits = value.parse().ok().map(nits_setting),
                "hdrUiBrightness" => ui_share = value.parse::<u32>().ok(),
                "hdrPeak" => {
                    g.hdr_peak = match number(g.hdr_peak) {
                        0 => 0,
                        n => n.clamp(200, 10_000),
                    }
                }
                "hdrBlackLevel" => g.hdr_black_level = number(g.hdr_black_level).min(100),
                "hdrFailedStart" => g.hdr_failed_start = Some(value.to_owned()),
                "batteryMode" => g.battery = flag(g.battery),
                "shadowCache" => g.shadow_cache = flag(g.shadow_cache),
                "batchTranslucent" => g.translucent_batching = flag(g.translucent_batching),
                "hdrSmoothGradients" => g.hdr_smooth_gradients = flag(g.hdr_smooth_gradients),
                "rayTracing" => g.ray_tracing = flag(g.ray_tracing),
                "maliFastTerrain" => g.mali_fast_terrain = flag(g.mali_fast_terrain),
                "submitThread" => g.submit_thread = flag(g.submit_thread),
                "shaderPackGuard" => g.shader_pack_guard = flag(g.shader_pack_guard),
                "graphicsApi" => g.api = GraphicsApi::from_name(value).unwrap_or_default(),
                "pickedShaderPack" => g.shader_pack = value.to_owned(),
                // Starling's pick before it took this page's key (`off`: none).
                "shaders" if g.shader_pack.is_empty() && value != "off" => {
                    g.shader_pack = value.to_owned()
                }
                "shadersProfile" => g.shader_profile = value.to_owned(),
                // The mode, then the pack's name, which may hold `:` itself; a later line wins.
                "shaderPackIrisCompat" => {
                    let (mode, name) = value.split_once(':').unwrap_or((value, ""));
                    let mode = match mode {
                        "on" => IrisCompat::On,
                        "off" => IrisCompat::Off,
                        _ => continue,
                    };
                    if !name.is_empty() {
                        g.set_iris_compat(name, mode);
                    }
                }
                // Keys older versions saved that no setting or store reads: dropped on the next save.
                "level" | "shaderPack" | "hdrKey" | "cullLeaves" | "translucentBatching" => {}
                key => g.unclaimed.push((key.to_owned(), value.to_owned())),
            }
        }
        // The share was 25 to 100% of Paper White. 100% is Auto, and so is any share of an
        // Auto Paper White, whose nits the file doesn't hold; another share of a Paper White set
        // by hand is its nits, to the nearest step.
        g.hdr_ui_nits = ui_nits.unwrap_or(match (ui_share, g.hdr_paper_white) {
            (Some(share), paper) if share < 100 && paper != 0 => {
                ((paper * share.max(25) + 500) / 1000).max(1) * 10
            }
            _ => 0,
        });
        // A build from before `gpuCullingMode` reads and saves only `gpuCulling`, and keeps the
        // lines it doesn't know as they were. Its presets all set Auto, so its Auto reads as Off
        // once: what it holds is a preset's, not a choice. This build saves `gpuCulling` with
        // the same value as `gpuCullingWritten`, so where the two differ such a build changed
        // it later, and its value wins. Otherwise `gpuCullingMode` does, as it does in a file
        // saved without the marker by a build that writes `gpuCullingMode` alone.
        let older = gpu_culling_before.map(|before| match before {
            GpuCullingMode::Auto => GpuCullingMode::Off,
            other => other,
        });
        g.gpu_culling = match (gpu_culling_written, gpu_culling_before) {
            (Some(written), Some(before)) if written != before => older,
            _ => gpu_culling.or(older),
        }
        .unwrap_or(g.gpu_culling);
        g
    }
    pub fn serialize(&self) -> String {
        let mut text = format!(
            "preset:{}\nlodDistance:{}\nfarDetail:{}\ncaveCulling:{}\nentityCulling:{}\nentityCullingPrecheck:{}\nparticleCulling:{}\nleafCulling:{}\nopaqueIce:{}\nblockEntityCacheShulkerBoxes:{}\nblockEntityCacheSigns:{}\nblockEntityCacheDecoratedPots:{}\nblockEntityCacheBells:{}\nblockEntityCacheChests:{}\nblockEntityCacheBanners:{}\nblockEntityCacheCopperGolemStatues:{}\nchunkUpdates:{}\nuploadBudgetKiB:{}\ntextureBudgetMiB:{}\nsky:{}\nfog:{}\nweather:{}\nanimatedTextures:{}\nditherCutoutMips:{}\npresentMode:{}\nframePacing:{}\nworkers:{}\nresolutionScale:{}\ndynamicResolution:{}\ntargetFps:{}\nfxaa:{}\ntaa:{}\nupscaling:{}\nupscalingSharpness:{}\nscreenshotQuality:{}\nframeGeneration:{}\nhdr:{}\nhdrPaperWhite:{}\nhdrPeak:{}\nhdrBlackLevel:{}\nhdrUiNits:{}\nhdrLighting:{}\nbatteryMode:{}\nshadowCache:{}\ngraphicsApi:{}\npickedShaderPack:{}\nshadersProfile:{}\nbatchTranslucent:{}\nhdrSmoothGradients:{}\ngpuCullingMode:{}\ngpuCulling:{}\ngpuCullingWritten:{}\nparallelTick:{}\nrayTracing:{}\n",
            self.preset.name(),
            self.lod_distance,
            self.far_detail.name(),
            bool_text(self.cave_culling),
            self.entity_culling.name(),
            self.entity_culling_precheck,
            self.particle_culling.name(),
            self.leaf_culling.name(),
            bool_text(self.opaque_ice),
            bool_text(self.cache_shulker_boxes),
            bool_text(self.cache_signs),
            bool_text(self.cache_decorated_pots),
            bool_text(self.cache_bells),
            bool_text(self.cache_chests),
            bool_text(self.cache_banners),
            bool_text(self.cache_copper_golem_statues),
            self.chunk_updates,
            self.upload_budget_kib,
            self.texture_budget_mib,
            bool_text(self.sky),
            bool_text(self.fog),
            bool_text(self.weather),
            bool_text(self.animated_textures),
            bool_text(self.dither_cutout_mips),
            self.present_mode.name(),
            match self.pacing {
                Pacing::Efficient => "efficient",
                Pacing::Precise => "precise",
            },
            self.workers,
            self.resolution_scale,
            bool_text(self.dynamic_resolution),
            self.target_fps,
            bool_text(self.fxaa),
            bool_text(self.taa),
            self.upscaling.name(),
            self.upscaling_sharpness,
            self.screenshot_quality,
            self.frame_generation.name(),
            self.hdr.key(),
            self.hdr_paper_white,
            self.hdr_peak,
            self.hdr_black_level,
            self.hdr_ui_nits,
            bool_text(self.hdr_lighting),
            bool_text(self.battery),
            bool_text(self.shadow_cache),
            self.api.name(),
            self.shader_pack,
            self.shader_profile,
            bool_text(self.translucent_batching),
            bool_text(self.hdr_smooth_gradients),
            self.gpu_culling.key(),
            self.gpu_culling.key(),
            self.gpu_culling.key(),
            self.parallel_tick.name(),
            bool_text(self.ray_tracing),
        );
        if let Some(driver) = &self.hdr_failed_start {
            text += &format!("hdrFailedStart:{driver}\n");
        }
        if self.mali_fast_terrain {
            text += "maliFastTerrain:true\n";
        }
        if !self.submit_thread {
            text += "submitThread:false\n";
        }
        if !self.shader_pack_guard {
            text += "shaderPackGuard:false\n";
        }
        for (name, mode) in &self.iris_compat {
            text += &format!("shaderPackIrisCompat:{}:{name}\n", mode.key());
        }
        text += &self.blue_map.serialize();
        text
    }
    /// The settings stores of this file follow these lines (`sunrise_hooks::settings`).
    pub fn save(&self, dir: &Path) {
        use sunrise_hooks::settings::engine;
        // A game built without `sunrise-extras` never writes the file (`Settings::load`).
        if !crate::options_ui::sunrise_extras() {
            return;
        }
        let mut text = self.serialize();
        let mut stores = String::new();
        engine::append(FILE, &mut stores);
        let written = engine::keys(&stores);
        for (key, value) in &self.unclaimed {
            if !written.contains(&key.as_str()) {
                text.push_str(key);
                text.push(':');
                text.push_str(value);
                text.push('\n');
            }
        }
        text.push_str(&stores);
        let _ = fs::write(dir.join(FILE), text);
    }
    /// Paper white, in nits: the player's, or on Auto the desktop's SDR white as the
    /// system `reported` it for the renderer's display, else 203 (BT.2408's reference white).
    pub(crate) fn paper_white_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_paper_white {
            0 => reported.map_or(203, |r| r.paper_white),
            n => n,
        }
    }
    /// The HUD and menus' brightness, in nits: the player's, or on Auto paper white's.
    pub(crate) fn ui_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_ui_nits {
            0 => self.paper_white_nits(reported),
            n => n,
        }
    }
    /// The peak the world's highlights reach, in nits: the player's, or on Auto
    /// what the system `reported`, else 1000.
    pub(crate) fn peak_nits(&self, reported: Option<Reported>) -> u32 {
        match self.hdr_peak {
            0 => reported.map_or(1000, |r| r.peak),
            n => n,
        }
    }
    /// How HDR is set up for the display the system `reported`.
    pub(crate) fn hdr_setup(&self, reported: Option<Reported>) -> HdrSetup {
        match reported {
            None => HdrSetup::Unknown,
            Some(_) if self.hdr_peak != 0 || self.hdr_paper_white != 0 => HdrSetup::Changed,
            Some(r) if r.peak_guessed => HdrSetup::Guessed,
            Some(_) => HdrSetup::Automatic,
        }
    }
    /// The black level, in nits. Not the system's: files from before saved 0 for that
    /// (Auto), and a reported black would lift every display's shadows by default.
    pub(crate) fn black_level_nits(&self) -> f32 {
        self.hdr_black_level as f32 / 100.0
    }
    /// Worker threads for chunk generation and meshing.
    pub fn worker_threads(&self) -> usize {
        if self.workers > 0 {
            return self.workers as usize;
        }
        // Vanilla's count (Util.maxAllowedExecutorThreads: every core but
        // one). The pool never takes every core: a pool that fills them all
        // starves the render and server threads, and the frame rate collapses
        // while the workers saturate the CPU and its memory bandwidth. One
        // core left is enough with the workers behind those two threads
        // (sunrise_threads: niced on Linux; on macOS and Windows the server
        // and render threads are raised above four cores, where vanilla
        // raises its server thread). Leaving two idled a core of a 4-thread
        // laptop while a world loaded: a teleport there took ~15% longer. On Apple
        // silicon only the performance cores count (sunrise_threads::default_workers).
        // A phone leaves two, as Starling was measured with: half its cores are small ones, and
        // a hot phone slows every core down.
        let auto = if cfg!(target_os = "android") {
            sunrise_threads::worker_count().saturating_sub(2).max(1)
        } else {
            sunrise_threads::jobs::default_threads()
        };
        if self.battery { auto.div_ceil(2) } else { auto }
    }
    /// The frame cap battery mode adds: 60 in a world, 30 in menus without a
    /// world or while another window has focus.
    pub fn battery_limit(&self, limit: i32, in_world: bool, focused: bool) -> i32 {
        if !self.battery {
            limit
        } else if in_world && focused {
            limit.min(60)
        } else {
            limit.min(30)
        }
    }
}

#[path = "graphics_preset.rs"]
mod preset;
#[path = "graphics/starling.rs"]
mod starling;
#[allow(unused_imports)]
pub use self::starling::*;
pub use preset::apply_preset;

#[cfg(test)]
mod tests {
    #[path = "starling.rs"]
    mod starling;
    #[allow(unused_imports)]
    use self::starling::*;
    use super::*;

    /// UI Brightness is saved in nits, 0 for Auto. An older file's share of Paper White reads
    /// as Auto at 100% or with Paper White on Auto, else as that share of it to the nearest step.
    #[test]
    fn ui_brightness_round_trips_in_nits_and_reads_older_shares() {
        for (file, nits) in [
            ("", 0),
            ("hdrUiNits:0\n", 0),
            ("hdrUiNits:160\n", 160),
            ("hdrUiNits:5\n", 10),
            ("hdrUiNits:9000\n", 480),
            ("hdrUiNits:x\n", 0),
            // Older files: 100% is Auto,
            ("hdrPaperWhite:200\nhdrUiBrightness:100\n", 0),
            // any share of Paper White's Auto too,
            ("hdrUiBrightness:60\n", 0),
            ("hdrPaperWhite:0\nhdrUiBrightness:25\n", 0),
            // and another share of a Paper White set by hand is its nits.
            ("hdrPaperWhite:200\nhdrUiBrightness:60\n", 120),
            ("hdrUiBrightness:50\nhdrPaperWhite:203\n", 100),
            ("hdrPaperWhite:250\nhdrUiBrightness:75\n", 190),
            ("hdrPaperWhite:10\nhdrUiBrightness:25\n", 10),
            ("hdrPaperWhite:480\nhdrUiBrightness:10\n", 120),
            // The new key wins over the old one.
            (
                "hdrPaperWhite:200\nhdrUiBrightness:60\nhdrUiNits:300\n",
                300,
            ),
            ("hdrUiNits:0\nhdrPaperWhite:200\nhdrUiBrightness:60\n", 0),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_ui_nits, nits, "{file}");
            let saved = g.serialize();
            assert!(!saved.contains("hdrUiBrightness"), "{file}");
            assert!(saved.contains(&format!("\nhdrUiNits:{nits}\n")), "{file}");
            assert_eq!(Graphics::parse(&saved), g, "{file}");
        }
        let mut g = Graphics::default();
        assert_eq!(g.ui_nits(None), 203);
        let reported = Some(Reported {
            paper_white: 300,
            peak: 1000,
            peak_guessed: false,
        });
        assert_eq!(g.ui_nits(reported), 300);
        g.hdr_paper_white = 120;
        assert_eq!(g.ui_nits(reported), 120);
        g.hdr_ui_nits = 400;
        assert_eq!((g.ui_nits(None), g.ui_nits(reported)), (400, 400));
    }

    #[test]
    fn hdr_setup_offers_calibration_where_the_peaks_source_is_unknown() {
        let wayland = Reported {
            paper_white: 203,
            peak: 1015,
            peak_guessed: false,
        };
        let windows = Reported {
            paper_white: 400,
            peak: 1000,
            peak_guessed: true,
        };
        let mut g = Graphics::default();
        assert_eq!(g.hdr_setup(None), HdrSetup::Unknown);
        assert_eq!(g.hdr_setup(Some(wayland)), HdrSetup::Automatic);
        assert_eq!(g.hdr_setup(Some(windows)), HdrSetup::Guessed);
        // Auto still takes the reported peak, over the 1000-nit default.
        assert_eq!(g.peak_nits(Some(windows)), 1000);
        assert_eq!(g.paper_white_nits(Some(windows)), 400);
        for (peak, paper_white) in [(800, 0), (0, 240)] {
            (g.hdr_peak, g.hdr_paper_white) = (peak, paper_white);
            assert_eq!(g.hdr_setup(Some(windows)), HdrSetup::Changed);
            assert_eq!(g.hdr_setup(Some(wayland)), HdrSetup::Changed);
            assert_eq!(g.hdr_setup(None), HdrSetup::Unknown);
        }
    }

    #[test]
    fn hdr_modes_keep_boolean_files_and_round_trip_auto() {
        assert_eq!(Graphics::parse("").hdr, HdrMode::Off);
        for (value, expected) in [
            ("true", HdrMode::On),
            ("false", HdrMode::Off),
            ("on", HdrMode::On),
            ("off", HdrMode::Off),
            ("auto", HdrMode::Auto),
            ("unknown", HdrMode::Off),
        ] {
            let g = Graphics::parse(&format!("hdr:{value}\n"));
            assert_eq!(g.hdr, expected, "{value}");
            assert_eq!(Graphics::parse(&g.serialize()).hdr, expected);
            let saved = g.serialize();
            let value = saved.lines().find_map(|l| l.strip_prefix("hdr:")).unwrap();
            // The old boolean parser keeps its Off default for an unknown value.
            assert_eq!(value == "true", expected == HdrMode::On);
        }
        assert_eq!(Graphics::parse("hdr:true\nhdr:unknown\n").hdr, HdrMode::On);
    }

    #[test]
    fn the_api_choice_matches_the_system() {
        let choices = GraphicsApi::choices();
        if cfg!(windows) {
            assert_eq!(choices, GraphicsApi::ALL);
        } else if cfg!(target_os = "macos") {
            assert_eq!(choices, [GraphicsApi::Auto]);
        } else {
            assert_eq!(
                choices,
                [GraphicsApi::Auto, GraphicsApi::Vulkan, GraphicsApi::OpenGl]
            );
        }
    }

    #[cfg(feature = "sunrise-extras")]
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sunrise-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(feature = "sunrise-extras")]
    #[test]
    fn saving_without_a_store_preserves_its_setting() {
        let dir = scratch("graphics-unclaimed");
        fs::write(dir.join(FILE), "overlay:graph\n").unwrap();
        let mut graphics = Graphics::load(&dir);
        graphics.lod_distance = 12;
        graphics.save(&dir);
        let saved = fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(Graphics::parse(&saved).lod_distance, 12);
        assert_eq!(
            saved
                .lines()
                .filter(|line| *line == "overlay:graph")
                .count(),
            1
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// A start that finds the marker (HDR output took the last one down) keeps the mode the
    /// player chose and saves the driver the marker names; HDR Off saves nothing.
    #[cfg(feature = "sunrise-extras")]
    #[test]
    fn a_marker_keeps_the_mode_and_holds_the_driver_it_names() {
        let driver = "Vulkan 10de:2684 NVIDIA GeForce RTX 4090; NVIDIA; 581.57";
        for mode in HdrMode::ALL {
            let dir = scratch(&format!("hdr-marker-{mode:?}"));
            let saved = Graphics {
                hdr: mode,
                ..Graphics::default()
            };
            saved.save(&dir);
            fs::write(dir.join(HDR_MARKER), hdr_marker_text(driver)).unwrap();
            let g = Graphics::load(&dir);
            let failed = (mode != HdrMode::Off).then(|| driver.to_owned());
            assert_eq!((g.hdr, &g.hdr_failed_start), (mode, &failed), "{mode:?}");
            assert!(!dir.join(HDR_MARKER).exists(), "{mode:?}");
            // Saved for good: the next start, without a marker, reads the same.
            let again = Graphics::load(&dir);
            assert_eq!((again.hdr, again.hdr_failed_start), (mode, failed));
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Today's marker names no driver: it holds whichever driver the window starts on first,
    /// and is that driver's from then on.
    #[cfg(feature = "sunrise-extras")]
    #[test]
    fn a_marker_without_a_driver_holds_the_first_one_seen() {
        let dir = scratch("hdr-marker-legacy");
        Graphics {
            hdr: HdrMode::Auto,
            ..Graphics::default()
        }
        .save(&dir);
        fs::write(dir.join(HDR_MARKER), "HDR output was being switched on\n").unwrap();
        let mut g = Graphics::load(&dir);
        assert_eq!(
            (g.hdr, g.hdr_failed_start.as_deref()),
            (HdrMode::Auto, Some(""))
        );
        let (first, second) = (
            "Vulkan 10de:2684 GPU; NVIDIA; 1",
            "Dx12 1002:744c GPU; AMD; 2",
        );
        assert!(g.hdr_held(first) && g.hdr_held(second));
        assert!(g.settle_failed_start(first));
        assert!(g.hdr_held(first) && !g.hdr_held(second));
        assert!(!g.settle_failed_start(first));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The window starting on another driver (an update, another GPU) drops the hold, so HDR
    /// output is tried again; on the same driver it stays.
    #[test]
    fn another_driver_drops_the_hold() {
        let held = "Vulkan 10de:2684 GPU; NVIDIA; 581.57";
        let mut g = Graphics {
            hdr: HdrMode::On,
            hdr_failed_start: Some(held.into()),
            ..Graphics::default()
        };
        assert!(!g.settle_failed_start(held));
        assert!(g.hdr_held(held));
        assert!(g.settle_failed_start("Vulkan 10de:2684 GPU; NVIDIA; 582.02"));
        assert_eq!((g.hdr, g.hdr_failed_start), (HdrMode::On, None));
        assert!(!Graphics::default().hdr_held(held));
    }

    #[test]
    fn round_trips() {
        let g = Graphics {
            unclaimed: Vec::new(),
            preset: Preset::Balanced,
            lod_distance: 256,
            far_detail: FarDetail::Reduced,
            blue_map: crate::bluemap::Settings {
                radius: 40,
                // In their own file (`bluemap::SERVERS_FILE`).
                servers: Vec::new(),
            },
            cave_culling: false,
            gpu_culling: GpuCullingMode::On,
            entity_culling: EntityCullingMode::Synchronous,
            entity_culling_precheck: 128,
            particle_culling: ParticleCullingMode::Asynchronous,
            leaf_culling: LeafCullingMode::SolidAggressive,
            opaque_ice: true,
            cache_shulker_boxes: true,
            cache_signs: true,
            cache_decorated_pots: true,
            cache_bells: true,
            cache_chests: true,
            cache_banners: true,
            cache_copper_golem_statues: true,
            chunk_updates: 12,
            upload_budget_kib: 4096,
            texture_budget_mib: 1536,
            sky: false,
            fog: false,
            weather: false,
            animated_textures: false,
            dither_cutout_mips: true,
            present_mode: PresentMode::Mailbox,
            pacing: Pacing::Precise,
            workers: 6,
            parallel_tick: ParallelTickMode::Auto,
            resolution_scale: 75,
            dynamic_resolution: false,
            target_fps: 60,
            fxaa: true,
            taa: true,
            upscaling: Upscaling::Balanced,
            upscaling_sharpness: 40,
            screenshot_quality: 4,
            frame_generation: FrameGeneration::Fsr31,
            hdr: HdrMode::On,
            hdr_paper_white: 240,
            hdr_peak: 1400,
            hdr_black_level: 12,
            hdr_ui_nits: 160,
            hdr_lighting: false,
            hdr_failed_start: Some(
                "Vulkan 10de:2684 NVIDIA GeForce RTX 4090; NVIDIA; 581.57".into(),
            ),
            battery: true,
            shadow_cache: true,
            api: GraphicsApi::Dx12,
            translucent_batching: false,
            hdr_smooth_gradients: false,
            ray_tracing: true,
            mali_fast_terrain: true,
            submit_thread: false,
            shader_pack_guard: false,
            shader_pack: "Golden Hour".into(),
            shader_profile: "LOW".into(),
            iris_compat: [
                ("Golden Hour".to_owned(), IrisCompat::Off),
                ("Dawn: v2.zip".to_owned(), IrisCompat::On),
            ]
            .into(),
        };
        assert_eq!(Graphics::parse(&g.serialize()), g);
        // A legacy marker's hold, which names no driver, round-trips too; none writes no line.
        for failed in [Some(String::new()), None] {
            let graphics = Graphics {
                hdr_failed_start: failed,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&graphics.serialize()), graphics);
        }
        assert!(!Graphics::default().serialize().contains("hdrFailedStart"));
        // Turn Off Heavy Packs is on unless the player turned it off, and only off is written.
        assert!(Graphics::default().shader_pack_guard);
        assert!(!Graphics::default().serialize().contains("shaderPackGuard"));
        assert!(!Graphics::parse("shaderPackGuard:false\n").shader_pack_guard);
        for mode in EntityCullingMode::ALL {
            let graphics = Graphics {
                entity_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&graphics.serialize()), graphics);
        }
        for mode in ParticleCullingMode::ALL {
            let graphics = Graphics {
                particle_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(
                Graphics::parse(&graphics.serialize()).particle_culling,
                mode
            );
        }
        assert_eq!(
            Graphics::parse("entityCulling:true\n").entity_culling,
            EntityCullingMode::Synchronous
        );
        assert_eq!(
            Graphics::parse("entityCulling:false\n").entity_culling,
            EntityCullingMode::Off
        );
        // A map named here (a shared instance's, a pack's) is no map.
        assert!(
            Graphics::parse("blueMap:play.example.net https://map.example.net\n")
                .blue_map
                .servers
                .is_empty()
        );
        assert_eq!(Graphics::parse(""), Graphics::default());
        // Translucent Batching is on, in files from before it too; only false turns it off,
        // and only under its key: the old one held the false every save wrote while it was
        // off by default, not a choice.
        assert!(Graphics::default().translucent_batching);
        assert!(!Graphics::parse("batchTranslucent:false\n").translucent_batching);
        // Smooth Gradients is on; its 16-bit frame needs HDR on too (`output::resolve_frame`).
        assert!(Graphics::default().hdr_smooth_gradients);
        assert!(!Graphics::parse("hdr:true\nhdrSmoothGradients:false\n").hdr_smooth_gradients);
        assert!(Graphics::parse("translucentBatching:false\n").translucent_batching);
        // GPU Culling is opt-in: only the file or its switch turns it on.
        assert_eq!(Graphics::default().gpu_culling, GpuCullingMode::Off);
        let read = |text: &str| Graphics::parse(text).gpu_culling;
        // Its key is `gpuCullingMode`, with Auto a third value.
        assert_eq!(read("gpuCullingMode:true\n"), GpuCullingMode::On);
        assert_eq!(read("gpuCullingMode:auto\n"), GpuCullingMode::Auto);
        assert_eq!(read("gpuCullingMode:false\n"), GpuCullingMode::Off);
        assert_eq!(read("gpuCullingMode:maybe\n"), GpuCullingMode::Off);
        // A file from before it has `gpuCulling`, whose Auto every preset wrote: read once as
        // Off. On and Off read as they were, and the new key wins where both are.
        assert_eq!(read("gpuCulling:auto\n"), GpuCullingMode::Off);
        assert_eq!(read("gpuCulling:true\n"), GpuCullingMode::On);
        assert_eq!(read("gpuCulling:false\n"), GpuCullingMode::Off);
        assert_eq!(
            read("gpuCulling:false\ngpuCullingMode:auto\n"),
            GpuCullingMode::Auto
        );
        assert_eq!(
            read("gpuCullingMode:on\ngpuCulling:auto\n"),
            GpuCullingMode::On
        );
        // The next save writes the new key, the old one and the marker, so a later Auto stays
        // Auto.
        let mut chosen = Graphics::parse("gpuCulling:auto\n");
        chosen.gpu_culling = GpuCullingMode::Auto;
        assert!(
            chosen
                .serialize()
                .contains("gpuCullingMode:auto\ngpuCulling:auto\ngpuCullingWritten:auto\n")
        );
        assert_eq!(read(&chosen.serialize()), GpuCullingMode::Auto);
        for mode in GpuCullingMode::ALL {
            let g = Graphics {
                gpu_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&g.serialize()).gpu_culling, mode);
        }
        // 0 is Auto; anything else is a peak, up to PQ's 10 000 nits. Older files' values
        // (up to 2000) read as they were saved.
        for (file, peak) in [
            ("hdrPeak:0\n", 0),
            ("hdrPeak:50\n", 200),
            ("hdrPeak:1234\n", 1234),
            ("hdrPeak:2000\n", 2000),
            ("hdrPeak:3000\n", 3000),
            ("hdrPeak:10000\n", 10_000),
            ("hdrPeak:25000\n", 10_000),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_peak, peak, "{file}");
            assert_eq!(Graphics::parse(&g.serialize()).hdr_peak, peak, "{file}");
        }
        assert_eq!(Graphics::parse("hdrPeak:3000\n").peak_nits(None), 3000);
        // The black level is what's saved, in hundredths of a nit: 0 (Auto in older files)
        // lifts nothing, and the most is a nit.
        for (file, hundredths, nits) in [
            ("", 0, 0.0),
            ("hdrBlackLevel:0\n", 0, 0.0),
            ("hdrBlackLevel:5\n", 5, 0.05),
            ("hdrBlackLevel:100\n", 100, 1.0),
            ("hdrBlackLevel:250\n", 100, 1.0),
        ] {
            let g = Graphics::parse(file);
            assert_eq!(g.hdr_black_level, hundredths, "{file}");
            assert_eq!(g.black_level_nits(), nits, "{file}");
            assert_eq!(Graphics::parse(&g.serialize()), g, "{file}");
        }
        assert_eq!(Graphics::parse("hdrPaperWhite:0\n").hdr_paper_white, 0);
        assert_eq!(Graphics::parse("hdrPaperWhite:5\n").hdr_paper_white, 10);
        // Only the button's choices.
        assert_eq!(
            Graphics::parse("screenshotQuality:8\n").screenshot_quality,
            8
        );
        assert_eq!(
            Graphics::parse("screenshotQuality:3\n").screenshot_quality,
            1
        );
        assert_eq!(
            Graphics::parse("screenshotQuality:16\n").screenshot_quality,
            1
        );
        // The old menus' Simple / Advanced choice is ignored, and so is the
        // shader pack older versions saved.
        assert_eq!(Graphics::parse("level:advanced\n"), Graphics::default());
        assert_eq!(
            Graphics::parse("shaderPack:Pack.zip\n"),
            Graphics::default()
        );
        // The HDR page's old shortcut key loads as nothing, and the next save drops it.
        let old = Graphics::parse("hdr:true\nhdrKey:key.keyboard.h\nhdrPeak:1000\n");
        assert_eq!((old.hdr, old.hdr_peak), (HdrMode::On, 1000));
        assert!(!old.serialize().contains("hdrKey"));
        assert_eq!(
            Graphics::parse(
                "workers:abc\nsky:maybe\ncullLeaves:true\nentityCulling:maybe\nleafCulling:maybe\n"
            ),
            Graphics::default()
        );
    }

    /// Iris compatibility is kept by pack name, one line each: a name with `:` in it, a
    /// later line over an earlier one, and Auto chosen again forgets the pack; an unknown mode
    /// or a line without a name is ignored. Nothing is written while every pack is on Auto.
    #[test]
    fn iris_compatibility_is_kept_by_pack_name() {
        let g = Graphics::parse(
            "shaderPackIrisCompat:off:A.zip\nshaderPackIrisCompat:on:B: v2\n\
             shaderPackIrisCompat:on:A.zip\nshaderPackIrisCompat:maybe:C\n\
             shaderPackIrisCompat:off\nshaderPackIrisCompat:auto:D\n",
        );
        assert_eq!(
            g.iris_compat,
            [
                ("A.zip".to_owned(), IrisCompat::On),
                ("B: v2".to_owned(), IrisCompat::On),
            ]
            .into()
        );
        assert!(g.unclaimed.is_empty(), "{:?}", g.unclaimed);
        assert_eq!(g.iris_compat_of("C"), IrisCompat::Auto);
        let mut g = g;
        g.set_iris_compat("B: v2", IrisCompat::Off);
        g.set_iris_compat("A.zip", IrisCompat::Auto);
        let text = g.serialize();
        assert!(
            text.contains("\nshaderPackIrisCompat:off:B: v2\n"),
            "{text}"
        );
        assert!(!text.contains("A.zip"), "{text}");
        assert_eq!(Graphics::parse(&text).iris_compat, g.iris_compat);
        assert!(!Graphics::default().serialize().contains("IrisCompat"));
        // The switch steps Auto, On, Off and back round.
        let steps: Vec<_> = std::iter::successors(Some(IrisCompat::Auto), |m| Some(m.step(false)))
            .take(4)
            .collect();
        use IrisCompat::{Auto, Off, On};
        assert_eq!(steps, [Auto, On, Off, Auto]);
        assert_eq!(
            (Auto.step(true), Off.step(true), On.step(true)),
            (Off, On, Auto)
        );
    }

    #[test]
    fn peak_scale_steps_by_50_to_2000_then_by_500_to_10000() {
        let scale: Vec<u32> = (0..=PEAK_STEPS).map(peak_nits_at).collect();
        let fine: Vec<u32> = (200..=2000).step_by(50).collect();
        let coarse: Vec<u32> = (2500..=10_000).step_by(500).collect();
        assert_eq!(scale, [fine, coarse].concat());
        for (step, &nits) in scale.iter().enumerate() {
            assert_eq!(peak_step_of(nits as f32), step as f32);
        }
        // Off the scale, between its neighbours; beyond it, at its ends.
        assert_eq!(peak_step_of(1225.0), 20.5);
        assert_eq!(peak_step_of(3250.0), 38.5);
        assert_eq!(peak_step_of(100.0), 0.0);
        assert_eq!(peak_step_of(20_000.0), PEAK_STEPS as f32);
    }

    #[test]
    fn leaf_culling_round_trips_its_stable_names() {
        assert_eq!(Graphics::default().leaf_culling, LeafCullingMode::Off);
        for mode in LeafCullingMode::ALL {
            let g = Graphics {
                leaf_culling: mode,
                ..Graphics::default()
            };
            assert_eq!(Graphics::parse(&g.serialize()), g, "{mode:?}");
            assert_eq!(
                Graphics::parse(&format!("leafCulling:{}\n", mode.name())).leaf_culling,
                mode
            );
        }
        for text in [
            "leafCulling:other\n",
            "leafCulling:\n",
            "leafCulling:SOLID\n",
        ] {
            assert_eq!(
                Graphics::parse(text).leaf_culling,
                LeafCullingMode::Off,
                "{text:?}"
            );
        }
    }

    /// What a build from before `gpuCullingMode` saves after reading `text`: `gpuCulling` as it
    /// read it (Off without one), or as the player or a preset there set it (`set`), and the
    /// lines it doesn't know after its own, as they were.
    fn saved_by_an_older_build(text: &str, set: Option<&str>) -> String {
        let mut value = "false".to_owned();
        let (mut own, mut kept) = (String::new(), String::new());
        for line in text.lines() {
            match line.split_once(':') {
                Some(("gpuCulling", v)) => value = v.to_owned(),
                Some(("gpuCullingMode" | "gpuCullingWritten", _)) => kept += &format!("{line}\n"),
                _ => own += &format!("{line}\n"),
            }
        }
        format!("{own}gpuCulling:{}\n{kept}", set.unwrap_or(&value))
    }

    #[test]
    fn gpu_culling_keeps_the_last_builds_choice_across_a_downgrade() {
        let saved = |mode| {
            Graphics {
                gpu_culling: mode,
                ..Graphics::default()
            }
            .serialize()
        };
        let read = |text: &str| Graphics::parse(text).gpu_culling;
        let older = saved_by_an_older_build;
        // A file with `gpuCullingMode` alone, saved again by an older build that changed
        // something else: it adds its Off, and the On stays.
        assert_eq!(
            read(&older("gpuCullingMode:true\n", None)),
            GpuCullingMode::On
        );
        // This build's value, saved there with something else changed, stays: every value.
        for mode in GpuCullingMode::ALL {
            assert_eq!(read(&older(&saved(mode), None)), mode);
        }
        // Changed there, the older build's value wins, read its way.
        assert_eq!(
            read(&older(&saved(GpuCullingMode::On), Some("false"))),
            GpuCullingMode::Off
        );
        assert_eq!(
            read(&older(&saved(GpuCullingMode::Off), Some("true"))),
            GpuCullingMode::On
        );
        assert_eq!(
            read(&older(&saved(GpuCullingMode::On), Some("auto"))),
            GpuCullingMode::Off
        );
        // A file from before `gpuCullingMode` reads its Auto as Off; one with the new key alone
        // keeps Auto.
        assert_eq!(read("gpuCulling:auto\n"), GpuCullingMode::Off);
        assert_eq!(read("gpuCullingMode:auto\n"), GpuCullingMode::Auto);
        // A build that writes `gpuCullingMode` alone drops `gpuCulling` and keeps the marker,
        // a line it doesn't know; `mode` is its value as it saves it.
        let mode_alone = |text: &str, mode: &str| {
            text.lines()
                .filter(|line| {
                    !line.starts_with("gpuCulling:") && !line.starts_with("gpuCullingMode:")
                })
                .map(|line| format!("{line}\n"))
                .collect::<String>()
                + &format!("gpuCullingMode:{mode}\n")
        };
        // Its value stands.
        assert_eq!(
            read(&mode_alone(&saved(GpuCullingMode::On), "false")),
            GpuCullingMode::Off
        );
        // Left as is: On here, saved unchanged by a build that writes `gpuCullingMode` alone,
        // then by a build from before it with something else changed, which adds its default
        // `gpuCulling:false`. Back here it reads Off: those builds' own saves write the same
        // bytes as an explicit Off in that older build, so nothing tells the two apart, and Off
        // is kept. The model here compares the lines, not their order.
        let three = older(&mode_alone(&saved(GpuCullingMode::On), "true"), None);
        let sorted = |text: &str| {
            let mut lines: Vec<&str> = text.lines().collect();
            lines.sort_unstable();
            lines.join("\n")
        };
        let explicit_off = older(&saved(GpuCullingMode::On), Some("false"));
        assert_eq!(
            sorted(&three),
            sorted(&explicit_off),
            "the same lines as an explicit Off there"
        );
        assert_eq!(read(&three), GpuCullingMode::Off);
        // Left as is: Auto here, Off there, then a preset there sets Auto again. The older
        // build's last value equals the marker, so Auto, the player's own choice here, reads.
        let there = older(
            &older(&saved(GpuCullingMode::Auto), Some("false")),
            Some("auto"),
        );
        assert_eq!(read(&there), GpuCullingMode::Auto);
    }

    #[test]
    fn presets_leave_gpu_culling_off_and_keep_the_players_choice() {
        // Its picture isn't proven to be vanilla's, so no preset turns it on.
        for preset in Preset::ALL {
            let mut s = crate::settings::Settings::default();
            apply_preset(preset, &mut s);
            assert_eq!(s.sunrise.gpu_culling, GpuCullingMode::Off, "{preset:?}");
        }
        // A choice made in the options, saved Auto included, outlasts every preset.
        for mode in GpuCullingMode::ALL {
            for preset in Preset::ALL {
                let mut s = crate::settings::Settings::default();
                s.sunrise.gpu_culling = mode;
                apply_preset(preset, &mut s);
                assert_eq!(s.sunrise.gpu_culling, mode, "{preset:?}");
                assert_eq!(Graphics::parse(&s.sunrise.serialize()).gpu_culling, mode);
            }
        }
    }

    #[test]
    fn presets_keep_the_leaf_culling_choice() {
        for mode in LeafCullingMode::ALL {
            for preset in Preset::ALL {
                let mut s = crate::settings::Settings::default();
                s.sunrise.leaf_culling = mode;
                apply_preset(preset, &mut s);
                assert_eq!(s.sunrise.leaf_culling, mode, "{preset:?}");
                assert_eq!(Graphics::parse(&s.sunrise.serialize()), s.sunrise);
            }
        }
    }

    #[test]
    fn leaf_culling_falls_back_to_off_only_when_leaves_are_replaced() {
        let g = Graphics {
            leaf_culling: LeafCullingMode::Hollow,
            ..Graphics::default()
        };
        assert_eq!(g.leaf_culling_for(false), LeafCullingMode::Hollow);
        assert_eq!(g.leaf_culling_for(true), LeafCullingMode::Off);
    }

    #[test]
    fn server_pack_ids_are_not_vanilla_models() {
        let g = Graphics::default();
        let selected = ["vanilla"];
        let applied_server_pack = ["server/0123456789abcdef/model-pack.zip"];

        assert!(!g.vanilla_models_with_server_packs(selected, applied_server_pack));

        assert!(g.vanilla_models_with_server_packs(selected, []));
    }

    #[test]
    fn integrated_gpus_other_than_apple_cap_the_lod_distance() {
        let adapter = |name: &str, device_type| wgpu::AdapterInfo {
            name: name.into(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        let hd620 = adapter(
            "Intel(R) HD Graphics 620 (KBL GT2)",
            wgpu::DeviceType::IntegratedGpu,
        );
        let m4 = adapter("Apple M4 Pro", wgpu::DeviceType::IntegratedGpu);
        let discrete = adapter("NVIDIA GeForce RTX 4070", wgpu::DeviceType::DiscreteGpu);
        for (distance, capped) in [(0, 0), (64, 64), (128, 128), (256, 128), (1024, 128)] {
            let g = Graphics {
                lod_distance: distance,
                ..Graphics::default()
            };
            assert_eq!(g.lod_distance_on(&hd620), capped);
            assert_eq!(g.lod_distance_on(&m4), distance);
            assert_eq!(g.lod_distance_on(&discrete), distance);
            // Mobile far detail goes twice as far on an integrated GPU.
            let mobile = Graphics {
                far_detail: FarDetail::Mobile,
                ..g
            };
            let twice = distance.min(INTEGRATED_MOBILE_LOD_DISTANCE);
            assert_eq!(mobile.lod_distance_on(&hd620), twice);
            assert_eq!(mobile.lod_distance_on(&discrete), distance);
        }
    }

    #[test]
    fn lod_distance_is_opt_in_and_bounded() {
        assert_eq!(Graphics::default().lod_distance, 0);
        for distance in [0, 64, 128, 256, 512, 1024] {
            let g = Graphics::parse(&format!("lodDistance:{distance}\n"));
            assert_eq!(g.lod_distance, distance);
            assert_eq!(Graphics::parse(&g.serialize()), g);
        }
        for old in ["4194304", "99999999"] {
            let g = Graphics::parse(&format!("lodDistance:{old}\n"));
            assert_eq!(g.lod_distance, 1024);
        }
        assert_eq!(Graphics::parse("lodDistance:-1\n").lod_distance, 0);
        assert_eq!(Graphics::parse("lodDistance:invalid\n").lod_distance, 0);
    }

    #[test]
    fn far_detail_is_full_unless_reduced_is_picked() {
        assert_eq!(Graphics::default().far_detail, FarDetail::Full);
        assert_eq!(
            Graphics::parse("farDetail:reduced\n").far_detail,
            FarDetail::Reduced
        );
        assert_eq!(
            Graphics::parse("farDetail:mobile\n").far_detail,
            FarDetail::Mobile
        );
        for detail in [FarDetail::Full, FarDetail::Reduced, FarDetail::Mobile] {
            let text = format!("farDetail:{}\n", detail.name());
            assert_eq!(Graphics::parse(&text).far_detail, detail);
        }
        for text in ["farDetail:full\n", "farDetail:other\n", ""] {
            assert_eq!(Graphics::parse(text).far_detail, FarDetail::Full);
        }
    }

    #[test]
    fn every_preset_keeps_the_animated_textures_on() {
        // The Performance preset used to turn them off, which froze the fire,
        // the water, the lava and the portals (#2064).
        assert!(Graphics::default().animated_textures);
        for preset in Preset::ALL {
            let mut s = crate::settings::Settings::default();
            apply_preset(preset, &mut s);
            assert!(
                s.sunrise.animated_textures,
                "{preset:?} turned the animated textures off"
            );
        }
    }

    #[test]
    fn automatic_workers_leave_a_core_as_vanilla_does() {
        let g = Graphics::default();
        assert_eq!(g.workers, 0);
        let cores = sunrise_threads::worker_count();
        // Vanilla's bound: one core is always left for the render and server threads.
        assert!((1..=cores.saturating_sub(1).max(1)).contains(&g.worker_threads()));
        // The count itself is `sunrise_threads::default_workers`, which is one less than
        // the *smaller* of the machine's cores and its performance cores (a Linux hybrid
        // CPU reports fewer of the latter), so it is not always `cores - 1`.
        assert_eq!(g.worker_threads(), sunrise_threads::default_workers());
        // A manual count is the player's own choice, kept as asked.
        let manual = Graphics { workers: 3, ..g };
        assert_eq!(manual.worker_threads(), 3);
    }

    #[test]
    fn battery_mode_only_lowers_the_frame_cap() {
        let mut g = Graphics::default();
        assert_eq!(g.battery_limit(260, true, true), 260);
        g.battery = true;
        assert_eq!(g.battery_limit(260, true, true), 60);
        assert_eq!(g.battery_limit(30, true, true), 30);
        assert_eq!(g.battery_limit(260, false, true), 30);
        assert_eq!(g.battery_limit(260, true, false), 30);
        assert_eq!(g.battery_limit(10, true, false), 10);
    }
}
