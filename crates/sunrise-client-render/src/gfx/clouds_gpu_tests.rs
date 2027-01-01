//! GPU cloud sizing, vanilla 26.3 parity, OIT/HDR/PackPost parity, and state-transition tests.
use super::{
    BufferCapacities, CloudGpuParams, FACE_BYTES, GpuClouds, INDIRECT_BYTES, MASK_WORD_BYTES,
    PACK_EXPAND_WORKGROUP_SIZE, PACK_FACE_BYTES, PACK_INDIRECT_OFFSET, WG_SCAN_SLOT_BYTES,
    WORKGROUP_SIZE, enabled_for_adapter, plan_dispatch,
};
use crate::clouds::{self, CLOUD_FACE_FLAT_DOWN, CLOUD_FACE_FLAT_UP, CLOUD_HEIGHT, GpuFace, Input};
use crate::gfx::pack_post::PackPostExt;
use crate::gfx::{Globals, Vertex, entity_draw::ENTITY_ATTRIBUTES, test_gpu};
use bytemuck::Zeroable;
use glam::{DVec3, Mat4};
use sunrise_render_core::frustum::{Frustum, frustum_planes_from_view_proj};
use wgpu::util::DeviceExt;

const SIZE: u32 = 96;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

fn make_square_texture() -> (u32, u32, Vec<bool>) {
    let (w, h) = (24u32, 24u32);
    let cells = (0..w * h)
        .map(|i| {
            let (x, z) = (i % w, i / w);
            (x + z) % 2 == 0 || x % 5 == 0 || z % 7 == 3
        })
        .collect();
    (w, h, cells)
}

fn make_wide_texture() -> (u32, u32, Vec<bool>) {
    let (w, h) = (32u32, 24u32);
    let cells = (0..w * h)
        .map(|i| {
            let (x, z) = (i % w, i / w);
            (x + z) % 2 == 0 || x % 5 == 0 || z % 7 == 3
        })
        .collect();
    (w, h, cells)
}

fn make_tall_inner_texture() -> (u32, u32, Vec<bool>) {
    let (w, h) = (24u32, 32u32);
    let cells = (0..w * h)
        .map(|i| {
            let (x, z) = (i % w, i / w);
            x > 0 && x + 1 < w && ((x + z) % 2 == 0 || x % 5 == 0 || z % 7 == 3)
        })
        .collect();
    (w, h, cells)
}

fn decode_vanilla_pack_faces(input: &Input<'_>) -> Vec<GpuFace> {
    let raw = clouds::pack::faces(input);
    let mut out = Vec::new();
    for chunk in raw.as_chunks::<3>().0 {
        let flags = chunk[2] as i8 as u8;
        let dx = (chunk[0] << 1) | i32::from((flags >> 7) & 1);
        let dz = (chunk[1] << 1) | i32::from((flags >> 6) & 1);
        if input.fast {
            out.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_DOWN));
            out.push(GpuFace::pack(dx, dz, CLOUD_FACE_FLAT_UP));
        } else {
            let dir = u32::from(flags & 7);
            let inside = (flags & 16) != 0;
            out.push(GpuFace::pack(dx, dz, if inside { 6 + dir } else { dir }));
        }
    }
    out
}

fn read_buffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffer: &wgpu::Buffer,
    len: u64,
) -> Vec<u8> {
    if len == 0 {
        return Vec::new();
    }
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: len,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, len);
    queue.submit([encoder.finish()]);
    staging.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    staging.slice(..).get_mapped_range().unwrap().to_vec()
}

fn read_texture_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
    bpp: u32,
) -> Vec<u8> {
    let row = width * bpp;
    let pitch = row.div_ceil(256) * 256;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(pitch * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    staging.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = staging.slice(..).get_mapped_range().unwrap();
    mapped
        .chunks_exact(pitch as usize)
        .flat_map(|r| r[..row as usize].to_vec())
        .collect()
}

fn entity_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    globals: &Globals,
) -> wgpu::BindGroup {
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::bytes_of(globals),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let white = device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        Default::default(),
        &[255; 4],
    );
    let view = white.create_view(&Default::default());
    let sampler = device.create_sampler(&Default::default());
    let entries: Vec<_> = (0..8)
        .map(|binding| wgpu::BindGroupEntry {
            binding,
            resource: match binding {
                0 => uniform.as_entire_binding(),
                b if b % 2 == 0 => wgpu::BindingResource::Sampler(&sampler),
                _ => wgpu::BindingResource::TextureView(&view),
            },
        })
        // The entity shader's map pages follow its own eight (map_pages.rs).
        .chain(crate::gfx::map_pages::bindings(
            [&view; crate::hud::MAP_PAGE_COUNT],
        ))
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

fn cpu_cloud_pipeline(
    device: &wgpu::Device,
    entity: &wgpu::BindGroupLayout,
    cloud: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    fragment: &str,
    depth_write: bool,
    blend: wgpu::BlendState,
    write_mask: wgpu::ColorWrites,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None,
        source: wgpu::ShaderSource::Wgsl(crate::gfx::entity_draw::entity_shader().into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(entity), Some(cloud)],
        ..Default::default()
    });
    let constants = crate::gfx::linear_blend::frame_constants(format, false);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_cloud_plain"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &ENTITY_ATTRIBUTES,
            })],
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
            module: &module,
            entry_point: Some(fragment),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &constants,
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn target(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    })
}

fn begin_pass(
    encoder: &mut wgpu::CommandEncoder,
    color: &wgpu::TextureView,
    depth: &wgpu::TextureView,
    clear: wgpu::Color,
) -> wgpu::RenderPass<'static> {
    encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        })
        .forget_lifetime()
}

fn make_cloud_uniform_and_layouts(
    device: &wgpu::Device,
) -> (
    wgpu::BindGroupLayout,
    wgpu::BindGroupLayout,
    wgpu::Buffer,
    wgpu::BindGroup,
) {
    let entity_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &crate::gfx::entity_draw::entity_binding_entries(),
    });
    let cloud_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let cloud_uniform = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: std::mem::size_of::<clouds::Uniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let cloud_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &cloud_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: cloud_uniform.as_entire_binding(),
        }],
    });
    (entity_layout, cloud_layout, cloud_uniform, cloud_group)
}

