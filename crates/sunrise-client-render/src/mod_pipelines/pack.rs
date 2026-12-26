//! Shader-pack surface of mod pipelines: the program requests, defines, runtime specs,
//! uniforms and blend mapping a pack's build asks a mod's pipelines for.

use super::*;

pub(super) fn shader_file(shader: &Identifier, ext: &str) -> String {
    format!(
        "assets/{}/shaders/{}.{ext}",
        shader.namespace(),
        shader.path()
    )
}

/// Include base folder for `mymod:core/beam/glow`: `mymod:shaders/core/beam/`.
pub(super) fn shader_dir(shader: &Identifier) -> String {
    let path = shader.path();
    let folder = path.rfind('/').map_or("", |i| &path[..=i]);
    format!("{}:shaders/{folder}", shader.namespace())
}

/// `texture` as a load finds it, or its named refusal.
pub(super) fn load_texture(
    texture: &PipelineTexture,
) -> Result<BuiltTexture, PipelineTextureError> {
    match texture {
        PipelineTexture::Sprite(id) => {
            // A file's path or name is not a sprite key.
            let path = id.path();
            if path.starts_with("textures/") || path.ends_with(".png") {
                return Err(PipelineTextureError::NotASpriteKey);
            }
            // Named as the 2D atlas names the blocks and items atlases' sprites.
            Ok(BuiltTexture::Sprite(match id.namespace() {
                "minecraft" => path.to_owned(),
                _ => id.to_string(),
            }))
        }
        // A texture kind a later API adds is one this game has no route for yet.
        _ => Err(PipelineTextureError::NoSuchTextureFile),
    }
}

/// The diagnostics line of a refused texture: its named cause, then what it means.
pub fn texture_refusal(cause: PipelineTextureError) -> String {
    format!("{cause:?}: {cause}")
}

/// Convert a mod-API [`PackUniformType`] to `sunrise-render-shaderpack`'s [`ModUniformType`].
pub fn mod_uniform_type(
    ty: PackUniformType,
) -> sunrise_render_shaderpack::pack_post::ModUniformType {
    use sunrise_render_shaderpack::pack_post::ModUniformType as M;
    match ty {
        PackUniformType::Float => M::Float,
        PackUniformType::Int => M::Int,
        PackUniformType::Vec2 => M::Vec2,
        PackUniformType::Vec3 => M::Vec3,
        PackUniformType::Vec4 => M::Vec4,
        PackUniformType::Mat3 => M::Mat3,
        PackUniformType::Mat4 => M::Mat4,
        _ => M::Float,
    }
}

/// Convert a mod-API [`PackUniformValue`] to `sunrise-render-shaderpack`'s [`ModUniformValue`].
pub fn mod_uniform_value(
    value: PackUniformValue,
) -> sunrise_render_shaderpack::pack_post::ModUniformValue {
    use sunrise_render_shaderpack::pack_post::ModUniformValue as M;
    match value {
        PackUniformValue::Float(v) => M::Float(v),
        PackUniformValue::Int(v) => M::Int(v),
        PackUniformValue::Vec2(v) => M::Vec2(v),
        PackUniformValue::Vec3(v) => M::Vec3(v),
        PackUniformValue::Vec4(v) => M::Vec4(v),
        PackUniformValue::Mat3(v) => M::Mat3(v),
        PackUniformValue::Mat4(v) => M::Mat4(v),
        _ => M::Float(0.0),
    }
}

fn mod_pass_slot(slot: PackPassSlot) -> sunrise_render_shaderpack::pack_post::ModPassSlot {
    use sunrise_render_shaderpack::pack_post::ModPassSlot as S;
    match slot {
        PackPassSlot::Shadow => S::Shadow,
        PackPassSlot::AfterSky => S::AfterSky,
        PackPassSlot::AfterOpaqueGbuffers => S::AfterOpaqueGbuffers,
        PackPassSlot::AfterTranslucentGbuffers => S::AfterTranslucentGbuffers,
        PackPassSlot::AfterWeather => S::AfterWeather,
        _ => S::AfterOpaqueGbuffers,
    }
}

fn shader_group_for_slot(slot: PackPassSlot) -> sunrise_shaders::Group {
    match slot {
        PackPassSlot::Shadow => sunrise_shaders::Group::Shadow,
        PackPassSlot::AfterSky | PackPassSlot::AfterOpaqueGbuffers => {
            sunrise_shaders::Group::Gbuffers
        }
        PackPassSlot::AfterTranslucentGbuffers | PackPassSlot::AfterWeather => {
            sunrise_shaders::Group::Translucent
        }
        _ => sunrise_shaders::Group::Gbuffers,
    }
}

