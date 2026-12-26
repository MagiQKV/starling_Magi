//! Set-1 bindings of a mod pipeline: the resources one draw binds beside vanilla's blocks,
//! the sampler layouts picked from the submitted texture formats, and the set-1
//! `BindGroupLayout` built from a translated program's declared entries.

use super::super::expression_blocks::{VANILLA_OFFSETS, VANILLA_SIZES};
use super::super::mod_render_targets::TargetMips;
use super::Built;
use mod_api::{BindingKind, Sampler, SamplerAddress, SamplerFilter};
use std::sync::Arc;
use sunrise_mod_pipeline::SPRITE_RECT_BINDING;

/// One resolved set-1 binding entry for a [`super::PipelineDraw`] (`#5428`).
#[derive(Clone, Debug)]
pub enum ResolvedSet1Entry {
    /// Retained GPU uniform buffer (`UniformBufferRef`).
    UniformBuffer {
        id: u64,
        buffer: wgpu::Buffer,
        byte_len: u64,
    },
    /// Inline std140 uniform byte range in `Batch::inline_uniforms` / `Batch::oit_inline_uniforms`.
    InlineUniform { byte_range: std::ops::Range<usize> },
    /// Resolved 2D texture view with a unique cache key id.
    Texture {
        view_id: u64,
        view: wgpu::TextureView,
        /// The render target mip range the view covers, when it is one.
        mips: Option<TargetMips>,
    },
    /// Expanded `i32`/`u32` texel buffer byte range in `Batch::texel_data` / `Batch::oit_texel_data`.
    TexelBuffer { byte_range: std::ops::Range<usize> },
    /// A range of a retained storage buffer (`StorageBufferRef`), already checked against the
    /// device's binding limits.
    StorageBuffer {
        id: u64,
        buffer: wgpu::Buffer,
        offset: u64,
        size: u64,
    },
    /// One mip level of a render target colour attachment bound as a storage image, already
    /// checked against the target's storage access, with the texel `format` of its texture.
    StorageImage {
        view_id: u64,
        view: wgpu::TextureView,
        format: wgpu::TextureFormat,
        mips: TargetMips,
    },
    /// Transient frame-graph target colour attachment, resolved to a pooled GPU texture view
    /// right before executing the pass in [`super::super::mod_frame_graph`].
    TransientColor {
        target: mod_api::TransientTargetId,
        attachment: u8,
    },
    /// Transient frame-graph target depth attachment, resolved to a pooled GPU texture view
    /// right before executing the pass in [`super::super::mod_frame_graph`].
    TransientDepth { target: mod_api::TransientTargetId },
}

/// The sampled-texture ordinals that need a different sampler layout from the base pipeline.
/// Empty and sparse layouts are inline regardless of the ordinals; clones share any spill.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SamplerLayout(NearestSamples);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum NearestSamples {
    Inline { ordinals: [u32; 4], len: u8 },
    Spilled(Arc<Vec<u32>>),
}

impl Default for SamplerLayout {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl SamplerLayout {
    pub(crate) const EMPTY: Self = Self(NearestSamples::Inline {
        ordinals: [0; 4],
        len: 0,
    });

    /// Record the format of the next sampled texture at submit, in ascending sampled-texture
    /// ordinal order (excluding uniform buffers, texel buffers and storage resources).
    pub fn record(
        &mut self,
        ordinal: u32,
        sampler: &Sampler,
        format: wgpu::TextureFormat,
        float32_filterable: bool,
    ) {
        if !sampler_filtering(sampler)
            || !(format.has_depth_aspect()
                || (format == wgpu::TextureFormat::R32Float && !float32_filterable))
        {
            return;
        }
        match &mut self.0 {
            NearestSamples::Inline { ordinals, len } => {
                if let Some(next) = ordinals.get_mut(usize::from(*len)) {
                    *next = ordinal;
                    *len += 1;
                } else {
                    let mut nearest = Vec::with_capacity(2 * ordinals.len());
                    nearest.extend_from_slice(ordinals);
                    nearest.push(ordinal);
                    self.0 = NearestSamples::Spilled(Arc::new(nearest));
                }
            }
            NearestSamples::Spilled(ordinals) => Arc::make_mut(ordinals).push(ordinal),
        }
    }

    /// Whether the base pipeline can serve this layout without a sampler variant.
    pub fn is_empty(&self) -> bool {
        self.ordinals().is_empty()
    }

