    #[test]
    #[ignore = "daily"]
    fn a_default_sampler_reads_transient_depth_after_the_frame_graph_swaps_the_entry() {
        use super::super::mod_frame_graph::{
            FrameGraphRunner, FrameGraphSlot, RecordedFrameGraph, RecordedFramePass,
            TransientTargetPool,
        };
        use super::super::mod_render_targets::ModRenderTargets;
        use mod_api::{
            FramePassDescriptor, FrameTarget, RenderTargetDepth, RenderTargetDescriptor,
        };

        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let mut targets = ModRenderTargets::default();
        let out = targets
            .create(
                &device,
                None,
                &RenderTargetDescriptor::rgba8([SIZE, SIZE], RenderTargetDepth::None),
            )
            .unwrap();
        let mut recorded = RecordedFrameGraph::default();
        let desc = RenderTargetDescriptor::rgba8([SIZE, SIZE], RenderTargetDepth::Depth32Float);
        let depth = recorded.add_transient(desc.clone());
        let write =
            FramePassDescriptor::new("store transient depth", FrameTarget::Transient(depth))
                .clear_depth(0.25);
        recorded.validate_new_pass(&write, false).unwrap();
        recorded.push_pass(RecordedFramePass::from_descriptor(write, None));
        let read = FramePassDescriptor::new("sample transient depth", FrameTarget::Mod(out))
            .reads(FrameTarget::Transient(depth))
            .clear_color_0([0.0, 1.0, 0.0, 1.0]);
        recorded.validate_new_pass(&read, false).unwrap();
        let mut pass = RecordedFramePass::from_descriptor(read, None);
        let (set, quad, sampler) = sampled_quad_setup(SAMPLE_DEPTH, false);
        let mut sampler_layout = SamplerLayout::default();
        sampler_layout.record(
            0,
            &sampler,
            super::super::mod_render_targets::wgpu_depth_format(desc.depth).unwrap(),
            true,
        );
        pass.transient_vertices
            .extend_from_slice(bytemuck::cast_slice(&quad));
        pass.draws.push(sampled_quad_draw(
            vec![ResolvedSet1Entry::TransientDepth { target: depth }],
            sampler_layout,
            0,
            &pass.transient_vertices,
        ));
        recorded.push_pass(pass);
        let mut runner =
            FrameGraphRunner::prepare(recorded, false, &mut Default::default()).unwrap();
        let mut primitives =
            WorldPrimitives::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        primitives.pipelines.build(&device, &set, None).unwrap();
        let mut pool = TransientTargetPool::default();
        let mut encoder = device.create_command_encoder(&Default::default());
        runner.execute_slot(
            FrameGraphSlot::BeforeWorld,
            &device,
            &queue,
            &mut encoder,
            &mut primitives,
            &targets,
            &mut pool,
        );
        runner.finish(&mut pool);
        let result = read_sample::<4>(
            &device,
            &queue,
            encoder,
            targets.color_texture(out, 0).unwrap(),
        );
        assert_eq!(result, [64, 0, 0, 255]);
    }

    #[test]
    #[ignore = "daily"]
    fn a_late_masked_oit_draw_gets_groups_for_the_existing_targets_and_draws() {
        use super::super::oit::{CloudSamples, Stage};
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = crate::gfx::test_gpu::oit_device() else {
            return;
        };
        let mut targets = super::super::mod_render_targets::ModRenderTargets::default();
        let handle = targets
            .create(
                &device,
                None,
                &mod_api::RenderTargetDescriptor::rgba8(
                    [SIZE, SIZE],
                    mod_api::RenderTargetDepth::Depth32Float,
                ),
            )
            .unwrap();
        let (id, view) = targets.resolve_depth(None, handle).unwrap();
        clear_depth_to_a_quarter(&device, &queue, &view);
        const FRAGMENT: &str = "#version 330
#include <minecraft:oit.glsl>
uniform sampler2D DepthTex;
in vec2 vUv;
#ifndef OIT_ALPHA_ONLY
out vec4 fragColor;
#endif
void main() {
    vec4 color = vec4(0.8, 0.0, 0.0, texture(DepthTex, vUv).r);
#ifdef OIT_ALPHA_ONLY
    executeAlphaOnlyPhase(gl_FragCoord.z, color.a);
#else
#ifdef OIT_ACCUMULATE
    color = sampleColorForAccumulation(color);
#endif
    fragColor = color;
#endif
}";
        let (set, quad, sampler) = sampled_quad_setup(FRAGMENT, true);
        let vbytes = bytemuck::cast_slice(&quad);
        let mut sampler_layout = SamplerLayout::default();
        sampler_layout.record(0, &sampler, view.texture().format(), true);
        let draw = sampled_quad_draw(
            vec![ResolvedSet1Entry::Texture {
                view_id: id,
                view,
                mips: None,
            }],
            sampler_layout,
            Stage::DepthBounds as usize,
            vbytes,
        );
        let mut primitives =
            WorldPrimitives::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        primitives.pipelines.build(&device, &set, None).unwrap();
        let texture = |format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIZE,
                    height: SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let aux = texture(
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
        let samples = || {
            Some(CloudSamples {
                generation: 1,
                views: [&aux; 3],
            })
        };
        primitives.prepare_oit_mod_pipelines(&device, samples());
        let batch = Batch {
            set: Some(&set),
            oit_draws: &[draw],
            oit_transient_vertices: vbytes,
            ..Default::default()
        };
        primitives.prepare(
            &device,
            &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes),
            &world_primitives::Batch {
                pipelines: batch,
                ..Default::default()
            },
            view_proj(),
            [SIZE, SIZE],
            &aux,
            None,
        );
        primitives.prepare_oit_mod_pipelines(&device, samples());
        let color = texture(
            wgpu::TextureFormat::Rgba32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let depth_view = depth.create_view(&Default::default());
        clear_depth_to_a_quarter(&device, &queue, &depth_view);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: None,
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            primitives.draw_oit(&mut pass, Stage::DepthBounds);
        }
        let result = read_sample::<16>(&device, &queue, encoder, &color);
        assert_eq!(
            f32::from_le_bytes(result[8..12].try_into().unwrap()),
            0.5,
            "masked OIT geometry wrote depth bounds"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn r32float_sampler_blends_mips_only_when_the_device_enables_filtering() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        let feature = wgpu::Features::FLOAT32_FILTERABLE;
        eprintln!(
            "R32Float adapter {:?}: FLOAT32_FILTERABLE={}",
            adapter.get_info(),
            adapter.features().contains(feature)
        );
        for features in [wgpu::Features::empty(), feature] {
            if !adapter.features().contains(features) {
                continue;
            }
            let gpu = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: features,
                ..Default::default()
            }))
            .unwrap();
            let (device, queue) = &gpu;
            let filterable = device.features().contains(feature);
            assert_eq!(filterable, features == feature);
            eprintln!("R32Float device enabled FLOAT32_FILTERABLE={filterable}");
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 2,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 2,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (mip, width, values) in [(0, 2, &[0.25f32; 4][..]), (1, 1, &[0.75f32][..])] {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        mip_level: mip,
                        ..texture.as_image_copy()
                    },
                    bytemuck::cast_slice(values),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * width),
                        rows_per_image: Some(width),
                    },
                    wgpu::Extent3d {
                        width,
                        height: width,
                        depth_or_array_layers: 1,
                    },
                );
            }
            let fragment =
                SAMPLE_DEPTH.replace("texture(DepthTex, vUv)", "textureLod(DepthTex, vUv, 0.25)");
            let (set, quad, sampler) = sampled_quad_setup(&fragment, false);
            let vbytes = bytemuck::cast_slice(&quad);
            let mut sampler_layout = SamplerLayout::default();
            sampler_layout.record(0, &sampler, texture.format(), filterable);
            let draw = sampled_quad_draw(
                vec![ResolvedSet1Entry::Texture {
                    view_id: 1,
                    view: texture.create_view(&Default::default()),
                    mips: None,
                }],
                sampler_layout,
                4,
                vbytes,
            );
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let mut primitives = WorldPrimitives::new(device, (format, false));
            let at = render(
                &gpu,
                &mut primitives,
                format,
                Batch {
                    set: Some(&set),
                    draws: &[draw],
                    transient_vertices: vbytes,
                    ..Default::default()
                },
                STAGES - 1,
            );
            assert_eq!(
                at(32, 32),
                [if filterable { 96.0 } else { 64.0 }, 0.0, 0.0, 255.0]
            );
        }
    }

    fn read_sample<const N: usize>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
    ) -> [u8; N] {
        read_sample_at(device, queue, encoder, texture, &[[SIZE / 2, SIZE / 2]])[0]
    }

    fn read_sample_at<const N: usize>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mut encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        points: &[[u32; 2]],
    ) -> Vec<[u8; N]> {
        let stride = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sampled variant readback"),
            size: u64::from(stride) * points.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (i, &[x, y]) in points.iter().enumerate() {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x, y, z: 0 },
                    ..texture.as_image_copy()
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: u64::from(stride) * i as u64,
                        bytes_per_row: Some(stride),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = slice.get_mapped_range().unwrap();
        (0..points.len())
            .map(|i| {
                let start = i * stride as usize;
                bytes[start..start + N].try_into().unwrap()
            })
            .collect()
    }

    #[test]
    #[ignore = "daily"]
    fn sampler_variants_above_63_draw_and_dispatch_on_a_capable_device() {
        use super::super::mod_compute::{DispatchKind, RecordedDispatch};
        use crate::gfx::test_gpu;
        use crate::mod_compute::ComputeSet;
        use mod_api::{BindEntry, BindGroupLayout, ComputePipeline, StorageImageAccess};
        use std::fmt::Write;

        const PAIRS: u32 = 65;
        const COLORS: u32 = 60;
        // Compute has an additional output binding before the sampled pairs.
        const BINDINGS: u32 = 2 * PAIRS + 1;
        let _guard = test_gpu::lock();
        let Some(adapter) = test_gpu::adapter() else {
            return;
        };
        let capacity = |limits: wgpu::Limits| {
            (
                limits.max_sampled_textures_per_shader_stage,
                limits.max_samplers_per_shader_stage,
                limits.max_bindings_per_bind_group,
                limits.max_storage_textures_per_shader_stage,
            )
        };
        let (textures, samplers, bindings, images) = capacity(adapter.limits());
        let compute_supported = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS);
        let info = adapter.get_info();
        let reported = format!(
            "{info:?}: sampled textures={textures}, samplers={samplers}, group bindings={bindings}, storage images={images}, compute shaders={compute_supported}"
        );
        if textures < PAIRS
            || samplers < PAIRS
            || bindings < BINDINGS
            || images == 0
            || !compute_supported
        {
            let reason = format!(
                "wide sampler fixture needs {PAIRS} pairs, compute shaders and {BINDINGS} compute bindings including one storage image; adapter reported {reported}"
            );
            test_gpu::skip_or_fail(reason);
            return;
        }
        eprintln!("wide sampler adapter {reported}");
        let color_format = wgpu::TextureFormat::Rgba8Unorm;
        let depth_format = wgpu::TextureFormat::Depth32Float;
        let color_usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
        let depth_usage =
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let output_usage = wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC;
        for (format, usage) in [
            (depth_format, depth_usage),
            (color_format, color_usage | output_usage),
        ] {
            let allowed = adapter.get_texture_format_features(format).allowed_usages;
            let missing = usage.difference(allowed);
            if !missing.is_empty() {
                let reason = format!(
                    "wide sampler fixture needs {format:?} {usage:?}; {} / {:?} allows {allowed:?}, missing {missing:?}",
                    info.name, info.backend
                );
                test_gpu::skip_or_fail(reason);
                return;
            }
        }
        let gpu = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_sampled_textures_per_shader_stage: PAIRS,
                max_samplers_per_shader_stage: PAIRS,
                max_bindings_per_bind_group: BINDINGS,
                max_storage_textures_per_shader_stage: 1,
                ..Default::default()
            },
            ..Default::default()
        }))
        .expect("request the eligible wide sampler device");
        let (device, queue) = &gpu;
        let actual = capacity(device.limits());
        eprintln!(
            "wide sampler device (textures, samplers, bindings, storage images) = {actual:?}; features = {:?}",
            device.features()
        );
        assert_eq!(actual, (PAIRS, PAIRS, BINDINGS, 1));

        let texture = |size, mip_level_count, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let color = texture(2, 2, color_format, color_usage);
        for (mip, size, green) in [(0, 2, 0), (1, 1, 255)] {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    mip_level: mip,
                    ..color.as_image_copy()
                },
                &[0, green, 0, 255].repeat((size * size) as usize),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
            );
        }
        let color = color.create_view(&Default::default());
        let depth = texture(2, 1, depth_format, depth_usage).create_view(&Default::default());
        clear_depth_to_a_quarter(device, queue, &depth);

        let sampler = Sampler::new(SamplerFilter::Nearest, SamplerAddress::ClampToEdge);
        let mut layout = BindGroupLayout::builder();
        let mut sampler_layout = SamplerLayout::default();
        let mut entries = Vec::new();
        let mut declarations = String::new();
        let mut samples = String::from("float red = 0.0; float green = 0.0;\n");
        for ordinal in 0..PAIRS {
            let name = format!("Sample{ordinal}");
            layout = layout.sampler(&name, sampler);
            writeln!(declarations, "uniform sampler2D {name};").unwrap();
            let (view, id, sum, channel) = if ordinal < COLORS {
                (&color, 1, "green", "g")
            } else {
                (&depth, 2, "red", "r")
            };
            writeln!(samples, "{sum} += textureLod({name}, uv, 0.25).{channel};").unwrap();
            sampler_layout.record(ordinal, &sampler, view.texture().format(), false);
            entries.push(ResolvedSet1Entry::Texture {
                view_id: id,
                view: view.clone(),
                mips: None,
            });
        }
        // All 65 pairs are read, including depth at ordinal 64. The five depth pairs spill
        // the key; the sixty filterable pairs must keep their vanilla mip blend.
        let value = format!(
            "vec4(red / {}.0, green / {COLORS}.0, 0.0, 1.0)",
            PAIRS - COLORS
        );
        let layout = layout.build().unwrap();
        let fragment = format!(
            "#version 330\n{declarations}in vec2 vUv;\nout vec4 fragColor;\nvoid main() {{ vec2 uv = vUv; {samples} fragColor = {value}; }}\n"
        );
        let (set, quad) = sampled_quad_with_layout(&fragment, false, layout.clone());
        let vbytes = bytemuck::cast_slice(&quad);
        let draw = sampled_quad_draw(entries.clone(), sampler_layout.clone(), 4, vbytes);
        let mut primitives = WorldPrimitives::new(device, (color_format, false));
        let batch = Batch {
            set: Some(&set),
            draws: &[draw],
            transient_vertices: vbytes,
            ..Default::default()
        };
        for _ in 0..2 {
            let pixel =
                render(&gpu, &mut primitives, color_format, batch, STAGES - 1)(SIZE / 2, SIZE / 2);
            eprintln!("wide sampler raster readback: {pixel:?}");
            assert_eq!(pixel, [64.0, 64.0, 0.0, 255.0]);
        }

        let access = StorageImageAccess::WriteOnly;
        let mut compute_layout = layout;
        compute_layout.entries.insert(
            0,
            BindEntry::new("Out", BindingKind::StorageImage { access }),
        );
        let id = Identifier::parse("mod_c3:wide_sampler").unwrap();
        let compute_shader = format!(
            "#version 450\nlayout(local_size_x = 1) in;\nlayout(rgba8) writeonly uniform image2D Out;\n{declarations}void main() {{ vec2 uv = vec2(0.5); {samples} imageStore(Out, ivec2({center}), {value}); }}\n",
            center = SIZE / 2
        );
        let set = ComputeSet::build(
            &[ComputePipeline::builder(id.clone(), id.clone())
                .bind_group_layout(compute_layout)
                .build()],
            2,
            |_| Ok(Some(compute_shader.clone())),
        );
        let compute = &mut primitives.pipelines.compute;
        compute.build(device, &set);
        let slot = set
            .slot(set.resolve(&id).expect("wide compute pipeline is admitted"))
            .unwrap();
        let output = texture(SIZE, 1, color_format, output_usage);
        entries.insert(
            0,
            ResolvedSet1Entry::StorageImage {
                view_id: 3,
                view: output.create_view(&Default::default()),
                format: color_format,
                mips: TargetMips {
                    texture: 3,
                    base_mip: 0,
                    mip_levels: 1,
                    usage: TargetUse::StorageWriteOnly,
                },
            },
        );
        let dispatch = RecordedDispatch {
            slot,
            sampler_layout,
            entries,
            inline: Vec::new(),
            texel: Vec::new(),
            kind: DispatchKind::Direct([1, 1, 1]),
        };
        let mut encoder = device.create_command_encoder(&Default::default());
        compute.record(device, &mut encoder, [&dispatch]);
        let pixel = read_sample::<4>(device, queue, encoder, &output);
        eprintln!("wide sampler compute readback: {pixel:?}");
        assert_eq!(pixel, [64, 64, 0, 255]);
    }

    /// A depth texture bound through `TextureSource::WorldDepth`: the view the renderer makes
    /// for its own depth buffer.
    #[test]
    #[ignore = "daily"]
    fn the_world_depth_binds_to_a_default_sampler_and_reads_nearest() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: 4,
            height: 4,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::default(),
        };
        let view = crate::gfx::Renderer::depth(&device, &config);
        clear_depth_to_a_quarter(&device, &queue, &view);
        draw_sampling_depth(
            &(device, queue),
            view,
            crate::gfx::mod_uniforms::DYNAMIC_VIEW_ID_BIT | 3,
        );
    }

    /// The world depth after the renderer replaced it, as a resize does (#6175): a draw whose
    /// inputs did not otherwise change keeps its set-1 bind group between frames, so the
    /// replacement needs a view ID of its own for the second frame to sample it.
    #[test]
    #[ignore = "daily"]
    fn a_replaced_world_depth_is_sampled_through_a_retained_bind_group() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((adapter, device, queue)) = crate::gfx::test_gpu::optional_device() else {
            return;
        };
        let depth_of = |size: u32, value: f32| {
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: wgpu::TextureFormat::Rgba8Unorm,
                width: size,
                height: size,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
                color_space: wgpu::SurfaceColorSpace::default(),
            };
            let view = crate::gfx::Renderer::depth(&device, &config);
            clear_depth(&device, &queue, &view, value);
            view
        };
        let unused_view = || {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let resources = crate::gfx::mod_gpu::ModGpuResources::new(
            adapter,
            device.clone(),
            queue.clone(),
            Default::default(),
            crate::gfx::mod_gpu::ModFrameState {
                entity_atlas: unused_view(),
                lightmap: unused_view(),
                entity_quad_capacity: crate::gfx::EntityQuadCapacity::from_limits(
                    &device.limits(),
                    false,
                ),
                pack_iris: false,
            },
            // Depth 0.25 is 63.75 of 255, which the frame stores as 64.
            depth_of(4, 0.25),
            None,
        );

        let (set, quad, sampler) = sampled_quad_setup(SAMPLE_DEPTH, false);
        let vbytes = bytemuck::cast_slice(&quad);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let gpu = (device.clone(), queue.clone());
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        // One frame: the quad over the world depth as the mod handles hand it out now.
        let mut frame = || {
            let (view_id, view) = resources.mod_world_depth_texture_view();
            let mut sampler_layout = SamplerLayout::default();
            sampler_layout.record(0, &sampler, view.texture().format(), true);
            let draw = sampled_quad_draw(
                vec![ResolvedSet1Entry::Texture {
                    view_id,
                    view,
                    mips: None,
                }],
                sampler_layout,
                4,
                vbytes,
            );
            let batch = Batch {
                set: Some(&set),
                draws: std::slice::from_ref(&draw),
                transient_vertices: vbytes,
                ..Default::default()
            };
            let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
            [(8, 8), (32, 32), (56, 56)].map(|(x, y)| at(x, y))
        };
        assert_eq!(
            frame(),
            [[64.0, 0.0, 0.0, 255.0]; 3],
            "the first frame reads the first depth"
        );

        // The renderer's resize makes a larger depth and hands it to the mod handles. Depth
        // 0.75 is 191.25 of 255, which the frame stores as 191.
        resources.replace_world_depth(depth_of(8, 0.75));
        assert_eq!(
            frame(),
            [[191.0, 0.0, 0.0, 255.0]; 3],
            "the second frame reads the replacement depth, not the retired one"
        );
    }

    /// A depth texture bound through `TextureSource::RenderTargetDepth`: the depth-only view a
    /// mod's render target resolves for sampling.
    #[test]
    #[ignore = "daily"]
    fn a_render_target_depth_binds_to_a_default_sampler_and_reads_nearest() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let mut targets = crate::gfx::mod_render_targets::ModRenderTargets::default();
        let rt = targets
            .create(
                &device,
                Some("test_mod"),
                &mod_api::RenderTargetDescriptor::rgba8(
                    [4, 4],
                    mod_api::RenderTargetDepth::Depth32Float,
                ),
            )
            .unwrap();
        let attachment = targets
            .resolve_target(Some("test_mod"), rt, 0)
            .unwrap()
            .depth_view
            .unwrap();
        clear_depth_to_a_quarter(&device, &queue, &attachment);
        let (view_id, view) = targets.resolve_depth(Some("test_mod"), rt).unwrap();
        draw_sampling_depth(&(device, queue), view, view_id);
    }

    /// A depth texture bound through `TextureSource::TransientTargetDepth`: the depth view the
    /// frame graph's pool makes for a transient target.
    #[test]
    #[ignore = "daily"]
    fn a_transient_depth_binds_to_a_default_sampler_and_reads_nearest() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let mut pool = crate::gfx::mod_frame_graph::TransientTargetPool::default();
        let transient = pool.acquire(
            &device,
            &mod_api::RenderTargetDescriptor::rgba8(
                [4, 4],
                mod_api::RenderTargetDepth::Depth32Float,
            ),
        );
        let attachment = transient.as_resolved().depth_view.unwrap();
        clear_depth_to_a_quarter(&device, &queue, &attachment);
        let (view_id, view) = transient.depth_view().unwrap();
        draw_sampling_depth(&(device, queue), view, view_id);
    }

    /// A depth texture a test creates itself, with no engine path in between.
    #[test]
    #[ignore = "daily"]
    fn a_depth_texture_binds_to_a_default_sampler_and_reads_nearest() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Depth to sample"),
            size: wgpu::Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = depth.create_view(&Default::default());
        clear_depth_to_a_quarter(&device, &queue, &view);
        draw_sampling_depth(
            &(device, queue),
            view,
            crate::gfx::mod_uniforms::DYNAMIC_VIEW_ID_BIT | 2,
        );
    }
