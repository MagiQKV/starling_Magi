    #[test]
    #[ignore = "daily"]
    fn prepared_oit_run_ranges_after_rejected_run_draw_their_own_pipeline() {
        use super::super::oit::{CloudSamples, Stage};
        let _guard = crate::gfx::test_gpu::lock();
        let Some((device, queue)) = crate::gfx::test_gpu::oit_device() else {
            return;
        };
        let oit_alpha = |alpha: &str| {
            format!(
                "#version 330\n#include <minecraft:oit.glsl>\n#ifndef OIT_ALPHA_ONLY\nout vec4 fragColor;\n#endif\nvoid main() {{\n#ifdef OIT_ALPHA_ONLY\n    executeAlphaOnlyPhase(gl_FragCoord.z, {alpha});\n#else\n#ifdef OIT_ACCUMULATE\n    fragColor = sampleColorForAccumulation(vec4(1.0, 0.0, 0.0, {alpha}));\n#else\n    fragColor = vec4(1.0, 0.0, 0.0, {alpha});\n#endif\n#endif\n}}\n"
            )
        };
        let shaders = [
            "#version 330\nout vec4 fragColor;\nvoid main() { fragColor = vec4(1.0); }\n"
                .to_owned(),
            oit_alpha("0.5"),
            oit_alpha("0.25"),
        ];
        let registered: [RenderPipeline; 3] = std::array::from_fn(|slot| {
            let p = RenderPipeline::new(
                Identifier::parse(&format!("test:oit_p{slot}")).unwrap(),
                Identifier::parse(&format!("test:core/oit{slot}")).unwrap(),
                if slot == 0 {
                    PipelineBlend::Opaque
                } else {
                    PipelineBlend::Translucent
                },
                WorldDepth::ThroughWalls,
            );
            if slot == 0 { p } else { p.order_independent() }
        });
        let set = Pipelines::build(&registered, 6671, |file| {
            if let Some(rest) = file.strip_prefix("assets/test/shaders/core/oit") {
                if rest.ends_with(".vsh") {
                    return Ok(Some(VSH.to_owned()));
                }
                if let Some(num) = rest.strip_suffix(".fsh") {
                    let slot: usize = num.parse().unwrap();
                    return Ok(Some(shaders[slot].clone()));
                }
            }
            Ok(stub_asset(file))
        })
        .unwrap();

        let oit_vertices = [
            quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
            quad([0.0, 0.0, 32.0, 64.0], 2.0, [255; 4]),
            quad([32.0, 0.0, 64.0, 64.0], 2.0, [255; 4]),
        ]
        .concat();
        let oit_runs: [PipelineRun; 3] = std::array::from_fn(|slot| PipelineRun {
            slot: slot as u32,
            stage: Stage::DepthBounds as u32,
            quads: 1,
            modifier_stack: 0,
        });

        let mut primitives =
            WorldPrimitives::new(&device, (wgpu::TextureFormat::Rgba8Unorm, false));
        primitives.pipelines.build(&device, &set, None).unwrap();
        let aux = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: SIZE,
                    height: SIZE,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        assert!(primitives.prepare(
            &device,
            &mut |buffer, bytes| queue.write_buffer(buffer, 0, bytes),
            &world_primitives::Batch {
                pipelines: Batch {
                    set: Some(&set),
                    oit_vertices: &oit_vertices,
                    oit_runs: &oit_runs,
                    ..Default::default()
                },
                ..Default::default()
            },
            view_proj(),
            [SIZE, SIZE],
            &aux,
            None,
        ));
        primitives.prepare_oit_mod_pipelines(
            &device,
            Some(CloudSamples {
                generation: 1,
                views: [&aux; 3],
            }),
        );
        assert_eq!(primitives.pipelines.oit_runs.len(), 2);

        let alphas = |range| {
            draw_prepared_run_samples::<16>(
                &device,
                &queue,
                &primitives,
                wgpu::TextureFormat::Rgba32Float,
                wgpu::Color::TRANSPARENT,
                Some(Stage::DepthBounds),
                range,
            )
            .map(|px| f32::from_le_bytes(px[12..16].try_into().unwrap()))
        };
        assert_eq!(
            alphas(0..1),
            [0.0, 0.0],
            "rejected non-OIT submitted run 0 must draw nothing"
        );
        assert_eq!(
            alphas(1..2),
            [0.5, 0.0],
            "submitted OIT run 1 must draw slot 1 after non-OIT run 0 was rejected"
        );
        assert_eq!(
            alphas(2..3),
            [0.0, 0.25],
            "submitted OIT run 2 must draw slot 2 instead of clamping past self.oit_runs.len()"
        );
    }
