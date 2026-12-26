//! Preparing and drawing a frame's mod pipelines: the batch a frame submits, the runs and
//! unified draws it resolves, the set-1 bind groups prepared for them, and the draws recorded
//! into a render pass.

use super::super::mod_meshes::{ResolvedMeshDraw, wgpu_index_format};
use super::super::world_primitives::Upload;
use super::bindings::{ResolvedDrawBindings, ResolvedSet1Entry, Set1CacheKey, Set1ResourceKey};
use super::{
    CachedVariant, Compiled, ModPipelines, ModifierStacks, PipelineDraw, PipelineDrawSource,
    PipelineRun, PipelineVertex, Pipelines, SamplerLayout, TargetUse, VariantTarget,
    align_up_usize, compiled_in, compiled_mut_in, fallback_vanilla_blocks, mips_conflict,
    upload_transient_bytes,
};
use glam::Mat4;
use mod_api::{BindingKind, DrawRange, MeshDraw, PipelineDrawError, PrimitiveTopology};

/// A run as uploaded: where its quads start in the vertex buffer.
pub(super) struct Run {
    // Stage callbacks select indices in the submitted batch, even if an earlier run was skipped.
    pub(super) submitted_index: usize,
    pub(super) slot: usize,
    pub(super) stage: usize,
    pub(super) quads: std::ops::Range<u32>,
    pub(super) modifier_stack: u32,
}

/// A unified draw command as prepared for the GPU render pass (zero-copy for retained meshes).
pub(crate) struct PreparedDraw {
    // Stage callbacks select indices in the submitted batch, even if an earlier draw failed.
    pub(super) submitted_index: usize,
    pub(super) slot: usize,
    pub(super) stage: usize,
    pub(super) modifier_stack: u32,
    pub(super) topology: PrimitiveTopology,
    pub(super) draw: MeshDraw,
    pub(super) source: PipelineDrawSource,
    /// An empty layout draws with the base pipeline; otherwise use its nearest-sampler variant.
    pub(super) sampler_layout: SamplerLayout,
    pub(super) set1_bind_group: Option<(wgpu::BindGroup, Vec<u32>)>,
}

/// Where textured pipelines' textures come from when the renderer builds them
/// ([`mod_api::RenderPipeline::textured`]).
#[derive(Clone, Copy)]
pub struct TextureSources<'a> {
    /// The 2D atlas the blocks and items atlases' sprites are drawn from.
    pub atlas: &'a wgpu::TextureView,
    /// A sprite's `[u0, v0, u1, v1]` in `atlas`, by its name there; `None` for no such sprite.
    pub sprite: &'a dyn Fn(&str) -> Option<[f32; 4]>,
}

/// A frame's pipeline draws, as the game queued them: legacy quad runs plus unified
/// `draw_vertices` / `draw_mesh` commands.
#[derive(Clone, Copy, Debug, Default)]
pub struct Batch<'a> {
    /// The pipelines of the resources the frame draws with; `None` draws nothing.
    pub set: Option<&'a Pipelines>,
    pub vertices: &'a [PipelineVertex],
    pub runs: &'a [PipelineRun],
    /// Unified `draw_vertices` / `draw_mesh` / `pipeline_quads` commands for standard stages.
    pub draws: &'a [PipelineDraw],
    /// Transient per-frame vertex byte pool referenced by `draws`.
    pub transient_vertices: &'a [u8],
    /// Transient per-frame index byte pool referenced by `draws`.
    pub transient_indices: &'a [u8],
    /// Per-frame inline uniform & push-constant byte pool referenced by `draws`.
    pub inline_uniforms: &'a [u8],
    /// Per-frame expanded texel-buffer byte pool referenced by `draws`.
    pub texel_data: &'a [u8],
    /// Interned modifier stacks referenced by `runs[*].modifier_stack` and
    /// `draws[*].modifier_stack`; `None` means empty.
    pub modifiers: Option<&'a ModifierStacks>,
    /// Modifier definitions for `modifiers`; `None` reads `registered_modifiers()`.
    pub modifier_defs: Option<&'a [mod_api::PipelineModifier]>,
    /// Order-independent transparency pipeline quad vertices and runs (`OitTranslucent`).
    pub oit_vertices: &'a [PipelineVertex],
    pub oit_runs: &'a [PipelineRun],
    /// Unified `draw_vertices` / `draw_mesh` / `pipeline_quads` commands for OIT stages.
    pub oit_draws: &'a [PipelineDraw],
    /// Transient per-frame vertex byte pool referenced by `oit_draws`.
    pub oit_transient_vertices: &'a [u8],
    /// Transient per-frame index byte pool referenced by `oit_draws`.
    pub oit_transient_indices: &'a [u8],
    /// Per-frame inline uniform & push-constant byte pool referenced by `oit_draws`.
    pub oit_inline_uniforms: &'a [u8],
    /// Per-frame expanded texel-buffer byte pool referenced by `oit_draws`.
    pub oit_texel_data: &'a [u8],
    /// Seconds of game time (fallback `Globals.GameTime` when no full vanilla block is supplied).
    pub time: f32,
}

impl ModPipelines {
    pub(crate) fn warn_prepare_error(&mut self, slot: usize, error: PipelineDrawError) {
        if self.warned_variants.insert(slot) {
            log::warn!("Sunrise: mod pipeline slot {slot} refused in preparation: {error:?}");
        }
    }

