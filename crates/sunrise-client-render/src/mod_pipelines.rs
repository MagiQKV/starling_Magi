//! Render pipelines mods register (`Hooks::register_render_pipelines`, NeoForge's
//! `RegisterRenderPipelinesEvent`): the registrations, kept once at start, and what each
//! resource load makes of them. A load reads every registered pipeline's GLSL core shader
//! program (`assets/<namespace>/shaders/<path>.vsh` and `.fsh`, resolving `#include <ns:path>`,
//! `#include "relative"` and `#moj_import` through the active resource stack), translates it
//! through [`sunrise_mod_pipeline`] on top of [`sunrise_glsl`], and hands validated naga modules
//! to the renderer (`gfx::mod_pipelines`). A required pipeline the load cannot build fails the
//! load; an optional one is logged and left out. A frame reads none of this by name.
use mod_api::{
    BUILTIN_RENDER_TYPE_IDS, BlendFactor, ColorTargetState, DepthCompare, Identifier,
    LayeringTransform, OutlineProperty, PackGlslInput, PackPassSlot, PackUniformType,
    PackUniformValue, PipelineBlend, PipelineModifier, PipelineModifierRef, PipelineState,
    PipelineTexture, PipelineTextureError, PrimitiveTopology, RenderPipeline, RenderPipelineError,
    RenderPipelineRef, RenderSetup, RenderTypeError, RenderTypeRef, RenderTypeTextureSource,
    TextureTransform,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use sunrise_mod_pipeline::{Options as PipelineOptions, ProgramSources};

static REGISTERED: OnceLock<Vec<RenderPipeline>> = OnceLock::new();
static REGISTERED_RENDER_TYPES: OnceLock<Vec<RenderSetup>> = OnceLock::new();
static REGISTERED_MODIFIERS: OnceLock<Vec<PipelineModifier>> = OnceLock::new();
static PACK_UNIFORMS: OnceLock<HashMap<&'static str, PackUniformType>> = OnceLock::new();

mod registration;

pub use registration::*;
#[cfg(test)]
use registration::{
    VanillaPipelines, reserved_pack_identifier, validate_pack_bindings, validate_render_types,
};

/// Interned pipeline modifier stacks: stack id `0` is always the empty stack (no modifiers).
/// Each non-zero stack id names a distinct sequence of registered modifier slots in push order
/// (outermost first, innermost last). Applying a stack runs innermost first so the outermost
/// modifier wins on any field both set, matching NeoForge's `PipelineModifierStack.apply`.
#[derive(Clone, Debug)]
pub struct ModifierStacks {
    stacks: Vec<Vec<u32>>,
    index: HashMap<Vec<u32>, u32>,
}

impl Default for ModifierStacks {
    fn default() -> Self {
        Self::new()
    }
}

impl ModifierStacks {
    /// The empty stack id (no active modifiers).
    pub const EMPTY: u32 = 0;

    pub fn new() -> Self {
        Self {
            stacks: vec![Vec::new()],
            index: HashMap::new(),
        }
    }

    /// Clear interned non-empty stacks while retaining allocations for the next view.
    pub fn clear(&mut self) {
        self.stacks.truncate(1);
        self.index.clear();
    }

    /// Intern `stack` (modifier slots in push order: outermost first, innermost last).
    pub fn intern(&mut self, stack: &[u32]) -> u32 {
        if stack.is_empty() {
            return Self::EMPTY;
        }
        if let Some(&id) = self.index.get(stack) {
            return id;
        }
        let id = self.stacks.len() as u32;
        let owned = stack.to_vec();
        self.index.insert(owned.clone(), id);
        self.stacks.push(owned);
        id
    }

    /// Modifier slots in push order for `id` (empty for `0` or out-of-range).
    pub fn get(&self, id: u32) -> &[u32] {
        self.stacks.get(id as usize).map_or(&[], Vec::as_slice)
    }

    /// Apply stack `id` to `base` using `modifiers`: innermost applies first, then older ones,
    /// so for any field two modifiers set the outermost wins (`PipelineModifierStack.apply`).
    pub fn apply(
        &self,
        id: u32,
        state: PipelineState,
        modifiers: &[PipelineModifier],
    ) -> PipelineState {
        Self::apply_slots(self.get(id), state, modifiers)
    }

    /// [`apply`](Self::apply) for a modifier slot sequence (push order).
    pub fn apply_slots(
        slots: &[u32],
        mut state: PipelineState,
        modifiers: &[PipelineModifier],
    ) -> PipelineState {
        for &slot in slots.iter().rev() {
            if let Some(m) = modifiers.get(slot as usize) {
                state = m.apply(state);
            }
        }
        state
    }

    /// Format NeoForge's `<pipeline>/transform/<ns>/<path>` label for a modified variant.
    pub fn label(&self, id: u32, base_id: &str, modifiers: &[PipelineModifier]) -> String {
        Self::label_slots(self.get(id), base_id, modifiers)
    }

    /// [`label`](Self::label) for a modifier slot sequence (push order).
    pub fn label_slots(slots: &[u32], base_id: &str, modifiers: &[PipelineModifier]) -> String {
        let mut out = base_id.to_owned();
        for &slot in slots.iter().rev() {
            if let Some(m) = modifiers.get(slot as usize) {
                out.push_str("/transform/");
                out.push_str(m.id.namespace());
                out.push('/');
                out.push_str(m.id.path());
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.stacks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stacks.len() <= 1
    }
}

/// A registered pipeline one resource load built: validated GLSL naga modules (plus expanded
/// source and defines for lazy linear-light fragment translation) and its fixed state.
#[derive(Clone, Debug)]
pub struct Built {
    /// The owning mod, not necessarily the pipeline namespace.
    pub owner: String,
    /// The pipeline's id, for the log.
    pub id: Identifier,
    /// The validated vertex and fragment naga modules and set-0 binding usage.
    pub program: Arc<sunrise_glsl::Translated>,
    /// Expanded vertex GLSL kept for lazy linear-light fragment re-translation.
    pub vertex_expanded: Arc<str>,
    /// Expanded fragment GLSL kept for lazy linear-light fragment re-translation.
    pub fragment_expanded: Arc<str>,
    /// Pipeline defines (`NAME` or `NAME value`) applied during translation.
    pub defines: Arc<[String]>,
    pub state: PipelineState,
    /// Per-target colour blend and write-mask states (`1..=MAX_COLOR_TARGETS`).
    pub color_targets: Vec<Option<ColorTargetState>>,
    /// Effective vertex buffer bindings sorted by binding index.
    pub vertex_bindings: Vec<(u8, mod_api::VertexFormat)>,
    /// Whether this pipeline uses the default vertex format (`VertexFormat::position_tex_color`).
    pub uses_default_vertex_format: bool,
    /// Whether the pipeline opted in to OIT (`RenderPipeline::order_independent()`).
    pub order_independent: bool,
    /// Three translated OIT variants (`DepthBounds`, `Transmittance`, `Accumulate`) when
    /// `order_independent && state.blend != PipelineBlend::Opaque`.
    pub oit: Option<Arc<[sunrise_glsl::Translated; 3]>>,
    /// Whether the load may go on without it ([`RenderPipeline::optional()`]).
    pub optional: bool,
    /// What its shader samples, if anything.
    pub texture: Option<BuiltTexture>,
    /// Mod-declared set-1 bind-group layout (`#5428`).
    pub bind_group_layout: mod_api::BindGroupLayout,
    /// Declared push-constant byte size (`0..=128`, multiple of 4).
    pub push_constant_size: u32,
}

impl Built {
    /// Convert this pipeline's set-1 [`mod_api::BindGroupLayout`] into [`sunrise_mod_pipeline::ModBinding`]
    /// entries for shader translation.
    pub fn mod_bindings(&self) -> Vec<sunrise_mod_pipeline::ModBinding<'_>> {
        mod_bindings_from_layout(&self.bind_group_layout)
    }
}

pub(crate) fn mod_bindings_from_layout(
    layout: &mod_api::BindGroupLayout,
) -> Vec<sunrise_mod_pipeline::ModBinding<'_>> {
    layout
        .entries
        .iter()
        .filter_map(|e| {
            let kind = match e.kind {
                mod_api::BindingKind::UniformBuffer { .. } => {
                    sunrise_mod_pipeline::ModBindingKind::UniformBuffer
                }
                mod_api::BindingKind::CombinedImageSampler { .. } => {
                    sunrise_mod_pipeline::ModBindingKind::CombinedImageSampler
                }
                mod_api::BindingKind::TexelBuffer { .. } => {
                    sunrise_mod_pipeline::ModBindingKind::TexelBuffer
                }
                mod_api::BindingKind::StorageBuffer { read_only, .. } => {
                    sunrise_mod_pipeline::ModBindingKind::StorageBuffer { read_only }
                }
                mod_api::BindingKind::StorageImage { access } => {
                    sunrise_mod_pipeline::ModBindingKind::StorageImage {
                        access: match access {
                            mod_api::StorageImageAccess::WriteOnly => {
                                sunrise_glsl::ImageAccess::WriteOnly
                            }
                            mod_api::StorageImageAccess::ReadOnly => {
                                sunrise_glsl::ImageAccess::ReadOnly
                            }
                            mod_api::StorageImageAccess::ReadWrite => {
                                sunrise_glsl::ImageAccess::ReadWrite
                            }
                            _ => return None,
                        },
                    }
                }
                _ => return None,
            };
            Some(sunrise_mod_pipeline::ModBinding {
                name: e.name.as_str(),
                kind,
            })
        })
        .collect()
}

/// A textured pipeline's texture as a load found it ([`PipelineTexture`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuiltTexture {
    /// A sprite of the 2D atlas, by its name there (`block/stone`, `powah:block/energy_charge`),
    /// looked up when the renderer builds the pipeline.
    Sprite(String),
}

