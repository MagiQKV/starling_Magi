//! Mods' render pipelines on the GPU (`Hooks::register_render_pipelines`): the pipelines built
//! from a resource load's translated GLSL core shaders (`crate::mod_pipelines`), and the quads
//! a frame draws with them. They draw with the world primitives, at their stages and into the
//! same targets, so they take the world's reversed depth, its draw resolution and TAA's jitter.
//! Pipelines are built with the renderer a load is applied with
//! ([`super::Renderer::build_mod_pipelines`]), never while quads are being submitted, so a
//! required pipeline the GPU refuses fails that load's renderer and the reload with it.
//!
//! Each pipeline binds vanilla's four std140 uniform blocks (`Globals` 0, `Projection` 1,
//! `DynamicTransforms` 2, `Fog` 3), plus `Sampler0` (4/5) and `SpriteRect` (10) when
//! `.textured(PipelineTexture::Sprite(_))` is declared, only for the bindings its translated
//! stages actually read.

#[cfg(test)]
use super::mod_render_targets::TargetMips;
use super::mod_render_targets::TargetUse;
use super::world_primitives::{PreparedPass, Upload, VertexPages};
use crate::mod_pipelines::{
    Built, BuiltTexture, ModifierStacks, Pipelines, wgpu_compare, wgpu_depth_bias,
};
use glam::Mat4;
#[cfg(test)]
use mod_api::{
    BindingKind, PipelineBlend, PolygonMode, VertexAttributeFormat, VertexFormat, VertexStepMode,
};
use mod_api::{DrawRange, MeshDraw, PipelineDrawError, PrimitiveTopology};
#[cfg(test)]
use mod_api::{IndexFormat, Sampler, SamplerAddress, SamplerFilter};
#[cfg(test)]
use pack::{PackFragment, pack_clip_matrix};
use std::collections::{HashMap, HashSet};
#[cfg(test)]
use std::sync::Arc;

mod bindings;
mod build;
mod oit;
mod pack;
mod prepare;
pub use prepare::Batch;
use prepare::{PreparedDraw, Run, TextureSources};
mod targets;
mod types;

pub(crate) use types::FanIndices;
pub use types::{IndirectSource, PipelineDrawSource, PipelineRun, PipelineVertex};

pub use bindings::{ResolvedDrawBindings, ResolvedSet1Entry, SamplerLayout};
use bindings::{Set1CacheKey, Set1ResourceKey};
#[cfg(test)]
use bindings::{blends_mip_levels, sampler_filtering};
pub(super) use bindings::{create_mod_sampler, sampled_layout_entries};
use build::{
    Compiled, OwnedVertexBufferLayout, PipelineSource, VariantKey, VariantTarget, compiled_in,
    compiled_mut_in, wgpu_buffer_layouts, wgpu_topology,
};
pub(crate) use pack::BuiltPackState;
pub use targets::OffscreenPassData;
use targets::{TargetLevel, TargetState, mips_conflict};

/// One unified mod-pipeline draw command (`draw_mesh`, `draw_vertices`, or `pipeline_quads`).
#[derive(Clone, Debug)]
pub struct PipelineDraw {
    /// The pipeline's slot in the frame's [`Pipelines`].
    pub slot: u32,
    /// The stage it draws at (`STAGE_AFTER_OPAQUE_BLOCKS..=STAGE_CUSTOM_GEOMETRY`, or OIT
    /// stage `0..=2` for `Batch::oit_draws`).
    pub stage: u32,
    /// Interned modifier stack id (`0` = no active modifier).
    pub modifier_stack: u32,
    /// Vertex/index range and instance range.
    pub draw: MeshDraw,
    /// Transient byte ranges or zero-copy retained GPU buffers.
    pub source: PipelineDrawSource,
    /// Resolved set-1 resource bindings (`None` when the pipeline has no set-1 layout or push
    /// constants).
    pub bindings: Option<ResolvedDrawBindings>,
}

