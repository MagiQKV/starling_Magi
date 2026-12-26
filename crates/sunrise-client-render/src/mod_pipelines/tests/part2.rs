    #[test]
    fn register_validates_pack_bindings_collisions_reserved_names_and_ordering() {
        use mod_api::{
            Hooks, ModEntry, PackBinding, PackDepthTarget, PackPassSlot, PackUniformDecl,
            PackUniformType, PipelineGeometryClass, RegisterRenderPipelinesEvent,
            RegistrationContext,
        };

        struct Custom(Box<dyn Fn(&mut RegisterRenderPipelinesEvent<'_>) + Send + Sync>);
        #[mod_api::__subscriptions]
        impl Hooks for Custom {
            fn register_render_pipelines(
                &self,
                _: &RegistrationContext,
                event: &mut RegisterRenderPipelinesEvent<'_>,
            ) {
                (self.0)(event);
            }
        }

        let run = |mods: Vec<ModEntry>| -> Result<Vec<RenderPipeline>, String> {
            let mut result = Err(String::new());
            mod_platform::testing::with_mods(mods.into(), || {
                let mut staged = Vec::new();
                let mut staged_render_types = Vec::new();
                let mut staged_compute = Vec::new();
                mod_api::dispatch_register_render_pipelines(
                    &RegistrationContext::new(),
                    &mut staged_render_types,
                    &mut staged_compute,
                    &mut staged,
                );
                result = validate_pack_bindings(&staged).map(|()| staged);
            });
            result
        };

        // Same mod sharing one auxiliary depth target, uniform, and define across opaque +
        // translucent pipelines succeeds, and preserves pack pass ordering.
        let shared_target = || {
            PackDepthTarget::new(id("alpha:aux_depth"))
                .depth_sampler("alphaDepthTex0")
                .opaque_depth_sampler("alphaDepthTex1")
        };
        let ok = run(vec![
            ModEntry::new(
                "alpha",
                Box::new(Custom(Box::new(move |ev| {
                    ev.register(
                        pipeline("alpha:opaque", "alpha:opaque")
                            .geometry_class(PipelineGeometryClass::Terrain)
                            .pack_binding(
                                PackBinding::new()
                                    .program("alpha_terrain")
                                    .slot(PackPassSlot::AfterOpaqueGbuffers)
                                    .define("ALPHA_LAYER")
                                    .define_value("ALPHA_MAT_LEAF", "1")
                                    .depth_target(shared_target())
                                    .frame_uniform(
                                        PackUniformDecl::new(
                                            "alphaProjection",
                                            PackUniformType::Mat4,
                                        )
                                        .with_previous("alphaPreviousProjection"),
                                    ),
                            ),
                    );
                    ev.register(
                        pipeline("alpha:water", "alpha:water")
                            .geometry_class(PipelineGeometryClass::Translucent)
                            .pack_binding(
                                PackBinding::new()
                                    .program("alpha_water")
                                    .program("alpha_terrain")
                                    .slot(PackPassSlot::AfterTranslucentGbuffers)
                                    .define("ALPHA_LAYER")
                                    .depth_target(shared_target())
                                    .frame_uniform(
                                        PackUniformDecl::new(
                                            "alphaProjection",
                                            PackUniformType::Mat4,
                                        )
                                        .with_previous("alphaPreviousProjection"),
                                    ),
                            ),
                    );
                }))),
            ),
            ModEntry::new(
                "beta",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(
                        pipeline("beta:contraption", "beta:contraption")
                            .geometry_class(PipelineGeometryClass::Entity),
                    );
                }))),
            ),
        ])
        .unwrap();
        assert_eq!(ok.len(), 3);
        assert_eq!(
            ok[0].effective_pack_programs(),
            [
                "alpha_terrain",
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ]
        );
        assert_eq!(
            ok[1].effective_pack_programs(),
            [
                "alpha_water",
                "alpha_terrain",
                "gbuffers_water",
                "gbuffers_terrain",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ]
        );
        assert_eq!(
            ok[2].effective_pack_programs(),
            [
                "gbuffers_entities",
                "gbuffers_textured_lit",
                "gbuffers_textured",
                "gbuffers_basic",
            ]
        );
        assert!(ok[0].effective_pack_slot().unwrap() < ok[1].effective_pack_slot().unwrap());

        // Cross-mod sampler collision names both mods and the colliding sampler.
        let sampler_err = run(vec![
            ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(pipeline("mod_one:p", "mod_one:p").pack_binding(
                        PackBinding::new().depth_target(
                            PackDepthTarget::new(id("mod_one:d")).depth_sampler("sharedTex"),
                        ),
                    ));
                }))),
            ),
            ModEntry::new(
                "mod_two",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(pipeline("mod_two:p", "mod_two:p").pack_binding(
                        PackBinding::new().depth_target(
                            PackDepthTarget::new(id("mod_two:d")).opaque_depth_sampler("sharedTex"),
                        ),
                    ));
                }))),
            ),
        ])
        .unwrap_err();
        assert!(sampler_err.contains("sharedTex"), "{sampler_err}");
        assert!(sampler_err.contains("mod_one"), "{sampler_err}");
        assert!(sampler_err.contains("mod_two"), "{sampler_err}");

        // Cross-mod uniform collision (including previous_name) names both mods.
        let uniform_err = run(vec![
            ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(
                        pipeline("mod_one:p", "mod_one:p").pack_binding(
                            PackBinding::new().frame_uniform(
                                PackUniformDecl::new("customProj", PackUniformType::Mat4)
                                    .with_previous("customPrevProj"),
                            ),
                        ),
                    );
                }))),
            ),
            ModEntry::new(
                "mod_two",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(pipeline("mod_two:p", "mod_two:p").pack_binding(
                        PackBinding::new().frame_uniform(PackUniformDecl::new(
                            "customPrevProj",
                            PackUniformType::Mat4,
                        )),
                    ));
                }))),
            ),
        ])
        .unwrap_err();
        assert!(uniform_err.contains("customPrevProj"), "{uniform_err}");
        assert!(uniform_err.contains("mod_one"), "{uniform_err}");
        assert!(uniform_err.contains("mod_two"), "{uniform_err}");

        // Cross-mod define collision names both mods.
        let define_err = run(vec![
            ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(
                        pipeline("mod_one:p", "mod_one:p")
                            .pack_binding(PackBinding::new().define("SHARED_FLAG")),
                    );
                }))),
            ),
            ModEntry::new(
                "mod_two",
                Box::new(Custom(Box::new(|ev| {
                    ev.register(
                        pipeline("mod_two:p", "mod_two:p")
                            .pack_binding(PackBinding::new().define("SHARED_FLAG")),
                    );
                }))),
            ),
        ])
        .unwrap_err();
        assert!(define_err.contains("SHARED_FLAG"), "{define_err}");
        assert!(define_err.contains("mod_one"), "{define_err}");
        assert!(define_err.contains("mod_two"), "{define_err}");

        // Reserved vanilla/Iris samplers, built-in images, and uniforms are refused in either
        // sampler or uniform position (they share GLSL's `uniform` namespace).
        for reserved_sampler in [
            "depthtex0",
            "colortex0",
            "shadowtex0",
            "noisetex",
            "colorimg0",
            "colorimg15",
            "shadowcolorimg0",
            "shadowcolorimg1",
            "cameraPosition",
            "bossBattle",
        ] {
            let err = run(vec![ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(move |ev| {
                    ev.register(pipeline("mod_one:p", "mod_one:p").pack_binding(
                        PackBinding::new().depth_target(
                            PackDepthTarget::new(id("mod_one:d")).depth_sampler(reserved_sampler),
                        ),
                    ));
                }))),
            )])
            .unwrap_err();
            assert!(err.contains(reserved_sampler), "{err}");
            assert!(err.contains("mod_one"), "{err}");
        }
        for reserved_uniform in [
            "gbufferProjection",
            "cameraPosition",
            "worldTime",
            "depthtex0",
            "colorimg0",
            "shadowcolorimg0",
            "bossBattle",
        ] {
            let err = run(vec![ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(move |ev| {
                    ev.register(pipeline("mod_one:p", "mod_one:p").pack_binding(
                        PackBinding::new().frame_uniform(PackUniformDecl::new(
                            reserved_uniform,
                            PackUniformType::Mat4,
                        )),
                    ));
                }))),
            )])
            .unwrap_err();
            assert!(err.contains(reserved_uniform), "{err}");
            assert!(err.contains("mod_one"), "{err}");
        }
        // A built-in uniform is refused in the other two positions too: an opaque depth sampler,
        // and a frame uniform's previous-value name.
        for reserved in ["cameraPosition", "bossBattle"] {
            let opaque = run(vec![ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(move |ev| {
                    ev.register(pipeline("mod_one:p", "mod_one:p").pack_binding(
                        PackBinding::new().depth_target(
                            PackDepthTarget::new(id("mod_one:d")).opaque_depth_sampler(reserved),
                        ),
                    ));
                }))),
            )])
            .unwrap_err();
            assert!(opaque.contains(reserved), "{opaque}");
            let previous = run(vec![ModEntry::new(
                "mod_one",
                Box::new(Custom(Box::new(move |ev| {
                    ev.register(
                        pipeline("mod_one:p", "mod_one:p").pack_binding(
                            PackBinding::new().frame_uniform(
                                PackUniformDecl::new("modProjection", PackUniformType::Mat4)
                                    .with_previous(reserved),
                            ),
                        ),
                    );
                }))),
            )])
            .unwrap_err();
            assert!(previous.contains(reserved), "{previous}");
            assert!(previous.contains("mod_one"), "{previous}");
        }

        // Same identifier claimed as both a sampler and a uniform is refused (same-mod and cross-mod).
        let same_mod_ns_err = run(vec![ModEntry::new(
            "mod_one",
            Box::new(Custom(Box::new(|ev| {
                ev.register(
                    pipeline("mod_one:p", "mod_one:p").pack_binding(
                        PackBinding::new()
                            .depth_target(
                                PackDepthTarget::new(id("mod_one:d")).depth_sampler("sharedId"),
                            )
                            .frame_uniform(PackUniformDecl::new(
                                "sharedId",
                                PackUniformType::Float,
                            )),
                    ),
                );
            }))),
        )])
        .unwrap_err();
        assert!(same_mod_ns_err.contains("sharedId"), "{same_mod_ns_err}");
        assert!(same_mod_ns_err.contains("mod_one"), "{same_mod_ns_err}");

        let cross_mod_ns_err =
            run(vec![
                ModEntry::new(
                    "mod_one",
                    Box::new(Custom(Box::new(|ev| {
                        ev.register(pipeline("mod_one:p", "mod_one:p").pack_binding(
                            PackBinding::new().frame_uniform(PackUniformDecl::new(
                                "crossNs",
                                PackUniformType::Mat4,
                            )),
                        ));
                    }))),
                ),
                ModEntry::new(
                    "mod_two",
                    Box::new(Custom(Box::new(|ev| {
                        ev.register(pipeline("mod_two:p", "mod_two:p").pack_binding(
                            PackBinding::new().depth_target(
                                PackDepthTarget::new(id("mod_two:d")).depth_sampler("crossNs"),
                            ),
                        ));
                    }))),
                ),
            ])
            .unwrap_err();
        assert!(cross_mod_ns_err.contains("crossNs"), "{cross_mod_ns_err}");
        assert!(cross_mod_ns_err.contains("mod_one"), "{cross_mod_ns_err}");
        assert!(cross_mod_ns_err.contains("mod_two"), "{cross_mod_ns_err}");

        // Within-mod uniform role collision across two pipelines (`name` vs `previous_name`).
        let role_err = run(vec![ModEntry::new(
            "mod_one",
            Box::new(Custom(Box::new(|ev| {
                ev.register(pipeline("mod_one:a", "mod_one:a").pack_binding(
                    PackBinding::new().frame_uniform(
                        PackUniformDecl::new("projA", PackUniformType::Mat4).with_previous("projB"),
                    ),
                ));
                ev.register(
                    pipeline("mod_one:b", "mod_one:b").pack_binding(
                        PackBinding::new()
                            .frame_uniform(PackUniformDecl::new("projB", PackUniformType::Mat4)),
                    ),
                );
            }))),
        )])
        .unwrap_err();
        assert!(role_err.contains("projB"), "{role_err}");
        assert!(role_err.contains("mod_one"), "{role_err}");

        // Invalid define syntax is refused at registration.
        let bad_define = run(vec![ModEntry::new(
            "mod_one",
            Box::new(Custom(Box::new(|ev| {
                ev.register(
                    pipeline("mod_one:p", "mod_one:p")
                        .pack_binding(PackBinding::new().define_value("VALID", "1\n#define BAD")),
                );
            }))),
        )])
        .unwrap_err();
        assert!(bad_define.contains("mod_one"), "{bad_define}");
        assert!(bad_define.contains("VALID"), "{bad_define}");
    }

    #[test]
    fn pack_runtime_helpers_deduplicate_targets_uniforms_and_defines() {
        use mod_api::{
            PackBinding, PackDepthTarget, PackGlslInput, PackUniformDecl, PipelineGeometryClass,
        };
        let shared_depth = PackDepthTarget::new(id("example:aux_depth"))
            .depth_sampler("modDepthTex0")
            .opaque_depth_sampler("modDepthTex1");
        let opaque = RenderPipeline::new(
            id("example:opaque"),
            id("example:opaque"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .depth_write(true)
        .geometry_class(PipelineGeometryClass::Terrain)
        .pack_binding(
            PackBinding::new()
                .program("custom_terrain")
                .define("EXAMPLE_EXT")
                .define_value("EXAMPLE_LEVEL", "2")
                .depth_target(shared_depth.clone())
                .frame_uniform(
                    PackUniformDecl::new("modProj", PackUniformType::Mat4)
                        .with_previous("prevModProj"),
                )
                .glsl_binding(PackGlslInput::new(
                    "color",
                    "modColor",
                    PackUniformType::Vec4,
                )),
        );
        let water = RenderPipeline::new(
            id("example:water"),
            id("example:water"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .depth_write(true)
        .geometry_class(PipelineGeometryClass::Translucent)
        .pack_binding(
            PackBinding::new()
                .program("custom_water")
                .define("EXAMPLE_EXT")
                .depth_target(shared_depth)
                .frame_uniform(PackUniformDecl::new("modNear", PackUniformType::Float)),
        );
        let uniform_only = RenderPipeline::new(
            id("example:uniform_only"),
            id("example:uniform_only"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .pack_binding(
            PackBinding::new()
                .frame_uniform(PackUniformDecl::new("modFar", PackUniformType::Float)),
        );
        let plain = pipeline("example:plain", "example:plain");
        let list = [opaque, water, uniform_only, plain];

        let defines = pack_defines_of(&list);
        assert_eq!(defines, vec![("EXAMPLE_EXT", ""), ("EXAMPLE_LEVEL", "2")]);

        let reqs = pack_program_requests_of(&list);
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].slot, 0);
        assert_eq!(reqs[0].programs[0], "custom_terrain");
        assert_eq!(reqs[0].programs[1], "gbuffers_terrain");
        assert_eq!(reqs[0].group, sunrise_shaders::Group::Gbuffers);
        assert_eq!(reqs[0].default_blend, None);
        assert!(
            reqs[0]
                .inputs
                .attributes
                .iter()
                .any(|(k, v)| k == "modColor" && v == "mod_color")
        );
        assert_eq!(reqs[1].slot, 1);
        assert_eq!(reqs[1].programs[0], "custom_water");
        assert_eq!(reqs[1].programs[1], "gbuffers_water");
        assert_eq!(reqs[1].group, sunrise_shaders::Group::Translucent);
        assert_eq!(
            reqs[1].default_blend,
            Some(sunrise_shaders::TRANSLUCENT_BLEND)
        );

        let runtime = pack_runtime_specs_of(&list);
        assert_eq!(runtime.depth_targets.len(), 1);
        assert_eq!(
            runtime.depth_targets[0].depth_samplers,
            vec!["modDepthTex0"]
        );
        assert_eq!(
            runtime.depth_targets[0].opaque_depth_samplers,
            vec!["modDepthTex1"]
        );
        assert_eq!(runtime.uniforms.len(), 3);
        assert!(runtime.uniforms.iter().any(|u| u.name == "modFar"));
        assert_eq!(runtime.pipelines.len(), 2);
        assert_eq!(runtime.pipelines[0].depth_target, Some(0));
        assert_eq!(runtime.pipelines[1].depth_target, Some(0));
        assert!(runtime.pipelines[0].depth_write);
        assert!(runtime.pipelines[1].depth_write);

        assert_eq!(
            lookup_pack_uniform_type_in(&list, "modProj"),
            Some(PackUniformType::Mat4)
        );
        assert_eq!(
            lookup_pack_uniform_type_in(&list, "modNear"),
            Some(PackUniformType::Float)
        );
        assert_eq!(lookup_pack_uniform_type_in(&list, "unknown"), None);
    }

    #[test]
    fn an_explicit_main_depth_target_allows_requested_writes_and_cull_reaches_the_pack_spec() {
        use mod_api::{PackBinding, PackDepthTarget, PackProgramMode, PipelineGeometryClass};
        use sunrise_render_shaderpack::pack_post::ModProgramMode;
        let translucent = |name: &str, binding: PackBinding, cull: bool| {
            RenderPipeline::new(
                id(name),
                id(name),
                PipelineBlend::Translucent,
                WorldDepth::Tested,
            )
            .geometry_class(PipelineGeometryClass::Translucent)
            .depth_write(true)
            .cull(cull)
            .pack_binding(binding)
        };
        let list = [
            // A translucent slot without an explicit target cannot write depth.
            translucent("example:plain", PackBinding::new(), false),
            translucent(
                "example:main",
                PackBinding::new().depth_target(PackDepthTarget::Main),
                true,
            ),
            translucent(
                "example:own_vertex",
                PackBinding::new().program_mode(PackProgramMode::ModVertexPackFragment),
                true,
            ),
        ];
        let runtime = pack_runtime_specs_of(&list);
        let [plain, main, own_vertex] = &runtime.pipelines[..] else {
            panic!("three pipelines expected");
        };
        assert!(!plain.depth_write && !plain.cull);
        assert_eq!(plain.program_mode, ModProgramMode::PackVertexAndFragment);
        assert!(main.depth_write);
        assert_eq!(main.depth_target, None);
        assert!(main.cull);
        assert_eq!(main.program_mode, ModProgramMode::PackVertexAndFragment);
        assert!(own_vertex.cull);
        assert_eq!(
            own_vertex.program_mode,
            ModProgramMode::ModVertexPackFragment
        );
    }

    #[test]
    fn only_a_declared_depth_bias_reaches_the_pack_spec_in_standard_z() {
        let biased = |name: &str, constant: i32, slope: f32| {
            RenderPipeline::new(
                id(name),
                id(name),
                PipelineBlend::Opaque,
                WorldDepth::Tested,
            )
            .depth_compare(mod_api::DepthCompare::Greater)
            .depth_bias(constant, slope)
            .pack_binding(
                mod_api::PackBinding::new()
                    .program("example_program")
                    .slot(mod_api::PackPassSlot::AfterOpaqueGbuffers),
            )
        };
        let list = [
            biased("example:none", 0, 0.0),
            biased("example:both", 100, 2.0),
            biased("example:slope", 0, 3.0),
        ];
        let runtime = pack_runtime_specs_of(&list);
        let [none, both, slope] = &runtime.pipelines[..] else {
            panic!("three pipelines expected");
        };
        assert_eq!(none.depth_bias, None);
        // Reversed-Z bias 100 and 2.0 are -100 and -2.0 in the pack's forward depth.
        assert_eq!(
            both.depth_bias,
            Some(wgpu::DepthBiasState {
                constant: -100,
                slope_scale: -2.0,
                clamp: 0.0,
            })
        );
        assert_eq!(
            slope.depth_bias,
            Some(wgpu::DepthBiasState {
                constant: 0,
                slope_scale: -3.0,
                clamp: 0.0,
            })
        );
    }
