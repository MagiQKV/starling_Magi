//! Shader-pack state of mod pipelines: the pack's uniform blocks, each pipeline's pack set-0
//! group and gamma fragment module, the variants built for the pack's targets and the draws a
//! frame records for pack post-processing.

use super::super::mod_meshes::wgpu_index_format;
use super::super::pack_post::{ModDrawChunk, ModDrawKind};
use super::super::world_primitives::Upload;
use super::bindings::GlobalsBindings;
use super::{
    CachedVariant, IndirectSource, ModPipelines, ModifierStacks, PipelineDrawSource,
    PipelineSource, PreparedDraw, Run, SamplerLayout, VariantTarget, compiled_in, gpu_scoped,
};
use glam::Mat4;
use mod_api::{DrawRange, PrimitiveTopology};
use std::sync::Arc;
use wgpu::util::DeviceExt;

/// Clip-space transform from Sunrise's world target (screen rows, reversed-Z `[1..0]`) to a
/// shader pack's `colortex0` + `depthtex0` (GL rows, GL `[0..1]` depth): maps `(x, y, z, w)`
/// to `(x, -y, w - z, w)` so `ndc_y' = -ndc_y` and `ndc_z' = 1 - ndc_z`.
pub(super) fn pack_clip_matrix(view_proj: Mat4) -> Mat4 {
    let adapt = Mat4::from_cols_array(&[
        1.0, 0.0, 0.0, 0.0, //
        0.0, -1.0, 0.0, 0.0, //
        0.0, 0.0, -1.0, 0.0, //
        0.0, 0.0, 1.0, 1.0,
    ]);
    adapt * view_proj
}

/// Rewrite the `Projection` matrix (at byte offset 256..320) inside a `core_lines::uniforms`
/// 1024-byte vanilla block buffer with `pack_clip_matrix(projection)`.
fn pack_vanilla_blocks(vanilla: &[u8; 1024]) -> [u8; 1024] {
    let mut out = *vanilla;
    let proj_floats: [f32; 16] = bytemuck::pod_read_unaligned(&vanilla[256..320]);
    let adapted = pack_clip_matrix(Mat4::from_cols_array(&proj_floats));
    out[256..320].copy_from_slice(bytemuck::cast_slice(&adapted.to_cols_array()));
    out
}

/// The vertex buffers (binding, buffer, byte range) and optional explicit index buffer of a draw.
type DrawBuffers = (
    Vec<(u32, wgpu::Buffer, std::ops::Range<u64>)>,
    Option<(wgpu::Buffer, wgpu::IndexFormat, std::ops::Range<u64>)>,
);

/// The shader-pack state of a load's pipelines. It exists only while a shader pack is selected
/// ([`ModPipelines::select_pack`]): without one, nothing here is built, computed or uploaded.
pub(super) struct PackState {
    /// The frame's `vanilla` blocks with `Projection` adapted to shader-pack GL coordinates
    /// (`pack_clip_matrix`).
    vanilla: wgpu::Buffer,
    /// The load (`ModPipelines::generation`) `sources` were built for.
    generation: u64,
    /// Per pipeline slot, its objects for a pack target; `None` for an empty slot or one whose
    /// pack group the GPU refused.
    pub(super) sources: Vec<Option<PackSource>>,
    /// The thread that built it, for the tests of where it is built.
    #[cfg(test)]
    pub(super) built_on: std::thread::ThreadId,
}

/// A load's pipelines as a shader pack's load reads them to build their pack state.
pub(crate) struct PackStateBuilder {
    generation: u64,
    linear_light: bool,
    sampler: wgpu::Sampler,
    blocks: [u8; 1024],
    sources: Vec<Option<Arc<PipelineSource>>>,
}

/// The shader-pack state [`PackStateBuilder::build`] made, for
/// [`ModPipelines::select_pack`] to publish.
pub(crate) struct BuiltPackState(PackState);

impl PackStateBuilder {
    /// The pack's uniform buffer and, for each pipeline, its pack set-0 group and, under
    /// linear light, its gamma fragment module. Runs on whichever thread holds `device`, the
    /// pack's own included: each object's GPU errors are caught on that thread.
    pub(crate) fn build(self, device: &wgpu::Device) -> BuiltPackState {
        let vanilla = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mod pipeline pack vanilla uniforms"),
            contents: &pack_vanilla_blocks(&self.blocks),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let sources = (self.sources.iter())
            .map(|source| {
                let source = source.as_ref()?;
                self.source(device, source, &vanilla)
                    .map_err(|error| {
                        log::warn!(
                            "Sunrise: mod pipeline {} draws nothing on shader-pack targets: its pack group was refused by the GPU: {error}",
                            source.recipe.id
                        );
                    })
                    .ok()
            })
            .collect();
        BuiltPackState(PackState {
            vanilla,
            generation: self.generation,
            sources,
            #[cfg(test)]
            built_on: std::thread::current().id(),
        })
    }