#[test]
fn plan_dispatch_enforces_every_buffer_alignment_and_dispatch_limit() {
    let state = clouds::GpuState {
        origin_x: 0,
        origin_z: 0,
        width: 256,
        height: 256,
        radius: clouds::radius_cells(32),
        fast: false,
        show_up: true,
        show_down: true,
    };
    let current = BufferCapacities {
        mask_words: 2048,
        wg_scan: 512,
        faces: 4096,
        pack_vertices: None,
    };
    let base = wgpu::Limits::default();
    let ok = plan_dispatch(&base, &state, 2048, current, true).expect("default limits pass");
    assert_eq!(
        ok.num_workgroups,
        clouds::manhattan_candidates(state.radius).div_ceil(WORKGROUP_SIZE)
    );
    assert!(ok.faces_capacity >= ok.max_faces);
    assert!(ok.pack_vertices_capacity.unwrap() >= ok.max_faces);

    // Mask buffer checked against both max_storage_buffer_binding_size and max_buffer_size with alignment.
    let mask_words = 1025usize;
    let mask_bytes = (mask_words as u64) * MASK_WORD_BYTES;
    let small_state = clouds::GpuState { radius: 2, ..state };
    let small_cur = BufferCapacities {
        mask_words: 16,
        wg_scan: 2,
        faces: 16,
        pack_vertices: None,
    };
    let mut lim = base.clone();
    lim.max_storage_buffer_binding_size = mask_bytes - 1;
    assert_eq!(
        plan_dispatch(&lim, &small_state, mask_words, small_cur, false),
        None
    );

    let mut lim = base.clone();
    lim.max_buffer_size = mask_bytes - 1;
    assert_eq!(
        plan_dispatch(&lim, &small_state, mask_words, small_cur, false),
        None
    );

    // Non-4-aligned limit rounds down to COPY_BUFFER_ALIGNMENT, rejecting bytes that only fit unaligned.
    let mut lim = base.clone();
    lim.max_buffer_size = mask_bytes - 1;
    lim.max_storage_buffer_binding_size = mask_bytes + 3;
    assert_eq!(
        plan_dispatch(&lim, &small_state, mask_words, small_cur, false),
        None
    );

    // Non-power-of-two limit clamps grown mask capacity without rounding past max_buffer_size.
    let npot_mask_limit = mask_bytes + 123;
    let mut lim = base.clone();
    lim.max_buffer_size = npot_mask_limit;
    lim.max_storage_buffer_binding_size = npot_mask_limit;
    let clamped = plan_dispatch(&lim, &small_state, mask_words, small_cur, false)
        .expect("non-power-of-two limit clamps cleanly");
    assert!(clamped.mask_words_capacity >= mask_words);
    assert!((clamped.mask_words_capacity as u64) * MASK_WORD_BYTES <= npot_mask_limit);
    assert_eq!(
        ((clamped.mask_words_capacity as u64) * MASK_WORD_BYTES) % 4,
        0
    );

    // Faces buffer checked against both max_buffer_size and max_storage_buffer_binding_size with 8-byte stride.
    let faces_bytes = u64::from(ok.max_faces) * FACE_BYTES;
    let mut lim = base.clone();
    lim.max_buffer_size = faces_bytes - 1;
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, false), None);
    let mut lim = base.clone();
    lim.max_storage_buffer_binding_size = faces_bytes - 1;
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, false), None);
    let npot_faces = faces_bytes + 13;
    let mut lim = base.clone();
    lim.max_buffer_size = npot_faces;
    lim.max_storage_buffer_binding_size = npot_faces;
    let clamped = plan_dispatch(&lim, &state, 2048, current, false).expect("clamped faces fit");
    assert!(clamped.faces_capacity >= ok.max_faces);
    assert!(u64::from(clamped.faces_capacity) * FACE_BYTES <= npot_faces);

    // Workgroup scan buffer checked against storage/buffer limits.
    let wg_bytes = u64::from(ok.num_workgroups + 1) * WG_SCAN_SLOT_BYTES;
    let mut lim = base.clone();
    lim.max_buffer_size = wg_bytes - 1;
    assert_eq!(plan_dispatch(&lim, &state, 1, small_cur, false), None);

    // 256-thread candidate dispatch limit rejects oversized candidate workgroups.
    let mut lim = base.clone();
    lim.max_compute_workgroups_per_dimension = ok.num_workgroups - 1;
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, false), None);

    // 64-thread pack expansion indirect dispatch limit triggers even when 256-thread candidate dispatch fits.
    let expand_wgs = ok.max_faces.div_ceil(PACK_EXPAND_WORKGROUP_SIZE);
    assert!(expand_wgs > ok.num_workgroups);
    let mut lim = base.clone();
    lim.max_compute_workgroups_per_dimension = expand_wgs - 1;
    assert!(plan_dispatch(&lim, &state, 2048, current, false).is_some());
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, true), None);

    // Pack vertex buffer (4 vertices * 44 bytes = 176 B/face) checks both buffer and storage limits + stride alignment.
    let pack_bytes = u64::from(ok.max_faces) * PACK_FACE_BYTES;
    let mut lim = base.clone();
    lim.max_buffer_size = pack_bytes - 1;
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, true), None);
    let mut lim = base.clone();
    lim.max_storage_buffer_binding_size = pack_bytes - 1;
    assert_eq!(plan_dispatch(&lim, &state, 2048, current, true), None);
    let npot_pack = pack_bytes + 55;
    let mut lim = base.clone();
    lim.max_buffer_size = npot_pack;
    lim.max_storage_buffer_binding_size = npot_pack;
    let clamped = plan_dispatch(&lim, &state, 2048, current, true).expect("clamped pack fits");
    let pack_cap = clamped.pack_vertices_capacity.unwrap();
    assert!(pack_cap >= ok.max_faces);
    assert!(u64::from(pack_cap) * PACK_FACE_BYTES <= npot_pack);

    // Uniform buffer limit, indirect limit, and out-of-range radius reject cleanly.
    let mut lim = base.clone();
    lim.max_uniform_buffer_binding_size = (std::mem::size_of::<CloudGpuParams>() as u64) - 1;
    assert_eq!(plan_dispatch(&lim, &small_state, 1, small_cur, false), None);
    let mut lim = base.clone();
    lim.max_buffer_size = INDIRECT_BYTES - 1;
    assert_eq!(plan_dispatch(&lim, &small_state, 1, small_cur, false), None);
    let huge_radius = clouds::GpuState {
        radius: i32::from(i16::MAX) + 1,
        ..state
    };
    assert_eq!(
        plan_dispatch(&base, &huge_radius, 1, small_cur, false),
        None
    );
    let zero_w = clouds::GpuState {
        width: 0,
        ..small_state
    };
    assert_eq!(plan_dispatch(&base, &zero_w, 1, small_cur, false), None);
    let overflow_tex = clouds::GpuState {
        width: 1 << 17,
        height: 1 << 16,
        ..small_state
    };
    assert_eq!(
        plan_dispatch(&base, &overflow_tex, 1, small_cur, false),
        None
    );
}