    pub(crate) fn ordinals(&self) -> &[u32] {
        match &self.0 {
            NearestSamples::Inline { ordinals, len } => &ordinals[..usize::from(*len)],
            NearestSamples::Spilled(ordinals) => ordinals,
        }
    }

    pub(crate) fn needs_nearest(&self, ordinal: u32) -> bool {
        self.ordinals().binary_search(&ordinal).is_ok()
    }
}

/// Resolved set-1 resource bindings for one [`super::PipelineDraw`] in exact declaration order.
#[derive(Clone, Debug, Default)]
pub struct ResolvedDrawBindings {
    /// Sampler layout chosen from the submitted texture formats.
    pub sampler_layout: SamplerLayout,
    pub entries: Vec<ResolvedSet1Entry>,
    /// Optional push-constant byte range in `Batch::inline_uniforms` / `Batch::oit_inline_uniforms`.
    pub push_constants: Option<std::ops::Range<usize>>,
}

#[derive(Clone, Debug)]
pub(super) struct CompiledSet1Entry {
    pub(super) binding: u32,
    pub(super) kind: BindingKind,
    /// The device sampler of a [`BindingKind::CombinedImageSampler`] entry.
    pub(super) sampler: Option<wgpu::Sampler>,
    /// The texel format the shader declares for a [`BindingKind::StorageImage`] entry.
    pub(super) storage_format: Option<wgpu::TextureFormat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Set1ResourceKey {
    /// Retained uniform buffer `(unique_id, byte_len)`.
    RetainedUniform(u64, u64),
    /// Inline uniform slice bound with dynamic offset (`bound_size`).
    InlineUniform(u64),
    /// Texture view `(unique_view_id)`.
    Texture(u64),
    /// Texel storage buffer range `(offset, size)`.
    TexelBuffer(u64, u64),
    /// Retained storage buffer range `(unique_id, offset, size)`.
    Storage(u64, u64, u64),
    /// Storage image view `(unique_view_id)`.
    StorageImage(u64),
}

/// Cache key for reusing a set-1 `wgpu::BindGroup` while the same resources are drawn.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Set1CacheKey {
    pub(super) slot: usize,
    pub(super) sampler_layout: SamplerLayout,
    pub(super) generation: u64,
    pub(super) resources: Vec<Set1ResourceKey>,
}

/// Whether `sampler` blends texels: a linear minification or magnification filter, or linear
/// blending between mip levels, which vanilla's backends do whenever `maxLod` allows more than
/// the base level (`GlSampler`'s `*_MIPMAP_LINEAR`; Vulkan's linear mipmap mode for
/// `maxLod > 0.25`). Wgpu lets such a sampler read a filterable texture only, so a binding of a
/// texture that is not filterable reads it through the nearest sampler instead.
pub(super) fn sampler_filtering(sampler: &Sampler) -> bool {
    sampler.min == SamplerFilter::Linear
        || sampler.mag == SamplerFilter::Linear
        || blends_mip_levels(sampler)
}

/// Vanilla's rule for linear blending between mip levels: `maxLod > 0.25`, where an absent
/// `maxLod` is its 1000.
pub(super) fn blends_mip_levels(sampler: &Sampler) -> bool {
    sampler.max_lod.is_none_or(|lod| lod > 0.25)
}

fn address_mode(address: SamplerAddress) -> wgpu::AddressMode {
    match address {
        SamplerAddress::Repeat => wgpu::AddressMode::Repeat,
        SamplerAddress::MirroredRepeat => wgpu::AddressMode::MirrorRepeat,
        _ => wgpu::AddressMode::ClampToEdge,
    }
}

fn filter_mode(filter: SamplerFilter) -> wgpu::FilterMode {
    match filter {
        SamplerFilter::Linear => wgpu::FilterMode::Linear,
        _ => wgpu::FilterMode::Nearest,
    }
}

/// A sampler and its texture must agree on filtering in both render and compute layouts.
pub(crate) fn sampled_layout_entries(
    binding: u32,
    visibility: wgpu::ShaderStages,
    sampler: &Sampler,
    nearest: bool,
) -> [wgpu::BindGroupLayoutEntry; 2] {
    let filterable = !nearest && sampler_filtering(sampler);
    super::super::oit::texture_sampler_layout(binding, visibility, filterable)
}

/// The device sampler for a mod set-1 [`Sampler`] entry, made once when its pipeline is
/// compiled. With `nearest` (the entry's texture is unfilterable) it keeps the sampler's
/// addressing and level range but takes the nearest filter for minification, magnification and
/// between mip levels, whatever `max_lod` says.
pub(crate) fn create_mod_sampler(
    device: &wgpu::Device,
    sampler: &Sampler,
    nearest: bool,
) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("Mod set-1 sampler"),
        address_mode_u: address_mode(sampler.address_u),
        address_mode_v: address_mode(sampler.address_v),
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: filter_mode(if nearest {
            SamplerFilter::Nearest
        } else {
            sampler.mag
        }),
        min_filter: filter_mode(if nearest {
            SamplerFilter::Nearest
        } else {
            sampler.min
        }),
        mipmap_filter: if !nearest && blends_mip_levels(sampler) {
            wgpu::MipmapFilterMode::Linear
        } else {
            wgpu::MipmapFilterMode::Nearest
        },
        lod_min_clamp: 0.0,
        lod_max_clamp: sampler.max_lod.unwrap_or(32.0),
        ..Default::default()
    })
}

