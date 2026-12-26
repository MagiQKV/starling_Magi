//! Order-independent transparency for mod pipelines: their three sub-passes
//! (`DepthBounds`/`Transmittance`/`Accumulate`), the modifier and target variants built for
//! them, the bind groups they share, and the draws a frame records with them.

use super::super::expression_blocks::{VANILLA_OFFSETS, VANILLA_SIZES, block_entry};
use super::{
    CachedVariant, Compiled, ModPipelines, ModifierStacks, OwnedVertexBufferLayout, PreparedDraw,
    Run, compiled_in, wgpu_buffer_layouts, wgpu_compare, wgpu_depth_bias, wgpu_topology,
};
use mod_api::{Identifier, PipelineState, PolygonMode};
use sunrise_mod_pipeline::{ENTRY, OIT_STAGE_SAMPLERS, SPRITE_RECT_BINDING};
use wgpu::util::DeviceExt;

/// One compiled OIT sub-pass (`DepthBounds`, `Transmittance`, or `Accumulate`) of a mod pipeline.
pub(super) struct CompiledOitStage {
    pipeline: wgpu::RenderPipeline,
    pipeline_layout: wgpu::PipelineLayout,
    group_layout: wgpu::BindGroupLayout,
    vertex_shader: wgpu::ShaderModule,
    fragment_shader: wgpu::ShaderModule,
    vanilla_mask: u8,
    reads_sampler0: bool,
    reads_sprite_rect: bool,
    /// `(binding, cloud_samples_index)` for `DepthBoundsSampler` (0), `Coeff0` (1), `Coeff1` (2).
    oit_samplers: Vec<(u32, usize)>,
    /// Cached bind group for `CompiledOit::group_generation`.
    group: Option<wgpu::BindGroup>,
    /// Lazy modifier variants indexed by variant id (`ModPipelines::variant_ids`).
    variants: Vec<Option<CachedVariant>>,
}

pub(super) struct CompiledOit {
    group_generation: Option<u64>,
    stages: [CompiledOitStage; 3],
    /// Sprite atlas texture view and rect buffer kept alive for OIT bind groups.
    sprite: Option<(wgpu::TextureView, wgpu::Buffer)>,
}

