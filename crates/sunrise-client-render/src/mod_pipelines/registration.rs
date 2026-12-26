//! Registration of mod render pipelines, render types and modifiers: validation, the reserved
//! pack identifiers, and the registry the rest of the crate reads.

use super::*;

#[cfg(any(test, feature = "test-support"))]
pub fn has_registered() -> bool {
    REGISTERED.get().is_some_and(|v| !v.is_empty())
}

/// The built-in tables exported by `RenderPipelines.requiredPipelines` and `optionalPipelines`.
#[derive(serde::Deserialize)]
pub(super) struct VanillaPipelines {
    pub(super) required: HashSet<String>,
    pub(super) optional: HashSet<String>,
}

#[derive(Debug)]
pub enum RegistrationError {
    Read {
        path: std::path::PathBuf,
        error: std::io::Error,
    },
    Parse {
        path: std::path::PathBuf,
        error: serde_json::Error,
    },
    InvalidIdTable(std::path::PathBuf),
    VanillaCollision {
        owner: String,
        id: Identifier,
        optional: bool,
    },
    DuplicateModId {
        earlier: String,
        owner: String,
        id: Identifier,
    },
    InvalidPackBinding(String),
    InvalidShaderDefine(String),
    InvalidPipelineState(String),
    InvalidVertexFormat(String),
    InvalidBindGroupLayout(String),
    BuiltinRenderTypeCollision {
        owner: String,
        id: Identifier,
    },
    DuplicateRenderTypeId {
        earlier: String,
        owner: String,
        id: Identifier,
    },
    InvalidRenderSetup(String),
    UnknownRenderTypePipeline {
        owner: String,
        id: Identifier,
        pipeline: Identifier,
    },
    InvalidComputePipeline(String),
    AlreadyPublished,
}

impl std::fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("register_render_pipelines: ")?;
        match self {
            Self::Read { path, error } => write!(
                f,
                "could not read {}: {error}; prepare the client resources again",
                path.display()
            ),
            Self::Parse { path, error } => write!(
                f,
                "invalid {}: {error}; prepare the client resources again",
                path.display()
            ),
            Self::InvalidIdTable(path) => write!(
                f,
                "invalid pipeline ID table in {}; prepare the client resources again",
                path.display()
            ),
            Self::VanillaCollision {
                owner,
                id,
                optional,
            } => {
                let kind = if *optional { "optional" } else { "required" };
                write!(
                    f,
                    "mod {owner}: {kind} pipeline {id} collides with vanilla {kind} pipeline"
                )
            }
            Self::DuplicateModId { earlier, owner, id } => write!(
                f,
                "mod {owner}: pipeline {id} collides with earlier registration from mod {earlier}"
            ),
            Self::InvalidPackBinding(reason) => f.write_str(reason),
            Self::InvalidShaderDefine(reason) => f.write_str(reason),
            Self::InvalidPipelineState(reason) => f.write_str(reason),
            Self::InvalidVertexFormat(reason) => f.write_str(reason),
            Self::InvalidBindGroupLayout(reason) => f.write_str(reason),
            Self::BuiltinRenderTypeCollision { owner, id } => write!(
                f,
                "mod {owner}: render type {id} collides with built-in render type"
            ),
            Self::DuplicateRenderTypeId { earlier, owner, id } => write!(
                f,
                "mod {owner}: render type {id} collides with earlier registration from mod {earlier}"
            ),
            Self::InvalidRenderSetup(reason) => f.write_str(reason),
            Self::UnknownRenderTypePipeline {
                owner,
                id,
                pipeline,
            } => write!(
                f,
                "mod {owner}: render type {id} references unknown pipeline {pipeline}"
            ),
            Self::InvalidComputePipeline(reason) => f.write_str(reason),
            Self::AlreadyPublished => f.write_str("pipeline registrations were already published"),
        }
    }
}