#[test]
#[ignore = "daily"]
fn gpu_clouds_emit_and_draw_vanillas_mesh() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = test_gpu::optional_device_with(&adapter, &Default::default())
    else {
        return;
    };
    let (entity_layout, cloud_layout, cloud_uniform, cloud_group) =
        make_cloud_uniform_and_layouts(&device);
    let Some(mut gpu) = GpuClouds::new_with_software_allowed(
        &device,
        &adapter,
        (FORMAT, false),
        &entity_layout,
        &cloud_uniform,
        true,
    ) else {
        test_gpu::skip_or_fail(format_args!(
            "GPU clouds need compute, vertex storage and indirect draws on {:?}",
            adapter.get_info()
        ));
        return;
    };
    let Some(mut gpu_hdr) = GpuClouds::new_with_software_allowed(
        &device,
        &adapter,
        (HDR_FORMAT, false),
        &entity_layout,
        &cloud_uniform,
        true,
    ) else {
        return;
    };
    let cpu_classic = cpu_cloud_pipeline(
        &device,
        &entity_layout,
        &cloud_layout,
        FORMAT,
        "fs_cloud_plain",
        true,
        wgpu::BlendState::ALPHA_BLENDING,
        wgpu::ColorWrites::ALL,
    );
    let cpu_hdr_classic = cpu_cloud_pipeline(
        &device,
        &entity_layout,
        &cloud_layout,
        HDR_FORMAT,
        "fs_cloud_plain",
        true,
        wgpu::BlendState::ALPHA_BLENDING,
        wgpu::ColorWrites::ALL,
    );
    let cpu_hdr_mark = cpu_cloud_pipeline(
        &device,
        &entity_layout,
        &cloud_layout,
        HDR_FORMAT,
        "fs_hdr_cloud_mark_plain",
        false,
        wgpu::BlendState::REPLACE,
        wgpu::ColorWrites::ALPHA,
    );
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let id_frustum = Frustum::from_planes(frustum_planes_from_view_proj(Mat4::IDENTITY));

    // Verify GPU faces directly against vanilla 26.3's `clouds::pack::faces` for square, wide, and tall-inner textures.
    let vanilla_textures: [(&str, (u32, u32, Vec<bool>)); 4] = [
        ("java_wide_6x4", {
            let mut f = vec![false; 24];
            for [x, y] in [[1, 0], [2, 0], [5, 1], [0, 2], [3, 3], [4, 3]] {
                f[y * 6 + x] = true;
            }
            (6, 4, f)
        }),
        ("java_tall_inner_4x6", {
            let mut f = vec![false; 24];
            for [x, y] in [[1, 0], [2, 1], [1, 3], [2, 5]] {
                f[y * 4 + x] = true;
            }
            (4, 6, f)
        }),
        ("java_square_4x4", {
            let mut f = vec![false; 16];
            for [x, y] in [[0, 1], [3, 2]] {
                f[y * 4 + x] = true;
            }
            (4, 4, f)
        }),
        (
            "java_wrap_4x2",
            (
                4,
                2,
                vec![false, true, true, false, false, false, false, false],
            ),
        ),
    ];
    for (tex_name, tex) in &vanilla_textures {
        assert_eq!(
            clouds::outside_image(tex),
            None,
            "{tex_name} valid in vanilla"
        );
        for &(fast, range, cam, time, partial, height) in &[
            (false, 1, [37.25, 200.5, -5.5], 12345i64, 0.37, CLOUD_HEIGHT),
            (true, 1, [-3.75, 194.0, 30.125], 0, 0.0, CLOUD_HEIGHT),
            (false, 2, [0.5, 150.25, 0.5], 999_999, 0.99, CLOUD_HEIGHT),
            (false, 1, [11.999, 196.33, 23.5], 400, 0.5, CLOUD_HEIGHT),
            (
                false,
                3,
                [0.0, f64::from(CLOUD_HEIGHT) - 5.0, -3.960_000_038_146_972_7],
                0,
                0.0,
                CLOUD_HEIGHT,
            ),
            (false, 2, [0.5, 150.25, 0.5], 999_999, 0.99, 250.0),
        ] {
            let input = Input {
                texture: tex,
                uv: [0.25, 0.75],
                camera: DVec3::from_array(cam),
                time,
                partial_tick: partial,
                range,
                fast,
                color: [1.0, 1.0, 1.0, 0.8],
                height,
            };
            let expected = decode_vanilla_pack_faces(&input);
            let mut encoder = device.create_command_encoder(&Default::default());
            assert!(gpu.prepare_and_dispatch(
                &device,
                &mut encoder,
                &mut uploads,
                &cloud_uniform,
                &input,
                &id_frustum,
                true,
            ));
            uploads.finish(&encoder);
            queue.submit([encoder.finish()]);
            let indirect = read_buffer(&device, &queue, &gpu.indirect_buffer, INDIRECT_BYTES);
            let count = u32::from_le_bytes(indirect[4..8].try_into().unwrap());
            let emitted: Vec<GpuFace> = bytemuck::pod_collect_to_vec(&read_buffer(
                &device,
                &queue,
                &gpu.faces_buffer,
                u64::from(count) * FACE_BYTES,
            ));
            assert_eq!(
                emitted, expected,
                "{tex_name} fast={fast} range={range} cam={cam:?}: GPU faces differ from vanilla 26.3"
            );
        }
    }

    // Rectangular + boundary-sweep + multi-block range-128 scan parity for classic and HDR mark passes.
    let shapes = [
        ("square", make_square_texture()),
        ("wide", make_wide_texture()),
        ("tall_inner", make_tall_inner_texture()),
    ];
    let sky = [128u8, 179, 255, 255];
    let mut drawn = 0usize;
    let mut hdr_marked = 0usize;
    for (shape_name, texture) in &shapes {
        assert_eq!(clouds::outside_image(texture), None, "{shape_name}");
        let configs: &[(DVec3, i32, bool, f32, f32)] = &[
            (DVec3::new(-5000.3, 120.0, -3210.7), 6, false, 0.0, -30.0),
            (
                DVec3::new(15.2, f64::from(CLOUD_HEIGHT), 27.8),
                4,
                false,
                135.0,
                5.0,
            ),
            (
                DVec3::new(15.2, f64::from(CLOUD_HEIGHT) + 0.05, 27.8),
                4,
                false,
                40.0,
                2.0,
            ),
            (
                DVec3::new(99_999.7, f64::from(CLOUD_HEIGHT) + 2.0, -44.1),
                8,
                false,
                250.0,
                10.0,
            ),
            (
                DVec3::new(15.2, f64::from(CLOUD_HEIGHT) + 3.95, 27.8),
                4,
                false,
                180.0,
                -2.0,
            ),
            (
                DVec3::new(15.2, f64::from(CLOUD_HEIGHT) + 4.0, 27.8),
                4,
                false,
                90.0,
                45.0,
            ),
            (
                DVec3::new(15.2, f64::from(CLOUD_HEIGHT) + 4.05, 27.8),
                4,
                false,
                90.0,
                45.0,
            ),
            (DVec3::new(400.0, 260.0, 800.0), 32, true, 250.0, 80.0),
            (DVec3::new(-77.0, 150.0, 13.0), 128, false, 0.0, -30.0),
        ];
        for &(camera, range, fast, yaw, pitch) in configs {
            // Range 128 only needs one shape to exercise chained scan without slowing lavapipe.
            if range == 128 && *shape_name != "wide" {
                continue;
            }
            let input = Input {
                texture,
                uv: [0.375, 0.625],
                camera,
                time: 123_456,
                partial_tick: 0.75,
                range,
                fast,
                color: [0.95, 0.9, 0.85, 0.8],
                height: CLOUD_HEIGHT,
            };
            let label = format!("{shape_name} cam={camera} range={range} fast={fast}");
            let view = crate::gfx::View::screen(yaw, pitch, 70.0, 1.0, 4096.0);
            let view_proj = view.view_proj(Mat4::IDENTITY);
            let frustum = Frustum::from_planes(frustum_planes_from_view_proj(view_proj));

            for (cull, expand_for_pack) in [(Some(&frustum), false), (None, true)] {
                let expected = clouds::reference_gpu_faces(&input, cull);
                let mut encoder = device.create_command_encoder(&Default::default());
                assert!(gpu.prepare_and_dispatch(
                    &device,
                    &mut encoder,
                    &mut uploads,
                    &cloud_uniform,
                    &input,
                    &frustum,
                    expand_for_pack,
                ));
                uploads.finish(&encoder);
                queue.submit([encoder.finish()]);
                let indirect = read_buffer(&device, &queue, &gpu.indirect_buffer, INDIRECT_BYTES);
                let count = u32::from_le_bytes(indirect[4..8].try_into().unwrap());
                let emitted: Vec<GpuFace> = bytemuck::pod_collect_to_vec(&read_buffer(
                    &device,
                    &queue,
                    &gpu.faces_buffer,
                    u64::from(count) * FACE_BYTES,
                ));
                assert_eq!(emitted, expected, "{label} culled={}", cull.is_some());
                if expand_for_pack {
                    let pack_args: [u32; 5] = bytemuck::pod_read_unaligned(
                        &indirect
                            [PACK_INDIRECT_OFFSET as usize..PACK_INDIRECT_OFFSET as usize + 20],
                    );
                    assert_eq!(
                        pack_args,
                        [count * 6, 1, 0, 0, 0],
                        "{label} indexed indirect args"
                    );
                    let want: Vec<Vertex> =
                        expected.iter().flat_map(|f| f.vertices(input.uv)).collect();
                    let (buffer, _) = gpu.pack_vertices.as_ref().expect("pack vertices");
                    let got = read_buffer(
                        &device,
                        &queue,
                        buffer,
                        (want.len() * std::mem::size_of::<Vertex>()) as u64,
                    );
                    assert!(
                        got == bytemuck::cast_slice::<_, u8>(&want),
                        "{label}: pack 4-vertex quads differ"
                    );
                }
            }

            let mut globals = Globals::zeroed();
            globals.view_proj = view_proj.to_cols_array_2d();
            globals.fog_ends = [0.0, range as f32 * 16.0 * 0.8, 0.0, 0.0];
            let entity = entity_group(&device, &queue, &entity_layout, &globals);
            for shift in [DVec3::ZERO, DVec3::new(0.25, 0.0, -0.25)] {
                let shifted = Input {
                    camera: camera + shift,
                    ..input
                };
                let vertices: Vec<Vertex> = clouds::reference_gpu_faces(&shifted, None)
                    .iter()
                    .flat_map(|f| f.vertices(shifted.uv))
                    .collect();
                let quads = vertices.len() as u32 / 4;
                let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytemuck::cast_slice(&vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let indices = crate::gfx::Renderer::quad_indices(&device, quads.max(1));
                let (_, uniform) = shifted.gpu_state();
                let mut frames = Vec::new();
                for gpu_path in [true, false] {
                    let color = target(&device, SIZE, SIZE, FORMAT);
                    let depth = target(&device, SIZE, SIZE, wgpu::TextureFormat::Depth32Float);
                    let (cv, dv) = (
                        color.create_view(&Default::default()),
                        depth.create_view(&Default::default()),
                    );
                    let mut encoder = device.create_command_encoder(&Default::default());
                    if gpu_path {
                        assert!(gpu.prepare_and_dispatch(
                            &device,
                            &mut encoder,
                            &mut uploads,
                            &cloud_uniform,
                            &shifted,
                            &frustum,
                            false,
                        ));
                    } else {
                        queue.write_buffer(&cloud_uniform, 0, bytemuck::bytes_of(&uniform));
                    }
                    uploads.finish(&encoder);
                    {
                        let mut pass = begin_pass(
                            &mut encoder,
                            &cv,
                            &dv,
                            wgpu::Color {
                                r: 0.5,
                                g: 0.7,
                                b: 1.0,
                                a: 1.0,
                            },
                        );
                        if gpu_path {
                            gpu.draw_classic(&mut pass, &entity);
                        } else if quads > 0 {
                            pass.set_pipeline(&cpu_classic);
                            pass.set_bind_group(0, &entity, &[]);
                            pass.set_bind_group(1, &cloud_group, &[]);
                            pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..quads * 6, 0, 0..1);
                        }
                    }
                    queue.submit([encoder.finish()]);
                    frames.push(read_texture_bytes(&device, &queue, &color, SIZE, SIZE, 4));
                }
                drawn += usize::from(frames[1].as_chunks::<4>().0.iter().any(|p| *p != sky));
                assert_eq!(
                    frames[0], frames[1],
                    "{label} shift={shift} classic pixels differ"
                );

                // HDR float-frame draw + alpha-channel HDR mark pass bit-for-bit parity.
                if shift == DVec3::ZERO && range <= 32 {
                    let mut hdr_frames = Vec::new();
                    for gpu_path in [true, false] {
                        let color = target(&device, SIZE, SIZE, HDR_FORMAT);
                        let depth = target(&device, SIZE, SIZE, wgpu::TextureFormat::Depth32Float);
                        let (cv, dv) = (
                            color.create_view(&Default::default()),
                            depth.create_view(&Default::default()),
                        );
                        let mut encoder = device.create_command_encoder(&Default::default());
                        if gpu_path {
                            assert!(gpu_hdr.prepare_and_dispatch(
                                &device,
                                &mut encoder,
                                &mut uploads,
                                &cloud_uniform,
                                &shifted,
                                &frustum,
                                false,
                            ));
                        } else {
                            queue.write_buffer(&cloud_uniform, 0, bytemuck::bytes_of(&uniform));
                        }
                        uploads.finish(&encoder);
                        {
                            let mut pass = begin_pass(
                                &mut encoder,
                                &cv,
                                &dv,
                                wgpu::Color {
                                    r: 0.5,
                                    g: 0.7,
                                    b: 1.0,
                                    a: 0.25,
                                },
                            );
                            if gpu_path {
                                gpu_hdr.draw_classic(&mut pass, &entity);
                                gpu_hdr.draw_hdr_mark(&mut pass, &entity);
                            } else if quads > 0 {
                                pass.set_pipeline(&cpu_hdr_classic);
                                pass.set_bind_group(0, &entity, &[]);
                                pass.set_bind_group(1, &cloud_group, &[]);
                                pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                                pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                                pass.draw_indexed(0..quads * 6, 0, 0..1);
                                pass.set_pipeline(&cpu_hdr_mark);
                                pass.draw_indexed(0..quads * 6, 0, 0..1);
                            }
                        }
                        queue.submit([encoder.finish()]);
                        hdr_frames.push(read_texture_bytes(&device, &queue, &color, SIZE, SIZE, 8));
                    }
                    assert_eq!(
                        hdr_frames[0], hdr_frames[1],
                        "{label} HDR + mark pixels differ"
                    );
                    let one_f16 = half::f16::from_f32(1.0).to_le_bytes();
                    if hdr_frames[0]
                        .as_chunks::<8>()
                        .0
                        .iter()
                        .any(|px| px[6..8] == one_f16)
                    {
                        hdr_marked += 1;
                    }
                }
            }
        }
    }
    assert!(drawn > 0, "no case drew a cloud");
    assert!(hdr_marked > 0, "no case wrote HDR cloud marks");
}