    /// `source`'s objects for a shader pack's target: its set-0 group over `vanilla` (the
    /// pack's blocks), or the GPU's error, and under linear light its gamma fragment module,
    /// refused alone when the GPU refuses it.
    fn source(
        &self,
        device: &wgpu::Device,
        source: &PipelineSource,
        vanilla: &wgpu::Buffer,
    ) -> Result<PackSource, String> {
        let program = &source.recipe.program;
        let group = gpu_scoped(device, || {
            GlobalsBindings::new(
                &source.globals_layout,
                program,
                source.sprite.as_ref().map(|(view, _)| view),
                source.sprite_rect.as_ref(),
                &self.sampler,
            )
            .group(device, "Mod pipeline (pack)", vanilla)
        })?;
        let fragment = if !self.linear_light {
            PackFragment::World
        } else {
            let gamma = gpu_scoped(device, || {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("Mod pipeline (fragment, gamma)"),
                    source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(
                        program.fragment.clone(),
                    )),
                })
            });
            match gamma {
                Ok(module) => PackFragment::Gamma(module),
                Err(error) => {
                    log::warn!(
                        "Sunrise: mod pipeline {} draws nothing on shader-pack targets: its gamma fragment module was refused by the GPU: {error}",
                        source.recipe.id
                    );
                    PackFragment::Refused
                }
            }
        };
        Ok(PackSource { group, fragment })
    }
}

/// One pipeline's objects for a shader pack's target.
pub(super) struct PackSource {
    /// Set 0 over `PackState::vanilla`: the mod's own pipeline on a pack target, and a pack
    /// program running the mod's vertex stage (`pack_globals`), bind it.
    pub(super) group: wgpu::BindGroup,
    /// The fragment module the mod's own pipeline draws a pack's target with.
    pub(super) fragment: PackFragment,
}

/// The fragment module a mod pipeline draws a shader pack's target with.
pub(super) enum PackFragment {
    /// The world's: without linear light it is already the gamma one.
    World,
    /// Under linear light, the gamma module (the world's is the linear one).
    Gamma(wgpu::ShaderModule),
    /// Under linear light, the GPU refused the gamma module: the mod's own pipeline draws
    /// nothing on a pack's target, while pack programs that bind `PackSource::group` still do.
    Refused,
}

impl ModPipelines {
    /// What a shader pack's load needs to build these pipelines' shader-pack state off the
    /// draw path, on the pack's own thread ([`PackStateBuilder::build`]): the load's
    /// pipelines and the frame's last `vanilla` blocks, which the pack's buffer starts with.
    pub(crate) fn pack_state_builder(&self) -> PackStateBuilder {
        PackStateBuilder {
            generation: self.generation,
            linear_light: self.linear_light,
            sampler: self.sampler.clone(),
            blocks: self.last_vanilla_blocks,
            sources: (self.pipelines.iter())
                .map(|slot| slot.as_ref().map(|compiled| Arc::clone(&compiled.source)))
                .collect(),
        }
    }

