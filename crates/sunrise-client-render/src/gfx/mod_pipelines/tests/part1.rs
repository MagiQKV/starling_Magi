    /// Vanilla's sampler blends between mip levels whenever `maxLod` is above 0.25, an absent
    /// one being 1000 (#6000): `Sampler::new` blends. A texture wgpu cannot filter (a depth
    /// target) is read with nearest filtering whatever the sampler says (#6033).
    #[test]
    fn a_sampler_without_max_lod_blends_mip_levels_as_vanilla_does() {
        let default = Sampler::new(SamplerFilter::Nearest, SamplerAddress::ClampToEdge);
        assert!(blends_mip_levels(&default) && sampler_filtering(&default));
        let mut base_only = default;
        base_only.max_lod = Some(0.0);
        assert!(!blends_mip_levels(&base_only) && !sampler_filtering(&base_only));
        let mut quarter = default;
        quarter.max_lod = Some(0.25);
        assert!(!blends_mip_levels(&quarter));
        quarter.max_lod = Some(0.5);
        assert!(blends_mip_levels(&quarter));
        let depth = mod_api::RenderTargetDescriptor::rgba8(
            [4, 4],
            mod_api::RenderTargetDepth::Depth32Float,
        );
        let mut layout = SamplerLayout::default();
        layout.record(
            0,
            &default,
            super::super::mod_render_targets::wgpu_depth_format(depth.depth).unwrap(),
            true,
        );
        assert_eq!(layout.ordinals(), [0]);
    }
    use crate::gfx::world_primitives::{self, STAGES, WorldPrimitives};
    use glam::Vec3;
    use mod_api::{BlendFunction, DepthCompare, Identifier, RenderPipeline, WorldDepth};

    const SIZE: u32 = 64;
    /// The frame before any quad: a quarter grey, stored as 64 in 8 bits.
    const CLEAR: f64 = 64.0 / 255.0;

    #[test]
    fn pack_clip_matrix_flips_y_and_inverts_reversed_z_depth() {
        let proj = Mat4::perspective_infinite_reverse_rh(std::f32::consts::FRAC_PI_2, 1.5, 0.05);
        let adapted = pack_clip_matrix(proj);
        for p in [
            glam::Vec4::new(0.0, 0.0, -0.05, 1.0),
            glam::Vec4::new(0.25, 0.5, -4.0, 1.0),
            glam::Vec4::new(-1.5, -0.75, -20.0, 1.0),
        ] {
            let orig = proj * p;
            let got = adapted * p;
            assert_eq!(got.x, orig.x);
            assert_eq!(got.y, -orig.y);
            assert_eq!(got.z, orig.w - orig.z);
            assert_eq!(got.w, orig.w);
        }
    }

    const VSH: &str = "\
#version 330
#include <minecraft:dynamictransforms.glsl>
#include <minecraft:projection.glsl>
in vec3 Position;
in vec2 UV0;
in vec4 Color;
out vec2 texCoord0;
out vec4 vertexColor;
void main() {
    gl_Position = ProjMat * ModelViewMat * vec4(Position, 1.0);
    texCoord0 = UV0;
    vertexColor = Color;
}
";

    const PASS: &str = "\
#version 330
#include <minecraft:dynamictransforms.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = vertexColor * ColorModulator;
}
";

    const HALF_GAMMA: &str = "\
#version 330
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    // Vanilla gamma value 0.7297 (~186/255), whose linear 2.2 power is 0.5.
    fragColor = vec4(vec3(0.72974), 1.0);
}
";

    const INPUTS: &str = "\
#version 330
#include <minecraft:globals.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = vec4(step(0.5, texCoord0.x), GameTime, step(0.5, texCoord0.y), 1.0);
}
";

    fn stub_asset(file: &str) -> Option<String> {
        let rest = file.strip_prefix("assets/")?;
        let (ns, path) = rest.split_once('/')?;
        sunrise_mod_pipeline::stubs::read(&format!("{ns}:{path}")).map(str::to_owned)
    }

    fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
        let (_, device, queue) = crate::gfx::test_gpu::optional_device()?;
        Some((device, queue))
    }

    /// The load of `generation` with one optional pipeline for each fragment shader, in slot order.
    fn load(generation: u64, shaders: &[(&str, PipelineBlend, WorldDepth)]) -> Pipelines {
        let registered: Vec<_> = (0..shaders.len())
            .map(|slot| {
                let id = Identifier::parse(&format!("test:p{slot}")).unwrap();
                let shader = Identifier::parse(&format!("test:core/p{slot}")).unwrap();
                RenderPipeline::new(id, shader, shaders[slot].1, shaders[slot].2).optional()
            })
            .collect();
        Pipelines::build(&registered, generation, |file| {
            if let Some(rest) = file.strip_prefix("assets/test/shaders/core/p") {
                if rest.ends_with(".vsh") {
                    return Ok(Some(VSH.to_owned()));
                }
                if let Some(num) = rest.strip_suffix(".fsh") {
                    let slot: usize = num.parse().unwrap();
                    return Ok(Some(shaders[slot].0.to_owned()));
                }
            }
            Ok(stub_asset(file))
        })
        .unwrap()
    }

    fn view_proj() -> Mat4 {
        crate::gfx::world_projection(70.0, 1.0, 512.0)
    }

    /// A quad facing the camera `z` blocks ahead of it, over the pixels `x0..x1`, `y0..y1` of
    /// the frame (y down), its texture coordinates spanning 0 to 1 and `color` as stored bytes.
    fn quad([x0, y0, x1, y1]: [f32; 4], z: f32, color: [u8; 4]) -> [PipelineVertex; 4] {
        let depth = view_proj().project_point3(Vec3::new(0.0, 0.0, -z)).z;
        let inverse = view_proj().inverse();
        let at = |x: f32, y: f32, uv: [f32; 2]| PipelineVertex {
            pos: inverse
                .project_point3(Vec3::new(
                    x / SIZE as f32 * 2.0 - 1.0,
                    1.0 - y / SIZE as f32 * 2.0,
                    depth,
                ))
                .to_array(),
            uv,
            color: u32::from_le_bytes(color),
        };
        [
            at(x0, y0, [0.0, 0.0]),
            at(x0, y1, [0.0, 1.0]),
            at(x1, y1, [1.0, 1.0]),
            at(x1, y0, [1.0, 0.0]),
        ]
    }

    /// Draws `batch`'s stages up to `last` over the cleared frame of `format`, behind a wall
    /// 5 blocks ahead, and reads the frame back as RGBA floats.
    fn render(
        gpu: &(wgpu::Device, wgpu::Queue),
        primitives: &mut WorldPrimitives,
        format: wgpu::TextureFormat,
        batch: Batch<'_>,
        last: usize,
    ) -> impl Fn(u32, u32) -> [f32; 4] + use<> {
        render_target(gpu, primitives, format, batch, last, false)
    }

    fn render_target(
        (device, queue): &(wgpu::Device, wgpu::Queue),
        primitives: &mut WorldPrimitives,
        format: wgpu::TextureFormat,
        batch: Batch<'_>,
        last: usize,
        pack: bool,
    ) -> impl Fn(u32, u32) -> [f32; 4] + use<> {
        let texture = |size: u32, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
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
            SIZE,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth = texture(
            SIZE,
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let atlas = texture(
            1,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let wall = view_proj().project_point3(Vec3::new(0.0, 0.0, -5.0)).z;
        if let Some(set) = batch.set {
            primitives.pipelines.build(device, set, None).unwrap();
        }
        if pack {
            // The pack's installation publishes the pipelines' pack state before its frames.
            primitives.pipelines.select_pack(device, None);
        }
        let drawn = primitives.prepare(
            device,
            &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes),
            &world_primitives::Batch {
                pipelines: batch,
                ..Default::default()
            },
            view_proj(),
            [SIZE, SIZE],
            &atlas.create_view(&Default::default()),
            None,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let color_view = color.create_view(&Default::default());
            let depth_view = depth.create_view(&Default::default());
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
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wall),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            if drawn && !pack {
                primitives.draw_through(&mut pass, &mut 0, last);
            }
        }
        if pack {
            primitives.prepare_pack_pass(device, format, false, false);
            assert!(primitives.draw_pack_custom(
                &mut encoder,
                &color.create_view(&Default::default()),
                &depth.create_view(&Default::default()),
            ));
        }
        let float = format == wgpu::TextureFormat::Rgba16Float;
        let texel = if float { 8 } else { 4 };
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIZE * SIZE * texel),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            color.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE * texel),
                    rows_per_image: None,
                },
            },
            color.size(),
        );
        queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = readback.slice(..).get_mapped_range().unwrap().to_vec();
        move |x: u32, y: u32| {
            let i = ((y * SIZE + x) * texel) as usize;
            std::array::from_fn(|channel| {
                if float {
                    let at = i + channel * 2;
                    half::f16::from_le_bytes([bytes[at], bytes[at + 1]]).to_f32()
                } else {
                    f32::from(bytes[i + channel])
                }
            })
        }
    }

    fn assert_near(got: [f32; 4], expected: [f32; 4], tolerance: f32, what: &str) {
        assert!(
            got.iter()
                .zip(expected)
                .all(|(got, expected)| (got - expected).abs() <= tolerance),
            "{what}: got {got:?}, expected {expected:?}"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn gpu_validation_failure_is_contained_and_invalidates_handle() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            return;
        };
        let set = load(
            41,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let id = Identifier::parse("test:p0").unwrap();
        let handle = set.resolve(&id).unwrap();
        let renderer = ModPipelines::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        let mut broken = set.built()[0].as_deref().unwrap().clone();
        broken.owner = "owning_mod".into();
        assert_eq!(
            gpu_refusal(&broken, "compiler refusal"),
            "render pipeline test:p0 from mod owning_mod refused by the GPU: compiler refusal"
        );
        // An empty naga module has no `main` entry point, so pipeline creation fails cleanly.
        broken.program = std::sync::Arc::new(crate::core_shader::validated(
            broken.program.vertex.clone(),
            naga::Module::default(),
            Vec::new(),
        ));
        let result = renderer
            .pipeline_source(&device, &Arc::new(broken), None)
            .and_then(|source| {
                let frag = source.fragment_shader.clone();
                renderer.compile(
                    &device,
                    source,
                    &frag,
                    &VariantTarget::World,
                    &SamplerLayout::EMPTY,
                    None,
                )
            });
        assert!(result.is_err());
        assert!(set.invalidate(0));
        assert_eq!(set.resolve(&id), Err(mod_api::RenderPipelineError::Invalid));
        assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
    }

    #[test]
    #[ignore = "daily"]
    fn optional_gpu_refusal_is_published_only_once() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            return;
        };
        let set = load(
            41,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let id = Identifier::parse("test:p0").unwrap();
        let handle = set.resolve(&id).unwrap();
        let mut renderer = ModPipelines::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        renderer
            .build_with(&set, |_, _| Err("injected refusal".into()))
            .unwrap();
        assert_eq!(renderer.generation, 41);
        assert!(renderer.pipelines[0].is_none());
        assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
        assert!(!set.invalidate(0));
        renderer
            .build_with(&set, |_, _| panic!("already compiled"))
            .unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn a_later_successful_build_makes_a_refused_slot_usable_again() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            return;
        };
        let set = load(
            41,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let id = Identifier::parse("test:p0").unwrap();
        let handle = set.resolve(&id).unwrap();
        let mut refusing = ModPipelines::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        refusing
            .build_with(&set, |_, _| Err("injected refusal".into()))
            .unwrap();
        assert_eq!(set.slot(handle), Err(mod_api::RenderPipelineError::Invalid));
        let mut recovered = ModPipelines::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        recovered.build(&device, &set, None).unwrap();
        assert!(recovered.pipelines[0].is_some());
        assert_eq!(set.slot(handle), Ok(0));
        assert!(set.resolve(&id).is_ok());
    }

    #[test]
    #[ignore = "daily"]
    fn required_gpu_failure_does_not_publish_and_mixed_success_does() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some((device, _)) = device() else {
            return;
        };
        let set = load(
            41,
            &[(PASS, PipelineBlend::Translucent, WorldDepth::Tested)],
        );
        let mut renderer = ModPipelines::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        renderer.build(&device, &set, None).unwrap();
        let shaders = [
            (PASS, PipelineBlend::Translucent, WorldDepth::Tested),
            (PASS, PipelineBlend::Translucent, WorldDepth::Tested),
        ];
        let mut registered: Vec<_> = (0..shaders.len())
            .map(|slot| {
                let id = Identifier::parse(&format!("test:p{slot}")).unwrap();
                let shader = Identifier::parse(&format!("test:core/p{slot}")).unwrap();
                RenderPipeline::new(id, shader, shaders[slot].1, shaders[slot].2).optional()
            })
            .collect();
        registered[0].optional = false;
        let next = Pipelines::build(&registered, 42, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(PASS.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        })
        .unwrap();
        let id = Identifier::parse("test:p0").unwrap();
        let handle = next.resolve(&id).unwrap();
        let error = renderer
            .build_with(&next, |_, _| Err("injected refusal".into()))
            .unwrap_err();
        assert_eq!(
            error,
            "required render pipeline test:p0 from mod  refused by the GPU: injected refusal"
        );
        assert_eq!(renderer.generation, 41);
        assert_eq!(renderer.pipelines.len(), 1);
        assert_eq!(next.slot(handle), Ok(0));
        assert!(next.resolve(&Identifier::parse("test:p1").unwrap()).is_ok());
        renderer.build(&device, &next, None).unwrap();
        assert_eq!(renderer.generation, 42);
        assert_eq!(renderer.pipelines.len(), 2);
        assert!(renderer.pipelines.iter().all(Option::is_some));
    }

    #[test]
    #[ignore = "daily"]
    fn pipelines_convert_colour_both_ways_and_keep_their_blend_depth_and_stage() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        use PipelineBlend::{Additive, Translucent};
        use WorldDepth::{Tested, ThroughWalls};
        let set = load(
            3,
            &[
                (PASS, Translucent, Tested),
                (HALF_GAMMA, Translucent, ThroughWalls),
                // Refused by the load: the pipelines after it still draw.
                ("void nothing() {}", Translucent, Tested),
                (HALF_GAMMA, Additive, Tested),
                (INPUTS, Translucent, Tested),
            ],
        );
        assert!(set.built()[2].is_none());
        let grey = [128, 128, 128, 255];
        let white = [255; 4];
        let vertices = [
            // Top left: a grey quad returned as it came, in front of the wall and behind it.
            quad([0.0, 0.0, 16.0, 32.0], 2.0, grey),
            quad([16.0, 0.0, 32.0, 32.0], 10.0, grey),
            // Top right: 0.72974 (~186) through walls, at a later stage.
            quad([32.0, 0.0, 64.0, 32.0], 10.0, white),
            // Bottom left: 0.72974 (~186) added to the frame.
            quad([0.0, 32.0, 32.0, 64.0], 2.0, white),
            // Bottom right: the texture coordinate and Globals.GameTime.
            quad([32.0, 32.0, 64.0, 64.0], 2.0, white),
        ]
        .concat();
        let run = |slot, stage, quads| PipelineRun {
            slot,
            stage,
            quads,
            modifier_stack: 0,
        };
        let runs = [run(0, 0, 2), run(1, 2, 1), run(3, 0, 1), run(4, 0, 1)];
        let batch = Batch {
            set: Some(&set),
            vertices: &vertices,
            runs: &runs,
            time: 1.0,
            ..Default::default()
        };
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));

        let at = render(&gpu, &mut primitives, format, batch, STAGES - 1);
        let clear = [64.0, 64.0, 64.0, 255.0];
        assert_near(
            at(8, 16),
            [128.0, 128.0, 128.0, 255.0],
            1.0,
            "vanilla gamma colour passes through unchanged",
        );
        assert_near(
            at(24, 16),
            clear,
            0.0,
            "depth tested: hidden behind the wall",
        );
        assert_near(
            at(48, 16),
            [186.0, 186.0, 186.0, 255.0],
            1.0,
            "gamma 0.72974 through walls",
        );
        assert_near(
            at(16, 48),
            [250.0, 250.0, 250.0, 255.0],
            1.0,
            "additive: 186 over the frame's 64",
        );
        assert_near(
            at(40, 40),
            [0.0, 255.0, 0.0, 255.0],
            0.0,
            "the quad's first quarter: uv under 0.5, GameTime 1",
        );
        assert_near(
            at(56, 56),
            [255.0, 255.0, 255.0, 255.0],
            0.0,
            "the quad's last quarter: uv over 0.5",
        );

        // Only the first stage: the later stage's quad is not drawn yet.
        let at = render(&gpu, &mut primitives, format, batch, 0);
        assert_near(
            at(48, 16),
            clear,
            0.0,
            "a later stage's quad waits for its stage",
        );
        assert_near(
            at(8, 16),
            [128.0, 128.0, 128.0, 255.0],
            1.0,
            "the first stage draws",
        );
    }

    /// In a float frame light above white survives as written (gamma encoding), in a linear-light
    /// float frame `fragment_finish` decodes gamma 0.72974 to linear 0.5 (and sanitizes negative
    /// RGB to 0 while preserving alpha), and a new load's shader replaces the old one's pipeline.
    #[test]
    #[ignore = "daily"]
    fn a_float_frame_keeps_light_above_white_and_a_reload_builds_the_new_shader() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let bright = "\
#version 330
out vec4 fragColor;
void main() { fragColor = vec4(1.37035, 1.0, 0.0, 1.0); }
";
        let green = "\
#version 330
out vec4 fragColor;
void main() { fragColor = vec4(0.0, 1.0, 0.0, 1.0); }
";
        let half_and_neg = "\
#version 330
out vec4 fragColor;
void main() { fragColor = vec4(0.72974, -0.5, 1.0, 1.0); }
";
        let state = (PipelineBlend::Translucent, WorldDepth::Tested);
        let vertices = quad([0.0, 0.0, 64.0, 64.0], 2.0, [255; 4]);
        let runs = [PipelineRun {
            slot: 0,
            stage: 4,
            quads: 1,
            modifier_stack: 0,
        }];
        let format = wgpu::TextureFormat::Rgba16Float;

        // Gamma float frame: values above 1.0 survive verbatim.
        let mut primitives = WorldPrimitives::new(&gpu.0, (format, false));
        let draw = |p: &mut WorldPrimitives, set: &Pipelines| {
            let batch = Batch {
                set: Some(set),
                vertices: &vertices,
                runs: &runs,
                time: 0.0,
                ..Default::default()
            };
            render(&gpu, p, format, batch, STAGES - 1)(32, 32)
        };
        let before = load(1, &[(bright, state.0, state.1)]);
        assert_near(
            draw(&mut primitives, &before),
            [1.37035, 1.0, 0.0, 1.0],
            0.002,
            "gamma value above white in a float frame",
        );
        let after = load(2, &[(green, state.0, state.1)]);
        assert_near(
            draw(&mut primitives, &after),
            [0.0, 1.0, 0.0, 1.0],
            0.002,
            "the reloaded shader",
        );

        // Linear-light float frame: gamma 0.72974 decodes to linear 0.5, negative clamps to 0.
        let mut linear_primitives = WorldPrimitives::new(&gpu.0, (format, true));
        let linear_set = load(3, &[(half_and_neg, state.0, state.1)]);
        assert_near(
            draw(&mut linear_primitives, &linear_set),
            [0.5, 0.0, 1.0, 1.0],
            0.005,
            "linear-light frame decodes gamma 0.72974 to 0.5 and sanitizes negatives",
        );
    }

    /// Two pipelines sharing one GLSL program but differing in `.define(...)` draw different
    /// pixels on the GPU (#5177).
    #[test]
    #[ignore = "daily"]
    fn defines_specialize_one_glsl_program_into_distinct_gpu_pipelines() {
        let _gpu = crate::gfx::test_gpu::lock();
        let Some(gpu) = device() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let fsh = "\
#version 330
out vec4 fragColor;
void main() {
#ifdef RED_MODE
    fragColor = vec4(1.0, 0.0, 0.0, 1.0);
#else
    fragColor = vec4(0.0, float(GREEN_LEVEL) / 2.0, 1.0, 1.0);
#endif
}
";
        let shared = Identifier::parse("test:core/shared").unwrap();
        let registered = [
            RenderPipeline::new(
                Identifier::parse("test:red").unwrap(),
                shared.clone(),
                PipelineBlend::Translucent,
                WorldDepth::Tested,
            )
            .vertex_shader(Identifier::parse("minecraft:core/position_tex_color").unwrap())
            .define("RED_MODE"),
            RenderPipeline::new(
                Identifier::parse("test:cyan").unwrap(),
                shared,
                PipelineBlend::Translucent,
                WorldDepth::Tested,
            )
            .vertex_shader(Identifier::parse("minecraft:core/position_tex_color").unwrap())
            .define_value("GREEN_LEVEL", "2"),
        ];
        let set = Pipelines::build(&registered, 11, |file| match file {
            "assets/test/shaders/core/shared.fsh" => Ok(Some(fsh.to_owned())),
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        let vertices = [
            quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
            quad([32.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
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
        assert_near(at(16, 32), [255.0, 0.0, 0.0, 255.0], 1.0, "RED_MODE define");
        assert_near(
            at(48, 32),
            [0.0, 255.0, 255.0, 255.0],
            1.0,
            "GREEN_LEVEL 2 define",
        );
    }