/// The texel format `built`'s shader declares (`layout(rgba8) uniform image2D`) for the storage
/// image at set-1 `binding`, when it is one a render target can have.
pub(super) fn storage_image_format(built: &Built, binding: u32) -> Option<wgpu::TextureFormat> {
    [&built.program.vertex, &built.program.fragment]
        .into_iter()
        .find_map(|module| {
            module
                .global_variables
                .iter()
                .filter(|(_, var)| {
                    var.binding.as_ref().is_some_and(|at| {
                        at.group == sunrise_mod_pipeline::MOD_BIND_GROUP_SET
                            && at.binding == binding
                    })
                })
                .find_map(|(_, var)| match module.types[var.ty].inner {
                    naga::TypeInner::Image {
                        class: naga::ImageClass::Storage { format, .. },
                        ..
                    } => Some(format),
                    _ => None,
                })
        })
        .and_then(|format| match format {
            naga::StorageFormat::Rgba8Unorm => Some(wgpu::TextureFormat::Rgba8Unorm),
            naga::StorageFormat::Rgba16Float => Some(wgpu::TextureFormat::Rgba16Float),
            naga::StorageFormat::R32Float => Some(wgpu::TextureFormat::R32Float),
            _ => None,
        })
}

/// What a pipeline's set-0 group binds besides its uniform blocks: the same for the world's
/// group and a shader pack's.
pub(super) struct GlobalsBindings<'a> {
    layout: &'a wgpu::BindGroupLayout,
    program: &'a sunrise_glsl::Translated,
    sprite: Option<&'a wgpu::TextureView>,
    sprite_rect: Option<&'a wgpu::Buffer>,
    sampler: &'a wgpu::Sampler,
}

impl<'a> GlobalsBindings<'a> {
    pub(super) fn new(
        layout: &'a wgpu::BindGroupLayout,
        program: &'a sunrise_glsl::Translated,
        sprite: Option<&'a wgpu::TextureView>,
        sprite_rect: Option<&'a wgpu::Buffer>,
        sampler: &'a wgpu::Sampler,
    ) -> Self {
        Self {
            layout,
            program,
            sprite,
            sprite_rect,
            sampler,
        }
    }

    /// The set-0 group binding the 1024-byte vanilla blocks of `uniforms`.
    pub(super) fn group(
        &self,
        device: &wgpu::Device,
        label: &str,
        uniforms: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        let program = self.program;
        let mut entries = Vec::new();
        for b in 0..4u32 {
            if !program.stages_reading(b).is_empty() {
                entries.push(wgpu::BindGroupEntry {
                    binding: b,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: uniforms,
                        offset: VANILLA_OFFSETS[b as usize],
                        size: wgpu::BufferSize::new(VANILLA_SIZES[b as usize]),
                    }),
                });
            }
        }
        let sampler0_stages = program.stages_reading(4) | program.stages_reading(5);
        if !sampler0_stages.is_empty()
            && let Some(view) = self.sprite
        {
            entries.push(wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(view),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::Sampler(self.sampler),
            });
        }
        if !program.stages_reading(SPRITE_RECT_BINDING).is_empty()
            && let Some(buf) = self.sprite_rect
        {
            entries.push(wgpu::BindGroupEntry {
                binding: SPRITE_RECT_BINDING,
                resource: buf.as_entire_binding(),
            });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: self.layout,
            entries: &entries,
        })
    }
}

