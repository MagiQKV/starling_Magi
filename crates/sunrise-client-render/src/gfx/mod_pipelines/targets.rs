//! Offscreen mod-pipeline passes: the payload one pass draws, its target state, its staging buffers and its recording.

use super::super::mod_render_targets::{ResolvedOffscreenTarget, TargetMips};
use super::super::world_primitives::Upload;
use super::bindings::CompiledSet1Entry;
use super::{
    Compiled, ModPipelines, PipelineDraw, PipelineDrawSource, PreparedDraw, ResolvedDrawBindings,
    ResolvedSet1Entry, VariantKey, VariantTarget, align_up_usize,
};
use mod_api::{BindingKind, DrawRange, PrimitiveTopology};
use std::collections::HashSet;
use wgpu::util::DeviceExt;

/// Per-pass draw payload for [`ModPipelines::execute_offscreen_pass`].
pub struct OffscreenPassData<'a> {
    pub pass: &'a mod_api::OffscreenPass,
    pub target: &'a ResolvedOffscreenTarget,
    pub draws: &'a [PipelineDraw],
    pub transient_vertices: &'a [u8],
    pub transient_indices: &'a [u8],
    pub inline_uniforms: &'a [u8],
    pub texel_data: &'a [u8],
}

/// Target attachment and Z-direction state for [`ModPipelines::build_render_pipeline`].
#[derive(Clone, Copy)]
pub(super) struct TargetState<'a> {
    pub(super) color_formats: &'a [wgpu::TextureFormat],
    pub(super) depth_format: Option<wgpu::TextureFormat>,
    pub(super) force_depth_attachment: bool,
    pub(super) standard_z: bool,
    pub(super) write_mask: wgpu::ColorWrites,
}

/// The persistent buffer and write cursor one staging range comes from.
struct OffscreenSlot<'a> {
    buffer: &'a mut Option<wgpu::Buffer>,
    cursor: &'a mut u64,
}

/// Append `bytes` to the persistent offscreen buffer `slot` at the next `align`ed offset after
/// `cursor`, growing the buffer (a power of two, capped at the device's legal buffer size) when
/// it does not fit, and return that offset. Passes recorded earlier this frame keep the buffer
/// they were written to alive. `None` when `bytes` is empty or the frame's passes exceed the
/// device's largest legal buffer.
fn stage_offscreen_bytes(
    slot: &mut OffscreenSlot<'_>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    usage: wgpu::BufferUsages,
    align: u64,
    bytes: &[u8],
) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let limit = super::super::upload::legal_buffer_limit(device);
    let base = slot.cursor.next_multiple_of(align.max(4));
    let end = base + (bytes.len() as u64).next_multiple_of(4);
    if end > limit {
        return None;
    }
    if slot
        .buffer
        .as_ref()
        .is_none_or(|buffer| buffer.size() < end)
    {
        *slot.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: end.next_power_of_two().clamp(4096, limit.max(4096)),
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    let buffer = slot.buffer.as_ref()?;
    if bytes.len().is_multiple_of(4) {
        queue.write_buffer(buffer, base, bytes);
    } else {
        let mut padded = bytes.to_vec();
        padded.resize(bytes.len().next_multiple_of(4), 0);
        queue.write_buffer(buffer, base, &padded);
    }
    *slot.cursor = end;
    Some(base)
}

/// Key of one render target mip level within a pass scope: `(scope, texture, mip level)`.
pub(super) type TargetLevel = (u32, u64, u32);