impl std::error::Error for RegistrationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { error, .. } => Some(error),
            Self::Parse { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Validate and publish the mods' registrations once at startup, as `register_render_pipelines`
/// left them: each ID at most once and never colliding with vanilla's same-kind table.
/// A pipeline's place in the list is its slot.
pub fn register(
    pipelines: Vec<RenderPipeline>,
    vanilla_root: &Path,
) -> Result<(), RegistrationError> {
    if pipelines.is_empty() {
        return Ok(());
    }
    let path = vanilla_root.join("render-pipelines.json");
    let bytes = std::fs::read(&path).map_err(|error| RegistrationError::Read {
        path: path.clone(),
        error,
    })?;
    let vanilla: VanillaPipelines =
        serde_json::from_slice(&bytes).map_err(|error| RegistrationError::Parse {
            path: path.clone(),
            error,
        })?;
    if [&vanilla.required, &vanilla.optional]
        .into_iter()
        .any(|ids| {
            ids.is_empty()
                || ids
                    .iter()
                    .any(|id| Identifier::parse_namespaced(id).is_none())
        })
    {
        return Err(RegistrationError::InvalidIdTable(path));
    }
    let mut seen = BTreeMap::new();
    for pipeline in &pipelines {
        let table = if pipeline.optional {
            &vanilla.optional
        } else {
            &vanilla.required
        };
        if table.contains(&pipeline.id.to_string()) {
            return Err(RegistrationError::VanillaCollision {
                owner: pipeline.owner().to_owned(),
                id: pipeline.id.clone(),
                optional: pipeline.optional,
            });
        }
        if let Some(earlier) = seen.insert(&pipeline.id, pipeline.owner()) {
            return Err(RegistrationError::DuplicateModId {
                earlier: earlier.to_owned(),
                owner: pipeline.owner().to_owned(),
                id: pipeline.id.clone(),
            });
        }
        if let Err(reason) = pipeline.validate_defines() {
            return Err(RegistrationError::InvalidShaderDefine(format!(
                "mod {}: pipeline {}: {reason}",
                pipeline.owner(),
                pipeline.id
            )));
        }
        if let Err(reason) = pipeline.validate_state() {
            return Err(RegistrationError::InvalidPipelineState(format!(
                "mod {}: pipeline {}: {reason}",
                pipeline.owner(),
                pipeline.id
            )));
        }
        if let Err(reason) = pipeline.validate_vertex_bindings() {
            return Err(RegistrationError::InvalidVertexFormat(format!(
                "mod {}: pipeline {}: {reason}",
                pipeline.owner(),
                pipeline.id
            )));
        }
        if let Err(reason) = pipeline.validate_bind_group_layout() {
            return Err(RegistrationError::InvalidBindGroupLayout(format!(
                "mod {}: pipeline {}: {reason}",
                pipeline.owner(),
                pipeline.id
            )));
        }
    }
    validate_pack_bindings(&pipelines).map_err(RegistrationError::InvalidPackBinding)?;
    REGISTERED
        .set(pipelines)
        .map_err(|_| RegistrationError::AlreadyPublished)
}

/// Built-in Iris/OptiFine pack GLSL sampler, image, and uniform names that mod `PackBinding`
/// declarations may not claim. Samplers, images, and value uniforms share GLSL's `uniform`
/// identifier namespace, so both `PackDepthTarget` samplers and `PackUniformDecl` names are
/// checked against this full table.
pub(super) fn reserved_pack_identifier(name: &str) -> Option<&'static str> {
    let is_color_img = name
        .strip_prefix("colorimg")
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|n| n < sunrise_shaders::BUFFERS);
    let is_shadow_img = name
        .strip_prefix("shadowcolorimg")
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|n| n < 8);
    if sunrise_shaders::buffer_index(name).is_some()
        || sunrise_shaders::shadow_color(name).is_some()
        || is_color_img
        || is_shadow_img
        || matches!(
            name,
            "depthtex0"
                | "depthtex1"
                | "depthtex2"
                | "gdepthtex"
                | "shadowtex0"
                | "shadowtex1"
                | "shadowtex0HW"
                | "shadowtex1HW"
                | "watershadow"
                | "shadow"
                | "noisetex"
                | "texture"
                | "gtexture"
                | "tex"
                | "lightmap"
                | "normals"
                | "specular"
                | sunrise_shaders::WATER_MASK
        )
    {
        return Some("built-in shader-pack sampler or image");
    }
    // The display uniforms bind only in a pack served Sunrise's HDR extension, after a mod's
    // registration: a mod keeps the names it could use before them.
    use sunrise_render_shaderpack::pack_uniforms::{DISPLAY, NAMES};
    if NAMES.contains(&name) && !DISPLAY.contains(&name) {
        return Some("built-in shader-pack uniform");
    }
    None
}

