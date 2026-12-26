//! Building mod pipelines: vertex layouts, the render-pipeline state a translated program asks
//! for, the set-0 group of a pipeline, its target variants and the lazy compile of a slot.

use super::bindings::{CompiledSet1Entry, GlobalsBindings};
use super::oit::CompiledOit;

use super::super::expression_blocks::{VANILLA_SIZES, block_entry};
use super::bindings::build_set1_layout;
use super::{
    Built, BuiltTexture, CachedVariant, ModPipelines, Pipelines, SamplerLayout, TargetState,
    TextureSources, gpu_refusal, wgpu_compare, wgpu_depth_bias,
};
use mod_api::{
    BlendFactor, BlendOp, ColorTargetState, ColorWrite, PipelineBlend, PipelineDrawError,
    PipelineState, PolygonMode, PrimitiveTopology, VertexAttributeFormat, VertexFormat,
    VertexStepMode,
};
use std::collections::HashMap;
use std::sync::Arc;
use sunrise_mod_pipeline::{ENTRY, Options as PipelineOptions, SPRITE_RECT_BINDING};

/// Convert a pipeline's sorted `(binding, VertexFormat)` pairs into owned wgpu vertex buffer
/// layouts with deterministic sequential locations `0..N`, refusing binding indices that exceed
/// `device.limits().max_vertex_buffers`.
pub(super) fn build_vertex_layouts(
    bindings: &[(u8, VertexFormat)],
    max_vertex_buffers: u32,
) -> Result<Vec<OwnedVertexBufferLayout>, String> {
    let mut out = Vec::with_capacity(bindings.len());
    let mut next_location = 0u32;
    for (binding, fmt) in bindings {
        if u32::from(*binding) >= max_vertex_buffers {
            return Err(format!(
                "vertex binding {binding} exceeds adapter limit max_vertex_buffers ({max_vertex_buffers})"
            ));
        }
        let mut attributes = Vec::with_capacity(fmt.attributes.len());
        for attr in &fmt.attributes {
            attributes.push(wgpu::VertexAttribute {
                format: wgpu_vertex_format(attr.format),
                offset: u64::from(attr.offset),
                shader_location: next_location,
            });
            next_location += 1;
        }
        out.push(OwnedVertexBufferLayout {
            binding: *binding,
            stride: u64::from(fmt.stride),
            step_mode: wgpu_step_mode(fmt.step_mode),
            attributes,
        });
    }
    Ok(out)
}

pub(super) fn wgpu_buffer_layouts(
    owned: &[OwnedVertexBufferLayout],
) -> Vec<Option<wgpu::VertexBufferLayout<'_>>> {
    let slot_count = owned
        .iter()
        .map(|l| usize::from(l.binding) + 1)
        .max()
        .unwrap_or(0);
    let mut layouts = vec![None; slot_count];
    for layout in owned {
        layouts[usize::from(layout.binding)] = Some(wgpu::VertexBufferLayout {
            array_stride: layout.stride,
            step_mode: layout.step_mode,
            attributes: &layout.attributes,
        });
    }
    layouts
}

pub(super) fn wgpu_topology(topology: PrimitiveTopology) -> wgpu::PrimitiveTopology {
    match topology {
        PrimitiveTopology::Quads
        | PrimitiveTopology::Lines
        | PrimitiveTopology::Triangles
        | PrimitiveTopology::TriangleFan => wgpu::PrimitiveTopology::TriangleList,
        PrimitiveTopology::TriangleStrip => wgpu::PrimitiveTopology::TriangleStrip,
        PrimitiveTopology::DebugLines => wgpu::PrimitiveTopology::LineList,
        PrimitiveTopology::DebugLineStrip => wgpu::PrimitiveTopology::LineStrip,
        PrimitiveTopology::Points => wgpu::PrimitiveTopology::PointList,
        _ => wgpu::PrimitiveTopology::TriangleList,
    }
}