#[test]
#[ignore = "daily"]
fn gpu_clouds_buffer_growth_fallback_and_pack_transitions() {
    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = test_gpu::optional_device_with(&adapter, &Default::default())
    else {
        return;
    };
    let (entity_layout, _, cloud_uniform, _) = make_cloud_uniform_and_layouts(&device);
    let Some(mut gpu) = GpuClouds::new_with_software_allowed(
        &device,
        &adapter,
        (FORMAT, false),
        &entity_layout,
        &cloud_uniform,
        true,
    ) else {
        test_gpu::skip_or_fail("GPU clouds unsupported");
        return;
    };
    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let frustum = Frustum::from_planes(frustum_planes_from_view_proj(Mat4::IDENTITY));

    // Transition A: 512x512 mask (> 8 KiB initial capacity) hits pack limit fallback, then succeeds on next frame.
    let small_tex = (
        16u32,
        16u32,
        (0..256).map(|i| i % 3 == 0).collect::<Vec<_>>(),
    );
    let big_tex_a = (
        512u32,
        512u32,
        (0..512 * 512)
            .map(|i| ((i % 512) + (i / 512)) % 5 == 0)
            .collect::<Vec<_>>(),
    );
    let big_tex_b = (
        512u32,
        512u32,
        (0..512 * 512)
            .map(|i| ((i % 512) * 3 + (i / 512)) % 7 == 1)
            .collect::<Vec<_>>(),
    );
    fn make_input(tex: &(u32, u32, Vec<bool>), cam_x: f64, cam_y: f64, range: i32) -> Input<'_> {
        Input {
            texture: tex,
            uv: [0.5, 0.5],
            camera: DVec3::new(cam_x, cam_y, 12.0),
            time: 0,
            partial_tick: 0.0,
            range,
            fast: false,
            color: [1.0, 1.0, 1.0, 0.8],
            height: CLOUD_HEIGHT,
        }
    }

    // Prime on the small texture.
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &make_input(&small_tex, 0.0, 120.0, 4),
        &frustum,
        false,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);

    // Force a fallback on big_tex_a via lowered pack buffer limit, then run GPU on the exact same big_tex_a.
    let mut tight_limits = device.limits();
    tight_limits.max_storage_buffer_binding_size = 64 * 1024;
    let big_input_a = make_input(&big_tex_a, 100.0, 120.0, 8);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(!gpu.prepare_and_dispatch_with_limits(
        &device,
        &tight_limits,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &big_input_a,
        &frustum,
        true,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);

    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &big_input_a,
        &frustum,
        true,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);
    let indirect = read_buffer(&device, &queue, &gpu.indirect_buffer, INDIRECT_BYTES);
    let count = u32::from_le_bytes(indirect[4..8].try_into().unwrap());
    let got: Vec<GpuFace> = bytemuck::pod_collect_to_vec(&read_buffer(
        &device,
        &queue,
        &gpu.faces_buffer,
        u64::from(count) * FACE_BYTES,
    ));
    assert_eq!(got, clouds::reference_gpu_faces(&big_input_a, None));

    // Early exit (radius < 0) on big_tex_b followed by a normal dispatch must still bind and upload big_tex_b.
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &make_input(&big_tex_b, 20.0, 120.0, -1),
        &frustum,
        false,
    ));
    assert!(!gpu.active());
    uploads.finish(&enc);
    queue.submit([enc.finish()]);

    let big_input_b = make_input(&big_tex_b, 20.0, 120.0, 6);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &big_input_b,
        &frustum,
        true,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);
    let indirect = read_buffer(&device, &queue, &gpu.indirect_buffer, INDIRECT_BYTES);
    let count = u32::from_le_bytes(indirect[4..8].try_into().unwrap());
    let got: Vec<GpuFace> = bytemuck::pod_collect_to_vec(&read_buffer(
        &device,
        &queue,
        &gpu.faces_buffer,
        u64::from(count) * FACE_BYTES,
    ));
    assert_eq!(got, clouds::reference_gpu_faces(&big_input_b, None));

    // Transition B: pack active at range 4 -> native frame grows faces_buffer at range 64 -> pack re-enabled at range 4.
    let wide = make_wide_texture();
    let pack_small_1 = make_input(&wide, 0.0, 120.0, 4);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &pack_small_1,
        &frustum,
        true,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);
    let faces_cap_before = gpu.faces_capacity;
    let pack_cap_before = gpu.pack_vertices.as_ref().unwrap().1;

    let native_large = make_input(&wide, 50.0, f64::from(CLOUD_HEIGHT) + 2.0, 64);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &native_large,
        &frustum,
        false,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);
    assert!(
        gpu.faces_capacity > faces_cap_before,
        "native frame must grow faces_buffer"
    );
    assert!(
        gpu.pack_expand_group.is_none(),
        "faces growth must invalidate pack_expand_group"
    );

    // Re-enable shader pack at range 4 (fits existing pack_vertices) with a different camera so stale faces fail.
    let pack_small_2 = make_input(&wide, 300.0, f64::from(CLOUD_HEIGHT) + 2.0, 4);
    let mut enc = device.create_command_encoder(&Default::default());
    assert!(gpu.prepare_and_dispatch(
        &device,
        &mut enc,
        &mut uploads,
        &cloud_uniform,
        &pack_small_2,
        &frustum,
        true,
    ));
    uploads.finish(&enc);
    queue.submit([enc.finish()]);
    assert_eq!(gpu.pack_vertices.as_ref().unwrap().1, pack_cap_before);
    let expected_verts: Vec<Vertex> = clouds::reference_gpu_faces(&pack_small_2, None)
        .iter()
        .flat_map(|f| f.vertices(pack_small_2.uv))
        .collect();
    let (pack_buf, _) = gpu.pack_vertices.as_ref().unwrap();
    let got_verts = read_buffer(
        &device,
        &queue,
        pack_buf,
        (expected_verts.len() * std::mem::size_of::<Vertex>()) as u64,
    );
    assert!(
        got_verts == bytemuck::cast_slice::<_, u8>(&expected_verts),
        "re-enabled pack expansion read stale faces buffer"
    );

    // Transition C & D: release pack buffers on unload, then swap through tall-inner -> empty -> wide.
    gpu.release_pack_buffers();
    assert!(gpu.pack_vertices.is_none() && gpu.pack_expand_group.is_none());
    let tall = make_tall_inner_texture();
    let empty = (4u32, 4u32, vec![false; 16]);
    for (tex, expect_active) in [(&tall, true), (&empty, false), (&wide, true)] {
        let inp = make_input(tex, 17.0, 120.0, 6);
        let mut enc = device.create_command_encoder(&Default::default());
        assert!(gpu.prepare_and_dispatch(
            &device,
            &mut enc,
            &mut uploads,
            &cloud_uniform,
            &inp,
            &frustum,
            true,
        ));
        uploads.finish(&enc);
        queue.submit([enc.finish()]);
        assert_eq!(gpu.active(), expect_active);
        if expect_active {
            let indirect = read_buffer(&device, &queue, &gpu.indirect_buffer, INDIRECT_BYTES);
            let count = u32::from_le_bytes(indirect[4..8].try_into().unwrap());
            let got: Vec<GpuFace> = bytemuck::pod_collect_to_vec(&read_buffer(
                &device,
                &queue,
                &gpu.faces_buffer,
                u64::from(count) * FACE_BYTES,
            ));
            assert_eq!(got, clouds::reference_gpu_faces(&inp, None));
        }
    }
}