/// Validate GLSL syntax, reserved Iris/OptiFine names, and cross-mod uniqueness across every
/// registered `RenderPipeline::pack_binding`. Multiple pipelines owned by the same mod may
/// share one `PackDepthTarget.id` (with identical samplers), compatible defines, and typed
/// uniforms; cross-mod collisions and GLSL uniform/sampler namespace collisions fail startup
/// naming the offending mod(s) and identifier.
pub(super) fn validate_pack_bindings(pipelines: &[RenderPipeline]) -> Result<(), String> {
    let mut depth_targets: BTreeMap<&Identifier, (&str, &mod_api::PackDepthTarget)> =
        BTreeMap::new();
    let mut samplers: BTreeMap<&str, (&str, &Identifier)> = BTreeMap::new();
    // Value uniforms keyed by GLSL name: `(owner, ty, is_previous)`.
    let mut uniforms: BTreeMap<&str, (&str, mod_api::PackUniformType, bool)> = BTreeMap::new();
    let mut defines: BTreeMap<&str, (&str, Option<&str>)> = BTreeMap::new();

    for pipeline in pipelines {
        let Some(binding) = &pipeline.pack_binding else {
            continue;
        };
        let owner = pipeline.owner();
        binding.validate_syntax().map_err(|reason| {
            format!(
                "Invalid pack binding on render pipeline {} (registered by {}): {reason}",
                pipeline.id, owner
            )
        })?;

        if let Some(target) = &binding.depth_target
            && let mod_api::PackDepthTarget::Aux {
                id,
                depth_samplers,
                opaque_depth_samplers,
                ..
            } = target
        {
            if let Some(&(first_owner, first_target)) = depth_targets.get(id) {
                if first_owner != owner {
                    return Err(format!(
                        "Duplicate pack depth target registration: {} (registered by {} and {})",
                        id, first_owner, owner
                    ));
                }
                if first_target != target {
                    return Err(format!(
                        "Conflicting pack depth target declaration for {} in mod {}: shared targets must declare identical samplers",
                        id, owner
                    ));
                }
            } else {
                depth_targets.insert(id, (owner, target));
            }
            for sampler in depth_samplers.iter().chain(opaque_depth_samplers.iter()) {
                if let Some(kind) = reserved_pack_identifier(sampler) {
                    return Err(format!(
                        "Reserved pack sampler name {:?} on render pipeline {} (registered by {}) collides with a {kind}",
                        sampler, pipeline.id, owner
                    ));
                }
                if let Some(&(u_owner, _, _)) = uniforms.get(sampler.as_str()) {
                    if u_owner != owner {
                        return Err(format!(
                            "Pack GLSL identifier collision on {:?}: registered as a uniform by {} and as a sampler by {}",
                            sampler, u_owner, owner
                        ));
                    }
                    return Err(format!(
                        "Conflicting pack GLSL identifier {:?} in mod {}: declared as both a uniform and a sampler",
                        sampler, owner
                    ));
                }
                if let Some(&(first_owner, first_target_id)) = samplers.get(sampler.as_str()) {
                    if first_owner != owner {
                        return Err(format!(
                            "Duplicate pack sampler registration: {:?} (registered by {} and {})",
                            sampler, first_owner, owner
                        ));
                    }
                    if first_target_id != id {
                        return Err(format!(
                            "Conflicting pack sampler registration {:?} in mod {}: bound to both {} and {}",
                            sampler, owner, first_target_id, id
                        ));
                    }
                } else {
                    samplers.insert(sampler.as_str(), (owner, id));
                }
            }
        }

        for uniform in &binding.frame_uniforms {
            let names = std::iter::once((uniform.name.as_str(), false))
                .chain(uniform.previous_name.as_deref().map(|n| (n, true)));
            for (name, is_previous) in names {
                if let Some(kind) = reserved_pack_identifier(name) {
                    return Err(format!(
                        "Reserved pack uniform name {:?} on render pipeline {} (registered by {}) collides with a {kind}",
                        name, pipeline.id, owner
                    ));
                }
                if let Some(&(s_owner, _)) = samplers.get(name) {
                    if s_owner != owner {
                        return Err(format!(
                            "Pack GLSL identifier collision on {:?}: registered as a sampler by {} and as a uniform by {}",
                            name, s_owner, owner
                        ));
                    }
                    return Err(format!(
                        "Conflicting pack GLSL identifier {:?} in mod {}: declared as both a sampler and a uniform",
                        name, owner
                    ));
                }
                if let Some(&(first_owner, first_ty, first_is_previous)) = uniforms.get(name) {
                    if first_owner != owner {
                        return Err(format!(
                            "Duplicate pack uniform registration: {:?} (registered by {} and {})",
                            name, first_owner, owner
                        ));
                    }
                    if first_ty != uniform.ty {
                        return Err(format!(
                            "Conflicting pack uniform type for {:?} in mod {}: declared as {:?} and {:?}",
                            name, owner, first_ty, uniform.ty
                        ));
                    }
                    if first_is_previous != is_previous {
                        return Err(format!(
                            "Conflicting pack uniform role for {:?} in mod {}: declared as both current and previous_name",
                            name, owner
                        ));
                    }
                } else {
                    uniforms.insert(name, (owner, uniform.ty, is_previous));
                }
            }
        }

        for (name, value) in &binding.defines {
            let val = value.as_deref();
            if let Some(&(first_owner, first_val)) = defines.get(name.as_str()) {
                if first_owner != owner {
                    return Err(format!(
                        "Duplicate pack define registration: {:?} (registered by {} and {})",
                        name, first_owner, owner
                    ));
                }
                if first_val != val {
                    return Err(format!(
                        "Conflicting pack define value for {:?} in mod {}: {:?} vs {:?}",
                        name, owner, first_val, val
                    ));
                }
            } else {
                defines.insert(name.as_str(), (owner, val));
            }
        }
    }
    Ok(())
}

