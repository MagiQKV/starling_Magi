    /// A textured pipeline samples a 2x1 sprite's two texels across its quad via
    /// `<sunrise:pipeline_sprite.glsl>`'s `sampleSprite(texCoord0)`, and one naming half the
    /// atlas samples only that sprite's part, repeating it past 1.
    #[test]
    #[ignore = "daily"]
    fn textured_pipelines_sample_their_file_or_their_sprite() {
        use mod_api::PipelineTexture;
        use wgpu::util::DeviceExt;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let (device, queue) = (&gpu.0, &gpu.1);
        let sample = "\
#version 330
#include <sunrise:pipeline_sprite.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = sampleSprite(texCoord0);
}
";
        let id = |slot: usize| Identifier::parse(&format!("test:p{slot}")).unwrap();
        let shader_id = |slot: usize| Identifier::parse(&format!("test:core/p{slot}")).unwrap();
        let state = (PipelineBlend::Translucent, WorldDepth::Tested);
        let pipeline =
            |slot| RenderPipeline::new(id(slot), shader_id(slot), state.0, state.1).optional();
        let registered = [
            pipeline(0).textured(PipelineTexture::Sprite(id(0))),
            pipeline(1).textured(PipelineTexture::Sprite(id(1))),
            pipeline(2).textured(PipelineTexture::Sprite(
                Identifier::parse("test:none").unwrap(),
            )),
            pipeline(3),
        ];
        let red_green = vec![255, 0, 0, 255, 0, 255, 0, 255];
        let set = Pipelines::build(&registered, 7, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with("p3.fsh") {
                Ok(Some(PASS.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(sample.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        })
        .unwrap();
        let atlas = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 2,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &red_green,
        );
        let atlas = atlas.create_view(&Default::default());
        let sprite = |name: &str| match name {
            "test:p0" => Some([0.0, 0.0, 1.0, 1.0]),
            "test:p1" => Some([0.5, 0.0, 1.0, 1.0]),
            _ => None,
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(device, (format, false));
        let sources = TextureSources {
            atlas: &atlas,
            sprite: &sprite,
        };
        primitives
            .pipelines
            .build(device, &set, Some(sources))
            .unwrap();
        assert_eq!(
            set.resolve(&id(2)),
            Err(mod_api::RenderPipelineError::Invalid),
            "a sprite the atlas lacks"
        );
        assert!(
            primitives.pipelines.pipelines[0]
                .as_ref()
                .unwrap()
                .source
                .sprite
                .is_some()
        );
        assert!(
            !primitives.pipelines.pipelines[3]
                .as_ref()
                .unwrap()
                .source
                .sprite
                .is_some()
        );
        let mut vertices = Vec::new();
        for (row, slot) in [(0.0, 0), (16.0, 1), (32.0, 3)] {
            let mut quad = quad([0.0, row, 64.0, row + 16.0], 2.0, [255, 255, 255, 255]);
            if slot == 1 {
                quad.iter_mut().for_each(|v| v.uv[0] *= 2.0);
            }
            vertices.extend(quad);
        }
        let runs = [0, 1, 3].map(|slot| PipelineRun {
            slot,
            stage: 4,
            quads: 1,
            modifier_stack: 0,
        });
        let pixel = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        let (red, green) = ([255.0, 0.0, 0.0, 255.0], [0.0, 255.0, 0.0, 255.0]);
        assert_near(pixel(8, 8), red, 1.0, "the 2x1 sprite's left texel");
        assert_near(pixel(56, 8), green, 1.0, "the 2x1 sprite's right texel");
        assert_near(pixel(8, 24), green, 1.0, "the sprite, not the atlas's red");
        assert_near(pixel(40, 24), green, 1.0, "the sprite repeated");
        assert_near(pixel(8, 40), [255.0; 4], 1.0, "the untextured pipeline");
    }

    #[test]
    #[ignore = "daily"]
    fn pipeline_quads_chunk_across_small_max_buffer_size_and_preserve_order() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        let limit = 20 * 1024;
        let gpu = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_buffer_size: limit,
                max_uniform_buffer_binding_size: limit,
                max_storage_buffer_binding_size: limit,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .expect("GPU device with small max_buffer_size");
        let set = load(
            77,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let quad_bytes = 4 * std::mem::size_of::<PipelineVertex>() as u64;
        let max_quads = world_primitives::VertexPages::limit(limit, quad_bytes);
        assert!(max_quads > 0);
        let first_count = max_quads + 20;
        let mut vertices = Vec::with_capacity((first_count as usize + 1) * 4);
        for _ in 0..first_count {
            vertices.extend_from_slice(&quad([0.0, 0.0, 64.0, 64.0], 2.0, [255, 0, 0, 255]));
        }
        vertices.extend_from_slice(&quad([32.0, 0.0, 64.0, 64.0], 2.0, [0, 255, 0, 255]));
        let runs = [
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: first_count,
                modifier_stack: 0,
            },
            PipelineRun {
                slot: 0,
                stage: (STAGES - 1) as u32,
                quads: 1,
                modifier_stack: 0,
            },
        ];
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        assert!(primitives.pipelines.vertices.buffers.len() >= 2);
        assert!(
            primitives
                .pipelines
                .vertices
                .buffers
                .iter()
                .all(|buffer| buffer.size() <= limit)
        );
        assert_eq!(at(16, 32), [255.0, 0.0, 0.0, 255.0], "earlier stage");
        assert_eq!(
            at(48, 32),
            [0.0, 255.0, 0.0, 255.0],
            "later stage over earlier stage"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn modifier_through_walls_nested_outermost_wins_and_refused_line_skips_only_its_runs() {
        use mod_api::PipelineModifier;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // Request a device WITHOUT POLYGON_MODE_LINE so a Line modifier is guaranteed refused.
        let gpu = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            ..Default::default()
        }))
        .expect("GPU device without POLYGON_MODE_LINE");

        let set = load(
            91,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let modifiers = [
            PipelineModifier::new(Identifier::parse("test:xray").unwrap())
                .depth(WorldDepth::ThroughWalls),
            PipelineModifier::new(Identifier::parse("test:tested").unwrap())
                .depth(WorldDepth::Tested),
            PipelineModifier::new(Identifier::parse("test:wireframe").unwrap())
                .polygon(PolygonMode::Line),
        ];
        let mut stacks = ModifierStacks::new();
        let xray = stacks.intern(&[0]);
        // Nested: outer = xray (0), inner = tested (1) -> outermost (xray) wins!
        let nested_xray = stacks.intern(&[0, 1]);
        // Nested: outer = tested (1), inner = xray (0) -> outermost (tested) wins!
        let nested_tested = stacks.intern(&[1, 0]);
        let wireframe = stacks.intern(&[2]);

        // render() puts a nearer depth wall on x=16..32 at z=4.0 (quads at z=8.0 are behind it).
        let vertices = [
            // Behind wall, with xray modifier -> visible red.
            quad([16.0, 0.0, 24.0, 32.0], 8.0, [255, 0, 0, 255]),
            // Behind wall, nested [xray, tested] -> outermost xray wins -> visible green.
            quad([24.0, 0.0, 32.0, 32.0], 8.0, [0, 255, 0, 255]),
            // Behind wall, nested [tested, xray] -> outermost tested wins -> hidden by wall.
            quad([16.0, 32.0, 32.0, 64.0], 8.0, [0, 0, 255, 255]),
            // Refused Line modifier on right half -> skipped, leaving clear colour.
            quad([32.0, 0.0, 48.0, 64.0], 2.0, [255, 255, 0, 255]),
            // Unmodified quad beside refused run -> still draws normally!
            quad([48.0, 0.0, 64.0, 64.0], 2.0, [0, 255, 255, 255]),
        ]
        .concat();
        let runs = [
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: xray,
            },
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: nested_xray,
            },
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: nested_tested,
            },
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: wireframe,
            },
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: 0,
            },
        ];
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                modifiers: Some(&stacks),
                modifier_defs: Some(&modifiers),
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        let clear = [64.0, 64.0, 64.0, 255.0];
        assert_near(
            at(20, 16),
            [255.0, 0.0, 0.0, 255.0],
            1.0,
            "ThroughWalls modifier draws behind nearer depth",
        );
        assert_near(
            at(28, 16),
            [0.0, 255.0, 0.0, 255.0],
            1.0,
            "nested [xray, tested]: outermost ThroughWalls wins",
        );
        assert_near(
            at(24, 48),
            clear,
            0.0,
            "nested [tested, xray]: outermost Tested wins and hides behind wall",
        );
        assert_near(
            at(40, 32),
            clear,
            0.0,
            "refused Line modifier variant skips its run",
        );
        assert_near(
            at(56, 32),
            [0.0, 255.0, 255.0, 255.0],
            1.0,
            "other runs still draw beside a refused modifier variant",
        );
    }

    /// The frame's interned stack ids restart every frame; a stack id reused by a different
    /// stack in the next frame must draw with its own state, not the first frame's variant.
    #[test]
    #[ignore = "daily"]
    fn a_stack_id_reused_by_a_different_stack_next_frame_draws_with_the_new_stack() {
        use mod_api::PipelineModifier;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let set = load(
            93,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let modifiers = [
            PipelineModifier::new(Identifier::parse("test:xray").unwrap())
                .depth(WorldDepth::ThroughWalls),
            PipelineModifier::new(Identifier::parse("test:tested").unwrap())
                .depth(WorldDepth::Tested),
        ];
        // A quad behind the wall `render` puts on x=16..32 at z=4.
        let vertices = quad([16.0, 0.0, 24.0, 32.0], 8.0, [255, 0, 0, 255]);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let mut frame = |slots: &[u32]| {
            let mut stacks = ModifierStacks::new();
            let id = stacks.intern(slots);
            assert_eq!(id, 1, "both frames intern their stack as id 1");
            let runs = [PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: id,
            }];
            render(
                &gpu,
                &mut primitives,
                format,
                Batch {
                    set: Some(&set),
                    vertices: &vertices,
                    runs: &runs,
                    modifiers: Some(&stacks),
                    modifier_defs: Some(&modifiers),
                    time: 0.0,
                    ..Default::default()
                },
                STAGES - 1,
            )(20, 16)
        };
        assert_near(
            frame(&[0]),
            [255.0, 0.0, 0.0, 255.0],
            1.0,
            "frame 1: the ThroughWalls stack draws behind the wall",
        );
        assert_near(
            frame(&[1]),
            [64.0, 64.0, 64.0, 255.0],
            0.0,
            "frame 2: the same id now names the Tested stack, so the wall hides the quad",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn opaque_pipeline_writes_solid_color_without_blending() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let registered = [RenderPipeline::new(
            Identifier::parse("test:opaque").unwrap(),
            Identifier::parse("test:core/opaque").unwrap(),
            PipelineBlend::Opaque,
            WorldDepth::Tested,
        )
        .depth_write(true)
        .optional()];
        let set = Pipelines::build(&registered, 92, |file| match file {
            "assets/test/shaders/core/opaque.vsh" => Ok(Some(VSH.to_owned())),
            "assets/test/shaders/core/opaque.fsh" => Ok(Some(PASS.to_owned())),
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        // Half-alpha red quad: Opaque writes raw RGB (255, 0, 0) instead of alpha-blending with clear 64.
        let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255, 0, 0, 128]);
        let runs = [PipelineRun {
            slot: 0,
            stage: 0,
            quads: 1,
            modifier_stack: 0,
        }];
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        assert_near(
            at(32, 32),
            [255.0, 0.0, 0.0, 128.0],
            1.0,
            "Opaque writes raw colour without alpha blending",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn depth_bias_lifts_coplanar_quad_over_wall_and_strict_greater_rejects_without_bias() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let registered = [
            RenderPipeline::new(
                Identifier::parse("test:unbiased").unwrap(),
                Identifier::parse("test:core/unbiased").unwrap(),
                PipelineBlend::Opaque,
                WorldDepth::Tested,
            )
            .depth_compare(DepthCompare::Greater)
            .optional(),
            RenderPipeline::new(
                Identifier::parse("test:biased").unwrap(),
                Identifier::parse("test:core/biased").unwrap(),
                PipelineBlend::Opaque,
                WorldDepth::Tested,
            )
            .depth_compare(DepthCompare::Greater)
            .depth_bias(100, 1.0)
            .optional(),
        ];
        let set = Pipelines::build(&registered, 93, |file| match file {
            "assets/test/shaders/core/unbiased.vsh" | "assets/test/shaders/core/biased.vsh" => {
                Ok(Some(VSH.to_owned()))
            }
            "assets/test/shaders/core/unbiased.fsh" | "assets/test/shaders/core/biased.fsh" => {
                Ok(Some(PASS.to_owned()))
            }
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        // render() clears depth to the wall at z = 5.0.
        // Left half: coplanar at z = 5.0 with DepthCompare::Greater and no bias -> rejected.
        // Right half: coplanar at z = 5.0 with DepthCompare::Greater and positive bias -> lifted.
        let vertices = [
            quad([0.0, 0.0, 32.0, 64.0], 5.0, [255, 0, 0, 255]),
            quad([32.0, 0.0, 64.0, 64.0], 5.0, [0, 255, 0, 255]),
        ]
        .concat();
        let runs = [
            PipelineRun {
                slot: 0,
                stage: 0,
                quads: 1,
                modifier_stack: 0,
            },
            PipelineRun {
                slot: 1,
                stage: 0,
                quads: 1,
                modifier_stack: 0,
            },
        ];
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        assert_near(
            at(16, 32),
            [64.0, 64.0, 64.0, 255.0],
            1.0,
            "coplanar quad without bias fails strict Greater against wall",
        );
        assert_near(
            at(48, 32),
            [0.0, 255.0, 0.0, 255.0],
            1.0,
            "positive depth bias lifts coplanar quad over wall",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn custom_blend_invert_produces_exact_inverted_pixels() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let registered = [RenderPipeline::new(
            Identifier::parse("test:invert").unwrap(),
            Identifier::parse("test:core/invert").unwrap(),
            PipelineBlend::Custom(BlendFunction::INVERT),
            WorldDepth::ThroughWalls,
        )
        .optional()];
        let set = Pipelines::build(&registered, 94, |file| match file {
            "assets/test/shaders/core/invert.vsh" => Ok(Some(VSH.to_owned())),
            "assets/test/shaders/core/invert.fsh" => Ok(Some(PASS.to_owned())),
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        // Clear is 64/255; BlendFunction::INVERT with red (255, 0, 0, 255):
        // R = 1*(1 - 64/255) + (64/255)*0 = 191/255, G = B = 64/255, A = 255.
        let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255, 0, 0, 255]);
        let runs = [PipelineRun {
            slot: 0,
            stage: 0,
            quads: 1,
            modifier_stack: 0,
        }];
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        assert_near(
            at(32, 32),
            [191.0, 64.0, 64.0, 255.0],
            1.5,
            "BlendFunction::INVERT inverts cleared destination with red source",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn depthless_triangles_and_debug_lines_draw_expected_pixels() {
        use wgpu::util::DeviceExt;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let registered = [
            RenderPipeline::new(
                Identifier::parse("test:tri").unwrap(),
                Identifier::parse("test:core/tri").unwrap(),
                PipelineBlend::Opaque,
                WorldDepth::ThroughWalls,
            )
            .depth_stencil(None)
            .topology(PrimitiveTopology::Triangles)
            .optional(),
            RenderPipeline::new(
                Identifier::parse("test:line").unwrap(),
                Identifier::parse("test:core/line").unwrap(),
                PipelineBlend::Opaque,
                WorldDepth::ThroughWalls,
            )
            .depth_stencil(None)
            .topology(PrimitiveTopology::DebugLines)
            .optional(),
        ];
        let set = Pipelines::build(&registered, 95, |file| match file {
            "assets/test/shaders/core/tri.vsh" | "assets/test/shaders/core/line.vsh" => {
                Ok(Some(VSH.to_owned()))
            }
            "assets/test/shaders/core/tri.fsh" | "assets/test/shaders/core/line.fsh" => {
                Ok(Some(PASS.to_owned()))
            }
            other => Ok(stub_asset(other)),
        })
        .unwrap();

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut mod_pipelines = ModPipelines::new(&device, (format, false));
        mod_pipelines.build(&device, &set, None).unwrap();
        let blocks = fallback_vanilla_blocks(view_proj(), [SIZE, SIZE], 0.0);
        queue.write_buffer(&mod_pipelines.vanilla, 0, &blocks);

        // Build test vertices:
        // - Triangle on top-left (x=0..32, y=0..32) in red.
        // - Horizontal DebugLines across y=48 (x=4..60) in blue.
        let tri_quad = quad([0.0, 0.0, 32.0, 32.0], 2.0, [255, 0, 0, 255]);
        let tri_verts = [tri_quad[0], tri_quad[1], tri_quad[2]];
        let line_quad = quad([4.0, 48.5, 60.0, 49.5], 2.0, [0, 0, 255, 255]);
        let line_verts = [line_quad[0], line_quad[3]];

        let tri_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&tri_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let line_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&line_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let color = device.create_texture(&wgpu::TextureDescriptor {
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
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let color_view = color.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: CLEAR,
                            g: CLEAR,
                            b: CLEAR,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            // Draw Triangles
            let tri_c = mod_pipelines.pipelines[0].as_ref().unwrap();
            pass.set_pipeline(&tri_c.pipeline);
            pass.set_bind_group(0, &tri_c.source.group, &[]);
            pass.set_vertex_buffer(0, tri_buf.slice(..));
            pass.draw(0..3, 0..1);

            // Draw DebugLines
            let line_c = mod_pipelines.pipelines[1].as_ref().unwrap();
            pass.set_pipeline(&line_c.pipeline);
            pass.set_bind_group(0, &line_c.source.group, &[]);
            pass.set_vertex_buffer(0, line_buf.slice(..));
            pass.draw(0..2, 0..1);
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIZE * SIZE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * 4),
                    rows_per_image: None,
                },
            },
            color.size(),
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: u32, y: u32| -> [f32; 4] {
            let i = ((y * SIZE + x) * 4) as usize;
            std::array::from_fn(|c| f32::from(bytes[i + c]))
        };
        assert_near(
            at(8, 24),
            [255.0, 0.0, 0.0, 255.0],
            1.0,
            "depthless Triangles draws red triangle",
        );
        assert_near(
            at(32, 48),
            [0.0, 0.0, 255.0, 255.0],
            1.0,
            "depthless DebugLines draws horizontal blue line",
        );
    }