fn wgpu_blend_factor(factor: BlendFactor) -> wgpu::BlendFactor {
    match factor {
        BlendFactor::Zero => wgpu::BlendFactor::Zero,
        BlendFactor::One => wgpu::BlendFactor::One,
        BlendFactor::SrcColor => wgpu::BlendFactor::Src,
        BlendFactor::OneMinusSrcColor => wgpu::BlendFactor::OneMinusSrc,
        BlendFactor::SrcAlpha => wgpu::BlendFactor::SrcAlpha,
        BlendFactor::OneMinusSrcAlpha => wgpu::BlendFactor::OneMinusSrcAlpha,
        BlendFactor::DstColor => wgpu::BlendFactor::Dst,
        BlendFactor::OneMinusDstColor => wgpu::BlendFactor::OneMinusDst,
        BlendFactor::DstAlpha => wgpu::BlendFactor::DstAlpha,
        BlendFactor::OneMinusDstAlpha => wgpu::BlendFactor::OneMinusDstAlpha,
        BlendFactor::SrcAlphaSaturate => wgpu::BlendFactor::SrcAlphaSaturated,
        BlendFactor::ConstantColor | BlendFactor::ConstantAlpha => wgpu::BlendFactor::Constant,
        BlendFactor::OneMinusConstantColor | BlendFactor::OneMinusConstantAlpha => {
            wgpu::BlendFactor::OneMinusConstant
        }
        _ => wgpu::BlendFactor::One,
    }
}

fn wgpu_blend_op(op: BlendOp) -> wgpu::BlendOperation {
    match op {
        BlendOp::Add => wgpu::BlendOperation::Add,
        BlendOp::Subtract => wgpu::BlendOperation::Subtract,
        BlendOp::ReverseSubtract => wgpu::BlendOperation::ReverseSubtract,
        BlendOp::Min => wgpu::BlendOperation::Min,
        BlendOp::Max => wgpu::BlendOperation::Max,
        _ => wgpu::BlendOperation::Add,
    }
}

fn wgpu_blend_state(blend: PipelineBlend) -> Option<wgpu::BlendState> {
    let func = blend.to_blend_function()?;
    Some(wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu_blend_factor(func.color.src),
            dst_factor: wgpu_blend_factor(func.color.dst),
            operation: wgpu_blend_op(func.color.op),
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu_blend_factor(func.alpha.src),
            dst_factor: wgpu_blend_factor(func.alpha.dst),
            operation: wgpu_blend_op(func.alpha.op),
        },
    })
}

fn wgpu_color_writes(write: ColorWrite) -> wgpu::ColorWrites {
    let mut mask = wgpu::ColorWrites::empty();
    if write.color {
        mask |= wgpu::ColorWrites::COLOR;
    }
    if write.alpha {
        mask |= wgpu::ColorWrites::ALPHA;
    }
    mask
}