/// The registered pipelines as one resource load built them, by slot. An optional pipeline the
/// load refused has no shader here and resolves to [`RenderPipelineError::Invalid`].
#[derive(Clone, Debug, Default)]
pub struct Pipelines {
    keys: Vec<Identifier>,
    built: Vec<Option<Arc<Built>>>,
    /// The render assets' generation this set was loaded for; 0 for none.
    generation: u64,
    invalid: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    oit_ineligible_logged: std::sync::Arc<std::sync::Mutex<Vec<usize>>>,
    /// The texture-taking built-in render types made so far, shared by clones of this set.
    textured: std::sync::Arc<std::sync::Mutex<TexturedRenderTypes>>,
    /// The registered compute pipelines of the same load (`mod_compute`).
    compute: crate::mod_compute::ComputeSet,
}

/// The texture-taking built-in render types of one load (`RenderTypes.entitySolid(Identifier)`,
/// `entityCutout`, `entityTranslucent`): one per built-in and texture, in the order they were
/// first asked for, which is their slot after the built-in and custom ones.
#[derive(Debug, Default)]
struct TexturedRenderTypes {
    by_texture: BTreeMap<(u32, Identifier), u32>,
    made: Vec<(BuiltinRenderType, Identifier)>,
}

impl Pipelines {
    /// Build every registered pipeline from `source`, for the load of `generation`. An optional
    /// pipeline whose file is missing or refused is logged with its reason and the others build;
    /// a required one fails the load, naming every required pipeline refused and why.
    pub fn load(
        source: &crate::resource_source::ResourceSource,
        generation: u64,
    ) -> Result<Self, String> {
        let read = |file: &str| match source.read_to_string(file) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        };
        let mut set = Self::build(registered(), generation, read)?;
        set.compute = crate::mod_compute::ComputeSet::build(
            crate::mod_compute::registered(),
            generation,
            read,
        );
        Ok(set)
    }

    /// Build every registered pipeline, reading `.vsh`, `.fsh`, and include files via `read`
    /// (returning `Ok(None)` when absent, `Err(why)` when unreadable). A pipeline's texture is
    /// named here; its sprite is looked up when the renderer builds it.
    pub(crate) fn build(
        registered: &[RenderPipeline],
        generation: u64,
        read: impl Fn(&str) -> Result<Option<String>, String> + Sync,
    ) -> Result<Self, String> {
        let mut required = Vec::new();
        let read_stage = |file: &str| -> Result<String, String> {
            read(file)
                .map_err(|cause| format!("{file}: {cause}"))?
                .ok_or_else(|| format!("{file}: not found"))
        };
        let include = |id: &str| -> Result<Option<String>, String> {
            let Some((ns, rest)) = id.split_once(':') else {
                return Ok(None);
            };
            let asset = format!("assets/{ns}/{rest}");
            read(&asset)
        };
        let built = registered
            .iter()
            .map(|pipeline| {
                let vertex_id = pipeline
                    .vertex_shader
                    .as_ref()
                    .unwrap_or(&pipeline.fragment);
                let vertex_file = shader_file(vertex_id, "vsh");
                let vertex_dir = shader_dir(vertex_id);
                let fragment_file = shader_file(&pipeline.fragment, "fsh");
                let fragment_dir = shader_dir(&pipeline.fragment);
                let defines_owned: Vec<String> = pipeline
                    .defines
                    .iter()
                    .map(|(name, value)| match value {
                        Some(v) => format!("{name} {v}"),
                        None => name.clone(),
                    })
                    .collect();
                let define_refs: Vec<&str> = defines_owned.iter().map(String::as_str).collect();
                let vertex_bindings = pipeline.effective_vertex_bindings();
                let vertex_inputs_owned: Vec<(String, &'static str)> = vertex_bindings
                    .iter()
                    .flat_map(|(_, fmt)| {
                        fmt.attributes
                            .iter()
                            .map(|a| (a.name.clone(), a.format.glsl_type()))
                    })
                    .collect();
                let vertex_input_refs: Vec<(&str, &str)> = vertex_inputs_owned
                    .iter()
                    .map(|(name, ty)| (name.as_str(), *ty))
                    .collect();
                let mod_bindings = mod_bindings_from_layout(&pipeline.bind_group_layout);
                let loaded = pipeline
                    .validate_defines()
                    .and_then(|()| pipeline.validate_state())
                    .and_then(|()| pipeline.validate_vertex_bindings())
                    .and_then(|()| {
                        pipeline
                            .validate_bind_group_layout()
                            .map_err(|e| e.to_string())
                    })
                    .and_then(|()| {
                        let vertex = read_stage(&vertex_file)?;
                        let fragment = read_stage(&fragment_file)?;
                        let sources = ProgramSources {
                            vertex_file: &vertex_file,
                            vertex_dir: &vertex_dir,
                            vertex: &vertex,
                            fragment_file: &fragment_file,
                            fragment_dir: &fragment_dir,
                            fragment: &fragment,
                        };
                        let options = PipelineOptions {
                            textured: pipeline.texture.is_some(),
                            defines: &define_refs,
                            vertex_inputs: &vertex_input_refs,
                            mod_bindings: &mod_bindings,
                            push_constant_size: pipeline.push_constant_size,
                            linear_light: false,
                            check_backends: false,
                            interface: sunrise_mod_pipeline::DEVICELESS_INTERFACE_LIMITS,
                        };
                        let built_program = crate::crash::contain(|| {
                            sunrise_mod_pipeline::translate(&sources, &options, &include)
                        })
                        .map_err(|panic| format!("{fragment_file}: checking it panicked: {panic}"))?
                        .map_err(|problems| {
                            problems
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join("; ")
                        })?;
                        let oit = if pipeline.order_independent
                            && pipeline.state.blend != PipelineBlend::Opaque
                        {
                            let additive = pipeline.state.blend == PipelineBlend::Additive;
                            let variants = crate::crash::contain(|| {
                                sunrise_mod_pipeline::translate_oit(
                                    &sources, &options, additive, &include,
                                )
                            })
                            .map_err(|panic| {
                                format!("{fragment_file}: checking OIT variants panicked: {panic}")
                            })?
                            .map_err(|problems| {
                                problems
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            })?;
                            let [d, t, a] = variants;
                            Some(Arc::new([d.translated, t.translated, a.translated]))
                        } else {
                            None
                        };
                        Ok((built_program, oit))
                    })
                    .and_then(|(built_program, oit)| {
                        let texture = match &pipeline.texture {
                            None => None,
                            Some(texture) => Some(load_texture(texture).map_err(|cause| {
                                format!("its texture: {}", texture_refusal(cause))
                            })?),
                        };
                        Ok((built_program, oit, texture))
                    });
                match loaded {
                    Ok((built_program, oit, texture)) => Some(Arc::new(Built {
                        owner: pipeline.owner().to_owned(),
                        id: pipeline.id.clone(),
                        program: Arc::new(built_program.translated),
                        vertex_expanded: Arc::from(built_program.vertex_expanded),
                        fragment_expanded: Arc::from(built_program.fragment_expanded),
                        defines: Arc::from(defines_owned),
                        state: pipeline.state,
                        color_targets: pipeline.effective_color_targets(),
                        vertex_bindings,
                        uses_default_vertex_format: pipeline.uses_default_vertex_format(),
                        order_independent: pipeline.order_independent,
                        oit,
                        optional: pipeline.optional,
                        texture,
                        bind_group_layout: pipeline.bind_group_layout.clone(),
                        push_constant_size: pipeline.push_constant_size,
                    })),
                    Err(reason) => {
                        let refusal = format!(
                            "render pipeline {} from mod {} refused: {reason}",
                            pipeline.id,
                            pipeline.owner()
                        );
                        if pipeline.optional {
                            log::warn!("Sunrise: {refusal}");
                        } else {
                            required.push(format!("required {refusal}"));
                        }
                        None
                    }
                }
            })
            .collect();
        if !required.is_empty() {
            return Err(required.join("; "));
        }
        Ok(Self {
            keys: registered.iter().map(|p| p.id.clone()).collect(),
            built,
            generation,
            invalid: Default::default(),
            oit_ineligible_logged: Default::default(),
            textured: Default::default(),
            compute: Default::default(),
        })
    }

    /// The compute pipelines of this load: what `RenderAssets::compute_pipeline` resolves in and
    /// the renderer builds on its device.
    pub fn compute(&self) -> &crate::mod_compute::ComputeSet {
        &self.compute
    }

    /// The registered [`PrimitiveTopology`] of `slot`, or `None` if `slot` is out of range or
    /// was not built.
    pub fn topology(&self, slot: u32) -> Option<PrimitiveTopology> {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .map(|b| b.state.topology)
    }

    /// The effective vertex buffer bindings of `slot`, or `None` if `slot` is out of range or
    /// was not built.
    pub fn vertex_bindings(&self, slot: u32) -> Option<&[(u8, mod_api::VertexFormat)]> {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .map(|b| b.vertex_bindings.as_slice())
    }

    /// The mod-declared set-1 [`mod_api::BindGroupLayout`] and `push_constant_size` of `slot`,
    /// or `None` if `slot` is out of range or was not built.
    pub fn bind_group_layout(&self, slot: u32) -> Option<(&mod_api::BindGroupLayout, u32)> {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .map(|b| (&b.bind_group_layout, b.push_constant_size))
    }

    /// Whether `slot` writes depth (`depth_stencil.is_some_and(|d| d.write)`).
    pub fn writes_depth(&self, slot: u32) -> bool {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .is_some_and(|b| b.state.depth_stencil.is_some_and(|d| d.write))
    }

    /// Whether `slot` uses the default vertex format (`VertexFormat::position_tex_color`), which
    /// makes it eligible for `pipeline_quads`.
    pub fn uses_default_vertex_format(&self, slot: u32) -> bool {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .is_some_and(|b| b.uses_default_vertex_format)
    }

    /// Whether `slot` may draw at `RenderLevelStage::OitTranslucent`: opted in via
    /// `.order_independent()` with a non-`Opaque` blend mode and compiled OIT variants.
    pub fn is_oit_eligible(&self, slot: u32) -> bool {
        self.built
            .get(slot as usize)
            .and_then(|b| b.as_ref())
            .is_some_and(|b| {
                b.order_independent && b.state.blend != PipelineBlend::Opaque && b.oit.is_some()
            })
    }

    /// Log once per `(mod, pipeline)` when an ineligible pipeline is submitted to
    /// `RenderLevelStage::OitTranslucent`.
    pub fn warn_oit_ineligible(&self, slot: u32) {
        let slot = slot as usize;
        let mut logged = self
            .oit_ineligible_logged
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if logged.contains(&slot) {
            return;
        }
        logged.push(slot);
        if let Some(Some(built)) = self.built.get(slot) {
            let reason = if built.state.blend == PipelineBlend::Opaque {
                "Opaque pipelines cannot draw at OitTranslucent"
            } else {
                "pipeline was not registered with .order_independent()"
            };
            log::warn!(
                "Sunrise: mod {} pipeline {} refused at OitTranslucent: {reason}",
                built.owner,
                built.id
            );
        }
    }

    /// Marks `slot` as one the GPU refused; false when it already was, so it is reported once.
    pub(crate) fn invalidate(&self, slot: usize) -> bool {
        let mut invalid = self.invalid.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = !invalid.contains(&slot);
        if fresh {
            invalid.push(slot);
        }
        fresh
    }

    /// Makes `slot` usable again: a renderer that built it took the refusal of another over.
    pub(crate) fn revalidate(&self, slot: usize) {
        self.invalid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&invalid| invalid != slot);
    }

    /// The load this set belongs to: a renderer holding another builds its pipelines again.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Every slot in order, with what the load built for it.
    pub fn built(&self) -> &[Option<Arc<Built>>] {
        &self.built
    }

    /// The handle of the registered pipeline `id` in this load.
    pub fn resolve(&self, id: &Identifier) -> Result<RenderPipelineRef, RenderPipelineError> {
        let slot = self
            .keys
            .iter()
            .position(|registered| registered == id)
            .ok_or(RenderPipelineError::Unknown)?;
        if self.built[slot].is_none()
            || self
                .invalid
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&slot)
        {
            return Err(RenderPipelineError::Invalid);
        }
        Ok(mod_api::__private::built::render_pipeline_ref(
            self.generation,
            slot as u32,
        ))
    }

    /// The slot a handle draws with, checked once when a batch is submitted.
    pub fn slot(&self, pipeline: RenderPipelineRef) -> Result<u32, RenderPipelineError> {
        use mod_api::__private::game::Fields;
        let fields = pipeline.fields();
        if fields.generation != self.generation {
            return Err(RenderPipelineError::Stale);
        }
        if self
            .invalid
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(fields.slot as usize))
        {
            return Err(RenderPipelineError::Invalid);
        }
        match self.built.get(fields.slot as usize) {
            Some(Some(_)) => Ok(fields.slot),
            Some(None) => Err(RenderPipelineError::Invalid),
            None => Err(RenderPipelineError::Unknown),
        }
    }

    /// Resolve a built-in ([`BUILTIN_RENDER_TYPE_IDS`]) or registered custom [`RenderSetup`]
    /// into a generational [`RenderTypeRef`] for this resource load.
    pub fn resolve_render_type(&self, id: &Identifier) -> Result<RenderTypeRef, RenderTypeError> {
        self.resolve_render_type_in(registered_render_types(), id)
    }

    pub(crate) fn resolve_render_type_in(
        &self,
        custom: &[RenderSetup],
        id: &Identifier,
    ) -> Result<RenderTypeRef, RenderTypeError> {
        if self.generation == 0 {
            return Err(RenderTypeError::Unknown);
        }
        if let Some(slot) = builtin_render_type_slot(id) {
            return Ok(mod_api::__private::built::render_type_ref(
                self.generation,
                slot,
            ));
        }
        let index = custom
            .iter()
            .position(|setup| &setup.id == id)
            .ok_or(RenderTypeError::Unknown)?;
        let setup = &custom[index];
        // If backed by a registered mod pipeline, reflect its build validity in this load.
        if let Some(pipeline_slot) = self.keys.iter().position(|k| k == &setup.pipeline)
            && (self.built[pipeline_slot].is_none()
                || self
                    .invalid
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&pipeline_slot))
        {
            return Err(RenderTypeError::Invalid);
        }
        Ok(mod_api::__private::built::render_type_ref(
            self.generation,
            (BUILTIN_RENDER_TYPE_IDS.len() + index) as u32,
        ))
    }

    /// The handle of the built-in entity render type `kind` (`EntitySolid`, `EntityCutout` or
    /// `EntityTranslucent`; another built-in takes no texture and is
    /// [`RenderTypeError::Invalid`]) drawing the dynamic texture `texture`, as vanilla's
    /// `RenderTypes.entitySolid(Identifier)` and its siblings are memoized per texture
    /// (`RenderTypes.java`): the same texture gives the same handle. It does not ask whether the
    /// texture exists; a draw does.
    pub fn textured_render_type(
        &self,
        kind: BuiltinRenderType,
        texture: &Identifier,
    ) -> Result<RenderTypeRef, RenderTypeError> {
        self.textured_render_type_in(registered_render_types().len(), kind, texture)
    }

    pub(crate) fn textured_render_type_in(
        &self,
        custom: usize,
        kind: BuiltinRenderType,
        texture: &Identifier,
    ) -> Result<RenderTypeRef, RenderTypeError> {
        let key = match kind {
            BuiltinRenderType::EntitySolid => 3,
            BuiltinRenderType::EntityCutout => 4,
            BuiltinRenderType::EntityTranslucent => 5,
            _ => return Err(RenderTypeError::Invalid),
        };
        // An unpublished set has no generation to name a handle in.
        if self.generation == 0 {
            return Err(RenderTypeError::Unknown);
        }
        let mut table = self.textured.lock().unwrap_or_else(|e| e.into_inner());
        let index = match table.by_texture.get(&(key, texture.clone())) {
            Some(&index) => index,
            None => {
                let index =
                    u32::try_from(table.made.len()).map_err(|_| RenderTypeError::Invalid)?;
                table.made.push((kind, texture.clone()));
                table.by_texture.insert((key, texture.clone()), index);
                index
            }
        };
        let slot = (BUILTIN_RENDER_TYPE_IDS.len() + custom)
            .checked_add(index as usize)
            .and_then(|slot| u32::try_from(slot).ok())
            .ok_or(RenderTypeError::Invalid)?;
        Ok(mod_api::__private::built::render_type_ref(
            self.generation,
            slot,
        ))
    }

    /// The built-in entity render type and the dynamic texture a handle from
    /// [`Self::textured_render_type`] names: `Unknown` for any other handle (a plain built-in or
    /// a custom render type), `Stale` for one of an earlier load.
    pub fn textured_render_type_of(
        &self,
        handle: RenderTypeRef,
    ) -> Result<(BuiltinRenderType, Identifier), RenderTypeError> {
        self.textured_render_type_of_in(registered_render_types().len(), handle)
    }

    pub(crate) fn textured_render_type_of_in(
        &self,
        custom: usize,
        handle: RenderTypeRef,
    ) -> Result<(BuiltinRenderType, Identifier), RenderTypeError> {
        use mod_api::__private::game::Fields;
        let fields = handle.fields();
        if fields.generation != self.generation {
            return Err(RenderTypeError::Stale);
        }
        let index = (fields.slot as usize)
            .checked_sub(BUILTIN_RENDER_TYPE_IDS.len() + custom)
            .ok_or(RenderTypeError::Unknown)?;
        self.textured
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .made
            .get(index)
            .cloned()
            .ok_or(RenderTypeError::Unknown)
    }

    /// Validate a [`RenderTypeRef`] against this load and return its resolved descriptor.
    pub fn render_type_slot(
        &self,
        handle: RenderTypeRef,
    ) -> Result<ResolvedRenderType<'static>, RenderTypeError> {
        self.render_type_slot_in(registered_render_types(), handle)
    }

    pub(crate) fn render_type_slot_in<'a>(
        &self,
        custom: &'a [RenderSetup],
        handle: RenderTypeRef,
    ) -> Result<ResolvedRenderType<'a>, RenderTypeError> {
        use mod_api::__private::game::Fields;
        let fields = handle.fields();
        if fields.generation != self.generation {
            return Err(RenderTypeError::Stale);
        }
        if let Some(builtin) = BuiltinRenderType::from_slot(fields.slot) {
            return Ok(ResolvedRenderType::Builtin(builtin));
        }
        let Some(index) = (fields.slot as usize).checked_sub(BUILTIN_RENDER_TYPE_IDS.len()) else {
            return Err(RenderTypeError::Unknown);
        };
        let setup = custom.get(index).ok_or(RenderTypeError::Unknown)?;
        let mod_pipeline_slot =
            if let Some(pipeline_slot) = self.keys.iter().position(|k| k == &setup.pipeline) {
                if self.built[pipeline_slot].is_none()
                    || self
                        .invalid
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&pipeline_slot)
                {
                    return Err(RenderTypeError::Invalid);
                }
                Some(pipeline_slot as u32)
            } else {
                None
            };
        Ok(ResolvedRenderType::Custom {
            slot: index as u32,
            setup,
            mod_pipeline_slot,
        })
    }
}

/// `mymod:core/beam/glow` is `assets/mymod/shaders/core/beam/glow.<ext>`.
mod pack;

#[cfg(test)]
use pack::lookup_pack_uniform_type_in;
pub use pack::*;
use pack::{load_texture, shader_dir, shader_file};
#[cfg(test)]
pub(crate) use pack::{pack_defines_of, pack_program_requests_of, pack_runtime_specs_of};
pub(crate) use pack::{wgpu_compare, wgpu_depth_bias};

#[cfg(test)]
mod tests;