impl PipelineDraw {
    fn sampler_layout(&self) -> &SamplerLayout {
        static EMPTY: SamplerLayout = SamplerLayout::EMPTY;
        self.bindings
            .as_ref()
            .map_or(&EMPTY, |bindings| &bindings.sampler_layout)
    }
}

/// Construct a default 1024-byte vanilla uniform buffer (`Globals`, `Projection = view_proj`,
/// `DynamicTransforms` with identity `ModelViewMat`/`TextureMat` and white `ColorModulator`,
/// zero `Fog`) for callers that have only `(view_proj, viewport, time)` such as standalone tests.
pub(crate) fn fallback_vanilla_blocks(
    view_proj: Mat4,
    viewport: [u32; 2],
    time: f32,
) -> [u8; 1024] {
    let mut data = [0f32; 256];
    // Globals (offset 0, 48 bytes): CameraBlockPos(0..3), GlintAlpha(3), CameraOffset(4..7),
    // GameTime(7), ScreenSize(8..10), MenuBlurRadius(10), UseRgss(11).
    data[7] = time;
    data[8] = viewport[0] as f32;
    data[9] = viewport[1] as f32;
    // Projection (offset 256 -> float 64): ProjMat.
    data[64..80].copy_from_slice(&view_proj.to_cols_array());
    // DynamicTransforms (offset 512 -> float 128): ModelViewMat, TextureMat, ColorModulator, ModelOffset.
    data[128..144].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
    data[144..160].copy_from_slice(&Mat4::IDENTITY.to_cols_array());
    data[160..164].fill(1.0);
    let mut bytes = [0u8; 1024];
    bytes.copy_from_slice(bytemuck::cast_slice(&data));
    bytes
}

/// Generate triangle-list indices (`[0, i, i + 1]` for `i` in `1..vertex_count - 1`) to emulate
/// [`PrimitiveTopology::TriangleFan`] on WebGPU/wgpu.
pub(crate) fn fan_indices_for(vertex_count: u32) -> Vec<u32> {
    if vertex_count < 3 {
        return Vec::new();
    }
    let triangles = (vertex_count - 2) as usize;
    let mut indices = Vec::with_capacity(triangles * 3);
    for i in 1..(vertex_count - 1) {
        indices.extend_from_slice(&[0, i, i + 1]);
    }
    indices
}

