    /// Retained GPU `MeshRef` with a compact 8-byte vertex format (`Uint8x4` + `Unorm8x4`) and
    /// `Uint16` index buffer draws identically across two frames without re-uploading, and
    /// returns `MeshError::Stale` after `release` (#1159).
    #[test]
    #[ignore = "daily"]
    fn retained_compact_8byte_mesh_draws_two_frames_and_release_returns_stale() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let vsh = "\
#version 330
in uvec4 PackedPos;
in vec4 PackedColor;
out vec4 vertexColor;
void main() {
    vec2 ndc = vec2(float(PackedPos.x) / 32.0 - 1.0, 1.0 - float(PackedPos.y) / 32.0);
    gl_Position = vec4(ndc, 0.5, 1.0);
    vertexColor = PackedColor;
}
";
        let fsh = "\
#version 330
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = vertexColor;
}
";
        let compact_fmt = VertexFormat::builder(VertexStepMode::Vertex)
            .attribute("PackedPos", VertexAttributeFormat::Uint8x4)
            .attribute("PackedColor", VertexAttributeFormat::Unorm8x4)
            .build()
            .unwrap();
        assert_eq!(compact_fmt.stride, 8);
        let id = Identifier::parse("example:compact_mesh").unwrap();
        let reg = [RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            WorldDepth::ThroughWalls,
        )
        .topology(PrimitiveTopology::Triangles)
        .vertex_binding(0, compact_fmt)];
        let set = Pipelines::build(&reg, 1, |file| {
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
        .unwrap();

        #[repr(C)]
        #[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
        struct CompactVertex {
            pos: [u8; 4],
            color: [u8; 4],
        }
        let verts = [
            CompactVertex {
                pos: [0, 0, 0, 0],
                color: [20, 220, 40, 255],
            },
            CompactVertex {
                pos: [0, 64, 0, 0],
                color: [20, 220, 40, 255],
            },
            CompactVertex {
                pos: [64, 64, 0, 0],
                color: [20, 220, 40, 255],
            },
            CompactVertex {
                pos: [64, 0, 0, 0],
                color: [20, 220, 40, 255],
            },
        ];
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
        let vb_inits = [mod_api::MeshBufferInit::from_bytes(
            8,
            bytemuck::cast_slice(&verts),
        )];
        let desc = mod_api::MeshDescriptor::new(&vb_inits).with_indices(
            mod_api::MeshIndexInit::from_bytes(IndexFormat::Uint16, bytemuck::cast_slice(&indices)),
        );
        let mut meshes = crate::gfx::mod_meshes::ModMeshes::default();
        let mesh = meshes.create_mesh(&device, &queue, None, &desc).unwrap();
        let mesh_draw = MeshDraw::indexed(0..6, 0);
        let resolved = meshes
            .resolve_draw(
                None,
                mesh,
                set.vertex_bindings(0).unwrap(),
                PrimitiveTopology::Triangles,
                &mesh_draw,
            )
            .unwrap();

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let draw_cmd = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: mesh_draw.clone(),
            source: PipelineDrawSource::Retained(resolved),
            bindings: None,
        };
        let gpu = (device, queue);
        for frame in 0..2 {
            let batch = Batch {
                set: Some(&set),
                draws: std::slice::from_ref(&draw_cmd),
                time: 0.0,
                ..Default::default()
            };
            let px = render(&gpu, &mut primitives, format, batch, STAGES - 1)(32, 32);
            assert_near(
                px,
                [20.0, 220.0, 40.0, 255.0],
                1.0,
                &format!("retained compact 8-byte mesh frame {frame}"),
            );
        }

        meshes.release(None, mesh).unwrap();
        assert_eq!(
            meshes
                .resolve_draw(
                    None,
                    mesh,
                    set.vertex_bindings(0).unwrap(),
                    PrimitiveTopology::Triangles,
                    &mesh_draw,
                )
                .unwrap_err(),
            mod_api::PipelineDrawError::Mesh(mod_api::MeshError::Stale)
        );
    }

    #[test]
    fn fan_emulation_makes_a_triangle_list_of_n_minus_two_triangles_from_vertex_zero() {
        assert_eq!(fan_indices_for(0), Vec::<u32>::new());
        assert_eq!(fan_indices_for(2), Vec::<u32>::new());
        assert_eq!(fan_indices_for(3), vec![0, 1, 2]);
        let five = fan_indices_for(5);
        assert_eq!(five, vec![0, 1, 2, 0, 2, 3, 0, 3, 4]);
        assert_eq!(
            five.len() as u32,
            PrimitiveTopology::TriangleFan.index_count(5)
        );
    }

    /// A `TriangleFan` pipeline draws its four vertices through the engine's fan index buffer.
    #[test]
    #[ignore = "daily"]
    fn triangle_fan_draws_a_quad_through_the_engine_fan_index_buffer() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let vsh = "\
#version 330
in vec2 LocalPos;
void main() {
    vec2 ndc = vec2(LocalPos.x / 32.0 - 1.0, 1.0 - LocalPos.y / 32.0);
    gl_Position = vec4(ndc, 0.5, 1.0);
}
";
        let fsh = "\
#version 330
out vec4 fragColor;
void main() {
    fragColor = vec4(0.0, 1.0, 0.0, 1.0);
}
";
        let fmt = VertexFormat::builder(VertexStepMode::Vertex)
            .attribute("LocalPos", VertexAttributeFormat::Float32x2)
            .build()
            .unwrap();
        let id = Identifier::parse("example:fan").unwrap();
        let reg = [RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            WorldDepth::ThroughWalls,
        )
        .topology(PrimitiveTopology::TriangleFan)
        .vertex_binding(0, fmt)];
        let set = Pipelines::build(&reg, 1, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(vsh.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(fsh.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        })
        .unwrap();

        // The fan's corners, as a quad in the top-left quarter of the 64 px target.
        let corners: [[f32; 2]; 4] = [[0.0, 0.0], [32.0, 0.0], [32.0, 32.0], [0.0, 32.0]];
        let inits = [mod_api::MeshBufferInit::from_bytes(
            8,
            bytemuck::cast_slice(&corners),
        )];
        let desc = mod_api::MeshDescriptor::new(&inits);
        let mut meshes = crate::gfx::mod_meshes::ModMeshes::default();
        let mesh = meshes.create_mesh(&device, &queue, None, &desc).unwrap();
        let mesh_draw = MeshDraw::vertices(0..4);
        let resolved = meshes
            .resolve_draw(
                None,
                mesh,
                set.vertex_bindings(0).unwrap(),
                PrimitiveTopology::TriangleFan,
                &mesh_draw,
            )
            .unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let draw_cmd = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: mesh_draw,
            source: PipelineDrawSource::Retained(resolved),
            bindings: None,
        };
        let gpu = (device, queue);
        let at = render(
            &gpu,
            &mut primitives,
            format,
            Batch {
                set: Some(&set),
                draws: std::slice::from_ref(&draw_cmd),
                time: 0.0,
                ..Default::default()
            },
            STAGES - 1,
        );
        assert_near(
            at(24, 8),
            [0.0, 255.0, 0.0, 255.0],
            1.0,
            "the fan's second triangle covers the quad's upper right",
        );
        assert_near(
            at(8, 24),
            [0.0, 255.0, 0.0, 255.0],
            1.0,
            "the fan's first triangle covers the quad's lower left",
        );
        assert_near(
            at(48, 48),
            [64.0, 64.0, 64.0, 255.0],
            0.0,
            "outside the fan keeps the clear colour",
        );
    }

    /// Multi-binding vertex format with `VertexStepMode::Instance` draws 4 offset coloured
    /// quads in a single instanced draw call (#1159).
    #[test]
    #[ignore = "daily"]
    fn instanced_vertex_binding_draws_four_offset_quads_in_one_draw_call() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let vsh = "\
#version 330
in vec2 LocalPos;
in vec2 InstOffset;
in vec4 InstColor;
out vec4 vertexColor;
void main() {
    vec2 p = LocalPos + InstOffset;
    vec2 ndc = vec2(p.x / 32.0 - 1.0, 1.0 - p.y / 32.0);
    gl_Position = vec4(ndc, 0.5, 1.0);
    vertexColor = InstColor;
}
";
        let fsh = "\
#version 330
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = vertexColor;
}
";
        let vert_fmt = VertexFormat::builder(VertexStepMode::Vertex)
            .attribute("LocalPos", VertexAttributeFormat::Float32x2)
            .build()
            .unwrap();
        let inst_fmt = VertexFormat::builder(VertexStepMode::Instance)
            .attribute("InstOffset", VertexAttributeFormat::Float32x2)
            .attribute("InstColor", VertexAttributeFormat::Unorm8x4)
            .build()
            .unwrap();
        let id = Identifier::parse("example:instanced").unwrap();
        let reg = [RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            WorldDepth::ThroughWalls,
        )
        .topology(PrimitiveTopology::Quads)
        .vertex_binding(0, vert_fmt)
        .vertex_binding(1, inst_fmt)];
        let set = Pipelines::build(&reg, 1, |file| {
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
        .unwrap();

        let unit_quad: [[f32; 2]; 4] = [[0.0, 0.0], [0.0, 32.0], [32.0, 32.0], [32.0, 0.0]];
        #[repr(C)]
        #[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
        struct InstanceRec {
            offset: [f32; 2],
            color: [u8; 4],
        }
        let instances = [
            InstanceRec {
                offset: [0.0, 0.0],
                color: [255, 0, 0, 255],
            },
            InstanceRec {
                offset: [32.0, 0.0],
                color: [0, 255, 0, 255],
            },
            InstanceRec {
                offset: [0.0, 32.0],
                color: [0, 0, 255, 255],
            },
            InstanceRec {
                offset: [32.0, 32.0],
                color: [255, 255, 0, 255],
            },
        ];
        let vb_inits = [
            mod_api::MeshBufferInit::from_bytes(8, bytemuck::cast_slice(&unit_quad)),
            mod_api::MeshBufferInit::from_bytes(12, bytemuck::cast_slice(&instances)),
        ];
        let desc = mod_api::MeshDescriptor::new(&vb_inits);
        let mut meshes = crate::gfx::mod_meshes::ModMeshes::default();
        let mesh = meshes.create_mesh(&device, &queue, None, &desc).unwrap();
        let mesh_draw = MeshDraw::vertices(0..4).with_instances(0..4);
        let resolved = meshes
            .resolve_draw(
                None,
                mesh,
                set.vertex_bindings(0).unwrap(),
                PrimitiveTopology::Quads,
                &mesh_draw,
            )
            .unwrap();

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let draw_cmd = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: mesh_draw,
            source: PipelineDrawSource::Retained(resolved),
            bindings: None,
        };
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: std::slice::from_ref(&draw_cmd),
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        assert_near(at(16, 16), [255.0, 0.0, 0.0, 255.0], 1.0, "instance 0 red");
        assert_near(
            at(48, 16),
            [0.0, 255.0, 0.0, 255.0],
            1.0,
            "instance 1 green",
        );
        assert_near(at(16, 48), [0.0, 0.0, 255.0, 255.0], 1.0, "instance 2 blue");
        assert_near(
            at(48, 48),
            [255.0, 255.0, 0.0, 255.0],
            1.0,
            "instance 3 yellow",
        );
    }

    /// A strip-topology pipeline whose modifier switches it to `Quads` draws the quad's list
    /// indices on a shader-pack target: the pack path builds the modifier's own variant rather
    /// than drawing the base strip pipeline (which has no strip index format).
    #[test]
    #[ignore = "daily"]
    fn strip_pipeline_with_quads_modifier_draws_on_a_shader_pack_target() {
        use mod_api::PipelineModifier;
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let registered = [RenderPipeline::new(
            Identifier::parse("test:strip").unwrap(),
            Identifier::parse("test:core/p0").unwrap(),
            PipelineBlend::Opaque,
            WorldDepth::Tested,
        )
        .topology(PrimitiveTopology::TriangleStrip)
        .optional()];
        let set = Pipelines::build(&registered, 96, |file| match file {
            "assets/test/shaders/core/p0.vsh" => Ok(Some(VSH.to_owned())),
            "assets/test/shaders/core/p0.fsh" => Ok(Some(PASS.to_owned())),
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        let modifiers = [
            PipelineModifier::new(Identifier::parse("test:quads").unwrap())
                .topology(PrimitiveTopology::Quads),
        ];
        let mut stacks = ModifierStacks::new();
        let quads = stacks.intern(&[0]);
        let vertices = quad([16.0, 16.0, 48.0, 48.0], 2.0, [255, 0, 0, 255]);
        let runs = [PipelineRun {
            slot: 0,
            stage: 0,
            quads: 1,
            modifier_stack: quads,
        }];

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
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
        let color = texture(
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let atlas = texture(
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        assert!(primitives.prepare(
            &device,
            &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes),
            &world_primitives::Batch {
                pipelines: Batch {
                    set: Some(&set),
                    vertices: &vertices,
                    runs: &runs,
                    modifiers: Some(&stacks),
                    modifier_defs: Some(&modifiers),
                    ..Default::default()
                },
                ..Default::default()
            },
            view_proj(),
            [SIZE, SIZE],
            &atlas.create_view(&Default::default()),
            None,
        ));
        primitives.pipelines.select_pack(&device, None);
        primitives.prepare_pack_pass(&device, format, false, false);
        let color_view = color.create_view(&Default::default());
        let depth_view = depth.create_view(&Default::default());
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        }));
        assert!(primitives.draw_pack_stages(&mut encoder, &color_view, &depth_view, 0, STAGES - 1));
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
        assert!(
            pollster::block_on(validation.pop()).is_none(),
            "drawing the modifier's quads variant on a pack target is valid"
        );
        let bytes = readback.slice(..).get_mapped_range().unwrap().to_vec();
        let at = |x: u32, y: u32| {
            let i = ((y * SIZE + x) * 4) as usize;
            std::array::from_fn(|channel| f32::from(bytes[i + channel]))
        };
        assert_near(
            at(32, 32),
            [255.0, 0.0, 0.0, 255.0],
            1.0,
            "the quads variant fills the pack target",
        );
        assert_near(
            at(4, 4),
            [64.0, 64.0, 64.0, 255.0],
            0.0,
            "outside the quad stays clear",
        );
    }

    #[test]
    #[ignore = "daily"]
    fn set1_uniform_buffer_inline_uniform_push_constant_and_texel_buffer_draw_expected_pixels() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let id = Identifier::parse("mod_c3:set1_combo").unwrap();
        let vsh = "#version 330\n\
            #include <minecraft:projection.glsl>\n\
            #include <minecraft:dynamictransforms.glsl>\n\
            layout(push_constant) uniform Push { vec4 Offset; };\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            out vec4 vColor;\n\
            void main() {\n\
                vec3 p = Position + Offset.xyz;\n\
                vec2 ndc = vec2(p.x / 32.0 - 1.0, 1.0 - p.y / 32.0);\n\
                gl_Position = vec4(ndc, 0.5, 1.0);\n\
                vColor = Color;\n\
            }\n";
        let fsh = "#version 330\n\
            layout(std140) uniform BaseTint { vec4 Base; };\n\
            layout(std140) uniform DrawTint { vec4 Scale; };\n\
            uniform isamplerBuffer Lut;\n\
            in vec4 vColor;\n\
            out vec4 fragColor;\n\
            void main() {\n\
                float lutScale = float(texelFetch(Lut, 1).r) / 255.0;\n\
                fragColor = vec4(Base.rgb * Scale.rgb * lutScale, 1.0) * vColor;\n\
            }\n";
        let p = RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        )
        .uniform_buffer("BaseTint", 16)
        .uniform_buffer("DrawTint", 16)
        .texel_buffer("Lut", mod_api::TexelBufferFormat::R32Sint)
        .push_constant_size(16);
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
        .expect("set-1 pipeline must translate");

        let mut uniforms = crate::gfx::mod_uniforms::ModUniformBuffers::default();
        let base_bytes: [f32; 4] = [1.0, 0.5, 1.0, 1.0];
        let ubo = uniforms
            .create_uniform_buffer(&device, &queue, None, bytemuck::cast_slice(&base_bytes))
            .unwrap();
        let (ubo_id, ubo_buf, ubo_len) = uniforms.resolve(None, ubo, 16).unwrap();

        let quad = [
            PipelineVertex {
                pos: [0.0, 0.0, 0.0],
                uv: [0.0, 0.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [0.0, 32.0, 0.0],
                uv: [0.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [32.0, 32.0, 0.0],
                uv: [1.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [32.0, 0.0, 0.0],
                uv: [1.0, 0.0],
                color: 0xFFFF_FFFF,
            },
        ];
        let vbytes = bytemuck::cast_slice(&quad);
        let inline1: [f32; 4] = [1.0, 1.0, 0.0, 1.0];
        let pc1: [f32; 4] = [0.0, 0.0, 0.0, 0.0];
        let inline2: [f32; 4] = [0.0, 1.0, 1.0, 1.0];
        let pc2: [f32; 4] = [32.0, 0.0, 0.0, 0.0];
        let mut inline_pool = Vec::new();
        inline_pool.extend_from_slice(bytemuck::cast_slice(&inline1));
        inline_pool.extend_from_slice(bytemuck::cast_slice(&pc1));
        inline_pool.extend_from_slice(bytemuck::cast_slice(&inline2));
        inline_pool.extend_from_slice(bytemuck::cast_slice(&pc2));
        let lut_values: [i32; 2] = [0, 255];
        let texel_pool: &[u8] = bytemuck::cast_slice(&lut_values);

        let ubo_keep = ubo_buf.clone();
        let draws = [
            PipelineDraw {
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
                    entries: vec![
                        ResolvedSet1Entry::UniformBuffer {
                            id: ubo_id,
                            buffer: ubo_buf.clone(),
                            byte_len: ubo_len,
                        },
                        ResolvedSet1Entry::InlineUniform { byte_range: 0..16 },
                        ResolvedSet1Entry::TexelBuffer {
                            byte_range: 0..texel_pool.len(),
                        },
                    ],
                    push_constants: Some(16..32),
                }),
            },
            PipelineDraw {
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
                    entries: vec![
                        ResolvedSet1Entry::UniformBuffer {
                            id: ubo_id,
                            buffer: ubo_buf,
                            byte_len: ubo_len,
                        },
                        ResolvedSet1Entry::InlineUniform { byte_range: 32..48 },
                        ResolvedSet1Entry::TexelBuffer {
                            byte_range: 0..texel_pool.len(),
                        },
                    ],
                    push_constants: Some(48..64),
                }),
            },
        ];

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let max_uniform = device.limits().max_uniform_buffer_binding_size as usize;
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: &draws,
            transient_vertices: vbytes,
            inline_uniforms: &inline_pool,
            texel_data: texel_pool,
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        assert_near(at(16, 16), [255.0, 128.0, 0.0, 255.0], 2.0, "draw 1");
        assert_near(at(48, 16), [0.0, 128.0, 255.0, 255.0], 2.0, "draw 2");

        // An inline payload past the device's uniform binding limit is dropped before it
        // reaches wgpu: the draw leaves the clear colour and nothing is raised.
        if max_uniform <= 1 << 24 {
            let oversized = vec![0u8; max_uniform + 16];
            let mut pool = oversized;
            pool.extend_from_slice(bytemuck::cast_slice(&pc1));
            let pc_start = pool.len() - 16;
            let huge = [PipelineDraw {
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
                    entries: vec![
                        ResolvedSet1Entry::UniformBuffer {
                            id: ubo_id,
                            buffer: ubo_keep,
                            byte_len: ubo_len,
                        },
                        ResolvedSet1Entry::InlineUniform {
                            byte_range: 0..max_uniform + 16,
                        },
                        ResolvedSet1Entry::TexelBuffer {
                            byte_range: 0..texel_pool.len(),
                        },
                    ],
                    push_constants: Some(pc_start..pool.len()),
                }),
            }];
            let batch = Batch {
                set: Some(&set),
                draws: &huge,
                transient_vertices: vbytes,
                inline_uniforms: &pool,
                texel_data: texel_pool,
                time: 0.0,
                ..Default::default()
            };
            let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
            assert_near(at(16, 16), [64.0, 64.0, 64.0, 255.0], 1.0, "oversized draw");
        }
        uniforms.release(None, ubo).unwrap();
        assert_eq!(
            uniforms.resolve(None, ubo, 16).unwrap_err(),
            mod_api::PipelineDrawError::Buffer(mod_api::BufferError::Stale)
        );
    }
