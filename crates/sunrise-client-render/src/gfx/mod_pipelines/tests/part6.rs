    #[test]
    #[ignore = "daily"]
    fn a_mipmapped_dynamic_texture_sampled_at_a_distance_shows_level_two() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let id = Identifier::parse("mod_c3:mip_tex").unwrap();
        let vsh = "#version 330\n\
            #include <minecraft:projection.glsl>\n\
            #include <minecraft:dynamictransforms.glsl>\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            out vec2 vUv;\n\
            void main() {\n\
                vec2 ndc = vec2(Position.x / 32.0 - 1.0, 1.0 - Position.y / 32.0);\n\
                gl_Position = vec4(ndc, 0.5, 1.0);\n\
                vUv = UV0;\n\
            }\n";
        let fsh = "#version 330\n\
            uniform sampler2D CustomTex;\n\
            in vec2 vUv;\n\
            out vec4 fragColor;\n\
            void main() {\n\
                fragColor = texture(CustomTex, vUv);\n\
            }\n";
        let p = RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        )
        .sampler("CustomTex", {
            let mut sampler = Sampler::new(SamplerFilter::Nearest, SamplerAddress::ClampToEdge);
            sampler.max_lod = Some(3.0);
            sampler
        });
        let set = Pipelines::build(&[p], 1, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(vsh.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(fsh.to_owned()))
            } else {
                Ok(sunrise_mod_pipeline::stubs::read(
                    file.strip_prefix("assets/")
                        .and_then(|r| r.split_once('/'))
                        .map(|(ns, p)| format!("{ns}:{p}"))
                        .as_deref()
                        .unwrap_or(""),
                )
                .map(str::to_owned))
            }
        })
        .expect("textured set-1 pipeline must translate");

        // A 256 x 256 texture of 4 levels (256, 128, 64, 32 wide), each one solid colour, made
        // and filled the way a mod does: a create, then one region write per level.
        let colors: [[u8; 4]; 4] = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        let level_pixels =
            |level: u32| colors[level as usize].repeat(((256 >> level) as usize).pow(2));
        let mut commands = vec![crate::hud::dynamic_textures::Command::Create {
            handle: 1,
            size: [256, 256],
            mip_levels: 4,
            rgba: level_pixels(0),
        }];
        for level in 1..4 {
            commands.push(crate::hud::dynamic_textures::Command::Write {
                handle: 1,
                mip_level: level,
                origin: [0, 0],
                size: [256 >> level; 2],
                rgba: level_pixels(level),
            });
        }
        let store = crate::hud::dynamic_textures::Store::default();
        let mut uploads = crate::gfx::upload::Uploads::new(&device);
        let mut encoder = device.create_command_encoder(&Default::default());
        store.apply(&device, &mut uploads, &mut encoder, None, &commands);
        uploads.finish(&encoder);
        queue.submit([encoder.finish()]);
        let (view, _) = store.view(1).expect("the texture was created");
        let view_id = crate::gfx::mod_uniforms::DYNAMIC_VIEW_ID_BIT | 1;

        let quad = [
            PipelineVertex {
                pos: [0.0, 0.0, 0.0],
                uv: [0.0, 0.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [0.0, 64.0, 0.0],
                uv: [0.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [64.0, 64.0, 0.0],
                uv: [1.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [64.0, 0.0, 0.0],
                uv: [1.0, 0.0],
                color: 0xFFFF_FFFF,
            },
        ];
        let vbytes = bytemuck::cast_slice(&quad);
        let draw_cmd = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..4),
            source: PipelineDrawSource::Transient {
                vertex_ranges: vec![(0, 0..vbytes.len() as u64)],
                index_range: None,
            },
            bindings: Some(ResolvedDrawBindings {
                sampler_layout: SamplerLayout::EMPTY,
                entries: vec![ResolvedSet1Entry::Texture {
                    view_id,
                    view,
                    mips: None,
                }],
                push_constants: None,
            }),
        };

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: std::slice::from_ref(&draw_cmd),
            transient_vertices: vbytes,
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        // The quad is 64 pixels wide for 256 texels: four texels a pixel, level of detail 2.
        for (x, y) in [(8, 8), (32, 32), (56, 56)] {
            assert_near(at(x, y), [0.0, 0.0, 255.0, 255.0], 1.0, "level 2");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn offscreen_render_target_draw_sample_persist_and_resize() {
        let _gpu_lock = crate::gfx::test_gpu::lock();
        let (device, queue) = device().expect("a GPU adapter");

        // Pipeline 0: solid red quad into offscreen target (no set-1 bindings).
        let write_id = Identifier::parse("test:offscreen_write").unwrap();
        let write_vsh = "#version 330\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            out vec4 vColor;\n\
            layout(std140) uniform Projection { mat4 ProjMat; };\n\
            layout(std140) uniform DynamicTransforms {\n\
                mat4 ModelViewMat; mat4 TextureMat; vec4 ColorModulator; vec3 ModelOffset;\n\
            };\n\
            void main() {\n\
                gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);\n\
                vColor = Color;\n\
            }\n";
        let write_fsh = "#version 330\n\
            in vec4 vColor;\n\
            out vec4 fragColor;\n\
            void main() { fragColor = vColor; }\n";

        // Pipeline 1: samples the offscreen target's colour attachment via set-1 sampler.
        let read_id = Identifier::parse("test:offscreen_read").unwrap();
        let read_vsh = "#version 330\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            out vec2 vUv;\n\
            void main() {\n\
                vec2 ndc = vec2(Position.x / 32.0 - 1.0, 1.0 - Position.y / 32.0);\n\
                gl_Position = vec4(ndc, 0.5, 1.0);\n\
                vUv = UV0;\n\
            }\n";
        let read_fsh = "#version 330\n\
            in vec2 vUv;\n\
            uniform sampler2D OffscreenTex;\n\
            out vec4 fragColor;\n\
            void main() { fragColor = texture(OffscreenTex, vUv); }\n";

        let p_write = RenderPipeline::new(
            write_id.clone(),
            write_id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        );
        let p_read = RenderPipeline::new(
            read_id.clone(),
            read_id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        )
        .sampler(
            "OffscreenTex",
            mod_api::Sampler::new(
                mod_api::SamplerFilter::Nearest,
                mod_api::SamplerAddress::ClampToEdge,
            ),
        );

        let set = Pipelines::build(&[p_write, p_read], 1, |file| {
            if file.contains("offscreen_write") && file.ends_with(".vsh") {
                Ok(Some(write_vsh.to_owned()))
            } else if file.contains("offscreen_write") && file.ends_with(".fsh") {
                Ok(Some(write_fsh.to_owned()))
            } else if file.contains("offscreen_read") && file.ends_with(".vsh") {
                Ok(Some(read_vsh.to_owned()))
            } else if file.contains("offscreen_read") && file.ends_with(".fsh") {
                Ok(Some(read_fsh.to_owned()))
            } else {
                Ok(None)
            }
        })
        .expect("offscreen write/read pipelines must translate");

        let mut targets = crate::gfx::mod_render_targets::ModRenderTargets::default();
        let rt = targets
            .create(
                &device,
                Some("test_mod"),
                &mod_api::RenderTargetDescriptor::rgba8(
                    [32, 32],
                    mod_api::RenderTargetDepth::Depth32Float,
                ),
            )
            .expect("create 32x32 RGBA8+D32F target");
        assert_eq!(targets.size(Some("test_mod"), rt), Ok([32, 32]));
        assert_eq!(
            targets.size(Some("other_mod"), rt),
            Err(mod_api::RenderTargetError::NotOwned)
        );

        assert!(targets.resolve_depth(Some("test_mod"), rt).is_ok());

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        primitives
            .pipelines
            .build(&device, &set, None)
            .expect("build offscreen pipelines");

        // Orthographic projection mapping [0..32, 0..32] into clip space [-1..1].
        let ortho32 = Mat4::orthographic_rh(0.0, 32.0, 32.0, 0.0, -1.0, 1.0).to_cols_array();
        // `PipelineVertex.color` packs red in the low byte (0xAABBGGRR).
        let red_quad = [
            PipelineVertex {
                pos: [0.0, 0.0, 0.0],
                uv: [0.0, 0.0],
                color: 0xFF00_00FF,
            },
            PipelineVertex {
                pos: [0.0, 32.0, 0.0],
                uv: [0.0, 1.0],
                color: 0xFF00_00FF,
            },
            PipelineVertex {
                pos: [32.0, 32.0, 0.0],
                uv: [1.0, 1.0],
                color: 0xFF00_00FF,
            },
            PipelineVertex {
                pos: [32.0, 0.0, 0.0],
                uv: [1.0, 0.0],
                color: 0xFF00_00FF,
            },
        ];
        let red_vbytes = bytemuck::cast_slice(&red_quad);
        let write_draw = PipelineDraw {
            slot: 0,
            stage: 0,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..4),
            source: PipelineDrawSource::Transient {
                vertex_ranges: vec![(0, 0..red_vbytes.len() as u64)],
                index_range: None,
            },
            bindings: None,
        };

        // Pass 1: clear to black, draw red quad into offscreen target.
        let resolved_rt = targets.resolve_target(Some("test_mod"), rt, 0).unwrap();
        let pass1 = mod_api::OffscreenPass::new(rt)
            .clear_color_0([0.0, 0.0, 0.0, 1.0])
            .clear_depth(0.0)
            .projection(ortho32);
        let mut enc = device.create_command_encoder(&Default::default());
        primitives.execute_offscreen_pass(
            &device,
            &queue,
            &mut enc,
            &OffscreenPassData {
                pass: &pass1,
                target: &resolved_rt,
                draws: std::slice::from_ref(&write_draw),
                transient_vertices: red_vbytes,
                transient_indices: &[],
                inline_uniforms: &[],
                texel_data: &[],
            },
        );
        // Pass 2: LoadOp::Load (no clear) with zero draws — pixels must persist!
        let pass2 = mod_api::OffscreenPass::new(rt);
        primitives.execute_offscreen_pass(
            &device,
            &queue,
            &mut enc,
            &OffscreenPassData {
                pass: &pass2,
                target: &resolved_rt,
                draws: &[],
                transient_vertices: &[],
                transient_indices: &[],
                inline_uniforms: &[],
                texel_data: &[],
            },
        );
        queue.submit([enc.finish()]);

        // Same-size resize is a no-op that preserves existing contents and view_id.
        let (view_id_before, _, _) = targets.resolve_color(Some("test_mod"), rt, 0).unwrap();
        targets
            .resize(&device, Some("test_mod"), rt, [32, 32])
            .unwrap();
        let (view_id_after_noop, rt_view, _) =
            targets.resolve_color(Some("test_mod"), rt, 0).unwrap();
        assert_eq!(view_id_before, view_id_after_noop);

        // Sample the offscreen target in a world pass and verify the red pixels survived!
        let sample_quad = [
            PipelineVertex {
                pos: [0.0, 0.0, 0.0],
                uv: [0.0, 0.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [0.0, 64.0, 0.0],
                uv: [0.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [64.0, 64.0, 0.0],
                uv: [1.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [64.0, 0.0, 0.0],
                uv: [1.0, 0.0],
                color: 0xFFFF_FFFF,
            },
        ];
        let sample_vbytes = bytemuck::cast_slice(&sample_quad);
        let read_draw = PipelineDraw {
            slot: 1,
            stage: 4,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..4),
            source: PipelineDrawSource::Transient {
                vertex_ranges: vec![(0, 0..sample_vbytes.len() as u64)],
                index_range: None,
            },
            bindings: Some(ResolvedDrawBindings {
                sampler_layout: SamplerLayout::EMPTY,
                entries: vec![ResolvedSet1Entry::Texture {
                    view_id: view_id_after_noop,
                    view: rt_view,
                    mips: None,
                }],
                push_constants: None,
            }),
        };

        // Resize to 64x64 changes dimensions and view_id; destroy retires handle.
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: std::slice::from_ref(&read_draw),
            transient_vertices: sample_vbytes,
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        assert_near(
            at(32, 32),
            [255.0, 0.0, 0.0, 255.0],
            1.0,
            "sampled offscreen red pixel",
        );

        targets
            .resize(&gpu.0, Some("test_mod"), rt, [64, 64])
            .unwrap();
        assert_eq!(targets.size(Some("test_mod"), rt), Ok([64, 64]));
        let (view_id_resized, _, _) = targets.resolve_color(Some("test_mod"), rt, 0).unwrap();
        assert_ne!(view_id_before, view_id_resized);
        targets.release(Some("test_mod"), rt).unwrap();
        assert_eq!(
            targets.size(Some("test_mod"), rt),
            Err(mod_api::RenderTargetError::Stale)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn a_glsl_image_store_writes_one_mip_level_of_a_render_target() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let id = Identifier::parse("mod_mips:store").unwrap();
        let vsh = "#version 330\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            void main() {\n\
                vec2 ndc = vec2(Position.x / 32.0 - 1.0, 1.0 - Position.y / 32.0);\n\
                gl_Position = vec4(ndc, 0.5, 1.0);\n\
            }\n";
        let fsh = "#version 330\n\
            layout(r32f) writeonly uniform image2D Next;\n\
            out vec4 fragColor;\n\
            void main() {\n\
                imageStore(Next, ivec2(0), vec4(0.25));\n\
                imageStore(Next, ivec2(1, 0), vec4(0.5));\n\
                fragColor = vec4(1.0);\n\
            }\n";
        let pipeline = RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        )
        .bind_group_layout(
            mod_api::BindGroupLayout::builder()
                .entry(mod_api::BindEntry::new(
                    "Next",
                    mod_api::BindingKind::StorageImage {
                        access: mod_api::StorageImageAccess::WriteOnly,
                    },
                ))
                .build()
                .unwrap(),
        );
        let set = Pipelines::build(&[pipeline], 1, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(vsh.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(fsh.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        })
        .expect("a write-only storage image pipeline must translate");

        // A 4 x 4 pyramid of three levels: level 1 is 2 x 2.
        let mut targets = crate::gfx::mod_render_targets::ModRenderTargets::default();
        let target = targets
            .create(
                &device,
                None,
                &mod_api::RenderTargetDescriptor::new([4, 4])
                    .color_target(mod_api::RenderTargetFormat::R32Float)
                    .mip_levels(3)
                    .storage(mod_api::StorageImageAccess::WriteOnly),
            )
            .expect("a mip-chained R32Float write-only storage target");
        let (view_id, view, format, mips) = targets
            .resolve_storage_image(
                None,
                mod_api::StorageImageAccess::WriteOnly,
                mod_api::StorageImageBinding::new(target, 0, 1),
            )
            .unwrap();

        let quad =
            [[0.0, 0.0], [0.0, 64.0], [64.0, 64.0], [64.0, 0.0]].map(|[x, y]| PipelineVertex {
                pos: [x, y, 0.0],
                uv: [0.0, 0.0],
                color: 0xFFFF_FFFF,
            });
        let vbytes = bytemuck::cast_slice(&quad);
        let draw = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..4),
            source: PipelineDrawSource::Transient {
                vertex_ranges: vec![(0, 0..vbytes.len() as u64)],
                index_range: None,
            },
            bindings: Some(ResolvedDrawBindings {
                sampler_layout: SamplerLayout::EMPTY,
                entries: vec![ResolvedSet1Entry::StorageImage {
                    view_id,
                    view,
                    format,
                    mips,
                }],
                push_constants: None,
            }),
        };
        let frame_format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (frame_format, false));
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: std::slice::from_ref(&draw),
            transient_vertices: vbytes,
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, frame_format, batch, STAGES - 1);
        assert_near(
            at(32, 32),
            [255.0, 255.0, 255.0, 255.0],
            1.0,
            "the draw ran",
        );

        // Read level 1 (2 x 2) and the single texel of level 0 back.
        let (device, queue) = &gpu;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 1024,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let texture = targets.color_texture(target, 0).unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        for (mip, offset, size) in [(1, 0, 2), (0, 512, 1)] {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(256),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 1,
                },
            );
        }
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.slice(..).get_mapped_range().unwrap().to_vec();
        let texel =
            |offset: usize| f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
        // The shader wrote two texels of level 1; the others and level 0 keep their zeroes.
        assert_eq!(texel(0), 0.25, "level 1 texel (0, 0)");
        assert_eq!(texel(4), 0.5, "level 1 texel (1, 0)");
        assert_eq!(texel(256), 0.0, "level 1 texel (0, 1)");
        assert_eq!(texel(260), 0.0, "level 1 texel (1, 1)");
        assert_eq!(texel(512), 0.0, "level 0 texel (0, 0)");
    }

    fn draw_prepared_run_samples<const N: usize>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        primitives: &WorldPrimitives,
        format: wgpu::TextureFormat,
        clear: wgpu::Color,
        oit: Option<super::super::oit::Stage>,
        range: std::ops::Range<u32>,
    ) -> [[u8; N]; 2] {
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
        let color = texture(
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let color_view = color.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: oit.is_none().then_some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            assert!(primitives.draw_prepared(
                &mut pass,
                oit,
                &[world_primitives::DrawRanges {
                    pipeline_runs: range,
                    ..Default::default()
                }],
            ));
        }
        read_sample_at::<N>(device, queue, encoder, &color, &[[16, 32], [48, 32]])
            .try_into()
            .unwrap()
    }

    #[test]
    #[ignore = "daily"]
    fn prepared_run_ranges_after_rejected_run_draw_their_own_pipeline() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let solid = |r, g| {
            format!(
                "#version 330\nout vec4 fragColor;\nvoid main() {{ fragColor = vec4({r}, {g}, 0.0, 1.0); }}\n"
            )
        };
        let (red, green) = (solid("1.0", "0.0"), solid("0.0", "1.0"));
        let set = load(
            6670,
            &[
                (
                    "void nothing() {}",
                    PipelineBlend::Opaque,
                    WorldDepth::ThroughWalls,
                ),
                (&red, PipelineBlend::Opaque, WorldDepth::ThroughWalls),
                (&green, PipelineBlend::Opaque, WorldDepth::ThroughWalls),
            ],
        );
        assert!(set.built()[0].is_none());

        let vertices = [
            quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
            quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
            quad([32.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
        ]
        .concat();
        let runs: [PipelineRun; 3] = std::array::from_fn(|slot| PipelineRun {
            slot: slot as u32,
            stage: 0,
            quads: 1,
            modifier_stack: 0,
        });

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        primitives.pipelines.build(&device, &set, None).unwrap();
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        assert!(primitives.prepare(
            &device,
            &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes),
            &world_primitives::Batch {
                pipelines: Batch {
                    set: Some(&set),
                    vertices: &vertices,
                    runs: &runs,
                    ..Default::default()
                },
                ..Default::default()
            },
            view_proj(),
            [SIZE, SIZE],
            &atlas.create_view(&Default::default()),
            None,
        ));
        assert_eq!(primitives.pipelines.runs.len(), 2);

        // Prepared pack fallback checks (`has_unbound_prepared`) must resolve submitted indices too.
        assert!(!primitives.pipelines.has_unbound_prepared(0..1, 0..0, &[]));
        assert!(!primitives.pipelines.has_unbound_prepared(1..2, 0..0, &[1]));
        assert!(primitives.pipelines.has_unbound_prepared(1..2, 0..0, &[2]));
        assert!(primitives.pipelines.has_unbound_prepared(2..3, 0..0, &[1]));
        assert!(!primitives.pipelines.has_unbound_prepared(2..3, 0..0, &[2]));

        let sample = |range| {
            draw_prepared_run_samples::<4>(
                &device,
                &queue,
                &primitives,
                format,
                wgpu::Color::BLACK,
                None,
                range,
            )
        };
        assert_eq!(
            sample(0..1),
            [[0, 0, 0, 255], [0, 0, 0, 255]],
            "rejected submitted run 0 must draw nothing"
        );
        assert_eq!(
            sample(1..2),
            [[255, 0, 0, 255], [0, 0, 0, 255]],
            "submitted run 1 must draw slot 1 (red) after run 0 was rejected"
        );
        assert_eq!(
            sample(2..3),
            [[0, 0, 0, 255], [0, 255, 0, 255]],
            "submitted run 2 must draw slot 2 (green) instead of clamping past self.runs.len()"
        );
    }