/// Whether a conflicting use was found on a level of `mips` in pass `scope`.
pub(super) fn mips_conflict(
    conflicts: &HashSet<TargetLevel>,
    scope: u32,
    mips: &TargetMips,
) -> bool {
    mips.levels()
        .any(|level| conflicts.contains(&(scope, mips.texture, level)))
}
impl ModPipelines {
    /// Record an offscreen render pass targeting `data.target` into `encoder`.
    ///
    /// Overrides `Globals.ScreenSize`, optional `Projection.ProjMat`, and optional
    /// `DynamicTransforms.ModelViewMat` in command-buffer order via `copy_buffer_to_buffer`
    /// and restores the main pass's vanilla uniform blocks immediately after the pass ends.
    pub fn execute_offscreen_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        indices: &wgpu::Buffer,
        data: &OffscreenPassData<'_>,
    ) {
        let (ready, max_fan_verts) = self.prepare_offscreen_variants(device, data);
        if max_fan_verts >= 3 {
            let upload: Upload<'_> = &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes);
            self.fan_indices
                .ensure_with_upload(device, upload, max_fan_verts);
        }
        let staging = self.stage_offscreen_pass(device, queue, data, &ready);
        let draws = self.build_offscreen_draws(device, ready, &staging);
        self.encode_offscreen_pass(device, encoder, indices, data, &draws, &staging);
    }

    /// The draws whose pipeline variant for `data.target` exists, with the largest triangle-fan
    /// vertex count among them; a slot that cannot build is warned about and skipped.
    fn prepare_offscreen_variants<'d>(
        &mut self,
        device: &wgpu::Device,
        data: &'d OffscreenPassData<'_>,
    ) -> (Vec<(&'d PipelineDraw, VariantKey)>, u32) {
        let target =
            VariantTarget::Offscreen(data.target.color_formats.clone(), data.target.depth_format);
        let mut ready = Vec::with_capacity(data.draws.len());
        let mut max_fan_verts = 0u32;
        for cmd in data.draws {
            let slot = cmd.slot as usize;
            let key = (slot, cmd.sampler_layout().clone(), target.clone());
            if let Err(error) = self.ensure_variant(device, &key) {
                self.warn_prepare_error(slot, error);
                continue;
            }
            let compiled = self.variants[&key]
                .as_ref()
                .expect("prepared offscreen variant");
            if compiled.source.recipe.state.topology == PrimitiveTopology::TriangleFan
                && let DrawRange::Vertices(ref range) = cmd.draw.range
            {
                max_fan_verts = max_fan_verts.max(range.end.saturating_sub(range.start));
            }
            ready.push((cmd, key));
        }
        (ready, max_fan_verts)
    }

    /// Stage the pass's transient vertices, indices, inline uniforms and texel data into the
    /// frame's persistent offscreen buffers. Each pass takes its own range so several passes in
    /// one `CommandEncoder` (a multi-pass frame graph) never clobber each other's data.
    fn stage_offscreen_pass(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        data: &OffscreenPassData<'_>,
        ready: &[(&PipelineDraw, VariantKey)],
    ) -> OffscreenStaging {
        let ubo_align = (device.limits().min_uniform_buffer_offset_alignment as usize).max(16);
        let storage_align = (device.limits().min_storage_buffer_offset_alignment as usize).max(4);
        let mut stager = Set1Stager::new(data, ubo_align, storage_align);
        let meta: Vec<Option<OffscreenSpans>> = ready
            .iter()
            .map(|(cmd, key)| {
                let compiled = self.variants[key]
                    .as_ref()
                    .expect("prepared offscreen variant");
                match (&compiled.set1_layout, &cmd.bindings) {
                    (Some(_), Some(bindings))
                        if bindings.entries.len() == compiled.set1_entries.len() =>
                    {
                        stager.stage(bindings, compiled)
                    }
                    _ => None,
                }
            })
            .collect();
        let (inline_staging, texel_staging) = (stager.inline, stager.texel);

        let [vertex_slot, index_slot, ..] = &mut self.offscreen_buffers;
        let [vertex_cursor, index_cursor, ..] = &mut self.offscreen_cursors;
        let vertex_base = stage_offscreen_bytes(
            &mut OffscreenSlot {
                buffer: vertex_slot,
                cursor: vertex_cursor,
            },
            device,
            queue,
            "Mod offscreen transient vertices",
            wgpu::BufferUsages::VERTEX,
            16,
            data.transient_vertices,
        );
        let index_base = stage_offscreen_bytes(
            &mut OffscreenSlot {
                buffer: index_slot,
                cursor: index_cursor,
            },
            device,
            queue,
            "Mod offscreen transient indices",
            wgpu::BufferUsages::INDEX,
            16,
            data.transient_indices,
        );
        let inline_base = stage_offscreen_bytes(
            &mut OffscreenSlot {
                buffer: &mut self.offscreen_buffers[2],
                cursor: &mut self.offscreen_cursors[2],
            },
            device,
            queue,
            "Mod offscreen inline uniforms",
            wgpu::BufferUsages::UNIFORM,
            ubo_align as u64,
            &inline_staging,
        );
        let texel_base = stage_offscreen_bytes(
            &mut OffscreenSlot {
                buffer: &mut self.offscreen_buffers[3],
                cursor: &mut self.offscreen_cursors[3],
            },
            device,
            queue,
            "Mod offscreen texel buffers",
            wgpu::BufferUsages::STORAGE,
            storage_align as u64,
            &texel_staging,
        );
        OffscreenStaging {
            vertex_base: vertex_base.unwrap_or(0),
            index_base: index_base.unwrap_or(0),
            inline_base: inline_base.unwrap_or(0) as u32,
            texel_base: texel_base.unwrap_or(0),
            transient_vbuf: vertex_base.and(self.offscreen_buffers[0].clone()),
            transient_ibuf: index_base.and(self.offscreen_buffers[1].clone()),
            inline_buf: inline_base.and(self.offscreen_buffers[2].clone()),
            texel_buf: texel_base.and(self.offscreen_buffers[3].clone()),
            meta,
        }
    }

    /// The draws of `ready` with their set-1 bind group built against the staged ranges, and
    /// their transient ranges moved to where the staging put them.
    fn build_offscreen_draws<'a>(
        &'a self,
        device: &wgpu::Device,
        ready: Vec<(&PipelineDraw, VariantKey)>,
        staging: &'a OffscreenStaging,
    ) -> Vec<(&'a Compiled, PreparedDraw)> {
        let mut prepared_draws = Vec::with_capacity(ready.len());
        for (submitted_index, ((cmd, key), meta)) in
            ready.into_iter().zip(staging.meta.iter()).enumerate()
        {
            let compiled = self.variants[&key]
                .as_ref()
                .expect("prepared offscreen variant");
            let set1_bind_group = match &compiled.set1_layout {
                Some(layout) => {
                    let (Some(bindings), Some(spans)) = (&cmd.bindings, meta) else {
                        continue;
                    };
                    let Some(group) =
                        offscreen_set1_group(device, layout, compiled, bindings, spans, staging)
                    else {
                        continue;
                    };
                    Some(group)
                }
                None => None,
            };
            prepared_draws.push((
                compiled,
                PreparedDraw {
                    submitted_index,
                    slot: cmd.slot as usize,
                    stage: cmd.stage as usize,
                    modifier_stack: cmd.modifier_stack,
                    topology: compiled.source.recipe.state.topology,
                    draw: cmd.draw.clone(),
                    source: match &cmd.source {
                        PipelineDrawSource::Transient {
                            vertex_ranges,
                            index_range,
                        } => PipelineDrawSource::Transient {
                            vertex_ranges: vertex_ranges
                                .iter()
                                .map(|(binding, range)| {
                                    (*binding, shifted_range(range, staging.vertex_base))
                                })
                                .collect(),
                            index_range: index_range.as_ref().map(|(format, range)| {
                                (*format, shifted_range(range, staging.index_base))
                            }),
                        },
                        retained => retained.clone(),
                    },
                    sampler_layout: key.1,
                    set1_bind_group,
                },
            ));
        }
        prepared_draws
    }

    /// Begin the pass with `data`'s attachments, draw `draws`, then restore the vanilla blocks.
    fn encode_offscreen_pass(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        indices: &wgpu::Buffer,
        data: &OffscreenPassData<'_>,
        draws: &[(&Compiled, PreparedDraw)],
        staging: &OffscreenStaging,
    ) {
        let restore_buf = self.patch_offscreen_vanilla(device, encoder, data);
        let color_attachments = offscreen_color_attachments(data);
        let depth_stencil_attachment = offscreen_depth_attachment(data);
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Mod offscreen pass"),
                color_attachments: &color_attachments,
                depth_stencil_attachment,
                ..Default::default()
            });
            for (compiled, cmd) in draws {
                rpass.set_pipeline(&compiled.pipeline);
                rpass.set_bind_group(0, &compiled.source.group, &[]);
                if compiled.set1_layout.is_some() {
                    let Some((ref bg, ref offsets)) = cmd.set1_bind_group else {
                        continue;
                    };
                    rpass.set_bind_group(1, bg, offsets);
                }
                self.issue_prepared_draw(
                    &mut rpass,
                    indices,
                    staging.transient_vbuf.as_ref(),
                    staging.transient_ibuf.as_ref(),
                    cmd,
                );
            }
        }
        encoder.copy_buffer_to_buffer(&restore_buf, 0, &self.vanilla, 0, 1024);
    }

    /// Patch `Globals.ScreenSize`, optional `Projection.ProjMat` and optional
    /// `DynamicTransforms.ModelViewMat` for this pass in command-buffer order, and return the
    /// buffer that restores the main pass's blocks afterwards.
    fn patch_offscreen_vanilla(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        data: &OffscreenPassData<'_>,
    ) -> wgpu::Buffer {
        let mut patched = self.last_vanilla_blocks;
        let screen_size = [data.target.size[0] as f32, data.target.size[1] as f32];
        patched[32..40].copy_from_slice(bytemuck::cast_slice(&screen_size));
        if let Some(proj) = data.pass.projection {
            patched[256..320].copy_from_slice(bytemuck::cast_slice(&proj));
        }
        if let Some(view) = data.pass.view {
            patched[512..576].copy_from_slice(bytemuck::cast_slice(&view));
        }
        let patched_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mod offscreen vanilla override"),
            contents: &patched,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        let restore_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mod offscreen vanilla restore"),
            contents: &self.last_vanilla_blocks,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        encoder.copy_buffer_to_buffer(&patched_buf, 0, &self.vanilla, 0, 1024);
        restore_buf
    }
}