/// The registered pipelines; none until registration publishes them.
pub fn registered() -> &'static [RenderPipeline] {
    REGISTERED.get().map_or(&[], Vec::as_slice)
}

#[derive(Debug)]
pub enum ModifierRegistrationError {
    DuplicateModId {
        earlier: String,
        owner: String,
        id: Identifier,
    },
    InvalidState {
        owner: String,
        id: Identifier,
        reason: String,
    },
    AlreadyPublished,
}

impl std::fmt::Display for ModifierRegistrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("register_pipeline_modifiers: ")?;
        match self {
            Self::DuplicateModId { earlier, owner, id } => write!(
                f,
                "mod {owner}: pipeline modifier {id} collides with earlier registration from mod {earlier}"
            ),
            Self::InvalidState { owner, id, reason } => {
                write!(f, "mod {owner}: pipeline modifier {id}: {reason}")
            }
            Self::AlreadyPublished => {
                f.write_str("pipeline modifier registrations were already published")
            }
        }
    }
}

impl std::error::Error for ModifierRegistrationError {}

/// Validate a modifier registration list without touching process-global state.
pub fn validate_modifiers(modifiers: &[PipelineModifier]) -> Result<(), ModifierRegistrationError> {
    let mut seen = BTreeMap::new();
    for modifier in modifiers {
        if let Some(earlier) = seen.insert(&modifier.id, modifier.owner()) {
            return Err(ModifierRegistrationError::DuplicateModId {
                earlier: earlier.to_owned(),
                owner: modifier.owner().to_owned(),
                id: modifier.id.clone(),
            });
        }
        if let Err(reason) = modifier.validate() {
            return Err(ModifierRegistrationError::InvalidState {
                owner: modifier.owner().to_owned(),
                id: modifier.id.clone(),
                reason,
            });
        }
    }
    Ok(())
}

/// Validate and publish the mods' pipeline modifier registrations once at startup.
pub fn register_modifiers(
    modifiers: Vec<PipelineModifier>,
) -> Result<(), ModifierRegistrationError> {
    if modifiers.is_empty() {
        return Ok(());
    }
    validate_modifiers(&modifiers)?;
    REGISTERED_MODIFIERS
        .set(modifiers)
        .map_err(|_| ModifierRegistrationError::AlreadyPublished)
}