#[test]
#[ignore = "daily"]
fn gpu_clouds_pack_post_draw_clouds_preserves_vertex_id() {
    use std::io::{Cursor, Write};
    use sunrise_render_shaderpack::pack_post::{self, PackPost, World};

    let _gpu = test_gpu::lock();
    let Some(adapter) = test_gpu::adapter() else {
        return;
    };
    let Some((device, queue)) = test_gpu::optional_device_with(
        &adapter,
        &wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        },
    ) else {
        return;
    };
    let (entity_layout, cloud_layout, cloud_uniform, cloud_group) =
        make_cloud_uniform_and_layouts(&device);
    let Some(mut gpu) = GpuClouds::new_with_software_allowed(
        &device,
        &adapter,
        (FORMAT, false),
        &entity_layout,
        &cloud_uniform,
        true,
    ) else {
        test_gpu::skip_or_fail("GPU clouds unsupported");
        return;
    };

    // Shader pack whose `gbuffers_clouds` displaces corners and encodes `(gl_VertexID % 4, gl_VertexIndex / 4)`.
    let vsh = "#version 130\n\
               varying vec4 v_out;\n\
               void main() {\n\
                   int corner = gl_VertexID % 4;\n\
                   int quad_id = int(gl_VertexIndex) / 4;\n\
                   vec4 pos = gl_Vertex;\n\
                   if (corner == 1) pos.x += 0.35;\n\
                   if (corner == 2) pos.y += 0.35;\n\
                   if (corner == 3) pos.z -= 0.25;\n\
                   gl_Position = gl_ModelViewProjectionMatrix * pos;\n\
                   v_out = vec4(float(corner) / 3.0, float(quad_id % 16) / 15.0, gl_Color.r * 0.5 + 0.25, 1.0);\n\
               }\n";
    let fsh = "#version 130\n\
               varying vec4 v_out;\n\
               /* DRAWBUFFERS:0 */\n\
               void main() {\n\
                   gl_FragData[0] = v_out;\n\
               }\n";
    let final_vsh = "#version 120\nvarying vec2 uv;\nvoid main(){ uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";
    let final_fsh = "#version 120\nuniform sampler2D colortex0;\nvarying vec2 uv;\nvoid main(){ gl_FragColor = texture2D(colortex0, uv); }\n";
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, src) in [
        ("shaders/shaders.properties", "blend.gbuffers_clouds=off\n"),
        ("shaders/gbuffers_clouds.vsh", vsh),
        ("shaders/gbuffers_clouds.fsh", fsh),
        ("shaders/final.vsh", final_vsh),
        ("shaders/final.fsh", final_fsh),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(src.as_bytes()).unwrap();
    }
    let pack = sunrise_shaders::Pack::from_zip_bytes(
        "cloud-vertex-id-pack",
        zip.finish().unwrap().into_inner(),
    )
    .unwrap();
    let macros = sunrise_shaders::Macros::standard();
    let props = sunrise_shaders::Properties::parse("blend.gbuffers_clouds=off\n", &macros);
    let post_def = sunrise_shaders::load_post(
        &pack,
        "",
        &props,
        &macros,
        &sunrise_shaders::GameInputs {
            clouds: Some(sunrise_render_shaderpack::pack_entities::cloud_inputs()),
            ..Default::default()
        },
    );
    assert!(post_def.clouds.is_some(), "{:?}", post_def.notes);
    let lightmap = target(&device, 1, 1, FORMAT).create_view(&Default::default());
    let mut post = PackPost::new(
        &device,
        &queue,
        &adapter,
        post_def,
        FORMAT,
        World {
            atlas: None,
            material_maps: None,
            lightmap,
            terrain: None,
            block_ids: &[],
            sprite_rects: &[],
            celestial: None,
            gui_size: [SIZE, SIZE],
            clouds: Some(&cloud_layout),
            weather: false,
            hand: false,
        },
        &Default::default(),
    )
    .expect("pack compiles");
    assert!(post.has_clouds() && post.needs_cloud_geometry());

    let mut uploads = crate::gfx::upload::Uploads::new(&device);
    let hud = crate::hud::HudBatch::scratch([SIZE, SIZE]);
    let shapes = [
        ("wide", make_wide_texture()),
        ("tall_inner", make_tall_inner_texture()),
    ];
    let mut distinct_red = std::collections::HashSet::new();

    for (name, texture) in &shapes {
        for fast in [false, true] {
            let camera = DVec3::new(14.5, f64::from(CLOUD_HEIGHT) - 24.0, -9.2);
            let input = Input {
                texture,
                uv: [0.5, 0.5],
                camera,
                time: 321,
                partial_tick: 0.5,
                range: 6,
                fast,
                color: [0.95, 0.9, 0.85, 0.8],
                height: CLOUD_HEIGHT,
            };
            let mut frame = crate::gfx::frame_tests::frame(&hud);
            frame.title = false;
            frame.camera = camera;
            frame.yaw = 25.0;
            frame.pitch = -35.0;
            frame.fov_degrees = 70.0;
            frame.cull_fov_degrees = 70.0;
            let view = crate::gfx::View::screen(frame.yaw, frame.pitch, 70.0, 1.0, 4096.0);
            let frustum = Frustum::from_planes(frustum_planes_from_view_proj(
                view.view_proj(Mat4::IDENTITY),
            ));

            let ref_verts: Vec<Vertex> = clouds::reference_gpu_faces(&input, None)
                .iter()
                .flat_map(|f| f.vertices(input.uv))
                .collect();
            let quads = (ref_verts.len() / 4) as u32;
            let cpu_vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(&ref_verts),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let (_, uniform) = input.gpu_state();
            let mut outputs = Vec::new();
            for gpu_path in [true, false] {
                let world_color = target(&device, SIZE, SIZE, FORMAT);
                let world_depth = target(&device, SIZE, SIZE, wgpu::TextureFormat::Depth32Float);
                let screen = target(&device, SIZE, SIZE, FORMAT);
                let (wcv, wdv, sv) = (
                    world_color.create_view(&Default::default()),
                    world_depth.create_view(&Default::default()),
                    screen.create_view(&Default::default()),
                );
                let mut encoder = device.create_command_encoder(&Default::default());
                let indices = if gpu_path {
                    assert!(gpu.prepare_and_dispatch(
                        &device,
                        &mut encoder,
                        &mut uploads,
                        &cloud_uniform,
                        &input,
                        &frustum,
                        true,
                    ));
                    crate::gfx::Renderer::quad_indices(&device, gpu.pack_index_quads().max(1))
                } else {
                    queue.write_buffer(&cloud_uniform, 0, bytemuck::bytes_of(&uniform));
                    crate::gfx::Renderer::quad_indices(&device, quads.max(1))
                };
                uploads.finish(&encoder);
                let clouds_draw = if gpu_path {
                    gpu.pack_clouds(&cloud_group, &indices)
                } else {
                    Some(pack_post::Clouds {
                        vertices: cpu_vbuf.clone(),
                        group: cloud_group.clone(),
                        indices: indices.clone(),
                        quads,
                        indirect: None,
                    })
                };
                post.set_clouds(clouds_draw);
                let mut no_terrain =
                    |_: &mut wgpu::RenderPass<'_>,
                     _: pack_post::TerrainList,
                     _: &dyn Fn(&mut wgpu::RenderPass<'_>, u32),
                     _: Option<(u32, &wgpu::BindGroupLayout)>| {};
                post.run(
                    &device,
                    &queue,
                    &mut encoder,
                    &wcv,
                    &wdv,
                    &sv,
                    &frame,
                    &Default::default(),
                    Default::default(),
                    [SIZE, SIZE],
                    [SIZE, SIZE],
                    &[],
                    &mut no_terrain,
                    Default::default(),
                    |_, _| false,
                    &std::sync::atomic::AtomicBool::new(false),
                    crate::gfx::in_flight::poll_live,
                )
                .unwrap();
                queue.submit([encoder.finish()]);
                outputs.push(read_texture_bytes(&device, &queue, &screen, SIZE, SIZE, 4));
            }
            assert_eq!(
                outputs[0], outputs[1],
                "{name} fast={fast}: PackPost::draw_clouds differs between GPU indexed-indirect and CPU indexed"
            );
            for px in outputs[0].as_chunks::<4>().0 {
                if px[3] != 0 && px != &[0, 0, 0, 255] {
                    distinct_red.insert(px[0]);
                }
            }
        }
    }
    assert!(
        distinct_red.len() >= 3,
        "expected distinct gl_VertexID corner values in output, got {distinct_red:?}"
    );
}