/// Shift a submitted byte range by the pass's staged base. Bases are `u64`: a device can offer
/// buffers above 4 GiB, and a pass later in the frame can therefore stage past `u32::MAX`.
fn shifted_range(range: &std::ops::Range<u64>, base: u64) -> std::ops::Range<u64> {
    range.start + base..range.end + base
}

/// Where one offscreen pass's data landed in the frame's persistent buffers.
struct OffscreenStaging {
    vertex_base: u64,
    index_base: u64,
    inline_base: u32,
    texel_base: u64,
    transient_vbuf: Option<wgpu::Buffer>,
    transient_ibuf: Option<wgpu::Buffer>,
    inline_buf: Option<wgpu::Buffer>,
    texel_buf: Option<wgpu::Buffer>,
    meta: Vec<Option<OffscreenSpans>>,
}

/// The staged spans of one draw's inline uniforms and texel data.
struct OffscreenSpans {
    inline: Vec<(u32, u64)>,
    texel: Vec<(u64, u64)>,
}

/// Stages per-draw set-1 inline uniforms and texel buffers into dedicated offscreen buffers so
/// main-pass buffers are never overwritten before submission.
struct Set1Stager<'a> {
    data: &'a OffscreenPassData<'a>,
    ubo_align: usize,
    storage_align: usize,
    inline: Vec<u8>,
    texel: Vec<u8>,
}