/// The registered pipeline modifiers; none until registration publishes them.
pub fn registered_modifiers() -> &'static [PipelineModifier] {
    REGISTERED_MODIFIERS.get().map_or(&[], Vec::as_slice)
}

/// Well-known built-in render types matching [`BUILTIN_RENDER_TYPE_IDS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinRenderType {
    Solid,
    Cutout,
    Translucent,
    EntitySolid,
    EntityCutout,
    EntityTranslucent,
    Eyes,
    EnergySwirl,
    Lightning,
    ItemCutout,
    ItemTranslucent,
}

impl BuiltinRenderType {
    /// Resolve a built-in render type from its slot index in [`BUILTIN_RENDER_TYPE_IDS`].
    pub fn from_slot(slot: u32) -> Option<Self> {
        match slot {
            0 => Some(Self::Solid),
            1 => Some(Self::Cutout),
            2 => Some(Self::Translucent),
            3 => Some(Self::EntitySolid),
            4 => Some(Self::EntityCutout),
            5 => Some(Self::EntityTranslucent),
            6 => Some(Self::Eyes),
            7 => Some(Self::EnergySwirl),
            8 => Some(Self::Lightning),
            9 => Some(Self::ItemCutout),
            10 => Some(Self::ItemTranslucent),
            _ => None,
        }
    }

    /// Whether this built-in render type routes through the translucent sorted/OIT pass.
    pub fn is_translucent(self) -> bool {
        matches!(
            self,
            Self::Translucent
                | Self::EntityTranslucent
                | Self::Eyes
                | Self::EnergySwirl
                | Self::Lightning
                | Self::ItemTranslucent
        )
    }
}

/// Slot index of `id` in [`BUILTIN_RENDER_TYPE_IDS`], if it names a built-in render type.
pub fn builtin_render_type_slot(id: &Identifier) -> Option<u32> {
    let text = id.to_string();
    BUILTIN_RENDER_TYPE_IDS
        .iter()
        .position(|&builtin| builtin == text)
        .map(|index| index as u32)
}

pub(super) fn validate_render_types(
    render_types: &[RenderSetup],
    mod_pipelines: &[RenderPipeline],
    vanilla: &VanillaPipelines,
) -> Result<(), RegistrationError> {
    let mod_ids: BTreeSet<&Identifier> = mod_pipelines.iter().map(|p| &p.id).collect();
    let mut seen = BTreeMap::new();
    for setup in render_types {
        if builtin_render_type_slot(&setup.id).is_some() {
            return Err(RegistrationError::BuiltinRenderTypeCollision {
                owner: setup.owner().to_owned(),
                id: setup.id.clone(),
            });
        }
        if let Some(earlier) = seen.insert(&setup.id, setup.owner()) {
            return Err(RegistrationError::DuplicateRenderTypeId {
                earlier: earlier.to_owned(),
                owner: setup.owner().to_owned(),
                id: setup.id.clone(),
            });
        }
        if let Err(reason) = setup.validate() {
            return Err(RegistrationError::InvalidRenderSetup(format!(
                "mod {}: render type {}: {reason}",
                setup.owner(),
                setup.id
            )));
        }
        let pipeline_str = setup.pipeline.to_string();
        let known_pipeline = mod_ids.contains(&setup.pipeline)
            || vanilla.required.contains(&pipeline_str)
            || vanilla.optional.contains(&pipeline_str);
        if !known_pipeline {
            return Err(RegistrationError::UnknownRenderTypePipeline {
                owner: setup.owner().to_owned(),
                id: setup.id.clone(),
                pipeline: setup.pipeline.clone(),
            });
        }
    }
    Ok(())
}

/// Validate and publish the mods' custom render type registrations once at startup, after
/// [`register`] has published the mod pipelines.
pub fn register_render_types(
    render_types: Vec<RenderSetup>,
    vanilla_root: &Path,
) -> Result<(), RegistrationError> {
    if render_types.is_empty() {
        return Ok(());
    }
    let path = vanilla_root.join("render-pipelines.json");
    let bytes = std::fs::read(&path).map_err(|error| RegistrationError::Read {
        path: path.clone(),
        error,
    })?;
    let vanilla: VanillaPipelines =
        serde_json::from_slice(&bytes).map_err(|error| RegistrationError::Parse {
            path: path.clone(),
            error,
        })?;
    if [&vanilla.required, &vanilla.optional]
        .into_iter()
        .any(|ids| {
            ids.is_empty()
                || ids
                    .iter()
                    .any(|id| Identifier::parse_namespaced(id).is_none())
        })
    {
        return Err(RegistrationError::InvalidIdTable(path));
    }
    validate_render_types(&render_types, registered(), &vanilla)?;
    REGISTERED_RENDER_TYPES
        .set(render_types)
        .map_err(|_| RegistrationError::AlreadyPublished)
}

