    #[test]
    fn modifier_stacks_intern_and_apply_outermost_wins_with_neoforge_labels() {
        use mod_api::__private::game::RegistrationContextNew;
        use mod_api::{Hooks, ModEntry, RegisterPipelineModifiersEvent, RegistrationContext};

        struct ModRegistrar(Box<dyn Fn(&mut RegisterPipelineModifiersEvent<'_>) + Send + Sync>);
        #[mod_api::__subscriptions]
        impl Hooks for ModRegistrar {
            fn register_pipeline_modifiers(
                &self,
                _: &RegistrationContext,
                event: &mut RegisterPipelineModifiersEvent<'_>,
            ) {
                (self.0)(event);
            }
        }

        let collect = |mods: Vec<ModEntry>| -> Vec<PipelineModifier> {
            let mut staged = Vec::new();
            mod_platform::testing::with_mods(mods.into(), || {
                mod_api::dispatch_register_pipeline_modifiers(
                    &RegistrationContext::new(),
                    &mut staged,
                );
            });
            staged
        };

        let modifiers = collect(vec![
            ModEntry::new(
                "mod_a",
                Box::new(ModRegistrar(Box::new(|ev| {
                    ev.register(
                        PipelineModifier::new(id("mod_a:outer"))
                            .depth(WorldDepth::ThroughWalls)
                            .cull(true),
                    );
                }))),
            ),
            ModEntry::new(
                "mod_b",
                Box::new(ModRegistrar(Box::new(|ev| {
                    ev.register(
                        PipelineModifier::new(id("mod_b:inner"))
                            .depth(WorldDepth::Tested)
                            .depth_write(true),
                    );
                }))),
            ),
        ]);
        assert!(validate_modifiers(&modifiers).is_ok());

        let mut stacks = ModifierStacks::new();
        assert_eq!(stacks.intern(&[]), ModifierStacks::EMPTY);
        let s1 = stacks.intern(&[0, 1]);
        assert_eq!(stacks.intern(&[0, 1]), s1);
        let base = PipelineState::new(PipelineBlend::Translucent, WorldDepth::Tested);
        // Push order: [outer=0, inner=1]. Inner applies first (depth=Tested, depth_write=true),
        // then outer applies (depth=ThroughWalls, cull=true) — outermost wins on `depth`.
        let applied = stacks.apply(s1, base, &modifiers);
        assert_eq!(
            applied.depth_stencil.map(|ds| (ds.compare, ds.write)),
            Some((DepthCompare::Always, true))
        );
        assert!(applied.cull);
        assert_eq!(
            stacks.label(s1, "example:glow", &modifiers),
            "example:glow/transform/mod_b/inner/transform/mod_a/outer"
        );

        // Non-finite depth bias on a modifier fails validation.
        let bad_bias = collect(vec![ModEntry::new(
            "bad_mod",
            Box::new(ModRegistrar(Box::new(|ev| {
                ev.register(PipelineModifier::new(id("bad_mod:nan")).depth_bias(0, f32::NAN));
            }))),
        )]);
        assert!(matches!(
            validate_modifiers(&bad_bias),
            Err(ModifierRegistrationError::InvalidState { .. })
        ));

        // Duplicate modifier ID fails validation naming both mods.
        let dup = collect(vec![
            ModEntry::new(
                "first_mod",
                Box::new(ModRegistrar(Box::new(|ev| {
                    ev.register(PipelineModifier::new(id("shared:dup")));
                }))),
            ),
            ModEntry::new(
                "second_mod",
                Box::new(ModRegistrar(Box::new(|ev| {
                    ev.register(PipelineModifier::new(id("shared:dup")));
                }))),
            ),
        ]);
        let err = validate_modifiers(&dup).unwrap_err().to_string();
        assert!(
            err.contains("first_mod") && err.contains("second_mod"),
            "{err}"
        );
    }

    #[test]
    fn build_refuses_invalid_pipeline_state_and_exposes_registered_topology() {
        let read = |file: &str| match file {
            "assets/example/shaders/core/tri.vsh" => Ok(Some(VSH.to_owned())),
            "assets/example/shaders/core/tri.fsh" => Ok(Some(GLOW_FSH.to_owned())),
            other => Ok(stub_asset(other)),
        };

        let valid = [RenderPipeline::new(
            id("example:tri"),
            id("example:core/tri"),
            PipelineBlend::Opaque,
            WorldDepth::Tested,
        )
        .topology(PrimitiveTopology::TriangleFan)];
        let set = Pipelines::build(&valid, 1, read).unwrap();
        assert_eq!(set.topology(0), Some(PrimitiveTopology::TriangleFan));
        assert_eq!(set.topology(1), None);

        let bad_bias = [RenderPipeline::new(
            id("example:nan_bias"),
            id("example:core/tri"),
            PipelineBlend::Opaque,
            WorldDepth::Tested,
        )
        .depth_bias(0, f32::NAN)];
        assert!(Pipelines::build(&bad_bias, 2, read).is_err());

        let bad_target = [RenderPipeline::new(
            id("example:bad_target"),
            id("example:core/tri"),
            PipelineBlend::Opaque,
            WorldDepth::Tested,
        )
        .color_target(mod_api::MAX_COLOR_TARGETS, Some(ColorTargetState::DEFAULT))];
        assert!(Pipelines::build(&bad_target, 3, read).is_err());

        let mixed_mrt = [RenderPipeline::new(
            id("example:mixed_mrt"),
            id("example:core/tri"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .color_target(
            0,
            Some(ColorTargetState::blended(PipelineBlend::Translucent)),
        )
        .color_target(1, Some(ColorTargetState::blended(PipelineBlend::Additive)))];
        assert!(Pipelines::build(&mixed_mrt, 4, read).is_err());
    }

    #[test]
    fn custom_render_types_validate_resolve_and_reject_stale_handles() {
        let read = |file: &str| match file {
            "assets/example/shaders/core/tri.vsh" => Ok(Some(VSH.to_owned())),
            "assets/example/shaders/core/tri.fsh" => Ok(Some(GLOW_FSH.to_owned())),
            other => Ok(stub_asset(other)),
        };
        let mod_pipe = RenderPipeline::new(
            id("example:glow"),
            id("example:core/tri"),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        );
        let vanilla = VanillaPipelines {
            required: HashSet::from(["minecraft:pipeline/solid".to_owned()]),
            optional: HashSet::new(),
        };

        let custom = vec![
            RenderSetup::new(id("example:glow_rt"), id("example:glow"))
                .use_lightmap(true)
                .sort_on_upload(true)
                .layering(LayeringTransform::ViewOffsetZ)
                .texture_transform(TextureTransform::Offset([0.25, 0.5])),
        ];
        assert!(validate_render_types(&custom, std::slice::from_ref(&mod_pipe), &vanilla).is_ok());

        // Builtin collision fails.
        let builtin_clash = vec![RenderSetup::new(
            id("minecraft:item_cutout"),
            id("example:glow"),
        )];
        assert!(matches!(
            validate_render_types(&builtin_clash, std::slice::from_ref(&mod_pipe), &vanilla),
            Err(RegistrationError::BuiltinRenderTypeCollision { .. })
        ));

        // Unknown pipeline fails.
        let unknown_pipe = vec![RenderSetup::new(
            id("example:orphan"),
            id("example:missing_pipeline"),
        )];
        assert!(matches!(
            validate_render_types(&unknown_pipe, std::slice::from_ref(&mod_pipe), &vanilla),
            Err(RegistrationError::UnknownRenderTypePipeline { .. })
        ));

        // Duplicate mod render type ID fails.
        let dup = vec![
            RenderSetup::new(id("example:dup"), id("example:glow")),
            RenderSetup::new(id("example:dup"), id("minecraft:pipeline/solid")),
        ];
        assert!(matches!(
            validate_render_types(&dup, std::slice::from_ref(&mod_pipe), &vanilla),
            Err(RegistrationError::DuplicateRenderTypeId { .. })
        ));

        let gen1 = Pipelines::build(std::slice::from_ref(&mod_pipe), 1, read).unwrap();
        let gen2 = Pipelines::build(&[mod_pipe], 2, read).unwrap();

        // Built-in resolves and validates.
        let item_cutout = gen1
            .resolve_render_type_in(&custom, &id("minecraft:item_cutout"))
            .unwrap();
        assert!(matches!(
            gen1.render_type_slot_in(&custom, item_cutout),
            Ok(ResolvedRenderType::Builtin(BuiltinRenderType::ItemCutout))
        ));

        // Custom resolves in gen1 and is stale in gen2.
        let glow_rt = gen1
            .resolve_render_type_in(&custom, &id("example:glow_rt"))
            .unwrap();
        assert!(matches!(
            gen1.render_type_slot_in(&custom, glow_rt),
            Ok(ResolvedRenderType::Custom {
                slot: 0,
                mod_pipeline_slot: Some(0),
                ..
            })
        ));
        let resolved = gen1.render_type_slot_in(&custom, glow_rt).unwrap();
        assert!(resolved.is_translucent());
        assert_eq!(resolved.layering(), LayeringTransform::ViewOffsetZ);
        assert_eq!(
            resolved.texture_transform(),
            TextureTransform::Offset([0.25, 0.5])
        );
        let cutout = gen1.render_type_slot_in(&custom, item_cutout).unwrap();
        assert!(!cutout.is_translucent());
        assert_eq!(cutout.layering(), LayeringTransform::None);
        // The setup's lightmap and outline reach the resolved type.
        assert!(resolved.uses_lightmap());
        assert_eq!(resolved.outline(), RenderTypeOutline::None);
        assert!(cutout.uses_lightmap());
        assert_eq!(cutout.outline(), RenderTypeOutline::Masked(None));
        assert_eq!(
            gen2.render_type_slot_in(&custom, glow_rt).unwrap_err(),
            RenderTypeError::Stale
        );
        assert_eq!(
            gen1.resolve_render_type_in(&custom, &id("example:nope")),
            Err(RenderTypeError::Unknown)
        );
    }

    /// `RenderSetup.useLightmap` and `OutlineProperty` as the item draws read them: a setup
    /// without `use_lightmap` binds no lightmap; `NONE` adds nothing to the outline, `IS_OUTLINE`
    /// is the outline itself, and `AFFECTS_OUTLINE` is masked by its named texture binding, or
    /// adds nothing when the setup has no binding of that name (`RenderType.outline()` empty).
    /// The built-ins follow `RenderTypes`.
    #[test]
    fn a_render_types_lightmap_and_outline_follow_its_setup() {
        use mod_api::{SamplerAddress, SamplerFilter};
        let mask = RenderTypeTextureSource::StandaloneTexture(id("example:mask"));
        let atlas = RenderTypeTextureSource::AtlasSprite(id("example:item/glow"));
        let setup = || RenderSetup::new(id("example:rt"), id("example:glow"));
        let bound = |setup: RenderSetup, name: &str, source: &RenderTypeTextureSource| {
            setup.with_texture(
                name,
                source.clone(),
                SamplerFilter::Nearest,
                SamplerAddress::ClampToEdge,
            )
        };
        let affects = |texture: Option<&str>| OutlineProperty::AffectsOutline {
            texture: texture.map(String::from),
        };
        let cases = [
            (setup(), false, RenderTypeOutline::None),
            (
                setup()
                    .use_lightmap(true)
                    .outline(OutlineProperty::IsOutline),
                true,
                RenderTypeOutline::Itself,
            ),
            // No `Sampler0` binding: no outline.
            (
                setup().outline(affects(None)),
                false,
                RenderTypeOutline::None,
            ),
            (
                bound(setup(), "Sampler0", &atlas).outline(affects(None)),
                false,
                RenderTypeOutline::Masked(Some(&atlas)),
            ),
            (
                bound(bound(setup(), "Sampler0", &atlas), "Mask", &mask)
                    .outline(affects(Some("Mask"))),
                false,
                RenderTypeOutline::Masked(Some(&mask)),
            ),
            // A named mask the setup does not bind: no outline, even with a `Sampler0`.
            (
                bound(setup(), "Sampler0", &atlas).outline(affects(Some("Mask"))),
                false,
                RenderTypeOutline::None,
            ),
        ];
        for (setup, lightmap, outline) in &cases {
            let resolved = ResolvedRenderType::Custom {
                slot: 0,
                setup,
                mod_pipeline_slot: None,
            };
            assert_eq!(resolved.uses_lightmap(), *lightmap, "{setup:?}");
            assert_eq!(resolved.outline(), *outline, "{setup:?}");
        }
        for (builtin, lightmap, outline) in [
            (
                BuiltinRenderType::EntityCutout,
                true,
                RenderTypeOutline::Masked(None),
            ),
            (
                BuiltinRenderType::ItemTranslucent,
                true,
                RenderTypeOutline::Masked(None),
            ),
            (BuiltinRenderType::Eyes, false, RenderTypeOutline::None),
            (
                BuiltinRenderType::EnergySwirl,
                true,
                RenderTypeOutline::None,
            ),
            (BuiltinRenderType::Lightning, false, RenderTypeOutline::None),
        ] {
            let resolved = ResolvedRenderType::Builtin(builtin);
            assert_eq!(resolved.uses_lightmap(), lightmap, "{builtin:?}");
            assert_eq!(resolved.outline(), outline, "{builtin:?}");
        }
    }

    #[test]
    fn layering_and_texture_transform_matrices_match_vanilla_formulas() {
        let id_mat = glam::Mat4::IDENTITY;
        assert_eq!(
            layering_transform_matrix(LayeringTransform::None, id_mat, false),
            id_mat
        );
        // 1 - 1/4096 and 1 + 1/4096 are exact in f32.
        let persp_z = layering_transform_matrix(LayeringTransform::ViewOffsetZ, id_mat, false);
        assert_eq!(persp_z.x_axis.x, 0.999_755_86);
        assert_eq!(persp_z.w_axis, glam::Vec4::new(0.0, 0.0, 0.0, 1.0));
        let persp_fwd =
            layering_transform_matrix(LayeringTransform::ViewOffsetZForward, id_mat, false);
        assert_eq!(persp_fwd.z_axis.z, 1.000_244_1);
        let ortho_z = layering_transform_matrix(LayeringTransform::ViewOffsetZ, id_mat, true);
        assert_eq!(ortho_z.w_axis.z, 0.001_953_125);
        let ortho_fwd =
            layering_transform_matrix(LayeringTransform::ViewOffsetZForward, id_mat, true);
        assert_eq!(ortho_fwd.w_axis.z, -0.001_953_125);

        assert_eq!(
            texture_transform_matrix(TextureTransform::Default, 1000, 0.5),
            id_mat
        );
        let offset = texture_transform_matrix(TextureTransform::Offset([0.25, -0.5]), 0, 0.5);
        assert_eq!(offset.w_axis.x, 0.25);
        assert_eq!(offset.w_axis.y, -0.5);
        // sin and cos of the f32 `PI / 18`, times each glint scale, rounded to f32.
        let glint = texture_transform_matrix(TextureTransform::Glint, 0, 0.5);
        assert_eq!(
            glint.x_axis,
            glam::Vec4::new(
                f32::from_bits(0x40fc1c5c),
                f32::from_bits(0x3fb1d0d4),
                0.0,
                0.0
            )
        );
        assert_eq!(
            glint.y_axis,
            glam::Vec4::new(
                -f32::from_bits(0x3fb1d0d4),
                f32::from_bits(0x40fc1c5c),
                0.0,
                0.0
            )
        );
        assert_eq!(glint.z_axis.z, 8.0);
        let entity = texture_transform_matrix(TextureTransform::EntityGlint, 0, 0.5);
        assert_eq!(entity.x_axis.x, f32::from_bits(0x3efc1c5c));
        assert_eq!(entity.x_axis.y, f32::from_bits(0x3db1d0d4));
        let armor = texture_transform_matrix(TextureTransform::ArmorEntityGlint, 0, 0.5);
        assert_eq!(armor.x_axis.x, f32::from_bits(0x3e2159d4));
        assert_eq!(armor.y_axis.x, -f32::from_bits(0x3ce39aa9));
        // `ticks = millis * speed * 8`: 55000 ms at 1.0 is 440000 ticks, which wraps to
        // 440000 % 110000 = 0 and 440000 % 30000 = 20000 → u = 0, v = 2/3.
        let scrolled = texture_transform_matrix(TextureTransform::Glint, 55_000, 1.0);
        assert_eq!(scrolled.w_axis.x, 0.0);
        assert_eq!(scrolled.w_axis.y, f32::from_bits(0x3f2aaaab));
    }