/// The set-1 layout of `built`. Sampled textures selected by `sampler_layout` are declared
/// unfilterable and read through a nearest sampler.
pub(super) fn build_set1_layout(
    device: &wgpu::Device,
    built: &Built,
    sampler_layout: &SamplerLayout,
) -> Result<Set1Layout, Set1Refusal> {
    if built.bind_group_layout.is_empty() && built.push_constant_size == 0 {
        return Ok((None, Vec::new(), None));
    }
    let limits = device.limits();
    let mut layout_entries = Vec::new();
    let mut compiled_entries = Vec::new();
    let mut counts = Set1Counts::default();
    let mut next_binding = 0u32;
    let build = Set1Build {
        device,
        limits: &limits,
        built,
    };
    {
        let mut sink = Set1Sink {
            layout: &mut layout_entries,
            compiled: &mut compiled_entries,
        };
        for entry in &built.bind_group_layout.entries {
            next_binding += build_set1_entry(
                &build,
                entry,
                next_binding,
                &mut counts,
                sampler_layout,
                &mut sink,
            )?;
        }
    }
    let push_constant_slot = if built.push_constant_size > 0 {
        counts.uniform += 1;
        counts.dynamic_uniform += 1;
        layout_entries.push(uniform_layout_entry(next_binding, built.push_constant_size));
        Some((next_binding, built.push_constant_size))
    } else {
        None
    };
    counts.within(&limits)?;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("Mod pipeline set-1"),
        entries: &layout_entries,
    });
    Ok((Some(layout), compiled_entries, push_constant_slot))
}

/// The set-1 layout, its compiled entries and the push-constant slot `(binding, size)`.
type Set1Layout = (
    Option<wgpu::BindGroupLayout>,
    Vec<CompiledSet1Entry>,
    Option<(u32, u32)>,
);

/// The device, limits and program one set-1 layout is built for.
struct Set1Build<'a> {
    device: &'a wgpu::Device,
    limits: &'a wgpu::Limits,
    built: &'a Built,
}

/// The single layout-entry and compiled-entry vectors one set-1 build fills.
struct Set1Sink<'a> {
    layout: &'a mut Vec<wgpu::BindGroupLayoutEntry>,
    compiled: &'a mut Vec<CompiledSet1Entry>,
}

/// Build one declared set-1 `entry` at `binding` into `sink`, counting it in `counts` and
/// refusing a size the device's limits do not allow; returns how many bindings it takes.
fn build_set1_entry(
    build: &Set1Build<'_>,
    entry: &mod_api::BindEntry,
    binding: u32,
    counts: &mut Set1Counts,
    sampler_layout: &SamplerLayout,
    sink: &mut Set1Sink<'_>,
) -> Result<u32, Set1Refusal> {
    Ok(match entry.kind {
        BindingKind::UniformBuffer { min_size } => {
            if u64::from(min_size) > build.limits.max_uniform_buffer_binding_size {
                return Err(Set1Refusal::MinSize {
                    what: "uniform buffer",
                    name: entry.name.clone(),
                    min_size,
                    limit_name: "max_uniform_buffer_binding_size",
                    limit: build.limits.max_uniform_buffer_binding_size,
                });
            }
            counts.uniform += 1;
            counts.dynamic_uniform += 1;
            sink.layout.push(uniform_layout_entry(binding, min_size));
            sink.compiled
                .push(compiled_entry(binding, entry.kind, None, None));
            1
        }
        BindingKind::CombinedImageSampler { sampler } => sampled_entry(
            build,
            binding,
            entry,
            &sampler,
            counts,
            sampler_layout,
            sink,
        ),
        BindingKind::TexelBuffer { .. } => {
            counts.storage += 1;
            sink.layout.push(storage_layout_entry(
                binding,
                true,
                4,
                wgpu::ShaderStages::VERTEX_FRAGMENT,
            ));
            sink.compiled
                .push(compiled_entry(binding, entry.kind, None, None));
            1
        }
        BindingKind::StorageBuffer {
            read_only,
            min_size,
        } => {
            if u64::from(min_size) > build.limits.max_storage_buffer_binding_size {
                return Err(Set1Refusal::MinSize {
                    what: "storage buffer",
                    name: entry.name.clone(),
                    min_size,
                    limit_name: "max_storage_buffer_binding_size",
                    limit: build.limits.max_storage_buffer_binding_size,
                });
            }
            counts.storage += 1;
            sink.layout.push(storage_layout_entry(
                binding,
                read_only,
                min_size,
                storage_visibility(build.device, read_only),
            ));
            sink.compiled
                .push(compiled_entry(binding, entry.kind, None, None));
            1
        }
        BindingKind::StorageImage { access } => {
            counts.storage_image += 1;
            storage_image_entry(build, entry, binding, access, sink)?;
            1
        }
        _ => return Err(Set1Refusal::UnsupportedKind(entry.name.clone())),
    })
}

