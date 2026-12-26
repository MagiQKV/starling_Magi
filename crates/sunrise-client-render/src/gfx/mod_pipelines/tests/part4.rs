    #[test]
    #[ignore = "daily"]
    fn storage_buffer_ranges_written_with_write_range_are_read_by_the_fragment_shader() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let id = Identifier::parse("mod_prim2:storage").unwrap();
        let vsh = "#version 330\n\
            in vec3 Position;\n\
            in vec2 UV0;\n\
            in vec4 Color;\n\
            void main() {\n\
                vec2 ndc = vec2(Position.x / 32.0 - 1.0, 1.0 - Position.y / 32.0);\n\
                gl_Position = vec4(ndc, 0.5, 1.0);\n\
            }\n";
        let fsh = "#version 330\n\
            layout(std430) readonly buffer Tints { vec4 tint[]; };\n\
            out vec4 fragColor;\n\
            void main() {\n\
                fragColor = tint[0];\n\
            }\n";
        let p = RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            mod_api::WorldDepth::ThroughWalls,
        )
        .bind_group_layout(
            mod_api::BindGroupLayout::builder()
                .entry(mod_api::BindEntry::new(
                    "Tints",
                    mod_api::BindingKind::StorageBuffer {
                        read_only: true,
                        min_size: 16,
                    },
                ))
                .build()
                .unwrap(),
        );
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
        .expect("storage buffer pipeline must translate");

        // Two sub-ranges 256 bytes apart: a multiple of every device's offset alignment.
        let mut storage = crate::gfx::mod_storage::ModStorageBuffers::default();
        let buffer = storage
            .create(&device, None, &mod_api::StorageBufferDescriptor::new(512))
            .unwrap();
        storage
            .write_range(
                None,
                buffer,
                0,
                bytemuck::cast_slice(&[1.0f32, 0.0, 0.0, 1.0]),
            )
            .unwrap();
        storage
            .write_range(
                None,
                buffer,
                256,
                bytemuck::cast_slice(&[0.0f32, 1.0, 0.0, 1.0]),
            )
            .unwrap();
        storage.flush(&device, &queue);
        let limits = device.limits();
        let range = |offset| {
            storage
                .resolve(&limits, None, buffer.slice(offset, 16), 16)
                .unwrap()
        };
        let quad = |x: f32| {
            [[x, 0.0], [x, 32.0], [x + 32.0, 32.0], [x + 32.0, 0.0]].map(|[x, y]| PipelineVertex {
                pos: [x, y, 0.0],
                uv: [0.0, 0.0],
                color: 0xFFFF_FFFF,
            })
        };
        let vertices: Vec<PipelineVertex> = [quad(0.0), quad(32.0)].concat();
        let vbytes = bytemuck::cast_slice(&vertices);
        let draw = |offset: u64, first: u64| {
            let r = range(offset);
            PipelineDraw {
                slot: 0,
                stage: 4,
                modifier_stack: 0,
                draw: MeshDraw::vertices(0..4),
                source: PipelineDrawSource::Transient {
                    vertex_ranges: vec![(
                        0,
                        first * 4 * std::mem::size_of::<PipelineVertex>() as u64
                            ..(first + 1) * 4 * std::mem::size_of::<PipelineVertex>() as u64,
                    )],
                    index_range: None,
                },
                bindings: Some(ResolvedDrawBindings {
                    sampler_layout: SamplerLayout::EMPTY,
                    entries: vec![ResolvedSet1Entry::StorageBuffer {
                        id: r.id,
                        buffer: r.buffer,
                        offset: r.offset,
                        size: r.length,
                    }],
                    push_constants: None,
                }),
            }
        };
        let draws = [draw(0, 0), draw(256, 1)];
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let gpu = (device, queue);
        let batch = Batch {
            set: Some(&set),
            draws: &draws,
            transient_vertices: vbytes,
            time: 0.0,
            ..Default::default()
        };
        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        assert_near(at(16, 16), [255.0, 0.0, 0.0, 255.0], 2.0, "first range");
        assert_near(at(48, 16), [0.0, 255.0, 0.0, 255.0], 2.0, "second range");
    }

    /// `max_count` indexed commands a shader-less CPU wrote into an `INDIRECT` storage buffer
    /// draw their quads: a `base_vertex` other than zero reaches the vertex fetch (the DirectX 12
    /// case), a command with `instance_count = 0` draws nothing (how a mod's culling shader drops
    /// a slot), and the buffer is refused unless it is `INDIRECT`, 4-aligned and large enough.
    /// Where the adapter draws GPU-written counts (#5908), a count of 2 in ten indexed slots
    /// draws the first two and a count of 1 in ten non-indexed slots the first; without the
    /// capability a count buffer is refused, and it is refused on the same terms as the command
    /// buffer.
    #[test]
    #[ignore = "daily"]
    fn indirect_commands_draw_with_base_vertex_skip_zeroed_slots_and_are_refused_when_unfit() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(adapter) = crate::gfx::test_gpu::adapter() else {
            return;
        };
        // Count draws where the adapter has them, as the game's device asks for them.
        let counts = adapter.features() & wgpu::Features::MULTI_DRAW_INDIRECT_COUNT;
        let descriptor = wgpu::DeviceDescriptor {
            required_features: counts,
            ..Default::default()
        };
        let Some((device, queue)) =
            crate::gfx::test_gpu::optional_device_with(&adapter, &descriptor)
        else {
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
    // Red says whether `gl_VertexID` counted the command's base vertex: the second and third
    // quad's vertices are 4 and up only if it did.
    vertexColor.r = gl_VertexID >= 4 ? 1.0 : 0.0;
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
        let fmt = VertexFormat::builder(VertexStepMode::Vertex)
            .attribute("PackedPos", VertexAttributeFormat::Uint8x4)
            .attribute("PackedColor", VertexAttributeFormat::Unorm8x4)
            .build()
            .unwrap();
        let id = Identifier::parse("example:indirect_mesh").unwrap();
        let reg = [RenderPipeline::new(
            id.clone(),
            id,
            PipelineBlend::Opaque,
            WorldDepth::ThroughWalls,
        )
        .topology(PrimitiveTopology::Triangles)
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

        // Three quads of the same four-vertex shape, side by side at y 0..16: a green one at
        // x 0..16 (vertices 0..4), a blue one at x 16..32 (4..8) and a red one at x 32..48 (8..12).
        let quad = |x: u8, color: [u8; 4]| {
            [[x, 0], [x, 16], [x + 16, 16], [x + 16, 0]]
                .map(|[x, y]| [x, y, 0, 0, color[0], color[1], color[2], color[3]])
        };
        let vertices: Vec<[u8; 8]> = [
            quad(0, [0, 220, 40, 255]),
            quad(16, [255, 40, 220, 255]),
            quad(32, [220, 20, 40, 255]),
        ]
        .concat();
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
        let vb_inits = [mod_api::MeshBufferInit::from_bytes(
            8,
            bytemuck::cast_slice(&vertices),
        )];
        let desc = mod_api::MeshDescriptor::new(&vb_inits).with_indices(
            mod_api::MeshIndexInit::from_bytes(IndexFormat::Uint16, bytemuck::cast_slice(&indices)),
        );
        let mut meshes = crate::gfx::mod_meshes::ModMeshes::default();
        let mesh = meshes.create_mesh(&device, &queue, None, &desc).unwrap();
        let resolved = meshes
            .resolve_indirect(None, mesh, set.vertex_bindings(0).unwrap())
            .unwrap();

        // Command 0: base vertex 0. Command 1: base vertex 4, the case DirectX 12's count draws
        // lose. Command 2: base vertex 8 with `instance_count = 0`, culled.
        let commands: [[u32; 5]; 3] = [[6, 1, 0, 0, 0], [6, 1, 0, 4, 0], [6, 0, 0, 8, 0]];
        let mut storage = crate::gfx::mod_storage::ModStorageBuffers::default();
        let buffer = storage
            .create(
                &device,
                None,
                &mod_api::StorageBufferDescriptor::new(60).indirect(true),
            )
            .unwrap();
        storage
            .write_range(None, buffer, 0, bytemuck::cast_slice(&commands))
            .unwrap();
        storage.flush(&device, &queue);
        let commands_buffer = storage.resolve_buffer(None, buffer).unwrap();
        let indirect = IndirectSource::new(
            PrimitiveTopology::Triangles,
            Some(resolved.clone()),
            commands_buffer.clone(),
            0,
            3,
            None,
            false,
        )
        .unwrap();

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&device, (format, false));
        let draw_cmd = PipelineDraw {
            slot: 0,
            stage: 4,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..0),
            source: PipelineDrawSource::Indirect(indirect),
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
        assert_near(at(4, 4), [0.0, 220.0, 40.0, 255.0], 1.0, "command 0");
        assert_near(
            at(20, 4),
            [255.0, 40.0, 220.0, 255.0],
            1.0,
            "command 1: base vertex 4 must reach the vertex fetch and gl_VertexID on this backend",
        );
        assert_eq!(at(36, 4), at(36, 40), "command 2 is culled");

        let ok = |topology, offset, count| {
            IndirectSource::new(
                topology,
                Some(resolved.clone()),
                commands_buffer.clone(),
                offset,
                count,
                None,
                false,
            )
            .map(|_| ())
        };
        let triangles = PrimitiveTopology::Triangles;
        assert_eq!(ok(triangles, 0, 0), Ok(()));
        assert_eq!(ok(triangles, 0, 3), Ok(()));
        assert_eq!(ok(triangles, 40, 1), Ok(()));
        assert_eq!(
            ok(triangles, 0, 4),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        assert_eq!(
            ok(triangles, 44, 1),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        assert_eq!(
            ok(triangles, 2, 1),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        assert_eq!(
            ok(triangles, u64::MAX - 3, u32::MAX),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        let plain = {
            let device = &gpu.0;
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 60,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        assert_eq!(
            IndirectSource::new(
                triangles,
                Some(resolved.clone()),
                plain.clone(),
                0,
                1,
                None,
                false
            )
            .map(|_| ()),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        // Without an index buffer the commands are 16 bytes each, and an expanded topology has
        // no vertex range to expand.
        let bare = crate::gfx::mod_meshes::ResolvedMeshDraw {
            vertex_buffers: resolved.vertex_buffers.clone(),
            index_buffer: None,
        };
        let non_indexed = |topology, count| {
            IndirectSource::new(
                topology,
                Some(bare.clone()),
                commands_buffer.clone(),
                0,
                count,
                None,
                false,
            )
            .map(|_| ())
        };
        assert_eq!(non_indexed(triangles, 3), Ok(()));
        assert_eq!(
            non_indexed(triangles, 4),
            Err(mod_api::PipelineDrawError::InvalidIndirect)
        );
        assert_eq!(
            non_indexed(PrimitiveTopology::Quads, 1),
            Err(mod_api::PipelineDrawError::TopologyMismatch)
        );

        // A GPU-written count (#5908) draws that many commands, at most `max_count`, indexed
        // (`multi_draw_indexed_indirect_count`) and not (`multi_draw_indirect_count`).
        let mut indirect_buffer = |bytes: &[u8]| {
            let descriptor = mod_api::StorageBufferDescriptor::new(bytes.len() as u64);
            let handle = storage
                .create(&gpu.0, None, &descriptor.indirect(true))
                .unwrap();
            storage.write_range(None, handle, 0, bytes).unwrap();
            storage.flush(&gpu.0, &gpu.1);
            storage.resolve_buffer(None, handle).unwrap()
        };
        // Ten indexed slots: quads 0 and 1, then quad 2 (red, drawn) in every slot after them;
        // the count at byte 4 is 2.
        let mut slots = vec![[6u32, 1, 0, 0, 0], [6, 1, 0, 4, 0]];
        slots.resize(10, [6, 1, 0, 8, 0]);
        let indexed_commands = indirect_buffer(bytemuck::cast_slice(&slots));
        let count_buffer = indirect_buffer(bytemuck::cast_slice(&[0u32, 2]));
        // Ten non-indexed slots: quad 0's lower-left triangle, then quad 1's; the count is 1.
        let mut triangle_slots = vec![[3u32, 1, 0, 0]];
        triangle_slots.resize(10, [3, 1, 4, 0]);
        let triangle_commands = indirect_buffer(bytemuck::cast_slice(&triangle_slots));
        let one = indirect_buffer(bytemuck::cast_slice(&[1u32]));
        let counts = crate::gfx::mod_render_targets::multi_draw_indirect_count(
            &adapter.get_info(),
            gpu.0.features(),
        );
        let counted = |mesh, commands: &wgpu::Buffer, count: &wgpu::Buffer, at, counts| {
            IndirectSource::new(
                triangles,
                Some(mesh),
                commands.clone(),
                0,
                10,
                Some((count.clone(), at)),
                counts,
            )
        };
        if counts {
            for (source, check) in [
                (
                    counted(resolved.clone(), &indexed_commands, &count_buffer, 4, true),
                    0,
                ),
                (counted(bare.clone(), &triangle_commands, &one, 0, true), 1),
            ] {
                let draw_cmd = PipelineDraw {
                    slot: 0,
                    stage: 4,
                    modifier_stack: 0,
                    draw: MeshDraw::vertices(0..0),
                    source: PipelineDrawSource::Indirect(source.unwrap()),
                    bindings: None,
                };
                let batch = Batch {
                    set: Some(&set),
                    draws: std::slice::from_ref(&draw_cmd),
                    time: 0.0,
                    ..Default::default()
                };
                let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
                if check == 0 {
                    assert_near(at(4, 4), [0.0, 220.0, 40.0, 255.0], 1.0, "counted quad 0");
                    assert_near(
                        at(20, 4),
                        [255.0, 40.0, 220.0, 255.0],
                        1.0,
                        "counted quad 1",
                    );
                    assert_eq!(
                        at(36, 4),
                        at(36, 40),
                        "slots 2 to 9 are past the count of 2"
                    );
                } else {
                    assert_near(
                        at(4, 12),
                        [0.0, 220.0, 40.0, 255.0],
                        1.0,
                        "counted triangle",
                    );
                    assert_eq!(
                        at(20, 12),
                        at(20, 40),
                        "slots 1 to 9 are past the count of 1"
                    );
                }
            }
        } else {
            eprintln!(
                "no count draws on {:?}: the counted draws are not run",
                adapter.get_info()
            );
        }
        // Without the capability a count buffer is refused, whatever the adapter.
        assert_eq!(
            counted(resolved.clone(), &indexed_commands, &count_buffer, 4, false).map(|_| ()),
            Err(mod_api::PipelineDrawError::UnsupportedIndirectCount)
        );
        for (count, at) in [
            (count_buffer.clone(), 2),
            (count_buffer.clone(), 8),
            (count_buffer.clone(), u64::MAX - 1),
            (plain.clone(), 0),
        ] {
            assert_eq!(
                counted(resolved.clone(), &indexed_commands, &count, at, true).map(|_| ()),
                Err(mod_api::PipelineDrawError::InvalidIndirect),
                "a count at {at}"
            );
        }
        meshes.release(None, mesh).unwrap();
        assert_eq!(
            meshes
                .resolve_indirect(None, mesh, set.vertex_bindings(0).unwrap())
                .unwrap_err(),
            mod_api::PipelineDrawError::Mesh(mod_api::MeshError::Stale)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn set1_dynamic_and_standalone_textures_sample_with_repeat_addressing() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = device() else {
            return;
        };
        let id = Identifier::parse("mod_c3:repeat_tex").unwrap();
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
        .sampler(
            "CustomTex",
            Sampler::new(SamplerFilter::Nearest, SamplerAddress::Repeat),
        );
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

        let rgba: [u8; 8] = [255, 0, 0, 255, 0, 0, 255, 255];
        let (_texture, view) = crate::gfx::mod_uniforms::create_rgba_texture(
            &device,
            &queue,
            "Mod dynamic texture",
            [2, 1],
            &rgba,
        );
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
                uv: [2.0, 1.0],
                color: 0xFFFF_FFFF,
            },
            PipelineVertex {
                pos: [64.0, 0.0, 0.0],
                uv: [2.0, 0.0],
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
        assert_near(at(8, 32), [255.0, 0.0, 0.0, 255.0], 1.0, "repeat 0 red");
        assert_near(at(24, 32), [0.0, 0.0, 255.0, 255.0], 1.0, "repeat 0 blue");
        assert_near(at(40, 32), [255.0, 0.0, 0.0, 255.0], 1.0, "repeat 1 red");
        assert_near(at(56, 32), [0.0, 0.0, 255.0, 255.0], 1.0, "repeat 1 blue");
    }

    /// Clears the depth texture `attachment` (a view of every aspect) to a quarter, the way a
    /// depth target a mod owns, the world's or a frame graph's holds its depth.
    fn clear_depth_to_a_quarter(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        attachment: &wgpu::TextureView,
    ) {
        clear_depth(device, queue, attachment, 0.25);
    }

    fn clear_depth(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        attachment: &wgpu::TextureView,
        value: f32,
    ) {
        let mut encoder = device.create_command_encoder(&Default::default());
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: attachment,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(value),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        }));
        queue.submit([encoder.finish()]);
    }

    /// Draws a quad whose pipeline binds `DepthTex` to a default `Sampler::new` sampler, with
    /// `view` (a depth texture cleared to a quarter) bound to it, and checks the frame holds
    /// the stored depth. `Sampler::new` blends mip levels, which wgpu refuses on a depth
    /// texture, so the engine reads the depth through a nearest sampler instead (#6033): the
    /// draw is not skipped.
    fn sampled_quad_setup(fragment: &str, oit: bool) -> (Pipelines, [PipelineVertex; 4], Sampler) {
        let sampler = Sampler::new(SamplerFilter::Nearest, SamplerAddress::ClampToEdge);
        let layout = mod_api::BindGroupLayout::builder()
            .sampler("DepthTex", sampler)
            .build()
            .unwrap();
        let (set, quad) = sampled_quad_with_layout(fragment, oit, layout);
        (set, quad, sampler)
    }

    fn sampled_quad_with_layout(
        fragment: &str,
        oit: bool,
        layout: mod_api::BindGroupLayout,
    ) -> (Pipelines, [PipelineVertex; 4]) {
        let id = Identifier::parse("mod_c3:depth_tex").unwrap();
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
        let mut p = RenderPipeline::new(
            id.clone(),
            id,
            if oit {
                PipelineBlend::Translucent
            } else {
                PipelineBlend::Opaque
            },
            WorldDepth::ThroughWalls,
        )
        .bind_group_layout(layout);
        if oit {
            p = p.order_independent();
        }
        let set = Pipelines::build(&[p], 1, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(vsh.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(fragment.to_owned()))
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

        let corner = |x: f32, y: f32, uv: [f32; 2]| PipelineVertex {
            pos: [x, y, 0.0],
            uv,
            color: 0xFFFF_FFFF,
        };
        let quad = [
            corner(0.0, 0.0, [0.0, 0.0]),
            corner(0.0, 64.0, [0.0, 1.0]),
            corner(64.0, 64.0, [1.0, 1.0]),
            corner(64.0, 0.0, [1.0, 0.0]),
        ];
        (set, quad)
    }

    const SAMPLE_DEPTH: &str = "#version 330
\
        uniform sampler2D DepthTex;
\
        in vec2 vUv;
\
        out vec4 fragColor;
\
        void main() { fragColor = vec4(texture(DepthTex, vUv).r, 0.0, 0.0, 1.0); }
";

    fn sampled_quad_draw(
        entries: Vec<ResolvedSet1Entry>,
        sampler_layout: SamplerLayout,
        stage: usize,
        vbytes: &[u8],
    ) -> PipelineDraw {
        PipelineDraw {
            slot: 0,
            stage: stage as u32,
            modifier_stack: 0,
            draw: MeshDraw::vertices(0..4),
            source: PipelineDrawSource::Transient {
                vertex_ranges: vec![(0, 0..vbytes.len() as u64)],
                index_range: None,
            },
            bindings: Some(ResolvedDrawBindings {
                sampler_layout,
                entries,
                push_constants: None,
            }),
        }
    }

    fn draw_sampling_depth(
        gpu: &(wgpu::Device, wgpu::Queue),
        view: wgpu::TextureView,
        view_id: u64,
    ) {
        let (set, quad, sampler) = sampled_quad_setup(SAMPLE_DEPTH, false);
        let vbytes = bytemuck::cast_slice(&quad);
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
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let batch = Batch {
            set: Some(&set),
            draws: std::slice::from_ref(&draw),
            transient_vertices: vbytes,
            ..Default::default()
        };
        let at = render(gpu, &mut primitives, format, batch, STAGES - 1);
        for (x, y) in [(8, 8), (32, 32), (56, 56)] {
            assert_near(at(x, y), [63.75, 0.0, 0.0, 255.0], 1.5, "the depth, read");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_deferred_direct_pack_draw_reads_depth_with_default_sampler() {
        let _guard = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else { return };
        let (device, queue) = &gpu;
        let mut targets = super::super::mod_render_targets::ModRenderTargets::default();
        let handle = targets
            .create(
                device,
                None,
                &mod_api::RenderTargetDescriptor::rgba8(
                    [8, 8],
                    mod_api::RenderTargetDepth::Depth32Float,
                ),
            )
            .unwrap();
        let (view_id, view) = targets.resolve_depth(None, handle).unwrap();
        clear_depth_to_a_quarter(device, queue, &view);
        let (set, quad, sampler) = sampled_quad_setup(SAMPLE_DEPTH, false);
        let vbytes = bytemuck::cast_slice(&quad);
        let mut sampler_layout = SamplerLayout::default();
        sampler_layout.record(0, &sampler, view.texture().format(), true);
        let draw = sampled_quad_draw(
            vec![ResolvedSet1Entry::Texture {
                view_id,
                view,
                mips: None,
            }],
            sampler_layout,
            world_primitives::STAGE_CUSTOM_GEOMETRY,
            vbytes,
        );
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(device, (format, false));
        let batch = Batch {
            set: Some(&set),
            draws: &[draw],
            transient_vertices: vbytes,
            ..Default::default()
        };
        let at = render_target(&gpu, &mut primitives, format, batch, STAGES - 1, true);
        assert_eq!(at(32, 32), [64.0, 0.0, 0.0, 255.0]);
    }