impl<'a> Set1Stager<'a> {
    fn new(data: &'a OffscreenPassData<'a>, ubo_align: usize, storage_align: usize) -> Self {
        Self {
            data,
            ubo_align,
            storage_align,
            inline: Vec::new(),
            texel: Vec::new(),
        }
    }

    /// The spans `cmd` needs when every entry it resolves matches the pipeline's set-1 layout.
    fn stage(
        &mut self,
        bindings: &ResolvedDrawBindings,
        compiled: &Compiled,
    ) -> Option<OffscreenSpans> {
        let mut inline_spans = Vec::new();
        let mut texel_spans = Vec::new();
        for (entry, spec) in bindings.entries.iter().zip(&compiled.set1_entries) {
            match (entry, spec.kind) {
                (
                    ResolvedSet1Entry::InlineUniform { byte_range },
                    BindingKind::UniformBuffer { min_size },
                ) => {
                    let slice = self.data.inline_uniforms.get(byte_range.clone())?;
                    let start = align_up_usize(self.inline.len(), self.ubo_align);
                    self.inline.resize(start, 0);
                    let padded_len = align_up_usize(slice.len().max(min_size as usize), 16);
                    self.inline.extend_from_slice(slice);
                    self.inline.resize(start + padded_len, 0);
                    inline_spans.push((start as u32, padded_len as u64));
                }
                (
                    ResolvedSet1Entry::TexelBuffer { byte_range },
                    BindingKind::TexelBuffer { .. },
                ) => {
                    let slice = self.data.texel_data.get(byte_range.clone())?;
                    if slice.is_empty() || !slice.len().is_multiple_of(4) {
                        return None;
                    }
                    let start = align_up_usize(self.texel.len(), self.storage_align);
                    self.texel.resize(start, 0);
                    self.texel.extend_from_slice(slice);
                    texel_spans.push((start as u64, slice.len() as u64));
                }
                _ => {}
            }
        }
        if let Some((_, pc_size)) = compiled.push_constant_slot {
            let pc_range = bindings.push_constants.as_ref()?;
            let slice = self.data.inline_uniforms.get(pc_range.clone())?;
            let start = align_up_usize(self.inline.len(), self.ubo_align);
            self.inline.resize(start, 0);
            let padded_len = align_up_usize(slice.len().max(pc_size as usize), 16);
            self.inline.extend_from_slice(slice);
            self.inline.resize(start + padded_len, 0);
            inline_spans.push((start as u32, padded_len as u64));
        }
        Some(OffscreenSpans {
            inline: inline_spans,
            texel: texel_spans,
        })
    }
}