fn wgpu_vertex_format(fmt: VertexAttributeFormat) -> wgpu::VertexFormat {
    match fmt {
        VertexAttributeFormat::Float32 => wgpu::VertexFormat::Float32,
        VertexAttributeFormat::Float32x2 => wgpu::VertexFormat::Float32x2,
        VertexAttributeFormat::Float32x3 => wgpu::VertexFormat::Float32x3,
        VertexAttributeFormat::Float32x4 => wgpu::VertexFormat::Float32x4,
        VertexAttributeFormat::Float16x2 => wgpu::VertexFormat::Float16x2,
        VertexAttributeFormat::Float16x4 => wgpu::VertexFormat::Float16x4,
        VertexAttributeFormat::Unorm8x2 => wgpu::VertexFormat::Unorm8x2,
        VertexAttributeFormat::Unorm8x4 => wgpu::VertexFormat::Unorm8x4,
        VertexAttributeFormat::Snorm8x2 => wgpu::VertexFormat::Snorm8x2,
        VertexAttributeFormat::Snorm8x4 => wgpu::VertexFormat::Snorm8x4,
        VertexAttributeFormat::Uint8x2 => wgpu::VertexFormat::Uint8x2,
        VertexAttributeFormat::Uint8x4 => wgpu::VertexFormat::Uint8x4,
        VertexAttributeFormat::Sint8x2 => wgpu::VertexFormat::Sint8x2,
        VertexAttributeFormat::Sint8x4 => wgpu::VertexFormat::Sint8x4,
        VertexAttributeFormat::Unorm16x2 => wgpu::VertexFormat::Unorm16x2,
        VertexAttributeFormat::Unorm16x4 => wgpu::VertexFormat::Unorm16x4,
        VertexAttributeFormat::Snorm16x2 => wgpu::VertexFormat::Snorm16x2,
        VertexAttributeFormat::Snorm16x4 => wgpu::VertexFormat::Snorm16x4,
        VertexAttributeFormat::Uint16x2 => wgpu::VertexFormat::Uint16x2,
        VertexAttributeFormat::Uint16x4 => wgpu::VertexFormat::Uint16x4,
        VertexAttributeFormat::Sint16x2 => wgpu::VertexFormat::Sint16x2,
        VertexAttributeFormat::Sint16x4 => wgpu::VertexFormat::Sint16x4,
        VertexAttributeFormat::Uint32 => wgpu::VertexFormat::Uint32,
        VertexAttributeFormat::Uint32x2 => wgpu::VertexFormat::Uint32x2,
        VertexAttributeFormat::Uint32x3 => wgpu::VertexFormat::Uint32x3,
        VertexAttributeFormat::Uint32x4 => wgpu::VertexFormat::Uint32x4,
        VertexAttributeFormat::Sint32 => wgpu::VertexFormat::Sint32,
        VertexAttributeFormat::Sint32x2 => wgpu::VertexFormat::Sint32x2,
        VertexAttributeFormat::Sint32x3 => wgpu::VertexFormat::Sint32x3,
        VertexAttributeFormat::Sint32x4 => wgpu::VertexFormat::Sint32x4,
        VertexAttributeFormat::Unorm10_10_10_2 => wgpu::VertexFormat::Unorm10_10_10_2,
        _ => wgpu::VertexFormat::Float32,
    }
}

fn wgpu_step_mode(mode: VertexStepMode) -> wgpu::VertexStepMode {
    match mode {
        VertexStepMode::Vertex => wgpu::VertexStepMode::Vertex,
        VertexStepMode::Instance => wgpu::VertexStepMode::Instance,
        _ => wgpu::VertexStepMode::Vertex,
    }
}

/// A world pipeline with the submitted sampler layout.
pub(super) fn compiled_in<'a>(
    pipelines: &'a [Option<Compiled>],
    variants: &'a DrawVariants,
    slot: usize,
    sampler_layout: &SamplerLayout,
) -> Option<&'a Compiled> {
    if sampler_layout.is_empty() {
        pipelines.get(slot)?.as_ref()
    } else {
        variants
            .get(&(slot, sampler_layout.clone(), VariantTarget::World))?
            .as_ref()
            .ok()
    }
}

pub(super) fn compiled_mut_in<'a>(
    pipelines: &'a mut [Option<Compiled>],
    variants: &'a mut DrawVariants,
    key: &VariantKey,
) -> Option<&'a mut Compiled> {
    if key.1.is_empty() {
        pipelines.get_mut(key.0)?.as_mut()
    } else {
        variants.get_mut(key)?.as_mut().ok()
    }
}

/// Owned vertex buffer layout for one binding slot of a compiled mod pipeline.
pub(super) struct OwnedVertexBufferLayout {
    pub(super) binding: u8,
    pub(super) stride: u64,
    pub(super) step_mode: wgpu::VertexStepMode,
    pub(super) attributes: Vec<wgpu::VertexAttribute>,
}