impl ModPipelines {
    fn build_oit_render_pipeline(
        device: &wgpu::Device,
        label: &str,
        pipeline_layout: &wgpu::PipelineLayout,
        vertex_shader: &wgpu::ShaderModule,
        fragment_shader: &wgpu::ShaderModule,
        vertex_layouts: &[OwnedVertexBufferLayout],
        state: PipelineState,
        stage: super::super::oit::Stage,
    ) -> Result<wgpu::RenderPipeline, String> {
        if state.polygon == PolygonMode::Line
            && !device
                .features()
                .contains(wgpu::Features::POLYGON_MODE_LINE)
        {
            return Err("PolygonMode::Line requires the POLYGON_MODE_LINE device feature".into());
        }
        let targets = super::super::oit::stage_targets(stage);
        let (depth_compare, bias) = match state.depth_stencil {
            Some(ds) => (wgpu_compare(ds.compare), wgpu_depth_bias(ds, false)),
            None => (wgpu::CompareFunction::GreaterEqual, Default::default()),
        };
        let buffers = wgpu_buffer_layouts(vertex_layouts);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(pipeline_layout),
            vertex: wgpu::VertexState {
                module: vertex_shader,
                entry_point: Some(ENTRY),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu_topology(state.topology),
                cull_mode: state.cull.then_some(wgpu::Face::Back),
                polygon_mode: match state.polygon {
                    PolygonMode::Line => wgpu::PolygonMode::Line,
                    _ => wgpu::PolygonMode::Fill,
                },
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                // OIT passes attach depth read-only (`depth_ops: None`).
                depth_write_enabled: Some(false),
                depth_compare: Some(depth_compare),
                stencil: Default::default(),
                bias,
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: fragment_shader,
                entry_point: Some(ENTRY),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        match internal.or(validation) {
            None => Ok(pipeline),
            Some(error) => Err(error.to_string()),
        }
    }

    /// Build the three OIT sub-passes of `id`'s pipeline, one per [`super::super::oit::Stage`].
    pub(super) fn build_oit_stages(
        device: &wgpu::Device,
        id: &Identifier,
        vertex_layouts: &[OwnedVertexBufferLayout],
        state: PipelineState,
        variants: &[sunrise_glsl::Translated; 3],
        sprite_binding: Option<&(wgpu::TextureView, [f32; 4])>,
        set1_layout: Option<&wgpu::BindGroupLayout>,
    ) -> Result<CompiledOit, String> {
        let sprite = oit_sprite_rect(device, sprite_binding);
        let mut built_stages = Vec::with_capacity(3);
        for (stage_idx, (stage, program)) in super::super::oit::Stage::ALL
            .into_iter()
            .zip(variants)
            .enumerate()
        {
            let input = OitStageInput {
                stage_idx,
                stage,
                program,
                id,
                vertex_layouts,
                state,
                sprite: sprite.as_ref(),
                set1_layout,
            };
            built_stages.push(
                build_oit_stage(device, &input)
                    .map_err(|e| format!("OIT stage {}: {}", e.stage_idx, e.reason))?,
            );
        }
        Ok(CompiledOit {
            group_generation: None,
            stages: built_stages.try_into().ok().expect("three OIT stages"),
            sprite,
        })
    }

    /// Ensure OIT bind groups (`DepthBoundsSampler`, `Coeff0`, `Coeff1`) match the current OIT
    /// targets generation. Rebuilt only when `samples.generation` changes (e.g. resize/reload).
    pub(crate) fn prepare_oit_groups(
        &mut self,
        device: &wgpu::Device,
        samples: Option<super::super::oit::CloudSamples<'_>>,
    ) {
        let Some(samples) = samples else {
            return;
        };
        for compiled in self.pipelines.iter_mut().flatten().chain(
            self.variants
                .values_mut()
                .filter_map(|entry| entry.as_mut().ok()),
        ) {
            let Some(oit) = compiled.oit.as_mut() else {
                continue;
            };
            if oit.group_generation == Some(samples.generation) {
                continue;
            }
            for stage in &mut oit.stages {
                let mut entries = Vec::new();
                for b in 0..4u32 {
                    if (stage.vanilla_mask & (1 << b)) != 0 {
                        entries.push(wgpu::BindGroupEntry {
                            binding: b,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &self.vanilla,
                                offset: VANILLA_OFFSETS[b as usize],
                                size: wgpu::BufferSize::new(VANILLA_SIZES[b as usize]),
                            }),
                        });
                    }
                }
                if stage.reads_sampler0
                    && let Some((view, _)) = &oit.sprite
                {
                    entries.push(wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(view),
                    });
                    entries.push(wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    });
                }
                if stage.reads_sprite_rect
                    && let Some((_, buf)) = &oit.sprite
                {
                    entries.push(wgpu::BindGroupEntry {
                        binding: SPRITE_RECT_BINDING,
                        resource: buf.as_entire_binding(),
                    });
                }
                entries.extend(super::super::oit::sample_entries(
                    &stage.oit_samplers,
                    &samples.views,
                    &self.non_filtering_sampler,
                ));
                stage.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Mod pipeline OIT"),
                    layout: &stage.group_layout,
                    entries: &entries,
                }));
            }
            oit.group_generation = Some(samples.generation);
        }
    }

    /// Lazily compile a modified OIT variant for `(slot, oit_stage, variant id)` if not cached yet.
    /// `blend` and `depth_write` overrides are ignored because OIT owns target blending and
    /// read-only depth.
    pub(super) fn ensure_oit_modifier_variant(
        device: &wgpu::Device,
        compiled: &mut Compiled,
        stage_idx: usize,
        variant: u32,
        slots: &[u32],
        defs: &[mod_api::PipelineModifier],
    ) {
        let idx = variant as usize;
        if idx == 0 {
            return;
        }
        let Some(oit) = compiled.oit.as_mut() else {
            return;
        };
        let oit_stage = &mut oit.stages[stage_idx];
        if oit_stage.variants.len() <= idx {
            oit_stage.variants.resize_with(idx + 1, || None);
        }
        if oit_stage.variants[idx].is_some() {
            return;
        }
        let modified = ModifierStacks::apply_slots(slots, compiled.source.recipe.state, defs);
        let depth_key = |ds: Option<mod_api::DepthState>| {
            ds.map(|d| {
                (
                    d.compare,
                    d.depth_bias_constant,
                    d.depth_bias_slope_scale.to_bits(),
                )
            })
        };
        if depth_key(modified.depth_stencil)
            == depth_key(compiled.source.recipe.state.depth_stencil)
            && modified.cull == compiled.source.recipe.state.cull
            && modified.polygon == compiled.source.recipe.state.polygon
            && modified.topology == compiled.source.recipe.state.topology
        {
            oit_stage.variants[idx] = Some(CachedVariant::Base);
            return;
        }
        let label = format!(
            "{}/oit/{stage_idx}",
            ModifierStacks::label_slots(slots, &compiled.source.recipe.id.to_string(), defs)
        );
        match Self::build_oit_render_pipeline(
            device,
            &label,
            &oit_stage.pipeline_layout,
            &oit_stage.vertex_shader,
            &oit_stage.fragment_shader,
            &compiled.source.vertex_layouts,
            modified,
            super::super::oit::Stage::ALL[stage_idx],
        ) {
            Ok(pipeline) => oit_stage.variants[idx] = Some(CachedVariant::Compiled(pipeline)),
            Err(error) => {
                log::warn!("Sunrise: OIT pipeline modifier variant {label} refused: {error}");
                oit_stage.variants[idx] = Some(CachedVariant::Refused);
            }
        }
    }

    /// Draw all OIT mod-pipeline runs and unified draws for `stage` into the active OIT pass.
    pub(crate) fn draw_oit(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        stage: super::super::oit::Stage,
        indices: &wgpu::Buffer,
    ) {
        let stage_idx = stage as usize;
        self.draw_oit_runs(
            pass,
            stage_idx,
            indices,
            self.oit_runs.iter().filter(|run| run.stage == stage_idx),
        );
        self.draw_oit_cmds(
            pass,
            stage_idx,
            indices,
            self.oit_draws.iter().filter(|cmd| cmd.stage == stage_idx),
        );
    }

    /// Draw prepared OIT mod-pipeline runs for `stage` and the given run-index ranges.
    pub(crate) fn draw_prepared_oit(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        stage: super::super::oit::Stage,
        indices: &wgpu::Buffer,
        ranges: impl IntoIterator<Item = std::ops::Range<u32>>,
    ) {
        let stage_idx = stage as usize;
        self.draw_oit_runs(
            pass,
            stage_idx,
            indices,
            ranges.into_iter().flat_map(|r| {
                let start = self
                    .oit_runs
                    .partition_point(|run| run.submitted_index < r.start as usize);
                let end = self
                    .oit_runs
                    .partition_point(|run| run.submitted_index < r.end as usize);
                self.oit_runs[start..end]
                    .iter()
                    .filter(move |run| run.stage == stage_idx)
            }),
        );
    }

    /// Draw prepared OIT unified pipeline draws for `stage` and the given draw-index ranges.
    pub(crate) fn draw_prepared_oit_draws(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        stage: super::super::oit::Stage,
        indices: &wgpu::Buffer,
        ranges: impl IntoIterator<Item = std::ops::Range<u32>>,
    ) {
        let stage_idx = stage as usize;
        self.draw_oit_cmds(
            pass,
            stage_idx,
            indices,
            ranges.into_iter().flat_map(|r| {
                let start = self
                    .oit_draws
                    .partition_point(|cmd| cmd.submitted_index < r.start as usize);
                let end = self
                    .oit_draws
                    .partition_point(|cmd| cmd.submitted_index < r.end as usize);
                self.oit_draws[start..end]
                    .iter()
                    .filter(move |cmd| cmd.stage == stage_idx)
            }),
        );
    }

    fn draw_oit_cmds<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        stage_idx: usize,
        indices: &wgpu::Buffer,
        cmds: impl Iterator<Item = &'a PreparedDraw>,
    ) {
        for cmd in cmds {
            let Some(compiled) = compiled_in(
                &self.pipelines,
                &self.variants,
                cmd.slot,
                &cmd.sampler_layout,
            ) else {
                continue;
            };
            let Some(oit) = &compiled.oit else {
                continue;
            };
            let oit_stage = &oit.stages[stage_idx];
            let Some(group) = &oit_stage.group else {
                continue;
            };
            let pipeline = if cmd.modifier_stack == ModifierStacks::EMPTY {
                &oit_stage.pipeline
            } else {
                match oit_stage.variants.get(cmd.modifier_stack as usize) {
                    Some(Some(CachedVariant::Base)) => &oit_stage.pipeline,
                    Some(Some(CachedVariant::Compiled(p))) => p,
                    _ => continue,
                }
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
                self.oit_transient_vbuf.as_ref(),
                self.oit_transient_ibuf.as_ref(),
                cmd,
            );
        }
    }

    fn draw_oit_runs<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'_>,
        stage_idx: usize,
        indices: &wgpu::Buffer,
        runs: impl Iterator<Item = &'a Run>,
    ) {
        let mut index_bound = false;
        for run in runs {
            let Some(Some(compiled)) = self.pipelines.get(run.slot) else {
                continue;
            };
            let Some(oit) = &compiled.oit else {
                continue;
            };
            let oit_stage = &oit.stages[stage_idx];
            let Some(group) = &oit_stage.group else {
                continue;
            };
            let pipeline = if run.modifier_stack == ModifierStacks::EMPTY {
                &oit_stage.pipeline
            } else {
                match oit_stage.variants.get(run.modifier_stack as usize) {
                    Some(Some(CachedVariant::Base)) => &oit_stage.pipeline,
                    Some(Some(CachedVariant::Compiled(p))) => p,
                    _ => continue,
                }
            };
            if !index_bound {
                index_bound = true;
                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
            }
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            for (buffer, range) in self.oit_vertices.ranges(0, run.quads.clone()) {
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw_indexed(range.start * 6..range.end * 6, 0, 0..1);
            }
        }
    }
}