/// The registered custom render types; none until startup registration publishes them.
pub fn registered_render_types() -> &'static [RenderSetup] {
    REGISTERED_RENDER_TYPES.get().map_or(&[], Vec::as_slice)
}

/// Resolved target of a live [`RenderTypeRef`] handle.
#[derive(Clone, Copy, Debug)]
pub enum ResolvedRenderType<'a> {
    Builtin(BuiltinRenderType),
    Custom {
        slot: u32,
        setup: &'a RenderSetup,
        mod_pipeline_slot: Option<u32>,
    },
}

impl ResolvedRenderType<'_> {
    /// Whether geometry drawn with this render type is translucent: a translucent built-in, or
    /// a custom [`RenderSetup`] with `sort_on_upload` that does not force the solid model phase.
    pub fn is_translucent(&self) -> bool {
        match self {
            Self::Builtin(builtin) => builtin.is_translucent(),
            Self::Custom { setup, .. } => setup.sort_on_upload && !setup.force_solid_model_phase,
        }
    }

    /// The model-view layering this render type applies (`LayeringTransform::None` for built-ins).
    pub fn layering(&self) -> LayeringTransform {
        match self {
            Self::Builtin(_) => LayeringTransform::None,
            Self::Custom { setup, .. } => setup.layering,
        }
    }

    /// The texture-coordinate transform this render type applies (`Default` for built-ins).
    pub fn texture_transform(&self) -> TextureTransform {
        match self {
            Self::Builtin(_) => TextureTransform::Default,
            Self::Custom { setup, .. } => setup.texture_transform,
        }
    }

    /// Whether this render type lights its geometry by the lightmap (`RenderSetup.useLightmap`,
    /// which `RenderType.draw` binds to `Sampler2`). Of the built-ins, `RenderTypes.eyes` and
    /// `lightning` have none.
    pub fn uses_lightmap(&self) -> bool {
        match self {
            Self::Builtin(builtin) => !matches!(
                builtin,
                BuiltinRenderType::Eyes | BuiltinRenderType::Lightning
            ),
            Self::Custom { setup, .. } => setup.use_lightmap,
        }
    }
}

/// What a render type's geometry adds to a glowing entity's outline (vanilla 26.3
/// `OutlineBufferSource.getBuffer`, which asks `RenderType.isOutline` and then
/// `RenderType.outline()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderTypeOutline<'a> {
    /// Nothing: `OutlineProperty.NONE`, or `AFFECTS_OUTLINE` with no texture binding of its
    /// outline texture name (`RenderType.outline()` is empty).
    None,
    /// `IS_OUTLINE`: the render type is itself an outline pass (`RenderType.isOutline`), drawn
    /// into the outline and not as colour.
    Itself,
    /// `AFFECTS_OUTLINE`: `RenderTypes.outline` of the named texture binding, which masks the
    /// silhouette by its alpha. `None` for a built-in with an outline, whose mask is its own
    /// `Sampler0`, the atlas its geometry samples.
    Masked(Option<&'a RenderTypeTextureSource>),
}

impl<'a> ResolvedRenderType<'a> {
    /// What this render type's geometry adds to a glowing entity's outline. Of the built-ins,
    /// `eyes`, `energySwirl` and `lightning` are `OutlineProperty.NONE`; the rest are masked by
    /// their own texture.
    pub fn outline(&self) -> RenderTypeOutline<'a> {
        match *self {
            Self::Builtin(
                BuiltinRenderType::Eyes
                | BuiltinRenderType::EnergySwirl
                | BuiltinRenderType::Lightning,
            ) => RenderTypeOutline::None,
            Self::Builtin(_) => RenderTypeOutline::Masked(None),
            Self::Custom { setup, .. } => match &setup.outline {
                OutlineProperty::None => RenderTypeOutline::None,
                OutlineProperty::IsOutline => RenderTypeOutline::Itself,
                OutlineProperty::AffectsOutline { texture } => {
                    // `RenderSetup.outlineTextureName`, `"Sampler0"` unless named.
                    let name = texture.as_deref().unwrap_or("Sampler0");
                    setup
                        .textures
                        .iter()
                        .find(|binding| binding.name == name)
                        .map_or(RenderTypeOutline::None, |binding| {
                            RenderTypeOutline::Masked(Some(&binding.source))
                        })
                }
                _ => RenderTypeOutline::None,
            },
        }
    }
}