/// GPU inputs shared by a pipeline's base and all its target / sampler variants.
pub(super) struct PipelineSource {
    pub(super) recipe: Arc<Built>,
    pub(super) group: wgpu::BindGroup,
    pub(super) globals_layout: wgpu::BindGroupLayout,
    pub(super) sprite: Option<(wgpu::TextureView, [f32; 4])>,
    /// The sprite's rect uniform, kept to bind it again in a shader pack's set-0 group.
    pub(super) sprite_rect: Option<wgpu::Buffer>,
    pub(super) vertex_shader: wgpu::ShaderModule,
    pub(super) fragment_shader: wgpu::ShaderModule,
    pub(super) vertex_layouts: Vec<OwnedVertexBufferLayout>,
}

/// A GPU pipeline built for one sampler layout and one set of attachments.
pub(crate) struct Compiled {
    pub(super) source: Arc<PipelineSource>,
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) pipeline_layout: wgpu::PipelineLayout,
    pub(super) set1_layout: Option<wgpu::BindGroupLayout>,
    pub(super) set1_entries: Vec<CompiledSet1Entry>,
    pub(super) push_constant_slot: Option<(u32, u32)>,
    /// Lazy modifier variants indexed by variant id (`ModPipelines::variant_ids`; `0` unused).
    pub(super) variants: Vec<Option<CachedVariant>>,
    /// Effective modifier states for this world variant, reused by direct shader-pack draws.
    pub(super) variant_states: Vec<Option<(PipelineState, String)>>,
    pub(super) oit: Option<CompiledOit>,
}

/// The target part of the lazy variant key. A pack's format and write mask are distinct from
/// the world target's reversed Z and the offscreen target's declared attachments.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum VariantTarget {
    World,
    Pack(wgpu::TextureFormat, bool),
    Offscreen(Vec<wgpu::TextureFormat>, Option<wgpu::TextureFormat>),
}

pub(super) type VariantKey = (usize, SamplerLayout, VariantTarget);
type DrawVariants = HashMap<VariantKey, Result<Compiled, PipelineDrawError>>;

impl ModPipelines {
    pub(super) fn target_state<'a>(&'a self, target: &'a VariantTarget) -> TargetState<'a> {
        let (color_formats, depth_format, force_depth_attachment, standard_z, write_mask) =
            match target {
                VariantTarget::World => (
                    std::slice::from_ref(&self.color_format),
                    Some(wgpu::TextureFormat::Depth32Float),
                    false,
                    false,
                    wgpu::ColorWrites::ALL,
                ),
                VariantTarget::Pack(format, rgb) => (
                    std::slice::from_ref(format),
                    Some(wgpu::TextureFormat::Depth32Float),
                    false,
                    true,
                    if *rgb {
                        wgpu::ColorWrites::COLOR
                    } else {
                        wgpu::ColorWrites::ALL
                    },
                ),
                VariantTarget::Offscreen(colors, depth) => (
                    colors.as_slice(),
                    *depth,
                    depth.is_some(),
                    false,
                    wgpu::ColorWrites::ALL,
                ),
            };
        TargetState {
            color_formats,
            depth_format,
            force_depth_attachment,
            standard_z,
            write_mask,
        }
    }

    pub(super) fn build_with(
        &mut self,
        set: &Pipelines,
        compile: impl Fn(&Self, &Arc<Built>) -> Result<Compiled, String>,
    ) -> Result<(), String> {
        if set.generation() == self.generation {
            return Ok(());
        }
        let mut refused = Vec::new();
        let pipelines: Vec<_> = set
            .built()
            .iter()
            .enumerate()
            .map(|(slot, built)| {
                let built = built.as_ref()?;
                compile(self, built)
                    .map_err(|error| refused.push((slot, built, error)))
                    .ok()
            })
            .collect();
        let required: Vec<_> = refused
            .iter()
            .filter(|(_, built, _)| !built.optional)
            .map(|(_, built, error)| format!("required {}", gpu_refusal(built, error)))
            .collect();
        if !required.is_empty() {
            return Err(required.join("; "));
        }
        for (slot, built, error) in refused {
            if set.invalidate(slot) {
                log::warn!("Sunrise: {}", gpu_refusal(built, &error));
            }
        }
        for (slot, pipeline) in pipelines.iter().enumerate() {
            if pipeline.is_some() {
                set.revalidate(slot);
            }
        }
        self.generation = set.generation();
        self.pipelines = pipelines;
        self.variants.clear();
        self.warned_variants.clear();
        self.variant_ids.clear();
        self.pack_target = None;
        self.set1_bind_group_cache.clear();
        self.warned_storage_conflicts.clear();
        self.warned_target_conflicts.clear();
        Ok(())
    }