/// The sprite atlas view and its rect uniform kept alive for the OIT bind groups.
fn oit_sprite_rect(
    device: &wgpu::Device,
    sprite_binding: Option<&(wgpu::TextureView, [f32; 4])>,
) -> Option<(wgpu::TextureView, wgpu::Buffer)> {
    sprite_binding.map(|(view, rect)| {
        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Mod pipeline OIT sprite rect"),
            contents: bytemuck::cast_slice(rect),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        (view.clone(), buf)
    })
}

/// One sub-pass's inputs: the translated program, the pipeline it belongs to and the shared
/// device state.
struct OitStageInput<'a> {
    stage_idx: usize,
    stage: super::super::oit::Stage,
    program: &'a sunrise_glsl::Translated,
    id: &'a Identifier,
    vertex_layouts: &'a [OwnedVertexBufferLayout],
    state: PipelineState,
    sprite: Option<&'a (wgpu::TextureView, wgpu::Buffer)>,
    set1_layout: Option<&'a wgpu::BindGroupLayout>,
}

/// A stage that could not be built, labelled with its index in the pipeline.
struct OitStageError {
    stage_idx: usize,
    reason: String,
}

/// Build one OIT sub-pass: its shaders, set-0 group layout and pipeline.
fn build_oit_stage(
    device: &wgpu::Device,
    input: &OitStageInput<'_>,
) -> Result<CompiledOitStage, OitStageError> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let vertex_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Mod pipeline OIT (vertex)"),
        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(input.program.vertex.clone())),
    });
    let fragment_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Mod pipeline OIT (fragment)"),
        source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(input.program.fragment.clone())),
    });
    let layout = oit_stage_layout(input.program, input.sprite.is_some());
    let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Mod pipeline OIT"),
        entries: &layout.entries,
    });
    let mut layouts = vec![Some(&group_layout)];
    if let Some(set1) = input.set1_layout {
        layouts.push(Some(set1));
    }
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Mod pipeline OIT"),
        bind_group_layouts: &layouts,
        ..Default::default()
    });
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    if let Some(error) = internal.or(validation) {
        return Err(OitStageError {
            stage_idx: input.stage_idx,
            reason: error.to_string(),
        });
    }
    let label = format!("{}/oit/{}", input.id, input.stage_idx);
    let pipeline = ModPipelines::build_oit_render_pipeline(
        device,
        &label,
        &pipeline_layout,
        &vertex_shader,
        &fragment_shader,
        input.vertex_layouts,
        input.state,
        input.stage,
    )
    .map_err(|e| OitStageError {
        stage_idx: input.stage_idx,
        reason: e,
    })?;
    Ok(CompiledOitStage {
        pipeline,
        pipeline_layout,
        group_layout,
        vertex_shader,
        fragment_shader,
        vanilla_mask: layout.vanilla_mask,
        reads_sampler0: layout.reads_sampler0,
        reads_sprite_rect: layout.reads_sprite_rect,
        oit_samplers: layout.oit_samplers,
        group: None,
        variants: Vec::new(),
    })
}