/// A shader-pack blend factor, or `None` for a `Constant*` factor, which registration refuses
/// (`RenderPipeline::validate_state`, `PipelineModifier::validate`).
fn pack_blend_factor(factor: BlendFactor) -> Option<sunrise_shaders::Factor> {
    use sunrise_shaders::Factor;
    Some(match factor {
        BlendFactor::Zero => Factor::Zero,
        BlendFactor::One => Factor::One,
        BlendFactor::SrcColor => Factor::SrcColor,
        BlendFactor::OneMinusSrcColor => Factor::OneMinusSrcColor,
        BlendFactor::DstColor => Factor::DstColor,
        BlendFactor::OneMinusDstColor => Factor::OneMinusDstColor,
        BlendFactor::SrcAlpha => Factor::SrcAlpha,
        BlendFactor::OneMinusSrcAlpha => Factor::OneMinusSrcAlpha,
        BlendFactor::DstAlpha => Factor::DstAlpha,
        BlendFactor::OneMinusDstAlpha => Factor::OneMinusDstAlpha,
        BlendFactor::SrcAlphaSaturate => Factor::SrcAlphaSaturate,
        _ => return None,
    })
}

/// The shader-pack blend of a registered pipeline's blend mode; `None` draws without blending.
/// A custom blend whose factors the pack table cannot express has been refused at registration,
/// so it never reaches here.
fn pack_blend_for(blend: PipelineBlend) -> Option<sunrise_shaders::Blend> {
    let function = blend.to_blend_function()?;
    Some([
        pack_blend_factor(function.color.src)?,
        pack_blend_factor(function.color.dst)?,
        pack_blend_factor(function.alpha.src)?,
        pack_blend_factor(function.alpha.dst)?,
    ])
}

fn glsl_input_expr(input: &PackGlslInput) -> String {
    match (input.source.as_str(), input.ty) {
        ("position" | "pos", PackUniformType::Vec3) => "mod_position".to_owned(),
        ("position" | "pos", PackUniformType::Vec4) => "vec4(mod_position, 1.0)".to_owned(),
        ("uv" | "uv0", PackUniformType::Vec2) => "mod_uv".to_owned(),
        ("uv" | "uv0", PackUniformType::Vec4) => "vec4(mod_uv, 0.0, 1.0)".to_owned(),
        ("color", PackUniformType::Vec4) => "mod_color".to_owned(),
        ("color", PackUniformType::Vec3) => "mod_color.rgb".to_owned(),
        ("normal", PackUniformType::Vec3) => "vec3(0.0, 1.0, 0.0)".to_owned(),
        ("light" | "uv2", PackUniformType::Vec2) => "vec2(240.0, 240.0)".to_owned(),
        (_, PackUniformType::Float) => "0.0".to_owned(),
        (_, PackUniformType::Int) => "0".to_owned(),
        (_, PackUniformType::Vec2) => "vec2(0.0)".to_owned(),
        (_, PackUniformType::Vec3) => "vec3(0.0)".to_owned(),
        (_, PackUniformType::Vec4) => "vec4(0.0)".to_owned(),
        (_, PackUniformType::Mat3) => "mat3(1.0)".to_owned(),
        (_, PackUniformType::Mat4) => "mat4(1.0)".to_owned(),
        _ => "0.0".to_owned(),
    }
}

fn mod_pipeline_gbuffers_inputs(
    binding: Option<&mod_api::PackBinding>,
) -> sunrise_shaders::GbuffersInputs {
    let mut attributes = vec![
        ("vaPosition".to_owned(), "mod_position".to_owned()),
        ("vaColor".to_owned(), "mod_color".to_owned()),
        ("vaUV0".to_owned(), "mod_uv".to_owned()),
        ("vaUV2".to_owned(), "ivec2(240, 240)".to_owned()),
        ("vaNormal".to_owned(), "vec3(0.0, 1.0, 0.0)".to_owned()),
    ];
    if let Some(binding) = binding {
        for input in &binding.glsl_bindings {
            let expr = glsl_input_expr(input);
            if let Some(existing) = attributes.iter_mut().find(|(k, _)| k == &input.glsl_name) {
                existing.1 = expr;
            } else {
                attributes.push((input.glsl_name.clone(), expr));
            }
        }
    }
    sunrise_shaders::GbuffersInputs {
        declarations: "layout(location = 0) in vec3 mod_position;\n\
             layout(location = 1) in vec2 mod_uv;\n\
             layout(location = 2) in vec4 mod_color;\n"
            .to_owned(),
        body: "    hz_Vertex = vec4(mod_position, 1.0);\n\
             hz_Color = mod_color;\n\
             hz_MultiTexCoord0 = vec4(mod_uv, 0.0, 1.0);\n\
             hz_MultiTexCoord1 = vec4(240.0, 240.0, 0.0, 1.0);\n\
             hz_MultiTexCoord2 = hz_MultiTexCoord1;\n\
             hz_Normal = vec3(0.0, 1.0, 0.0);\n"
            .to_owned(),
        attributes,
        ..Default::default()
    }
}