    /// Upload the frame's quads and vanilla blocks (`core_lines::uniforms` layout or `view_proj`/`viewport`/`batch.time`), returning the largest page's index count.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        upload: Upload<'_>,
        batch: &Batch<'_>,
        view_proj: Mat4,
        viewport: [u32; 2],
        vanilla_blocks: Option<&[u8; 1024]>,
    ) -> u32 {
        self.runs.clear();
        self.oit_runs.clear();
        self.draws.clear();
        self.oit_draws.clear();
        if batch
            .set
            .is_none_or(|set| set.generation() != self.generation)
        {
            return 0;
        }
        let modifier_defs = match batch.modifier_defs {
            Some(defs) => defs,
            None => crate::mod_pipelines::registered_modifiers(),
        };
        self.prepare_runs(device, batch, modifier_defs);
        self.prepare_oit_runs(device, batch, modifier_defs);
        let (mut max_index_quads, mut max_fan_verts) =
            self.prepare_world_draws(device, batch, modifier_defs);
        let (index_quads, fan_verts) = self.prepare_oit_draws(device, batch, modifier_defs);
        max_index_quads = max_index_quads.max(index_quads);
        max_fan_verts = max_fan_verts.max(fan_verts);
        if self.runs.is_empty()
            && self.oit_runs.is_empty()
            && self.draws.is_empty()
            && self.oit_draws.is_empty()
        {
            if let Some(blocks) = vanilla_blocks {
                self.last_vanilla_blocks.copy_from_slice(blocks);
                upload(&self.vanilla, blocks);
                self.upload_pack_blocks(upload, blocks);
            }
            return 0;
        }
        self.prepare_set1_bindings(device, upload, batch);
        let max_index_quads =
            self.upload_prepared_geometry(device, upload, batch, max_index_quads, max_fan_verts);
        self.publish_vanilla_blocks(upload, view_proj, viewport, batch, vanilla_blocks);
        max_index_quads
    }

    /// Push `batch.runs` as prepared runs, building the modifier variants they need.
    fn prepare_runs(
        &mut self,
        device: &wgpu::Device,
        batch: &Batch<'_>,
        modifier_defs: &[mod_api::PipelineModifier],
    ) {
        let mut next = 0;
        for (submitted_index, run) in batch.runs.iter().enumerate() {
            let quads = next..next + run.quads;
            next = quads.end;
            if quads.end as usize * 4 > batch.vertices.len() {
                continue;
            }
            let Some(Some(compiled)) = self.pipelines.get_mut(run.slot as usize) else {
                continue;
            };
            let variant = match batch.modifiers {
                _ if run.modifier_stack == ModifierStacks::EMPTY => ModifierStacks::EMPTY,
                Some(stacks) => {
                    let slots = stacks.get(run.modifier_stack);
                    let variant = Self::variant_id(&mut self.variant_ids, slots);
                    Self::ensure_modifier_variant(
                        device,
                        self.color_format,
                        compiled,
                        variant,
                        slots,
                        modifier_defs,
                    );
                    variant
                }
                // A stack with no table to resolve it draws nothing.
                None => u32::MAX,
            };
            self.runs.push(Run {
                submitted_index,
                slot: run.slot as usize,
                stage: run.stage as usize,
                quads,
                modifier_stack: variant,
            });
        }
    }

    /// Push `batch.oit_runs` as prepared OIT runs, skipping ones without an OIT pipeline.
    fn prepare_oit_runs(
        &mut self,
        device: &wgpu::Device,
        batch: &Batch<'_>,
        modifier_defs: &[mod_api::PipelineModifier],
    ) {
        let mut oit_next = 0;
        for (submitted_index, run) in batch.oit_runs.iter().enumerate() {
            let quads = oit_next..oit_next + run.quads;
            oit_next = quads.end;
            if quads.end as usize * 4 > batch.oit_vertices.len() || run.stage >= 3 {
                continue;
            }
            let Some(Some(compiled)) = self.pipelines.get_mut(run.slot as usize) else {
                continue;
            };
            if compiled.oit.is_none() {
                continue;
            }
            let variant = match batch.modifiers {
                _ if run.modifier_stack == ModifierStacks::EMPTY => ModifierStacks::EMPTY,
                Some(stacks) => {
                    let slots = stacks.get(run.modifier_stack);
                    let variant = Self::variant_id(&mut self.variant_ids, slots);
                    Self::ensure_oit_modifier_variant(
                        device,
                        compiled,
                        run.stage as usize,
                        variant,
                        slots,
                        modifier_defs,
                    );
                    variant
                }
                None => u32::MAX,
            };
            self.oit_runs.push(Run {
                submitted_index,
                slot: run.slot as usize,
                stage: run.stage as usize,
                quads,
                modifier_stack: variant,
            });
        }
    }

    /// Push `batch.draws` as prepared draws; returns the largest quad and fan index counts.
    fn prepare_world_draws(
        &mut self,
        device: &wgpu::Device,
        batch: &Batch<'_>,
        modifier_defs: &[mod_api::PipelineModifier],
    ) -> (u32, u32) {
        let mut max_index_quads = 0u32;
        let mut max_fan_verts = 0u32;
        for (submitted_index, cmd) in batch.draws.iter().enumerate() {
            let slot = cmd.slot as usize;
            let key = (slot, cmd.sampler_layout().clone(), VariantTarget::World);
            if let Err(error) = self.ensure_variant(device, &key) {
                self.warn_prepare_error(slot, error);
                continue;
            }
            let Some(compiled) = compiled_mut_in(&mut self.pipelines, &mut self.variants, &key)
            else {
                continue;
            };
            let (variant, topology) = match batch.modifiers {
                _ if cmd.modifier_stack == ModifierStacks::EMPTY => {
                    (ModifierStacks::EMPTY, compiled.source.recipe.state.topology)
                }
                Some(stacks) => {
                    let slots = stacks.get(cmd.modifier_stack);
                    let variant = Self::variant_id(&mut self.variant_ids, slots);
                    Self::ensure_modifier_variant(
                        device,
                        self.color_format,
                        compiled,
                        variant,
                        slots,
                        modifier_defs,
                    );
                    let state = ModifierStacks::apply_slots(
                        slots,
                        compiled.source.recipe.state,
                        modifier_defs,
                    );
                    (variant, state.topology)
                }
                // A stack with no table to resolve it draws nothing.
                None => (u32::MAX, compiled.source.recipe.state.topology),
            };
            if let DrawRange::Vertices(ref range) = cmd.draw.range {
                let count = range.end.saturating_sub(range.start);
                match topology {
                    PrimitiveTopology::Quads | PrimitiveTopology::Lines => {
                        max_index_quads = max_index_quads.max(count / 4);
                    }
                    PrimitiveTopology::TriangleFan => {
                        max_fan_verts = max_fan_verts.max(count);
                    }
                    _ => {}
                }
            }
            self.draws.push(PreparedDraw {
                submitted_index,
                slot: cmd.slot as usize,
                stage: cmd.stage as usize,
                modifier_stack: variant,
                topology,
                draw: cmd.draw.clone(),
                source: cmd.source.clone(),
                sampler_layout: key.1,
                set1_bind_group: None,
            });
        }
        (max_index_quads, max_fan_verts)
    }

    /// Push `batch.oit_draws` as prepared OIT draws; returns the largest quad and fan counts.
    fn prepare_oit_draws(
        &mut self,
        device: &wgpu::Device,
        batch: &Batch<'_>,
        modifier_defs: &[mod_api::PipelineModifier],
    ) -> (u32, u32) {
        let mut max_index_quads = 0u32;
        let mut max_fan_verts = 0u32;
        for (submitted_index, cmd) in batch.oit_draws.iter().enumerate() {
            if cmd.stage >= 3 {
                continue;
            }
            let slot = cmd.slot as usize;
            let key = (slot, cmd.sampler_layout().clone(), VariantTarget::World);
            if let Err(error) = self.ensure_variant(device, &key) {
                self.warn_prepare_error(slot, error);
                continue;
            }
            let Some(compiled) = compiled_mut_in(&mut self.pipelines, &mut self.variants, &key)
            else {
                continue;
            };
            if compiled.oit.is_none() {
                continue;
            }
            let (variant, topology) = match batch.modifiers {
                _ if cmd.modifier_stack == ModifierStacks::EMPTY => {
                    (ModifierStacks::EMPTY, compiled.source.recipe.state.topology)
                }
                Some(stacks) => {
                    let slots = stacks.get(cmd.modifier_stack);
                    let variant = Self::variant_id(&mut self.variant_ids, slots);
                    Self::ensure_oit_modifier_variant(
                        device,
                        compiled,
                        cmd.stage as usize,
                        variant,
                        slots,
                        modifier_defs,
                    );
                    let state = ModifierStacks::apply_slots(
                        slots,
                        compiled.source.recipe.state,
                        modifier_defs,
                    );
                    (variant, state.topology)
                }
                // A stack with no table to resolve it draws nothing.
                None => (u32::MAX, compiled.source.recipe.state.topology),
            };
            if let DrawRange::Vertices(ref range) = cmd.draw.range {
                let count = range.end.saturating_sub(range.start);
                match topology {
                    PrimitiveTopology::Quads | PrimitiveTopology::Lines => {
                        max_index_quads = max_index_quads.max(count / 4);
                    }
                    PrimitiveTopology::TriangleFan => {
                        max_fan_verts = max_fan_verts.max(count);
                    }
                    _ => {}
                }
            }
            self.oit_draws.push(PreparedDraw {
                submitted_index,
                slot: cmd.slot as usize,
                stage: cmd.stage as usize,
                modifier_stack: variant,
                topology,
                draw: cmd.draw.clone(),
                source: cmd.source.clone(),
                sampler_layout: key.1,
                set1_bind_group: None,
            });
        }
        (max_index_quads, max_fan_verts)
    }

    /// Upload the prepared runs' vertices, the transient buffers and the fan indices.
    fn upload_prepared_geometry(
        &mut self,
        device: &wgpu::Device,
        upload: Upload<'_>,
        batch: &Batch<'_>,
        mut max_index_quads: u32,
        max_fan_verts: u32,
    ) -> u32 {
        if let Some(last) = self.runs.last() {
            let quads = last.quads.end;
            self.vertices.upload(
                device,
                upload,
                "Mod pipeline quads",
                bytemuck::cast_slice(&batch.vertices[..quads as usize * 4]),
                4 * std::mem::size_of::<PipelineVertex>() as u64,
                0,
            );
            max_index_quads = max_index_quads.max(self.vertices.index_quads(quads));
        }
        if let Some(last) = self.oit_runs.last() {
            let quads = last.quads.end;
            self.oit_vertices.upload(
                device,
                upload,
                "Mod pipeline OIT quads",
                bytemuck::cast_slice(&batch.oit_vertices[..quads as usize * 4]),
                4 * std::mem::size_of::<PipelineVertex>() as u64,
                0,
            );
            max_index_quads = max_index_quads.max(self.oit_vertices.index_quads(quads));
        }
        upload_transient_bytes(
            &mut self.transient_vbuf,
            device,
            upload,
            "Mod pipeline transient vertices",
            wgpu::BufferUsages::VERTEX,
            batch.transient_vertices,
        );
        upload_transient_bytes(
            &mut self.transient_ibuf,
            device,
            upload,
            "Mod pipeline transient indices",
            wgpu::BufferUsages::INDEX,
            batch.transient_indices,
        );
        upload_transient_bytes(
            &mut self.oit_transient_vbuf,
            device,
            upload,
            "Mod pipeline OIT transient vertices",
            wgpu::BufferUsages::VERTEX,
            batch.oit_transient_vertices,
        );
        upload_transient_bytes(
            &mut self.oit_transient_ibuf,
            device,
            upload,
            "Mod pipeline OIT transient indices",
            wgpu::BufferUsages::INDEX,
            batch.oit_transient_indices,
        );
        if max_fan_verts >= 3 {
            self.fan_indices
                .ensure_with_upload(device, upload, max_fan_verts);
        }
        max_index_quads
    }

    /// Copy `blocks` into the vanilla buffer (and a shader pack's), falling back to the
    /// frame's own projection when the caller passes none.
    fn publish_vanilla_blocks(
        &mut self,
        upload: Upload<'_>,
        view_proj: Mat4,
        viewport: [u32; 2],
        batch: &Batch<'_>,
        vanilla_blocks: Option<&[u8; 1024]>,
    ) {
        let fallback;
        let blocks = match vanilla_blocks {
            Some(b) => b,
            None => {
                fallback = fallback_vanilla_blocks(view_proj, viewport, batch.time);
                &fallback
            }
        };
        self.last_vanilla_blocks.copy_from_slice(blocks);
        upload(&self.vanilla, blocks);
        self.upload_pack_blocks(upload, blocks);
    }

    /// Stage all per-frame inline uniforms, push constants, and texel buffers from `batch` into
    /// growing GPU buffers and build/lookup cached set-1 `wgpu::BindGroup`s for each prepared draw.
    fn prepare_set1_bindings<'b>(
        &mut self,
        device: &wgpu::Device,
        upload: Upload<'_>,
        batch: &Batch<'b>,
    ) {
        let ubo_align = (device.limits().min_uniform_buffer_offset_alignment as usize).max(16);
        let storage_align = (device.limits().min_storage_buffer_offset_alignment as usize).max(4);
        let limits = device.limits();
        let max_buffer = limits.max_buffer_size;
        let max_uniform = limits.max_uniform_buffer_binding_size.min(max_buffer);
        let max_texel = limits.max_storage_buffer_binding_size.min(max_buffer);
        self.inline_uniform_staging.clear();
        self.texel_staging.clear();

        struct StagedDraw {
            is_oit: bool,
            /// The pass the draw runs in as far as it is known before encoding: each OIT
            /// stage is its own pass (`1 + stage`); the standard stages share scope `0`.
            scope: u32,
            prepared_idx: usize,
            slot: usize,
            inline_spans: Vec<(u32, u64)>,
            texel_spans: Vec<(u64, u64)>,
        }
        let mut staged: Vec<(StagedDraw, &'b ResolvedDrawBindings)> = Vec::new();

        let mut stage_list = |is_oit: bool,
                              cmds: &'b [PipelineDraw],
                              prepared: &[PreparedDraw],
                              inline_pool: &[u8],
                              texel_pool: &[u8]| {
            for (idx, prepared) in prepared.iter().enumerate() {
                let cmd = &cmds[prepared.submitted_index];
                let compiled = compiled_in(
                    &self.pipelines,
                    &self.variants,
                    prepared.slot,
                    &prepared.sampler_layout,
                )
                .expect("prepared world variant");
                if compiled.set1_layout.is_none() {
                    continue;
                }
                let Some(bindings) = &cmd.bindings else {
                    continue;
                };
                if bindings.entries.len() != compiled.set1_entries.len() {
                    continue;
                }
                let mut inline_spans = Vec::new();
                let mut texel_spans = Vec::new();
                let mut ok = true;
                for (entry, spec) in bindings.entries.iter().zip(&compiled.set1_entries) {
                    match (entry, spec.kind) {
                        (
                            ResolvedSet1Entry::InlineUniform { byte_range },
                            BindingKind::UniformBuffer { min_size },
                        ) => {
                            let Some(slice) = inline_pool.get(byte_range.clone()) else {
                                ok = false;
                                break;
                            };
                            let start =
                                align_up_usize(self.inline_uniform_staging.len(), ubo_align);
                            let padded_len = align_up_usize(slice.len().max(min_size as usize), 16);
                            if padded_len as u64 > max_uniform
                                || (start + padded_len) as u64 > max_buffer
                            {
                                ok = false;
                                break;
                            }
                            self.inline_uniform_staging.resize(start, 0);
                            self.inline_uniform_staging.extend_from_slice(slice);
                            self.inline_uniform_staging.resize(start + padded_len, 0);
                            inline_spans.push((start as u32, padded_len as u64));
                        }
                        (
                            ResolvedSet1Entry::TexelBuffer { byte_range },
                            BindingKind::TexelBuffer { .. },
                        ) => {
                            let Some(slice) = texel_pool.get(byte_range.clone()) else {
                                ok = false;
                                break;
                            };
                            if slice.is_empty() || !slice.len().is_multiple_of(4) {
                                ok = false;
                                break;
                            }
                            let start = align_up_usize(self.texel_staging.len(), storage_align);
                            if slice.len() as u64 > max_texel
                                || (start + slice.len()) as u64 > max_buffer
                            {
                                ok = false;
                                break;
                            }
                            self.texel_staging.resize(start, 0);
                            self.texel_staging.extend_from_slice(slice);
                            texel_spans.push((start as u64, slice.len() as u64));
                        }
                        _ => {}
                    }
                }
                if ok && let Some((_, pc_size)) = compiled.push_constant_slot {
                    if let Some(ref pc_range) = bindings.push_constants
                        && let Some(slice) = inline_pool.get(pc_range.clone())
                    {
                        let start = align_up_usize(self.inline_uniform_staging.len(), ubo_align);
                        let padded_len = align_up_usize(slice.len().max(pc_size as usize), 16);
                        if padded_len as u64 > max_uniform
                            || (start + padded_len) as u64 > max_buffer
                        {
                            ok = false;
                        } else {
                            self.inline_uniform_staging.resize(start, 0);
                            self.inline_uniform_staging.extend_from_slice(slice);
                            self.inline_uniform_staging.resize(start + padded_len, 0);
                            inline_spans.push((start as u32, padded_len as u64));
                        }
                    } else {
                        ok = false;
                    }
                }
                if ok {
                    staged.push((
                        StagedDraw {
                            is_oit,
                            scope: if is_oit { 1 + cmd.stage } else { 0 },
                            prepared_idx: idx,
                            slot: cmd.slot as usize,
                            inline_spans,
                            texel_spans,
                        },
                        bindings,
                    ));
                }
            }
        };

        stage_list(
            false,
            batch.draws,
            &self.draws,
            batch.inline_uniforms,
            batch.texel_data,
        );
        stage_list(
            true,
            batch.oit_draws,
            &self.oit_draws,
            batch.oit_inline_uniforms,
            batch.oit_texel_data,
        );
        if staged.is_empty() {
            self.set1_bind_group_cache.clear();
            return;
        }

        if !self.inline_uniform_staging.is_empty() {
            let need = self.inline_uniform_staging.len() as u64;
            let grew = self
                .inline_uniform_buf
                .as_ref()
                .is_none_or(|b| b.size() < need);
            if grew {
                let cap = need.next_power_of_two().max(4096).min(max_buffer);
                self.inline_uniform_buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Mod pipeline inline uniforms"),
                    size: cap,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
                self.set1_bind_group_cache.clear();
            }
            if let Some(buf) = &self.inline_uniform_buf {
                upload(buf, &self.inline_uniform_staging);
            }
        }

        if !self.texel_staging.is_empty() {
            let need = self.texel_staging.len() as u64;
            let grew = self
                .texel_storage_buf
                .as_ref()
                .is_none_or(|b| b.size() < need);
            if grew {
                let cap = need.next_power_of_two().max(4096).min(max_buffer);
                self.texel_storage_buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Mod pipeline texel buffers"),
                    size: cap,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
                self.set1_bind_group_cache.clear();
            }
            if let Some(buf) = &self.texel_storage_buf {
                upload(buf, &self.texel_staging);
            }
        }

        // wgpu gives a buffer written by shaders one usage for the whole pass: a buffer bound
        // read-write and read-only within one pass is refused before any GPU call, and so is
        // one bound twice in a draw with a writable binding. A buffer may be read-only in one
        // pass and read-write in another, so the check is scoped to the pass: each OIT stage
        // is a pass of its own, and the standard stages, which a frame may encode into one
        // pass, share a scope.
        self.storage_uses.clear();
        self.storage_conflicts.clear();
        for (sd, bindings) in &staged {
            let Some(compiled) = compiled_in(
                &self.pipelines,
                &self.variants,
                sd.slot,
                &bindings.sampler_layout,
            ) else {
                continue;
            };
            for (entry, spec) in bindings.entries.iter().zip(&compiled.set1_entries) {
                if let (
                    ResolvedSet1Entry::StorageBuffer { id, .. },
                    BindingKind::StorageBuffer { read_only, .. },
                ) = (entry, spec.kind)
                {
                    let key = (sd.scope, *id);
                    let used = self.storage_uses.entry(key).or_default();
                    if read_only {
                        used.0 = true;
                    } else {
                        used.1 = true;
                    }
                    if used.0 && used.1 {
                        self.storage_conflicts.insert(key);
                    }
                }
            }
        }
        for &(_, id) in &self.storage_conflicts {
            if self.warned_storage_conflicts.insert(id) {
                log::warn!(
                    "Sunrise: mod draws binding storage buffer {id} both read-only and read-write in one pass are skipped"
                );
            }
        }

        // The same holds for a render target's mip levels: wgpu gives each one usage for the
        // whole pass, so a level one draw writes as a storage image cannot be sampled, or bound
        // with another storage access, by any other draw of the pass, nor by the draw itself.
        // Read-only storage and sampling share a usage and may be combined.
        self.target_uses.clear();
        self.target_conflicts.clear();
        for (sd, bindings) in &staged {
            for entry in &bindings.entries {
                let (ResolvedSet1Entry::Texture {
                    mips: Some(mips), ..
                }
                | ResolvedSet1Entry::StorageImage { mips, .. }) = entry
                else {
                    continue;
                };
                for level in mips.levels() {
                    let key = (sd.scope, mips.texture, level);
                    let used = self.target_uses.entry(key).or_default();
                    *used |= mips.usage.bit();
                    if TargetUse::conflict(*used) {
                        self.target_conflicts.insert(key);
                    }
                }
            }
        }
        for &(_, texture, _) in &self.target_conflicts {
            if self.warned_target_conflicts.insert(texture) {
                log::warn!(
                    "Sunrise: mod draws using a mip level of render target texture {texture} in conflicting ways (written as a storage image and also sampled or bound with another access) in one pass are skipped"
                );
            }
        }

        // Only bind groups the previous frame used survive into this one, so a released
        // uniform buffer, a resized or retired texture and a disabled mod's resources are
        // dropped with the first frame that no longer draws them.
        let mut previous = std::mem::take(&mut self.set1_bind_group_cache);
        for (sd, bindings) in staged {
            let Some(compiled) = compiled_in(
                &self.pipelines,
                &self.variants,
                sd.slot,
                &bindings.sampler_layout,
            ) else {
                continue;
            };
            let Some(ref set1_layout) = compiled.set1_layout else {
                continue;
            };
            let mut key_resources = Vec::with_capacity(
                compiled.set1_entries.len() + usize::from(compiled.push_constant_slot.is_some()),
            );
            let mut dynamic_offsets: Vec<u32> = Vec::new();
            let mut inline_cursor = 0usize;
            let mut texel_cursor = 0usize;
            let mut valid = true;
            for (entry, spec) in bindings.entries.iter().zip(&compiled.set1_entries) {
                match (entry, spec.kind) {
                    (
                        ResolvedSet1Entry::UniformBuffer { id, byte_len, .. },
                        BindingKind::UniformBuffer { .. },
                    ) => {
                        key_resources.push(Set1ResourceKey::RetainedUniform(*id, *byte_len));
                        dynamic_offsets.push(0);
                    }
                    (
                        ResolvedSet1Entry::InlineUniform { .. },
                        BindingKind::UniformBuffer { .. },
                    ) => {
                        let (offset, size) = sd.inline_spans[inline_cursor];
                        inline_cursor += 1;
                        key_resources.push(Set1ResourceKey::InlineUniform(size));
                        dynamic_offsets.push(offset);
                    }
                    (
                        ResolvedSet1Entry::Texture { view_id, mips, .. },
                        BindingKind::CombinedImageSampler { .. },
                    ) => {
                        if mips.as_ref().is_some_and(|mips| {
                            mips_conflict(&self.target_conflicts, sd.scope, mips)
                        }) {
                            valid = false;
                            break;
                        }
                        key_resources.push(Set1ResourceKey::Texture(*view_id));
                    }
                    (ResolvedSet1Entry::TexelBuffer { .. }, BindingKind::TexelBuffer { .. }) => {
                        let (offset, size) = sd.texel_spans[texel_cursor];
                        texel_cursor += 1;
                        key_resources.push(Set1ResourceKey::TexelBuffer(offset, size));
                    }
                    (
                        ResolvedSet1Entry::StorageBuffer {
                            id, offset, size, ..
                        },
                        BindingKind::StorageBuffer { .. },
                    ) => {
                        if self.storage_conflicts.contains(&(sd.scope, *id)) {
                            valid = false;
                            break;
                        }
                        key_resources.push(Set1ResourceKey::Storage(*id, *offset, *size));
                    }
                    (
                        ResolvedSet1Entry::StorageImage {
                            view_id,
                            format,
                            mips,
                            ..
                        },
                        BindingKind::StorageImage { .. },
                    ) => {
                        if spec.storage_format != Some(*format)
                            || mips_conflict(&self.target_conflicts, sd.scope, mips)
                        {
                            valid = false;
                            break;
                        }
                        key_resources.push(Set1ResourceKey::StorageImage(*view_id));
                    }
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            if !valid {
                continue;
            }
            if compiled.push_constant_slot.is_some() {
                let (offset, size) = sd.inline_spans[inline_cursor];
                key_resources.push(Set1ResourceKey::InlineUniform(size));
                dynamic_offsets.push(offset);
            }

            let cache_key = Set1CacheKey {
                slot: sd.slot,
                sampler_layout: bindings.sampler_layout.clone(),
                generation: self.generation,
                resources: key_resources,
            };
            let bind_group = if let Some(cached) = self.set1_bind_group_cache.get(&cache_key) {
                cached.clone()
            } else if let Some(kept) = previous.remove(&cache_key) {
                self.set1_bind_group_cache.insert(cache_key, kept.clone());
                kept
            } else {
                let mut bg_entries: Vec<wgpu::BindGroupEntry<'_>> = Vec::new();
                let mut inline_i = 0usize;
                let mut texel_i = 0usize;
                for (entry, spec) in bindings.entries.iter().zip(&compiled.set1_entries) {
                    match (entry, spec.kind) {
                        (
                            ResolvedSet1Entry::UniformBuffer {
                                buffer, byte_len, ..
                            },
                            BindingKind::UniformBuffer { .. },
                        ) => {
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(*byte_len),
                                }),
                            });
                        }
                        (
                            ResolvedSet1Entry::InlineUniform { .. },
                            BindingKind::UniformBuffer { .. },
                        ) => {
                            let (_, size) = sd.inline_spans[inline_i];
                            inline_i += 1;
                            let Some(buf) = self.inline_uniform_buf.as_ref() else {
                                valid = false;
                                break;
                            };
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: buf,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(size),
                                }),
                            });
                        }
                        (
                            ResolvedSet1Entry::Texture { view, .. },
                            BindingKind::CombinedImageSampler { .. },
                        ) => {
                            let Some(sampler) = spec.sampler.as_ref() else {
                                valid = false;
                                break;
                            };
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::TextureView(view),
                            });
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding + 1,
                                resource: wgpu::BindingResource::Sampler(sampler),
                            });
                        }
                        (
                            ResolvedSet1Entry::TexelBuffer { .. },
                            BindingKind::TexelBuffer { .. },
                        ) => {
                            let (offset, size) = sd.texel_spans[texel_i];
                            texel_i += 1;
                            let Some(buf) = self.texel_storage_buf.as_ref() else {
                                valid = false;
                                break;
                            };
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: buf,
                                    offset,
                                    size: wgpu::BufferSize::new(size),
                                }),
                            });
                        }
                        (
                            ResolvedSet1Entry::StorageBuffer {
                                buffer,
                                offset,
                                size,
                                ..
                            },
                            BindingKind::StorageBuffer { .. },
                        ) => {
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer,
                                    offset: *offset,
                                    size: wgpu::BufferSize::new(*size),
                                }),
                            });
                        }
                        (
                            ResolvedSet1Entry::StorageImage { view, .. },
                            BindingKind::StorageImage { .. },
                        ) => {
                            bg_entries.push(wgpu::BindGroupEntry {
                                binding: spec.binding,
                                resource: wgpu::BindingResource::TextureView(view),
                            });
                        }
                        _ => {
                            valid = false;
                            break;
                        }
                    }
                }
                if valid && let Some((pc_binding, _)) = compiled.push_constant_slot {
                    let (_, size) = sd.inline_spans[inline_i];
                    if let Some(buf) = self.inline_uniform_buf.as_ref() {
                        bg_entries.push(wgpu::BindGroupEntry {
                            binding: pc_binding,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: buf,
                                offset: 0,
                                size: wgpu::BufferSize::new(size),
                            }),
                        });
                    } else {
                        valid = false;
                    }
                }
                if !valid {
                    continue;
                }
                let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let created = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Mod pipeline set-1"),
                    layout: set1_layout,
                    entries: &bg_entries,
                });
                if let Some(error) = pollster::block_on(validation.pop()) {
                    log::warn!("Sunrise: a mod draw's set-1 bindings were refused: {error}");
                    continue;
                }
                self.set1_bind_group_cache
                    .insert(cache_key, created.clone());
                created
            };

            let target = if sd.is_oit {
                self.oit_draws.get_mut(sd.prepared_idx)
            } else {
                self.draws.get_mut(sd.prepared_idx)
            };
            if let Some(prepared) = target {
                prepared.set1_bind_group = Some((bind_group, dynamic_offsets));
            }
        }
    }

    pub(crate) fn issue_prepared_draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        quad_indices: &wgpu::Buffer,
        transient_vbuf: Option<&wgpu::Buffer>,
        transient_ibuf: Option<&wgpu::Buffer>,
        cmd: &PreparedDraw,
    ) {
        if cmd.draw.instances.is_empty() {
            return;
        }
        match &cmd.source {
            PipelineDrawSource::Transient {
                vertex_ranges,
                index_range,
            } => {
                let Some(vbuf) = transient_vbuf else {
                    return;
                };
                for (binding, range) in vertex_ranges {
                    if range.end > vbuf.size() {
                        return;
                    }
                    pass.set_vertex_buffer(*binding, vbuf.slice(range.clone()));
                }
                match &cmd.draw.range {
                    DrawRange::Vertices(range) => {
                        self.issue_non_indexed_draw(
                            pass,
                            quad_indices,
                            cmd.topology,
                            range.clone(),
                            cmd.draw.instances.clone(),
                        );
                    }
                    DrawRange::Indexed {
                        indices,
                        base_vertex,
                    } => {
                        let Some((fmt, ib_range)) = index_range else {
                            return;
                        };
                        let Some(ibuf) = transient_ibuf else {
                            return;
                        };
                        if ib_range.end > ibuf.size() || indices.is_empty() {
                            return;
                        }
                        pass.set_index_buffer(
                            ibuf.slice(ib_range.clone()),
                            wgpu_index_format(*fmt),
                        );
                        pass.draw_indexed(
                            indices.clone(),
                            *base_vertex,
                            cmd.draw.instances.clone(),
                        );
                    }
                    _ => {}
                }
            }
            PipelineDrawSource::Retained(resolved) => {
                self.issue_retained_draw(pass, quad_indices, cmd, resolved);
            }
            PipelineDrawSource::Indirect(indirect) => {
                self.issue_indirect_draw(pass, indirect);
            }
        }
    }

    /// Bind a retained mesh's buffers and draw its vertex or index range.
    fn issue_retained_draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        quad_indices: &wgpu::Buffer,
        cmd: &PreparedDraw,
        resolved: &ResolvedMeshDraw,
    ) {
        for (binding, buf, len) in &resolved.vertex_buffers {
            pass.set_vertex_buffer(*binding, buf.slice(0..*len));
        }
        match &cmd.draw.range {
            DrawRange::Vertices(range) => {
                self.issue_non_indexed_draw(
                    pass,
                    quad_indices,
                    cmd.topology,
                    range.clone(),
                    cmd.draw.instances.clone(),
                );
            }
            DrawRange::Indexed {
                indices,
                base_vertex,
            } => {
                let Some((ibuf, fmt)) = &resolved.index_buffer else {
                    return;
                };
                if indices.is_empty() {
                    return;
                }
                pass.set_index_buffer(ibuf.slice(..), *fmt);
                pass.draw_indexed(indices.clone(), *base_vertex, cmd.draw.instances.clone());
            }
            _ => {}
        }
    }

    /// Bind an indirect draw's mesh and issue its GPU-read commands.
    fn issue_indirect_draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        indirect: &super::IndirectSource,
    ) {
        if indirect.max_count == 0 {
            return;
        }
        if let Some(mesh) = &indirect.mesh {
            for (binding, buf, len) in &mesh.vertex_buffers {
                pass.set_vertex_buffer(*binding, buf.slice(0..*len));
            }
        }
        // `max_count` commands, those the mod's culling shader zeroed (`instance_count = 0`)
        // drawing nothing; or, with a count buffer (checked against
        // `RenderCapabilities::multi_draw_indirect_count`), as many as the GPU wrote.
        if let Some((ibuf, fmt)) = indirect.index_buffer() {
            pass.set_index_buffer(ibuf.slice(..), *fmt);
        }
        match (indirect.index_buffer(), &indirect.count) {
            (Some(_), None) => pass.multi_draw_indexed_indirect(
                &indirect.buffer,
                indirect.offset,
                indirect.max_count,
            ),
            (None, None) => {
                pass.multi_draw_indirect(&indirect.buffer, indirect.offset, indirect.max_count)
            }
            (Some(_), Some((count, at))) => pass.multi_draw_indexed_indirect_count(
                &indirect.buffer,
                indirect.offset,
                count,
                *at,
                indirect.max_count,
            ),
            (None, Some((count, at))) => pass.multi_draw_indirect_count(
                &indirect.buffer,
                indirect.offset,
                count,
                *at,
                indirect.max_count,
            ),
        }
    }

    pub(crate) fn draw_prepared_cmds<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        indices: &wgpu::Buffer,
        pack: bool,
        cmds: impl Iterator<Item = &'a PreparedDraw>,
    ) {
        let pack_target = if pack {
            let Some((format, rgb)) = self.pack_target else {
                return;
            };
            Some(VariantTarget::Pack(format, rgb))
        } else {
            None
        };
        for cmd in cmds {
            let compiled = match &pack_target {
                Some(target) => self
                    .variants
                    .get(&(cmd.slot, cmd.sampler_layout.clone(), target.clone()))
                    .and_then(|entry| entry.as_ref().ok()),
                None => compiled_in(
                    &self.pipelines,
                    &self.variants,
                    cmd.slot,
                    &cmd.sampler_layout,
                ),
            };
            let Some(compiled) = compiled else { continue };
            if compiled.source.recipe.state.depth_stencil.is_none() {
                continue;
            }
            let pipeline = if cmd.modifier_stack == ModifierStacks::EMPTY {
                &compiled.pipeline
            } else {
                match compiled.variants.get(cmd.modifier_stack as usize) {
                    Some(Some(CachedVariant::Base)) => &compiled.pipeline,
                    Some(Some(CachedVariant::Compiled(p))) => p,
                    _ => continue,
                }
            };
            let Some(group) = self.globals_of(pack, cmd.slot, compiled) else {
                continue;
            };
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            if compiled.set1_layout.is_some() {
                let Some((ref bg, ref offsets)) = cmd.set1_bind_group else {
                    continue;
                };
                pass.set_bind_group(1, bg, offsets);
            }
            self.issue_prepared_draw(
                pass,
                indices,
                self.transient_vbuf.as_ref(),
                self.transient_ibuf.as_ref(),
                cmd,
            );
        }
    }

    /// The set-0 group slot's `compiled` pipeline draws with: the world's, or on a shader
    /// pack's target (`pack`) the pack's while a pack is selected.
    pub(crate) fn globals_of<'a>(
        &'a self,
        pack: bool,
        slot: usize,
        compiled: &'a Compiled,
    ) -> Option<&'a wgpu::BindGroup> {
        if pack {
            Some(&self.pack_source_of(slot)?.group)
        } else {
            Some(&compiled.source.group)
        }
    }
}