const RENDERER_CHILD: &str = "SUNRISE_CLOUDS_GPU_RENDERER_CHILD";

fn renderer_parity_child() {
    use std::io::{Cursor, Write};
    use winit::{
        application::ApplicationHandler,
        event::WindowEvent,
        event_loop::{ActiveEventLoop, EventLoop},
        window::{Window, WindowId},
    };
    struct App;
    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            let window = std::sync::Arc::new(
                event_loop
                    .create_window(Window::default_attributes().with_visible(false))
                    .unwrap(),
            );
            run_renderer_parity_fixture(window);
            event_loop.exit();
        }
        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }

    fn run_renderer_parity_fixture(window: std::sync::Arc<Window>) {
        let white = [255u8; 16 * 16 * 4];
        let zero = [0u8; 4];
        let graphics = crate::graphics::Graphics {
            hdr_lighting: true,
            ..Default::default()
        };
        let mut renderer = pollster::block_on(crate::gfx::Renderer::new(
            window,
            true,
            &white,
            16,
            16,
            1,
            &[],
            &[],
            (&white, 16, 16),
            None,
            (&zero, 1, 1),
            (&zero, 1, 1),
            (&zero, 1),
            std::sync::Arc::new(crate::gfx::panorama::Faces::colour([0, 0, 0, 255])),
            None,
            crate::gfx::RendererDevice::New,
            crate::graphics::GraphicsApi::Vulkan,
            true,
            (true, false),
            &graphics,
            Default::default(),
            Default::default(),
        ))
        .expect("offscreen renderer");
        renderer.resize(SIZE, SIZE);
        if renderer.gpu_clouds.is_none() {
            test_gpu::skip_or_fail("Renderer did not initialize GPU clouds");
            return;
        }

        let scratch = tempfile::tempdir().unwrap();
        let hud = crate::hud::HudBatch::scratch([SIZE, SIZE]);
        let render_rgba = |renderer: &mut crate::gfx::Renderer, frame: &crate::gfx::Frame<'_>| {
            renderer.screenshot = Some(crate::gfx::ScreenshotRequest {
                path: scratch.path().join("shot.png"),
                size: None,
                scaled: false,
                background: false,
            });
            renderer.render(frame, None).unwrap();
            renderer
                .screenshot_result
                .take()
                .expect("screenshot readback")
                .unwrap()
                .image_mut()
                .rgba
                .clone()
        };

        let wide = make_wide_texture();
        let tall = make_tall_inner_texture();
        let square = make_square_texture();

        // 1. Production draw_frame: Classic, OIT, and HDR compatibility marks across GPU -> CPU -> GPU transitions.
        let oit_supported = crate::gfx::oit::supported(&renderer.device);
        let modes: &[bool] = if oit_supported {
            &[false, true]
        } else {
            &[false]
        };
        let mut any_cloud_pixel = false;
        let mut hdr_marks_tested = false;
        for hdr_on in [false, true] {
            if hdr_on {
                let mut hdr = crate::gfx::hdr::Hdr::new(
                    &renderer.device,
                    &renderer.queue,
                    renderer.output.frame.format,
                    crate::gfx::hdr::Output::Pq,
                    false,
                );
                hdr.lighting = true;
                hdr.look = true;
                renderer.hdr = Some(hdr);
                renderer.output.encoding = Some(crate::gfx::hdr::Output::Pq);
                assert!(crate::gfx::light_marks(
                    renderer.output.frame.format,
                    renderer.hdr.is_some()
                ));
            } else {
                renderer.hdr = None;
                renderer.output.encoding = None;
            }
            for &oit_on in modes {
                renderer.improved_transparency = oit_on;
                let shapes_for_mode: &[(&str, &(u32, u32, Vec<bool>))] = if hdr_on {
                    &[("wide", &wide)]
                } else {
                    &[("square", &square), ("wide", &wide), ("tall_inner", &tall)]
                };
                for &(shape_name, tex) in shapes_for_mode {
                    let poses: &[(f64, bool, f32)] = if hdr_on {
                        &[(f64::from(CLOUD_HEIGHT) - 30.0, false, -30.0)]
                    } else {
                        &[
                            (f64::from(CLOUD_HEIGHT) - 30.0, false, -30.0),
                            (f64::from(CLOUD_HEIGHT) + 2.0, false, 0.0),
                            (f64::from(CLOUD_HEIGHT) + 30.0, true, 30.0),
                        ]
                    };
                    for &(cam_y, fast, pitch) in poses {
                        let camera = DVec3::new(1.5, cam_y, 1.5);
                        let range = 6;
                        let mut frame = crate::gfx::frame_tests::frame(&hud);
                        frame.title = false;
                        frame.camera = camera;
                        frame.yaw = 35.0;
                        frame.pitch = pitch;
                        frame.fov_degrees = 70.0;
                        frame.cull_fov_degrees = 70.0;
                        frame.fog = Some(crate::fog::FogData {
                            color: [0.5, 0.7, 1.0, 1.0],
                            environmental_start: 0.0,
                            environmental_end: 2000.0,
                            render_distance_start: 1000.0,
                            render_distance_end: 2000.0,
                            sky_end: 2000.0,
                            // Keep fog strictly inside vanilla's `snap = 1` disk so `snap = 4`'s extra rings fade to 0.
                            cloud_end: (clouds::radius_cells(range) - 2) as f32 * 12.0,
                        });
                        frame.clouds = Some(Input {
                            texture: tex,
                            uv: [0.5, 0.5],
                            camera,
                            time: 0,
                            partial_tick: 0.0,
                            range,
                            fast,
                            color: [0.95, 0.9, 0.85, 0.8],
                            height: CLOUD_HEIGHT,
                        });
                        let gpu_img = render_rgba(&mut renderer, &frame);
                        let saved = renderer.gpu_clouds.take();
                        let cpu_img = render_rgba(&mut renderer, &frame);
                        renderer.gpu_clouds = saved;
                        let gpu_again = render_rgba(&mut renderer, &frame);
                        if gpu_img != cpu_img {
                            let diffs: Vec<_> = gpu_img
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .zip(cpu_img.as_chunks::<4>().0.iter())
                                .enumerate()
                                .filter(|(_, (a, b))| a != b)
                                .take(8)
                                .collect();
                            panic!(
                                "draw_frame hdr={hdr_on} oit={oit_on} {shape_name} y={cam_y} fast={fast}: {} pixels differ; sample={diffs:?}",
                                gpu_img
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .zip(cpu_img.as_chunks::<4>().0.iter())
                                    .filter(|(a, b)| a != b)
                                    .count()
                            );
                        }
                        assert_eq!(
                            gpu_again, gpu_img,
                            "draw_frame hdr={hdr_on} oit={oit_on} {shape_name}: GPU after CPU fallback changed"
                        );
                        if gpu_img
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .any(|p| p.as_slice() != &gpu_img[0..4])
                        {
                            any_cloud_pixel = true;
                        }
                        if hdr_on {
                            hdr_marks_tested = true;
                        }
                    }
                }
                if oit_on {
                    assert!(
                        renderer.oit.as_ref().is_some_and(|o| o
                            .clouds_gpu(crate::gfx::oit::Stage::Accumulate)
                            .is_some()),
                        "OIT GPU cloud pipeline must be built and active"
                    );
                }
            }
        }
        renderer.hdr = None;
        renderer.output.encoding = None;
        assert!(
            any_cloud_pixel,
            "expected visible clouds in production draw_frame"
        );
        assert!(
            hdr_marks_tested,
            "expected HDR compatibility marks path to run"
        );

        // 2. Production draw_frame with a real shader pack whose `gbuffers_clouds` observes `gl_VertexID`.
        renderer.improved_transparency = false;
        let vsh = "#version 130\n\
                   varying vec4 v_out;\n\
                   void main() {\n\
                       int corner = gl_VertexID % 4;\n\
                       vec4 pos = gl_Vertex;\n\
                       if (corner == 1) pos.x += 0.25;\n\
                       if (corner == 2) pos.y += 0.25;\n\
                       gl_Position = gl_ModelViewProjectionMatrix * pos;\n\
                       float fade = clamp(1.0 - length(gl_Vertex.xyz) / 72.0, 0.0, 1.0);\n\
                       v_out = vec4(float(corner) / 3.0, gl_Color.g, fade, fade);\n\
                   }\n";
        let fsh = "#version 130\n\
                   varying vec4 v_out;\n\
                   /* DRAWBUFFERS:0 */\n\
                   void main() {\n\
                       if (v_out.a <= 0.01) discard;\n\
                       gl_FragData[0] = vec4(v_out.rgb, 1.0);\n\
                   }\n";
        let final_vsh = "#version 120\nvarying vec2 uv;\nvoid main(){ uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";
        let final_fsh = "#version 120\nuniform sampler2D colortex0;\nvarying vec2 uv;\nvoid main(){ gl_FragColor = texture2D(colortex0, uv); }\n";
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, src) in [
            ("shaders/shaders.properties", "blend.gbuffers_clouds=off\n"),
            ("shaders/gbuffers_clouds.vsh", vsh),
            ("shaders/gbuffers_clouds.fsh", fsh),
            ("shaders/final.vsh", final_vsh),
            ("shaders/final.fsh", final_fsh),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(src.as_bytes()).unwrap();
        }
        let pack = sunrise_shaders::Pack::from_zip_bytes(
            "renderer-cloud-vertex-id",
            zip.finish().unwrap().into_inner(),
        )
        .unwrap();
        let mut macros = sunrise_shaders::Macros::standard();
        renderer.define_pack_macros(&mut macros);
        let (properties, _) = sunrise_shaders::read_properties(&pack, &mut macros);
        let post =
            sunrise_shaders::load_post(&pack, "", &properties, &macros, &renderer.pack_inputs());
        assert!(post.clouds.is_some(), "{:?}", post.notes);
        renderer
            .set_shader_pack(0, Some(post), &[])
            .expect("pack installs")
            .expect("pack active");

        let camera = DVec3::new(1.5, f64::from(CLOUD_HEIGHT) - 24.0, 1.5);
        let mut frame = crate::gfx::frame_tests::frame(&hud);
        frame.title = false;
        frame.camera = camera;
        frame.yaw = 20.0;
        frame.pitch = -35.0;
        frame.fov_degrees = 70.0;
        frame.cull_fov_degrees = 70.0;
        frame.clouds = Some(Input {
            texture: &wide,
            uv: [0.5, 0.5],
            camera,
            time: 0,
            partial_tick: 0.0,
            range: 6,
            fast: false,
            color: [0.95, 0.9, 0.85, 0.8],
            height: CLOUD_HEIGHT,
        });
        let pack_gpu_img = render_rgba(&mut renderer, &frame);
        assert!(
            renderer
                .gpu_clouds
                .as_ref()
                .is_some_and(|g| g.pack_vertices.is_some()),
            "pack frame should allocate pack_vertices"
        );
        let saved = renderer.gpu_clouds.take();
        let pack_cpu_img = render_rgba(&mut renderer, &frame);
        renderer.gpu_clouds = saved;
        if pack_gpu_img != pack_cpu_img {
            let diffs: Vec<_> = pack_gpu_img
                .as_chunks::<4>()
                .0
                .iter()
                .zip(pack_cpu_img.as_chunks::<4>().0.iter())
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .take(8)
                .collect();
            panic!(
                "Renderer::draw_frame shader-pack gbuffers_clouds: {} pixels differ; sample={diffs:?}",
                pack_gpu_img
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(pack_cpu_img.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count()
            );
        }
        renderer.drop_shader_packs();
        assert!(
            renderer
                .gpu_clouds
                .as_ref()
                .is_some_and(|g| g.pack_vertices.is_none()),
            "drop_shader_packs must release pack_vertices"
        );
    }

    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_any_thread(true);
    }
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    builder.build().unwrap().run_app(&mut App).unwrap();
}