/// Deduplicated shader-pack preprocessor defines across all registered pipelines.
pub fn pack_defines() -> Vec<(&'static str, &'static str)> {
    pack_defines_of(registered())
}

pub(crate) fn pack_defines_of(pipelines: &[RenderPipeline]) -> Vec<(&str, &str)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for pipeline in pipelines {
        let Some(binding) = &pipeline.pack_binding else {
            continue;
        };
        for (name, value) in &binding.defines {
            if seen.insert(name.as_str()) {
                out.push((name.as_str(), value.as_deref().unwrap_or("")));
            }
        }
    }
    out
}

/// Shader-pack program resolution requests for every registered pipeline with a pack slot
/// and candidate program chain.
pub fn pack_program_requests() -> Vec<sunrise_shaders::ModPackProgramRequest> {
    pack_program_requests_of(registered())
}

pub(crate) fn pack_program_requests_of(
    pipelines: &[RenderPipeline],
) -> Vec<sunrise_shaders::ModPackProgramRequest> {
    let mut out = Vec::new();
    for (slot, pipeline) in pipelines.iter().enumerate() {
        let Some(pass_slot) = pipeline.effective_pack_slot() else {
            continue;
        };
        let programs: Vec<String> = pipeline
            .effective_pack_programs()
            .into_iter()
            .map(str::to_owned)
            .collect();
        if programs.is_empty() {
            continue;
        }
        out.push(sunrise_shaders::ModPackProgramRequest {
            slot,
            programs,
            group: shader_group_for_slot(pass_slot),
            inputs: mod_pipeline_gbuffers_inputs(pipeline.pack_binding.as_ref()),
            default_blend: match pass_slot {
                PackPassSlot::AfterOpaqueGbuffers | PackPassSlot::Shadow => None,
                PackPassSlot::AfterSky
                | PackPassSlot::AfterTranslucentGbuffers
                | PackPassSlot::AfterWeather => pack_blend_for(pipeline.state.blend),
                _ => None,
            },
        });
    }
    out
}

pub(crate) fn wgpu_compare(compare: DepthCompare) -> wgpu::CompareFunction {
    match compare {
        DepthCompare::Always => wgpu::CompareFunction::Always,
        DepthCompare::Less => wgpu::CompareFunction::Less,
        DepthCompare::LessEqual => wgpu::CompareFunction::LessEqual,
        DepthCompare::Equal => wgpu::CompareFunction::Equal,
        DepthCompare::NotEqual => wgpu::CompareFunction::NotEqual,
        DepthCompare::GreaterEqual => wgpu::CompareFunction::GreaterEqual,
        DepthCompare::Greater => wgpu::CompareFunction::Greater,
        DepthCompare::Never => wgpu::CompareFunction::Never,
        _ => wgpu::CompareFunction::GreaterEqual,
    }
}

/// The raster depth bias `ds` declares. With `standard_z` (the pack's forward depth plane, where
/// nearer is smaller) the constant and the slope scale are negated, since mods declare the bias
/// for reversed-Z, where a positive bias moves toward the camera.
pub(crate) fn wgpu_depth_bias(ds: mod_api::DepthState, standard_z: bool) -> wgpu::DepthBiasState {
    let (constant, slope_scale) = if standard_z {
        (
            ds.depth_bias_constant.saturating_neg(),
            -ds.depth_bias_slope_scale,
        )
    } else {
        (ds.depth_bias_constant, ds.depth_bias_slope_scale)
    };
    wgpu::DepthBiasState {
        constant,
        slope_scale,
        clamp: 0.0,
    }
}

/// Owned runtime descriptors (`depth_targets`, `uniforms`, `pipelines`) for `PackPost`.
pub fn pack_runtime_specs() -> sunrise_render_shaderpack::pack_post::OwnedModPackRuntime {
    pack_runtime_specs_of(registered())
}