/// The set-0 bind-group entries one OIT sub-pass declares, and what they read.
struct OitStageLayout {
    entries: Vec<wgpu::BindGroupLayoutEntry>,
    vanilla_mask: u8,
    reads_sampler0: bool,
    reads_sprite_rect: bool,
    oit_samplers: Vec<(u32, usize)>,
}

/// The vanilla blocks, sprite and OIT stage samplers `program` reads, as set-0 layout entries.
fn oit_stage_layout(program: &sunrise_glsl::Translated, has_sprite: bool) -> OitStageLayout {
    let mut entries = Vec::new();
    let mut vanilla_mask = 0u8;
    for b in 0..4u32 {
        let stages = program.stages_reading(b);
        if !stages.is_empty() {
            vanilla_mask |= 1 << b;
            entries.push(block_entry(b, VANILLA_SIZES[b as usize], stages));
        }
    }
    let sampler0_stages = program.stages_reading(4) | program.stages_reading(5);
    let reads_sampler0 = !sampler0_stages.is_empty() && has_sprite;
    if reads_sampler0 {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: sampler0_stages,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: sampler0_stages,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    let sprite_rect_stages = program.stages_reading(SPRITE_RECT_BINDING);
    let reads_sprite_rect = !sprite_rect_stages.is_empty() && has_sprite;
    if reads_sprite_rect {
        entries.push(block_entry(SPRITE_RECT_BINDING, 16, sprite_rect_stages));
    }
    let mut oit_samplers = Vec::new();
    for (other_idx, name) in program.other.iter().enumerate() {
        let Some(sample_idx) = OIT_STAGE_SAMPLERS.iter().position(|s| s == name) else {
            continue;
        };
        let binding = program.other_binding(other_idx);
        let stages = program.stages_reading(binding) | program.stages_reading(binding + 1);
        if stages.is_empty() {
            continue;
        }
        oit_samplers.push((binding, sample_idx));
        entries.extend(super::super::oit::sample_layout(binding, stages));
    }
    OitStageLayout {
        entries,
        vanilla_mask,
        reads_sampler0,
        reads_sprite_rect,
        oit_samplers,
    }
}