    /// Builds the pipelines of `set` unless they are built already. A required pipeline the GPU
    /// refuses is the error, by id, and leaves this renderer and `set` as they were; an optional
    /// one is logged once, draws nothing and resolves invalid.
    /// A textured pipeline whose texture can't be bound (`textures`) is refused the same way.
    pub(crate) fn build(
        &mut self,
        device: &wgpu::Device,
        set: &Pipelines,
        textures: Option<TextureSources<'_>>,
    ) -> Result<(), String> {
        self.build_with(set, |this, built| {
            let source = this.pipeline_source(device, built, textures)?;
            let frag = source.fragment_shader.clone();
            this.compile(
                device,
                source,
                &frag,
                &VariantTarget::World,
                &SamplerLayout::EMPTY,
                None,
            )
        })?;
        self.compute.build(device, set.compute());
        if self.pack.is_some() {
            self.select_pack(device, None);
        }
        Ok(())
    }

    /// The sole constructor for GPU render pipeline variants. Pack passes drawing the mod's
    /// own shaders reuse the world variant's layout so the prepared bind group is shared.
    pub(super) fn compile(
        &self,
        device: &wgpu::Device,
        source: Arc<PipelineSource>,
        frag: &wgpu::ShaderModule,
        target: &VariantTarget,
        sampler_layout: &SamplerLayout,
        shared_layout: Option<&Compiled>,
    ) -> Result<Compiled, String> {
        let built = &source.recipe;
        let (pipeline_layout, set1_layout, set1_entries, push_constant_slot) =
            compile_layouts(device, &source, sampler_layout, shared_layout)?;
        let pipeline = Self::build_render_pipeline(
            device,
            &built.id.to_string(),
            &pipeline_layout,
            &source.vertex_shader,
            frag,
            &source.vertex_layouts,
            built.state,
            &built.color_targets,
            self.target_state(target),
        )?;
        let oit = compile_oit(device, &source, target, set1_layout.as_ref())?;
        Ok(Compiled {
            source,
            pipeline,
            pipeline_layout,
            set1_layout,
            set1_entries,
            push_constant_slot,
            variants: Vec::new(),
            variant_states: Vec::new(),
            oit,
        })
    }

    /// One load's pipeline: its translated GLSL naga modules with the fixed state it registered,
    /// its per-pipeline set-0 layout and its bind group over `vanilla`, and its
    /// sprite texture/rect when textured — or the GPU's error.
    pub(super) fn pipeline_source(
        &self,
        device: &wgpu::Device,
        built: &Arc<Built>,
        textures: Option<TextureSources<'_>>,
    ) -> Result<Arc<PipelineSource>, String> {
        use wgpu::util::DeviceExt;
        let sprite_binding = sprite_binding(built, textures)?;

        let vertex_layouts =
            build_vertex_layouts(&built.vertex_bindings, device.limits().max_vertex_buffers)?;
        let linear_fragment_module = linear_fragment_module(device, built, self.linear_light)?;

        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);

