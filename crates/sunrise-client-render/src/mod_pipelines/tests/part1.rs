    use super::*;
    use mod_api::__private::game::RegistrationContextNew;
    use mod_api::WorldDepth;

    /// Every macro the game defines when it serves Sunrise's HDR to a pack is refused as a
    /// mod's pack define, so only the serving decision sets it.
    #[test]
    fn a_mod_pack_define_cant_set_sunrise_hdrs_macros() {
        let plain = sunrise_shaders::Macros::standard();
        let mut served = plain.clone();
        served.define_sunrise_hdr(sunrise_shaders::Tonemap::Pack);
        let names: Vec<&str> = served
            .names()
            .filter(|name| !plain.is_defined(name))
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        for name in names {
            let binding = mod_api::PackBinding::new().define(name);
            assert!(binding.validate_syntax().is_err(), "{name}");
        }
    }

    /// The display uniforms of Sunrise's HDR extension stay names a mod may give its own pack
    /// uniforms or samplers, as before them; every other built-in stays reserved.
    #[test]
    fn a_mod_keeps_the_display_uniforms_names() {
        use sunrise_render_shaderpack::pack_uniforms::{DISPLAY, NAMES};
        for name in DISPLAY {
            assert_eq!(reserved_pack_identifier(name), None, "{name}");
        }
        for name in NAMES.iter().filter(|n| !DISPLAY.contains(n)) {
            assert!(reserved_pack_identifier(name).is_some(), "{name}");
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

    const GLOW_FSH: &str = "\
#version 330
#include <minecraft:globals.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
    fragColor = vec4(vertexColor.rgb * (1.0 + sin(GameTime)), vertexColor.a * texCoord0.y);
}
";

    fn stub_asset(file: &str) -> Option<String> {
        let rest = file.strip_prefix("assets/")?;
        let (ns, path) = rest.split_once('/')?;
        sunrise_mod_pipeline::stubs::read(&format!("{ns}:{path}")).map(str::to_owned)
    }

    fn pipeline(id: &str, shader: &str) -> RenderPipeline {
        RenderPipeline::new(
            Identifier::parse(id).unwrap(),
            Identifier::parse(shader).unwrap(),
            PipelineBlend::Additive,
            WorldDepth::ThroughWalls,
        )
    }
    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    #[test]
    fn an_optional_pipeline_that_fails_leaves_the_others_drawing_and_refuses_its_own_use() {
        let registered = [
            pipeline("example:glow", "example:core/glow"),
            pipeline("example:broken", "example:core/broken").optional(),
            pipeline("example:missing", "example:core/nested/missing").optional(),
            pipeline("example:driver", "example:core/glow").optional(),
        ];
        let read = |file: &str| match file {
            "assets/example/shaders/core/glow.vsh" => Ok(Some(VSH.to_owned())),
            "assets/example/shaders/core/glow.fsh" => Ok(Some(GLOW_FSH.to_owned())),
            "assets/example/shaders/core/broken.vsh" => Ok(Some(VSH.to_owned())),
            "assets/example/shaders/core/broken.fsh" => Ok(Some("void nothing() {}".to_owned())),
            "assets/example/shaders/core/nested/missing.vsh" => Ok(None),
            other => Ok(stub_asset(other)),
        };
        let set = Pipelines::build(&registered, 7, read).unwrap();

        let glow = set.resolve(&id("example:glow")).unwrap();
        assert_eq!(set.slot(glow), Ok(0));
        let built = set.built()[0].as_ref().unwrap();
        assert_eq!(
            (
                built.state.blend,
                built.state.depth_stencil.map(|ds| ds.compare)
            ),
            (PipelineBlend::Additive, Some(DepthCompare::Always))
        );
        assert_eq!(
            set.resolve(&id("example:broken")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(
            set.resolve(&id("example:missing")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(
            set.resolve(&id("example:never")),
            Err(RenderPipelineError::Unknown)
        );

        // The GPU turns down a pipeline the load built: it is reported once, a handle taken
        // before is refused, and the rest still draw.
        let driver = set.resolve(&id("example:driver")).unwrap();
        assert!(set.invalidate(3));
        assert!(!set.invalidate(3));
        assert_eq!(set.slot(driver), Err(RenderPipelineError::Invalid));
        assert_eq!(
            set.resolve(&id("example:driver")),
            Err(RenderPipelineError::Invalid)
        );
        assert_eq!(set.slot(glow), Ok(0));
    }

    #[test]
    fn a_required_pipeline_that_fails_fails_the_load_by_name() {
        let registered = [
            pipeline("example:glow", "example:core/glow"),
            pipeline("example:beam", "example:core/beam"),
            pipeline("example:extra", "example:core/extra").optional(),
        ];
        let all_good = |file: &str| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(GLOW_FSH.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        };
        let before = Pipelines::build(&registered, 7, all_good).unwrap();
        let handle = before.resolve(&id("example:beam")).unwrap();

        // A pack broke the required beam and the optional extra: the load fails naming the
        // required one only, so nothing of it is published and the previous load still draws.
        let error = Pipelines::build(&registered, 8, |file| match file {
            "assets/example/shaders/core/glow.vsh"
            | "assets/example/shaders/core/beam.vsh"
            | "assets/example/shaders/core/extra.vsh" => Ok(Some(VSH.to_owned())),
            "assets/example/shaders/core/glow.fsh" => Ok(Some(GLOW_FSH.to_owned())),
            "assets/example/shaders/core/beam.fsh" | "assets/example/shaders/core/extra.fsh" => {
                Ok(Some("garbage".to_owned()))
            }
            other => Ok(stub_asset(other)),
        })
        .unwrap_err();
        assert!(
            error.starts_with(
                "required render pipeline example:beam from mod  refused: assets/example/shaders/core/beam.fsh:"
            ),
            "{error}"
        );
        assert!(!error.contains("example:glow"), "{error}");
        assert!(!error.contains("example:extra"), "{error}");
        assert_eq!(before.slot(handle), Ok(1));
    }

    /// `RenderTypes.entitySolid(Identifier)` and its siblings are memoized per texture: one
    /// texture gives one handle, another texture another, and the handle names its texture and
    /// kind back. Only the three entity kinds take a texture.
    #[test]
    fn a_textured_render_type_is_one_handle_per_kind_and_texture() {
        let set = Pipelines::build(&[], 7, |_| Ok(None)).unwrap();
        let (a, b) = (id("example:dynamic/a"), id("example:dynamic/b"));
        let solid =
            |texture| set.textured_render_type_in(0, BuiltinRenderType::EntitySolid, texture);
        assert_eq!(solid(&a), solid(&a));
        assert_ne!(solid(&a), solid(&b));
        let cutout = set.textured_render_type_in(0, BuiltinRenderType::EntityCutout, &a);
        assert_ne!(cutout, solid(&a));
        assert_eq!(
            set.textured_render_type_of_in(0, cutout.unwrap()),
            Ok((BuiltinRenderType::EntityCutout, a.clone()))
        );
        assert_eq!(
            set.textured_render_type_of_in(0, solid(&b).unwrap()),
            Ok((BuiltinRenderType::EntitySolid, b))
        );
        assert_eq!(
            set.textured_render_type_in(0, BuiltinRenderType::Lightning, &a),
            Err(RenderTypeError::Invalid)
        );
        // A plain built-in handle names no texture, and a handle of another load is stale.
        let plain = mod_api::__private::built::render_type_ref(7, 0);
        assert_eq!(
            set.textured_render_type_of_in(0, plain),
            Err(RenderTypeError::Unknown)
        );
        let earlier = mod_api::__private::built::render_type_ref(6, 40);
        assert_eq!(
            set.textured_render_type_of_in(0, earlier),
            Err(RenderTypeError::Stale)
        );
    }

    #[test]
    fn initial_required_failure_has_a_literal_message() {
        let registered = [pipeline("example:glow", "example:core/glow")];
        let error = Pipelines::build(&registered, 7, |_| Ok(None)).unwrap_err();
        assert_eq!(
            error,
            "required render pipeline example:glow from mod  refused: assets/example/shaders/core/glow.vsh: not found"
        );
    }

    #[test]
    fn a_reload_makes_old_handles_stale_and_can_fix_or_break_a_pipeline() {
        let registered = [pipeline("example:glow", "example:core/glow").optional()];
        let good = |file: &str| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(GLOW_FSH.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        };
        let before = Pipelines::build(&registered, 7, good).unwrap();
        let handle = before.resolve(&id("example:glow")).unwrap();

        // A pack replaced the file with one that doesn't compile: the pipeline is invalid in
        // the new load, and the old handle is stale there, not silently redirected.
        let broken = Pipelines::build(&registered, 8, |file| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some("garbage".to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        })
        .unwrap();
        assert_eq!(broken.slot(handle), Err(RenderPipelineError::Stale));
        assert_eq!(
            broken.resolve(&id("example:glow")),
            Err(RenderPipelineError::Invalid)
        );

        let fixed = Pipelines::build(&registered, 9, good).unwrap();
        assert_eq!(fixed.slot(handle), Err(RenderPipelineError::Stale));
        let again = fixed.resolve(&id("example:glow")).unwrap();
        assert_eq!(fixed.slot(again), Ok(0));
    }

    /// Separate `.vertex_shader(...)`, custom defines, and shared `#include <ns:path>` /
    /// `#moj_import` files all resolve through the resource stack.
    #[test]
    fn vertex_shader_reuse_defines_and_shared_includes_build() {
        let shared_inc = "vec3 palette(float t) { return vec3(t, 1.0 - t, 0.5); }\n";
        let fsh = "\
#version 330
#include <libmod:palette.glsl>
in vec2 texCoord0;
in vec4 vertexColor;
out vec4 fragColor;
void main() {
#ifdef BRIGHT
    fragColor = vec4(palette(texCoord0.x) * float(SCALE), vertexColor.a);
#else
    fragColor = vertexColor;
#endif
}
";
        let registered = [
            pipeline("app:a", "app:core/fx")
                .vertex_shader(id("minecraft:core/position_tex_color"))
                .define("BRIGHT")
                .define_value("SCALE", "2"),
            pipeline("app:b", "app:core/fx").vertex_shader(id("minecraft:core/position_tex_color")),
        ];
        let set = Pipelines::build(&registered, 1, |file| match file {
            "assets/app/shaders/core/fx.fsh" => Ok(Some(fsh.to_owned())),
            "assets/libmod/shaders/include/palette.glsl" => Ok(Some(shared_inc.to_owned())),
            other => Ok(stub_asset(other)),
        })
        .unwrap();
        assert!(set.built()[0].is_some());
        assert!(set.built()[1].is_some());
        assert_eq!(
            set.built()[0].as_ref().unwrap().defines.as_ref(),
            ["BRIGHT", "SCALE 2"]
        );
        assert!(set.built()[1].as_ref().unwrap().defines.is_empty());
    }

    /// Sprites are named as the 2D atlas names them; an id naming a file is refused by name,
    /// and a required pipeline's refusal fails the load with the named cause.
    #[test]
    fn a_textured_pipeline_names_its_sprite_and_refuses_a_file_path() {
        use mod_api::PipelineTexture;
        let pipeline = |id: &str| {
            let name = Identifier::parse("test:core/glow").unwrap();
            RenderPipeline::new(
                Identifier::parse("test:glow").unwrap(),
                name,
                PipelineBlend::Additive,
                WorldDepth::Tested,
            )
            .textured(PipelineTexture::Sprite(Identifier::parse(id).unwrap()))
        };
        let shader = |file: &str| {
            if file.ends_with(".vsh") {
                Ok(Some(VSH.to_owned()))
            } else if file.ends_with(".fsh") {
                Ok(Some(GLOW_FSH.to_owned()))
            } else {
                Ok(stub_asset(file))
            }
        };
        let built = |id| {
            Pipelines::build(&[pipeline(id)], 1, shader)
                .map(|set| set.built()[0].as_ref().unwrap().texture.clone().unwrap())
        };
        assert_eq!(
            built("minecraft:block/stone"),
            Ok(BuiltTexture::Sprite("block/stone".into()))
        );
        assert_eq!(
            built("powah:block/energy_charge"),
            Ok(BuiltTexture::Sprite("powah:block/energy_charge".into()))
        );
        assert_eq!(
            load_texture(&PipelineTexture::Sprite(
                Identifier::parse("test:textures/glow").unwrap()
            )),
            Err(PipelineTextureError::NotASpriteKey)
        );
        assert_eq!(
            built("test:effect/glow.png"),
            Err("required render pipeline test:glow from mod  refused: its texture: NotASpriteKey: the id names a file, not a sprite key".into())
        );
    }
