//! 8 KiB GPU-procedural instanced cloud emitter (`clouds_gpu.wgsl` + `clouds_gpu_draw.wgsl`).

use sunrise_render_core::frustum::Frustum;
use sunrise_render_shaderpack::pack_post;

const FLAG_FAST: u32 = 1;
const FLAG_SHOW_UP: u32 = 2;
const FLAG_SHOW_DOWN: u32 = 4;
const FLAG_FRUSTUM_CULL: u32 = 8;

// Indirect layout: 0..16 native DrawIndirect, 16..36 pack DrawIndexedIndirect, 48..60 pack DispatchIndirect.
const INDIRECT_BYTES: u64 = 64;
const PACK_INDIRECT_OFFSET: u64 = 16;
const PACK_DISPATCH_OFFSET: u64 = 48;

const WORKGROUP_SIZE: u32 = 256;
const PACK_EXPAND_WORKGROUP_SIZE: u32 = 64;
const INITIAL_MASK_WORDS: usize = 2048;
const INITIAL_WG_SLOTS: u32 = 512;
const INITIAL_FACES: u32 = 4096;

const MASK_WORD_BYTES: u64 = 4;
const WG_SCAN_SLOT_BYTES: u64 = 4;
const FACE_BYTES: u64 = std::mem::size_of::<crate::clouds::GpuFace>() as u64;
const PACK_FACE_BYTES: u64 = 4 * std::mem::size_of::<super::Vertex>() as u64;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CloudGpuParams {
    frustum: [[f32; 4]; 6],
    offset: [f32; 4],
    uv: [f32; 4],
    dims: [i32; 4],
    counts: [u32; 4],
    limits: [u32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BufferCapacities {
    mask_words: usize,
    wg_scan: u32,
    faces: u32,
    pack_vertices: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DispatchPlan {
    mask_words_capacity: usize,
    total_candidates: u32,
    num_workgroups: u32,
    wg_scan_capacity: u32,
    max_faces: u32,
    faces_capacity: u32,
    pack_vertices_capacity: Option<u32>,
}

fn legal_storage_limit(limits: &wgpu::Limits) -> u64 {
    let align = wgpu::COPY_BUFFER_ALIGNMENT;
    let raw = limits
        .max_buffer_size
        .min(limits.max_storage_buffer_binding_size);
    raw - (raw % align)
}

fn legal_storage_capacity(
    needed: u32,
    current: u32,
    stride: u64,
    storage_limit: u64,
) -> Option<u32> {
    let needed_u64 = u64::from(needed.max(1));
    let needed_bytes = needed_u64.checked_mul(stride)?;
    let align = stride.max(wgpu::COPY_BUFFER_ALIGNMENT);
    let aligned_limit = storage_limit - (storage_limit % align);
    if needed_bytes > aligned_limit {
        return None;
    }
    let max_items = aligned_limit / stride;
    if u64::from(current) >= needed_u64 && u64::from(current) <= max_items {
        return Some(current);
    }
    let grown_bytes = super::upload::legal_buffer_size(needed_bytes, aligned_limit);
    let items = (grown_bytes / stride).max(needed_u64).min(max_items);
    u32::try_from(items).ok()
}

fn plan_dispatch(
    limits: &wgpu::Limits,
    state: &crate::clouds::GpuState,
    mask_words: usize,
    current: BufferCapacities,
    expand_for_pack: bool,
) -> Option<DispatchPlan> {
    if state.radius < 0
        || state.radius > i32::from(i16::MAX)
        || state.width == 0
        || state.height == 0
        || state.width > i32::MAX as u32
        || state.height > i32::MAX as u32
        || u64::from(state.width)
            .checked_mul(u64::from(state.height))
            .is_none_or(|n| n > u64::from(u32::MAX))
    {
        return None;
    }
    let storage_limit = legal_storage_limit(limits);
    if limits.max_uniform_buffer_binding_size < std::mem::size_of::<CloudGpuParams>() as u64
        || storage_limit < INDIRECT_BYTES
    {
        return None;
    }
    let mask_words_u32 = u32::try_from(mask_words.max(1)).ok()?;
    let current_mask = u32::try_from(current.mask_words).ok()?;
    let mask_words_capacity =
        legal_storage_capacity(mask_words_u32, current_mask, MASK_WORD_BYTES, storage_limit)?
            as usize;

    let total_candidates = crate::clouds::checked_manhattan_candidates(state.radius)?;
    let num_workgroups = total_candidates.div_ceil(WORKGROUP_SIZE).max(1);
    if num_workgroups > limits.max_compute_workgroups_per_dimension {
        return None;
    }

    let needed_wg_slots = num_workgroups.checked_add(1)?.max(2);
    let wg_scan_capacity = legal_storage_capacity(
        needed_wg_slots,
        current.wg_scan,
        WG_SCAN_SLOT_BYTES,
        storage_limit,
    )?;

    let inside_layer = state.show_up && state.show_down;
    let max_faces =
        crate::clouds::checked_max_faces_upper_bound(state.radius, state.fast, inside_layer)?;
    let faces_capacity =
        legal_storage_capacity(max_faces, current.faces, FACE_BYTES, storage_limit)?;

    let pack_vertices_capacity = if expand_for_pack {
        let expand_workgroups = max_faces.div_ceil(PACK_EXPAND_WORKGROUP_SIZE);
        if expand_workgroups > limits.max_compute_workgroups_per_dimension {
            return None;
        }
        // Keep `cloud_expand_pack`'s `(face_idx * 4 + vi) * 11` word index within `u32`.
        if u64::from(max_faces).checked_mul(44)? > u64::from(u32::MAX) {
            return None;
        }
        let max_index_quads =
            super::EntityQuadCapacity::from_limits(limits, false).max_index_quads();
        if max_faces > max_index_quads {
            return None;
        }
        Some(legal_storage_capacity(
            max_faces,
            current.pack_vertices.unwrap_or(0),
            PACK_FACE_BYTES,
            storage_limit,
        )?)
    } else {
        None
    };

    Some(DispatchPlan {
        mask_words_capacity,
        total_candidates,
        num_workgroups,
        wg_scan_capacity,
        max_faces,
        faces_capacity,
        pack_vertices_capacity,
    })
}

pub(crate) struct GpuClouds {
    count_pipeline: wgpu::ComputePipeline,
    scan_pipeline: wgpu::ComputePipeline,
    emit_pipeline: wgpu::ComputePipeline,
    expand_pack_pipeline: wgpu::ComputePipeline,
    compute_layout: wgpu::BindGroupLayout,
    pack_expand_layout: wgpu::BindGroupLayout,
    draw_layout: wgpu::BindGroupLayout,
    classic_pipeline: wgpu::RenderPipeline,
    hdr_mark_pipeline: wgpu::RenderPipeline,

    params_buffer: wgpu::Buffer,
    mask_buffer: wgpu::Buffer,
    mask_words_capacity: usize,
    mask_key: Option<(usize, usize, u32, u32)>,
    mask_has_filled: bool,

    wg_scan_buffer: wgpu::Buffer,
    wg_scan_capacity: u32,
    faces_buffer: wgpu::Buffer,
    faces_capacity: u32,
    indirect_buffer: wgpu::Buffer,
    pack_vertices: Option<(wgpu::Buffer, u32)>,

    compute_group: Option<wgpu::BindGroup>,
    draw_group: Option<wgpu::BindGroup>,
    pack_expand_group: Option<wgpu::BindGroup>,

    active: bool,
    pack_expanded: bool,
    pack_index_quads: u32,
}

/// Decide whether GPU clouds should run on an adapter given environment overrides and test opt-in.
pub(super) fn enabled_for_adapter(
    software: bool,
    no_env: bool,
    force_env: bool,
    allow_software: bool,
) -> bool {
    !no_env && (!software || force_env || allow_software)
}

impl GpuClouds {
    /// Construct GPU cloud pipelines when the device supports compute, vertex storage, and indirect draws.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        (frame_format, linear_light): (wgpu::TextureFormat, bool),
        entity_bindings: &wgpu::BindGroupLayout,
        cloud_uniform: &wgpu::Buffer,
    ) -> Option<Self> {
        Self::new_with_software_allowed(
            device,
            adapter,
            (frame_format, linear_light),
            entity_bindings,
            cloud_uniform,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_with_software_allowed(
        device: &wgpu::Device,
        adapter: &wgpu::Adapter,
        (frame_format, linear_light): (wgpu::TextureFormat, bool),
        entity_bindings: &wgpu::BindGroupLayout,
        cloud_uniform: &wgpu::Buffer,
        allow_software: bool,
    ) -> Option<Self> {
        let downlevel = adapter.get_downlevel_capabilities().flags;
        let limits = device.limits();
        let storage_limit = legal_storage_limit(&limits);
        let min_initial = (u64::from(INITIAL_FACES) * FACE_BYTES)
            .max((INITIAL_MASK_WORDS as u64) * MASK_WORD_BYTES)
            .max(u64::from(INITIAL_WG_SLOTS) * WG_SCAN_SLOT_BYTES)
            .max(INDIRECT_BYTES);
        let software = super::is_software(adapter.get_info().device_type);
        let no_env = std::env::var_os("SUNRISE_NO_GPU_CLOUDS").is_some();
        let force_env = std::env::var_os("SUNRISE_GPU_CLOUDS").is_some_and(|v| v != "0");
        if !enabled_for_adapter(software, no_env, force_env, allow_software)
            || !super::animate::SpriteAnimator::compute(adapter, device)
            || !downlevel.contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
            || !downlevel.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION)
            || limits.max_storage_buffers_per_shader_stage < 4
            || limits.max_uniform_buffer_binding_size < std::mem::size_of::<CloudGpuParams>() as u64
            || storage_limit < min_initial
        {
            return None;
        }

        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);

        let storage_entry = |binding, visibility, read_only| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let compute_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU clouds compute layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                storage_entry(1, wgpu::ShaderStages::COMPUTE, true),
                storage_entry(2, wgpu::ShaderStages::COMPUTE, false),
                storage_entry(3, wgpu::ShaderStages::COMPUTE, false),
                storage_entry(4, wgpu::ShaderStages::COMPUTE, false),
            ],
        });
        let pack_expand_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("GPU clouds pack expand layout"),
                entries: &[
                    uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                    storage_entry(3, wgpu::ShaderStages::COMPUTE, false),
                    storage_entry(5, wgpu::ShaderStages::COMPUTE, false),
                    // Read-only indirect buffer so the indirect dispatch never binds it writable.
                    storage_entry(6, wgpu::ShaderStages::COMPUTE, true),
                ],
            });
        let draw_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU clouds draw layout"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX),
                storage_entry(2, wgpu::ShaderStages::VERTEX, true),
            ],
        });

        let compute_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU clouds compute"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../clouds_gpu.wgsl").into()),
        });
        let compute_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU clouds compute pipeline layout"),
                bind_group_layouts: &[Some(&compute_layout)],
                ..Default::default()
            });
        let pack_expand_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU clouds pack expand pipeline layout"),
                bind_group_layouts: &[Some(&pack_expand_layout)],
                ..Default::default()
            });

        let make_compute = |label, layout: &wgpu::PipelineLayout, entry_point| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                module: &compute_module,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let count_pipeline =
            make_compute("GPU clouds count", &compute_pipeline_layout, "cloud_count");
        let scan_pipeline = make_compute("GPU clouds scan", &compute_pipeline_layout, "cloud_scan");
        let emit_pipeline = make_compute("GPU clouds emit", &compute_pipeline_layout, "cloud_emit");
        let expand_pack_pipeline = make_compute(
            "GPU clouds pack expand",
            &pack_expand_pipeline_layout,
            "cloud_expand_pack",
        );

        let draw_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU clouds draw"),
            source: wgpu::ShaderSource::Wgsl(
                (super::entity_shader() + include_str!("../clouds_gpu_draw.wgsl")).into(),
            ),
        });
        let render_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("GPU clouds render layout"),
            bind_group_layouts: &[Some(entity_bindings), Some(&draw_layout)],
            ..Default::default()
        });
        let frame_constants = super::linear_blend::frame_constants(frame_format, linear_light);
        let alpha_blend = wgpu::BlendState::ALPHA_BLENDING;

        let make_render = |label, fragment, depth_write, blend, write_mask| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&render_layout),
                vertex: wgpu::VertexState {
                    module: &draw_shader,
                    entry_point: Some("vs_cloud_gpu_plain"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(depth_write),
                    depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &draw_shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &frame_constants,
                        ..Default::default()
                    },
                    targets: &[Some(wgpu::ColorTargetState {
                        format: frame_format,
                        blend: Some(blend),
                        write_mask,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let classic_pipeline = make_render(
            "GPU clouds",
            "fs_cloud_plain",
            true,
            alpha_blend,
            wgpu::ColorWrites::ALL,
        );
        let hdr_mark_pipeline = make_render(
            "GPU HDR cloud mark",
            "fs_hdr_cloud_mark_plain",
            false,
            wgpu::BlendState::REPLACE,
            wgpu::ColorWrites::ALPHA,
        );

        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds params"),
            size: std::mem::size_of::<CloudGpuParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // 256×256 1-bit occupancy mask = 8 KiB (2048 u32 words).
        let mask_buffer = Self::make_mask_buffer(device, INITIAL_MASK_WORDS);
        let wg_scan_buffer = Self::make_wg_scan_buffer(device, INITIAL_WG_SLOTS);
        let faces_buffer = Self::make_faces_buffer(device, INITIAL_FACES);
        let indirect_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds indirect"),
            size: INDIRECT_BYTES,
            // COPY_SRC: the tests read the emitted face count back.
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        let compute_group = Some(Self::bind_compute(
            device,
            &compute_layout,
            &params_buffer,
            &mask_buffer,
            &wg_scan_buffer,
            &faces_buffer,
            &indirect_buffer,
        ));
        let draw_group = Some(Self::bind_draw(
            device,
            &draw_layout,
            cloud_uniform,
            &faces_buffer,
        ));

        let internal_err = pollster::block_on(internal.pop());
        if let Some(e) = internal_err.or(pollster::block_on(validation.pop())) {
            log::warn!("Sunrise renderer: falling back to CPU cloud mesh ({e})");
            return None;
        }

        Some(Self {
            count_pipeline,
            scan_pipeline,
            emit_pipeline,
            expand_pack_pipeline,
            compute_layout,
            pack_expand_layout,
            draw_layout,
            classic_pipeline,
            hdr_mark_pipeline,
            params_buffer,
            mask_buffer,
            mask_words_capacity: INITIAL_MASK_WORDS,
            mask_key: None,
            mask_has_filled: false,
            wg_scan_buffer,
            wg_scan_capacity: INITIAL_WG_SLOTS,
            faces_buffer,
            faces_capacity: INITIAL_FACES,
            indirect_buffer,
            pack_vertices: None,
            compute_group,
            draw_group,
            pack_expand_group: None,
            active: false,
            pack_expanded: false,
            pack_index_quads: 0,
        })
    }

    fn make_mask_buffer(device: &wgpu::Device, words: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds occupancy mask"),
            size: (words.max(1) as u64) * MASK_WORD_BYTES,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn make_wg_scan_buffer(device: &wgpu::Device, slots: u32) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds workgroup scan"),
            size: u64::from(slots.max(2)) * WG_SCAN_SLOT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }

    fn make_faces_buffer(device: &wgpu::Device, faces: u32) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds faces"),
            size: u64::from(faces.max(1)) * FACE_BYTES,
            // COPY_SRC: the tests read the emitted faces back.
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn make_pack_vertices_buffer(device: &wgpu::Device, faces: u32) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU clouds pack vertices"),
            size: u64::from(faces.max(1)) * PACK_FACE_BYTES,
            // COPY_SRC: the tests read the expanded vertices back.
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn replace_mask_buffer(&mut self, device: &wgpu::Device, words: usize) {
        self.mask_words_capacity = words;
        self.mask_buffer = Self::make_mask_buffer(device, words);
        self.compute_group = None;
        self.mask_key = None;
    }

    fn replace_wg_scan_buffer(&mut self, device: &wgpu::Device, slots: u32) {
        self.wg_scan_capacity = slots;
        self.wg_scan_buffer = Self::make_wg_scan_buffer(device, slots);
        self.compute_group = None;
    }

    fn replace_faces_buffer(&mut self, device: &wgpu::Device, faces: u32) {
        self.faces_capacity = faces;
        self.faces_buffer = Self::make_faces_buffer(device, faces);
        self.compute_group = None;
        self.draw_group = None;
        self.pack_expand_group = None;
    }

    fn replace_pack_vertices_buffer(&mut self, device: &wgpu::Device, faces: u32) {
        self.pack_vertices = Some((Self::make_pack_vertices_buffer(device, faces), faces));
        self.pack_expand_group = None;
    }

    fn bind_compute(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        params: &wgpu::Buffer,
        mask: &wgpu::Buffer,
        wg_scan: &wgpu::Buffer,
        faces: &wgpu::Buffer,
        indirect: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU clouds compute"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: mask.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wg_scan.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: faces.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: indirect.as_entire_binding(),
                },
            ],
        })
    }

    fn bind_draw(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        cloud_uniform: &wgpu::Buffer,
        faces: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU clouds draw"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: cloud_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: faces.as_entire_binding(),
                },
            ],
        })
    }

    fn bind_pack_expand(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        params: &wgpu::Buffer,
        faces: &wgpu::Buffer,
        indirect: &wgpu::Buffer,
        pack_vertices: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU clouds pack expand"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: faces.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: indirect.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: pack_vertices.as_entire_binding(),
                },
            ],
        })
    }

    /// The `@group(1)` bind group layout shared with `Oit`'s GPU cloud pipelines.
    pub(crate) fn draw_layout(&self) -> &wgpu::BindGroupLayout {
        &self.draw_layout
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }

    /// Quad count that the shared quad index buffer must cover for `gbuffers_clouds` indexed indirect draws.
    pub(crate) fn pack_index_quads(&self) -> u32 {
        self.pack_index_quads
    }

    pub(crate) fn clear(&mut self) {
        self.active = false;
        self.pack_expanded = false;
        self.pack_index_quads = 0;
    }

    /// Release the shader-pack expansion buffer and its bind group when a shader pack unloads.
    pub(crate) fn release_pack_buffers(&mut self) {
        self.pack_vertices = None;
        self.pack_expand_group = None;
        self.pack_expanded = false;
        self.pack_index_quads = 0;
    }

    /// Upload the occupancy mask if changed, validate limits, and dispatch the Manhattan-ring emitter.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare_and_dispatch(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        cloud_uniform: &wgpu::Buffer,
        input: &crate::clouds::Input<'_>,
        frustum: &Frustum,
        expand_for_pack: bool,
    ) -> bool {
        let limits = device.limits();
        self.prepare_and_dispatch_with_limits(
            device,
            &limits,
            encoder,
            uploads,
            cloud_uniform,
            input,
            frustum,
            expand_for_pack,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_and_dispatch_with_limits(
        &mut self,
        device: &wgpu::Device,
        limits: &wgpu::Limits,
        encoder: &mut wgpu::CommandEncoder,
        uploads: &mut super::upload::Uploads,
        cloud_uniform: &wgpu::Buffer,
        input: &crate::clouds::Input<'_>,
        frustum: &Frustum,
        expand_for_pack: bool,
    ) -> bool {
        self.active = false;
        self.pack_expanded = false;
        self.pack_index_quads = 0;

        let (w, h, cells) = input.texture;
        if *w == 0 || *h == 0 || cells.is_empty() {
            return true;
        }
        let (state, uniform) = input.gpu_state();
        let key = (cells.as_ptr() as usize, cells.len(), *w, *h);
        if state.radius < 0 || (self.mask_key == Some(key) && !self.mask_has_filled) {
            uploads.buffer(encoder, cloud_uniform, 0, bytemuck::bytes_of(&uniform));
            return true;
        }

        let Some(total_cells) = (*w as usize).checked_mul(*h as usize) else {
            return false;
        };
        if cells.len() < total_cells {
            return false;
        }
        let mask_words_needed = total_cells.div_ceil(32).max(1);
        let current = BufferCapacities {
            mask_words: self.mask_words_capacity,
            wg_scan: self.wg_scan_capacity,
            faces: self.faces_capacity,
            pack_vertices: self.pack_vertices.as_ref().map(|(_, cap)| *cap),
        };
        let Some(plan) = plan_dispatch(limits, &state, mask_words_needed, current, expand_for_pack)
        else {
            return false;
        };

        if self.mask_key != Some(key) || plan.mask_words_capacity != self.mask_words_capacity {
            let (words, filled_count) = crate::clouds::pack_occupancy_bits(*w, *h, cells);
            if filled_count == 0 {
                uploads.buffer(encoder, cloud_uniform, 0, bytemuck::bytes_of(&uniform));
                self.mask_key = Some(key);
                self.mask_has_filled = false;
                return true;
            }
            if plan.mask_words_capacity != self.mask_words_capacity {
                self.replace_mask_buffer(device, plan.mask_words_capacity);
            }
            uploads.buffer(encoder, &self.mask_buffer, 0, bytemuck::cast_slice(&words));
            self.mask_key = Some(key);
            self.mask_has_filled = true;
        }

        uploads.buffer(encoder, cloud_uniform, 0, bytemuck::bytes_of(&uniform));

        if plan.wg_scan_capacity != self.wg_scan_capacity {
            self.replace_wg_scan_buffer(device, plan.wg_scan_capacity);
        }
        if plan.faces_capacity != self.faces_capacity {
            self.replace_faces_buffer(device, plan.faces_capacity);
        }
        if let Some(pack_cap) = plan.pack_vertices_capacity
            && self
                .pack_vertices
                .as_ref()
                .is_none_or(|(_, cap)| *cap != pack_cap)
        {
            self.replace_pack_vertices_buffer(device, pack_cap);
        }

        let compute_group = self.compute_group.get_or_insert_with(|| {
            Self::bind_compute(
                device,
                &self.compute_layout,
                &self.params_buffer,
                &self.mask_buffer,
                &self.wg_scan_buffer,
                &self.faces_buffer,
                &self.indirect_buffer,
            )
        });
        self.draw_group.get_or_insert_with(|| {
            Self::bind_draw(device, &self.draw_layout, cloud_uniform, &self.faces_buffer)
        });
        let pack_group = if expand_for_pack {
            let Some((buf, _)) = &self.pack_vertices else {
                return false;
            };
            Some(self.pack_expand_group.get_or_insert_with(|| {
                Self::bind_pack_expand(
                    device,
                    &self.pack_expand_layout,
                    &self.params_buffer,
                    &self.faces_buffer,
                    &self.indirect_buffer,
                    buf,
                )
            }))
        } else {
            None
        };

        let mut flags = 0u32;
        if state.fast {
            flags |= FLAG_FAST;
        }
        if state.show_up {
            flags |= FLAG_SHOW_UP;
        }
        if state.show_down {
            flags |= FLAG_SHOW_DOWN;
        }
        // Leave shader-pack clouds unculled in case `gbuffers_clouds.vsh` displaces vertices.
        if !expand_for_pack {
            flags |= FLAG_FRUSTUM_CULL;
        }

        let face_limit = match (expand_for_pack, &self.pack_vertices) {
            (true, Some((_, cap))) => self.faces_capacity.min(*cap).min(plan.max_faces),
            _ => self.faces_capacity.min(plan.max_faces),
        };
        let off = uniform.offset();
        let params = CloudGpuParams {
            frustum: frustum.planes().map(|p| p.to_array()),
            offset: [off[0], off[1], off[2], 0.0],
            uv: [input.uv[0], input.uv[1], 0.0, 0.0],
            dims: [
                state.origin_x,
                state.origin_z,
                state.width as i32,
                state.height as i32,
            ],
            counts: [
                state.radius as u32,
                plan.total_candidates,
                plan.num_workgroups,
                flags,
            ],
            limits: [face_limit, 0, 0, 0],
        };
        uploads.buffer(encoder, &self.params_buffer, 0, bytemuck::bytes_of(&params));

        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU clouds"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &*compute_group, &[]);
            pass.set_pipeline(&self.count_pipeline);
            pass.dispatch_workgroups(plan.num_workgroups, 1, 1);

            pass.set_pipeline(&self.scan_pipeline);
            pass.dispatch_workgroups(1, 1, 1);

            pass.set_pipeline(&self.emit_pipeline);
            pass.dispatch_workgroups(plan.num_workgroups, 1, 1);

            if let Some(pack_group) = pack_group {
                pass.set_pipeline(&self.expand_pack_pipeline);
                pass.set_bind_group(0, &*pack_group, &[]);
                pass.dispatch_workgroups_indirect(&self.indirect_buffer, PACK_DISPATCH_OFFSET);
            }
        }

        self.active = true;
        self.pack_expanded = expand_for_pack;
        self.pack_index_quads = if expand_for_pack { plan.max_faces } else { 0 };
        true
    }

    pub(crate) fn draw_classic(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        entity_group: &wgpu::BindGroup,
    ) {
        let Some(draw_group) = self.draw_group.as_ref().filter(|_| self.active) else {
            return;
        };
        pass.set_pipeline(&self.classic_pipeline);
        pass.set_bind_group(0, entity_group, &[]);
        pass.set_bind_group(1, draw_group, &[]);
        pass.draw_indirect(&self.indirect_buffer, 0);
    }

    pub(crate) fn draw_hdr_mark(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        entity_group: &wgpu::BindGroup,
    ) {
        let Some(draw_group) = self.draw_group.as_ref().filter(|_| self.active) else {
            return;
        };
        pass.set_pipeline(&self.hdr_mark_pipeline);
        pass.set_bind_group(0, entity_group, &[]);
        pass.set_bind_group(1, draw_group, &[]);
        pass.draw_indirect(&self.indirect_buffer, 0);
    }

    pub(crate) fn draw_oit(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        entity_group: &wgpu::BindGroup,
    ) {
        let Some(draw_group) = self.draw_group.as_ref().filter(|_| self.active) else {
            return;
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, entity_group, &[]);
        pass.set_bind_group(1, draw_group, &[]);
        pass.draw_indirect(&self.indirect_buffer, 0);
    }

    pub(crate) fn pack_clouds(
        &self,
        cloud_group: &wgpu::BindGroup,
        indices: &wgpu::Buffer,
    ) -> Option<pack_post::Clouds> {
        if !self.active || !self.pack_expanded {
            return None;
        }
        let (vertices, _) = self.pack_vertices.as_ref()?;
        Some(pack_post::Clouds {
            vertices: vertices.clone(),
            group: cloud_group.clone(),
            indices: indices.clone(),
            quads: 0,
            indirect: Some((self.indirect_buffer.clone(), PACK_INDIRECT_OFFSET)),
        })
    }
}

#[cfg(test)]
#[path = "clouds_gpu_tests.rs"]
mod tests;