    /// Publishes the shader-pack state a pack's load built (`built`) with the pack: it is used
    /// when built for the current load, and built here otherwise (no `built`, or the mods'
    /// pipelines were rebuilt while the pack loaded). Selecting the pack this way is the only
    /// place the state is built, besides a reload of the pipelines while it stays selected
    /// ([`Self::build`]); neither a frame nor a pack pass builds it.
    pub(crate) fn select_pack(&mut self, device: &wgpu::Device, built: Option<BuiltPackState>) {
        let generation = self.generation;
        let state = match built {
            Some(BuiltPackState(state)) if state.generation == generation => state,
            _ if self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.generation == generation) =>
            {
                return;
            }
            _ => self.pack_state_builder().build(device).0,
        };
        self.pack = Some(state);
    }

    /// Drops the pipelines' shader-pack state and their pack-target variants when no shader
    /// pack is selected any more; the next [`Self::select_pack`] builds them again.
    pub fn deselect_pack(&mut self) {
        if self.pack.take().is_some() || self.pack_target.is_some() {
            self.variants
                .retain(|(_, _, target), _| !matches!(target, VariantTarget::Pack(..)));
            self.pack_target = None;
        }
    }

    /// Slot's objects for a shader pack's target, while a pack is selected.
    pub(super) fn pack_source_of(&self, slot: usize) -> Option<&PackSource> {
        self.pack.as_ref()?.sources.get(slot)?.as_ref()
    }

    /// The fragment module slot's pipeline draws a shader pack's target with, `None` without
    /// a pack or when the GPU refused it.
    pub(super) fn pack_fragment_of<'a>(
        &'a self,
        slot: usize,
        source: &'a PipelineSource,
    ) -> Option<&'a wgpu::ShaderModule> {
        match &self.pack_source_of(slot)?.fragment {
            PackFragment::World => Some(&source.fragment_shader),
            PackFragment::Gamma(module) => Some(module),
            PackFragment::Refused => None,
        }
    }

    /// Prepare the uploaded batch's direct mod pipelines into a pack's `colortex0` + standard-Z
    /// depth. Linked translated pack programs are distinct and checked at draw admission.
    pub fn ensure_pack_pipelines(
        &mut self,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        rgb: bool,
    ) {
        if self.pack_target != Some((format, rgb)) {
            self.variants
                .retain(|(_, _, target), _| !matches!(target, VariantTarget::Pack(..)));
            self.pack_target = Some((format, rgb));
        }
        // The caches deduplicate these requests, including refusals. Each request takes only
        // the key from the batch entry (sharing any sampler spill) before borrowing the cache.
        for i in 0..self.runs.len() {
            let run = &self.runs[i];
            self.ensure_pack_variant(
                device,
                (format, rgb),
                run.slot,
                SamplerLayout::EMPTY,
                run.modifier_stack,
            );
        }
        for i in 0..self.draws.len() {
            let draw = &self.draws[i];
            self.ensure_pack_variant(
                device,
                (format, rgb),
                draw.slot,
                draw.sampler_layout.clone(),
                draw.modifier_stack,
            );
        }
    }

    fn ensure_pack_variant(
        &mut self,
        device: &wgpu::Device,
        (format, rgb): (wgpu::TextureFormat, bool),
        slot: usize,
        sampler_layout: SamplerLayout,
        variant: u32,
    ) {
        let key = (slot, sampler_layout, VariantTarget::Pack(format, rgb));
        let idx = variant as usize;
        match self.variants.get(&key) {
            Some(Ok(pack)) => {
                if variant == ModifierStacks::EMPTY
                    || pack.variants.get(idx).is_some_and(Option::is_some)
                {
                    return;
                }
            }
            Some(Err(_)) => return,
            None => {
                if let Err(error) = self.ensure_variant(device, &key) {
                    self.warn_prepare_error(slot, error);
                    return;
                }
            }
        }
        let Some((modified, label)) = compiled_in(&self.pipelines, &self.variants, slot, &key.1)
            .and_then(|world| world.variant_states.get(idx))
            .and_then(Option::as_ref)
        else {
            return;
        };
        let pack = self.variants[&key].as_ref().expect("prepared pack variant");
        let source = &pack.source;
        let Some(frag) = self.pack_fragment_of(slot, source) else {
            return;
        };
        let result = if *modified == source.recipe.state {
            CachedVariant::Base
        } else {
            match Self::build_render_pipeline(
                device,
                &format!("{label}/pack"),
                &pack.pipeline_layout,
                &source.vertex_shader,
                frag,
                &source.vertex_layouts,
                *modified,
                &source.recipe.color_targets,
                self.target_state(&key.2),
            ) {
                Ok(pipeline) => CachedVariant::Compiled(pipeline),
                Err(error) => {
                    log::warn!(
                        "Sunrise: pipeline modifier variant {label} refused for shader-pack target {format:?}: {error}"
                    );
                    CachedVariant::Refused
                }
            }
        };
        let pack = self
            .variants
            .get_mut(&key)
            .expect("prepared pack variant")
            .as_mut()
            .expect("prepared pack variant");
        if pack.variants.len() <= idx {
            pack.variants.resize_with(idx + 1, || None);
        }
        pack.variants[idx] = Some(result);
    }

    /// Each pipeline slot's own vertex stage with its layouts, for a shader-pack pass that runs it
    /// beside the pack's fragment stage (`ModProgramMode::ModVertexPackFragment`).
    pub fn pack_vertex_stages(
        &self,
    ) -> Vec<Option<sunrise_render_shaderpack::pack_post::ModVertexStage>> {
        self.pipelines
            .iter()
            .map(|slot| {
                let c = slot.as_ref()?;
                Some(sunrise_render_shaderpack::pack_post::ModVertexStage {
                    module: c.source.recipe.program.vertex.clone(),
                    buffers: c
                        .source
                        .vertex_layouts
                        .iter()
                        .map(|l| sunrise_render_shaderpack::pack_post::ModVertexBuffer {
                            binding: u32::from(l.binding),
                            stride: l.stride,
                            step_mode: l.step_mode,
                            attributes: l.attributes.clone(),
                        })
                        .collect(),
                    globals_layout: c.source.globals_layout.clone(),
                    set1_layout: c.set1_layout.clone(),
                })
            })
            .collect()
    }

    /// Uploads `blocks` adapted to shader-pack GL coordinates while a shader pack is selected.
    pub(super) fn upload_pack_blocks(&self, upload: Upload<'_>, blocks: &[u8; 1024]) {
        if let Some(pack) = &self.pack {
            upload(&pack.vanilla, &pack_vanilla_blocks(blocks));
        }
    }

    /// Append uploaded vertex chunks (for both transient draws and retained `MeshRef` draws)
    /// whose slot is bound to `PackPost` into `out`, reusing `out`'s existing allocation.
    pub fn pack_bound_chunks_into(
        &self,
        indices: &wgpu::Buffer,
        bound_slots: &[usize],
        out: &mut Vec<ModDrawChunk>,
    ) {
        if (self.runs.is_empty() && self.draws.is_empty()) || bound_slots.is_empty() {
            return;
        }
        for run in &self.runs {
            if bound_slots.contains(&run.slot) {
                self.pack_run_chunks(run, indices, out);
            }
        }
        for cmd in &self.draws {
            if bound_slots.contains(&cmd.slot) {
                self.pack_draw_chunk(cmd, indices, out);
            }
        }
    }

    /// Append `run`'s uploaded vertex chunks, with its pipeline's pack globals.
    fn pack_run_chunks(&self, run: &Run, indices: &wgpu::Buffer, out: &mut Vec<ModDrawChunk>) {
        for (buffer, quads) in self.vertices.ranges(0, run.quads.clone()) {
            let mut chunk = ModDrawChunk::quads(run.slot, buffer.clone(), indices.clone(), quads);
            chunk.mod_globals = self.pack_globals(run.slot);
            out.push(chunk);
        }
    }

    /// Append one unified draw as a chunk, when it has instances and its ranges resolve.
    fn pack_draw_chunk(
        &self,
        cmd: &PreparedDraw,
        indices: &wgpu::Buffer,
        out: &mut Vec<ModDrawChunk>,
    ) {
        if cmd.draw.instances.is_empty() {
            return;
        }
        if let PipelineDrawSource::Indirect(indirect) = &cmd.source {
            if indirect.max_count > 0 {
                out.push(self.indirect_chunk(cmd, indirect));
            }
            return;
        }
        let Some((vertex_buffers, explicit_index)) = self.pack_draw_buffers(cmd) else {
            return;
        };
        let Some(kind) = self.pack_draw_kind(cmd, explicit_index, indices) else {
            return;
        };
        out.push(ModDrawChunk {
            slot: cmd.slot,
            vertex_buffers,
            kind,
            instances: cmd.draw.instances.clone(),
            mod_bind_group: cmd.set1_bind_group.clone(),
            mod_globals: self.pack_globals(cmd.slot),
        });
    }

    /// The vertex buffers and explicit index buffer of one transient or retained draw.
    fn pack_draw_buffers(&self, cmd: &PreparedDraw) -> Option<DrawBuffers> {
        match &cmd.source {
            PipelineDrawSource::Transient {
                vertex_ranges,
                index_range,
            } => {
                let vbuf = self.transient_vbuf.as_ref()?;
                let vbs = vertex_ranges
                    .iter()
                    .map(|(binding, range)| (*binding, vbuf.clone(), range.clone()))
                    .collect();
                let ib = index_range.as_ref().and_then(|(fmt, range)| {
                    self.transient_ibuf
                        .as_ref()
                        .map(|buf| (buf.clone(), wgpu_index_format(*fmt), range.clone()))
                });
                Some((vbs, ib))
            }
            PipelineDrawSource::Retained(resolved) => {
                let vbs = resolved
                    .vertex_buffers
                    .iter()
                    .map(|(binding, buf, len)| (*binding, buf.clone(), 0..*len))
                    .collect();
                let ib = resolved
                    .index_buffer
                    .as_ref()
                    .map(|(buf, fmt)| (buf.clone(), *fmt, 0..buf.size()));
                Some((vbs, ib))
            }
            PipelineDrawSource::Indirect(_) => None,
        }
    }

    /// The draw kind of `cmd` for its vertex or index range, `None` when it draws nothing.
    fn pack_draw_kind(
        &self,
        cmd: &PreparedDraw,
        explicit_index: Option<(wgpu::Buffer, wgpu::IndexFormat, std::ops::Range<u64>)>,
        indices: &wgpu::Buffer,
    ) -> Option<ModDrawKind> {
        match &cmd.draw.range {
            DrawRange::Vertices(range) => {
                let count = range.end.saturating_sub(range.start);
                if count == 0 {
                    return None;
                }
                match cmd.topology {
                    PrimitiveTopology::Quads | PrimitiveTopology::Lines => {
                        let quads = count / 4;
                        if quads == 0 {
                            return None;
                        }
                        Some(ModDrawKind::Indexed {
                            buffer: indices.clone(),
                            format: wgpu::IndexFormat::Uint32,
                            indices: 0..quads * 6,
                            base_vertex: range.start as i32,
                        })
                    }
                    PrimitiveTopology::TriangleFan => {
                        let fan_buf = self.fan_indices.buffer()?;
                        let idx_count = cmd.topology.index_count(count);
                        if idx_count == 0 {
                            return None;
                        }
                        Some(ModDrawKind::Indexed {
                            buffer: fan_buf.clone(),
                            format: wgpu::IndexFormat::Uint32,
                            indices: 0..idx_count,
                            base_vertex: range.start as i32,
                        })
                    }
                    _ => Some(ModDrawKind::Vertices {
                        vertices: range.clone(),
                    }),
                }
            }
            DrawRange::Indexed {
                indices: idx_range,
                base_vertex,
            } => {
                let (buf, format, _byte_range) = explicit_index?;
                if idx_range.is_empty() {
                    return None;
                }
                Some(ModDrawKind::Indexed {
                    buffer: buf,
                    format,
                    indices: idx_range.clone(),
                    base_vertex: *base_vertex,
                })
            }
            _ => None,
        }
    }

    /// The chunk of one indirect draw, which the GPU reads its commands from.
    fn indirect_chunk(&self, cmd: &PreparedDraw, indirect: &IndirectSource) -> ModDrawChunk {
        let vertex_buffers = indirect
            .mesh
            .iter()
            .flat_map(|mesh| mesh.vertex_buffers.iter())
            .map(|(binding, buf, len)| (*binding, buf.clone(), 0..*len))
            .collect();
        ModDrawChunk {
            slot: cmd.slot,
            vertex_buffers,
            kind: ModDrawKind::Indirect {
                buffer: indirect.buffer.clone(),
                offset: indirect.offset,
                count: indirect.max_count,
                count_buffer: indirect.count.clone(),
                index: indirect
                    .index_buffer()
                    .map(|(buf, format)| (buf.clone(), *format)),
            },
            instances: 0..1,
            mod_bind_group: cmd.set1_bind_group.clone(),
            mod_globals: self.pack_globals(cmd.slot),
        }
    }

    /// Slot's frame-uniform group for a shader pack's target, while a pack is selected.
    pub(super) fn pack_globals(&self, slot: usize) -> Option<wgpu::BindGroup> {
        Some(self.pack_source_of(slot)?.group.clone())
    }

    /// Same as [`Self::draw_excluding`], targeting a shader pack's `colortex0` + `depthtex0`
    /// prepared with [`Self::ensure_pack_pipelines`], skipping slots bound to translated pack
    /// programs.
    pub fn draw_pack(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        first: usize,
        last: usize,
        bound_slots: &[usize],
    ) {
        self.draw_runs(
            pass,
            indices,
            true,
            self.runs
                .iter()
                .filter(|run| {
                    first <= run.stage && run.stage <= last && !bound_slots.contains(&run.slot)
                })
                .map(|run| (run, run.quads.clone())),
        );
        self.draw_prepared_cmds(
            pass,
            indices,
            true,
            self.draws.iter().filter(|cmd| {
                first <= cmd.stage && cmd.stage <= last && !bound_slots.contains(&cmd.slot)
            }),
        );
    }
}