/// Ensure a resizable transient GPU byte buffer holds at least `bytes.len()` bytes (capped at
/// `legal_buffer_limit(device)`) and upload `bytes` to it.
fn upload_transient_bytes(
    slot: &mut Option<wgpu::Buffer>,
    device: &wgpu::Device,
    upload: Upload<'_>,
    label: &'static str,
    usage: wgpu::BufferUsages,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    let limit = super::upload::legal_buffer_limit(device);
    let needed = (bytes.len() as u64).min(limit);
    let needs_alloc = slot
        .as_ref()
        .is_none_or(|b| b.size() < needed || b.size() > limit);
    if needs_alloc {
        let size = needed.next_power_of_two().clamp(4096, limit.max(4096));
        *slot = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    if let Some(buf) = slot.as_ref() {
        let len = (bytes.len() as u64).min(buf.size()) as usize;
        let aligned = len & !3;
        if aligned > 0 {
            upload(buf, &bytes[..aligned]);
        }
    }
}

/// Cached lazy variant for one `(pipeline, modifier slot sequence)` pair.
enum CachedVariant {
    /// Modifier changed no effective state for this target; reuse the base pipeline.
    Base,
    /// Compiled variant pipeline.
    Compiled(wgpu::RenderPipeline),
    /// GPU refused this variant (already logged once with both ids); skip its runs.
    Refused,
}

fn align_up_usize(value: usize, align: usize) -> usize {
    if align <= 1 {
        return value;
    }
    let rem = value % align;
    if rem == 0 {
        value
    } else {
        value + (align - rem)
    }
}

type DrawVariants = HashMap<VariantKey, Result<Compiled, PipelineDrawError>>;

/// The pipelines and the buffer that draw a [`Batch`].
pub struct ModPipelines {
    color_format: wgpu::TextureFormat,
    linear_light: bool,
    /// Shared nearest/default sampler for `Sampler0`.
    sampler: wgpu::Sampler,
    /// Non-filtering nearest sampler for OIT float textures (`DepthBoundsSampler`, `Coeff0`, `Coeff1`).
    non_filtering_sampler: wgpu::Sampler,
    /// Shared 1024-byte vanilla uniform buffer (`Globals`, `Projection`, `DynamicTransforms`, `Fog`).
    vanilla: wgpu::Buffer,
    /// CPU copy of the most recently uploaded `vanilla` blocks so offscreen passes can override
    /// `Projection`/`ModelViewMat`/`ScreenSize` and restore afterwards in command-buffer order.
    last_vanilla_blocks: [u8; 1024],
    /// The pipelines' shader-pack state, `None` while no shader pack is selected.
    pack: Option<pack::PackState>,
    vertices: VertexPages,
    oit_vertices: VertexPages,
    transient_vbuf: Option<wgpu::Buffer>,
    transient_ibuf: Option<wgpu::Buffer>,
    /// Persistent grow-only buffers the frame's offscreen passes share, one per kind (vertex,
    /// index, inline uniform, texel): each pass writes its own range after the previous one's,
    /// from the cursor in `offscreen_cursors`, which [`Self::begin_frame`] resets.
    offscreen_buffers: [Option<wgpu::Buffer>; 4],
    offscreen_cursors: [u64; 4],
    oit_transient_vbuf: Option<wgpu::Buffer>,
    oit_transient_ibuf: Option<wgpu::Buffer>,
    /// Per-frame growing GPU uniform ring buffer for `UniformValue::Inline` and push constants.
    inline_uniform_buf: Option<wgpu::Buffer>,
    inline_uniform_staging: Vec<u8>,
    /// Per-frame growing GPU read-only storage buffer for `TexelBuffer` bindings.
    texel_storage_buf: Option<wgpu::Buffer>,
    texel_staging: Vec<u8>,
    /// Set-1 `wgpu::BindGroup`s the last prepared frame used (kept one frame at a time, cleared on
    /// reload or ring reallocation).
    set1_bind_group_cache: HashMap<Set1CacheKey, wgpu::BindGroup>,
    /// Scratch for the frame's storage-buffer access check: how each `(pass scope, buffer id)`
    /// is bound, `(read-only, read-write)`. Cleared per frame; keeps its capacity.
    storage_uses: HashMap<(u32, u64), (bool, bool)>,
    /// Scratch: the `(pass scope, buffer id)` pairs bound both ways, whose draws are skipped.
    storage_conflicts: HashSet<(u32, u64)>,
    /// Buffer ids already warned about, so a persisting conflict logs once. Cleared on reload
    /// and trimmed when a buffer is released.
    warned_storage_conflicts: HashSet<u64>,
    /// Scratch for the frame's render-target usage check: how each `(pass scope, texture id,
    /// mip level)` is used, as [`TargetUse::bit`] sets. Cleared per frame; keeps its capacity.
    target_uses: HashMap<TargetLevel, u8>,
    /// Scratch: the levels used in a way one pass cannot combine, whose draws are skipped.
    target_conflicts: HashSet<TargetLevel>,
    /// Texture ids already warned about, so a persisting conflict logs once. Cleared on reload
    /// and trimmed when a render target is released.
    warned_target_conflicts: HashSet<u64>,
    fan_indices: FanIndices,
    /// The load `pipelines` was built from; 0 before any.
    generation: u64,
    /// Load-time world pipelines by slot, `None` for an optional/refused registration.
    pipelines: Vec<Option<Compiled>>,
    /// The lazy table for all target and sampler variants of this load.
    variants: DrawVariants,
    warned_variants: HashSet<usize>,
    /// The current direct shader-pack target, if one has been prepared.
    pack_target: Option<(wgpu::TextureFormat, bool)>,
    runs: Vec<Run>,
    oit_runs: Vec<Run>,
    /// Modifier slot sequences seen since `pipelines` was built, each with its stable variant
    /// id (`1..`): the frame's interned stack ids restart every frame, so `Compiled::variants`
    /// and `CompiledOitStage::variants` index these instead.
    variant_ids: HashMap<Vec<u32>, u32>,
    draws: Vec<PreparedDraw>,
    oit_draws: Vec<PreparedDraw>,
    /// The compute pipelines of the same load (`mod_compute`).
    pub(super) compute: super::mod_compute::ModCompute,
}

impl ModPipelines {
    /// Storage for pipelines drawing into `(color_format, linear_light)` over a reversed
    /// Depth32Float depth.
    pub fn new(
        device: &wgpu::Device,
        (color_format, linear_light): (wgpu::TextureFormat, bool),
    ) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Mod pipeline texture"),
            ..Default::default()
        });
        let non_filtering_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Mod pipeline OIT sampler"),
            ..Default::default()
        });
        let buffer = |label| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 1024,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let vanilla = buffer("Mod pipeline vanilla uniforms");
        Self {
            color_format,
            linear_light,
            sampler,
            non_filtering_sampler,
            vanilla,
            last_vanilla_blocks: fallback_vanilla_blocks(Mat4::IDENTITY, [1, 1], 0.0),
            pack: None,
            vertices: VertexPages::default(),
            oit_vertices: VertexPages::default(),
            transient_vbuf: None,
            transient_ibuf: None,
            offscreen_buffers: [None, None, None, None],
            offscreen_cursors: [0; 4],
            oit_transient_vbuf: None,
            oit_transient_ibuf: None,
            inline_uniform_buf: None,
            inline_uniform_staging: Vec::new(),
            texel_storage_buf: None,
            texel_staging: Vec::new(),
            set1_bind_group_cache: HashMap::new(),
            storage_uses: HashMap::new(),
            storage_conflicts: HashSet::new(),
            warned_storage_conflicts: HashSet::new(),
            target_uses: HashMap::new(),
            target_conflicts: HashSet::new(),
            warned_target_conflicts: HashSet::new(),
            compute: Default::default(),
            fan_indices: FanIndices::default(),
            generation: 0,
            pipelines: Vec::new(),
            variants: HashMap::new(),
            warned_variants: HashSet::new(),
            pack_target: None,
            runs: Vec::new(),
            oit_runs: Vec::new(),
            variant_ids: HashMap::new(),
            draws: Vec::new(),
            oit_draws: Vec::new(),
        }
    }

    /// Borrow each pipeline slot's optional set-1 `wgpu::BindGroupLayout` (for `PackPost`).
    pub fn set1_bind_group_layouts(&self) -> Vec<Option<&wgpu::BindGroupLayout>> {
        self.pipelines
            .iter()
            .map(|slot| slot.as_ref().and_then(|c| c.set1_layout.as_ref()))
            .collect()
    }

    /// The stable variant id of a modifier slot sequence (`1..`), assigned on first sight.
    fn variant_id(ids: &mut HashMap<Vec<u32>, u32>, slots: &[u32]) -> u32 {
        if let Some(&id) = ids.get(slots) {
            return id;
        }
        let id = ids.len() as u32 + 1;
        ids.insert(slots.to_vec(), id);
        id
    }

    /// Lazily compile a modified variant for `(slot, variant id)` if not cached yet.
    fn ensure_modifier_variant(
        device: &wgpu::Device,
        color_format: wgpu::TextureFormat,
        compiled: &mut Compiled,
        variant: u32,
        slots: &[u32],
        defs: &[mod_api::PipelineModifier],
    ) {
        let idx = variant as usize;
        if idx == 0 {
            return;
        }
        if compiled.variants.len() <= idx {
            compiled.variants.resize_with(idx + 1, || None);
        }
        if compiled.variants[idx].is_some() {
            return;
        }
        let modified = ModifierStacks::apply_slots(slots, compiled.source.recipe.state, defs);
        let label =
            ModifierStacks::label_slots(slots, &compiled.source.recipe.id.to_string(), defs);
        if compiled.variant_states.len() <= idx {
            compiled.variant_states.resize_with(idx + 1, || None);
        }
        compiled.variant_states[idx] = Some((modified, label.clone()));
        if modified == compiled.source.recipe.state {
            compiled.variants[idx] = Some(CachedVariant::Base);
            return;
        }
        let color_formats = [color_format];
        match Self::build_render_pipeline(
            device,
            &label,
            &compiled.pipeline_layout,
            &compiled.source.vertex_shader,
            &compiled.source.fragment_shader,
            &compiled.source.vertex_layouts,
            modified,
            &compiled.source.recipe.color_targets,
            TargetState {
                color_formats: &color_formats,
                depth_format: Some(wgpu::TextureFormat::Depth32Float),
                force_depth_attachment: false,
                standard_z: false,
                write_mask: wgpu::ColorWrites::ALL,
            },
        ) {
            Ok(pipeline) => compiled.variants[idx] = Some(CachedVariant::Compiled(pipeline)),
            Err(error) => {
                log::warn!("Sunrise: pipeline modifier variant {label} refused: {error}");
                compiled.variants[idx] = Some(CachedVariant::Refused);
            }
        }
    }

    /// Start a frame's offscreen passes: their persistent buffers are written from the start
    /// again, since the previous frame's passes have been submitted.
    pub fn begin_frame(&mut self) {
        self.offscreen_cursors = [0; 4];
    }

    /// Maximum quad index count needed by `draws` for an offscreen pass.
    pub fn offscreen_needed_quads(&self, draws: &[PipelineDraw]) -> u32 {
        let mut max_quads = 0u32;
        for cmd in draws {
            let Some(Some(compiled)) = self.pipelines.get(cmd.slot as usize) else {
                continue;
            };
            if let DrawRange::Vertices(ref range) = cmd.draw.range
                && matches!(
                    compiled.source.recipe.state.topology,
                    PrimitiveTopology::Quads | PrimitiveTopology::Lines
                )
            {
                max_quads = max_quads.max(range.end.saturating_sub(range.start) / 4);
            }
        }
        max_quads
    }

    /// Whether any prepared runs or unified draws fall in stages `first..=last`.
    pub fn has_runs(&self, first: usize, last: usize) -> bool {
        self.runs
            .iter()
            .any(|run| first <= run.stage && run.stage <= last)
            || self
                .draws
                .iter()
                .any(|draw| first <= draw.stage && draw.stage <= last)
    }

    /// Whether any prepared runs or unified draws fall in stages `first..=last` for slots not
    /// in `bound_slots`.
    pub fn has_unbound_runs(&self, first: usize, last: usize, bound_slots: &[usize]) -> bool {
        self.runs
            .iter()
            .any(|run| first <= run.stage && run.stage <= last && !bound_slots.contains(&run.slot))
            || self.draws.iter().any(|draw| {
                first <= draw.stage && draw.stage <= last && !bound_slots.contains(&draw.slot)
            })
    }

    /// Drop cached set-1 bind groups holding storage buffers `released` since the last frame, so
    /// a released buffer is freed once the frame that still draws it is done.
    pub fn forget_storage(&mut self, released: &[u64]) {
        if released.is_empty() {
            return;
        }
        self.warned_storage_conflicts
            .retain(|id| !released.contains(id));
        self.set1_bind_group_cache.retain(|key, _| {
            !key.resources
                .iter()
                .any(|r| matches!(r, Set1ResourceKey::Storage(id, ..) if released.contains(id)))
        });
    }

    /// Forget the conflict warnings of render target textures `released` since the last frame.
    pub fn forget_render_targets(&mut self, released: &[u64]) {
        self.warned_target_conflicts
            .retain(|texture| !released.contains(texture));
    }

    /// Draws the prepared runs and unified draws of stages `first..=last` in the order queued,
    /// with `indices` (6 a quad, `u32`), skipping slots in `skip_slots` (e.g. slots bound to a
    /// shader pack's translated mod pass). Leaves the pass with its own pipeline, bind group 0
    /// and buffers.
    pub fn draw_excluding(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        first: usize,
        last: usize,
        skip_slots: &[usize],
    ) {
        self.draw_runs(
            pass,
            indices,
            false,
            self.runs
                .iter()
                .filter(|run| {
                    first <= run.stage && run.stage <= last && !skip_slots.contains(&run.slot)
                })
                .map(|run| (run, run.quads.clone())),
        );
        self.draw_prepared_cmds(
            pass,
            indices,
            false,
            self.draws.iter().filter(|cmd| {
                first <= cmd.stage && cmd.stage <= last && !skip_slots.contains(&cmd.slot)
            }),
        );
    }

    fn prepared_runs(&self, range: std::ops::Range<u32>) -> &[Run] {
        let start = self
            .runs
            .partition_point(|run| run.submitted_index < range.start as usize);
        let end = self
            .runs
            .partition_point(|run| run.submitted_index < range.end as usize);
        &self.runs[start..end]
    }

    fn prepared_draws(&self, range: std::ops::Range<u32>) -> &[PreparedDraw] {
        let start = self
            .draws
            .partition_point(|cmd| cmd.submitted_index < range.start as usize);
        let end = self
            .draws
            .partition_point(|cmd| cmd.submitted_index < range.end as usize);
        &self.draws[start..end]
    }

    /// Whether the given prepared ranges have work not owned by a translated pack pass.
    pub(super) fn has_unbound_prepared(
        &self,
        runs: std::ops::Range<u32>,
        draws: std::ops::Range<u32>,
        bound_slots: &[usize],
    ) -> bool {
        (!runs.is_empty()
            && self
                .prepared_runs(runs)
                .iter()
                .any(|run| !bound_slots.contains(&run.slot)))
            || (!draws.is_empty()
                && self
                    .prepared_draws(draws)
                    .iter()
                    .any(|cmd| !bound_slots.contains(&cmd.slot)))
    }

    /// Draw prepared pipeline runs for the selected pass, omitting pack-bound slots in a pack pass.
    pub(super) fn draw_prepared_runs(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        ranges: impl IntoIterator<Item = std::ops::Range<u32>>,
        target: PreparedPass<'_>,
    ) {
        if let PreparedPass::Oit(stage) = target {
            self.draw_prepared_oit(pass, stage, indices, ranges);
            return;
        }
        let skip_slots = target.skip_slots();
        self.draw_runs(
            pass,
            indices,
            matches!(target, PreparedPass::Pack { .. }),
            ranges
                .into_iter()
                .flat_map(|range| self.prepared_runs(range))
                .filter(|run| !skip_slots.contains(&run.slot))
                .map(|run| (run, run.quads.clone())),
        );
    }

    /// Draw prepared unified pipeline draws (`draw_mesh`, `draw_vertices`, `pipeline_quads`)
    /// for the selected pass, omitting pack-bound slots in a pack pass.
    pub(super) fn draw_prepared_draws(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        ranges: impl IntoIterator<Item = std::ops::Range<u32>>,
        target: PreparedPass<'_>,
    ) {
        if let PreparedPass::Oit(stage) = target {
            self.draw_prepared_oit_draws(pass, stage, indices, ranges);
            return;
        }
        let skip_slots = target.skip_slots();
        self.draw_prepared_cmds(
            pass,
            indices,
            matches!(target, PreparedPass::Pack { .. }),
            ranges
                .into_iter()
                .flat_map(|range| self.prepared_draws(range))
                .filter(|cmd| !skip_slots.contains(&cmd.slot)),
        );
    }

    fn issue_non_indexed_draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        quad_indices: &wgpu::Buffer,
        topology: PrimitiveTopology,
        range: std::ops::Range<u32>,
        instances: std::ops::Range<u32>,
    ) {
        let count = range.end.saturating_sub(range.start);
        if count == 0 || instances.is_empty() {
            return;
        }
        match topology {
            PrimitiveTopology::Quads | PrimitiveTopology::Lines => {
                let quads = count / 4;
                if quads == 0 {
                    return;
                }
                pass.set_index_buffer(quad_indices.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..quads * 6, range.start as i32, instances);
            }
            PrimitiveTopology::TriangleFan => {
                let Some(fan_buf) = self.fan_indices.buffer() else {
                    return;
                };
                let idx_count = topology.index_count(count);
                if idx_count == 0 {
                    return;
                }
                pass.set_index_buffer(fan_buf.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..idx_count, range.start as i32, instances);
            }
            _ => {
                pass.draw(range, instances);
            }
        }
    }

    fn draw_runs<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        pack: bool,
        runs: impl Iterator<Item = (&'a Run, std::ops::Range<u32>)>,
    ) {
        let pack_target = if pack {
            let Some((format, rgb)) = self.pack_target else {
                return;
            };
            Some(VariantTarget::Pack(format, rgb))
        } else {
            None
        };
        let mut index_bound = false;
        for (run, range) in runs {
            let compiled = match &pack_target {
                Some(target) => self
                    .variants
                    .get(&(run.slot, SamplerLayout::EMPTY, target.clone()))
                    .and_then(|entry| entry.as_ref().ok()),
                None => self.pipelines.get(run.slot).and_then(Option::as_ref),
            };
            let Some(compiled) = compiled else { continue };
            if compiled.source.recipe.state.depth_stencil.is_none() {
                continue;
            }
            let pipeline = if run.modifier_stack == ModifierStacks::EMPTY {
                &compiled.pipeline
            } else {
                match compiled.variants.get(run.modifier_stack as usize) {
                    Some(Some(CachedVariant::Base)) => &compiled.pipeline,
                    Some(Some(CachedVariant::Compiled(p))) => p,
                    _ => continue,
                }
            };
            if !index_bound {
                index_bound = true;
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            let Some(group) = self.globals_of(pack, run.slot, compiled) else {
                continue;
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            for (buffer, range) in self.vertices.ranges(0, range) {
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw_indexed(range.start * 6..range.end * 6, 0, 0..1);
            }
        }
    }
}

/// `create`'s result, or the validation or internal error the GPU raised while it ran.
fn gpu_scoped<T>(device: &wgpu::Device, create: impl FnOnce() -> T) -> Result<T, String> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let made = create();
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    match internal.or(validation) {
        Some(error) => Err(error.to_string()),
        None => Ok(made),
    }
}

fn gpu_refusal(built: &Built, error: &str) -> String {
    format!(
        "render pipeline {} from mod {} refused by the GPU: {error}",
        built.id, built.owner
    )
}

impl super::Renderer {
    /// Builds the mods' pipelines of the load this renderer is made for, before the load is
    /// published: the required ones the GPU refuses are the error, by id. A textured pipeline's
    /// sprite is looked up with `sprite` (its `[u0, v0, u1, v1]` in the entity atlas, the 2D
    /// atlas world primitives draw from), and a sprite it doesn't find refuses that pipeline.
    pub fn build_mod_pipelines(
        &mut self,
        set: &Pipelines,
        sprite: &dyn Fn(&str) -> Option<[f32; 4]>,
    ) -> Result<(), String> {
        let textures = TextureSources {
            atlas: &self.entity_atlas,
            sprite,
        };
        self.world_primitives
            .as_mut()
            .expect("world primitives")
            .pipelines
            .build(&self.device, set, Some(textures))
    }
}

#[cfg(test)]
mod tests;