pub(crate) fn pack_runtime_specs_of(
    pipelines: &[RenderPipeline],
) -> sunrise_render_shaderpack::pack_post::OwnedModPackRuntime {
    use sunrise_render_shaderpack::pack_post::{
        ModDepthTargetDecl, ModPipelinePackSpec, ModProgramMode, ModUniformDecl,
        OwnedModPackRuntime,
    };
    let mut depth_targets = Vec::new();
    let mut depth_target_ids: Vec<Identifier> = Vec::new();
    let mut uniforms = Vec::new();
    let mut seen_uniforms = HashSet::new();
    let mut specs = Vec::new();

    for (slot, pipeline) in pipelines.iter().enumerate() {
        if let Some(binding) = &pipeline.pack_binding {
            for uniform in &binding.frame_uniforms {
                if seen_uniforms.insert(uniform.name.as_str()) {
                    uniforms.push(ModUniformDecl {
                        name: uniform.name.clone(),
                        ty: mod_uniform_type(uniform.ty),
                        previous_name: uniform.previous_name.clone(),
                    });
                }
            }
        }
        let Some(pass_slot) = pipeline.effective_pack_slot() else {
            continue;
        };
        if pipeline.effective_pack_programs().is_empty() {
            continue;
        }
        let depth_target = pipeline
            .pack_binding
            .as_ref()
            .and_then(|b| b.depth_target.as_ref())
            .and_then(|target| match target {
                mod_api::PackDepthTarget::Aux {
                    id,
                    depth_samplers,
                    opaque_depth_samplers,
                    ..
                } => Some(
                    if let Some(idx) = depth_target_ids.iter().position(|seen| seen == id) {
                        idx
                    } else {
                        let idx = depth_targets.len();
                        depth_target_ids.push(id.clone());
                        depth_targets.push(ModDepthTargetDecl {
                            label: id.to_string(),
                            depth_samplers: depth_samplers.clone(),
                            opaque_depth_samplers: opaque_depth_samplers.clone(),
                        });
                        idx
                    },
                ),
                // The pack's main depth: no auxiliary plane.
                _ => None,
            });
        let depth_state = pipeline.state.depth_stencil;
        let depth_compare = depth_state.map_or(wgpu::CompareFunction::Always, |ds| {
            wgpu_compare(ds.compare.flip_for_standard_z())
        });
        let names_main_depth = matches!(
            pipeline
                .pack_binding
                .as_ref()
                .and_then(|b| b.depth_target.as_ref()),
            Some(mod_api::PackDepthTarget::Main)
        );
        let depth_write = depth_state.is_some_and(|ds| ds.write)
            && (depth_target.is_some()
                || names_main_depth
                || matches!(
                    pass_slot,
                    PackPassSlot::AfterOpaqueGbuffers | PackPassSlot::Shadow
                ));
        specs.push(ModPipelinePackSpec {
            slot,
            pass_slot: mod_pass_slot(pass_slot),
            depth_target,
            depth_compare,
            // Judged on the declared values: negating a zero slope gives -0.0, which wgpu's
            // bias comparison does not equal to the default.
            depth_bias: depth_state
                .filter(|ds| ds.depth_bias_constant != 0 || ds.depth_bias_slope_scale != 0.0)
                .map(|ds| wgpu_depth_bias(ds, true)),
            depth_write,
            cull: pipeline.state.cull,
            program_mode: pipeline
                .pack_binding
                .as_ref()
                .map_or(ModProgramMode::default(), |b| {
                    mod_program_mode(b.program_mode)
                }),
        });
    }

    OwnedModPackRuntime {
        depth_targets,
        uniforms,
        pipelines: specs,
    }
}

fn mod_program_mode(
    mode: mod_api::PackProgramMode,
) -> sunrise_render_shaderpack::pack_post::ModProgramMode {
    use sunrise_render_shaderpack::pack_post::ModProgramMode as M;
    match mode {
        mod_api::PackProgramMode::ModVertexPackFragment => M::ModVertexPackFragment,
        _ => M::PackVertexAndFragment,
    }
}

fn pack_uniform_map(pipelines: &[RenderPipeline]) -> HashMap<&str, PackUniformType> {
    let mut map = HashMap::new();
    for pipeline in pipelines {
        let Some(binding) = &pipeline.pack_binding else {
            continue;
        };
        for uniform in &binding.frame_uniforms {
            map.entry(uniform.name.as_str()).or_insert(uniform.ty);
        }
    }
    map
}

/// Look up the registered `'static` name and [`PackUniformType`] of a pack frame uniform in O(1)
/// without per-frame allocation.
pub fn lookup_pack_uniform(name: &str) -> Option<(&'static str, PackUniformType)> {
    let pipelines = REGISTERED.get()?;
    let table = PACK_UNIFORMS.get_or_init(|| pack_uniform_map(pipelines));
    table.get_key_value(name).map(|(&k, &ty)| (k, ty))
}

/// Look up the declared [`PackUniformType`] of a registered pack frame uniform by name.
pub fn lookup_pack_uniform_type(name: &str) -> Option<PackUniformType> {
    lookup_pack_uniform(name).map(|(_, ty)| ty)
}

#[cfg(test)]
pub(crate) fn lookup_pack_uniform_type_in(
    pipelines: &[RenderPipeline],
    name: &str,
) -> Option<PackUniformType> {
    pack_uniform_map(pipelines).get(name).copied()
}