/// Apply vanilla 26.3's `LayeringTransform` (`LayeringTransform.java` + `ProjectionType.java`)
/// to `model_view`.
///
/// Perspective scales by `1.0 - bias / 4096.0`; orthographic translates Z by `bias / 512.0`,
/// where `bias = +1.0` for `ViewOffsetZ` and `-1.0` for `ViewOffsetZForward`.
pub fn layering_transform_matrix(
    transform: LayeringTransform,
    model_view: glam::Mat4,
    orthographic: bool,
) -> glam::Mat4 {
    let bias = match transform {
        LayeringTransform::None => return model_view,
        LayeringTransform::ViewOffsetZ => 1.0f32,
        LayeringTransform::ViewOffsetZForward => -1.0f32,
        _ => return model_view,
    };
    if orthographic {
        model_view * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.0, bias / 512.0))
    } else {
        // JOML `Matrix4f.scale(s)`: the first three columns are multiplied by `s`.
        let s = 1.0 - bias / 4096.0;
        let mut scaled = model_view;
        scaled.x_axis *= s;
        scaled.y_axis *= s;
        scaled.z_axis *= s;
        scaled
    }
}

/// Build vanilla 26.3's `TextureTransform.createMatrix()` (`TextureTransform.java`).
pub fn texture_transform_matrix(
    transform: TextureTransform,
    millis: i64,
    glint_speed: f64,
) -> glam::Mat4 {
    let glint = |scale: f32| {
        let ticks = (millis as f64 * glint_speed * 8.0) as i64;
        let u = (ticks.rem_euclid(110_000) as f32) / 110_000.0;
        let v = (ticks.rem_euclid(30_000) as f32) / 30_000.0;
        // `translation(-u, v, 0).rotateZ(PI / 18).scale(scale)`, with JOML's `rotateZ` trig
        // (`Math.sin`, then `cosFromSin`) and its per-element products.
        const ANGLE: f32 = f32::from_bits(0x3e32_b8c2);
        let sin = crate::camera::joml::sin(ANGLE);
        let cos = crate::camera::joml::cos_from_sin(sin, ANGLE);
        glam::Mat4::from_cols(
            glam::Vec4::new(cos * scale, sin * scale, 0.0, 0.0),
            glam::Vec4::new(-sin * scale, cos * scale, 0.0, 0.0),
            glam::Vec4::new(0.0, 0.0, scale, 0.0),
            glam::Vec4::new(-u, v, 0.0, 1.0),
        )
    };
    match transform {
        TextureTransform::Default => glam::Mat4::IDENTITY,
        TextureTransform::Glint => glint(8.0),
        TextureTransform::EntityGlint => glint(0.5),
        TextureTransform::ArmorEntityGlint => glint(0.16),
        TextureTransform::Offset([u, v]) => {
            glam::Mat4::from_translation(glam::Vec3::new(u, v, 0.0))
        }
        _ => glam::Mat4::IDENTITY,
    }
}

/// Resolve a registered pipeline modifier by id (static across resource reloads).
pub fn resolve_modifier(id: &Identifier) -> Result<PipelineModifierRef, RenderPipelineError> {
    resolve_modifier_in(registered_modifiers(), id)
}

pub(crate) fn resolve_modifier_in(
    modifiers: &[PipelineModifier],
    id: &Identifier,
) -> Result<PipelineModifierRef, RenderPipelineError> {
    let slot = modifiers
        .iter()
        .position(|m| &m.id == id)
        .ok_or(RenderPipelineError::Unknown)?;
    Ok(mod_api::__private::built::pipeline_modifier_ref(
        slot as u32,
    ))
}