#[test]
#[ignore = "daily"]
fn gpu_clouds_renderer_draw_frame_matches_cpu_fallback() {
    if std::env::var_os(RENDERER_CHILD).is_some() {
        renderer_parity_child();
        return;
    }
    let _gpu = test_gpu::lock();
    let scratch = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "gfx::clouds_gpu::tests::gpu_clouds_renderer_draw_frame_matches_cpu_fallback",
            "--ignored",
            "--nocapture",
        ])
        .current_dir(scratch.path())
        .env(RENDERER_CHILD, "1")
        .env("SUNRISE_GPU_CLOUDS", "1")
        .env("SUNRISE_LAUNCHER_NO_SELF_UPDATE", "1")
        .env("SUNRISE_NO_AUDIO", "1")
        .env("SUNRISE_TELEMETRY_URL", "off");
    for name in [
        "SUNRISE_HOME",
        "SUNRISE_LAUNCHER_HOME",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "SUNRISE_LAUNCHER_TRASH",
        "SUNRISE_LAUNCHER_CLIPBOARD",
        "SUNRISE_LAUNCHER_DESKTOP",
    ] {
        let home = scratch.path().join(name);
        std::fs::create_dir(&home).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        command.env(name, home);
    }
    let output = command.output().unwrap();
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    assert!(output.status.success(), "renderer parity child failed");
    assert!(stdout.contains("1 passed"), "child ran no test: {stdout}");
}

#[test]
fn software_adapter_gate_defaults_off_and_honors_env_overrides() {
    assert!(enabled_for_adapter(false, false, false, false));
    assert!(!enabled_for_adapter(false, true, false, false));
    assert!(!enabled_for_adapter(false, true, true, true));
    assert!(!enabled_for_adapter(true, false, false, false));
    assert!(enabled_for_adapter(true, false, true, false));
    assert!(enabled_for_adapter(true, false, false, true));
}