/// The set-1 bind group of one offscreen draw and the dynamic offsets of its inline uniforms and
/// push constant; `None` when wgpu refuses the bindings.
fn offscreen_set1_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    compiled: &Compiled,
    bindings: &ResolvedDrawBindings,
    spans: &OffscreenSpans,
    staging: &OffscreenStaging,
) -> Option<(wgpu::BindGroup, Vec<u32>)> {
    let push_constant = compiled.push_constant_slot.map(|(binding, _)| binding);
    let (entries, offsets) = offscreen_set1_entries(
        staging,
        &compiled.set1_entries,
        bindings,
        spans,
        push_constant,
    )?;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Mod offscreen set-1"),
        layout,
        entries: &entries,
    });
    if let Some(error) = pollster::block_on(validation.pop()) {
        log::warn!("Sunrise: a mod offscreen draw's set-1 bindings were refused: {error}");
        return None;
    }
    Some((bg, offsets))
}

/// The bind-group entries and dynamic offsets of one draw's set-1 resources, in declaration
/// order, or `None` when a resolved entry does not match its compiled spec.
fn offscreen_set1_entries<'a>(
    staging: &'a OffscreenStaging,
    specs: &'a [CompiledSet1Entry],
    bindings: &'a ResolvedDrawBindings,
    spans: &OffscreenSpans,
    push_constant: Option<u32>,
) -> Option<(Vec<wgpu::BindGroupEntry<'a>>, Vec<u32>)> {
    let mut entries = Vec::new();
    let mut offsets = Vec::new();
    let mut inline_i = 0usize;
    let mut texel_i = 0usize;
    for (entry, spec) in bindings.entries.iter().zip(specs) {
        match (entry, spec.kind) {
            (
                ResolvedSet1Entry::UniformBuffer {
                    buffer, byte_len, ..
                },
                BindingKind::UniformBuffer { .. },
            ) => {
                offsets.push(0);
                entries.push(buffer_entry(spec.binding, buffer, 0, *byte_len));
            }
            (ResolvedSet1Entry::InlineUniform { .. }, BindingKind::UniformBuffer { .. }) => {
                let (offset, size) = spans.inline[inline_i];
                inline_i += 1;
                offsets.push(staging.inline_base + offset);
                entries.push(buffer_entry(
                    spec.binding,
                    staging.inline_buf.as_ref()?,
                    0,
                    size,
                ));
            }
            (ResolvedSet1Entry::Texture { view, .. }, BindingKind::CombinedImageSampler { .. }) => {
                entries.push(wgpu::BindGroupEntry {
                    binding: spec.binding,
                    resource: wgpu::BindingResource::TextureView(view),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: spec.binding + 1,
                    resource: wgpu::BindingResource::Sampler(spec.sampler.as_ref()?),
                });
            }
            (ResolvedSet1Entry::TexelBuffer { .. }, BindingKind::TexelBuffer { .. }) => {
                let (offset, size) = spans.texel[texel_i];
                texel_i += 1;
                entries.push(buffer_entry(
                    spec.binding,
                    staging.texel_buf.as_ref()?,
                    staging.texel_base + offset,
                    size,
                ));
            }
            (
                ResolvedSet1Entry::StorageImage { view, format, .. },
                BindingKind::StorageImage { .. },
            ) => {
                if spec.storage_format != Some(*format) {
                    return None;
                }
                entries.push(wgpu::BindGroupEntry {
                    binding: spec.binding,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            _ => return None,
        }
    }
    if let Some(binding) = push_constant {
        let (offset, size) = spans.inline[inline_i];
        offsets.push(staging.inline_base + offset);
        entries.push(buffer_entry(binding, staging.inline_buf.as_ref()?, 0, size));
    }
    Some((entries, offsets))
}

/// A buffer bind-group entry binding `size` bytes of `buffer` from `offset`.
fn buffer_entry(
    binding: u32,
    buffer: &wgpu::Buffer,
    offset: u64,
    size: u64,
) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer,
            offset,
            size: wgpu::BufferSize::new(size),
        }),
    }
}