/// Push the entries of one declared combined image sampler: the texture and its device sampler,
/// both filtered nearest when `sampler_layout` says the submitted texture is unfilterable.
fn sampled_entry(
    build: &Set1Build<'_>,
    binding: u32,
    entry: &mod_api::BindEntry,
    sampler: &Sampler,
    counts: &mut Set1Counts,
    sampler_layout: &SamplerLayout,
    sink: &mut Set1Sink<'_>,
) -> u32 {
    let nearest = sampler_layout.needs_nearest(counts.texture);
    counts.texture += 1;
    sink.layout.extend(sampled_layout_entries(
        binding,
        wgpu::ShaderStages::VERTEX_FRAGMENT,
        sampler,
        nearest,
    ));
    sink.compiled.push(compiled_entry(
        binding,
        entry.kind,
        Some(create_mod_sampler(build.device, sampler, nearest)),
        None,
    ));
    2
}

/// Push the entry of one declared storage image, refused when its shader declares no usable
/// texel format or an access wgpu does not have.
fn storage_image_entry(
    build: &Set1Build<'_>,
    entry: &mod_api::BindEntry,
    binding: u32,
    access: mod_api::StorageImageAccess,
    sink: &mut Set1Sink<'_>,
) -> Result<(), Set1Refusal> {
    let Some(format) = storage_image_format(build.built, binding) else {
        return Err(Set1Refusal::MissingImageFormat(entry.name.clone()));
    };
    let (access, read_only) = storage_image_access(access, &entry.name)?;
    sink.layout.push(wgpu::BindGroupLayoutEntry {
        binding,
        visibility: storage_visibility(build.device, read_only),
        ty: wgpu::BindingType::StorageTexture {
            access,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    });
    sink.compiled
        .push(compiled_entry(binding, entry.kind, None, Some(format)));
    Ok(())
}

/// The entries a set-1 layout holds so far, counted per kind for the device's limits.
#[derive(Default)]
struct Set1Counts {
    uniform: u32,
    dynamic_uniform: u32,
    texture: u32,
    storage: u32,
    storage_image: u32,
}

impl Set1Counts {
    /// Refuse a layout whose entry counts exceed the device's `limits`.
    fn within(&self, limits: &wgpu::Limits) -> Result<(), Set1Refusal> {
        let counts = [
            (
                self.dynamic_uniform,
                limits.max_dynamic_uniform_buffers_per_pipeline_layout,
                "set-1 uniform buffer count",
                "max_dynamic_uniform_buffers_per_pipeline_layout",
            ),
            (
                self.uniform,
                limits.max_uniform_buffers_per_shader_stage,
                "set-1 uniform buffer count",
                "max_uniform_buffers_per_shader_stage",
            ),
            (
                self.texture,
                limits.max_sampled_textures_per_shader_stage,
                "set-1 sampled texture count",
                "max_sampled_textures_per_shader_stage",
            ),
            (
                self.texture,
                limits.max_samplers_per_shader_stage,
                "set-1 sampler count",
                "max_samplers_per_shader_stage",
            ),
            (
                self.storage,
                limits.max_storage_buffers_per_shader_stage,
                "set-1 storage/texel buffer count",
                "max_storage_buffers_per_shader_stage",
            ),
            (
                self.storage_image,
                limits.max_storage_textures_per_shader_stage,
                "set-1 storage image count",
                "max_storage_textures_per_shader_stage",
            ),
        ];
        for (count, limit, what, limit_name) in counts {
            if count > limit {
                return Err(Set1Refusal::TooMany {
                    what,
                    count,
                    limit_name,
                    limit,
                });
            }
        }
        Ok(())
    }
}

/// A compiled set-1 entry with the sampler and texel format of its kind, when it has any.
fn compiled_entry(
    binding: u32,
    kind: BindingKind,
    sampler: Option<wgpu::Sampler>,
    storage_format: Option<wgpu::TextureFormat>,
) -> CompiledSet1Entry {
    CompiledSet1Entry {
        binding,
        kind,
        sampler,
        storage_format,
    }
}

/// A dynamic-offset uniform buffer entry of `min_size` bytes.
fn uniform_layout_entry(binding: u32, min_size: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: true,
            min_binding_size: wgpu::BufferSize::new(u64::from(min_size)),
        },
        count: None,
    }
}