        let make_module = |label: &str, module: &naga::Module| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(module.clone())),
            })
        };
        let vertex_shader = make_module("Mod pipeline (vertex)", &built.program.vertex);
        let fragment_shader = match &linear_fragment_module {
            Some(linear_mod) => make_module("Mod pipeline (fragment, linear)", linear_mod),
            None => make_module("Mod pipeline (fragment)", &built.program.fragment),
        };

        let sprite_rect_buf = sprite_binding.as_ref().map(|(_, rect)| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Mod pipeline sprite rect"),
                contents: bytemuck::cast_slice(rect),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });

        let program = &built.program;
        let layout_entries =
            set0_layout_entries(program, sprite_binding.is_some(), sprite_rect_buf.is_some());

        let group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Mod pipeline"),
            entries: &layout_entries,
        });
        let group = GlobalsBindings::new(
            &group_layout,
            program,
            sprite_binding.as_ref().map(|(view, _)| view),
            sprite_rect_buf.as_ref(),
            &self.sampler,
        )
        .group(device, "Mod pipeline", &self.vanilla);
        let internal = pollster::block_on(internal.pop());
        let validation = pollster::block_on(validation.pop());
        if let Some(error) = internal.or(validation) {
            return Err(error.to_string());
        }
        Ok(Arc::new(PipelineSource {
            recipe: Arc::clone(built),
            group,
            globals_layout: group_layout,
            sprite: sprite_binding,
            sprite_rect: sprite_rect_buf,
            vertex_shader,
            fragment_shader,
            vertex_layouts,
        }))
    }

    pub(super) fn build_render_pipeline(
        device: &wgpu::Device,
        label: &str,
        pipeline_layout: &wgpu::PipelineLayout,
        vertex_shader: &wgpu::ShaderModule,
        fragment_shader: &wgpu::ShaderModule,
        vertex_layouts: &[OwnedVertexBufferLayout],
        state: PipelineState,
        color_targets: &[Option<ColorTargetState>],
        target: TargetState<'_>,
    ) -> Result<wgpu::RenderPipeline, String> {
        if state.polygon == PolygonMode::Line
            && !device
                .features()
                .contains(wgpu::Features::POLYGON_MODE_LINE)
        {
            return Err("PolygonMode::Line requires the POLYGON_MODE_LINE device feature".into());
        }
        let targets = pipeline_color_targets(state, color_targets, target);
        let depth_stencil = pipeline_depth_stencil(state, target);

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
            depth_stencil,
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

    /// Cache the build result per slot, target and sampler layout. A GPU refusal of one combination
    /// neither poisons another combination nor invalidates the handle.
    pub(super) fn ensure_variant(
        &mut self,
        device: &wgpu::Device,
        key: &VariantKey,
    ) -> Result<(), PipelineDrawError> {
        let (slot, sampler_layout, target) = key;
        let slot = *slot;
        let base_world = sampler_layout.is_empty() && matches!(target, VariantTarget::World);
        if !base_world && let Some(compiled) = self.variants.get(key) {
            return compiled.as_ref().map(|_| ()).map_err(|error| *error);
        }
        let base = self.pipelines.get(slot).and_then(Option::as_ref).ok_or(
            PipelineDrawError::Pipeline(mod_api::RenderPipelineError::Invalid),
        )?;
        if base_world {
            return Ok(());
        }
        let shared = match target {
            VariantTarget::Pack(..) => Some(
                compiled_in(&self.pipelines, &self.variants, slot, sampler_layout)
                    .ok_or(PipelineDrawError::VariantBuildFailed)?,
            ),
            _ if sampler_layout.is_empty() => Some(base),
            _ => None,
        };
        let frag = match target {
            VariantTarget::Pack(..) => self
                .pack_fragment_of(slot, &base.source)
                .ok_or(PipelineDrawError::VariantBuildFailed)?,
            _ => &base.source.fragment_shader,
        };
        let id = base.source.recipe.id.clone();
        let result = self.compile(device, base.source.clone(), frag, target, sampler_layout, shared).map_err(|cause| {
        let error = PipelineDrawError::VariantBuildFailed;
        if self.warned_variants.insert(slot) {
            log::warn!("Sunrise: mod pipeline {id} {error:?} ({target:?}, nearest sampler ordinals {:?}): {cause}", sampler_layout.ordinals());
        }
        error
    });
        let prepared = result.as_ref().map(|_| ()).map_err(|error| *error);
        self.variants.insert(key.clone(), result);
        prepared
    }
}