/// `data`'s colour attachments, cleared where the pass asks for it.
fn offscreen_color_attachments<'a>(
    data: &'a OffscreenPassData<'_>,
) -> Vec<Option<wgpu::RenderPassColorAttachment<'a>>> {
    data.target
        .color_views
        .iter()
        .enumerate()
        .map(|(idx, view)| {
            let load = match data.pass.clear_color.get(idx).copied().flatten() {
                Some([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color {
                    r: f64::from(r),
                    g: f64::from(g),
                    b: f64::from(b),
                    a: f64::from(a),
                }),
                None => wgpu::LoadOp::Load,
            };
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        })
        .collect()
}

/// `data`'s depth (and stencil, when the target has one) attachment, cleared where the pass asks.
fn offscreen_depth_attachment<'a>(
    data: &'a OffscreenPassData<'_>,
) -> Option<wgpu::RenderPassDepthStencilAttachment<'a>> {
    data.target.depth_view.as_ref().map(|view| {
        let depth_load = match data.pass.clear_depth {
            Some(d) => wgpu::LoadOp::Clear(d),
            None => wgpu::LoadOp::Load,
        };
        let stencil_ops = data.target.has_stencil.then_some(wgpu::Operations {
            load: match data.pass.clear_stencil {
                Some(s) => wgpu::LoadOp::Clear(s),
                None => wgpu::LoadOp::Load,
            },
            store: wgpu::StoreOp::Store,
        });
        wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(wgpu::Operations {
                load: depth_load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::shifted_range;

    #[test]
    fn shifted_range_keeps_bases_above_four_gibibytes() {
        let base = u64::from(u32::MAX) + 8;
        let range = 16..32;
        let shifted = shifted_range(&range, base);
        assert_eq!(shifted, base + 16..base + 32);
        assert!(shifted.start > u64::from(u32::MAX));
    }
}