/// A storage (texel) buffer entry of `min_size` bytes.
fn storage_layout_entry(
    binding: u32,
    read_only: bool,
    min_size: u32,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            // The declared minimum is what the draw path checks each range against
            // (`BufferError::BelowMinSize`), so wgpu's own check at draw time, a
            // validation error inside the pass, cannot fire.
            min_binding_size: wgpu::BufferSize::new(u64::from(min_size)),
        },
        count: None,
    }
}

/// The stages a set-1 storage binding is visible to: wgpu lets only a device with
/// `VERTEX_WRITABLE_STORAGE` write a storage buffer or image in the vertex stage.
fn storage_visibility(device: &wgpu::Device, read_only: bool) -> wgpu::ShaderStages {
    if read_only
        || device
            .features()
            .contains(wgpu::Features::VERTEX_WRITABLE_STORAGE)
    {
        wgpu::ShaderStages::VERTEX_FRAGMENT
    } else {
        wgpu::ShaderStages::FRAGMENT
    }
}

/// The wgpu access and read-only flag of a mod set-1 storage image `access`.
fn storage_image_access(
    access: mod_api::StorageImageAccess,
    name: &str,
) -> Result<(wgpu::StorageTextureAccess, bool), Set1Refusal> {
    match access {
        mod_api::StorageImageAccess::WriteOnly => {
            Ok((wgpu::StorageTextureAccess::WriteOnly, false))
        }
        mod_api::StorageImageAccess::ReadOnly => Ok((wgpu::StorageTextureAccess::ReadOnly, true)),
        mod_api::StorageImageAccess::ReadWrite => {
            Ok((wgpu::StorageTextureAccess::ReadWrite, false))
        }
        _ => Err(Set1Refusal::UnsupportedAccess(name.to_owned())),
    }
}

/// Why a declared set-1 entry cannot be part of a pipeline's layout.
pub(super) enum Set1Refusal {
    /// A buffer whose declared minimum exceeds the device's per-binding limit.
    MinSize {
        what: &'static str,
        name: String,
        min_size: u32,
        limit_name: &'static str,
        limit: u64,
    },
    /// A storage image whose shader declares no texel format the engine can bind.
    MissingImageFormat(String),
    /// A storage image access wgpu has no equivalent for.
    UnsupportedAccess(String),
    /// A declared entry kind the engine cannot build.
    UnsupportedKind(String),
    /// More entries of one kind than the device's limits allow.
    TooMany {
        what: &'static str,
        count: u32,
        limit_name: &'static str,
        limit: u32,
    },
}

impl std::fmt::Display for Set1Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MinSize {
                what,
                name,
                min_size,
                limit_name,
                limit,
            } => write!(
                f,
                "{what} `{name}` min_size ({min_size}) exceeds device {limit_name} ({limit})"
            ),
            Self::MissingImageFormat(name) => write!(
                f,
                "storage image `{name}` needs a `layout(rgba8)`, `layout(rgba16f)` or `layout(r32f)` declaration in its shader"
            ),
            Self::UnsupportedAccess(name) => {
                write!(f, "unsupported storage image access for `{name}`")
            }
            Self::UnsupportedKind(name) => {
                write!(f, "unsupported bind-group entry kind for `{name}`")
            }
            Self::TooMany {
                what,
                count,
                limit_name,
                limit,
            } => write!(f, "{what} ({count}) exceeds device {limit_name} ({limit})"),
        }
    }
}

impl From<Set1Refusal> for String {
    fn from(refusal: Set1Refusal) -> Self {
        refusal.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::Set1Counts;

    /// The check accepts the device limit and refuses counts above it (a dropped increment would pass every count).
    #[test]
    fn storage_image_count_is_refused_at_and_above_the_device_limit() {
        let limits = wgpu::Limits::default();
        let max = limits.max_storage_textures_per_shader_stage;
        let counts = Set1Counts {
            storage_image: max,
            ..Default::default()
        };
        assert!(counts.within(&limits).is_ok());
        let counts = Set1Counts {
            storage_image: max + 1,
            ..Default::default()
        };
        let error = counts.within(&limits).unwrap_err();
        assert!(
            error.to_string().contains("set-1 storage image count"),
            "{error}"
        );
    }
}