/// A pipeline that cannot be compiled, with the refusal the caller reports.
pub(super) struct CompileRefusal(String);

impl From<String> for CompileRefusal {
    fn from(reason: String) -> Self {
        Self(reason)
    }
}

impl From<CompileRefusal> for String {
    fn from(refusal: CompileRefusal) -> Self {
        refusal.0
    }
}

/// The colour targets of a pipeline: the state's blend and write mask over the target's formats,
/// or each colour target's own blend for 1 and up when the program declares them.
fn pipeline_color_targets(
    state: PipelineState,
    color_targets: &[Option<ColorTargetState>],
    target: TargetState<'_>,
) -> Vec<Option<wgpu::ColorTargetState>> {
    if color_targets.is_empty() {
        let blend = wgpu_blend_state(state.blend);
        let write_mask = wgpu_color_writes(state.color_write) & target.write_mask;
        target
            .color_formats
            .iter()
            .map(|&format| {
                Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask,
                })
            })
            .collect()
    } else {
        target
            .color_formats
            .iter()
            .enumerate()
            .map(|(idx, &format)| {
                let ct = color_targets.get(idx).copied().flatten()?;
                let (blend, write) = if idx == 0 {
                    (state.blend, state.color_write)
                } else {
                    (ct.blend, ct.write)
                };
                Some(wgpu::ColorTargetState {
                    format,
                    blend: wgpu_blend_state(blend),
                    write_mask: wgpu_color_writes(write) & target.write_mask,
                })
            })
            .collect()
    }
}

/// The depth/stencil state of a pipeline on `target`, with the compare flipped for reversed depth.
fn pipeline_depth_stencil(
    state: PipelineState,
    target: TargetState<'_>,
) -> Option<wgpu::DepthStencilState> {
    match (target.depth_format, state.depth_stencil) {
        (Some(format), Some(ds)) => {
            let compare = if target.standard_z {
                ds.compare.flip_for_standard_z()
            } else {
                ds.compare
            };
            Some(wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(ds.write),
                depth_compare: Some(wgpu_compare(compare)),
                stencil: Default::default(),
                bias: wgpu_depth_bias(ds, target.standard_z),
            })
        }
        (Some(format), None) if target.force_depth_attachment => Some(wgpu::DepthStencilState {
            format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        _ => None,
    }
}

/// The linear-light fragment module of `built`, when the load draws in linear light.
fn linear_fragment_module(
    device: &wgpu::Device,
    built: &Built,
    linear_light: bool,
) -> Result<Option<naga::Module>, CompileRefusal> {
    if !linear_light {
        return Ok(None);
    }
    let define_refs: Vec<&str> = built.defines.iter().map(String::as_str).collect();
    let vertex_inputs_owned: Vec<(String, &'static str)> = built
        .vertex_bindings
        .iter()
        .flat_map(|(_, fmt)| {
            fmt.attributes
                .iter()
                .map(|a| (a.name.clone(), a.format.glsl_type()))
        })
        .collect();
    let vertex_input_refs: Vec<(&str, &str)> = vertex_inputs_owned
        .iter()
        .map(|(n, t)| (n.as_str(), *t))
        .collect();
    let mod_bindings = built.mod_bindings();
    let options = PipelineOptions {
        textured: built.texture.is_some(),
        defines: &define_refs,
        vertex_inputs: &vertex_input_refs,
        mod_bindings: &mod_bindings,
        push_constant_size: built.push_constant_size,
        linear_light: true,
        check_backends: false,
        interface: crate::core_shader::interface_limits(&device.limits()),
    };
    let module = sunrise_mod_pipeline::translate_linear_fragment(
        &built.vertex_expanded,
        &built.fragment_expanded,
        &options,
    )
    .map_err(|e| CompileRefusal(format!("linear-light fragment decode failed: {e}")))?;
    Ok(Some(module))
}

/// The pipeline layout, set-1 layout and compiled entries of `source`, reusing `shared_layout`'s
/// when one is given.
fn compile_layouts(
    device: &wgpu::Device,
    source: &PipelineSource,
    sampler_layout: &SamplerLayout,
    shared_layout: Option<&Compiled>,
) -> Result<
    (
        wgpu::PipelineLayout,
        Option<wgpu::BindGroupLayout>,
        Vec<CompiledSet1Entry>,
        Option<(u32, u32)>,
    ),
    CompileRefusal,
> {
    if let Some(shared) = shared_layout {
        return Ok((
            shared.pipeline_layout.clone(),
            shared.set1_layout.clone(),
            shared.set1_entries.clone(),
            shared.push_constant_slot,
        ));
    }
    let built = &source.recipe;
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let layout = build_set1_layout(device, built, sampler_layout)
        .map_err(String::from)
        .map(|(set1, entries, push)| {
            let mut layouts = vec![Some(&source.globals_layout)];
            if let Some(layout) = &set1 {
                layouts.push(Some(layout));
            }
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Mod pipeline"),
                bind_group_layouts: &layouts,
                ..Default::default()
            });
            (pipeline_layout, set1, entries, push)
        });
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    if let Some(error) = internal.or(validation) {
        return Err(CompileRefusal(error.to_string()));
    }
    layout.map_err(CompileRefusal)
}

/// The OIT sub-passes `source` needs on `target`, when the device supports them.
fn compile_oit(
    device: &wgpu::Device,
    source: &PipelineSource,
    target: &VariantTarget,
    set1_layout: Option<&wgpu::BindGroupLayout>,
) -> Result<Option<CompiledOit>, CompileRefusal> {
    let built = &source.recipe;
    if matches!(target, VariantTarget::World)
        && let Some(variants) = &built.oit
        && super::super::oit::supported(device)
    {
        let oit = ModPipelines::build_oit_stages(
            device,
            &built.id,
            &source.vertex_layouts,
            built.state,
            variants,
            source.sprite.as_ref(),
            set1_layout,
        )
        .map_err(CompileRefusal)?;
        Ok(Some(oit))
    } else {
        Ok(None)
    }
}

/// The sprite atlas view and rect a textured `built` binds, or `None` when it has no texture.
fn sprite_binding(
    built: &Built,
    textures: Option<TextureSources<'_>>,
) -> Result<Option<(wgpu::TextureView, [f32; 4])>, CompileRefusal> {
    match &built.texture {
        None => Ok(None),
        Some(BuiltTexture::Sprite(name)) => {
            let sources =
                textures.ok_or_else(|| CompileRefusal("no texture can be bound here".into()))?;
            let Some(rect) = (sources.sprite)(name) else {
                return Err(CompileRefusal(format!(
                    "its texture sprite {name}: {}",
                    crate::mod_pipelines::texture_refusal(
                        mod_api::PipelineTextureError::NoSuchSprite
                    )
                )));
            };
            Ok(Some((sources.atlas.clone(), rect)))
        }
    }
}

/// The set-0 group's entries: vanilla's blocks, and `Sampler0`/`SpriteRect` when the program
/// reads them and the pipeline binds them.
fn set0_layout_entries(
    program: &sunrise_glsl::Translated,
    has_sprite: bool,
    has_sprite_rect: bool,
) -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut layout_entries = Vec::new();
    for b in 0..4u32 {
        let stages = program.stages_reading(b);
        if !stages.is_empty() {
            layout_entries.push(block_entry(b, VANILLA_SIZES[b as usize], stages));
        }
    }
    let sampler0_stages = program.stages_reading(4) | program.stages_reading(5);
    if !sampler0_stages.is_empty() && has_sprite {
        layout_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 4,
            visibility: sampler0_stages,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        layout_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 5,
            visibility: sampler0_stages,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }
    let sprite_rect_stages = program.stages_reading(SPRITE_RECT_BINDING);
    if !sprite_rect_stages.is_empty() && has_sprite_rect {
        layout_entries.push(block_entry(SPRITE_RECT_BINDING, 16, sprite_rect_stages));
    }
    layout_entries
}
